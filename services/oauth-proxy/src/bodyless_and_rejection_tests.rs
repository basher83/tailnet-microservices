//! Integration tests for OAuth bodyless GET/HEAD forwarding and structured
//! logging on rejected requests and error exits.

use super::*;
use crate::tests::{test_oauth_app_state, test_oauth_credential_store};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use tower::ServiceExt;
use tracing::instrument::WithSubscriber;

/// Thread-safe in-memory buffer that implements `tracing_subscriber::fmt::MakeWriter`.
#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

struct LogBufferWriter(Arc<Mutex<Vec<u8>>>);

impl Write for LogBufferWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogBufferWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LogBufferWriter(self.0.clone())
    }
}

impl LogBuffer {
    fn json_lines(&self) -> Vec<serde_json::Value> {
        let bytes = self.0.lock().unwrap();
        let text = String::from_utf8_lossy(&bytes);
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str(line)
                    .unwrap_or_else(|e| panic!("invalid JSON log line `{line}`: {e}"))
            })
            .collect()
    }

    fn raw_text(&self) -> String {
        let bytes = self.0.lock().unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

fn json_log_subscriber(buf: LogBuffer) -> impl tracing::Subscriber + Send + Sync {
    tracing_subscriber::fmt()
        .json()
        .with_max_level(tracing::Level::INFO)
        .with_writer(buf)
        .finish()
}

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
                    return (
                        StatusCode::OK,
                        [("x-models-ready", "true")],
                        Body::empty(),
                    )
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

    // Invalid JSON body on GET is rejected locally with 400 and logged at WARN
    let logs = LogBuffer::default();
    let subscriber = json_log_subscriber(logs.clone());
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
        .with_subscriber(subscriber)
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
    let request_id = err_json["error"]["request_id"].as_str().unwrap();

    let entries = logs.json_lines();
    let rejected = entries
        .iter()
        .find(|e| e["fields"]["message"] == "request rejected")
        .unwrap_or_else(|| panic!("expected `request rejected` log entry, got: {entries:?}"));
    assert_eq!(rejected["level"], "WARN");
    assert_eq!(rejected["fields"]["status"], 400);
    assert!(rejected["fields"]["latency_ms"].is_u64());
    assert_eq!(rejected["fields"]["reason"], "invalid_json");
    assert!(
        rejected["fields"]["error"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(rejected["span"]["name"], "proxy_request");
    assert_eq!(rejected["span"]["method"], "GET");
    assert_eq!(rejected["span"]["path"], "/v1/models");
    assert_eq!(rejected["span"]["request_id"], request_id);
}

#[tokio::test]
async fn oauth_empty_post_rejected_locally_and_logged_at_warn() {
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

    let logs = LogBuffer::default();
    let subscriber = json_log_subscriber(logs.clone());

    let response = build_router(state.clone(), 1000)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .body(Body::empty())
                .unwrap(),
        )
        .with_subscriber(subscriber)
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
    let request_id = err_json["error"]["request_id"].as_str().unwrap();

    let entries = logs.json_lines();
    let rejected = entries
        .iter()
        .find(|e| e["fields"]["message"] == "request rejected")
        .unwrap_or_else(|| panic!("expected `request rejected` log entry, got: {entries:?}"));
    assert_eq!(rejected["level"], "WARN");
    assert_eq!(rejected["fields"]["status"], 400);
    assert!(rejected["fields"]["latency_ms"].is_u64());
    assert_eq!(rejected["fields"]["reason"], "invalid_json");
    assert_eq!(rejected["span"]["method"], "POST");
    assert_eq!(rejected["span"]["path"], "/v1/messages");
    assert_eq!(rejected["span"]["request_id"], request_id);

    // Verify invalid JSON containing secret-like prompt text never leaks body content into logs
    let secret_marker = "TOP_SECRET_PROMPT_SENTINEL_987654";
    let secret_logs = LogBuffer::default();
    let secret_sub = json_log_subscriber(secret_logs.clone());
    let resp2 = build_router(state, 1000)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .body(Body::from(format!("{{{secret_marker}")))
                .unwrap(),
        )
        .with_subscriber(secret_sub)
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::BAD_REQUEST);
    assert!(
        !secret_logs.raw_text().contains(secret_marker),
        "rejection logs must remain content-free"
    );
}

