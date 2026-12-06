---
type: diagnostic guide
title: Diagnose Proxy and Pool Incidents
description: Isolate tailnet routing, deployment drift, OAuth pool failures, and upstream request failures. Interpret health JSON, metrics, structured logs, and Phoenix traces without mistaking listener health for successful inference.
tags: [operations, diagnostics, oauth, observability, proxy]
verified:
  - by: openwiki/0.9.0
    at: 2026-12-06T17:46:07.901Z
sources:
  - id: openwiki-source-a68657f2e9f62ccb5e5dd7d1
    resource: repo://crates/anthropic-auth/src/credentials.rs
  - id: openwiki-source-b1d6d4c402655017c5a9b1e7
    resource: repo://crates/anthropic-auth/src/token.rs
  - id: openwiki-source-ec887a3675112afd94d6663b
    resource: repo://crates/anthropic-pool/src/pool.rs
  - id: openwiki-source-3c94ab1e83420e982583204a
    resource: repo://crates/anthropic-pool/src/quota.rs
  - id: openwiki-source-1b45624694f39f2a3c659d33
    resource: repo://crates/anthropic-pool/src/refresh.rs
  - id: openwiki-source-e08cfe4f5c56b4cdbf4613f5
    resource: repo://docs/runbook/accounts.md
  - id: openwiki-source-67e61ec6580967608edcffb9
    resource: repo://docs/runbook/clients.md
  - id: openwiki-source-e9f07ce7cfa9ec73eb1d49cb
    resource: repo://docs/runbook/deployment.md
  - id: openwiki-source-97e9d2392bbb827b40be6fe9
    resource: repo://docs/runbook/header-parity.md
  - id: openwiki-source-05899233bb967a09e7850ab0
    resource: repo://docs/runbook/monitoring.md
  - id: openwiki-source-3c35fd493dca7153863f3ed5
    resource: repo://docs/runbook/troubleshooting.md
  - id: openwiki-source-eeee0fa9d3226e4ce75d17d6
    resource: repo://k8s/admin-service.yaml
  - id: openwiki-source-56b66945b623519874389001
    resource: repo://k8s/config.toml
  - id: openwiki-source-7384af88823ba80150ef7049
    resource: repo://k8s/deployment.yaml
  - id: openwiki-source-8663d10a17b53753bca6a360
    resource: repo://k8s/ingress.yaml
  - id: openwiki-source-ed52ddcd0ae761d2dd9b5071
    resource: repo://k8s/service.yaml
  - id: openwiki-source-72b5d686f860ea86c8592080
    resource: repo://mise.toml
  - id: openwiki-source-12c638addc0c5618eddcb3ee
    resource: repo://services/oauth-proxy/src/admin.rs
  - id: openwiki-source-c0563a6d9ba77c0a588dd047
    resource: repo://services/oauth-proxy/src/bodyless_and_rejection_tests.rs
  - id: openwiki-source-d3bd7a03738f70416156dc9b
    resource: repo://services/oauth-proxy/src/main.rs
  - id: openwiki-source-74ef110b1894f3dbb2c2d3b8
    resource: repo://services/oauth-proxy/src/metrics.rs
  - id: openwiki-source-429abb7758a1039c6c97f283
    resource: repo://services/oauth-proxy/src/params.rs
  - id: openwiki-source-40df2f7564b01a441385749e
    resource: repo://services/oauth-proxy/src/provider_impl.rs
  - id: openwiki-source-d4f0ea705063a137812f11b7
    resource: repo://services/oauth-proxy/src/proxy.rs
  - id: openwiki-source-19c5675f24d7a14eae573e3c
    resource: repo://services/oauth-proxy/src/telemetry_tests.rs
  - id: openwiki-source-73343b6d775ff60ab885254f
    resource: repo://services/oauth-proxy/src/telemetry.rs
generated: { by: "openwiki/0.9.0", at: "2026-12-06T17:46:07.901Z" }
---

# Diagnose Proxy and Pool Incidents

**Preserve evidence before restarting, syncing, or rolling back.** Start with the failing layer, not a credential reload. This is a decision guide; use the [runbook index](../../docs/runbook/README.md) for procedures and [deployment and rollback](deploy-and-roll-back.md) for promotion controls.

## 1. Freeze the evidence and check the revision

Save current logs, and previous-container logs if available, before replacing the pod:

