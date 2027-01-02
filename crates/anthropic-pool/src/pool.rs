//! Pool state machine and round-robin account selection
//!
//! The pool holds per-account status (Available, CoolingDown, Disabled) and selects
//! accounts round-robin. The credential store is the single source of truth for
//! token data; the pool reads credentials at selection time.
//!
//! Cooldown transitions happen automatically: when a CoolingDown account is checked
//! and its cooldown has expired, it transitions back to Available without explicit action.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anthropic_auth::CredentialStore;
use provider::ErrorClassification;
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, info, warn};

use crate::error::{Error, Result};
use crate::refresh::RefreshOutcome;

/// A request refreshes a token that expires within this window before using it.
const INLINE_REFRESH_THRESHOLD: Duration = Duration::from_secs(60);

/// Runtime status of a pool account.
///
/// Transitions:
/// - Available → CoolingDown (quota exhausted 429)
/// - Available → Disabled (401/403 on the current token)
/// - CoolingDown → Available (cooldown expired)
/// - CoolingDown → Disabled (refresh failure while cooling)
/// - Disabled → Available (`add_account` with the same ID) or removed by admin
///
/// The background refresh task never retries a Disabled account's refresh
/// token; only `add_account` (or a process restart) makes it Available again.
#[derive(Debug, Clone)]
pub enum AccountStatus {
    Available,
    CoolingDown { until: Instant },
    Disabled,
}

impl AccountStatus {
    /// Status label for health/logging.
    pub fn label(&self) -> &'static str {
        match self {
            AccountStatus::Available => "available",
            AccountStatus::CoolingDown { .. } => "cooling_down",
            AccountStatus::Disabled => "disabled",
        }
    }
}

/// A selected account with its access token, ready for a request.
#[derive(Debug)]
pub struct SelectedAccount {
    pub id: String,
    pub access_token: String,
}

/// Subscription pool managing multiple OAuth accounts.
///
/// Uses an `AtomicUsize` for the round-robin index and `RwLock` for the account
/// list and status map. The credential store is shared via `Arc` and provides
/// the token data.
pub struct Pool {
    account_ids: RwLock<Vec<String>>,
    statuses: RwLock<HashMap<String, AccountStatus>>,
    next_index: AtomicUsize,
    cooldown_duration: Duration,
    credential_store: std::sync::Arc<CredentialStore>,
    http_client: reqwest::Client,
    /// OAuth token endpoint used for inline and background refresh. Always
    /// `anthropic_auth::TOKEN_ENDPOINT` in production; tests point it at a local
    /// mock server.
    token_endpoint: String,
    /// One lock per account, held by whichever refresh is in flight. See
    /// `Pool::refresh_if_expiring`.
    refresh_locks: std::sync::Mutex<HashMap<String, std::sync::Arc<Mutex<()>>>>,
    /// Lets one rejection be judged at a time. See `Pool::disable_if_current`.
    rejection_check: Mutex<()>,
}

/// Whether a token-refresh failure is permanent (the refresh token is revoked or
/// invalid) versus transient (network blip, 5xx, rate-limit).
///
/// Permanent failures disable the account; transient failures leave its status
/// unchanged so a later request or the background refresh task can retry. The
/// inline (`select`) and background (`refresh_cycle`) paths share this one
/// classifier, so they always agree on what counts as fatal.
pub(crate) fn refresh_failure_is_permanent(err: &anthropic_auth::Error) -> bool {
    matches!(err, anthropic_auth::Error::InvalidCredentials(_))
}

