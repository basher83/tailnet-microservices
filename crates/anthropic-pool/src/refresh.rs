//! Token refresh, shared by the request path and the background task
//!
//! `Pool::refresh_if_expiring` is the only caller of the token endpoint's
//! refresh grant. A refresh token works once, so it admits one refresh per
//! account at a time.
//!
//! Spawns a periodic task that checks all accounts and refreshes tokens
//! approaching expiration. This prevents most request-time refresh latency.
//! The background task runs independently of the request path.

use std::sync::Arc;
use std::time::Duration;

use anthropic_auth::{Credential, CredentialStore};
use tracing::{debug, info, warn};

use crate::pool::{AccountStatus, Pool, refresh_failure_is_permanent};

/// How long a caller waits for a refresh, its own or another caller's.
const REFRESH_WAIT: Duration = Duration::from_secs(30);

/// What [`Pool::refresh_if_expiring`] found or did.
pub(crate) enum RefreshOutcome {
    /// The stored token is good for longer than the threshold. That includes a
    /// token that another caller refreshed while this one waited.
    NotExpiring { access_token: String },
    /// This call refreshed the token.
    Refreshed { access_token: String },
    /// This call tried to refresh the token, and that failed or got no answer
    /// in time.
    Failed(anthropic_auth::Error),
    /// This call waited for another caller's refresh, and that one failed or
    /// got no answer in time. Also returned in the rare case that it waited for
    /// `Pool::disable_if_current` instead, which holds the same lock briefly.
    OtherCallerFailed,
    /// The credential store does not know the account.
    NoCredential,
}

impl Pool {
    /// Return the account's access token, refreshing it first if it expires
    /// within `threshold`.
    ///
    /// The token endpoint retires a refresh token when it is used, and a second
    /// use is answered like a dead grant, which disables the account. So:
    ///
    /// - One refresh runs per account at a time. A caller that waited reads the
    ///   stored token again. If the refresh it waited for failed, it does not
    ///   try again itself, so waiting callers never queue up one timeout each.
    /// - The refresh runs in its own task, which stores the new token even if
    ///   the caller is gone: a request whose client disconnected, or a caller
    ///   that stopped waiting after [`REFRESH_WAIT`].
    pub(crate) async fn refresh_if_expiring(
        &self,
        account_id: &str,
        threshold: Duration,
    ) -> RefreshOutcome {
        let store = self.credential_store();
        let Some(credential) = store.get(account_id).await else {
            return RefreshOutcome::NoCredential;
        };
        if !expires_within(&credential, threshold) {
            return RefreshOutcome::NotExpiring {
                access_token: credential.access,
            };
        }

        let lock = self.refresh_lock(account_id);
        let (guard, waited) = match lock.clone().try_lock_owned() {
            Ok(guard) => (guard, false),
            Err(_) => match tokio::time::timeout(REFRESH_WAIT, lock.lock_owned()).await {
                Ok(guard) => (guard, true),
                Err(_) => return RefreshOutcome::OtherCallerFailed,
            },
        };

        // Another caller may have refreshed the token since the read above.
        let Some(credential) = store.get(account_id).await else {
            return RefreshOutcome::NoCredential;
        };
        if !expires_within(&credential, threshold) {
            return RefreshOutcome::NotExpiring {
                access_token: credential.access,
            };
        }
        if waited {
            return RefreshOutcome::OtherCallerFailed;
        }

        debug!(account_id, "token expiring within threshold, refreshing");
        let store = store.clone();
        let client = self.http_client().clone();
        let token_endpoint = self.token_endpoint().to_string();
        let account_id = account_id.to_string();
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let refresh = async move {
            let _guard = guard;
            let result =
                refresh_and_store(&store, &client, &token_endpoint, &account_id, &credential).await;
            // The caller logs the result. If it is gone, nobody else will.
            match result_tx.send(result) {
                Ok(()) => {}
                Err(Ok(_)) => {
                    info!(
                        account_id,
                        "token refresh succeeded after its caller stopped waiting"
                    );
                }
                Err(Err(e)) => {
                    warn!(account_id, error = %e, "token refresh failed after its caller stopped waiting");
                }
            }
        };
        // Outside the caller's span, which would otherwise stay open, and so look
        // slow, until this task ends.
        tokio::spawn(refresh);

        match tokio::time::timeout(REFRESH_WAIT, result_rx).await {
            Ok(Ok(Ok(access_token))) => RefreshOutcome::Refreshed { access_token },
            Ok(Ok(Err(e))) => RefreshOutcome::Failed(e),
            Ok(Err(_)) => RefreshOutcome::Failed(anthropic_auth::Error::Http(
                "token refresh task ended without a result".into(),
            )),
            Err(_) => RefreshOutcome::Failed(anthropic_auth::Error::Http(format!(
                "no answer to token refresh within {}s, still waiting in the background",
                REFRESH_WAIT.as_secs()
            ))),
        }
    }
}

