//! Anthropic OAuth Proxy
//!
//! Single-binary Rust service that:
//! 1. Listens for incoming requests
//! 2. Injects required headers (anthropic-beta: oauth-2025-04-20)
//! 3. Proxies to api.anthropic.com
//!
//! Tailnet exposure is handled externally by the Tailscale Operator.

mod admin;
mod config;
mod metrics;
mod params;
mod provider_impl;
mod proxy;
mod service;
mod sse_inspect;
pub mod telemetry;

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::net::TcpListener;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use metrics_exporter_prometheus::PrometheusHandle;
use provider::PassthroughProvider;

use crate::config::{AuthMode, Config};
use crate::proxy::ProxyState;
use crate::service::{
    DRAIN_TIMEOUT, ServiceAction, ServiceEvent, ServiceMetrics, ServiceState, handle_event,
};

/// TCP connect timeout for the upstream HTTP client (distinct from per-request timeout)
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum idle connections per host in the reqwest connection pool
const POOL_MAX_IDLE_PER_HOST: usize = 100;

/// Shared application state accessible from all handlers
#[derive(Clone)]
struct AppState {
    proxy: ProxyState,
    metrics: ServiceMetrics,
    prometheus: PrometheusHandle,
}

/// Build the axum router with all routes and shared state.
///
/// Health and metrics endpoints are outside the concurrency limit so that
/// Kubernetes probes and Prometheus scrapes are never blocked by slow proxy
/// requests occupying all `max_connections` slots.
fn build_router(state: AppState, max_connections: usize) -> Router {
    let proxy_routes = Router::new()
        .fallback(proxy_handler)
        .layer(tower::limit::ConcurrencyLimitLayer::new(max_connections));

    Router::new()
        .route("/health", get(health_handler))
        .route("/metrics", get(metrics_handler))
        .merge(proxy_routes)
        .with_state(state)
}

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize OTel tracing if OTEL_EXPORTER_OTLP_ENDPOINT is set.
    // The layer is Option<L> — None is a no-op with zero overhead (structural
    // absence per spec validation criterion 6).
    let (otel_provider, otel_layer) = match telemetry::init_tracer() {
        Some((provider, layer)) => (Some(provider), Some(layer)),
        None => (None, None),
    };

    // Initialize tracing with JSON output and LOG_LEVEL / RUST_LOG support
    tracing_subscriber::registry()
        .with(
            EnvFilter::try_from_env("LOG_LEVEL")
                .or_else(|_| EnvFilter::try_from_default_env())
                .unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with(tracing_subscriber::fmt::layer().json())
        .with(otel_layer)
        .init();

    if otel_provider.is_some() {
        // OTel SDK export failures are automatically routed through the tracing
        // subscriber via the `internal-logs` feature (default in opentelemetry-otlp).
        // Export errors appear as WARN-level structured log entries without
        // additional wiring.
        info!(
            endpoint = %std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").unwrap_or_default(),
            "OTel trace export enabled"
        );
    }

    info!("starting anthropic-oauth-proxy");

    // Install Prometheus metrics recorder before any metrics are emitted
    let prometheus_handle = metrics::install_recorder();

    // --- State: Initializing ---
    let mut state = ServiceState::Initializing;

    // CLI: simple --config flag parsing
    let args: Vec<String> = std::env::args().collect();
    let cli_config_path = args
        .iter()
        .position(|a| a == "--config")
        .and_then(|i| args.get(i + 1))
        .map(|s| s.as_str());

    let config_path = Config::resolve_path(cli_config_path);
    info!(path = %config_path.display(), "loading configuration");

    let config = Config::load(&config_path)
        .with_context(|| format!("failed to load config from {}", config_path.display()))?;

    let mode = config.mode();
    info!(
        listen_addr = %config.proxy.listen_addr,
        upstream_url = %config.proxy.upstream_url,
        mode = ?mode,
        headers = config.headers.len(),
        "configuration loaded"
    );

    // Transition: Initializing -> Starting
    let (new_state, action) = handle_event(
        state,
        ServiceEvent::ConfigLoaded {
            listen_addr: config.proxy.listen_addr,
        },
    );
    state = new_state;
    info!(?action, "state: Starting");

    // Execute StartListener action
    let listen_addr = match action {
        ServiceAction::StartListener { addr } => addr,
        _ => anyhow::bail!("unexpected action after ConfigLoaded: {action:?}"),
    };

    let metrics = ServiceMetrics::new();

    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
        .build()
        .context("failed to build HTTP client")?;

    // Construct provider based on config mode
    let (provider, max_failover_attempts): (Arc<dyn provider::Provider>, usize) = match mode {
        AuthMode::Passthrough => {
            let headers = config
                .headers
                .iter()
                .map(|h| provider::passthrough::HeaderInjection {
                    name: h.name.clone(),
                    value: h.value.clone(),
                })
                .collect();
            (Arc::new(PassthroughProvider::new(headers)), 1)
        }
        AuthMode::OAuthPool => {
            let oauth_config = config.oauth.as_ref().unwrap();

            let credential_store = anthropic_auth::CredentialStore::load(std::path::PathBuf::from(
                &oauth_config.credential_file,
            ))
            .await
            .with_context(|| {
                format!(
                    "failed to load credential store from {}",
                    oauth_config.credential_file
                )
            })?;
            let credential_store = Arc::new(credential_store);

            // Populate pool from providers list in config, falling back to
            // all accounts found in the credential store if no explicit list.
            let account_ids = if oauth_config.providers.is_empty() {
                credential_store.account_ids().await
            } else {
                oauth_config.providers.clone()
            };
            let pool_size = account_ids.len().max(1);

            info!(
                accounts = account_ids.len(),
                credential_file = %oauth_config.credential_file,
                "initializing OAuth pool"
            );

            let pool = Arc::new(anthropic_pool::Pool::new(
                account_ids,
                Duration::from_secs(oauth_config.cooldown_secs),
                credential_store,
                client.clone(),
            ));

            // Spawn background proactive refresh task
            let _refresh_handle = anthropic_pool::spawn_refresh_task(
                pool.clone(),
                Duration::from_secs(oauth_config.refresh_interval_secs),
                Duration::from_secs(oauth_config.refresh_threshold_secs),
            );

            // Start admin API if enabled
            if let Some(ref admin_config) = config.admin
                && admin_config.enabled
            {
                let admin_state = admin::AdminState::new(pool.clone(), client.clone());
                let admin_router = admin::build_admin_router(admin_state);
                let admin_addr = admin_config.listen_addr;

                tokio::spawn(async move {
                    let listener = match TcpListener::bind(admin_addr).await {
                        Ok(l) => l,
                        Err(e) => {
                            error!(addr = %admin_addr, error = %e, "failed to bind admin listener");
                            return;
                        }
                    };
                    info!(addr = %admin_addr, "admin API listening");
                    if let Err(e) = axum::serve(listener, admin_router).await {
                        error!(error = %e, "admin API server error");
                    }
                });
            }

            let provider = Arc::new(provider_impl::AnthropicOAuthProvider::new(pool));
            (provider as Arc<dyn provider::Provider>, pool_size)
        }
    };

    info!(provider = provider.id(), "provider initialized");

    let proxy_state = ProxyState {
        client,
        upstream_url: config.proxy.upstream_url.clone(),
        provider,
        timeout: Duration::from_secs(config.proxy.timeout_secs),
        requests_total: metrics.requests_total.clone(),
        errors_total: metrics.errors_total.clone(),
        in_flight: metrics.in_flight.clone(),
        max_failover_attempts,
    };

    let app_state = AppState {
        proxy: proxy_state,
        metrics: metrics.clone(),
        prometheus: prometheus_handle,
    };

    let app = build_router(app_state, config.proxy.max_connections);

    let listener = TcpListener::bind(listen_addr)
        .await
        .with_context(|| format!("failed to bind to {listen_addr}"))?;

    // Transition: Starting -> Running
    let (_state, _action) = handle_event(state, ServiceEvent::ListenerReady);
    info!(addr = %listen_addr, "state: Running — accepting requests");

    // Clone in_flight counter for drain observability after shutdown
    let in_flight = metrics.in_flight.clone();

    // Graceful shutdown with drain timeout enforcement per spec:
    // 1. shutdown_signal() fires on SIGTERM/SIGINT
    // 2. axum stops accepting new connections and drains in-flight requests
    // 3. We enforce DRAIN_TIMEOUT so a slow client cannot block process exit
    //
    // The drain timeout starts when the shutdown signal fires, not when the
    // server starts. We achieve this by notifying the server to drain, then
    // racing the drain against the timeout.
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let server_handle = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            })
            .await
    });

    // Wait for the OS signal
    shutdown_signal().await;

    // Signal the server to begin draining
    let _ = shutdown_tx.send(());

    // Now enforce the drain timeout — this timer starts at signal receipt
    match tokio::time::timeout(DRAIN_TIMEOUT, server_handle).await {
        Ok(Ok(Ok(()))) => {
            info!("all in-flight requests drained");
        }
        Ok(Ok(Err(e))) => {
            error!(error = %e, "server error during shutdown");
        }
        Ok(Err(e)) => {
            error!(error = %e, "server task panicked");
        }
        Err(_) => {
            let remaining = in_flight.load(Ordering::Relaxed);
            warn!(
                remaining,
                drain_timeout_secs = DRAIN_TIMEOUT.as_secs(),
                "drain timeout exceeded, forcing shutdown"
            );
        }
    }

    // Flush any buffered OTel spans before exit. Without this, every deploy
    // loses an average of 2.5s of trailing spans (half the 5s BSP flush
    // interval). The shutdown has a built-in timeout to prevent hanging on an
    // unreachable export endpoint.
    if let Some(provider) = otel_provider {
        if let Err(e) = provider.shutdown() {
            warn!(error = %e, "OTel tracer provider shutdown failed");
        } else {
            info!("OTel tracer provider shut down, spans flushed");
        }
    }

    info!("shutdown complete");
    Ok(())
}