impl Pool {
    /// Create a new pool backed by the given credential store.
    ///
    /// `account_ids` is the initial list of accounts to manage. Each must have
    /// a corresponding entry in the credential store. Accounts start as Available.
    pub fn new(
        account_ids: Vec<String>,
        cooldown_duration: Duration,
        credential_store: std::sync::Arc<CredentialStore>,
        http_client: reqwest::Client,
    ) -> Self {
        let statuses: HashMap<String, AccountStatus> = account_ids
            .iter()
            .map(|id| (id.clone(), AccountStatus::Available))
            .collect();
        info!(accounts = account_ids.len(), "pool initialized");
        Self {
            account_ids: RwLock::new(account_ids),
            statuses: RwLock::new(statuses),
            next_index: AtomicUsize::new(0),
            cooldown_duration,
            credential_store,
            http_client,
            token_endpoint: anthropic_auth::TOKEN_ENDPOINT.to_string(),
            refresh_locks: std::sync::Mutex::new(HashMap::new()),
            rejection_check: Mutex::new(()),
        }
    }

    /// Redirect token refresh to a local mock endpoint.
    #[cfg(test)]
    pub(crate) fn with_token_endpoint(mut self, token_endpoint: impl Into<String>) -> Self {
        self.token_endpoint = token_endpoint.into();
        self
    }

    /// OAuth token endpoint used for refresh.
    pub(crate) fn token_endpoint(&self) -> &str {
        &self.token_endpoint
    }

    /// The lock that admits one token refresh at a time for this account.
    pub(crate) fn refresh_lock(&self, account_id: &str) -> std::sync::Arc<Mutex<()>> {
        self.refresh_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(account_id.to_string())
            .or_default()
            .clone()
    }

    /// Select the next available account via round-robin.
    ///
    /// Scans all accounts starting from `next_index`. Expired cooldowns are
    /// transitioned to Available automatically. If a selected account's token
    /// expires within 60 seconds, attempts an inline refresh; a permanent
    /// rejection (invalid_grant / 401 / 403) disables the account, while a
    /// transient failure leaves it Available, and the scan continues either way.
    ///
    /// Returns `PoolExhausted` with pool counts if no account is available.
    pub async fn select(&self) -> Result<SelectedAccount> {
        // A copy, so a refresh below does not hold up adding or removing accounts.
        let ids = self.account_ids().await;
        let n = ids.len();
        if n == 0 {
            return Err(Error::PoolExhausted(
                self.exhausted_message(0, 0, 0, 0).await,
            ));
        }

        let start = self.next_index.fetch_add(1, Ordering::Relaxed) % n;

        for offset in 0..n {
            let idx = (start + offset) % n;
            let id = &ids[idx];

            // Check and possibly transition status
            let available = {
                let mut statuses = self.statuses.write().await;
                let status = statuses.get(id);
                match status {
                    Some(AccountStatus::Available) => true,
                    Some(AccountStatus::CoolingDown { until }) => {
                        if Instant::now() >= *until {
                            info!(account_id = id, "cooldown expired, account available again");
                            statuses.insert(id.clone(), AccountStatus::Available);
                            true
                        } else {
                            false
                        }
                    }
                    Some(AccountStatus::Disabled) | None => false,
                }
            };

            if !available {
                continue;
            }

            // Request-time refresh: if the token expires within 60 seconds, refresh inline
            match self.refresh_if_expiring(id, INLINE_REFRESH_THRESHOLD).await {
                RefreshOutcome::NotExpiring { access_token } => {
                    return Ok(SelectedAccount {
                        id: id.clone(),
                        access_token,
                    });
                }
                RefreshOutcome::Refreshed { access_token } => {
                    info!(account_id = id, "inline token refresh succeeded");
                    return Ok(SelectedAccount {
                        id: id.clone(),
                        access_token,
                    });
                }
                RefreshOutcome::NoCredential => {
                    warn!(
                        account_id = id,
                        "account in pool but not in credential store, disabling"
                    );
                    self.set_status(id, AccountStatus::Disabled).await;
                }
                RefreshOutcome::Failed(e) if refresh_failure_is_permanent(&e) => {
                    warn!(account_id = id, error = %e, "inline refresh rejected (permanent), disabling account");
                    self.set_status(id, AccountStatus::Disabled).await;
                }
                // Transient failure: do not disable. Skip this account for this
                // selection; it stays Available so the next request or the
                // background refresh task can retry.
                RefreshOutcome::Failed(e) => {
                    warn!(account_id = id, error = %e, "inline refresh failed (transient), skipping account this round");
                }
                RefreshOutcome::OtherCallerFailed => {
                    debug!(
                        account_id = id,
                        "account busy or refresh by another caller failed, skipping account this round"
                    );
                }
            }
        }

        // All accounts exhausted
        let (total, available, cooling, disabled) = self.count_statuses().await;
        Err(Error::PoolExhausted(
            self.exhausted_message(total, available, cooling, disabled)
                .await,
        ))
    }