/// Exchange the refresh token and store the new tokens. Returns the new access
/// token.
async fn refresh_and_store(
    store: &CredentialStore,
    client: &reqwest::Client,
    token_endpoint: &str,
    account_id: &str,
    credential: &Credential,
) -> anthropic_auth::Result<String> {
    let requested_at = now_millis();
    let token =
        anthropic_auth::refresh_token_at(client, token_endpoint, &credential.refresh).await?;
    match store
        .update_token(
            account_id,
            token.access_token.clone(),
            token.refresh_token,
            requested_at + token.expires_in * 1000,
        )
        .await
    {
        Ok(()) => {}
        Err(anthropic_auth::Error::NotFound(_)) => {
            debug!(
                account_id,
                "account removed during its refresh, nothing to save"
            );
        }
        Err(
            anthropic_auth::Error::Io(_)
            | anthropic_auth::Error::CredentialParse(_)
            | anthropic_auth::Error::Http(_)
            | anthropic_auth::Error::TokenExchange(_)
            | anthropic_auth::Error::InvalidCredentials(_),
        ) => count_save_failure(),
    }
    Ok(token.access_token)
}

/// Count a credential file that could not be written. The store has logged it.
fn count_save_failure() {
    metrics::counter!("pool_credential_save_failures_total").increment(1);
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn expires_within(credential: &Credential, threshold: Duration) -> bool {
    credential.expires <= now_millis() + threshold.as_millis() as u64
}

/// Spawn a background task that proactively refreshes expiring tokens.
///
/// Runs every `interval` and refreshes any token expiring within `threshold`.
/// On a permanently-invalid refresh token (HTTP 401/403, or an OAuth
/// `invalid_grant` — which Anthropic returns as HTTP 400), the account is marked
/// Disabled. On transient errors, the account is left unchanged (next cycle will
/// retry).
///
/// Disabled accounts are skipped: their refresh token is known to be dead, so
/// retrying would only repeat the vendor call, the WARN log, and the
/// `pool_token_refreshes_total{result="failure"}` increment every cycle.
/// `Pool::add_account` with the same ID returns it to Available and resumes
/// refresh. CoolingDown accounts are still refreshed so they hold a valid token
/// when their cooldown expires.
///
/// Returns a `JoinHandle` for the spawned task.
pub fn spawn_refresh_task(
    pool: Arc<Pool>,
    interval: Duration,
    threshold: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        // Skip the immediate first tick — tokens were just loaded
        ticker.tick().await;

        loop {
            ticker.tick().await;
            refresh_cycle(&pool, threshold).await;
        }
    })
}

/// Run one refresh cycle: check all accounts and refresh expiring tokens, then
/// save any tokens that an earlier write could not.
async fn refresh_cycle(pool: &Pool, threshold: Duration) {
    refresh_expiring_accounts(pool, threshold).await;

    if pool.credential_store().save_if_unsaved().await.is_err() {
        count_save_failure();
    }
}

async fn refresh_expiring_accounts(pool: &Pool, threshold: Duration) {
    for id in &pool.account_ids().await {
        match pool.status(id).await {
            Some(AccountStatus::Available) | Some(AccountStatus::CoolingDown { .. }) => {}
            Some(AccountStatus::Disabled) | None => continue,
        }

        match pool.refresh_if_expiring(id, threshold).await {
            RefreshOutcome::NotExpiring { .. }
            | RefreshOutcome::OtherCallerFailed
            | RefreshOutcome::NoCredential => {}
            RefreshOutcome::Refreshed { .. } => {
                metrics::counter!("pool_token_refreshes_total", "account_id" => id.to_string(), "result" => "success")
                    .increment(1);
                info!(account_id = id, "background token refresh succeeded");
            }
            RefreshOutcome::Failed(e) if refresh_failure_is_permanent(&e) => {
                metrics::counter!("pool_token_refreshes_total", "account_id" => id.to_string(), "result" => "failure")
                    .increment(1);
                warn!(account_id = id, error = %e, "refresh token rejected, disabling account");
                pool.set_status(id, AccountStatus::Disabled).await;
            }
            RefreshOutcome::Failed(e) => {
                metrics::counter!("pool_token_refreshes_total", "account_id" => id.to_string(), "result" => "failure")
                    .increment(1);
                warn!(account_id = id, error = %e, "background refresh failed (transient), will retry next cycle");
            }
        }
    }
}

