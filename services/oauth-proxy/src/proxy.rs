//! HTTP proxy logic
//!
//! Receives inbound requests, strips hop-by-hop headers, delegates auth to the
//! provider, and forwards to the upstream URL. Returns the upstream response
//! verbatim (including error status codes from upstream).

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::Stream;
use provider::Provider;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::time::Sleep;
use tracing::{error, info, instrument, warn};

/// Maximum retry attempts for upstream timeouts (spec: 2 retries = 3 total attempts)
const MAX_UPSTREAM_ATTEMPTS: u32 = 3;

/// Fixed backoff between upstream timeout retries (spec: 100ms)
const UPSTREAM_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Maximum request body size (spec: 10 MiB)
pub const MAX_BODY_SIZE: usize = 10 * 1024 * 1024;

/// Headers to strip before forwarding (hop-by-hop per RFC 2616 Section 13.5.1)
const HOP_BY_HOP_HEADERS: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Shared state passed to the proxy handler via axum State extractor
#[derive(Clone)]
pub struct ProxyState {
    pub client: reqwest::Client,
    pub upstream_url: String,
    pub provider: Arc<dyn Provider>,
    pub timeout: Duration,
    pub requests_total: Arc<std::sync::atomic::AtomicU64>,
    pub errors_total: Arc<std::sync::atomic::AtomicU64>,
    pub in_flight: Arc<std::sync::atomic::AtomicU64>,
    /// Maximum failover attempts for quota exhaustion. Equals pool size in OAuth
    /// mode (each attempt uses a different account). Set to 1 in passthrough mode
    /// (no failover, just forward the error).
    pub max_failover_attempts: usize,
}

/// RAII guard that records OTel span attributes when dropped, ensuring every
/// exit path from proxy_request produces a complete span. When OTel is disabled
/// (no OpenTelemetryLayer in subscriber), all set_attribute calls are no-ops.
struct SpanRecorder {
    method: String,
    path: String,
    server_address: String,
    request_id: String,
    pool_mode: String,
    status_code: u16,
    account_id: Option<String>,
    error_type: Option<&'static str>,
    failover_attempt: usize,
    params: crate::params::ProxyParams,
}

impl Drop for SpanRecorder {
    fn drop(&mut self) {
        crate::telemetry::record_span(
            &self.method,
            &self.path,
            &self.server_address,
            self.status_code,
            self.account_id.as_deref(),
            self.error_type,
            self.failover_attempt,
            &self.request_id,
            &self.pool_mode,
            &self.params,
        );
    }
}

