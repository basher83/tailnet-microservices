//! Proactive background token refresh
//!
//! Spawns a periodic task that checks all accounts and refreshes tokens
//! approaching expiration. This prevents most request-time refresh latency.
//! The background task runs independently of the request path.

use std::sync::Arc;
use std::time::Duration;

use tracing::{debug, info, warn};

use crate::pool::{AccountStatus, Pool, refresh_failure_is_permanent};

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

/// Run one refresh cycle: check all accounts and refresh expiring tokens.
async fn refresh_cycle(pool: &Pool, threshold: Duration) {
    let ids = pool.account_ids().await;
    let store = pool.credential_store();
    let client = pool.http_client();
    let threshold_millis = threshold.as_millis() as u64;

    let now_millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    for id in &ids {
        match pool.status(id).await {
            Some(AccountStatus::Available) | Some(AccountStatus::CoolingDown { .. }) => {}
            Some(AccountStatus::Disabled) | None => continue,
        }

        let credential = match store.get(id).await {
            Some(c) => c,
            None => continue,
        };

        // Skip if token is not expiring within threshold
        if credential.expires > now_millis + threshold_millis {
            continue;
        }

        debug!(
            account_id = id,
            "token expiring within threshold, refreshing"
        );

        match anthropic_auth::refresh_token_at(client, pool.token_endpoint(), &credential.refresh)
            .await
        {
            Ok(token_response) => {
                let new_expires = now_millis + (token_response.expires_in * 1000);
                if let Err(e) = store
                    .update_token(
                        id,
                        token_response.access_token,
                        token_response.refresh_token,
                        new_expires,
                    )
                    .await
                {
                    warn!(account_id = id, error = %e, "failed to persist refreshed token");
                }
                metrics::counter!("pool_token_refreshes_total", "account_id" => id.to_string(), "result" => "success")
                    .increment(1);
                info!(account_id = id, "background token refresh succeeded");
            }
            Err(e) if refresh_failure_is_permanent(&e) => {
                metrics::counter!("pool_token_refreshes_total", "account_id" => id.to_string(), "result" => "failure")
                    .increment(1);
                warn!(account_id = id, error = %e, "refresh token rejected, disabling account");
                pool.set_status(id, AccountStatus::Disabled).await;
            }
            Err(e) => {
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
    use anthropic_auth::{Credential, CredentialStore};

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

    fn now_millis() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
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