#[cfg(test)]
#[path = "refresh_overlap_tests.rs"]
mod overlap_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_token_endpoint::{self, MockTokenEndpoint};
    use metrics::{Counter, Gauge, Histogram, Key, KeyName, Metadata, SharedString, Unit};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Create a test credential store.
    async fn test_store(dir: &tempfile::TempDir, accounts: &[(&str, u64)]) -> Arc<CredentialStore> {
        let path = dir.path().join("credentials.json");
        let store = CredentialStore::load(path).await.unwrap();
        for (id, expires) in accounts {
            store
                .add(
                    id.to_string(),
                    Credential {
                        credential_type: "oauth".into(),
                        refresh: format!("rt_{id}"),
                        access: format!("at_{id}"),
                        expires: *expires,
                    },
                )
                .await
                .unwrap();
        }
        Arc::new(store)
    }

    /// An HTTP client whose every request goes to a local proxy that counts
    /// connections and then hangs up. A non-zero count means a refresh was
    /// attempted; no traffic ever leaves the machine.
    async fn counting_client() -> (reqwest::Client, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = connections.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                drop(socket);
            }
        });
        let client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(format!("http://{addr}")).unwrap())
            .build()
            .unwrap();
        (client, connections)
    }

    #[tokio::test]
    async fn refresh_cycle_skips_disabled_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("dead", now_millis() + 1000)]).await;
        let (client, connections) = counting_client().await;
        let pool = Arc::new(crate::Pool::new(
            vec!["dead".into()],
            Duration::from_secs(7200),
            store,
            client,
        ));
        pool.set_status("dead", AccountStatus::Disabled).await;

        refresh_cycle(&pool, Duration::from_secs(900)).await;

        assert_eq!(
            connections.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a Disabled account's refresh token must not be sent to the token endpoint"
        );
        assert_eq!(pool.health().await["accounts_disabled"], 1);
    }

    #[tokio::test]
    async fn refresh_resumes_after_disabled_account_is_re_added() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("reauth", now_millis() + 1000)]).await;
        let (client, connections) = counting_client().await;
        let pool = Arc::new(crate::Pool::new(
            vec!["reauth".into()],
            Duration::from_secs(7200),
            store,
            client,
        ));
        pool.set_status("reauth", AccountStatus::Disabled).await;
        refresh_cycle(&pool, Duration::from_secs(900)).await;
        assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 0);

        pool.add_account("reauth".into()).await;
        refresh_cycle(&pool, Duration::from_secs(900)).await;

        assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(pool.health().await["accounts_available"], 1);
    }

    #[tokio::test]
    async fn refresh_cycle_refreshes_cooling_down_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("cool", now_millis() + 1000)]).await;
        let (client, connections) = counting_client().await;
        let pool = Arc::new(crate::Pool::new(
            vec!["cool".into()],
            Duration::from_secs(7200),
            store,
            client,
        ));
        pool.set_status(
            "cool",
            AccountStatus::CoolingDown {
                until: std::time::Instant::now() + Duration::from_secs(3600),
            },
        )
        .await;

        refresh_cycle(&pool, Duration::from_secs(900)).await;

        assert_eq!(
            connections.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a CoolingDown account must keep its token fresh for when cooldown ends"
        );
        // The proxy hang-up is a transient error: the account stays CoolingDown.
        assert_eq!(pool.health().await["accounts_cooling_down"], 1);
    }

    /// Single-account pool whose refresh requests go to `endpoint`.
    fn test_pool(store: Arc<CredentialStore>, endpoint: &MockTokenEndpoint) -> Arc<Pool> {
        Arc::new(
            Pool::new(
                vec!["a".into()],
                Duration::from_secs(7200),
                store,
                mock_token_endpoint::client(),
            )
            .with_token_endpoint(&endpoint.url),
        )
    }

    #[tokio::test]
    async fn refresh_cycle_skips_valid_tokens() {
        let endpoint = MockTokenEndpoint::start(500, "{}").await;
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", 4_102_444_800_000)]).await;
        let pool = test_pool(store.clone(), &endpoint);

        refresh_cycle(&pool, Duration::from_secs(900)).await;

        assert!(endpoint.request_bodies().is_empty());
        assert_eq!(store.get("a").await.unwrap().access, "at_a");
    }

    #[tokio::test]
    async fn refresh_cycle_persists_refreshed_token() {
        let endpoint = MockTokenEndpoint::start(
            200,
            r#"{"access_token":"at_new","refresh_token":"rt_new","expires_in":3600}"#,
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", now_millis() + 1000)]).await;
        let pool = test_pool(store.clone(), &endpoint);

        let before = now_millis();
        refresh_cycle(&pool, Duration::from_secs(900)).await;
        let after = now_millis();

        let cred = store.get("a").await.unwrap();
        assert_eq!(
            (cred.access.as_str(), cred.refresh.as_str()),
            ("at_new", "rt_new")
        );
        assert!((before + 3_600_000..=after + 3_600_000).contains(&cred.expires));
        let bodies = endpoint.request_bodies();
        assert_eq!(bodies.len(), 1);
        assert!(bodies[0].contains("refresh_token=rt_a"));
        assert_eq!(pool.health().await["accounts_available"], 1);
    }

    /// Records only `pool_credential_save_failures_total`.
    #[derive(Default)]
    struct SaveFailures(Arc<AtomicU64>);

    impl metrics::Recorder for SaveFailures {
        fn describe_counter(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}
        fn describe_gauge(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}
        fn describe_histogram(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}
        fn register_counter(&self, key: &Key, _: &Metadata<'_>) -> Counter {
            if key.name() == "pool_credential_save_failures_total" {
                Counter::from_arc(self.0.clone())
            } else {
                Counter::noop()
            }
        }
        fn register_gauge(&self, _: &Key, _: &Metadata<'_>) -> Gauge {
            Gauge::noop()
        }
        fn register_histogram(&self, _: &Key, _: &Metadata<'_>) -> Histogram {
            Histogram::noop()
        }
    }

    /// A restart loads the file, so tokens that could not be saved have to reach
    /// it as soon as writing works again, not at the next refresh hours later.
    #[tokio::test]
    async fn next_cycle_saves_tokens_that_an_earlier_write_could_not() {
        let endpoint = MockTokenEndpoint::start(
            200,
            r#"{"access_token":"at_new","refresh_token":"rt_new","expires_in":28800}"#,
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", now_millis() + 1000)]).await;
        let pool = test_pool(store, &endpoint);
        let failures = SaveFailures::default();
        let _recording = metrics::set_default_local_recorder(&failures);
        // Without its directory, the file can't be written.
        std::fs::remove_dir_all(dir.path()).unwrap();

        refresh_cycle(&pool, Duration::from_secs(900)).await;
        refresh_cycle(&pool, Duration::from_secs(900)).await;
        let failures_reported = failures.0.load(Ordering::SeqCst);
        assert_eq!(
            failures_reported, 3,
            "the refresh and the retry in each of two cycles"
        );
        assert_eq!(pool.select().await.unwrap().access_token, "at_new");

        std::fs::create_dir(dir.path()).unwrap();
        refresh_cycle(&pool, Duration::from_secs(900)).await;

        let after_restart = CredentialStore::load(dir.path().join("credentials.json"))
            .await
            .unwrap();
        assert_eq!(after_restart.get("a").await.unwrap().refresh, "rt_new");

        // Nothing is left to save, so a write that would fail isn't tried.
        std::fs::remove_dir_all(dir.path()).unwrap();
        refresh_cycle(&pool, Duration::from_secs(900)).await;
        assert_eq!(failures.0.load(Ordering::SeqCst), failures_reported);
        assert_eq!(endpoint.request_bodies().len(), 1);
    }

    #[tokio::test]
    async fn refresh_cycle_disables_account_on_invalid_grant() {
        let endpoint = MockTokenEndpoint::start(400, r#"{"error":"invalid_grant"}"#).await;
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", now_millis() + 1000)]).await;
        let pool = test_pool(store.clone(), &endpoint);

        refresh_cycle(&pool, Duration::from_secs(900)).await;

        assert_eq!(
            pool.health().await["accounts"],
            serde_json::json!([{"id": "a", "status": "disabled"}])
        );
        assert_eq!(store.get("a").await.unwrap().access, "at_a");
    }

    #[tokio::test]
    async fn refresh_cycle_leaves_account_available_on_transient_failure() {
        let endpoint = MockTokenEndpoint::start(503, r#"{"error":"overloaded"}"#).await;
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", now_millis() + 1000)]).await;
        let pool = test_pool(store.clone(), &endpoint);

        refresh_cycle(&pool, Duration::from_secs(900)).await;

        assert_eq!(endpoint.request_bodies().len(), 1);
        assert_eq!(
            pool.health().await["accounts"],
            serde_json::json!([{"id": "a", "status": "available"}])
        );
        assert_eq!(store.get("a").await.unwrap().access, "at_a");
    }

    #[tokio::test]
    async fn refresh_cycle_keeps_account_on_unusable_success() {
        let endpoint =
            MockTokenEndpoint::start(200, r#"{"access_token":"at_new","expires_in":3600}"#).await;
        let dir = tempfile::tempdir().unwrap();
        let expires = now_millis() + 1000;
        let store = test_store(&dir, &[("a", expires)]).await;
        let pool = test_pool(store.clone(), &endpoint);

        refresh_cycle(&pool, Duration::from_secs(900)).await;

        assert_eq!(endpoint.request_bodies().len(), 1);
        assert_eq!(
            pool.health().await["accounts"],
            serde_json::json!([{"id": "a", "status": "available"}])
        );
        let cred = store.get("a").await.unwrap();
        assert_eq!(
            (cred.access.as_str(), cred.refresh.as_str(), cred.expires),
            ("at_a", "rt_a", expires)
        );
    }
}