/// RAII guard that decrements the in-flight counter when dropped, ensuring the
/// counter stays accurate even if the handler returns early or panics.
struct InFlightGuard(Arc<std::sync::atomic::AtomicU64>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

// Wraps a byte stream with an idle timeout that resets on each received chunk.
// If no data arrives within the timeout window, the stream terminates cleanly
// (returns None). This protects against dead upstream connections mid-stream
// without killing healthy long-running SSE streams that send periodic data.
pin_project_lite::pin_project! {
    struct IdleTimeoutStream<S> {
        #[pin]
        inner: S,
        #[pin]
        deadline: Sleep,
        timeout: Duration,
        timed_out: bool,
    }
}

impl<S> IdleTimeoutStream<S> {
    fn new(inner: S, timeout: Duration) -> Self {
        Self {
            inner,
            deadline: tokio::time::sleep(timeout),
            timeout,
            timed_out: false,
        }
    }
}

impl<S, E> Stream for IdleTimeoutStream<S>
where
    S: Stream<Item = Result<Bytes, E>>,
    E: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    type Item = Result<Bytes, Box<dyn std::error::Error + Send + Sync>>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut this = self.project();

        if *this.timed_out {
            return Poll::Ready(None);
        }

        if this.deadline.as_mut().poll(cx).is_ready() {
            *this.timed_out = true;
            warn!("upstream idle timeout after {}s", this.timeout.as_secs());
            return Poll::Ready(None);
        }

        match this.inner.poll_next(cx) {
            Poll::Ready(Some(Ok(bytes))) => {
                this.deadline
                    .reset(tokio::time::Instant::now() + *this.timeout);
                Poll::Ready(Some(Ok(bytes)))
            }
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e.into()))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// JSON error response per spec: {"error":{"type":"proxy_error","message":"...","request_id":"req_..."}}
fn error_response(status: StatusCode, message: &str, request_id: &str) -> Response {
    let body = serde_json::json!({
        "error": {
            "type": "proxy_error",
            "message": message,
            "request_id": request_id,
        }
    });
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

/// Proxy an inbound request to upstream with header injection, retries, and failover.
///
/// Retry strategy per spec: UpstreamTimeout gets 2 retries with 100ms fixed backoff.
/// Failover strategy: QuotaExceeded triggers account switch and re-send; Permanent
/// errors disable the account and return the error; Transient errors are returned.
#[instrument(skip_all, fields(request_id = %request_id, method = %request.method(), path = %request.uri().path()))]
pub async fn proxy_request(
    state: &ProxyState,
    request: axum::http::Request<axum::body::Body>,
    request_id: String,
) -> Response {
    let start = Instant::now();
    state
        .requests_total
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    state
        .in_flight
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _in_flight_guard = InFlightGuard(state.in_flight.clone());

    let method = request.method().clone();
    let method_str = method.to_string();
    let uri = request.uri().clone();
    let path_str = uri.path().to_string();
    let pool_mode = if state.provider.needs_body() {
        "oauth"
    } else {
        "passthrough"
    };

    // SpanRecorder sets OTel span attributes on drop — every exit path gets a
    // complete span regardless of how the function returns.
    let mut span_recorder = SpanRecorder {
        method: method_str.clone(),
        path: path_str,
        server_address: state.upstream_url.clone(),
        request_id: request_id.clone(),
        pool_mode: pool_mode.to_string(),
        status_code: 500, // default; overwritten before every return
        account_id: None,
        error_type: None,
        failover_attempt: 0,
        params: crate::params::ProxyParams::default(),
    };

    // Build the upstream URL by appending the request path and query
    let upstream_url = if let Some(pq) = uri.path_and_query() {
        format!("{}{}", state.upstream_url.trim_end_matches('/'), pq)
    } else {
        state.upstream_url.clone()
    };

    // Collect original request headers, stripping hop-by-hop, host, and
    // content-length. Host carries the proxy's hostname — reqwest sets the
    // correct one from the upstream URL. Content-Length must be recalculated
    // by reqwest/hyper because OAuth mode re-serializes the body (system
    // prompt injection changes byte count). Forwarding the client's original
    // Content-Length causes a mismatch that Cloudflare rejects with 400.
    //
    // Uses append() instead of insert() to preserve multi-value headers
    // (e.g. multiple Cookie or Accept-Encoding values from the client).
    let mut original_headers = reqwest::header::HeaderMap::new();
    for (name, value) in end_to_end_headers(request.headers()) {
        if name != axum::http::header::HOST && name != axum::http::header::CONTENT_LENGTH {
            original_headers.append(name.clone(), value.clone());
        }
    }

    // Read the request body
    let body_bytes = match axum::body::to_bytes(request.into_body(), MAX_BODY_SIZE).await {
        Ok(b) => b,
        Err(e) => {
            let elapsed = start.elapsed();
            state
                .errors_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let status = StatusCode::BAD_REQUEST;
            warn!(
                status = status.as_u16(),
                latency_ms = elapsed.as_millis() as u64,
                reason = "body_read_error",
                error = %e,
                "request rejected"
            );
            crate::metrics::record_request(status.as_u16(), &method_str, elapsed.as_secs_f64());
            crate::metrics::record_upstream_error("invalid_request");
            span_recorder.status_code = status.as_u16();
            return error_response(status, &format!("invalid request body: {e}"), &request_id);
        }
    };

    // Parse body JSON once if the provider needs it (OAuth mode needs body for
    // system prompt injection). Empty-body GET and HEAD requests (e.g.
    // GET /v1/models) skip JSON parsing and forward an empty body with OAuth
    // headers. The parsed value is re-used across failover attempts.
    let parsed_body = if state.provider.needs_body()
        && !(body_bytes.is_empty()
            && matches!(method, axum::http::Method::GET | axum::http::Method::HEAD))
    {
        match serde_json::from_slice::<serde_json::Value>(&body_bytes) {
            Ok(v) => Some(v),
            Err(e) => {
                let elapsed = start.elapsed();
                state
                    .errors_total
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let status = StatusCode::BAD_REQUEST;
                warn!(
                    status = status.as_u16(),
                    latency_ms = elapsed.as_millis() as u64,
                    reason = "invalid_json",
                    error = %e,
                    "request rejected"
                );
                crate::metrics::record_request(status.as_u16(), &method_str, elapsed.as_secs_f64());
                crate::metrics::record_upstream_error("invalid_request");
                span_recorder.status_code = status.as_u16();
                return error_response(status, &format!("Invalid JSON body: {e}"), &request_id);
            }
        }
    } else {
        None
    };

    // Q25: capture content-free request parameters off the pristine, pre-mutation
    // parsed_body (passthrough mode -> None -> all-null). No new body parse: this
    // reads the serde_json::Value the OAuth path already produced above.
    span_recorder.params = crate::params::ProxyParams::extract(parsed_body.as_ref());

    // Maximum failover attempts equals the pool size (each attempt uses a
    // different account). Passthrough mode uses 1 attempt (no failover).
    let max_failovers = state.max_failover_attempts;

    for failover in 0..max_failovers {
        span_recorder.failover_attempt = failover;

        // Start from original headers each attempt so provider injection is clean.
        // Without this, headers from a previous failed account (e.g. wrong Bearer
        // token) would carry over into the next attempt.
        let mut headers = original_headers.clone();
        let mut body_value = parsed_body.clone().unwrap_or(serde_json::Value::Null);

        let account_id = match state
            .provider
            .prepare_request(&mut headers, &mut body_value)
            .await
        {
            Ok(id) => id,
            Err(e) => {
                let elapsed = start.elapsed();
                state
                    .errors_total
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let status = StatusCode::SERVICE_UNAVAILABLE;
                crate::metrics::record_request(status.as_u16(), &method_str, elapsed.as_secs_f64());
                error!(
                    status = status.as_u16(),
                    latency_ms = elapsed.as_millis() as u64,
                    error = %e,
                    "provider prepare_request failed"
                );
                span_recorder.status_code = status.as_u16();
                return error_response(status, &format!("provider error: {e}"), &request_id);
            }
        };

        // Track the account used for this attempt in the span
        span_recorder.account_id = account_id.clone();

        let final_body = if parsed_body.is_some() {
            serde_json::to_vec(&body_value)
                .unwrap_or_else(|_| body_bytes.to_vec())
                .into()
        } else {
            body_bytes.clone()
        };

        // Timeout retry loop within this failover attempt
        let mut last_error_response = None;

        for attempt in 0..MAX_UPSTREAM_ATTEMPTS {
            if attempt > 0 {
                warn!(attempt, "retrying after upstream timeout");
                tokio::time::sleep(UPSTREAM_RETRY_DELAY).await;
            }

            let req = state
                .client
                .request(method.clone(), &upstream_url)
                .headers(headers.clone())
                .body(final_body.clone());

            let send_result = tokio::time::timeout(state.timeout, req.send()).await;
            match send_result {
                Ok(Ok(upstream_response)) => {
                    let status = upstream_response.status();

                    // For error responses that may need classification (quota/auth
                    // errors), buffer the body. For success or non-classifiable
                    // errors, stream directly.
                    if status.is_client_error() || status.is_server_error() {
                        if let Some(ref acct) = account_id {
                            // Buffer error body for classification
                            let resp_headers = upstream_response.headers().clone();
                            let error_body = match upstream_response.bytes().await {
                                Ok(body) => body,
                                Err(e) => {
                                    // A 401 or 403 is permanent whatever the body says,
                                    // so losing the body must not keep the account in use.
                                    let classification =
                                        state.provider.classify_error(status.as_u16(), "");
                                    if classification == provider::ErrorClassification::Permanent {
                                        let _ = state
                                            .provider
                                            .report_error(acct, &headers, classification)
                                            .await;
                                    }
                                    let elapsed = start.elapsed();
                                    state
                                        .errors_total
                                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    let err_status = StatusCode::BAD_GATEWAY;
                                    crate::metrics::record_request(
                                        err_status.as_u16(),
                                        &method_str,
                                        elapsed.as_secs_f64(),
                                    );
                                    crate::metrics::record_upstream_error("response_read");
                                    error!(
                                        account_id = acct,
                                        status = err_status.as_u16(),
                                        upstream_status = status.as_u16(),
                                        latency_ms = elapsed.as_millis() as u64,
                                        error = %e,
                                        "failed to read upstream error body"
                                    );
                                    span_recorder.status_code = err_status.as_u16();
                                    return error_response(
                                        err_status,
                                        &format!(
                                            "failed to read upstream {} error body: {e}",
                                            status.as_u16()
                                        ),
                                        &request_id,
                                    );
                                }
                            };
                            let error_body_str = String::from_utf8_lossy(&error_body).to_string();

                            let classification = state
                                .provider
                                .classify_error(status.as_u16(), &error_body_str);

                            match classification {
                                provider::ErrorClassification::QuotaExceeded => {
                                    warn!(
                                        account_id = acct,
                                        failover, "quota exhausted, failing over to next account"
                                    );
                                    let _ = state
                                        .provider
                                        .report_error(acct, &headers, classification)
                                        .await;
                                    crate::metrics::record_upstream_error("quota_exhausted");
                                    crate::metrics::record_pool_quota_exhaustion(acct);
                                    crate::metrics::record_pool_failover(acct, "quota_exhausted");
                                    // Track for span in case this is the last failover
                                    span_recorder.error_type = Some("quota_exhausted");
                                    span_recorder.status_code = status.as_u16();
                                    // Store response in case this is the last failover
                                    last_error_response = Some((status, resp_headers, error_body));
                                    break; // exit timeout retry loop, continue failover loop
                                }
                                provider::ErrorClassification::Permanent => {
                                    let _ = state
                                        .provider
                                        .report_error(acct, &headers, classification)
                                        .await;
                                    crate::metrics::record_upstream_error("permanent");
                                    // Return error to client immediately
                                    let elapsed = start.elapsed();
                                    warn!(
                                        account_id = acct,
                                        status = status.as_u16(),
                                        latency_ms = elapsed.as_millis() as u64,
                                        "permanent error, returning it to the client"
                                    );
                                    crate::metrics::record_request(
                                        status.as_u16(),
                                        &method_str,
                                        elapsed.as_secs_f64(),
                                    );
                                    state
                                        .errors_total
                                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    span_recorder.error_type = Some("permanent");
                                    span_recorder.status_code = status.as_u16();
                                    return build_buffered_response(
                                        status,
                                        &resp_headers,
                                        error_body,
                                    );
                                }
                                provider::ErrorClassification::Transient => {
                                    // Return error to client (existing timeout retry
                                    // handles transport-level retries)
                                    let elapsed = start.elapsed();
                                    state
                                        .errors_total
                                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    crate::metrics::record_request(
                                        status.as_u16(),
                                        &method_str,
                                        elapsed.as_secs_f64(),
                                    );
                                    info!(
                                        status = status.as_u16(),
                                        latency_ms = elapsed.as_millis() as u64,
                                        "request completed (transient error)"
                                    );
                                    span_recorder.error_type = Some("transient");
                                    span_recorder.status_code = status.as_u16();
                                    return build_buffered_response(
                                        status,
                                        &resp_headers,
                                        error_body,
                                    );
                                }
                            }
                        } else {
                            // Passthrough mode: no account, stream error response directly
                            let resp_headers = upstream_response.headers().clone();
                            let elapsed = start.elapsed();
                            state
                                .errors_total
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            crate::metrics::record_request(
                                status.as_u16(),
                                &method_str,
                                elapsed.as_secs_f64(),
                            );
                            info!(
                                status = status.as_u16(),
                                latency_ms = elapsed.as_millis() as u64,
                                "request completed"
                            );
                            span_recorder.status_code = status.as_u16();
                            return build_streaming_response(
                                status,
                                &resp_headers,
                                upstream_response.bytes_stream(),
                                &request_id,
                                state.timeout,
                            );
                        }
                    }

                    // Success: stream the response body. This is critical for SSE
                    // (Server-Sent Events) from the Anthropic API where Claude
                    // responses are streamed in real-time.
                    let resp_headers = upstream_response.headers().clone();
                    let elapsed = start.elapsed();
                    crate::metrics::record_request(
                        status.as_u16(),
                        &method_str,
                        elapsed.as_secs_f64(),
                    );
                    info!(
                        status = status.as_u16(),
                        latency_ms = elapsed.as_millis() as u64,
                        "request completed"
                    );
                    span_recorder.status_code = status.as_u16();
                    span_recorder.error_type = None;
                    // The span is finalized before the body streams, so an
                    // in-stream error event is recorded only as a metric/log.
                    let body = crate::sse_inspect::SseErrorInspector::for_upstream(
                        upstream_response.bytes_stream(),
                        &resp_headers,
                        &request_id,
                    );
                    return build_streaming_response(
                        status,
                        &resp_headers,
                        body,
                        &request_id,
                        state.timeout,
                    );
                }
                Ok(Err(e)) => {
                    let elapsed = start.elapsed();
                    state
                        .errors_total
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let err_status = StatusCode::BAD_GATEWAY;
                    crate::metrics::record_request(
                        err_status.as_u16(),
                        &method_str,
                        elapsed.as_secs_f64(),
                    );
                    crate::metrics::record_upstream_error("connection");
                    error!(
                        status = err_status.as_u16(),
                        latency_ms = elapsed.as_millis() as u64,
                        error = %e,
                        "upstream request failed"
                    );
                    span_recorder.status_code = err_status.as_u16();
                    return error_response(
                        err_status,
                        &format!("upstream error: {e}"),
                        &request_id,
                    );
                }
                Err(_elapsed) => {
                    if attempt < MAX_UPSTREAM_ATTEMPTS - 1 {
                        continue;
                    }
                    let elapsed = start.elapsed();
                    state
                        .errors_total
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let err_status = StatusCode::GATEWAY_TIMEOUT;
                    crate::metrics::record_request(
                        err_status.as_u16(),
                        &method_str,
                        elapsed.as_secs_f64(),
                    );
                    crate::metrics::record_upstream_error("timeout");
                    error!(
                        status = err_status.as_u16(),
                        latency_ms = elapsed.as_millis() as u64,
                        timeout_secs = state.timeout.as_secs(),
                        attempts = MAX_UPSTREAM_ATTEMPTS,
                        "upstream response timeout after all retries"
                    );
                    span_recorder.status_code = err_status.as_u16();
                    return error_response(
                        err_status,
                        &format!(
                            "upstream response timeout after {}s ({MAX_UPSTREAM_ATTEMPTS} attempts)",
                            state.timeout.as_secs()
                        ),
                        &request_id,
                    );
                }
            }
        }

        // If we broke out of the timeout loop due to quota exhaustion but have
        // more failover attempts, continue to the next account
        if last_error_response.is_some() && failover < max_failovers - 1 {
            // Reset error_type for next attempt — success on next account
            // will clear it via the success path
            span_recorder.error_type = None;
            continue;
        }

        // Last failover attempt exhausted — return the last error response.
        // span_recorder already has error_type/status_code from the break above.
        if let Some((status, resp_headers, error_body)) = last_error_response {
            let elapsed = start.elapsed();
            state
                .errors_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            crate::metrics::record_request(status.as_u16(), &method_str, elapsed.as_secs_f64());
            warn!(
                status = status.as_u16(),
                latency_ms = elapsed.as_millis() as u64,
                failovers = max_failovers,
                "request failed (all accounts quota exhausted)"
            );
            return build_buffered_response(status, &resp_headers, error_body);
        }
    }

    unreachable!("failover loop must return on every code path")
}

/// Build a response from a buffered error body (used after error classification).
fn build_buffered_response(
    status: StatusCode,
    resp_headers: &reqwest::header::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let mut response = Response::builder().status(status);
    for (name, value) in end_to_end_headers(resp_headers) {
        response = response.header(name, value);
    }
    response
        .body(axum::body::Body::from(body))
        .unwrap_or_else(|e| {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("response build error: {e}"),
                "",
            )
        })
}