/// Health endpoint: returns 200 with status, mode, uptime, requests served.
/// In OAuth mode, includes pool health details from the provider.
async fn health_handler(State(state): State<AppState>) -> impl IntoResponse {
    let uptime = state.metrics.started_at.elapsed().as_secs();
    let requests = state.metrics.requests_total.load(Ordering::Relaxed);
    let errors = state.metrics.errors_total.load(Ordering::Relaxed);
    let provider_health = state.proxy.provider.health().await;

    let mut body = serde_json::json!({
        "status": provider_health.status,
        "mode": state.proxy.provider.id(),
        "uptime_seconds": uptime,
        "requests_served": requests,
        "errors_total": errors,
    });

    if let Some(pool) = provider_health.pool {
        body["pool"] = pool;
    }

    (
        axum::http::StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
}

/// Upper bound on waiting for pool state during a scrape, so that a held pool
/// lock can never stall it.
const METRICS_POOL_HEALTH_TIMEOUT: Duration = Duration::from_secs(1);

/// Prometheus metrics endpoint — returns metrics in text exposition format.
///
/// In OAuth mode, `pool_account_status` is re-derived from pool state before
/// rendering so it matches `/health`. If pool state is not available within
/// `METRICS_POOL_HEALTH_TIMEOUT`, the previously published values are served.
async fn metrics_handler(State(state): State<AppState>) -> impl IntoResponse {
    match tokio::time::timeout(METRICS_POOL_HEALTH_TIMEOUT, state.proxy.provider.health()).await {
        Ok(health) => {
            if let Some(pool) = health.pool {
                metrics::sync_pool_account_status(&pool);
            }
        }
        Err(_) => warn!("pool health timed out; serving last pool_account_status values"),
    }
    (
        axum::http::StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        state.prometheus.render(),
    )
}

/// Catch-all handler that proxies all non-health requests to upstream.
async fn proxy_handler(
    State(state): State<AppState>,
    request: axum::http::Request<axum::body::Body>,
) -> Response {
    let request_id = format!("req_{:032x}", rand::random::<u128>());
    proxy::proxy_request(&state.proxy, request, request_id).await
}

/// Wait for SIGTERM or SIGINT for graceful shutdown.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => info!("received SIGINT, shutting down"),
        _ = terminate => info!("received SIGTERM, shutting down"),
    }
}

#[cfg(test)]
mod bodyless_and_rejection_tests;

