# Monitoring & Endpoints

> **Operational Runbook** · [Index](./README.md) · [Deployment](./deployment.md) · [Accounts](./accounts.md) · [Monitoring](./monitoring.md) · [Troubleshooting](./troubleshooting.md) · [Clients](./clients.md) · [Header Parity](./header-parity.md)

## Endpoints

| Path | Port | Purpose | Response |
|------|------|---------|----------|
| `GET /health` | 8080 | Startup, liveness, readiness probe | JSON with status, uptime, pool status |
| `GET /metrics` | 8080 | Prometheus scrape target | Text exposition format |
| `* /*` | 8080 | Proxy fallback | Forwards to upstream |
| `GET /admin/accounts` | 9090 | List accounts | JSON account list |
| `POST /admin/accounts/init-oauth` | 9090 | Start PKCE flow | JSON with auth URL |
| `POST /admin/accounts/complete-oauth` | 9090 | Exchange code | JSON confirmation |
| `DELETE /admin/accounts/{id}` | 9090 | Remove account | JSON confirmation |
| `GET /admin/pool` | 9090 | Pool health summary | JSON pool status |

### Health Endpoint Response

The health endpoint always returns HTTP 200 when the listener is bound. The `status` field indicates pool health.

Passthrough mode:

```json
{
  "status": "healthy",
  "mode": "passthrough",
  "uptime_seconds": 3600,
  "requests_served": 12345,
  "errors_total": 0
}
```

OAuth mode:

```json
{
  "status": "degraded",
  "mode": "anthropic",
  "uptime_seconds": 3600,
  "requests_served": 12345,
  "errors_total": 0,
  "pool": {
    "accounts_total": 3,
    "accounts_available": 2,
    "accounts_cooling_down": 1,
    "accounts_disabled": 0,
    "accounts": [
      { "id": "claude-max-1", "status": "available" },
      { "id": "claude-max-2", "status": "cooling_down", "cooldown_remaining_secs": 3600 },
      { "id": "claude-max-3", "status": "available" }
    ]
  }
}
```

Status mapping: all available = `healthy`, some cooling/disabled = `degraded`, all cooling/disabled = `unhealthy`.

## Monitoring

`errors_total` counts each proxied request that ends in a 4xx or 5xx response, whether the proxy or Anthropic produced it. A 529 from Anthropic counts once. A quota error that failover recovers from does not count, and neither does an error event inside an HTTP 200 stream.

### Prometheus Metrics

Scrape `GET /metrics` on port 8080. The endpoint is never empty: at startup the proxy registers `proxy_build_info`, and in OAuth mode every scrape includes `pool_account_status` for each pool account. HELP/TYPE text for the other metrics appears with their first series. Metrics emitted:

`proxy_build_info` (gauge) with label `version`, always 1. Use it to confirm a pod is being scraped before it has served traffic. `version` is the crate version, not the image tag, so it does not identify a deploy.

`proxy_requests_total` (counter) with labels `status` and `method` tracks completed proxy requests. Use this for request rate and error rate calculations.

`proxy_request_duration_seconds` (histogram) with label `status` and bucket boundaries from 5ms to 60s. Use `histogram_quantile()` in PromQL to compute latency percentiles (p50, p90, p99) from the histogram buckets at query time.