    /// Report an error classification for an account, triggering state transitions.
    ///
    /// - QuotaExceeded → CoolingDown for cooldown_duration
    /// - Permanent → Disabled, if `access_token`, the token the failed request
    ///   carried, is still the account's token
    /// - Transient → no change
    pub async fn report_error(
        &self,
        account_id: &str,
        access_token: &str,
        classification: ErrorClassification,
    ) {
        match classification {
            ErrorClassification::QuotaExceeded => {
                let until = Instant::now() + self.cooldown_duration;
                info!(
                    account_id,
                    cooldown_secs = self.cooldown_duration.as_secs(),
                    "account entering cooldown (quota exhausted)"
                );
                self.set_status(account_id, AccountStatus::CoolingDown { until })
                    .await;
            }
            ErrorClassification::Permanent => {
                self.disable_if_current(account_id, access_token).await;
            }
            ErrorClassification::Transient => {
                debug!(account_id, "transient error, no pool action");
            }
        }
    }

    /// Disable the account, unless a refresh has replaced `access_token` or is
    /// about to. The rejection then says nothing about the new token, and the
    /// next request finds out whether that one works.
    async fn disable_if_current(&self, account_id: &str, access_token: &str) {
        // Without this, a rejection could find the refresh lock held by another
        // rejection and take that for a refresh.
        let _one_at_a_time = self.rejection_check.lock().await;
        // Held to the end, so no refresh starts between the check and the change.
        let lock = self.refresh_lock(account_id);
        let Ok(_guard) = lock.try_lock() else {
            info!(
                account_id,
                "rejected during a token refresh, account not disabled"
            );
            return;
        };
        match self.credential_store.get(account_id).await {
            Some(credential) if credential.access != access_token => {
                info!(
                    account_id,
                    "rejected token has since been replaced, account not disabled"
                );
            }
            Some(_) | None => {
                warn!(account_id, "account disabled (permanent error)");
                self.set_status(account_id, AccountStatus::Disabled).await;
            }
        }
    }

    /// Add a new account to the pool. Starts as Available.
    pub async fn add_account(&self, account_id: String) {
        let mut ids = self.account_ids.write().await;
        if !ids.contains(&account_id) {
            ids.push(account_id.clone());
        }
        self.statuses
            .write()
            .await
            .insert(account_id.clone(), AccountStatus::Available);
        info!(account_id, "account added to pool");
    }

    /// Remove an account from the pool.
    pub async fn remove_account(&self, account_id: &str) {
        let mut ids = self.account_ids.write().await;
        ids.retain(|id| id != account_id);
        self.statuses.write().await.remove(account_id);
        info!(account_id, "account removed from pool");
    }

