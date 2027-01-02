//! Integration tests for how upstream error responses are counted and returned.

use super::*;
use crate::tests::{test_app_state, test_oauth_app_state, test_oauth_credential_store};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

async fn start_upstream(status: u16, body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let app = Router::new()
            .fallback(move || async move { (StatusCode::from_u16(status).unwrap(), body) });
        axum::serve(listener, app).await.unwrap();
    });
    url
}

/// Upstream that promises a longer error body than it sends, then closes.
async fn start_truncating_upstream(status: u16) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await.unwrap();
            let head = format!("HTTP/1.1 {status} Error\r\ncontent-length: 1000\r\n\r\n{{\"err");
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
            // Drain the rest of the request so the close is a FIN, not a reset.
            while socket.read(&mut buf).await.is_ok_and(|n| n > 0) {}
        }
    });
    url
}

/// Upstream that sends an error status and one body byte, then goes silent
/// with the connection open.
async fn start_stalling_upstream(status: u16) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = socket.read(&mut buf).await.unwrap();
        let head = format!("HTTP/1.1 {status} Error\r\ncontent-length: 1000\r\n\r\n{{");
        socket.write_all(head.as_bytes()).await.unwrap();
        std::future::pending::<()>().await;
    });
    url
}

async fn oauth_state(upstream_url: &str) -> (AppState, Arc<anthropic_pool::Pool>) {
    let dir = tempfile::tempdir().unwrap();
    let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
    let pool = Arc::new(anthropic_pool::Pool::new(
        vec!["acct-1".into()],
        Duration::from_secs(7200),
        store,
        reqwest::Client::new(),
    ));
    (test_oauth_app_state(upstream_url, pool.clone(), 1), pool)
}

async fn post_message(state: &AppState) -> (StatusCode, Vec<u8>) {
    let response = build_router(state.clone(), 1000)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .body(Body::from(r#"{"model":"claude-sonnet-5-5","messages":[]}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (status, body.to_vec())
}

#[tokio::test]
async fn transient_upstream_error_increments_errors_total_once() {
    let url = start_upstream(529, r#"{"error":{"type":"overloaded_error"}}"#).await;
    let (state, _pool) = oauth_state(&url).await;

    let (status, _) = post_message(&state).await;

    assert_eq!(status.as_u16(), 529);
    assert_eq!(state.metrics.errors_total.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn passthrough_upstream_error_increments_errors_total_once() {
    let url = start_upstream(529, "overloaded").await;
    let state = test_app_state(&url, vec![]);

    let (status, body) = post_message(&state).await;

    assert_eq!(status.as_u16(), 529);
    assert_eq!(body, b"overloaded");
    assert_eq!(state.metrics.errors_total.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn stalled_upstream_error_body_returns_502_after_timeout() {
    let url = start_stalling_upstream(529).await;
    let (mut state, pool) = oauth_state(&url).await;
    state.proxy.timeout = Duration::from_millis(200);

    let (status, body) = tokio::time::timeout(Duration::from_secs(5), post_message(&state))
        .await
        .expect("proxy must answer when the upstream error body stalls");

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        json["error"]["message"],
        "failed to read upstream 529 error body: timed out after 200ms"
    );
    assert_eq!(state.metrics.errors_total.load(Ordering::Relaxed), 1);
    assert_eq!(state.metrics.in_flight.load(Ordering::Relaxed), 0);
    assert_eq!(pool.health().await["accounts_available"], 1);
}

#[tokio::test]
async fn unreadable_upstream_error_body_returns_502_and_keeps_account() {
    let url = start_truncating_upstream(429).await;
    let (state, pool) = oauth_state(&url).await;

    let (status, body) = post_message(&state).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["error"]["type"], "proxy_error");
    assert!(
        json["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("failed to read upstream 429 error body")
    );
    assert_eq!(state.metrics.errors_total.load(Ordering::Relaxed), 1);
    assert_eq!(pool.health().await["accounts_available"], 1);
}

#[tokio::test]
async fn unreadable_401_body_still_disables_account() {
    let url = start_truncating_upstream(401).await;
    let (state, pool) = oauth_state(&url).await;

    let (status, _) = post_message(&state).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(state.metrics.errors_total.load(Ordering::Relaxed), 1);
    assert_eq!(pool.health().await["accounts_disabled"], 1);
}
