//! Prometheus metrics exposition
//!
//! Registers and exposes the metrics defined in specs/oauth-proxy.md:
//!
//! - `proxy_requests_total` (counter): labels `status`, `method`
//! - `proxy_request_duration_seconds` (histogram): label `status`
//! - `proxy_upstream_errors_total` (counter): label `error_type`
//! - `proxy_build_info` (gauge): label `version`, always 1, registered at startup

use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};

/// Install the Prometheus recorder and return a handle for rendering metrics.
///
/// Configures `proxy_request_duration_seconds` with histogram buckets so it
/// renders as a Prometheus histogram (with `_bucket` lines for `histogram_quantile()`
/// queries) rather than the default summary. Bucket boundaries cover the range
/// from 5ms to 60s, matching the proxy's configurable timeout range.
///
/// The handle's `render()` method produces the Prometheus text exposition format
/// suitable for serving on a `/metrics` endpoint.
pub fn install_recorder() -> PrometheusHandle {
    PrometheusBuilder::new()
        .set_buckets_for_metric(
            metrics_exporter_prometheus::Matcher::Full(
                "proxy_request_duration_seconds".to_string(),
            ),
            &[
                0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
            ],
        )
        .expect("failed to set histogram buckets")
        .install_recorder()
        .expect("failed to install Prometheus recorder")
}

/// Register metric descriptions and an always-present series at startup.
///
/// Without this, `/metrics` renders an empty body until the first request, and
/// scrapers that reject an empty first probe (Netdata's prometheus collector)
/// may never retry the target. `proxy_build_info` guarantees a usable series
/// in every mode.
pub fn register_startup_metrics() {
    use metrics::{Unit, describe_counter, describe_gauge, describe_histogram};

    describe_gauge!(
        "proxy_build_info",
        "Build information for the running proxy; always 1"
    );
    describe_counter!("proxy_requests_total", "Completed proxy requests");
    describe_histogram!(
        "proxy_request_duration_seconds",
        Unit::Seconds,
        "Proxy request duration"
    );
    describe_counter!(
        "proxy_upstream_errors_total",
        "Upstream errors by classification"
    );
    describe_gauge!(
        "pool_account_status",
        "Current status of each pool account (1 for the active status)"
    );
    describe_counter!(
        "pool_failovers_total",
        "Account failovers due to quota exhaustion"
    );
    describe_counter!(
        "pool_quota_exhaustions_total",
        "Quota exhaustion events per account"
    );
    describe_counter!(
        "pool_token_refreshes_total",
        "OAuth token refresh attempts by result"
    );

    metrics::gauge!("proxy_build_info", "version" => env!("CARGO_PKG_VERSION")).set(1.0);
}

/// Record a completed proxy request with status code and HTTP method labels.
pub fn record_request(status: u16, method: &str, duration_secs: f64) {
    let status_str = status.to_string();
    metrics::counter!("proxy_requests_total", "status" => status_str.clone(), "method" => method.to_string())
        .increment(1);
    metrics::histogram!("proxy_request_duration_seconds", "status" => status_str)
        .record(duration_secs);
}

/// Record an upstream error with a classification label.
pub fn record_upstream_error(error_type: &str) {
    metrics::counter!("proxy_upstream_errors_total", "error_type" => error_type.to_string())
        .increment(1);
}

/// Record a pool account status change (gauge, 1 for current status).
pub fn record_pool_account_status(account_id: &str, status: &str) {
    // Set all status variants to 0 first, then set the current one to 1.
    // This ensures only one status variant is active per account at any time.
    for s in &["available", "cooling_down", "disabled"] {
        metrics::gauge!("pool_account_status", "account_id" => account_id.to_string(), "status" => s.to_string())
            .set(0.0);
    }
    metrics::gauge!("pool_account_status", "account_id" => account_id.to_string(), "status" => status.to_string())
        .set(1.0);
}

/// Publish `pool_account_status` for every account in a pool health snapshot.
///
/// Takes the JSON from `anthropic_pool::Pool::health()` so a fresh pod exposes
/// each account's status before its first state transition.
pub fn seed_pool_account_status(health: &serde_json::Value) {
    let Some(accounts) = health["accounts"].as_array() else {
        return;
    };
    for account in accounts {
        if let (Some(id), Some(status)) = (account["id"].as_str(), account["status"].as_str()) {
            record_pool_account_status(id, status);
        }
    }
}

/// Record a pool failover event (account switch due to quota exhaustion).
pub fn record_pool_failover(from_account: &str, reason: &str) {
    metrics::counter!("pool_failovers_total", "from_account" => from_account.to_string(), "reason" => reason.to_string())
        .increment(1);
}