#[cfg(test)]
mod upstream_error_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use std::sync::Arc;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, AtomicUsize};
    use std::time::Instant;
    use tower::ServiceExt;

    /// Global Prometheus handle shared by tests that need to verify metric output.
    /// Only one global recorder can exist per process, so tests that need to read
    /// Prometheus-rendered output after exercising `metrics::counter!()` etc. must
    /// share this handle. Tests that don't inspect rendered output use
    /// `test_prometheus_handle()` instead (isolated, non-global).
    static GLOBAL_PROMETHEUS: OnceLock<PrometheusHandle> = OnceLock::new();

    fn global_prometheus_handle() -> PrometheusHandle {
        GLOBAL_PROMETHEUS
            .get_or_init(crate::metrics::install_recorder)
            .clone()
    }

    /// Create a PrometheusHandle for tests without installing a global recorder.
    /// Using build_recorder() avoids the "recorder already installed" panic when
    /// multiple tests run in the same process.
    fn test_prometheus_handle() -> PrometheusHandle {
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        recorder.handle()
    }

    /// Build test app state pointing at the given upstream URL with specified headers.
    pub(super) fn test_app_state(
        upstream_url: &str,
        headers: Vec<config::HeaderInjection>,
    ) -> AppState {
        let metrics = ServiceMetrics::new();
        let provider_headers: Vec<provider::passthrough::HeaderInjection> = headers
            .iter()
            .map(|h| provider::passthrough::HeaderInjection {
                name: h.name.clone(),
                value: h.value.clone(),
            })
            .collect();
        let provider: Arc<dyn provider::Provider> =
            Arc::new(provider::PassthroughProvider::new(provider_headers));

        AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url: upstream_url.to_string(),
                provider,
                timeout: Duration::from_secs(5),
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics,
            prometheus: test_prometheus_handle(),
        }
    }

    /// Start a mock upstream server that echoes back request headers and body as JSON.
    async fn start_echo_server() -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}");

        let handle = tokio::spawn(async move {
            let app =
                axum::Router::new().fallback(|request: axum::http::Request<Body>| async move {
                    let mut headers_map = serde_json::Map::new();
                    for (name, value) in request.headers() {
                        headers_map.insert(
                            name.to_string(),
                            serde_json::Value::String(value.to_str().unwrap_or("").to_string()),
                        );
                    }
                    let method = request.method().to_string();
                    let path = request.uri().path().to_string();
                    let query = request.uri().query().unwrap_or("").to_string();
                    let body_bytes =
                        axum::body::to_bytes(request.into_body(), crate::proxy::MAX_BODY_SIZE)
                            .await
                            .unwrap();
                    let body_str = String::from_utf8_lossy(&body_bytes).to_string();
                    let body = serde_json::json!({
                        "echoed_headers": headers_map,
                        "method": method,
                        "path": path,
                        "query": query,
                        "body": body_str,
                    });
                    (
                        StatusCode::OK,
                        [("x-upstream-echo", "true")],
                        axum::Json(body),
                    )
                });
            axum::serve(listener, app).await.unwrap();
        });

        (url, handle)
    }

    #[tokio::test]
    async fn health_endpoint_returns_json() {
        let metrics = ServiceMetrics::new();
        // Increment requests counter to verify it appears in health response
        metrics
            .requests_total
            .fetch_add(5, std::sync::atomic::Ordering::Relaxed);

        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url: "http://unused".into(),
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_secs(5),
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: Arc::new(AtomicU64::new(0)),
                max_failover_attempts: 1,
            },
            metrics,
            prometheus: test_prometheus_handle(),
        };

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/health")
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

        assert_eq!(json["status"], "healthy");
        assert_eq!(json["mode"], "passthrough");
        assert_eq!(json["requests_served"], 5);
        assert_eq!(json["errors_total"], 0);
        assert!(
            json.get("tailnet").is_none(),
            "health must not include tailnet fields"
        );
    }

    #[tokio::test]
    async fn proxy_injects_headers_and_forwards() {
        let (upstream_url, _server) = start_echo_server().await;
        // Give the echo server a moment to bind
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(
            &upstream_url,
            vec![config::HeaderInjection {
                name: "anthropic-beta".into(),
                value: "oauth-2025-04-20".into(),
            }],
        );

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer sk-test")
                    .body(Body::from(r#"{"model":"claude-3"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        // Verify the injected header reached upstream
        assert_eq!(
            json["echoed_headers"]["anthropic-beta"], "oauth-2025-04-20",
            "anthropic-beta header should be injected"
        );
        // Verify authorization header passes through unchanged
        assert_eq!(
            json["echoed_headers"]["authorization"], "Bearer sk-test",
            "authorization header should pass through"
        );
        // Verify path is forwarded
        assert_eq!(json["path"], "/v1/messages");
        assert_eq!(json["method"], "POST");
    }

    #[tokio::test]
    async fn proxy_strips_hop_by_hop_headers() {
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/test")
                    .header("connection", "keep-alive")
                    .header("x-custom", "preserved")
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

        // connection is hop-by-hop and should be stripped
        assert!(
            json["echoed_headers"].get("connection").is_none(),
            "hop-by-hop 'connection' header should be stripped"
        );
        // custom header should pass through
        assert_eq!(json["echoed_headers"]["x-custom"], "preserved");
    }

    #[tokio::test]
    async fn proxy_strips_request_headers_named_in_connection() {
        let (upstream_url, _server) = start_echo_server().await;

        let state = test_app_state(
            &upstream_url,
            vec![config::HeaderInjection {
                name: "x-injected".into(),
                value: "from-proxy".into(),
            }],
        );
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/test")
                    .header("connection", "close, X-Hop-One ,,x-injected")
                    .header("connection", "x-hop-two")
                    .header("x-hop-one", "drop-me")
                    .header("x-hop-two", "drop-me")
                    .header("x-injected", "from-client")
                    .header("x-custom", "preserved")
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
        let echoed = &json["echoed_headers"];

        assert!(echoed.get("x-hop-one").is_none());
        assert!(echoed.get("x-hop-two").is_none());
        assert_eq!(echoed["x-custom"], "preserved");
        assert_eq!(
            echoed["x-injected"], "from-proxy",
            "a client must not be able to remove a header the proxy injects"
        );
    }

    #[tokio::test]
    async fn proxy_returns_502_for_dead_upstream() {
        // Point at an unreachable upstream to trigger a connection error
        let state = test_app_state("http://127.0.0.1:1", vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(Request::builder().uri("/fail").body(Body::empty()).unwrap())
            .await
            .unwrap();

        // Connection refused → 502 Bad Gateway
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["error"]["type"], "proxy_error");
    }

    #[tokio::test]
    async fn health_endpoint_includes_uptime_seconds() {
        let state = test_app_state("http://unused", vec![]);
        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert!(
            json.get("uptime_seconds").is_some(),
            "health response must include uptime_seconds"
        );
        assert!(json["uptime_seconds"].is_u64());
    }

    #[tokio::test]
    async fn metrics_endpoint_returns_prometheus_format() {
        let state = test_app_state("http://unused", vec![]);
        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            content_type.contains("text/plain"),
            "metrics endpoint must return text/plain Prometheus format"
        );
    }

    #[tokio::test]
    async fn proxy_error_response_includes_all_spec_fields() {
        let state = test_app_state("http://127.0.0.1:1", vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(Request::builder().uri("/fail").body(Body::empty()).unwrap())
            .await
            .unwrap();

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        let error = &json["error"];
        assert_eq!(error["type"], "proxy_error");
        assert!(
            error.get("message").is_some(),
            "error response must include message"
        );
        assert!(
            error["message"].is_string(),
            "error message must be a string"
        );
        assert!(
            error.get("request_id").is_some(),
            "error response must include request_id"
        );
        let request_id = error["request_id"].as_str().unwrap();
        let suffix = request_id
            .strip_prefix("req_")
            .unwrap_or_else(|| panic!("request_id must start with 'req_', got: {request_id}"));
        assert!(
            suffix.len() == 32
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "request_id must be req_ + 32 lowercase hex chars, got: {request_id}"
        );
    }

    #[tokio::test]
    async fn proxy_replaces_existing_header_with_injected_value() {
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(
            &upstream_url,
            vec![config::HeaderInjection {
                name: "anthropic-beta".into(),
                value: "oauth-2025-04-20".into(),
            }],
        );

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    // Send a request that already has the header with a different value
                    .header("anthropic-beta", "old-value-should-be-replaced")
                    .header("authorization", "Bearer sk-test")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        // The injected value must replace the original, not append
        assert_eq!(
            json["echoed_headers"]["anthropic-beta"], "oauth-2025-04-20",
            "injected header must replace existing value"
        );
    }

    #[tokio::test]
    async fn proxy_passes_through_upstream_non_2xx_responses() {
        // Start a mock upstream that returns 429 Too Many Requests
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    r#"{"error":{"type":"rate_limit_error","message":"rate limited"}}"#,
                )
            });
            axum::serve(listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        // The proxy must pass through the upstream's 429 status, not wrap it
        assert_eq!(
            response.status(),
            StatusCode::TOO_MANY_REQUESTS,
            "non-2xx upstream status must pass through unchanged"
        );
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        // The upstream's error body must pass through verbatim
        assert_eq!(json["error"]["type"], "rate_limit_error");
    }

    #[tokio::test]
    async fn proxy_timeout_returns_504_gateway_timeout() {
        // Start a server that never responds (hangs for 10s)
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        let _server = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    // Accept connection but never respond — simulates timeout
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    drop(socket);
                });
            }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let metrics = ServiceMetrics::new();
        let errors_total = metrics.errors_total.clone();
        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url,
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_millis(50), // Very short timeout to trigger quickly
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics,

            prometheus: test_prometheus_handle(),
        };

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/timeout")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        // Timeout after retries → 504 Gateway Timeout
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["error"]["type"], "proxy_error");
        assert!(
            json["error"]["message"]
                .as_str()
                .unwrap()
                .contains("timeout"),
            "error message must mention timeout"
        );
        // Verify spec-mandated request_id field with req_ prefix
        let request_id = json["error"]["request_id"].as_str().unwrap();
        assert!(
            request_id.starts_with("req_"),
            "timeout error must include request_id with req_ prefix, got: {request_id}"
        );
        // errors_total must increment exactly once (not per retry attempt)
        assert_eq!(
            errors_total.load(Ordering::Relaxed),
            1,
            "errors_total must increment once on timeout (not per retry)"
        );
    }

    #[tokio::test]
    async fn proxy_forwards_request_body_to_upstream() {
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        let request_body = r#"{"model":"claude-3","messages":[{"role":"user","content":"hello"}]}"#;
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    .header("content-type", "application/json")
                    .body(Body::from(request_body))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        // Verify the request body was forwarded verbatim to the upstream
        assert_eq!(
            json["body"], request_body,
            "request body must be forwarded to upstream unchanged"
        );
    }

    #[tokio::test]
    async fn proxy_query_string_forwarded_to_upstream() {
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages?beta=true&version=2")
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

        assert_eq!(json["path"], "/v1/messages");
        assert_eq!(
            json["query"], "beta=true&version=2",
            "query string must be forwarded to upstream"
        );
    }

    #[tokio::test]
    async fn proxy_increments_metrics_counters() {
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let requests_total = state.proxy.requests_total.clone();
        let in_flight = state.proxy.in_flight.clone();
        let app = build_router(state, 1000);

        // Before any request, counters should be zero
        assert_eq!(requests_total.load(Ordering::Relaxed), 0);
        assert_eq!(in_flight.load(Ordering::Relaxed), 0);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        // After request completes, requests_total should be incremented
        assert_eq!(
            requests_total.load(Ordering::Relaxed),
            1,
            "requests_total should be incremented after a request"
        );
        // in_flight should be back to 0 after the request completes (RAII guard)
        assert_eq!(
            in_flight.load(Ordering::Relaxed),
            0,
            "in_flight should return to 0 after request completes"
        );
    }

    #[tokio::test]
    async fn proxy_increments_errors_total_on_upstream_failure() {
        let state = test_app_state("http://127.0.0.1:1", vec![]);
        let errors_total = state.proxy.errors_total.clone();
        let app = build_router(state, 1000);

        assert_eq!(errors_total.load(Ordering::Relaxed), 0);

        let response = app
            .oneshot(Request::builder().uri("/fail").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(
            errors_total.load(Ordering::Relaxed),
            1,
            "errors_total should be incremented on upstream failure"
        );
    }

    #[tokio::test]
    async fn proxy_injects_multiple_headers() {
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(
            &upstream_url,
            vec![
                config::HeaderInjection {
                    name: "anthropic-beta".into(),
                    value: "oauth-2025-04-20".into(),
                },
                config::HeaderInjection {
                    name: "x-custom-tracking".into(),
                    value: "proxy-injected".into(),
                },
            ],
        );

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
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

        assert_eq!(
            json["echoed_headers"]["anthropic-beta"], "oauth-2025-04-20",
            "first injected header must reach upstream"
        );
        assert_eq!(
            json["echoed_headers"]["x-custom-tracking"], "proxy-injected",
            "second injected header must reach upstream"
        );
    }

    #[tokio::test]
    async fn proxy_forwards_upstream_response_headers() {
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        // The echo server sets x-upstream-echo: true — verify it passes through
        assert_eq!(
            response.headers().get("x-upstream-echo").unwrap(),
            "true",
            "upstream response headers must be forwarded to client"
        );
    }

    #[tokio::test]
    async fn proxy_strips_hop_by_hop_from_response() {
        // Start a mock upstream that returns a hop-by-hop header in the response.
        // We use "proxy-authenticate" (a hop-by-hop header per RFC 2616) rather
        // than "transfer-encoding" which is handled at the HTTP transport layer
        // and causes connection errors when set manually.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(|| async {
                (
                    StatusCode::OK,
                    [
                        ("x-legit-header", "keep-me"),
                        ("proxy-authenticate", "Basic realm=test"),
                    ],
                    "ok",
                )
            });
            axum::serve(listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(Request::builder().uri("/test").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get("x-legit-header").unwrap(),
            "keep-me",
            "non-hop-by-hop response headers must pass through"
        );
        assert!(
            response.headers().get("proxy-authenticate").is_none(),
            "hop-by-hop 'proxy-authenticate' header must be stripped from response"
        );
    }

    #[tokio::test]
    async fn proxy_strips_response_headers_named_in_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_url = format!("http://{}", listener.local_addr().unwrap());
        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(|request: Request<Body>| async move {
                let status = if request.uri().path() == "/v1/messages" {
                    StatusCode::from_u16(529).unwrap()
                } else {
                    StatusCode::OK
                };
                (
                    status,
                    [
                        ("connection", "X-Hop"),
                        ("x-hop", "drop-me"),
                        ("x-legit-header", "keep-me"),
                    ],
                    "body",
                )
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

        // The passthrough 200 is streamed; the OAuth 529 is buffered for classification.
        let cases = [
            (test_app_state(&upstream_url, vec![]), "/test", 200),
            (
                test_oauth_app_state(&upstream_url, pool, 1),
                "/v1/messages",
                529,
            ),
        ];
        for (state, path, expected_status) in cases {
            let response = build_router(state, 1000)
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(path)
                        .body(Body::from(
                            r#"{"model":"claude-sonnet-4-20250514","messages":[]}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status().as_u16(), expected_status);
            assert_eq!(response.headers()["x-legit-header"], "keep-me", "{path}");
            assert!(response.headers().get("connection").is_none(), "{path}");
            assert!(response.headers().get("x-hop").is_none(), "{path}");
        }
    }

    #[tokio::test]
    async fn metrics_endpoint_contains_spec_metric_names_after_request() {
        // Uses the shared global recorder so that metrics::counter!() calls
        // are captured and visible in the rendered Prometheus output.
        let handle = global_prometheus_handle();

        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let metrics = ServiceMetrics::new();
        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url: upstream_url.clone(),
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_secs(5),
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics,

            prometheus: handle,
        };

        let app = build_router(state, 1000);

        // Make a proxied request to trigger metric recording
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        // Trigger an upstream error to record proxy_upstream_errors_total
        let handle_err = global_prometheus_handle();
        let metrics_err = ServiceMetrics::new();
        let state_err = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url: "http://127.0.0.1:1".into(),
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_secs(5),
                requests_total: metrics_err.requests_total.clone(),
                errors_total: metrics_err.errors_total.clone(),
                in_flight: metrics_err.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics: metrics_err,

            prometheus: handle_err,
        };
        let app_err = build_router(state_err, 1000);
        let _ = app_err
            .oneshot(Request::builder().uri("/fail").body(Body::empty()).unwrap())
            .await
            .unwrap();

        // Now check the /metrics endpoint output contains spec-defined metric names.
        // Rebuild the router to hit /metrics (oneshot consumes the service).
        let metrics2 = ServiceMetrics::new();
        let handle2 = global_prometheus_handle();
        let state2 = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url,
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_secs(5),
                requests_total: metrics2.requests_total.clone(),
                errors_total: metrics2.errors_total.clone(),
                in_flight: metrics2.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics: metrics2,

            prometheus: handle2,
        };
        let app2 = build_router(state2, 1000);
        let metrics_response = app2
            .oneshot(
                Request::builder()
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(metrics_response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let rendered = String::from_utf8(body.to_vec()).unwrap();

        // Verify all three spec-defined metric names appear in the Prometheus output
        assert!(
            rendered.contains("proxy_requests_total"),
            "/metrics must contain proxy_requests_total.\nRendered:\n{rendered}"
        );
        assert!(
            rendered.contains("proxy_request_duration_seconds"),
            "/metrics must contain proxy_request_duration_seconds.\nRendered:\n{rendered}"
        );
        assert!(
            rendered.contains("proxy_upstream_errors_total"),
            "/metrics must contain proxy_upstream_errors_total.\nRendered:\n{rendered}"
        );

        // Verify spec-mandated label names appear alongside their metrics.
        // proxy_requests_total must have status and method labels.
        assert!(
            rendered.contains(r#"status=""#),
            "/metrics proxy_requests_total must include 'status' label.\nRendered:\n{rendered}"
        );
        assert!(
            rendered.contains(r#"method=""#),
            "/metrics proxy_requests_total must include 'method' label.\nRendered:\n{rendered}"
        );
        // proxy_upstream_errors_total must have error_type label.
        assert!(
            rendered.contains(r#"error_type=""#),
            "/metrics proxy_upstream_errors_total must include 'error_type' label.\nRendered:\n{rendered}"
        );
        // proxy_request_duration_seconds must have status label (not just globally).
        // Verify a rendered line contains both the histogram name and the status label.
        let has_duration_status = rendered.lines().any(|line| {
            line.contains("proxy_request_duration_seconds") && line.contains(r#"status=""#)
        });
        assert!(
            has_duration_status,
            "/metrics proxy_request_duration_seconds must include 'status' label on its own lines.\nRendered:\n{rendered}"
        );
    }

    #[tokio::test]
    async fn proxy_rejects_oversized_request_body() {
        // The proxy enforces a 10MB body limit. Sending >10MB should return 400.
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let errors_total = state.proxy.errors_total.clone();
        let app = build_router(state, 1000);

        // Create a body just over the limit
        let oversized = vec![b'x'; crate::proxy::MAX_BODY_SIZE + 1];
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    .body(Body::from(oversized))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "requests exceeding 10MB body limit must be rejected with 400"
        );
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["error"]["type"], "proxy_error");
        let request_id = json["error"]["request_id"].as_str().unwrap();
        assert!(
            request_id.starts_with("req_"),
            "oversized body error must include request_id with req_ prefix, got: {request_id}"
        );
        assert_eq!(
            errors_total.load(Ordering::Relaxed),
            1,
            "errors_total must increment on oversized request"
        );
    }

    #[tokio::test]
    async fn concurrency_limit_queues_excess_requests() {
        // Tower's ConcurrencyLimitLayer queues (not rejects) excess requests.
        // With max_connections=1, a second concurrent request is queued until
        // the first completes — both eventually succeed.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        // Slow upstream: holds the connection for 500ms before responding
        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(|| async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                (StatusCode::OK, "slow")
            });
            axum::serve(listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);

        // max_connections=1: only one request at a time
        let app = build_router(state, 1);

        // We need to bind to a real TCP port because tower::ServiceExt::oneshot
        // consumes the service. Instead, use into_make_service and send real HTTP.
        let test_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let test_addr = test_listener.local_addr().unwrap();
        let test_url = format!("http://{test_addr}");

        tokio::spawn(async move {
            axum::serve(test_listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        // Fire two requests concurrently: the first should succeed (after 500ms),
        // the second should be rejected (503) or queued. Tower's ConcurrencyLimitLayer
        // queues excess requests by default but may shed load.
        let req1 = client.get(format!("{test_url}/slow1")).send();
        let req2 = client.get(format!("{test_url}/slow2")).send();

        let (r1, r2) = tokio::join!(req1, req2);
        let s1 = r1.unwrap().status();
        let s2 = r2.unwrap().status();

        // Both should succeed because Tower's ConcurrencyLimit queues (not rejects).
        // The important thing is that the limit layer is applied and both complete.
        assert!(
            s1.is_success() && s2.is_success(),
            "both requests should eventually complete (queued, not rejected). s1={s1}, s2={s2}"
        );
    }

    #[tokio::test]
    async fn proxy_retries_timeout_exactly_three_attempts() {
        // Verify the proxy makes exactly 3 connection attempts (1 initial + 2 retries)
        // when the upstream times out. We track this via an atomic counter on the server.
        let connection_count = Arc::new(AtomicU64::new(0));
        let counter_clone = connection_count.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        // Slow upstream that never responds (triggers timeout) but counts connections
        let _server = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let cc = counter_clone.clone();
                tokio::spawn(async move {
                    cc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    // Hold connection open but never respond
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    drop(socket);
                });
            }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let metrics = ServiceMetrics::new();
        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url,
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_millis(50), // 50ms timeout to trigger quickly
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics,

            prometheus: test_prometheus_handle(),
        };

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/timeout-retry-test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);

        // Wait briefly for all connection handlers to register
        tokio::time::sleep(Duration::from_millis(50)).await;

        let attempts = connection_count.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            attempts, 3,
            "proxy must make exactly 3 attempts (1 initial + 2 retries) on timeout, got {attempts}"
        );
    }

    #[tokio::test]
    async fn proxy_does_not_retry_non_timeout_errors() {
        // Per spec: only UpstreamTimeout gets retries. Connection errors (UpstreamError)
        // must NOT be retried — verify exactly 1 connection attempt for a refused connection.
        let connection_count = Arc::new(AtomicU64::new(0));
        let counter_clone = connection_count.clone();

        // Bind then immediately drop the listener to get a port that refuses connections
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        // Re-bind to count connection attempts — accept and immediately close
        drop(listener);
        let listener = TcpListener::bind(addr).await.unwrap();
        let _server = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                counter_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                // Close immediately — simulates connection reset, not timeout
                drop(socket);
            }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/no-retry-test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);

        // Wait briefly for connection handler to register
        tokio::time::sleep(Duration::from_millis(50)).await;

        let attempts = connection_count.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            attempts, 1,
            "non-timeout errors must NOT be retried — expected 1 attempt, got {attempts}"
        );
    }

    #[tokio::test]
    async fn proxy_strips_host_header_before_forwarding() {
        // The client's Host header carries the proxy's hostname, but the upstream
        // expects its own hostname. Reqwest sets the correct Host from the URL,
        // so we must strip the client's Host before forwarding.
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .header("host", "anthropic-oauth-proxy.tailnet:443")
                    .header("authorization", "Bearer sk-test")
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

        // The host header reaching the upstream must be the upstream's own address,
        // not the proxy's tailnet hostname that the client sent
        let echoed_host = json["echoed_headers"]["host"].as_str().unwrap();
        assert!(
            !echoed_host.contains("anthropic-oauth-proxy"),
            "proxy must strip client's host header so upstream receives its own host, got: {echoed_host}"
        );
    }

    #[tokio::test]
    async fn proxy_protects_authorization_from_injection() {
        // Per spec: authorization header must pass through unchanged regardless
        // of injection configuration. Even if someone misconfigures an injection
        // rule for "authorization", the client's Bearer token must not be overwritten.
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(
            &upstream_url,
            vec![
                config::HeaderInjection {
                    name: "anthropic-beta".into(),
                    value: "oauth-2025-04-20".into(),
                },
                config::HeaderInjection {
                    name: "authorization".into(),
                    value: "Bearer INJECTED-SHOULD-NOT-APPEAR".into(),
                },
            ],
        );

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    .header("authorization", "Bearer sk-real-user-token")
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

        // The client's authorization must pass through, not be replaced by injection
        assert_eq!(
            json["echoed_headers"]["authorization"], "Bearer sk-real-user-token",
            "authorization header must pass through unchanged per spec, injection must not overwrite it"
        );
        // The other injection should still work
        assert_eq!(
            json["echoed_headers"]["anthropic-beta"], "oauth-2025-04-20",
            "non-authorization injections must still be applied"
        );
    }

    #[tokio::test]
    async fn health_endpoint_content_type_is_json() {
        let state = test_app_state("http://unused", vec![]);
        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        let content_type = response
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(
            content_type, "application/json",
            "health endpoint must return application/json Content-Type"
        );
    }

    #[tokio::test]
    async fn proxy_blocks_authorization_injection_even_without_client_auth() {
        // Per spec: authorization header is protected from injection regardless
        // of whether the client sends one. If someone misconfigures an injection
        // rule for "authorization" and the client sends no auth header, the
        // injected value must NOT be applied.
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(
            &upstream_url,
            vec![
                config::HeaderInjection {
                    name: "anthropic-beta".into(),
                    value: "oauth-2025-04-20".into(),
                },
                config::HeaderInjection {
                    name: "authorization".into(),
                    value: "Bearer INJECTED-SHOULD-NOT-APPEAR".into(),
                },
            ],
        );

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    // No authorization header sent by client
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

        // No authorization header should exist: the client sent none and the
        // injected one must be blocked. A strict `.is_none()` check catches any
        // regression where an authorization header leaks through from another source.
        assert!(
            json["echoed_headers"].get("authorization").is_none(),
            "authorization injection must be blocked even when client sends no auth header"
        );
        // The other injection should still work
        assert_eq!(
            json["echoed_headers"]["anthropic-beta"], "oauth-2025-04-20",
            "non-authorization injections must still be applied"
        );
    }

    #[tokio::test]
    async fn proxy_accepts_body_at_exact_size_limit() {
        // The proxy enforces a 10 MiB body limit. A body of exactly 10 MiB
        // must succeed, while 10 MiB + 1 byte is rejected. This boundary test
        // verifies the limit is inclusive (at-limit succeeds).
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        // Exactly at the limit should succeed
        let at_limit = vec![b'x'; crate::proxy::MAX_BODY_SIZE];
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    .body(Body::from(at_limit))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            response.status(),
            StatusCode::OK,
            "a request body of exactly 10 MiB must be accepted"
        );
    }

    #[tokio::test]
    async fn proxy_preserves_multi_value_request_headers() {
        // HTTP allows multiple values for the same header name (e.g. multiple
        // Cookie or Accept-Encoding values). The proxy must preserve all values
        // using append() rather than insert() when copying headers.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        let _server = tokio::spawn(async move {
            let app =
                axum::Router::new().fallback(|request: axum::http::Request<Body>| async move {
                    // Collect all values for each header name into arrays
                    let mut headers_map: std::collections::HashMap<String, Vec<String>> =
                        std::collections::HashMap::new();
                    for (name, value) in request.headers() {
                        headers_map
                            .entry(name.to_string())
                            .or_default()
                            .push(value.to_str().unwrap_or("").to_string());
                    }
                    let body = serde_json::json!({ "headers": headers_map });
                    (StatusCode::OK, axum::Json(body))
                });
            axum::serve(listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/test")
                    .header("x-multi", "value1")
                    .header("x-multi", "value2")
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

        let values = json["headers"]["x-multi"]
            .as_array()
            .expect("x-multi should be an array of values");
        assert_eq!(
            values.len(),
            2,
            "both multi-value header values must be preserved, got: {values:?}"
        );
        assert!(values.contains(&serde_json::json!("value1")));
        assert!(values.contains(&serde_json::json!("value2")));
    }

    #[tokio::test]
    async fn proxy_replaces_header_case_insensitively() {
        // HeaderMap is case-insensitive per HTTP spec. A client sending
        // "Anthropic-Beta: old" should have it replaced by the injection
        // config specifying "anthropic-beta: oauth-2025-04-20".
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(
            &upstream_url,
            vec![config::HeaderInjection {
                name: "anthropic-beta".into(),
                value: "oauth-2025-04-20".into(),
            }],
        );

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    // Mixed-case header name — injection should still replace it
                    .header("Anthropic-Beta", "old-value")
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

        assert_eq!(
            json["echoed_headers"]["anthropic-beta"], "oauth-2025-04-20",
            "case-insensitive header replacement must work"
        );
    }

    #[tokio::test]
    async fn proxy_records_in_stream_overloaded_error_without_altering_body() {
        // Anthropic can return HTTP 200 and report overload as an SSE error
        // event (issue #91). The client must receive the bytes unchanged while
        // the proxy counts the event as an upstream error.
        let sse_body = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_url = format!("http://{}", listener.local_addr().unwrap());
        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(move || async move {
                (
                    StatusCode::OK,
                    [("content-type", "text/event-stream; charset=utf-8")],
                    sse_body,
                )
            });
            axum::serve(listener, app).await.unwrap();
        });

        let handle = global_prometheus_handle();
        let mut state = test_app_state(&upstream_url, vec![]);
        state.prometheus = handle.clone();
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(body, sse_body.as_bytes());

        let rendered = handle.render();
        assert!(
            rendered
                .lines()
                .any(|line| line.starts_with("proxy_upstream_errors_total")
                    && line.contains(r#"error_type="stream_overloaded_error""#)),
            "in-stream overload must be counted.\nRendered:\n{rendered}"
        );
    }

    #[tokio::test]
    async fn proxy_counts_uninspectable_sse_outside_upstream_errors() {
        // A coverage gap (undecodable encoding) is not an upstream error and
        // must not feed the proxy_upstream_errors_total alert.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_url = format!("http://{}", listener.local_addr().unwrap());
        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(|| async {
                (
                    StatusCode::OK,
                    [
                        ("content-type", "text/event-stream"),
                        ("content-encoding", "br"),
                    ],
                    &b"\x0b\x02opaque"[..],
                )
            });
            axum::serve(listener, app).await.unwrap();
        });

        let handle = global_prometheus_handle();
        let mut state = test_app_state(&upstream_url, vec![]);
        state.prometheus = handle.clone();
        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let _ = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();

        let rendered = handle.render();
        assert!(
            rendered
                .lines()
                .any(|line| line.starts_with("proxy_sse_uninspected_total")),
            "uninspectable SSE must be counted separately.\nRendered:\n{rendered}"
        );
        assert!(
            !rendered.contains(r#"error_type="stream_uninspected""#),
            "coverage gaps must not be upstream errors.\nRendered:\n{rendered}"
        );
    }

    #[tokio::test]
    async fn proxy_streams_response_body() {
        // Verify that the proxy streams the upstream response body rather than
        // buffering it. We use a chunked upstream that sends data in parts.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(|| async {
                // Return a body that simulates SSE-style streamed chunks
                let body = "data: chunk1\n\ndata: chunk2\n\n";
                (
                    StatusCode::OK,
                    [("content-type", "text/event-stream")],
                    body,
                )
            });
            axum::serve(listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(
            content_type, "text/event-stream",
            "content-type must be preserved for SSE responses"
        );

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body_str = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            body_str.contains("data: chunk1"),
            "streamed body must contain first chunk"
        );
        assert!(
            body_str.contains("data: chunk2"),
            "streamed body must contain second chunk"
        );
    }

    #[tokio::test]
    async fn metrics_error_type_label_records_connection_value() {
        // The spec requires proxy_upstream_errors_total to carry an error_type
        // label with specific values ("timeout", "connection", "invalid_request").
        // This test verifies the actual label VALUE appears in Prometheus output,
        // not just that the label name exists.
        let handle = global_prometheus_handle();

        // Trigger a connection error (502) to record error_type="connection"
        let metrics = ServiceMetrics::new();
        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url: "http://127.0.0.1:1".into(),
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_secs(5),
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics,

            prometheus: handle.clone(),
        };
        let app = build_router(state, 1000);
        let _ = app
            .oneshot(Request::builder().uri("/fail").body(Body::empty()).unwrap())
            .await
            .unwrap();

        let rendered = handle.render();
        // Verify the specific error_type label value "connection" appears
        assert!(
            rendered.contains(r#"error_type="connection""#),
            "proxy_upstream_errors_total must record error_type=\"connection\" for connection failures.\nRendered:\n{rendered}"
        );
    }

    #[tokio::test]
    async fn metrics_records_method_label_for_post_requests() {
        // Verify that the method label in proxy_requests_total correctly reflects
        // the HTTP method used (POST in this case, not just GET).
        let handle = global_prometheus_handle();

        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let metrics = ServiceMetrics::new();
        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url,
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_secs(5),
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics,

            prometheus: handle.clone(),
        };
        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let rendered = handle.render();
        assert!(
            rendered.contains(r#"method="POST""#),
            "proxy_requests_total must record method=\"POST\" for POST requests.\nRendered:\n{rendered}"
        );
    }

    #[tokio::test]
    async fn metrics_histogram_records_buckets() {
        // Verify that proxy_request_duration_seconds produces histogram bucket
        // lines in Prometheus output, confirming it is a real histogram (not just
        // a counter or gauge).
        let handle = global_prometheus_handle();

        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let metrics = ServiceMetrics::new();
        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url,
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_secs(5),
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics,

            prometheus: handle.clone(),
        };
        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let rendered = handle.render();
        // With histogram buckets configured, the metric renders as a Prometheus
        // histogram with _bucket, _sum, and _count lines
        assert!(
            rendered.contains("proxy_request_duration_seconds_bucket"),
            "histogram must produce _bucket lines.\nRendered:\n{rendered}"
        );
        assert!(
            rendered.contains("proxy_request_duration_seconds_sum"),
            "histogram must produce _sum lines.\nRendered:\n{rendered}"
        );
        assert!(
            rendered.contains("proxy_request_duration_seconds_count"),
            "histogram must produce _count lines.\nRendered:\n{rendered}"
        );
        // Verify bucket lines carry the status label
        let has_bucket_with_status = rendered.lines().any(|line| {
            line.contains("proxy_request_duration_seconds_bucket{") && line.contains("status=")
        });
        assert!(
            has_bucket_with_status,
            "histogram bucket lines must include status label.\nRendered:\n{rendered}"
        );
    }

    #[tokio::test]
    async fn proxy_protects_authorization_case_insensitively() {
        // HTTP headers are case-insensitive. The authorization protection must
        // work regardless of the casing used in the injection config. This test
        // verifies that "Authorization" (mixed case) in config is also blocked.
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(
            &upstream_url,
            vec![
                config::HeaderInjection {
                    name: "anthropic-beta".into(),
                    value: "oauth-2025-04-20".into(),
                },
                config::HeaderInjection {
                    name: "Authorization".into(),
                    value: "Bearer INJECTED-MIXED-CASE".into(),
                },
            ],
        );

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    .header("authorization", "Bearer sk-real-token")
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

        assert_eq!(
            json["echoed_headers"]["authorization"], "Bearer sk-real-token",
            "mixed-case Authorization injection must be blocked; client token must pass through"
        );
        assert_eq!(
            json["echoed_headers"]["anthropic-beta"], "oauth-2025-04-20",
            "non-authorization injections must still be applied"
        );
    }

    #[tokio::test]
    async fn proxy_skips_invalid_header_name_and_applies_valid_ones() {
        // If a header injection config contains an invalid header name (e.g. with
        // spaces), the proxy must skip it with a warning and still apply the
        // remaining valid injections.
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(
            &upstream_url,
            vec![
                config::HeaderInjection {
                    name: "invalid header name".into(),
                    value: "should-be-skipped".into(),
                },
                config::HeaderInjection {
                    name: "anthropic-beta".into(),
                    value: "oauth-2025-04-20".into(),
                },
            ],
        );

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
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

        // Invalid header name must be skipped, not cause a panic or error response
        assert!(
            json["echoed_headers"].get("invalid header name").is_none(),
            "invalid header name must be skipped"
        );
        // Valid injection must still be applied
        assert_eq!(
            json["echoed_headers"]["anthropic-beta"], "oauth-2025-04-20",
            "valid header injection must still be applied alongside invalid ones"
        );
    }

    #[tokio::test]
    async fn proxy_skips_invalid_header_value_and_applies_valid_ones() {
        // If a header injection config contains an invalid header value (e.g. with
        // control characters), the proxy must skip it and still apply the remaining
        // valid injections.
        let (upstream_url, _server) = start_echo_server().await;
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(
            &upstream_url,
            vec![
                config::HeaderInjection {
                    name: "x-bad-value".into(),
                    value: "invalid\r\nvalue".into(),
                },
                config::HeaderInjection {
                    name: "anthropic-beta".into(),
                    value: "oauth-2025-04-20".into(),
                },
            ],
        );

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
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

        // Invalid header value must be skipped
        assert!(
            json["echoed_headers"].get("x-bad-value").is_none(),
            "header with invalid value must be skipped"
        );
        // Valid injection must still be applied
        assert_eq!(
            json["echoed_headers"]["anthropic-beta"], "oauth-2025-04-20",
            "valid header injection must still be applied alongside invalid values"
        );
    }

    #[tokio::test]
    async fn health_and_metrics_bypass_concurrency_limit() {
        // Health and metrics endpoints must respond even when the proxy's
        // concurrency limit (max_connections) is fully saturated. This ensures
        // K8s probes and Prometheus scrapes are never blocked by slow proxy traffic.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        // Slow upstream: holds connections for 2s before responding
        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(|| async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                (StatusCode::OK, "slow")
            });
            axum::serve(listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let state = test_app_state(&upstream_url, vec![]);
        // max_connections=1: only one proxy request can be in-flight at a time
        let app = build_router(state, 1);

        let test_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let test_addr = test_listener.local_addr().unwrap();
        let test_url = format!("http://{test_addr}");

        tokio::spawn(async move {
            axum::serve(test_listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        // Saturate the proxy's concurrency slot with a slow request
        let proxy_req = client.get(format!("{test_url}/slow-proxy"));

        // Fire the slow proxy request (don't await yet)
        let slow_future = tokio::spawn(async move { proxy_req.send().await });
        // Give it a moment to start occupying the slot
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Health and metrics must respond immediately despite the saturated slot
        let health = client
            .get(format!("{test_url}/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            health.status().as_u16(),
            200,
            "health endpoint must respond even when concurrency limit is saturated"
        );

        let metrics = client
            .get(format!("{test_url}/metrics"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            metrics.status().as_u16(),
            200,
            "metrics endpoint must respond even when concurrency limit is saturated"
        );

        // Clean up the slow request
        let _ = slow_future.await;
    }

    #[tokio::test]
    async fn proxy_resends_body_on_timeout_retry() {
        // The proxy clones body_bytes for each retry attempt. This test verifies
        // that the upstream receives the correct body on the successful retry,
        // not an empty or corrupted body.
        let received_bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
        let bodies_clone = received_bodies.clone();
        let attempt_count = Arc::new(AtomicU64::new(0));
        let attempt_clone = attempt_count.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        // Upstream that times out on first attempt, succeeds on second
        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(move |request: axum::http::Request<Body>| {
                let bc = bodies_clone.clone();
                let ac = attempt_clone.clone();
                async move {
                    let attempt = ac.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let body_bytes =
                        axum::body::to_bytes(request.into_body(), crate::proxy::MAX_BODY_SIZE)
                            .await
                            .unwrap();
                    let body_str = String::from_utf8_lossy(&body_bytes).to_string();
                    bc.lock().unwrap().push(body_str.clone());

                    if attempt == 0 {
                        // First attempt: hang to trigger timeout
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        (StatusCode::OK, body_str).into_response()
                    } else {
                        // Subsequent attempts: respond immediately with echoed body
                        (StatusCode::OK, body_str).into_response()
                    }
                }
            });
            axum::serve(listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let metrics = ServiceMetrics::new();
        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url,
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_millis(50), // Short timeout to trigger retry
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics,

            prometheus: test_prometheus_handle(),
        };

        let app = build_router(state, 1000);
        let request_body = r#"{"model":"claude-3","messages":[{"role":"user","content":"test"}]}"#;
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .method("POST")
                    .header("content-type", "application/json")
                    .body(Body::from(request_body))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            response.status(),
            StatusCode::OK,
            "retry attempt should succeed"
        );

        // Verify the response body is the echoed request body from the successful retry
        let resp_body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let resp_str = String::from_utf8(resp_body.to_vec()).unwrap();
        assert_eq!(
            resp_str, request_body,
            "successful retry must receive and echo the original request body"
        );

        // Verify the body was sent on the retry attempt (at least 2 attempts made)
        let bodies = received_bodies.lock().unwrap();
        assert!(
            bodies.len() >= 2,
            "upstream must receive body on retry attempts, got {} attempts",
            bodies.len()
        );
        // All attempts should receive the same body
        for (i, body) in bodies.iter().enumerate() {
            assert_eq!(
                body, request_body,
                "attempt {i} should receive the original request body, got: {body}"
            );
        }
    }

    /// Load test: verify the proxy sustains 100+ req/s throughput.
    ///
    /// This is a spec success criterion (specs/oauth-proxy.md "Success Criteria"):
    /// "Handles 100+ req/s sustained". The test fires 1000 requests across 50
    /// concurrent tasks through a real TCP listener to measure actual HTTP
    /// throughput including connection overhead, header injection, and response
    /// streaming. Marked `#[ignore]` because load tests are timing-sensitive and
    /// should not gate CI — run explicitly with:
    ///
    ///   cargo test -p oauth-proxy -- --ignored load_test_sustains_100_rps
    #[tokio::test]
    #[ignore]
    async fn load_test_sustains_100_rps() {
        // Start a mock upstream echo server
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let upstream_url = format!("http://{upstream_addr}");

        tokio::spawn(async move {
            let app =
                axum::Router::new().fallback(|request: axum::http::Request<Body>| async move {
                    let body_bytes =
                        axum::body::to_bytes(request.into_body(), crate::proxy::MAX_BODY_SIZE)
                            .await
                            .unwrap();
                    (StatusCode::OK, body_bytes)
                });
            axum::serve(upstream_listener, app).await.unwrap();
        });

        // Start the proxy on a real TCP listener so we measure actual HTTP throughput
        let metrics = ServiceMetrics::new();
        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::builder()
                    .pool_max_idle_per_host(100)
                    .build()
                    .unwrap(),
                upstream_url,
                provider: Arc::new(provider::PassthroughProvider::new(vec![
                    provider::passthrough::HeaderInjection {
                        name: "anthropic-beta".into(),
                        value: "oauth-2025-04-20".into(),
                    },
                ])),
                timeout: Duration::from_secs(5),
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics: metrics.clone(),
            prometheus: test_prometheus_handle(),
        };

        let app = build_router(state, 1000);
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let proxy_url = format!("http://{proxy_addr}");

        tokio::spawn(async move {
            axum::serve(proxy_listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Fire 1000 requests across 50 concurrent tasks (20 sequential per task)
        let total_requests: u64 = 1000;
        let concurrency: u64 = 50;
        let per_task = total_requests / concurrency;
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(100)
            .build()
            .unwrap();

        let start = Instant::now();
        let mut handles = Vec::new();

        for _ in 0..concurrency {
            let client = client.clone();
            let url = format!("{proxy_url}/v1/messages");
            handles.push(tokio::spawn(async move {
                let mut ok_count = 0u64;
                for _ in 0..per_task {
                    let resp = client
                        .post(&url)
                        .header("content-type", "application/json")
                        .header("authorization", "Bearer sk-test")
                        .body(r#"{"model":"claude-3"}"#)
                        .send()
                        .await
                        .unwrap();
                    if resp.status().is_success() {
                        // Consume the body to complete the request cycle
                        let _ = resp.bytes().await;
                        ok_count += 1;
                    }
                }
                ok_count
            }));
        }

        let mut total_ok = 0u64;
        for handle in handles {
            total_ok += handle.await.unwrap();
        }
        let elapsed = start.elapsed();
        let rps = total_ok as f64 / elapsed.as_secs_f64();

        assert_eq!(
            total_ok, total_requests,
            "all {total_requests} requests must succeed, got {total_ok}"
        );
        assert!(
            rps >= 100.0,
            "spec requires 100+ req/s sustained throughput, measured {rps:.1} req/s over {:.2}s",
            elapsed.as_secs_f64()
        );

        // Also verify the proxy's internal request counter matches
        let counted = metrics
            .requests_total
            .load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            counted, total_requests,
            "proxy request counter must match total requests sent"
        );
    }

    /// Get current process RSS (Resident Set Size) in bytes.
    ///
    /// Uses platform-specific APIs: `mach_task_basic_info` on macOS,
    /// `/proc/self/statm` on Linux. Returns None on unsupported platforms.
    fn current_rss_bytes() -> Option<usize> {
        #[cfg(target_os = "macos")]
        {
            use std::mem;
            // SAFETY: calling mach kernel API to read our own process memory stats.
            // This is a read-only query with no side effects.
            #[allow(deprecated)] // libc deprecates mach wrappers in favor of mach2 crate,
            // but mach2 v0.4 lacks the mach_task_basic_info struct definition
            unsafe {
                let task = libc::mach_task_self();
                let flavor = 5; // MACH_TASK_BASIC_INFO
                let mut info: libc::mach_task_basic_info = mem::zeroed();
                let mut count = (mem::size_of::<libc::mach_task_basic_info>()
                    / mem::size_of::<libc::natural_t>())
                    as libc::mach_msg_type_number_t;
                let kr = libc::task_info(
                    task,
                    flavor,
                    &mut info as *mut _ as libc::task_info_t,
                    &mut count,
                );
                if kr == 0 {
                    // KERN_SUCCESS
                    Some(info.resident_size as usize)
                } else {
                    None
                }
            }
        }
        #[cfg(target_os = "linux")]
        {
            // /proc/self/statm fields: size resident shared text lib data dt (in pages)
            if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
                let fields: Vec<&str> = statm.split_whitespace().collect();
                if fields.len() >= 2
                    && let Ok(resident_pages) = fields[1].parse::<usize>()
                {
                    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize };
                    return Some(resident_pages * page_size);
                }
            }
            None
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            None
        }
    }

    /// Memory soak test: verify no memory leaks under sustained load.
    ///
    /// This validates the spec success criterion (specs/oauth-proxy.md "Success Criteria"):
    /// "Zero memory growth over 24h". A full 24-hour soak is impractical in CI, so this
    /// compressed version runs 20,000 requests through the proxy after a warmup phase,
    /// sampling RSS at intervals. Any per-request memory leak (retained allocations,
    /// unbounded caches, connection pool growth) would manifest as linear RSS growth
    /// across the sample windows. The test asserts that post-warmup RSS growth stays
    /// under 5 MiB — enough headroom for OS-level jitter while catching real leaks
    /// (20,000 requests with even a 256-byte-per-request leak would grow ~5 MiB).
    ///
    /// Marked `#[ignore]` because soak tests take longer than unit tests and should
    /// not gate CI. Run explicitly with:
    ///
    ///   cargo test -p oauth-proxy -- --ignored memory_soak_test_zero_growth
    #[tokio::test]
    #[ignore]
    async fn memory_soak_test_zero_growth() {
        let rss = match current_rss_bytes() {
            Some(r) => r,
            None => {
                eprintln!(
                    "skipping memory soak test: RSS measurement not supported on this platform"
                );
                return;
            }
        };
        let _ = rss; // Confirm measurement works before setup

        // Start a mock upstream echo server
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let upstream_url = format!("http://{upstream_addr}");

        tokio::spawn(async move {
            let app =
                axum::Router::new().fallback(|request: axum::http::Request<Body>| async move {
                    let body_bytes =
                        axum::body::to_bytes(request.into_body(), crate::proxy::MAX_BODY_SIZE)
                            .await
                            .unwrap();
                    (StatusCode::OK, body_bytes)
                });
            axum::serve(upstream_listener, app).await.unwrap();
        });

        // Start the proxy on a real TCP listener
        let metrics = ServiceMetrics::new();
        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::builder()
                    .pool_max_idle_per_host(100)
                    .build()
                    .unwrap(),
                upstream_url,
                provider: Arc::new(provider::PassthroughProvider::new(vec![
                    provider::passthrough::HeaderInjection {
                        name: "anthropic-beta".into(),
                        value: "oauth-2025-04-20".into(),
                    },
                ])),
                timeout: Duration::from_secs(5),
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics,
            prometheus: test_prometheus_handle(),
        };

        let app = build_router(state, 1000);
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let proxy_url = format!("http://{proxy_addr}");

        tokio::spawn(async move {
            axum::serve(proxy_listener, app).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(50)).await;

        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(100)
            .build()
            .unwrap();

        // Warmup phase: fill connection pools, internal caches, and trigger any
        // one-time allocations so they don't skew the measurement window.
        let warmup_requests = 2000;
        for _ in 0..warmup_requests {
            let resp = client
                .post(format!("{proxy_url}/v1/messages"))
                .header("content-type", "application/json")
                .header("authorization", "Bearer sk-test")
                .body(r#"{"model":"claude-3","max_tokens":1}"#)
                .send()
                .await
                .unwrap();
            let _ = resp.bytes().await;
        }

        // Force a brief pause to let any deferred deallocation settle
        tokio::time::sleep(Duration::from_millis(100)).await;

        let rss_after_warmup = current_rss_bytes().unwrap();

        // Sustained load phase: 20,000 requests across 10 concurrent tasks
        let total_requests: u64 = 20_000;
        let concurrency: u64 = 10;
        let per_task = total_requests / concurrency;
        let mut handles = Vec::new();

        for _ in 0..concurrency {
            let client = client.clone();
            let url = format!("{proxy_url}/v1/messages");
            handles.push(tokio::spawn(async move {
                let mut ok_count = 0u64;
                for _ in 0..per_task {
                    let resp = client
                        .post(&url)
                        .header("content-type", "application/json")
                        .header("authorization", "Bearer sk-test")
                        .body(r#"{"model":"claude-3","max_tokens":1}"#)
                        .send()
                        .await
                        .unwrap();
                    let _ = resp.bytes().await;
                    ok_count += 1;
                }
                ok_count
            }));
        }

        let mut total_ok = 0u64;
        for handle in handles {
            total_ok += handle.await.unwrap();
        }

        assert_eq!(total_ok, total_requests, "all soak requests must succeed");

        // Brief pause for deferred deallocation
        tokio::time::sleep(Duration::from_millis(100)).await;

        let rss_after_soak = current_rss_bytes().unwrap();
        let growth_bytes = rss_after_soak.saturating_sub(rss_after_warmup);
        let growth_mib = growth_bytes as f64 / (1024.0 * 1024.0);

        // A 256-byte-per-request leak across 20,000 requests would grow ~5 MiB.
        // Allow 5 MiB of headroom for OS-level jitter (page reclamation timing,
        // thread stack growth, allocator fragmentation).
        let max_growth_mib = 5.0;

        eprintln!(
            "memory soak results: warmup_rss={:.1} MiB, final_rss={:.1} MiB, growth={:.2} MiB ({} requests)",
            rss_after_warmup as f64 / (1024.0 * 1024.0),
            rss_after_soak as f64 / (1024.0 * 1024.0),
            growth_mib,
            total_requests,
        );

        assert!(
            growth_mib < max_growth_mib,
            "spec requires zero memory growth under sustained load; measured {growth_mib:.2} MiB growth over {total_requests} requests (limit: {max_growth_mib} MiB). This indicates a memory leak."
        );
    }

    #[tokio::test]
    async fn listener_bind_fails_when_port_in_use() {
        // Per spec: ListenerBindError when port is already in use.
        // The bind path in main() uses TcpListener::bind with anyhow context.
        // Verify that binding to an occupied port produces an error with the address.
        let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = first.local_addr().unwrap();

        let result = TcpListener::bind(addr).await;
        assert!(result.is_err(), "binding to an occupied port must fail");
        let err = result.unwrap_err();
        assert_eq!(
            err.kind(),
            std::io::ErrorKind::AddrInUse,
            "error kind must be AddrInUse, got {:?}",
            err.kind()
        );
    }

    // --- OAuth provider integration tests ---

    /// Create a test credential store with accounts that have far-future expiry.
    pub(super) async fn test_oauth_credential_store(
        dir: &tempfile::TempDir,
        accounts: &[&str],
    ) -> Arc<anthropic_auth::CredentialStore> {
        let path = dir.path().join("credentials.json");
        let store = anthropic_auth::CredentialStore::load(path).await.unwrap();
        let far_future = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
            + 3_600_000; // 1 hour from now
        for id in accounts {
            store
                .add(
                    id.to_string(),
                    anthropic_auth::Credential {
                        credential_type: "oauth".to_string(),
                        refresh: format!("refresh_{id}"),
                        access: format!("access_{id}"),
                        expires: far_future,
                    },
                )
                .await
                .unwrap();
        }
        Arc::new(store)
    }

    /// Build an AppState with the OAuth provider backed by a real pool.
    pub(super) fn test_oauth_app_state(
        upstream_url: &str,
        pool: Arc<anthropic_pool::Pool>,
        pool_size: usize,
    ) -> AppState {
        let metrics = ServiceMetrics::new();
        let provider: Arc<dyn provider::Provider> =
            Arc::new(crate::provider_impl::AnthropicOAuthProvider::new(pool));
        AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url: upstream_url.to_string(),
                provider,
                timeout: Duration::from_secs(5),
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: pool_size,
            },
            metrics,
            prometheus: test_prometheus_handle(),
        }
    }

    async fn scrape_metrics(state: AppState) -> String {
        let response = build_router(state, 1000)
            .oneshot(
                Request::builder()
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }

    fn pool_status_lines(rendered: &str, account_id: &str) -> Vec<String> {
        let prefix = format!("pool_account_status{{account_id=\"{account_id}\",");
        let mut lines: Vec<String> = rendered
            .lines()
            .filter(|l| l.starts_with(&prefix))
            .map(str::to_string)
            .collect();
        lines.sort_unstable();
        lines
    }

    #[tokio::test]
    async fn metrics_endpoint_exposes_build_info_before_any_traffic() {
        // Issue #84: the installed recorder must already carry a series so the
        // first scrape of a fresh process is never an empty body.
        let mut state = test_app_state("http://unused", vec![]);
        state.prometheus = global_prometheus_handle();

        let rendered = scrape_metrics(state).await;
        assert!(
            rendered.contains("# HELP proxy_build_info "),
            "build info must carry HELP text.\nRendered:\n{rendered}"
        );
        assert!(
            rendered.contains(&format!(
                "proxy_build_info{{version=\"{}\"}} 1",
                env!("CARGO_PKG_VERSION")
            )),
            "build info must be present with no prior traffic.\nRendered:\n{rendered}"
        );
    }

    /// Provider whose health check never completes, standing in for a pool
    /// whose locks are held.
    struct StalledHealthProvider;

    impl provider::Provider for StalledHealthProvider {
        fn id(&self) -> &str {
            "stalled"
        }

        fn needs_body(&self) -> bool {
            false
        }

        fn prepare_request<'a>(
            &'a self,
            _headers: &'a mut reqwest::header::HeaderMap,
            _body: &'a mut serde_json::Value,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = provider::Result<Option<String>>> + Send + 'a>,
        > {
            Box::pin(async { Ok(None) })
        }

        fn classify_error(&self, _status: u16, _body: &str) -> provider::ErrorClassification {
            provider::ErrorClassification::Transient
        }

        fn report_error(
            &self,
            _account_id: &str,
            _classification: provider::ErrorClassification,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = provider::Result<()>> + Send + '_>>
        {
            Box::pin(async { Ok(()) })
        }

        fn health(
            &self,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = provider::ProviderHealth> + Send + '_>,
        > {
            Box::pin(std::future::pending())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn metrics_endpoint_renders_when_pool_health_stalls() {
        // A scrape must not hang behind pool locks; it serves the existing
        // series (including build info) once the bounded health wait expires.
        let mut state = test_app_state("http://unused", vec![]);
        state.proxy.provider = Arc::new(StalledHealthProvider);
        state.prometheus = global_prometheus_handle();

        let rendered = tokio::time::timeout(Duration::from_secs(30), scrape_metrics(state))
            .await
            .expect("/metrics must respond even when pool health stalls");
        assert!(
            rendered.contains("proxy_build_info"),
            "stalled scrape must still render existing series.\nRendered:\n{rendered}"
        );
    }

    #[tokio::test]
    async fn metrics_endpoint_derives_pool_account_status_from_pool_state() {
        // pool_account_status must follow pool-internal transitions (refresh
        // disables, cooldown expiry, admin removal), not just the proxy paths.
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["scrape-a", "scrape-b"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["scrape-a".into(), "scrape-b".into()],
            Duration::from_secs(60),
            store,
            reqwest::Client::new(),
        ));
        let mut state = test_oauth_app_state("http://unused", pool.clone(), 2);
        state.prometheus = global_prometheus_handle();

        let rendered = scrape_metrics(state.clone()).await;
        assert_eq!(
            pool_status_lines(&rendered, "scrape-a"),
            vec![
                "pool_account_status{account_id=\"scrape-a\",status=\"available\"} 1",
                "pool_account_status{account_id=\"scrape-a\",status=\"cooling_down\"} 0",
                "pool_account_status{account_id=\"scrape-a\",status=\"disabled\"} 0",
            ]
        );

        pool.set_status("scrape-a", anthropic_pool::AccountStatus::Disabled)
            .await;
        pool.remove_account("scrape-b").await;

        let rendered = scrape_metrics(state).await;
        assert_eq!(
            pool_status_lines(&rendered, "scrape-a"),
            vec![
                "pool_account_status{account_id=\"scrape-a\",status=\"available\"} 0",
                "pool_account_status{account_id=\"scrape-a\",status=\"cooling_down\"} 0",
                "pool_account_status{account_id=\"scrape-a\",status=\"disabled\"} 1",
            ]
        );
        assert_eq!(
            pool_status_lines(&rendered, "scrape-b"),
            vec![
                "pool_account_status{account_id=\"scrape-b\",status=\"available\"} 0",
                "pool_account_status{account_id=\"scrape-b\",status=\"cooling_down\"} 0",
                "pool_account_status{account_id=\"scrape-b\",status=\"disabled\"} 0",
            ],
            "a removed account must not keep reporting a status"
        );
    }

    #[tokio::test]
    async fn oauth_provider_injects_bearer_token() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        let (upstream_url, _handle) = start_echo_server().await;
        let state = test_oauth_app_state(&upstream_url, pool, 1);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"model": "claude-sonnet-4-20250514", "messages": []})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        // Verify Bearer token was injected
        let auth = json["echoed_headers"]["authorization"].as_str().unwrap();
        assert!(
            auth.starts_with("Bearer access_acct-1"),
            "expected Bearer token, got: {auth}"
        );
    }

    #[tokio::test]
    async fn oauth_provider_strips_client_authorization() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        let (upstream_url, _handle) = start_echo_server().await;
        let state = test_oauth_app_state(&upstream_url, pool, 1);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer sk-client-key-should-be-stripped")
                    .body(Body::from(
                        serde_json::json!({"model": "claude-sonnet-4-20250514", "messages": []})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        // Client auth should be replaced with pool token, not passed through
        let auth = json["echoed_headers"]["authorization"].as_str().unwrap();
        assert!(
            !auth.contains("sk-client-key"),
            "client auth must be stripped in OAuth mode"
        );
        assert!(
            auth.starts_with("Bearer access_acct-1"),
            "pool token must be injected"
        );
    }

    #[tokio::test]
    async fn oauth_provider_injects_required_headers() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        let (upstream_url, _handle) = start_echo_server().await;
        let state = test_oauth_app_state(&upstream_url, pool, 1);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"model": "claude-sonnet-4-20250514", "messages": []})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let headers = &json["echoed_headers"];

        // Verify all required OAuth headers
        let beta = headers["anthropic-beta"].as_str().unwrap();
        assert!(beta.contains("oauth-2025-04-20"), "missing oauth beta flag");
        assert!(
            beta.contains("interleaved-thinking-2025-05-14"),
            "missing thinking beta flag"
        );
        assert!(
            beta.contains("context-management-2025-06-27"),
            "missing context beta flag"
        );
        // Tier 1 CC-fidelity flags (docs/audits/anthropic-beta-flags.md)
        assert!(
            beta.contains("claude-code-20250219"),
            "missing claude-code identity beta flag"
        );
        assert!(
            beta.contains("advanced-tool-use-2025-11-20"),
            "missing advanced-tool-use beta flag"
        );
        assert!(
            beta.contains("extended-cache-ttl-2025-04-11"),
            "missing extended-cache-ttl beta flag"
        );
        assert!(
            beta.contains("prompt-caching-scope-2026-01-05"),
            "missing prompt-caching-scope beta flag"
        );
        assert!(
            beta.contains("thinking-token-count-2026-05-13"),
            "missing thinking-token-count beta flag"
        );
        assert!(
            beta.contains("advisor-tool-2026-03-01"),
            "missing advisor-tool beta flag"
        );
        assert!(
            beta.contains("cache-diagnosis-2026-04-07"),
            "missing cache-diagnosis beta flag"
        );

        assert_eq!(
            headers["anthropic-dangerous-direct-browser-access"]
                .as_str()
                .unwrap(),
            "true"
        );
        assert_eq!(headers["anthropic-version"].as_str().unwrap(), "2023-06-01");
        assert_eq!(headers["x-app"].as_str().unwrap(), "cli");
        // Genuine Claude Code does not send x-anthropic-billing-header as an
        // HTTP header (it is a system-block attribution since 2.1.280), and a
        // present/absent A/B showed it is not required for acceptance
        // (INC-2026-001 D003/R016). The proxy must not emit it.
        assert!(
            headers.get("x-anthropic-billing-header").is_none(),
            "x-anthropic-billing-header must not be injected"
        );
        assert!(
            headers["user-agent"]
                .as_str()
                .unwrap()
                .contains("claude-cli")
        );
    }

    #[tokio::test]
    async fn oauth_provider_strips_client_billing_header() {
        // A client (e.g. a Pi models.json mirror of the old constant) may still
        // send x-anthropic-billing-header. It must not reach upstream.
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));
        let (upstream_url, _handle) = start_echo_server().await;
        let state = test_oauth_app_state(&upstream_url, pool, 1);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .header(
                        "x-anthropic-billing-header",
                        "cc_version=0.0.0.000; cc_entrypoint=test; cch=00000;",
                    )
                    .body(Body::from(
                        serde_json::json!({"model": "claude-sonnet-4-20250514", "messages": []})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let headers = &json["echoed_headers"];
        assert!(
            headers.get("x-anthropic-billing-header").is_none(),
            "client-supplied x-anthropic-billing-header must be stripped"
        );
        assert_eq!(headers["x-app"].as_str().unwrap(), "cli");
    }

    #[tokio::test]
    async fn oauth_provider_merges_client_beta_flags() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        let (upstream_url, _handle) = start_echo_server().await;
        let state = test_oauth_app_state(&upstream_url, pool, 1);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .header(
                        "anthropic-beta",
                        "custom-feature-2025-01-01,oauth-2025-04-20",
                    )
                    .header("anthropic-beta", "second-line-feature-2025-01-01")
                    .body(Body::from(
                        serde_json::json!({"model": "claude-sonnet-4-20250514", "messages": []})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let beta = json["echoed_headers"]["anthropic-beta"].as_str().unwrap();

        // Client's custom flag should be merged
        assert!(
            beta.contains("custom-feature-2025-01-01"),
            "client beta flag must be merged"
        );
        assert!(
            beta.contains("second-line-feature-2025-01-01"),
            "flags from a repeated anthropic-beta header must be merged, got {beta}"
        );
        // oauth-2025-04-20 should appear exactly once (deduplicated)
        assert_eq!(
            beta.matches("oauth-2025-04-20").count(),
            1,
            "duplicate beta flags must be deduplicated"
        );
        // All required flags present
        assert!(beta.contains("interleaved-thinking-2025-05-14"));
        assert!(beta.contains("context-management-2025-06-27"));
    }

    #[tokio::test]
    async fn oauth_provider_injects_system_prompt_for_sonnet() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        let (upstream_url, _handle) = start_echo_server().await;
        let state = test_oauth_app_state(&upstream_url, pool, 1);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "model": "claude-sonnet-4-20250514",
                            "messages": [{"role": "user", "content": "hi"}]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        // The echo server returns the body as a string — parse it to check system prompt
        let upstream_body: serde_json::Value =
            serde_json::from_str(json["body"].as_str().unwrap()).unwrap();
        let system_arr = upstream_body["system"]
            .as_array()
            .expect("system must be an array of content blocks");
        let first_text = system_arr[0]["text"].as_str().unwrap();
        assert!(
            first_text.starts_with("You are Claude Code"),
            "system prompt prefix must be injected for Sonnet: {first_text}"
        );
    }

    #[tokio::test]
    async fn oauth_provider_injects_system_prompt_for_haiku() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        let (upstream_url, _handle) = start_echo_server().await;
        let state = test_oauth_app_state(&upstream_url, pool, 1);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "model": "claude-3-haiku-20240307",
                            "messages": [{"role": "user", "content": "hi"}]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let upstream_body: serde_json::Value =
            serde_json::from_str(json["body"].as_str().unwrap()).unwrap();

        // Haiku gets system prompt prefix under OAuth (consistent with Loom)
        let system_arr = upstream_body["system"]
            .as_array()
            .expect("system must be an array of content blocks");
        assert_eq!(
            system_arr[0]["text"].as_str().unwrap(),
            anthropic_auth::REQUIRED_SYSTEM_PROMPT_PREFIX,
            "system prompt prefix must be injected for Haiku under OAuth"
        );
    }

    #[tokio::test]
    async fn oauth_provider_quota_failover() {
        // Set up two accounts so failover can switch
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-a", "acct-b"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-a".into(), "acct-b".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        // Mock server that returns 429 with quota message for first request,
        // then 200 for second request.
        use std::sync::atomic::AtomicUsize;
        let call_count = Arc::new(AtomicUsize::new(0));
        let call_count_clone = call_count.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(
                move |_request: axum::http::Request<Body>| {
                    let cc = call_count_clone.clone();
                    async move {
                        let count = cc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if count == 0 {
                            // First call: 429 quota exhaustion
                            (
                                StatusCode::TOO_MANY_REQUESTS,
                                serde_json::json!({"error":{"message":"You've exceeded your 5-hour usage limit"}}).to_string(),
                            )
                        } else {
                            // Second call: success
                            (StatusCode::OK, r#"{"ok": true}"#.to_string())
                        }
                    }
                },
            );
            axum::serve(listener, app).await.unwrap();
        });

        let state = test_oauth_app_state(&upstream_url, pool, 2);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "model": "claude-sonnet-4-20250514",
                            "messages": [{"role": "user", "content": "hi"}]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        // After failover to second account, should succeed
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "failover to second account should succeed"
        );

        // Should have made 2 upstream calls (first 429, second 200)
        assert_eq!(
            call_count.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "should have made exactly 2 upstream calls"
        );
    }

    #[tokio::test]
    async fn oauth_provider_permanent_error_returns_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1", "acct-2"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into(), "acct-2".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        // Mock server that always returns 401
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        let call_count = Arc::new(AtomicUsize::new(0));
        let cc = call_count.clone();
        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(move |_: axum::http::Request<Body>| {
                let cc = cc.clone();
                async move {
                    cc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    (StatusCode::UNAUTHORIZED, r#"{"error":"unauthorized"}"#)
                }
            });
            axum::serve(listener, app).await.unwrap();
        });

        let state = test_oauth_app_state(&upstream_url, pool, 2);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "model": "claude-sonnet-4-20250514",
                            "messages": []
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        // Permanent error: should return 401 immediately (no failover)
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            call_count.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "permanent errors should not trigger failover"
        );
    }

    #[tokio::test]
    async fn oauth_provider_transient_error_returns_once_without_penalizing_account() {
        // A transient upstream error (here 529 overloaded) must be returned to the
        // client verbatim from a single upstream call: no failover to the second
        // account, and no cooldown or disable on the account that saw it.
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1", "acct-2"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into(), "acct-2".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        let upstream_body =
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
        let call_count = Arc::new(AtomicUsize::new(0));
        let cc = call_count.clone();
        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(move |_: axum::http::Request<Body>| {
                let cc = cc.clone();
                async move {
                    cc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    (
                        StatusCode::from_u16(529).unwrap(),
                        [("x-upstream-marker", "transient")],
                        upstream_body,
                    )
                }
            });
            axum::serve(listener, app).await.unwrap();
        });

        let state = test_oauth_app_state(&upstream_url, pool.clone(), 2);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "model": "claude-sonnet-4-20250514",
                            "messages": []
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status().as_u16(), 529);
        assert_eq!(
            response.headers().get("x-upstream-marker").unwrap(),
            "transient"
        );
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(body, upstream_body.as_bytes());
        assert_eq!(
            call_count.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "transient errors must not trigger failover"
        );

        let health = pool.health().await;
        assert_eq!(health["status"], "healthy");
        assert_eq!(
            health["accounts_available"], 2,
            "transient errors must not cool down or disable the account"
        );
    }

    #[tokio::test]
    async fn oauth_provider_pool_exhausted_returns_503() {
        // Single account, will be exhausted by quota error
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        // Mock server always returns 429 quota
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        let _server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(|_: axum::http::Request<Body>| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    r#"{"error":{"message":"5-hour usage limit exceeded"}}"#,
                )
            });
            axum::serve(listener, app).await.unwrap();
        });

        let state = test_oauth_app_state(&upstream_url, pool, 1);
        let app = build_router(state, 1000);

        // First request: quota exhaustion on only account → 429 returned
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "model": "claude-sonnet-4-20250514",
                            "messages": []
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        // With only one account and max_failover_attempts=1, the 429 is returned
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn oauth_health_endpoint_includes_pool() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_oauth_credential_store(&dir, &["acct-1", "acct-2"]).await;
        let pool = Arc::new(anthropic_pool::Pool::new(
            vec!["acct-1".into(), "acct-2".into()],
            Duration::from_secs(7200),
            store,
            reqwest::Client::new(),
        ));

        let state = test_oauth_app_state("http://unused", pool, 2);
        let app = build_router(state, 1000);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/health")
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

        assert_eq!(json["mode"], "anthropic");
        assert_eq!(json["status"], "healthy");
        assert!(json["pool"].is_object(), "health must include pool details");
        assert_eq!(json["pool"]["accounts_total"], 2);
        assert_eq!(json["pool"]["accounts_available"], 2);
        assert_eq!(json["pool"]["status"], "healthy");
    }

    #[tokio::test]
    async fn proxy_stream_idle_timeout_terminates_stalled_stream() {
        // Verify the IdleTimeoutStream terminates when the upstream stops sending
        // mid-stream. The mock sends HTTP 200 + 2 SSE chunks then holds the
        // connection open without further data.
        use std::io::Write;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream_url = format!("http://{addr}");

        let _server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    // Read the full HTTP request (consume until we see \r\n\r\n)
                    let mut buf = vec![0u8; 4096];
                    let mut total = 0;
                    loop {
                        let n = tokio::io::AsyncReadExt::read(&mut socket, &mut buf[total..])
                            .await
                            .unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        total += n;
                        if total >= 4 && buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }

                    // Send HTTP response with 2 SSE chunks then stall
                    let response = "HTTP/1.1 200 OK\r\n\
                        content-type: text/event-stream\r\n\
                        transfer-encoding: chunked\r\n\
                        \r\n";
                    let _ =
                        tokio::io::AsyncWriteExt::write_all(&mut socket, response.as_bytes()).await;

                    // Send chunk 1
                    let chunk1 = b"data: chunk1\n\n";
                    let mut encoded = Vec::new();
                    write!(encoded, "{:x}\r\n", chunk1.len()).unwrap();
                    encoded.extend_from_slice(chunk1);
                    encoded.extend_from_slice(b"\r\n");
                    let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, &encoded).await;
                    let _ = tokio::io::AsyncWriteExt::flush(&mut socket).await;

                    tokio::time::sleep(Duration::from_millis(10)).await;

                    // Send chunk 2
                    let chunk2 = b"data: chunk2\n\n";
                    let mut encoded2 = Vec::new();
                    write!(encoded2, "{:x}\r\n", chunk2.len()).unwrap();
                    encoded2.extend_from_slice(chunk2);
                    encoded2.extend_from_slice(b"\r\n");
                    let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, &encoded2).await;
                    let _ = tokio::io::AsyncWriteExt::flush(&mut socket).await;

                    // Stall: hold the connection open but send nothing
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    drop(socket);
                });
            }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let metrics = ServiceMetrics::new();
        let state = AppState {
            proxy: ProxyState {
                client: reqwest::Client::new(),
                upstream_url,
                provider: Arc::new(provider::PassthroughProvider::new(vec![])),
                timeout: Duration::from_millis(200), // Short idle timeout
                requests_total: metrics.requests_total.clone(),
                errors_total: metrics.errors_total.clone(),
                in_flight: metrics.in_flight.clone(),
                max_failover_attempts: 1,
            },
            metrics,
            prometheus: test_prometheus_handle(),
        };

        let app = build_router(state, 1000);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/messages")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);

        // Collect the full body — the idle timeout should terminate the stream
        // after ~200ms of silence following the second chunk
        let body = tokio::time::timeout(
            Duration::from_secs(5),
            axum::body::to_bytes(response.into_body(), 1024 * 1024),
        )
        .await
        .expect("body collection must not hang (idle timeout should fire)")
        .expect("body bytes must be readable");

        let body_str = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            body_str.contains("data: chunk1"),
            "must receive first chunk before idle timeout"
        );
        assert!(
            body_str.contains("data: chunk2"),
            "must receive second chunk before idle timeout"
        );
    }
}
