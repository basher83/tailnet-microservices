//! Integration tests for OAuth bodyless GET/HEAD forwarding.

use super::*;
use crate::tests::{test_oauth_app_state, test_oauth_credential_store};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use tower::ServiceExt;

#[derive(Debug, Clone)]
struct CapturedUpstreamRequest {
    method: String,
    uri: String,
    headers: axum::http::HeaderMap,
    body: Vec<u8>,
}

#[tokio::test]
async fn oauth_bodyless_get_forwards_empty_body_with_oauth_headers() {
    let captured: Arc<Mutex<Vec<CapturedUpstreamRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_clone = captured.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream_url = format!("http://{addr}");

    tokio::spawn(async move {
        let app = Router::new().fallback(move |req: Request<Body>| {
            let captured = captured_clone.clone();
            async move {
                let method = req.method().to_string();
                let uri = req.uri().to_string();
                let headers = req.headers().clone();
                let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                    .await
                    .unwrap()
                    .to_vec();
                captured.lock().unwrap().push(CapturedUpstreamRequest {
                    method,
                    uri,
                    headers,
                    body,
                });
                (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    r#"{"data":[{"id":"claude-sonnet-5-5","type":"model"}]}"#,
                )
            }
        });
        axum::serve(listener, app).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
    let pool = Arc::new(anthropic_pool::Pool::new(
        vec!["acct-1".into()],
        Duration::from_secs(7200),
        store,
        reqwest::Client::new(),
    ));
    let state = test_oauth_app_state(&upstream_url, pool, 1);
    let app = build_router(state, 1000);

    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models?limit=20")
                .header("authorization", "Bearer client-secret")
                .header("x-api-key", "sk-ant-oat-proxy-placeholder")
                .header("x-anthropic-billing-header", "cc_version=1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["data"][0]["id"], "claude-sonnet-5-5");

    let recorded = captured.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    let req = &recorded[0];
    assert_eq!(req.method, "GET");
    assert_eq!(req.uri, "/v1/models?limit=20");
    assert!(
        req.body.is_empty(),
        "bodyless GET must forward 0 bytes, got {:?}",
        String::from_utf8_lossy(&req.body)
    );
    assert_eq!(
        req.headers.get("authorization").unwrap().to_str().unwrap(),
        "Bearer access_acct-1"
    );
    assert!(
        req.headers.get("x-api-key").is_none(),
        "client x-api-key must be stripped in OAuth mode"
    );
    assert!(
        req.headers.get("x-anthropic-billing-header").is_none(),
        "client x-anthropic-billing-header must be stripped in OAuth mode"
    );
    assert!(
        req.headers
            .get("anthropic-beta")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("oauth-2025-04-20")
    );
    assert_eq!(
        req.headers
            .get("anthropic-dangerous-direct-browser-access")
            .unwrap()
            .to_str()
            .unwrap(),
        "true"
    );
    assert!(req.headers.get("user-agent").is_some());
    assert!(req.headers.get("anthropic-version").is_some());
    assert!(req.headers.get("x-app").is_some());
}

#[tokio::test]
async fn oauth_bodyless_head_forwards_empty_body_with_oauth_headers_and_get_supports_failover() {
    let captured: Arc<Mutex<Vec<CapturedUpstreamRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_clone = captured.clone();
    let get_attempts = Arc::new(AtomicUsize::new(0));
    let get_attempts_clone = get_attempts.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream_url = format!("http://{addr}");

    tokio::spawn(async move {
        let app = Router::new().fallback(move |req: Request<Body>| {
            let captured = captured_clone.clone();
            let get_attempts = get_attempts_clone.clone();
            async move {
                let method = req.method().to_string();
                let uri = req.uri().to_string();
                let headers = req.headers().clone();
                let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                    .await
                    .unwrap()
                    .to_vec();
                captured.lock().unwrap().push(CapturedUpstreamRequest {
                    method: method.clone(),
                    uri,
                    headers,
                    body,
                });
                if method == "HEAD" {
                    return (StatusCode::OK, [("x-models-ready", "true")], Body::empty())
                        .into_response();
                }
                let n = get_attempts.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        r#"{"error":{"message":"You have reached your 5-hour rolling window usage limit"}}"#,
                    )
                        .into_response()
                } else {
                    (
                        StatusCode::OK,
                        [(axum::http::header::CONTENT_TYPE, "application/json")],
                        r#"{"data":[{"id":"claude-opus-5-5"}]}"#,
                    )
                        .into_response()
                }
            }
        });
        axum::serve(listener, app).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let store = test_oauth_credential_store(&dir, &["acct-1", "acct-2"]).await;
    let pool = Arc::new(anthropic_pool::Pool::new(
        vec!["acct-1".into(), "acct-2".into()],
        Duration::from_secs(7200),
        store,
        reqwest::Client::new(),
    ));
    let state = test_oauth_app_state(&upstream_url, pool, 2);

    // 1. Bodyless HEAD forwards 0 bytes with OAuth headers and returns 200 + response header
    let head_resp = build_router(state.clone(), 1000)
        .oneshot(
            Request::builder()
                .method("HEAD")
                .uri("/v1/models")
                .header("x-api-key", "placeholder")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(head_resp.status(), StatusCode::OK);
    assert_eq!(
        head_resp
            .headers()
            .get("x-models-ready")
            .unwrap()
            .to_str()
            .unwrap(),
        "true"
    );
    let head_body = axum::body::to_bytes(head_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert!(head_body.is_empty());

    // 2. Bodyless GET fails over on quota 429 from acct-2 to acct-1, keeping 0-byte body on both attempts
    let get_resp = build_router(state, 1000)
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let get_body = axum::body::to_bytes(get_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&get_body).unwrap();
    assert_eq!(json["data"][0]["id"], "claude-opus-5-5");

    let recorded = captured.lock().unwrap();
    assert_eq!(recorded.len(), 3);
    assert_eq!(recorded[0].method, "HEAD");
    assert!(recorded[0].body.is_empty());
    assert_eq!(
        recorded[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer access_acct-1"
    );
    assert!(recorded[0].headers.get("x-api-key").is_none());

    assert_eq!(recorded[1].method, "GET");
    assert!(recorded[1].body.is_empty());
    assert_eq!(
        recorded[1]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer access_acct-2"
    );
    assert_eq!(recorded[2].method, "GET");
    assert!(recorded[2].body.is_empty());
    assert_eq!(
        recorded[2]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer access_acct-1"
    );
}

#[tokio::test]
async fn oauth_non_empty_get_parses_json_and_rejects_malformed_json() {
    let upstream_hits = Arc::new(AtomicUsize::new(0));
    let upstream_hits_clone = upstream_hits.clone();
    let received_bodies: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let received_bodies_clone = received_bodies.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream_url = format!("http://{addr}");

    tokio::spawn(async move {
        let app = Router::new().fallback(move |req: Request<Body>| {
            let hits = upstream_hits_clone.clone();
            let bodies = received_bodies_clone.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                    .await
                    .unwrap()
                    .to_vec();
                bodies.lock().unwrap().push(body);
                (StatusCode::OK, r#"{"data":[]}"#)
            }
        });
        axum::serve(listener, app).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
    let pool = Arc::new(anthropic_pool::Pool::new(
        vec!["acct-1".into()],
        Duration::from_secs(7200),
        store,
        reqwest::Client::new(),
    ));
    let state = test_oauth_app_state(&upstream_url, pool, 1);

    // Valid JSON body on GET still parses and forwards `{}`
    let ok_resp = build_router(state.clone(), 1000)
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(upstream_hits.load(Ordering::SeqCst), 1);
    assert_eq!(received_bodies.lock().unwrap()[0], b"{}");

    // Invalid JSON body on GET is rejected locally with 400
    let errors_before = state.metrics.errors_total.load(Ordering::Relaxed);
    let bad_resp = build_router(state.clone(), 1000)
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/models")
                .header("content-type", "application/json")
                .body(Body::from("{bad"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        upstream_hits.load(Ordering::SeqCst),
        1,
        "malformed GET must not reach upstream"
    );
    assert_eq!(
        state.metrics.errors_total.load(Ordering::Relaxed),
        errors_before + 1
    );

    let err_bytes = axum::body::to_bytes(bad_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let err_json: serde_json::Value = serde_json::from_slice(&err_bytes).unwrap();
    assert_eq!(err_json["error"]["type"], "proxy_error");
    assert!(
        err_json["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("Invalid JSON body:")
    );
}

#[tokio::test]
async fn oauth_empty_post_rejected_locally() {
    let upstream_hits = Arc::new(AtomicUsize::new(0));
    let upstream_hits_clone = upstream_hits.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream_url = format!("http://{addr}");

    tokio::spawn(async move {
        let app = Router::new().fallback(move || {
            let hits = upstream_hits_clone.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }
        });
        axum::serve(listener, app).await.unwrap();
    });

    // Empty pool proves rejection happens before account selection
    let dir = tempfile::tempdir().unwrap();
    let store = test_oauth_credential_store(&dir, &[]).await;
    let pool = Arc::new(anthropic_pool::Pool::new(
        vec![],
        Duration::from_secs(7200),
        store,
        reqwest::Client::new(),
    ));
    let state = test_oauth_app_state(&upstream_url, pool, 1);

    let response = build_router(state.clone(), 1000)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(upstream_hits.load(Ordering::SeqCst), 0);
    assert_eq!(state.metrics.errors_total.load(Ordering::Relaxed), 1);

    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let err_json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(err_json["error"]["type"], "proxy_error");
    assert!(
        err_json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("EOF while parsing a value")
    );
}