    /// Pool health summary for the health endpoint.
    ///
    /// Returns a JSON value with per-account status and overall pool health.
    /// Status mapping: all available → healthy, some available → degraded,
    /// none available → unhealthy.
    pub async fn health(&self) -> serde_json::Value {
        let ids = self.account_ids.read().await;
        let statuses = self.statuses.read().await;
        let now = Instant::now();

        let mut accounts = Vec::new();
        let mut available_count = 0usize;
        let mut cooling_count = 0usize;
        let mut disabled_count = 0usize;

        for id in ids.iter() {
            let status = statuses.get(id);
            match status {
                Some(AccountStatus::Available) => {
                    available_count += 1;
                    accounts.push(serde_json::json!({
                        "id": id,
                        "status": "available"
                    }));
                }
                Some(AccountStatus::CoolingDown { until }) => {
                    let remaining = if *until > now {
                        (*until - now).as_secs()
                    } else {
                        0
                    };
                    cooling_count += 1;
                    accounts.push(serde_json::json!({
                        "id": id,
                        "status": "cooling_down",
                        "cooldown_remaining_secs": remaining
                    }));
                }
                Some(AccountStatus::Disabled) => {
                    disabled_count += 1;
                    accounts.push(serde_json::json!({
                        "id": id,
                        "status": "disabled"
                    }));
                }
                None => {
                    disabled_count += 1;
                    accounts.push(serde_json::json!({
                        "id": id,
                        "status": "disabled"
                    }));
                }
            }
        }

        let total = ids.len();
        let pool_status = if available_count == total && total > 0 {
            "healthy"
        } else if available_count > 0 {
            "degraded"
        } else {
            "unhealthy"
        };

        serde_json::json!({
            "status": pool_status,
            "accounts_total": total,
            "accounts_available": available_count,
            "accounts_cooling_down": cooling_count,
            "accounts_disabled": disabled_count,
            "accounts": accounts
        })
    }

    /// Get the credential store reference.
    pub fn credential_store(&self) -> &std::sync::Arc<CredentialStore> {
        &self.credential_store
    }

    /// Get the HTTP client reference.
    pub fn http_client(&self) -> &reqwest::Client {
        &self.http_client
    }

    /// Get a snapshot of all account IDs.
    pub async fn account_ids(&self) -> Vec<String> {
        self.account_ids.read().await.clone()
    }

    /// Current status of an account, or `None` if the pool does not track it.
    pub(crate) async fn status(&self, account_id: &str) -> Option<AccountStatus> {
        self.statuses.read().await.get(account_id).cloned()
    }

    /// Set an account's status directly (used when a refresh is rejected).
    pub async fn set_status(&self, account_id: &str, status: AccountStatus) {
        self.statuses
            .write()
            .await
            .insert(account_id.to_string(), status);
    }

    /// Count accounts by status.
    async fn count_statuses(&self) -> (usize, usize, usize, usize) {
        let ids = self.account_ids.read().await;
        let statuses = self.statuses.read().await;
        let now = Instant::now();
        let total = ids.len();
        let mut available = 0usize;
        let mut cooling = 0usize;
        let mut disabled = 0usize;

        for id in ids.iter() {
            match statuses.get(id) {
                Some(AccountStatus::Available) => available += 1,
                Some(AccountStatus::CoolingDown { until }) => {
                    if now >= *until {
                        available += 1;
                    } else {
                        cooling += 1;
                    }
                }
                Some(AccountStatus::Disabled) | None => disabled += 1,
            }
        }
        (total, available, cooling, disabled)
    }

    /// Build the exhausted error message JSON.
    async fn exhausted_message(
        &self,
        total: usize,
        available: usize,
        cooling: usize,
        disabled: usize,
    ) -> String {
        serde_json::json!({
            "error": {
                "type": "pool_exhausted",
                "message": "All accounts exhausted",
                "pool": {
                    "accounts_total": total,
                    "accounts_available": available,
                    "accounts_cooling_down": cooling,
                    "accounts_disabled": disabled
                }
            }
        })
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_token_endpoint::{self, MockTokenEndpoint};
    use anthropic_auth::Credential;
    use std::sync::Arc;

    /// Create a credential store with test accounts.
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

    /// Expiration far in the future (year 2100).
    fn future_expiry() -> u64 {
        4_102_444_800_000
    }

    /// Expiration in the past.
    fn past_expiry() -> u64 {
        1_000_000_000
    }

    #[tokio::test]
    async fn round_robin_cycles_through_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry()), ("b", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into(), "b".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        let s1 = pool.select().await.unwrap();
        let s2 = pool.select().await.unwrap();
        let s3 = pool.select().await.unwrap();

        assert_eq!(s1.id, "a");
        assert_eq!(s2.id, "b");
        assert_eq!(s3.id, "a");
    }

