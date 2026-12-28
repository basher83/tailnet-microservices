---
type: diagnostic guide
title: Diagnose Proxy, Pool, and Streaming Failures
description: Isolate tailnet routing, deployment drift, OAuth pool failures, and HTTP-success streaming errors. Interpret health JSON, scrape-derived metrics, structured logs, and Phoenix traces without mistaking listener health or handler completion for successful inference.
tags: [operations, diagnostics, oauth, observability, proxy]
verified:
  - by: openwiki/0.11.0
    at: 2026-12-27T15:53:24.397Z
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
  - id: openwiki-source-2962349b1b226d43b7e6014b
    resource: repo://k8s/kustomization.yaml
  - id: openwiki-source-ed52ddcd0ae761d2dd9b5071
    resource: repo://k8s/service.yaml
  - id: openwiki-source-72b5d686f860ea86c8592080
    resource: repo://mise.toml
  - id: openwiki-source-9c51f2149a3d93758353629f
    resource: repo://scripts/oauth-reauth.sh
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
  - id: openwiki-source-5fed0482e85fa4eb14fbd21e
    resource: repo://services/oauth-proxy/src/sse_inspect_tests.rs
  - id: openwiki-source-9a5ea001b8e40b07c901d022
    resource: repo://services/oauth-proxy/src/sse_inspect.rs
  - id: openwiki-source-19c5675f24d7a14eae573e3c
    resource: repo://services/oauth-proxy/src/telemetry_tests.rs
  - id: openwiki-source-73343b6d775ff60ab885254f
    resource: repo://services/oauth-proxy/src/telemetry.rs
generated: { by: "openwiki/0.11.0", at: "2026-12-27T15:53:24.397Z" }
---

# Diagnose Proxy, Pool, and Streaming Failures

**Preserve evidence before restarting, syncing, or rolling back.** Start with the failing layer, not a credential reload. This is a decision guide; use the [runbook index](../../docs/runbook/README.md) for procedures and [deployment and rollback](deploy-and-roll-back.md) for promotion controls.

## 1. Freeze the evidence and check the revision

Save current logs, and previous-container logs if available, before replacing the pod:

```bash
kubectl -n anthropic-oauth-proxy logs deploy/anthropic-oauth-proxy --timestamps > proxy-current.log
kubectl -n anthropic-oauth-proxy logs deploy/anthropic-oauth-proxy --previous --timestamps > proxy-previous.log
kubectl -n anthropic-oauth-proxy get ingress,svc,pods,pvc -o wide
kubectl -n anthropic-oauth-proxy get deploy anthropic-oauth-proxy -o 'jsonpath={.spec.template.spec.containers[0].image}{"\n"}'
```

Keep saved logs access-restricted and redact excerpts before sharing. Record the failure time, HTTP status, redacted error details, client/model, and `req_…` ID if present; do not capture prompts, tokens, or whole request/credential objects. Compare the intended `origin/main:k8s/kustomization.yaml` **digest** (and human-readable tag) with the Deployment template image and ArgoCD's last sync revision. A Healthy application need not be running the intended code, and a tag alone is not immutable: rebuilding the same commit can overwrite it.

The repository's [`mise run live:validate`](../../mise.toml) fetches `origin/main`, then strips leading YAML whitespace and list prefixes before matching `newTag:` and `digest:`. This matters because the [kustomization](../../k8s/kustomization.yaml) can store the digest as `- digest: …`; an anchored key match without stripping that prefix can miss the immutable pin. The task prints main's tag/digest, the Deployment template image (labelled `Image deployed`), and the last ArgoCD sync time/revision. Digest drift remains a **warning, not a failing gate**; tag comparison is used only when main has no digest.

Keep four evidence layers separate: **desired Git state**, **Deployment template**, **rollout completion**, and **actual running containers**. The task's image comparison reads `.spec.template.spec.containers[0].image`; it does not wait for rollout completion or inspect running-container image IDs. After preserving logs, check rollout status and record each pod's start time, readiness, image and runtime `imageID` separately:

```bash
kubectl -n anthropic-oauth-proxy rollout status deploy/anthropic-oauth-proxy
kubectl -n anthropic-oauth-proxy get pods -l app=anthropic-oauth-proxy -o json \
  | jq '.items[] | {pod:.metadata.name,startTime:.status.startTime,containers:[.status.containerStatuses[]? | {name,ready,image,imageID,state}]}'
```

