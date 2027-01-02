//! A refresh token works once. These tests cover what else can happen to an
//! account while its refresh is in flight. Each one uses a pool with a single
//! account, where disabling that account is a full outage.

use std::sync::Arc;
use std::time::Duration;

use anthropic_auth::{Credential, CredentialStore};

use super::refresh_cycle;
use crate::Pool;
use crate::mock_token_endpoint::{self, RotatingTokenEndpoint};

const BACKGROUND_THRESHOLD: Duration = Duration::from_secs(900);

/// Pool holding only account `a`, whose token expires in 30 seconds, so both
/// requests and the background task want to refresh it.
async fn single_account_pool(
    dir: &tempfile::TempDir,
    token_endpoint: &str,
    client: reqwest::Client,
) -> Arc<Pool> {
    let store = CredentialStore::load(dir.path().join("credentials.json"))
        .await
        .unwrap();
    let now_millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    store
        .add(
            "a".into(),
            Credential {
                credential_type: "oauth".into(),
                refresh: "rt_a".into(),
                access: "at_a".into(),
                expires: now_millis + 30_000,
            },
        )
        .await
        .unwrap();
    Arc::new(
        Pool::new(
            vec!["a".into()],
            Duration::from_secs(7200),
            Arc::new(store),
            client,
        )
        .with_token_endpoint(token_endpoint),
    )
}

/// Account `a` is available, and the stored tokens are the ones the endpoint
/// issued for the only refresh it received.
async fn assert_refreshed_once(pool: &Pool, endpoint: &RotatingTokenEndpoint) {
    assert_eq!(
        pool.health().await["accounts"],
        serde_json::json!([{"id": "a", "status": "available"}])
    );
    let stored = pool.credential_store().get("a").await.unwrap();
    assert_eq!(
        (stored.access.as_str(), stored.refresh.as_str()),
        ("at_1", "rt_1")
    );
    assert_eq!(endpoint.refresh_tokens_received(), ["rt_a"]);
}

#[tokio::test]
async fn concurrent_requests_share_one_refresh() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, mock_token_endpoint::client()).await;
    endpoint.release();

    let (first, second) = tokio::join!(pool.select(), pool.select());

    assert_eq!(first.unwrap().access_token, "at_1");
    assert_eq!(second.unwrap().access_token, "at_1");
    assert_refreshed_once(&pool, &endpoint).await;
}

#[tokio::test]
async fn request_during_background_refresh_uses_its_token() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, mock_token_endpoint::client()).await;
    endpoint.release();

    let ((), selected) = tokio::join!(refresh_cycle(&pool, BACKGROUND_THRESHOLD), pool.select());

    assert_eq!(selected.unwrap().access_token, "at_1");
    assert_refreshed_once(&pool, &endpoint).await;
}

#[tokio::test]
async fn background_cycle_during_request_refresh_does_not_refresh_again() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, mock_token_endpoint::client()).await;
    endpoint.release();

    let (selected, ()) = tokio::join!(pool.select(), refresh_cycle(&pool, BACKGROUND_THRESHOLD));

    assert_eq!(selected.unwrap().access_token, "at_1");
    assert_refreshed_once(&pool, &endpoint).await;
}

/// A client that disconnects drops its request future. The endpoint has
/// already retired the old refresh token by then, so the new one must still be
/// stored.
#[tokio::test]
async fn client_disconnect_mid_refresh_keeps_the_new_token() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, mock_token_endpoint::client()).await;

    tokio::select! {
        _ = pool.select() => panic!("the endpoint is still holding its response"),
        () = endpoint.wait_for_requests(1) => {}
    }
    endpoint.release();

    let selected = pool.select().await;

    assert_eq!(selected.unwrap().access_token, "at_1");
    assert_refreshed_once(&pool, &endpoint).await;
}

/// The endpoint can retire the old token and answer late. The request stops
/// waiting, but the new token must still be stored when it arrives.
#[tokio::test]
async fn late_answer_is_stored_after_the_request_gives_up() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, client).await;

    let waiting = tokio::spawn({
        let pool = pool.clone();
        async move { pool.select().await }
    });
    endpoint.wait_for_requests(1).await;
    // Paused, Tokio's clock jumps to the moment the request stops waiting.
    tokio::time::pause();
    assert!(waiting.await.unwrap().is_err());
    tokio::time::resume();
    endpoint.release();

    let selected = pool.select().await;

    assert_eq!(selected.unwrap().access_token, "at_1");
    assert_refreshed_once(&pool, &endpoint).await;
}