`proxy_upstream_errors_total` (counter) with label `error_type` tracks upstream failures. Error types: `timeout` (upstream did not respond within `timeout_secs`), `connection` (TCP connection to upstream failed), `invalid_request` (request body exceeded 10 MiB limit or malformed request). OAuth mode adds `response_read` (upstream sent an error status but its body could not be read, so the client got a 502; a 401 or 403 is still handled as `permanent` describes, without adding to that count), `quota_exhausted` (an account returned a quota-exhaustion 429 and the proxy put it in cooldown; this is counted once per failover attempt, including the last one, so a single request can add several) and `permanent` (upstream returned 401 or 403, and the proxy returned the error to the client without failing over. It also disabled the account, unless a refresh had replaced or was replacing the rejected token, so check the account's status before you re-authenticate). Other upstream HTTP error statuses, such as a 5xx or a 429 that is not a quota-exhaustion message, are not counted here; they appear in the `status` label of `proxy_requests_total` and `proxy_request_duration_seconds`, and in `errors_total` on `/health`. The `stream_*` types count error events that Anthropic sends inside an HTTP 200 SSE response, which `proxy_requests_total` still records as `status="200"`. They are `stream_overloaded_error`, `stream_api_error`, `stream_rate_limit_error`, and `stream_other` (any other error type). The proxy checks only the start of a successful `text/event-stream` body. It stops at the first `message_start`, the first error event, or 8 KiB of decoded data. It decodes identity and gzip bodies. Bodies it cannot decode (another encoding, or corrupt gzip) increment the separate `proxy_sse_uninspected_total` counter instead, so coverage gaps stay visible without triggering the upstream-error alert. The proxy forwards the bytes unchanged and does not retry. Each detection also logs a `warn` line, "upstream stream reported an error event", that contains only `request_id` and `error_type`. The OTel request span closes before the body streams, so its `error.type` does not reflect these events.

OAuth mode adds five additional metrics:

`pool_account_status` (gauge) with labels `account_id` and `status`. Tracks the current state of each account in the pool (available, cooling_down, disabled). Re-derived from pool state on every scrape, so it matches `/health` and follows background or inline refresh disables, cooldown expiry, and admin changes. Accounts removed from the pool report 0 for every status. If pool state is not available within 1 second (for example, behind a blocked pool lock), the scrape serves the previous values and the proxy logs a warning.

`pool_failovers_total` (counter) with labels `from_account` and `reason`. Incremented when the proxy fails over from one account to the next due to quota exhaustion.

`pool_token_refreshes_total` (counter) with labels `account_id` and `result`. Tracks token refresh attempts (success or failure).

`pool_credential_save_failures_total` (counter). Incremented when credentials could not be written to `/data/credentials.json`, and again on each background cycle (default: every 5 minutes) that still can't write them.

`pool_quota_exhaustions_total` (counter) with label `account_id`. Incremented when an account hits its usage quota (429 with quota message).

### Key Alerts

Alert on sustained upstream errors:

```text
rate(proxy_upstream_errors_total[5m]) > 0.1
```

A rise in `error_type="stream_overloaded_error"` means Anthropic is shedding load for the requested model. It does not mean a proxy or account fault, and account failover does not help. Clients such as Copilot CLI retry on their own. A sustained burst can still exhaust their retries. Repo Assist issue #91 was one such case, which gh-aw reported as an engine driver crash.

Alert on p99 latency approaching the configured timeout. The production K8s config currently sets `timeout_secs = 180`. The `sum by (le)` aggregation is required because the histogram carries a `status` label:

```text
histogram_quantile(0.99, sum by (le) (rate(proxy_request_duration_seconds_bucket[5m]))) > 30
```

Alert when all pool accounts are exhausted (OAuth mode). This fires when no accounts are available:

```text
sum(pool_account_status{status="available"}) == 0
```

Alert on any disabled account (OAuth mode). It does not self-heal. The usual cause is an expired refresh token, but a rejected access token also does it, so check [which log line](#token-refresh-troubleshooting) names the account. With the current two-account pool a single `disabled` is the expected canary event, not an outage — but it still warrants a same-day look and cleanup. Fire immediately, not after a for-duration:

```text
sum(pool_account_status{status="disabled"}) > 0
```

Alert on high failover rate indicating quota pressure across accounts:

```text
rate(pool_failovers_total[5m]) > 0.05
```

### Credential Save Failures

Alert when refreshed tokens could not be saved. The proxy keeps working from memory when a write returns an error ([a volume that hangs blocks requests instead](https://github.com/basher83/tailnet-microservices/issues/236)), but a restart before a save succeeds loads the old refresh token and can lose the account. Fix the volume, and don't restart the pod until the log says `saved credentials that an earlier write could not`, after the last `failed to save credentials` line. A counter that stops increasing, or an alert that clears, doesn't prove that the tokens are saved. If the volume can't be fixed without a restart, expect that the account may be rejected afterwards and need a [new login](./accounts.md#refresh-token-lifetime-and-re-auth). The alert clears up to 15 minutes after the last failure:

```text
increase(pool_credential_save_failures_total[15m]) > 0
```

### Token Refresh Troubleshooting

If `pool_token_refreshes_total{result="failure"}` is incrementing, accounts are failing to refresh their OAuth tokens. Common causes:

The refresh token itself has expired or been revoked — the token endpoint returns an OAuth `invalid_grant` (which Anthropic sends as HTTP 400), or a 401/403. This is permanent: the account is marked `disabled` by whichever path hit it (request-time inline refresh or the background task), and the background task stops refreshing it. The failure counter then stays flat instead of climbing every cycle (it climbed every 5 minutes before the [issue #85](https://github.com/basher83/tailnet-microservices/issues/85) fix ([PR #86](https://github.com/basher83/tailnet-microservices/pull/86))). A non-zero, flat `result="failure"` series plus `invalid_grant` in the logs means re-auth is required. Remove the account and provision a replacement via the admin API PKCE flow (working as of 2026-08-26; it gives the account its own refresh-token lineage), falling back to keychain extraction only if PKCE is unavailable. `claude-max-local` is a deliberate canary (see Accounts → Current Pool Composition); its going `disabled` is expected and is not an outage while the PKCE account is available.

The Anthropic token endpoint (`https://platform.claude.com/v1/oauth/token`) is unreachable, or returned a 5xx/429. Check outbound network connectivity from the pod. Transient failures do **not** disable the account — it stays `available` and is retried on the next request and on the next refresh cycle (default: every 5 minutes). Requests that need the same token wait up to 30 seconds for the refresh already in flight, then fail over, or get a 503 when no other account is available. If Anthropic's answer is lost after it used up the refresh token, the next attempt is rejected and does disable the account.

An account is marked `disabled` when its refresh token is permanently invalid, or when upstream rejected its current access token. The [log lines](#token-refresh-troubleshooting) say which. For an invalid refresh token, remove the account and re-authenticate. Refresh tokens have been observed to expire ~6 weeks after keychain extraction (logged as `reason: expired`); see [Accounts → Refresh Token Lifetime](./accounts.md#refresh-token-lifetime-and-re-auth) for observed dates and the re-auth cadence to plan for.

Log lines to grep for:

| `message` | Level | Meaning |
|---|---|---|
| `background token refresh succeeded` | INFO | Normal; expect one every ~7h45m per account |
| `refresh token rejected, disabling account` | WARN | Permanent failure; the **first** occurrence is the outage start. Not repeated while the account remains disabled, and absent if an inline refresh disabled it first (`inline refresh rejected (permanent), disabling account`); builds predating the [issue #85](https://github.com/basher83/tailnet-microservices/issues/85) fix ([PR #86](https://github.com/basher83/tailnet-microservices/pull/86)) repeat it every 5 min for an already-disabled account, so do not read the latest one as "it just happened" |
| `background refresh failed (transient), will retry next cycle` | WARN | Transient (network/5xx/429); account stays `available` |
| `inline refresh rejected (permanent), disabling account` / `inline refresh failed (transient), skipping account this round` | WARN | Request-path refresh; same permanent/transient split |
| `account disabled (permanent error)` | WARN | Upstream answered a request with 401/403 on the account's current token. The refresh token was not tried, so it may still be good. A restart sends the same access token again until it is refreshed, about 15 minutes before it expires. If the rejection comes back, [sign the account in again](./accounts.md#adding-an-account-pkce-flow) |
| `rejected token has since been replaced, account not disabled` | INFO | Upstream answered 401/403 on a token that a refresh had already replaced. No action needed |
| `rejected during a token refresh, account not disabled` | INFO | Upstream answered 401/403 while the account was being refreshed. If the refresh succeeds, requests use the new token. If not, one of the refresh WARN lines follows |
| `token refresh succeeded after its caller stopped waiting` | INFO | The client disconnected or waited 30 seconds; the refresh finished anyway. The new token is in use, and on disk unless `failed to save credentials` is logged just before. `pool_token_refreshes_total` does not count this success, and for a background refresh it has already counted a failure |
| `token refresh failed after its caller stopped waiting` | WARN | Same, but the refresh failed. A rejected token disables the account on the next attempt |
| `failed to save credentials; a restart before they are saved can lose the account` | ERROR | The credential file could not be written. Do not restart the pod until `saved credentials that an earlier write could not` is logged after it |
| `failed to store credential` / `credential removal failed (account already removed from pool)` | WARN | The admin API could not add or remove an account on disk; `failed to save credentials` is logged with it, and the same wait applies before a restart. After a failed add, the account is not in the pool until a restart loads it. Not counted in `pool_credential_save_failures_total` until the 5-minute retry also fails |
| `saved credentials that an earlier write could not` | INFO | The credential file is up to date again, whether the 5-minute retry or another write saved it. A restart is safe if no failure line follows it |
| `provider prepare_request failed` … `pool_exhausted` | ERROR | A client got a 503; one line per request (includes `status` and `latency_ms`) |
| `request rejected` | WARN | Proxy rejected a client request with HTTP 400 before reaching upstream (`reason="invalid_json"` for malformed/empty non-`GET`/`HEAD` JSON, or `reason="body_read_error"` for unreadable/>10 MiB bodies); includes `status`, `latency_ms`, `reason`, and `error` |
| `request failed (all accounts quota exhausted)` | WARN | Exhausted `max_failover_attempts` (sized from startup account count, min 1) on quota 429s and returned the final 429 to the client (`status`, `latency_ms`, `failovers`); accounts hot-added via the admin API after startup may remain untried until restart (loaded automatically when `oauth.providers = []`, as in `k8s/config.toml`; if `oauth.providers` is non-empty, add the new ID there before restarting) |

Note `/health` returns HTTP 200 whenever the listener is up, including with every account disabled — alert on `pool_account_status`, or on `.status != "healthy"` in the JSON body, never on the HTTP code alone.

### Structured Logs

All log output is JSON. Key fields to filter on:

- `message`: human-readable event description
- `request_id`: `req_<32 hex chars>` correlating a proxy request through its lifecycle
- `error`: error message when something fails

Set log verbosity via the `LOG_LEVEL` environment variable in the deployment. Accepts standard tracing directives: `error`, `warn`, `info`, `debug`, `trace`. Defaults to `info`.