/// Build a streaming response (used for success and passthrough error responses).
/// Wraps the upstream byte stream with an idle timeout that terminates the stream
/// if no data arrives within the given duration.
fn build_streaming_response<S>(
    status: StatusCode,
    resp_headers: &reqwest::header::HeaderMap,
    body: S,
    request_id: &str,
    idle_timeout: Duration,
) -> Response
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
{
    let mut response = Response::builder().status(status);
    for (name, value) in end_to_end_headers(resp_headers) {
        response = response.header(name, value);
    }
    let idle_stream = IdleTimeoutStream::new(body, idle_timeout);
    response
        .body(axum::body::Body::from_stream(idle_stream))
        .unwrap_or_else(|e| {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("response build error: {e}"),
                request_id,
            )
        })
}

/// Headers safe to forward: everything except the fixed hop-by-hop list and the
/// headers the sender named in `Connection` (RFC 9110 section 7.6.1).
fn end_to_end_headers(
    headers: &axum::http::HeaderMap,
) -> impl Iterator<Item = (&axum::http::HeaderName, &axum::http::HeaderValue)> {
    let connection_named: Vec<axum::http::HeaderName> = headers
        .get_all(axum::http::header::CONNECTION)
        .iter()
        .flat_map(|value| value.as_bytes().split(|b| *b == b','))
        .filter_map(|token| axum::http::HeaderName::from_bytes(token.trim_ascii()).ok())
        .collect();
    headers
        .iter()
        .filter(move |(name, _)| !is_hop_by_hop(name.as_str()) && !connection_named.contains(name))
}