/// Record a quota exhaustion event for an account.
pub fn record_pool_quota_exhaustion(account_id: &str) {
    metrics::counter!("pool_quota_exhaustions_total", "account_id" => account_id.to_string())
        .increment(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics_exporter_prometheus::PrometheusRecorder;

    #[test]
    fn record_functions_do_not_panic_without_recorder() {
        // When no recorder is installed, metrics calls are no-ops.
        // This verifies the functions don't panic in test environments.
        record_request(200, "GET", 0.05);
        record_upstream_error("timeout");
    }

    /// Create an isolated recorder/handle pair for unit tests.
    /// Uses build_recorder() instead of install_recorder() to avoid the
    /// global recorder singleton constraint — only one global recorder can
    /// exist per process, and install_recorder() panics on a second call.
    fn isolated_recorder() -> (PrometheusRecorder, PrometheusHandle) {
        let recorder = PrometheusBuilder::new()
            .set_buckets_for_metric(
                metrics_exporter_prometheus::Matcher::Full(
                    "proxy_request_duration_seconds".to_string(),
                ),
                &[
                    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
                ],
            )
            .expect("failed to set histogram buckets")
            .build_recorder();
        let handle = recorder.handle();
        (recorder, handle)
    }

    #[test]
    fn record_request_increments_counter_and_histogram() {
        // Verifies that record_request() actually writes to the Prometheus
        // recorder so that /metrics renders the expected counter and histogram
        // lines. Without an installed recorder these calls are silent no-ops,
        // which would leave operators with empty dashboards.
        let (recorder, handle) = isolated_recorder();
        let _guard = metrics::set_default_local_recorder(&recorder);

        record_request(200, "GET", 0.042);
        record_request(500, "POST", 1.5);

        let output = handle.render();
        assert!(
            output.contains("proxy_requests_total"),
            "rendered output must contain proxy_requests_total counter"
        );
        assert!(
            output.contains("status=\"200\""),
            "counter must carry status label"
        );
        assert!(
            output.contains("method=\"GET\""),
            "counter must carry method label"
        );
        assert!(
            output.contains("status=\"500\""),
            "second request status label must appear"
        );
        assert!(
            output.contains("method=\"POST\""),
            "second request method label must appear"
        );
        assert!(
            output.contains("proxy_request_duration_seconds_bucket"),
            "histogram must render _bucket lines for histogram_quantile() queries"
        );
    }

    #[test]
    fn record_upstream_error_increments_counter_with_label() {
        // Verifies the upstream error counter is recorded with the error_type
        // label so that operators can alert on specific failure modes (timeout
        // vs connection refused vs other).
        let (recorder, handle) = isolated_recorder();
        let _guard = metrics::set_default_local_recorder(&recorder);

        record_upstream_error("timeout");
        record_upstream_error("connection");

        let output = handle.render();
        assert!(
            output.contains("proxy_upstream_errors_total"),
            "rendered output must contain proxy_upstream_errors_total counter"
        );
        assert!(
            output.contains("error_type=\"timeout\""),
            "error_type label must be recorded"
        );
        assert!(
            output.contains("error_type=\"connection\""),
            "distinct error_type values must appear separately"
        );
    }

    #[test]
    fn startup_registration_renders_usable_series_before_any_traffic() {
        // Scrapers such as Netdata's prometheus collector reject an empty
        // /metrics body on their first probe and may never retry (issue #84).
        let (recorder, handle) = isolated_recorder();
        let _guard = metrics::set_default_local_recorder(&recorder);

        register_startup_metrics();

        let output = handle.render();
        let version = env!("CARGO_PKG_VERSION");
        assert!(
            output.contains("# TYPE proxy_build_info gauge"),
            "build info must render with a TYPE line.\nRendered:\n{output}"
        );
        assert!(
            output.contains(&format!("proxy_build_info{{version=\"{version}\"}} 1")),
            "build info must be set to 1 with the crate version.\nRendered:\n{output}"
        );
    }

    #[test]
    fn seed_pool_account_status_publishes_each_account_from_health() {
        // A fresh pod must expose pool_account_status for every account so
        // alerts like sum(pool_account_status{status="available"}) == 0 have
        // series to evaluate before the first state transition.
        let (recorder, handle) = isolated_recorder();
        let _guard = metrics::set_default_local_recorder(&recorder);

        seed_pool_account_status(&serde_json::json!({
            "accounts": [
                {"id": "acct-a", "status": "available"},
                {"id": "acct-b", "status": "disabled"}
            ]
        }));

        let output = handle.render();
        let mut lines: Vec<&str> = output
            .lines()
            .filter(|l| l.starts_with("pool_account_status{"))
            .collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            vec![
                "pool_account_status{account_id=\"acct-a\",status=\"available\"} 1",
                "pool_account_status{account_id=\"acct-a\",status=\"cooling_down\"} 0",
                "pool_account_status{account_id=\"acct-a\",status=\"disabled\"} 0",
                "pool_account_status{account_id=\"acct-b\",status=\"available\"} 0",
                "pool_account_status{account_id=\"acct-b\",status=\"cooling_down\"} 0",
                "pool_account_status{account_id=\"acct-b\",status=\"disabled\"} 1",
            ]
        );
    }

    #[test]
    fn histogram_buckets_cover_spec_range() {
        // The spec requires histogram buckets from 5ms to 60s so that
        // histogram_quantile() queries in Grafana/RUNBOOK produce meaningful
        // results. Without explicit buckets, metrics-exporter-prometheus
        // renders summaries (quantiles) instead of histograms (_bucket lines),
        // breaking all RUNBOOK PromQL.
        let (recorder, handle) = isolated_recorder();
        let _guard = metrics::set_default_local_recorder(&recorder);

        record_request(200, "GET", 0.003); // 3ms, below lowest bucket

        let output = handle.render();
        // Verify specific bucket boundaries from the spec
        assert!(output.contains("le=\"0.005\""), "5ms bucket must exist");
        assert!(output.contains("le=\"0.01\""), "10ms bucket must exist");
        assert!(
            output.contains("le=\"60\""),
            "60s bucket must exist (upper bound of timeout range)"
        );
        assert!(
            output.contains("le=\"+Inf\""),
            "+Inf bucket must exist (Prometheus convention)"
        );
    }
}