#[tokio::test]
async fn oversized_body_rejected_and_logged_at_warn() {
    let dir = tempfile::tempdir().unwrap();
    let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
    let pool = Arc::new(anthropic_pool::Pool::new(
        vec!["acct-1".into()],
        Duration::from_secs(7200),
        store,
        reqwest::Client::new(),
    ));
    let state = test_oauth_app_state("http://127.0.0.1:1", pool, 1);

    let logs = LogBuffer::default();
    let subscriber = json_log_subscriber(logs.clone());

    let oversized = vec![b'a'; proxy::MAX_BODY_SIZE + 1];
    let response = build_router(state.clone(), 1000)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .body(Body::from(oversized))
                .unwrap(),
        )
        .with_subscriber(subscriber)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.metrics.errors_total.load(Ordering::Relaxed), 1);

    let entries = logs.json_lines();
    let rejected = entries
        .iter()
        .find(|e| e["fields"]["message"] == "request rejected")
        .unwrap_or_else(|| panic!("expected `request rejected` log entry, got: {entries:?}"));
    assert_eq!(rejected["level"], "WARN");
    assert_eq!(rejected["fields"]["status"], 400);
    assert!(rejected["fields"]["latency_ms"].is_u64());
    assert_eq!(rejected["fields"]["reason"], "body_read_error");
    assert!(
        rejected["fields"]["error"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(rejected["span"]["method"], "POST");
    assert_eq!(rejected["span"]["path"], "/v1/messages");
}

#[tokio::test]
async fn error_exits_include_status_and_latency_ms_in_logs() {
    // 1. 503 pool_exhausted logs ERROR "provider prepare_request failed" with status & latency_ms
    let dir_empty = tempfile::tempdir().unwrap();
    let store_empty = test_oauth_credential_store(&dir_empty, &[]).await;
    let pool_empty = Arc::new(anthropic_pool::Pool::new(
        vec![],
        Duration::from_secs(7200),
        store_empty,
        reqwest::Client::new(),
    ));
    let state_empty = test_oauth_app_state("http://127.0.0.1:1", pool_empty, 1);

    let logs_503 = LogBuffer::default();
    let resp_503 = build_router(state_empty, 1000)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .body(Body::from(r#"{"model":"claude-sonnet-5-5","messages":[]}"#))
                .unwrap(),
        )
        .with_subscriber(json_log_subscriber(logs_503.clone()))
        .await
        .unwrap();
    assert_eq!(resp_503.status(), StatusCode::SERVICE_UNAVAILABLE);

    let entries_503 = logs_503.json_lines();
    let err_503 = entries_503
        .iter()
        .find(|e| e["fields"]["message"] == "provider prepare_request failed")
        .unwrap_or_else(|| {
            panic!("expected `provider prepare_request failed` log entry, got: {entries_503:?}")
        });
    assert_eq!(err_503["level"], "ERROR");
    assert_eq!(err_503["fields"]["status"], 503);
    assert!(err_503["fields"]["latency_ms"].is_u64());

    // 2. Final 429 after exhausting all failover accounts logs WARN with status, latency_ms, failovers
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream_url = format!("http://{addr}");

    tokio::spawn(async move {
        let app = Router::new().fallback(|| async {
            (
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":{"message":"You have reached your 5-hour rolling window usage limit"}}"#,
            )
        });
        axum::serve(listener, app).await.unwrap();
    });

    let dir_429 = tempfile::tempdir().unwrap();
    let store_429 = test_oauth_credential_store(&dir_429, &["acct-1"]).await;
    let pool_429 = Arc::new(anthropic_pool::Pool::new(
        vec!["acct-1".into()],
        Duration::from_secs(7200),
        store_429,
        reqwest::Client::new(),
    ));
    let state_429 = test_oauth_app_state(&upstream_url, pool_429, 1);

    let logs_429 = LogBuffer::default();
    let resp_429 = build_router(state_429, 1000)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/messages")
                .body(Body::from(r#"{"model":"claude-sonnet-5-5","messages":[]}"#))
                .unwrap(),
        )
        .with_subscriber(json_log_subscriber(logs_429.clone()))
        .await
        .unwrap();
    assert_eq!(resp_429.status(), StatusCode::TOO_MANY_REQUESTS);

    let entries_429 = logs_429.json_lines();
    let warn_429 = entries_429
        .iter()
        .find(|e| e["fields"]["message"] == "request failed (all accounts quota exhausted)")
        .unwrap_or_else(|| {
            panic!(
                "expected `request failed (all accounts quota exhausted)` log entry, got: {entries_429:?}"
            )
        });
    assert_eq!(warn_429["level"], "WARN");
    assert_eq!(warn_429["fields"]["status"], 429);
    assert!(warn_429["fields"]["latency_ms"].is_u64());
    assert_eq!(warn_429["fields"]["failovers"], 1);
}

/// Send one request for the only account, which upstream answers with a 401.
/// Returns how many accounts are disabled afterwards.
async fn single_account_401(refresh_before_answer: bool) -> serde_json::Value {
    let dir = tempfile::tempdir().unwrap();
    let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}", listener.local_addr().unwrap());
    let received = Arc::new(Mutex::new(String::new()));
    let upstream = Router::new().fallback({
        let (store, received) = (store.clone(), received.clone());
        move |req: Request<Body>| async move {
            *received.lock().unwrap() = req.headers()["authorization"].to_str().unwrap().into();
            if refresh_before_answer {
                store
                    .update_token(
                        "acct-1",
                        "at_new".into(),
                        "rt_new".into(),
                        4_102_444_800_000,
                    )
                    .await
                    .unwrap();
            }
            (
                StatusCode::UNAUTHORIZED,
                r#"{"error":{"type":"authentication_error"}}"#,
            )
        }
    });
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let sent = format!("Bearer {}", store.get("acct-1").await.unwrap().access);
    let pool = Arc::new(anthropic_pool::Pool::new(
        vec!["acct-1".into()],
        Duration::from_secs(7200),
        store,
        reqwest::Client::new(),
    ));
    let app = build_router(test_oauth_app_state(&upstream_url, pool.clone(), 1), 1000);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(*received.lock().unwrap(), sent);
    pool.health().await["accounts_disabled"].clone()
}

#[tokio::test]
async fn late_401_on_a_replaced_token_keeps_the_account() {
    assert_eq!(single_account_401(true).await, 0);
}

#[tokio::test]
async fn a_401_on_the_current_token_disables_the_account() {
    assert_eq!(single_account_401(false).await, 1);
}