/// Check if a header is on the fixed hop-by-hop list. Forwarding code should use
/// `end_to_end_headers`, which also honors `Connection`.
pub fn is_hop_by_hop(name: &str) -> bool {
    HOP_BY_HOP_HEADERS
        .iter()
        .any(|h| h.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hop_by_hop_detection_all_eight_headers() {
        // All 8 spec-defined hop-by-hop headers (RFC 2616 Section 13.5.1)
        assert!(is_hop_by_hop("connection"));
        assert!(is_hop_by_hop("keep-alive"));
        assert!(is_hop_by_hop("proxy-authenticate"));
        assert!(is_hop_by_hop("proxy-authorization"));
        assert!(is_hop_by_hop("te"));
        assert!(is_hop_by_hop("trailer"));
        assert!(is_hop_by_hop("transfer-encoding"));
        assert!(is_hop_by_hop("upgrade"));

        // Case-insensitive detection (all 8 headers)
        assert!(is_hop_by_hop("Connection"));
        assert!(is_hop_by_hop("TRANSFER-ENCODING"));
        assert!(is_hop_by_hop("Keep-Alive"));
        assert!(is_hop_by_hop("Proxy-Authenticate"));
        assert!(is_hop_by_hop("Proxy-Authorization"));
        assert!(is_hop_by_hop("TE"));
        assert!(is_hop_by_hop("Trailer"));
        assert!(is_hop_by_hop("Upgrade"));

        // Non-hop-by-hop headers must not match
        assert!(!is_hop_by_hop("Content-Type"));
        assert!(!is_hop_by_hop("Authorization"));
        assert!(!is_hop_by_hop("X-Custom-Header"));
        assert!(!is_hop_by_hop("Accept-Encoding"));
    }

    #[tokio::test]
    async fn test_error_response_format() {
        let resp = error_response(
            StatusCode::GATEWAY_TIMEOUT,
            "upstream timeout after 60s",
            "req_abc123",
        );
        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);

        // Verify the response body matches the spec JSON format:
        // {"error":{"type":"proxy_error","message":"...","request_id":"..."}}
        let body = resp.into_body();
        let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["error"]["type"], "proxy_error");
        assert_eq!(json["error"]["message"], "upstream timeout after 60s");
        assert_eq!(json["error"]["request_id"], "req_abc123");
    }

    #[tokio::test]
    async fn test_error_response_content_type() {
        let resp = error_response(StatusCode::BAD_GATEWAY, "upstream error", "req_test123");
        let content_type = resp
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(
            content_type, "application/json",
            "error responses must have application/json Content-Type"
        );
    }

    #[test]
    fn test_in_flight_guard_decrements_on_drop() {
        let counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
        counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 1);

        {
            let _guard = InFlightGuard(counter.clone());
        }
        // Guard dropped, counter should be decremented
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn test_in_flight_guard_multiple_concurrent() {
        let counter = Arc::new(std::sync::atomic::AtomicU64::new(0));

        // Simulate 3 in-flight requests
        counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _g1 = InFlightGuard(counter.clone());
        counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _g2 = InFlightGuard(counter.clone());
        counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _g3 = InFlightGuard(counter.clone());
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 3);

        drop(_g1);
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 2);

        drop(_g2);
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 1);

        drop(_g3);
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 0);
    }
}