/// An endpoint that never answers must not hold requests for longer than one
/// wait each, and must not block later refreshes for good.
#[tokio::test]
async fn unanswered_refresh_releases_requests_and_is_retried() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, client).await;

    let waiting = tokio::spawn({
        let pool = pool.clone();
        async move { tokio::join!(pool.select(), pool.select(), pool.select()) }
    });
    endpoint.wait_for_requests(1).await;
    tokio::time::pause();
    let results = tokio::time::timeout(Duration::from_secs(45), waiting)
        .await
        .expect("no request waits longer than 45 seconds")
        .unwrap();

    assert!(results.0.is_err() && results.1.is_err() && results.2.is_err());
    assert_eq!(
        pool.health().await["accounts"],
        serde_json::json!([{"id": "a", "status": "available"}])
    );

    tokio::time::sleep(Duration::from_secs(180)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            _ = pool.select() => panic!("the endpoint is still holding its response"),
            () = endpoint.wait_for_requests(2) => {}
        }
    })
    .await
    .expect("a later request refreshes again");
}

/// Adding an account is how an operator recovers from failing refreshes, so it
/// must work while one is in flight, and must not stall `/health`.
#[tokio::test]
async fn account_can_be_added_while_a_refresh_is_in_flight() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, mock_token_endpoint::client()).await;

    tokio::select! {
        _ = pool.select() => panic!("the endpoint is still holding its response"),
        added = async {
            endpoint.wait_for_requests(1).await;
            tokio::time::timeout(Duration::from_secs(2), async {
                pool.add_account("b".into()).await;
                pool.health().await
            })
            .await
        } => {
            let health = added.expect("adding an account does not wait for the refresh");
            assert_eq!(health["accounts_total"], 2);
        }
    }
}

/// Removing the account mid-refresh leaves nothing to save. The removal must
/// hold, and must not be left as a failed save to retry.
#[tokio::test]
async fn account_removed_mid_refresh_stays_removed() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, mock_token_endpoint::client()).await;

    tokio::join!(refresh_cycle(&pool, BACKGROUND_THRESHOLD), async {
        endpoint.wait_for_requests(1).await;
        pool.remove_account("a").await;
        pool.credential_store().remove("a").await.unwrap();
        endpoint.release();
    });

    assert!(pool.credential_store().is_empty().await);
    assert!(!pool.credential_store().save_if_unsaved().await.unwrap());
}

/// The token is already retired at the endpoint, but its replacement has not
/// arrived yet, so the stored token is still the rejected one.
#[tokio::test]
async fn rejected_request_during_refresh_keeps_the_account() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, mock_token_endpoint::client()).await;

    let refreshing = tokio::spawn({
        let pool = pool.clone();
        async move { refresh_cycle(&pool, BACKGROUND_THRESHOLD).await }
    });
    endpoint.wait_for_requests(1).await;
    pool.report_error("a", "at_a", provider::ErrorClassification::Permanent)
        .await;
    endpoint.release();
    refreshing.await.unwrap();

    assert_eq!(pool.select().await.unwrap().access_token, "at_1");
    assert_refreshed_once(&pool, &endpoint).await;
}

#[tokio::test]
async fn only_a_rejection_of_the_current_token_disables_the_account() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, mock_token_endpoint::client()).await;
    endpoint.release();
    refresh_cycle(&pool, BACKGROUND_THRESHOLD).await;

    pool.report_error("a", "at_a", provider::ErrorClassification::Permanent)
        .await;
    assert_refreshed_once(&pool, &endpoint).await;

    pool.report_error("a", "at_1", provider::ErrorClassification::Permanent)
        .await;
    assert_eq!(pool.health().await["accounts_disabled"], 1);
}

/// A late rejection of a replaced token must not hide a rejection of the current
/// one that arrives at the same moment. The overlap needs luck, so try often.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn overlapping_rejections_are_all_judged() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, mock_token_endpoint::client()).await;

    for round in 0..2000 {
        pool.add_account("a".into()).await;
        let reports = ["at_replaced", "at_a"].map(|token| {
            let pool = pool.clone();
            tokio::spawn(async move {
                pool.report_error("a", token, provider::ErrorClassification::Permanent)
                    .await;
            })
        });
        for report in reports {
            report.await.unwrap();
        }
        assert_eq!(pool.health().await["accounts_disabled"], 1, "round {round}");
    }
}