    #[tokio::test]
    async fn skips_cooling_down_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(
            &dir,
            &[
                ("a", future_expiry()),
                ("b", future_expiry()),
                ("c", future_expiry()),
            ],
        )
        .await;
        let pool = Pool::new(
            vec!["a".into(), "b".into(), "c".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        // Put "a" in cooldown
        pool.report_error("a", "at_a", ErrorClassification::QuotaExceeded)
            .await;

        // Selections should skip "a"
        let s1 = pool.select().await.unwrap();
        let s2 = pool.select().await.unwrap();
        assert_ne!(s1.id, "a");
        assert_ne!(s2.id, "a");
    }

    #[tokio::test]
    async fn skips_disabled_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry()), ("b", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into(), "b".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        pool.report_error("a", "at_a", ErrorClassification::Permanent)
            .await;

        // All selections should be "b"
        for _ in 0..5 {
            let s = pool.select().await.unwrap();
            assert_eq!(s.id, "b");
        }
    }

    #[tokio::test]
    async fn expired_cooldown_transitions_to_available() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into()],
            Duration::from_secs(0), // Zero cooldown for testing
            store,
            reqwest::Client::new(),
        );

        pool.report_error("a", "at_a", ErrorClassification::QuotaExceeded)
            .await;

        // Cooldown is 0 seconds, so it should be expired immediately
        // (Instant::now() >= until since until = now + 0)
        // Small sleep to ensure time advances past the instant
        tokio::time::sleep(Duration::from_millis(1)).await;

        let s = pool.select().await.unwrap();
        assert_eq!(s.id, "a");
    }

    #[tokio::test]
    async fn all_exhausted_returns_error_with_counts() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry()), ("b", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into(), "b".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        pool.report_error("a", "at_a", ErrorClassification::QuotaExceeded)
            .await;
        pool.report_error("b", "at_b", ErrorClassification::Permanent)
            .await;

        let err = pool.select().await.unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("pool_exhausted"), "error: {msg}");

        let json: serde_json::Value =
            serde_json::from_str(msg.strip_prefix("pool exhausted: ").unwrap_or(&msg)).unwrap();
        assert_eq!(json["error"]["pool"]["accounts_total"], 2);
        assert_eq!(json["error"]["pool"]["accounts_available"], 0);
        assert_eq!(json["error"]["pool"]["accounts_cooling_down"], 1);
        assert_eq!(json["error"]["pool"]["accounts_disabled"], 1);
    }

    #[tokio::test]
    async fn empty_pool_returns_exhausted() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[]).await;
        let pool = Pool::new(
            vec![],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        let err = pool.select().await.unwrap_err();
        assert!(err.to_string().contains("pool_exhausted"));
    }

    #[tokio::test]
    async fn report_error_quota_sets_cooling_down() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        pool.report_error("a", "at_a", ErrorClassification::QuotaExceeded)
            .await;

        let health = pool.health().await;
        assert_eq!(health["accounts_cooling_down"], 1);
    }

    #[tokio::test]
    async fn report_error_permanent_sets_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        pool.report_error("a", "at_a", ErrorClassification::Permanent)
            .await;

        let health = pool.health().await;
        assert_eq!(health["accounts_disabled"], 1);
    }

    #[tokio::test]
    async fn report_error_transient_no_change() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        pool.report_error("a", "at_a", ErrorClassification::Transient)
            .await;

        let health = pool.health().await;
        assert_eq!(health["accounts_available"], 1);
    }

    #[tokio::test]
    async fn add_and_remove_account() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        pool.add_account("b".into()).await;
        let ids = pool.account_ids().await;
        assert_eq!(ids.len(), 2);

        pool.remove_account("a").await;
        let ids = pool.account_ids().await;
        assert_eq!(ids, vec!["b"]);
    }

    #[tokio::test]
    async fn add_account_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        pool.add_account("a".into()).await;
        let ids = pool.account_ids().await;
        assert_eq!(ids.len(), 1);
    }

    #[tokio::test]
    async fn health_all_available_is_healthy() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry()), ("b", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into(), "b".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        let health = pool.health().await;
        assert_eq!(health["status"], "healthy");
        assert_eq!(health["accounts_total"], 2);
        assert_eq!(health["accounts_available"], 2);
    }

    #[tokio::test]
    async fn health_some_available_is_degraded() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry()), ("b", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into(), "b".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        pool.report_error("a", "at_a", ErrorClassification::QuotaExceeded)
            .await;

        let health = pool.health().await;
        assert_eq!(health["status"], "degraded");
    }

    #[tokio::test]
    async fn health_none_available_is_unhealthy() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        pool.report_error("a", "at_a", ErrorClassification::Permanent)
            .await;

        let health = pool.health().await;
        assert_eq!(health["status"], "unhealthy");
    }

    #[tokio::test]
    async fn health_empty_pool_is_unhealthy() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[]).await;
        let pool = Pool::new(
            vec![],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        let health = pool.health().await;
        assert_eq!(health["status"], "unhealthy");
        assert_eq!(health["accounts_total"], 0);
    }

    #[tokio::test]
    async fn health_cooling_down_shows_remaining_secs() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("a", future_expiry())]).await;
        let pool = Pool::new(
            vec!["a".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        pool.report_error("a", "at_a", ErrorClassification::QuotaExceeded)
            .await;

        let health = pool.health().await;
        let accounts = health["accounts"].as_array().unwrap();
        let acct = &accounts[0];
        assert_eq!(acct["status"], "cooling_down");
        // Should have a positive cooldown_remaining_secs
        let remaining = acct["cooldown_remaining_secs"].as_u64().unwrap();
        assert!(remaining > 0, "remaining should be > 0, got {remaining}");
    }

    #[tokio::test]
    async fn select_returns_access_token_from_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(&dir, &[("acct-1", future_expiry())]).await;
        let pool = Pool::new(
            vec!["acct-1".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        let selected = pool.select().await.unwrap();
        assert_eq!(selected.id, "acct-1");
        assert_eq!(selected.access_token, "at_acct-1");
    }

    #[tokio::test]
    async fn select_disables_account_missing_from_store() {
        let dir = tempfile::tempdir().unwrap();
        // Pool knows about "ghost" but store doesn't have it
        let store = test_store(&dir, &[("real", future_expiry())]).await;
        let pool = Pool::new(
            vec!["ghost".into(), "real".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        );

        // First select should skip "ghost" (disabled) and return "real"
        let s = pool.select().await.unwrap();
        assert_eq!(s.id, "real");

        // Verify ghost is now disabled
        let health = pool.health().await;
        assert_eq!(health["accounts_disabled"], 1);
    }

    #[test]
    fn refresh_failure_invalid_credentials_is_permanent() {
        assert!(refresh_failure_is_permanent(
            &anthropic_auth::Error::InvalidCredentials("revoked".into())
        ));
    }

    #[test]
    fn refresh_failure_http_is_transient() {
        // A network/transport failure must NOT be treated as fatal.
        assert!(!refresh_failure_is_permanent(&anthropic_auth::Error::Http(
            "connection reset".into()
        )));
    }

    #[test]
    fn refresh_failure_token_exchange_is_transient() {
        // A non-credential token-endpoint error (5xx/429/other) is transient.
        assert!(!refresh_failure_is_permanent(
            &anthropic_auth::Error::TokenExchange("token refresh returned 503".into())
        ));
    }

    /// Pool of an expiring account and a valid account, refreshing against `endpoint`.
    async fn pool_with_expired_and_valid(
        dir: &tempfile::TempDir,
        endpoint: &MockTokenEndpoint,
    ) -> (Pool, Arc<CredentialStore>) {
        let store = test_store(
            dir,
            &[("expired", past_expiry()), ("valid", future_expiry())],
        )
        .await;
        let pool = Pool::new(
            vec!["expired".into(), "valid".into()],
            Duration::from_secs(7200),
            store.clone(),
            mock_token_endpoint::client(),
        )
        .with_token_endpoint(&endpoint.url);
        (pool, store)
    }

    #[tokio::test]
    async fn inline_refresh_success_returns_and_persists_new_token() {
        let endpoint = MockTokenEndpoint::start(
            200,
            r#"{"access_token":"at_new","refresh_token":"rt_new","expires_in":3600}"#,
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let (pool, store) = pool_with_expired_and_valid(&dir, &endpoint).await;

        let now_millis = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64
        };
        let before = now_millis();
        let s = pool.select().await.unwrap();
        let after = now_millis();
        assert_eq!(
            (s.id.as_str(), s.access_token.as_str()),
            ("expired", "at_new")
        );

        let cred = store.get("expired").await.unwrap();
        assert_eq!(
            (cred.access.as_str(), cred.refresh.as_str()),
            ("at_new", "rt_new")
        );
        assert!((before + 3_600_000..=after + 3_600_000).contains(&cred.expires));
        let bodies = endpoint.request_bodies();
        assert_eq!(bodies.len(), 1);
        assert!(bodies[0].contains("grant_type=refresh_token"));
        assert!(bodies[0].contains("refresh_token=rt_expired"));
    }

    #[tokio::test]
    async fn inline_refresh_only_for_tokens_expiring_within_sixty_seconds() {
        let endpoint = MockTokenEndpoint::start(
            200,
            r#"{"access_token":"at_new","refresh_token":"rt_new","expires_in":3600}"#,
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let now_millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let store = test_store(
            &dir,
            &[
                ("soon", now_millis + 30_000),
                ("later", now_millis + 90_000),
            ],
        )
        .await;
        let pool = Pool::new(
            vec!["soon".into(), "later".into()],
            Duration::from_secs(7200),
            store,
            mock_token_endpoint::client(),
        )
        .with_token_endpoint(&endpoint.url);

        let first = pool.select().await.unwrap();
        let second = pool.select().await.unwrap();

        assert_eq!(
            [
                (first.id.as_str(), first.access_token.as_str()),
                (second.id.as_str(), second.access_token.as_str()),
            ],
            [("soon", "at_new"), ("later", "at_later")]
        );
        let bodies = endpoint.request_bodies();
        assert_eq!(bodies.len(), 1);
        assert!(bodies[0].contains("refresh_token=rt_soon"));
    }

    #[tokio::test]
    async fn inline_refresh_invalid_grant_disables_account() {
        // Anthropic reports a revoked refresh token as HTTP 400 invalid_grant.
        let endpoint = MockTokenEndpoint::start(400, r#"{"error":"invalid_grant"}"#).await;
        let dir = tempfile::tempdir().unwrap();
        let (pool, _store) = pool_with_expired_and_valid(&dir, &endpoint).await;

        let s = pool.select().await.unwrap();
        assert_eq!(s.id, "valid");
        assert_eq!(endpoint.request_bodies().len(), 1);
        assert_eq!(
            pool.health().await["accounts"],
            serde_json::json!([
                {"id": "expired", "status": "disabled"},
                {"id": "valid", "status": "available"}
            ])
        );
    }

    #[tokio::test]
    async fn inline_refresh_transient_failure_keeps_account_available() {
        let endpoint = MockTokenEndpoint::start(503, r#"{"error":"overloaded"}"#).await;
        let dir = tempfile::tempdir().unwrap();
        let (pool, store) = pool_with_expired_and_valid(&dir, &endpoint).await;

        let s = pool.select().await.unwrap();
        assert_eq!(s.id, "valid");
        assert_eq!(endpoint.request_bodies().len(), 1);
        assert_eq!(
            pool.health().await["accounts"],
            serde_json::json!([
                {"id": "expired", "status": "available"},
                {"id": "valid", "status": "available"}
            ])
        );
        assert_eq!(store.get("expired").await.unwrap().access, "at_expired");
    }
}