A matching template is not proof that a replacement container is ready; nor should an image-ID string be assumed identical to the pinned OCI index digest without checking which image object it identifies. The [deployment runbook](../../docs/runbook/deployment.md) explains the index pin. Follow [deployment verification](../../docs/runbook/deployment.md#verify-deployment), not an unplanned rollout, when evidence differs.

The live task checks for tailnet `/health` HTTP 200 and prints the JSON without gating on pool status. It separately expects the last line of a minimal Pi request to be `live-proxy-ok` (`anthropic-proxy`, `claude-haiku-5-5`, thinking off, no tools, context files, or session). That smoke covers one client shape, not the failing workload. Check the task's proxy and Phoenix targets and see [validation](../testing/validation.md) for prerequisites.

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
curl -fsS 'https://<proxy-tailnet-fqdn>/health' | jq '{status,mode,uptime_seconds,requests_served,errors_total,pool}'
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

[Selection](../../crates/anthropic-pool/src/pool.rs) refreshes tokens within 60 seconds of expiry. [Background refresh](../../crates/anthropic-pool/src/refresh.rs) uses the configured interval/threshold (committed values: 300/900 seconds), skips its immediate startup tick, and **skips disabled or removed accounts**. Cooling-down accounts are still refreshed so their tokens can be usable when cooldown ends. A permanent rejection stops background attempts for that account; a flat refresh-failure counter is therefore not recovery. If inline refresh disabled it first, there may be no background rejection event at all. Repeated rejection warnings every cycle characterize older builds, not the current disabled-account behavior; preserve the first rejection per account rather than dating the incident from the latest old-build warning. `Pool::add_account` with the same ID restores `Available` and allows background refresh again, but merely resetting status is not a substitute for a fresh grant. Tests `refresh_cycle_skips_disabled_accounts`, `refresh_resumes_after_disabled_account_is_re_added`, and `refresh_cycle_refreshes_cooling_down_accounts` pin these boundaries.

**Status is process-local, credentials are persisted.** `Pool::new` rebuilds every configured account as `Available`; cooldown/disabled status is not in the [credential file](../../crates/anthropic-auth/src/credentials.rs). Restarting can reset status, contrary to older runbook wording, but cannot repair an expired/revoked grant. Follow [PKCE recovery](../../docs/runbook/accounts.md#adding-an-account-pkce-flow): enroll a fresh grant, confirm availability and a real client response, then remove the old exact account ID. Do not remove the last grant first. Observed grant lifetimes and inferred expiry/rotation causes in the runbook are planning evidence, not vendor guarantees.

On macOS, [`mise run oauth:reauth`](../../mise.toml#L75-L77) starts the browser flow through a loopback-only admin tunnel in the current Kubernetes context. Check the context before starting. The task prints the local admin URL and new account ID; it does not read or submit the authorization code, remove accounts, or restart the proxy. Use the [PKCE checklist](../../docs/runbook/accounts.md#adding-an-account-pkce-flow) to finish and verify recovery while the tunnel is open. Keep codes and tokens out of logs and incident notes.

## 4. Classify the actual request failure

Local proxy errors have `{"error":{"type":"proxy_error","message":"…","request_id":"req_…"}}`. Forwarded upstream errors retain the upstream status/body and filtered response headers; the same HTTP status can therefore have different origins. Buffered OAuth upstream errors do **not** acquire the proxy-generated request ID: an ID in an Anthropic error body belongs to Anthropic, not necessarily to the proxy span. Correlate the proxy ID only where present. Inspect the body before attributing a 502/503/504 to the local proxy. The implementation is [proxy_request](../../services/oauth-proxy/src/proxy.rs); most focused integration tests below live in [main.rs](../../services/oauth-proxy/src/main.rs), with bodyless requests and rejection logging covered in [bodyless_and_rejection_tests.rs](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs).

| Symptom | Source-backed interpretation and focused check |
|---|---|
| Local 502 `upstream error` | `req.send()` returned an error; inspect DNS, egress, TLS and connection logs. This branch records `connection` and does not retry. Tests: `proxy_returns_502_for_dead_upstream`, `proxy_does_not_retry_non_timeout_errors`. |
| Local 504 | Initial-response timeout exhausted three attempts, with 100 ms between retries. Committed `timeout_secs` is 180 per attempt, not a total stream deadline. Test: `proxy_retries_timeout_exactly_three_attempts`. An upstream HTTP 504 is instead forwarded as an error response. |
| HTTP 200 but failed or truncated SSE | First distinguish an early upstream `event: error` from idle termination. The SSE inspector records bounded `stream_*` error labels without retrying or changing the bytes/status; see [stream evidence](#http-success-sse-is-not-inference-success). Separately, `IdleTimeoutStream` resets on chunks and ends after an idle interval, logging `upstream idle timeout after …s`. It cannot replace already-returned HTTP 200 with 504. Test: `proxy_stream_idle_timeout_terminates_stalled_stream` receives two chunks then terminates. Check client stream completion, not HTTP status alone. |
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
| Pi prompt-sanitizer regression | An upstream extra-usage 400 from Pi/OpenClaw while curl works is a different class. Reproduce with the failing client version against the deployed build; a bare curl request does not exercise the client's system prompt. The sanitizer recognizes `Pi documentation (read only when` in the older bare paragraph and newer `<docs>…</docs>` form; a changed layout can stop matching. Extend the `sanitize_pi_documentation_block_*` regression tests first, then verify the failing client locally. Do not change identity headers first or generalize the observed classifier behavior into a universal billing rule. |

For setup, safe local reproduction, and detailed compatibility evidence use [client probes](../../docs/runbook/clients.md), [400 troubleshooting](../../docs/runbook/troubleshooting.md#proxy-returning-400-bad-request), and the [client contract](../integrations/anthropic-client-contract.md). The [bodyless/rejection tests](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs) pin zero-byte GET/HEAD forwarding, auth replacement, query preservation, GET failover, malformed non-empty GET, empty POST, oversized bodies, and content-free rejection logs. Sanitizer fixtures live in [provider_impl.rs](../../services/oauth-proxy/src/provider_impl.rs).

## 5. Correlate observability without overreading it

Use [monitoring procedures](../../docs/runbook/monitoring.md), but interpret the actual [emission sites](../../services/oauth-proxy/src/proxy.rs):

- **Health counters are not Prometheus events.** `requests_served` increments at handler entry; `errors_total` increments only on selected local/permanent/exhausted branches, not every upstream non-2xx. `proxy_requests_total{status,method}` and `proxy_request_duration_seconds{status}` are recorded at response return sites. Quota events can occur multiple times within one final request outcome.
- **Pool gauges are scrape-derived status, not credential validation.** On each `/metrics` scrape, the handler reads provider health and reconciles `pool_account_status{account_id,status}` from the pool snapshot: the current status is 1, other variants 0, and previously reported removed accounts become all-zero. This covers initial state, admin changes, and inline/background refresh disables without requiring a proxy error. It inherits health's cooldown semantics: a zero-second cooldown remains `cooling_down` until selection transitions it. The handler waits **at most one second** for health, then warns `pool health timed out; serving last pool_account_status values` and renders previously published values. HTTP 200 on that scrape does not establish freshness; a first timed-out scrape may have no pool series. `proxy_build_info{version}` is registered at startup even without traffic, but its crate version is not the deployed image digest. See [metrics reconciliation](../../services/oauth-proxy/src/metrics.rs) and [scrape handler/tests](../../services/oauth-proxy/src/main.rs) (`metrics_endpoint_derives_pool_account_status_from_pool_state`, `metrics_endpoint_renders_when_pool_health_stalls`).
- **Refresh metrics cover background attempts only.** `pool_token_refreshes_total{account_id,result}` records background success/failure, not inline selection refresh, skipped disabled accounts, unexpired tokens, or missing credentials. A background success can coexist with a persistence warning; a flat failure series can mean the account has been disabled and skipped. Pair it with current pool status and both inline/background log messages, not a counter-only recovery test.
- **Failover is an event, not proof of another account reached.** `pool_failovers_total` increments on quota classification even on the last budgeted attempt. Another selection may fail. Confirm subsequent attempts/results using logs and account IDs.
- **Response-return duration is not full generation time.** The histogram, `latency_ms` log, in-flight guard, and `proxy_request` span finish when the handler returns, before a streaming body completes. They neither prove stream completion nor count all open streams. The span's HTTP-derived status can remain OK and `proxy.error_type` null when a later SSE error increments an upstream-error metric. Idle-timeout termination adds a warning, not a retroactive error status/counter update.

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

### HTTP-success SSE is not inference success

The [SSE inspector](../../services/oauth-proxy/src/sse_inspect.rs) runs on the normal successful-response streaming path in **both OAuth and passthrough modes**, only for `text/event-stream` (case-insensitive, parameters allowed). It inspects a copy while forwarding every chunk unchanged and in order. Identity and gzip/x-gzip are decoded for inspection only. Inspection stops at the first `message_start`, first error event, or **8 KiB of decoded data**; it is not a complete-stream validator.

| Early SSE error type | `proxy_upstream_errors_total{error_type}` |
|---|---|
| `overloaded_error` | `stream_overloaded_error` |
| `api_error` | `stream_api_error` |
| `rate_limit_error` | `stream_rate_limit_error` |
| Unknown or missing type on an error event | `stream_other` |

Detection emits at most one error metric and WARN `upstream stream reported an error event` per response, with content-free `request_id` and bounded `error_type`. The ID is an explicit event field (`.fields.request_id`), unlike the handler logs' `.span.request_id`; use it to join back to the handler span. It does **not** change `proxy_requests_total{status="200"}`, health `errors_total`, the finalized request span, account state, or trigger retries/failover. In particular, an SSE `rate_limit_error` is not the quota-shaped HTTP 429 path. Overload identifies upstream shedding, not evidence that the grant is invalid.

Unsupported content encodings or gzip decode errors instead increment **`proxy_sse_uninspected_total`**, with DEBUG `upstream stream not inspectable`. This is a coverage gap, not an upstream-error label or an alert-worthy failure by itself. It is not a census of all missed failures: non-SSE bodies bypass inspection, errors after `message_start` or the byte cap are invisible, and EOF/stream transport errors do not themselves produce an inspector outcome. Absence of a `stream_*` increment cannot prove success. Keep client completion/error evidence alongside metrics; never add event-message or response-content logging to fill the gap.

Focused [inspector tests](../../services/oauth-proxy/src/sse_inspect_tests.rs) cover chunk splits, CR/LF framing, gzip byte preservation, bounded labels, stopping after `message_start`/the cap, and unsupported/corrupt encodings. Integration tests `proxy_records_in_stream_overloaded_error_without_altering_body` and `proxy_counts_uninspectable_sse_outside_upstream_errors` in [main.rs](../../services/oauth-proxy/src/main.rs) exercise HTTP 200 forwarding and the separate counters. These are local boundary tests, not proof of a live model's stream completing.

### Phoenix trace checks

[Telemetry](../../services/oauth-proxy/src/telemetry.rs) initializes the OTLP gRPC exporter only when `OTEL_EXPORTER_OTLP_ENDPOINT` is set. Unset means no OTel SDK/layer. The [Deployment environment](../../k8s/deployment.yaml) enables the exporter and sets `OTEL_RESOURCE_ATTRIBUTES=openinference.project.name=anthropic-oauth-proxy` to route spans to that Phoenix project; check deployed environment and collector reachability when spans are absent, not just local source defaults. Startup logs `OTel trace export enabled`; graceful shutdown attempts to flush buffered spans.

The `proxy_request` span records HTTP method/status, URL path and server address plus a **JSON-string `metadata` attribute**. Phoenix's `load_json_strings` makes its keys queryable, for example `metadata["proxy.request_id"]` (CLI raw output uses flattened `metadata.proxy.request_id`). Routing fields are `proxy.account_id`, `proxy.error_type`, zero-based `proxy.failover_attempt`, `proxy.request_id`, and `proxy.pool_mode` (`oauth` or `passthrough`). These describe the handler's final recorded state, not an account-attempt ledger; `proxy.error_type` can be null even for local failures. Use status, body and logs alongside it.

[Parameter metadata](../../services/oauth-proxy/src/params.rs) captures pre-mutation model, thinking settings, token limits, sampling settings, stream flag, presence flags and counts—not prompt/response text or tool schemas. Values retain native JSON types and absent fields are null; shape divergence sets `proxy.body_parse_error`. Passthrough has no parsed-body parameters.

[Local telemetry tests](../../services/oauth-proxy/src/telemetry_tests.rs) check disabled initialization, JSON metadata/types, and no-panic recording without a layer. They do **not** prove live Phoenix ingestion. After a real request, query the deployed Phoenix project and correlate its proxy request/account IDs with logs when available.

The [`mise run live:validate` Phoenix check](../../mise.toml#L133-L180) is a bounded ingestion check, separate from the Pi smoke:

- After the smoke, the task reads the **newest matching proxy pod's `.status.startTime`**. A missing or unparseable start time fails the task before Phoenix is queried. The lower bound is the later of that start time and 30 minutes ago.
- Phoenix filters by that lower bound (`--since`) and span name (`--name proxy_request`) **before** applying the 50-span limit. The task then checks for `url.path="/v1/messages"` and flattened `metadata.proxy.pool_mode="oauth"` in the returned proxy spans. Other `proxy_request` traffic can still fill the limited result set before the local path and mode checks.
- The task looks for at least one qualifying span, with up to **six** queries and five-second waits on misses to allow for batch export. It prints the first match's HTTP and span status but requires neither to indicate success.

A passing query shows that Phoenix ingested a qualifying handler span in the window. It does **not** identify the emitting pod, match the exact Pi request ID, or establish stream completion. On a miss, check the cutoff, project, exporter configuration, collector reachability, and the returned spans before attributing it to inference failure. Keep queries and reports metadata-only. See [validation](../testing/validation.md) for task prerequisites, [monitoring procedures](../../docs/runbook/monitoring.md) for operations, and [request workflow](../workflows/proxy-request.md) for control flow.
