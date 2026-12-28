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
        () = endpoint.wait_for_request() => {}
    }
    endpoint.release();

    let selected = pool.select().await;

    assert_eq!(selected.unwrap().access_token, "at_1");
    assert_refreshed_once(&pool, &endpoint).await;
}

/// The production client has no request timeout. An endpoint that accepts the
/// request and never answers must not hold up requests forever, or make them
/// wait out one timeout each. Tokio's paused clock makes the wait instant.
#[tokio::test(start_paused = true)]
async fn unanswered_refresh_releases_every_waiting_request() {
    let endpoint = RotatingTokenEndpoint::start().await;
    let dir = tempfile::tempdir().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let pool = single_account_pool(&dir, &endpoint.url, client).await;

    let results = tokio::time::timeout(Duration::from_secs(45), async {
        tokio::join!(pool.select(), pool.select(), pool.select())
    })
    .await
    .expect("every request is answered within one refresh timeout");

    assert!(results.0.is_err() && results.1.is_err() && results.2.is_err());
    assert_eq!(
        pool.health().await["accounts"],
        serde_json::json!([{"id": "a", "status": "available"}])
    );
}