```bash
kubectl -n anthropic-oauth-proxy logs deploy/anthropic-oauth-proxy --timestamps > proxy-current.log
kubectl -n anthropic-oauth-proxy logs deploy/anthropic-oauth-proxy --previous --timestamps > proxy-previous.log
kubectl -n anthropic-oauth-proxy get ingress,svc,pods,pvc -o wide
kubectl -n anthropic-oauth-proxy get deploy anthropic-oauth-proxy -o 'jsonpath={.spec.template.spec.containers[0].image}{"\n"}'
```

Record the failure time, HTTP status, redacted body, client/model, and `req_…` ID if present. Compare the intended `origin/main:k8s/kustomization.yaml` tag with the deployed image and ArgoCD's last sync revision. A Healthy application need not be running the intended code. The repository's `mise run live:validate` prints this comparison and warns rather than fails on image drift; it also exercises Pi and queries Phoenix, so review its deployment-specific hostnames and local configuration first. Follow [deployment verification](../../docs/runbook/deployment.md#verify-deployment), not an unplanned rollout, when they differ.

## 2. Locate the failing boundary

```mermaid
flowchart TD
    Start["Preserve logs and compare revisions"] --> Tail{"Tailnet HTTPS reachable?"}
    Tail -->|No| Route["Check DNS, TLS and Tailscale Ingress"]
    Route --> Svc{"Proxy Service reaches port 8080?"}
    Svc -->|No| Deploy["Check selectors, pod state, config and listener"]
    Svc -->|Yes| Ingress["Investigate tailnet route separately"]
    Tail -->|Yes| Health["Read health JSON despite HTTP 200"]
    Health --> Pool{"OAuth pool usable?"}
    Pool -->|No| Recover["Inspect accounts, cooldowns and refresh logs"]
    Pool -->|Yes or passthrough| Probe["Send an actual client request"]
    Probe --> Accept{"Anthropic accepts request?"}
    Accept -->|No| Errors["Classify transport, provider or upstream body"]
    Accept -->|Yes| Stream["Verify complete response or stream"]
    Admin["Restricted admin port-forward or ClusterIP 9090"] --> Inspect["Admin listener and pool inspection"]
    Inspect -.-> Pool
```
The diagnostic path separates tailnet TLS/Ingress, proxy Service reachability, pool selection, and Anthropic acceptance; admin access is a separate route.

The [Ingress](../../k8s/ingress.yaml) targets only proxy Service port 80, which maps to the pod's HTTP port 8080. The [admin Service](../../k8s/admin-service.yaml) is a separate ClusterIP on 9090, not an Ingress backend. Compare a direct proxy port-forward with the tailnet request to narrow routing problems; a port-forward alone does not validate ClusterIP/Ingress routing. See [tailnet troubleshooting](../../docs/runbook/troubleshooting.md#tailnet-not-reachable).

```bash
# Separate terminal: direct pod-side proxy access
kubectl -n anthropic-oauth-proxy port-forward deployment/anthropic-oauth-proxy 8080:8080
# Read bodies, not just status codes
curl -fsS http://localhost:8080/health | jq .
curl -fsS https://<proxy-tailnet-fqdn>/health | jq '{status,mode,uptime_seconds,requests_served,errors_total,pool}'
```

`/health` returns HTTP 200 even for an empty or wholly unavailable OAuth pool. Read `.status`, `.mode`, and `.pool`: all available is `healthy`, some available is `degraded`, none is `unhealthy`. Health reads status, not credential validity or inference results. Expired cooldowns transition during selection; health may still display `cooling_down` with zero seconds remaining. Startup, liveness, and readiness all probe this same endpoint. Health and metrics bypass proxy concurrency limiting; `health_and_metrics_bypass_concurrency_limit` tests responsiveness under load, **not** usable credentials or successful inference. ([Runtime and probes](../../services/oauth-proxy/src/main.rs), [pool health](../../crates/anthropic-pool/src/pool.rs), [manifest](../../k8s/deployment.yaml).)

## 3. If the pool cannot serve

Use restricted Kubernetes access, not a public admin route:

```bash
kubectl -n anthropic-oauth-proxy port-forward deployment/anthropic-oauth-proxy 9090:9090
curl -fsS http://localhost:9090/admin/pool | jq .
curl -fsS http://localhost:9090/admin/accounts | jq .
```

These return account IDs/statuses, not tokens. If 8080 works but 9090 does not, inspect `failed to bind admin listener` / `admin API listening`: admin binding is a separately spawned task. Do not infer admin availability from proxy health. ([Admin routes](../../services/oauth-proxy/src/admin.rs), [startup](../../services/oauth-proxy/src/main.rs).)

| Observation | Decision |
|---|---|
| Empty pool or missing credentials | Check configured provider IDs versus stored accounts. A missing credential disables that account during selection. Use [account enrollment](../workflows/oauth-enrollment.md). |
| Cooling down | Quota classification sets a cooldown; committed config uses 7,200 seconds. Wait or add capacity. Selection makes expired cooldowns available again. |
| Permanent refresh rejection | Token-endpoint 401/403 or JSON `invalid_grant` (including HTTP 400) disables the account. Preserve the first rejection per account and last successful refresh. |
| Transient refresh failure | Network errors, other token-endpoint errors such as 5xx/429 or non-`invalid_grant` 400 do not disable it. Inline selection skips it this round; background refresh retries later without changing status. A selection can therefore fail even with accounts counted available. |
| `failed to persist refreshed token` | Investigate storage/write errors before restarting: memory is updated before persistence, so disk may lag. A refresh-success event alone does not prove durable credentials. |

[Selection](../../crates/anthropic-pool/src/pool.rs) refreshes tokens within 60 seconds of expiry. [Background refresh](../../crates/anthropic-pool/src/refresh.rs) uses the configured interval/threshold (committed values: 300/900 seconds) and iterates all account IDs, including disabled ones. Repeated `refresh token rejected, disabling account` warnings are not new outage onsets. A successful background refresh does not itself re-enable a disabled account.

**Status is process-local, credentials are persisted.** `Pool::new` rebuilds every configured account as `Available`; cooldown/disabled status is not in the [credential file](../../crates/anthropic-auth/src/credentials.rs). Restarting can reset status, contrary to older runbook wording, but cannot repair an expired/revoked grant. Follow [PKCE recovery](../../docs/runbook/accounts.md#adding-an-account-pkce-flow): enroll a fresh grant, confirm availability and a real client response, then remove the old exact account ID. Do not remove the last grant first. Observed grant lifetimes and inferred expiry/rotation causes in the runbook are planning evidence, not vendor guarantees.

## 4. Classify the actual request failure

Local proxy errors have `{"error":{"type":"proxy_error","message":"…","request_id":"req_…"}}`. Forwarded upstream errors retain the upstream status/body and filtered response headers; the same HTTP status can therefore have different origins. Buffered OAuth upstream errors do **not** acquire the proxy-generated request ID: an ID in an Anthropic error body belongs to Anthropic, not necessarily to the proxy span. Correlate the proxy ID only where present. Inspect the body before attributing a 502/503/504 to the local proxy. The implementation is [proxy_request](../../services/oauth-proxy/src/proxy.rs); most focused integration tests below live in [main.rs](../../services/oauth-proxy/src/main.rs), with bodyless requests and rejection logging covered in [bodyless_and_rejection_tests.rs](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs).

| Symptom | Source-backed interpretation and focused check |
|---|---|
| Local 502 `upstream error` | `req.send()` returned an error; inspect DNS, egress, TLS and connection logs. This branch records `connection` and does not retry. Tests: `proxy_returns_502_for_dead_upstream`, `proxy_does_not_retry_non_timeout_errors`. |
| Local 504 | Initial-response timeout exhausted three attempts, with 100 ms between retries. Committed `timeout_secs` is 180 per attempt, not a total stream deadline. Test: `proxy_retries_timeout_exactly_three_attempts`. An upstream HTTP 504 is instead forwarded as an error response. |
| HTTP 200 but truncated SSE | `IdleTimeoutStream` resets on chunks and ends after an idle interval, logging `upstream idle timeout after …s`. It cannot replace already-returned HTTP 200 with 504. Test: `proxy_stream_idle_timeout_terminates_stalled_stream` receives two chunks then terminates. Check client stream completion, not HTTP status alone. |
| Quota-shaped 429 in OAuth mode | Known body phrases such as `5-hour` or `usage limit for your plan` trigger cooldown and another selection within the failover budget. Generic 429 is transient and returned, not account failover. Tests: `oauth_provider_quota_failover` and [quota classification tests](../../crates/anthropic-pool/src/quota.rs). |
| Local 503 `provider error` / `pool_exhausted` | Preparation failed before that attempt reached upstream: empty, cooling, disabled, missing or unrefreshable credentials can prevent selection. Inspect embedded counts and refresh logs. Pool tests `all_exhausted_returns_error_with_counts`, `empty_pool_returns_exhausted`, and `select_disables_account_missing_from_store` cover selection failures. **Despite its name**, `oauth_provider_pool_exhausted_returns_503` only asserts the last account's upstream quota **429** is returned; it does not demonstrate a subsequent 503. |
| Upstream 401/403 | OAuth classification disables the account and immediately returns the upstream body, without trying another account. Test: `oauth_provider_permanent_error_returns_immediately`. |
| Local 400 versus upstream 400 | Local body-read/JSON failures use `proxy_error` and WARN `request rejected`, with `reason="body_read_error"` (including bodies over 10 MiB) or `reason="invalid_json"`. Anthropic `invalid_request_error` responses are forwarded and logged at INFO as `request completed (transient error)` in OAuth mode, not as local rejections. Both paths expose `status` and `latency_ms` in logs. |

### Quota-budget exhaustion is not a pool census

WARN `request failed (all accounts quota exhausted)` means the request consumed its **startup-sized attempt budget**, then returned the final upstream quota 429. Its `failovers` field is that budget, not a count of every currently registered account. Startup sets `max_failover_attempts` to the initial account count, with a minimum of one; admin enrollment changes the live pool but does not resize that value. Hot-added accounts may remain untried in this request even if health lists them as available. This is different from local **503** `provider error: pool exhausted: …`, where selection/preparation failed before that attempt could send anything upstream.

Before planning a restart to resize the budget, preserve evidence and check [pool configuration](../concepts/account-pool.md):

- With `oauth.providers = []` (the committed config), startup loads all credential-store account IDs, including persisted admin additions.
- With a non-empty static `oauth.providers` list, startup uses only those IDs. Add a new ID to that list before restarting if it must survive in the active pool; persistence alone is insufficient.

Use the [deployment/restart and rollback procedure](deploy-and-roll-back.md), not a blind restart as quota or grant recovery. The [monitoring log reference](../../docs/runbook/monitoring.md#token-refresh-troubleshooting) documents this budget caveat; `error_exits_include_status_and_latency_ms_in_logs` verifies the final 429 and local 503 log fields.

### Separate client compatibility failure classes

| Failure class | Diagnostic action |
|---|---|
| Model discovery rejected locally | Empty-body **GET and HEAD** skip JSON parsing in OAuth mode, still select an account and receive OAuth headers, and forward zero bytes. `GET /v1/models` supports quota failover. A non-empty GET/HEAD still requires valid JSON; empty POST/PUT/PATCH/DELETE are rejected before pool selection. Check the deployed revision if a bodyless discovery GET gets local `Invalid JSON body`. |
| Wrong client API or path prefix | The proxy appends the inbound path/query without translating APIs. For Copilot's Anthropic provider use `https://<proxy-tailnet-fqdn>` with **no `/v1` suffix**: the client adds `/v1/models` or `/v1/messages`. `/v1/v1/...`, OpenAI `/chat/completions` or `/responses`, and the `gh-aw` catalogue probe `/models` are routing/contract mistakes, not invalid JSON or pool failures. |
| Stale wire identity | Upstream 400 with `details.error_code="claude_code_version_too_old"` points to per-model enforcement against the hardcoded `USER_AGENT`. Follow [header parity procedures](../../docs/runbook/header-parity.md) and on-wire capture evidence rather than guessing from a billing marker. Current [provider code](../../services/oauth-proxy/src/provider_impl.rs) advertises `claude-cli/2.1.332 (external, sdk-cli)` and strips the retired `x-anthropic-billing-header` instead of injecting it. |
| Pi prompt-sanitizer regression | Pi/OpenClaw extra-usage 400 while curl works is a different class: compare the exact client version/request shape against the deployed proxy. The sanitizer recognizes `Pi documentation (read only when` in the older bare paragraph and newer `<docs>…</docs>` form; a changed layout can stop matching. Extend the `sanitize_pi_documentation_block_*` regression tests first, then verify the failing client locally. Do not change identity headers first or generalize the observed classifier behavior into a universal billing rule. |

For setup, safe local reproduction, and detailed compatibility evidence use [client probes](../../docs/runbook/clients.md), [400 troubleshooting](../../docs/runbook/troubleshooting.md#proxy-returning-400-bad-request), and the [client contract](../integrations/anthropic-client-contract.md). The [bodyless/rejection tests](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs) pin zero-byte GET/HEAD forwarding, auth replacement, query preservation, GET failover, malformed non-empty GET, empty POST, oversized bodies, and content-free rejection logs. Sanitizer fixtures live in [provider_impl.rs](../../services/oauth-proxy/src/provider_impl.rs).

## 5. Correlate observability without overreading it

Use [monitoring procedures](../../docs/runbook/monitoring.md), but interpret the actual [emission sites](../../services/oauth-proxy/src/proxy.rs):

- **Health counters are not Prometheus events.** `requests_served` increments at handler entry; `errors_total` increments only on selected local/permanent/exhausted branches, not every upstream non-2xx. `proxy_requests_total{status,method}` and `proxy_request_duration_seconds{status}` are recorded at response return sites. Quota events can occur multiple times within one final request outcome.
- **Pool gauges are not an inventory.** `pool_account_status` is emitted on proxy quota/permanent-error paths, not continuously reconciled on initialization, admin changes, refresh disabling, or cooldown expiry. Missing/stale series cannot establish pool availability; inspect health/admin JSON and logs. `pool_token_refreshes_total{account_id,result}` comes from background refresh, not inline refresh. Do not expect identical metrics on every error/refresh path.
- **Failover is an event, not proof of another account reached.** `pool_failovers_total` increments on quota classification even on the last budgeted attempt. Another selection may fail. Confirm subsequent attempts/results using logs and account IDs.
- **Response-return duration is not full generation time.** The histogram and `latency_ms` log stop before a streaming body completes; the in-flight guard also drops when the handler returns. Neither proves stream completion or counts all open streams. Idle-timeout termination adds a warning, not a retroactive error status/counter update.

JSON logging uses `LOG_LEVEL`, falling back to `RUST_LOG`, then `info`. Request spans include `request_id`, method and path; account-related events carry `account_id`. Look at event `.fields.status`/`.fields.latency_ms` alongside `.span.request_id`, `.span.method`, and `.span.path`, rather than searching only for ERROR-level events:

```bash
# Proxy-generated rejection ID, when present in the response
jq -c --arg id 'req_<proxy-request-id>' \
  'select(.span.request_id == $id) | {timestamp,level,fields,span}' proxy-current.log

# Upstream buffered errors may not expose the proxy ID to the client.
# Narrow these results to the recorded incident time as well.
jq -c 'select(.span.method == "POST" and .span.path == "/v1/messages" and .fields.status == 400)
  | {timestamp,level,fields,span}' proxy-current.log
```

For local 400s, the response `error.request_id` matches the WARN span ID. For upstream 400s, begin with timestamp/method/path/status and the INFO transient-completion event, then use its proxy span ID to query Phoenix. Do not equate an upstream Anthropic ID with that ID. The rejection tests assert the span fields and verify a secret-like prompt sentinel never appears in logs. Keep diagnostics content-free: do not add request-body, token, authorization-code, or credential-file logging. An idle-timeout warning happens during later body polling, after handler completion; the wrapper does not explicitly attach a request ID or new request metric to it, so do not assume it provides exact-request correlation or complete stream telemetry.

### Phoenix trace checks

[Telemetry](../../services/oauth-proxy/src/telemetry.rs) initializes the OTLP gRPC exporter only when `OTEL_EXPORTER_OTLP_ENDPOINT` is set. Unset means no OTel SDK/layer. The [Deployment environment](../../k8s/deployment.yaml) enables the exporter and sets `OTEL_RESOURCE_ATTRIBUTES=openinference.project.name=anthropic-oauth-proxy` to route spans to that Phoenix project; check deployed environment and collector reachability when spans are absent, not just local source defaults. Startup logs `OTel trace export enabled`; graceful shutdown attempts to flush buffered spans.

The `proxy_request` span records HTTP method/status, URL path and server address plus a **JSON-string `metadata` attribute**. Phoenix's `load_json_strings` makes its keys queryable, for example `metadata["proxy.request_id"]` (CLI raw output uses flattened `metadata.proxy.request_id`). Routing fields are `proxy.account_id`, `proxy.error_type`, zero-based `proxy.failover_attempt`, `proxy.request_id`, and `proxy.pool_mode` (`oauth` or `passthrough`). These describe the handler's final recorded state, not an account-attempt ledger; `proxy.error_type` can be null even for local failures. Use status, body and logs alongside it.

[Parameter metadata](../../services/oauth-proxy/src/params.rs) captures pre-mutation model, thinking settings, token limits, sampling settings, stream flag, presence flags and counts—not prompt/response text or tool schemas. Values retain native JSON types and absent fields are null; shape divergence sets `proxy.body_parse_error`. Passthrough has no parsed-body parameters.

[Local telemetry tests](../../services/oauth-proxy/src/telemetry_tests.rs) check disabled initialization, JSON metadata/types, and no-panic recording without a layer. They do **not** prove live Phoenix ingestion. After a real request, query the deployed Phoenix project for a recent `/v1/messages` `proxy_request` and correlate its request/account IDs with logs; `mise run live:validate` performs a recent-span presence check, not an exact-request correlation proof. See [validation](../testing/validation.md) for test boundaries and [request workflow](../workflows/proxy-request.md) for control flow.
