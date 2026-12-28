//! Prometheus metrics exposition
//!
//! Registers and exposes the metrics defined in specs/oauth-proxy.md:
//!
//! - `proxy_requests_total` (counter): labels `status`, `method`
//! - `proxy_request_duration_seconds` (histogram): label `status`
//! - `proxy_upstream_errors_total` (counter): label `error_type`
//! - `proxy_sse_uninspected_total` (counter): successful SSE bodies the
//!   in-stream error inspector could not decode (coverage gap, not an error)
//! - `proxy_build_info` (gauge): label `version`, always 1, registered at startup

use std::collections::BTreeSet;
use std::sync::Mutex;

use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};

const POOL_ACCOUNT_STATUSES: [&str; 3] = ["available", "cooling_down", "disabled"];

/// Accounts this process has published `pool_account_status` for, so accounts
/// removed from the pool can be zeroed on the next sync.
static REPORTED_POOL_ACCOUNTS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Install the Prometheus recorder and return a handle for rendering metrics.
///
/// Configures `proxy_request_duration_seconds` with histogram buckets so it
/// renders as a Prometheus histogram (with `_bucket` lines for `histogram_quantile()`
/// queries) rather than the default summary. Bucket boundaries cover the range
/// from 5ms to 60s, matching the proxy's configurable timeout range.
///
/// The handle's `render()` method produces the Prometheus text exposition format
/// suitable for serving on a `/metrics` endpoint. Startup series are registered
/// immediately so the first scrape is never empty.
pub fn install_recorder() -> PrometheusHandle {
    let handle = PrometheusBuilder::new()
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
        .expect("failed to install Prometheus recorder");
    register_startup_metrics();
    handle
}

/// Register metric descriptions and an always-present series at startup.
///
/// Without this, `/metrics` renders an empty body until the first request, and
/// scrapers that reject an empty first probe (Netdata's prometheus collector)
/// may never retry the target. `proxy_build_info` guarantees a usable series
/// in every mode.
fn register_startup_metrics() {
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
    describe_counter!(
        "proxy_sse_uninspected_total",
        "Successful SSE responses whose encoding the in-stream error inspector could not decode"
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
    describe_counter!(
        "pool_credential_save_failures_total",
        "Failed writes of refreshed tokens to the credential file"
    );
    // Published from the start, so that the first failure is an increase.
    metrics::counter!("pool_credential_save_failures_total").increment(0);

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

/// Record a successful SSE response that could not be inspected for
/// in-stream errors. Kept out of `proxy_upstream_errors_total` because it is a
/// coverage gap in the proxy, not an upstream failure.
pub fn record_sse_uninspected() {
    metrics::counter!("proxy_sse_uninspected_total").increment(1);
}

/// Set one account's status gauge (1 for current status, 0 for the others).
///
/// Only `sync_pool_account_status` calls this, so a single writer derives the
/// gauge from pool state and request paths cannot interleave stale values.
fn record_pool_account_status(account_id: &str, status: &str) {
    // Set all status variants to 0 first, then set the current one to 1.
    // This ensures only one status variant is active per account at any time.
    for s in POOL_ACCOUNT_STATUSES {
        metrics::gauge!("pool_account_status", "account_id" => account_id.to_string(), "status" => s.to_string())
            .set(0.0);
    }
    metrics::gauge!("pool_account_status", "account_id" => account_id.to_string(), "status" => status.to_string())
        .set(1.0);
}

/// Publish `pool_account_status` from a pool health snapshot.
///
/// Called on every `/metrics` scrape with the JSON from
/// `anthropic_pool::Pool::health()`, so the gauge follows pool-internal
/// transitions (refresh disables, cooldown expiry, admin changes) that the
/// proxy request path never sees. Accounts reported earlier but absent from
/// the snapshot have every status zeroed.
pub fn sync_pool_account_status(health: &serde_json::Value) {
    sync_pool_account_status_with(health, &REPORTED_POOL_ACCOUNTS);
}

fn sync_pool_account_status_with(health: &serde_json::Value, reported: &Mutex<BTreeSet<String>>) {
    let current: Vec<(&str, &str)> = health["accounts"]
        .as_array()
        .map(|accounts| {
            accounts
                .iter()
                .filter_map(|a| Some((a["id"].as_str()?, a["status"].as_str()?)))
                .collect()
        })
        .unwrap_or_default();

    let mut reported = reported.lock().unwrap_or_else(|e| e.into_inner());
    for removed in reported
        .iter()
        .filter(|id| !current.iter().any(|(c, _)| c == id))
    {
        for s in POOL_ACCOUNT_STATUSES {
            metrics::gauge!("pool_account_status", "account_id" => removed.clone(), "status" => s)
                .set(0.0);
        }
    }
    reported.clear();
    for (id, status) in current {
        record_pool_account_status(id, status);
        reported.insert(id.to_string());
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
            output.contains("# HELP proxy_build_info "),
            "build info must render with HELP text.\nRendered:\n{output}"
        );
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
    fn sync_pool_account_status_follows_snapshots_and_zeroes_removed_accounts() {
        // pool_account_status must reflect the pool's current state on every
        // scrape, including accounts removed since the previous snapshot.
        let (recorder, handle) = isolated_recorder();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let reported = Mutex::new(BTreeSet::new());

        sync_pool_account_status_with(
            &serde_json::json!({
                "accounts": [
                    {"id": "acct-a", "status": "available"},
                    {"id": "acct-c", "status": "available"}
                ]
            }),
            &reported,
        );
        sync_pool_account_status_with(
            &serde_json::json!({
                "accounts": [
                    {"id": "acct-a", "status": "available"},
                    {"id": "acct-b", "status": "disabled"}
                ]
            }),
            &reported,
        );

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
                "pool_account_status{account_id=\"acct-c\",status=\"available\"} 0",
                "pool_account_status{account_id=\"acct-c\",status=\"cooling_down\"} 0",
                "pool_account_status{account_id=\"acct-c\",status=\"disabled\"} 0",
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
