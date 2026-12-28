---
type: request workflow
title: Proxy Request, Failover, and Streaming Workflow
description: Trace an inbound proxy request from header and body preparation through OAuth account selection, timeout retries, quota failover, and response delivery. Distinguish proxy-generated errors from upstream HTTP errors and a stream that ends after headers have been sent.
tags: [proxy, oauth, retries, failover, streaming]
verified:
  - by: openwiki/0.11.0
    at: 2026-12-27T15:53:24.397Z
sources:
  - id: openwiki-source-ec887a3675112afd94d6663b
    resource: repo://crates/anthropic-pool/src/pool.rs
  - id: openwiki-source-3c94ab1e83420e982583204a
    resource: repo://crates/anthropic-pool/src/quota.rs
  - id: openwiki-source-6af7188449c35f6cb33e572e
    resource: repo://crates/provider/src/lib.rs
  - id: openwiki-source-3acfce0a2f33a10cf08cf422
    resource: repo://crates/provider/src/passthrough.rs
  - id: openwiki-source-56b66945b623519874389001
    resource: repo://k8s/config.toml
  - id: openwiki-source-12c638addc0c5618eddcb3ee
    resource: repo://services/oauth-proxy/src/admin.rs
  - id: openwiki-source-c0563a6d9ba77c0a588dd047
    resource: repo://services/oauth-proxy/src/bodyless_and_rejection_tests.rs
  - id: openwiki-source-4d1e56cae3ae14999c81b6cd
    resource: repo://services/oauth-proxy/src/config.rs
  - id: openwiki-source-d3bd7a03738f70416156dc9b
    resource: repo://services/oauth-proxy/src/main.rs
  - id: openwiki-source-74ef110b1894f3dbb2c2d3b8
    resource: repo://services/oauth-proxy/src/metrics.rs
  - id: openwiki-source-29bcf00f6acd22f879896896
    resource: repo://services/oauth-proxy/src/params_tests.rs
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
  - id: openwiki-source-a1332098b686097cb3d4782f
    resource: repo://services/oauth-proxy/tests/inc_2026_001_seam.rs
generated: { by: "openwiki/0.11.0", at: "2026-12-27T15:53:24.397Z" }
---

# Proxy Request, Failover, and Streaming Workflow

The proxy has two separate attempt loops. An **initial-response timeout** replays the prepared request on the same credentials. A **subscription-quota response** can start a new account attempt. Once the proxy returns a streaming response, neither loop can restart it.

## From the listener to the first send

The Axum router sends fallback traffic to `proxy_handler` under `[proxy].max_connections`. The local `GET /health` and `GET /metrics` routes bypass that limit. The [fallback handler](../../services/oauth-proxy/src/main.rs#L393-L400) generates a fresh `req_` ID for tracing and proxy-generated errors; it does not add that generated ID as an HTTP header. [OAuth preparation](../../services/oauth-proxy/src/provider_impl.rs#L108-L131) selects credentials for the **upstream** request; it does not authenticate the inbound caller. See [Service Runtime](../architecture/service-runtime.md) for the listener and deployment boundaries.

```mermaid
flowchart TD
    Entry["Proxy fallback generates req_ ID"] --> Target["Keep method and append path and query to upstream URL"]
    Target --> Headers["Copy headers without hop-by-hop, Host, or Content-Length"]
    Headers --> Buffer["Buffer request body up to 10 MiB"]
    Buffer -->|Read or size failure| Invalid["400 proxy error"]
    Buffer --> Input{"OAuth and not empty GET or HEAD?"}
    Input -->|Yes| Parse["Parse JSON once"]
    Parse -->|Invalid JSON| Invalid
    Parse -->|Valid JSON| Prep["Clone pristine headers and JSON or Null for preparation"]
    Input -->|No| Original["Keep original bytes and use Null for preparation"]
    Original --> Prep
    Prep -->|Preparation fails| ProviderErr["503 proxy error"]
    Prep -->|Prepared| Send["Send with per-attempt initial-response deadline"]
    Send -->|Deadline elapsed with retries left| Delay["Wait 100 ms and reuse prepared request"]
    Delay --> Send
    Send -->|Final deadline elapsed| TimeoutErr["504 proxy error"]
    Send -->|Send returns an error| GatewayErr["502 proxy error"]
    Send -->|HTTP response| Classify{"4xx or 5xx with an account ID?"}
    Classify -->|Yes| Buffered["Read full error body and classify"]
    Buffered -->|Quota and budget remains| Prep
    Buffered -->|Final quota or other classification| ReturnBuffered["Return buffered upstream response"]
    Classify -->|No| Stream["Return upstream status and stream with chunk-reset idle timeout"]
```
*Figure: The proxy reuses prepared bytes for timeout retries, starts fresh for quota failover, and only applies the idle timeout to the streamed response path. Request body or JSON errors return 400 before provider preparation.*

[`proxy_request`](../../services/oauth-proxy/src/proxy.rs) appends the original path and query to `[proxy].upstream_url` after trimming trailing slashes from the base. It copies header values with `append` so repeated values survive the initial copy. It removes the fixed hop-by-hop header list, `Host`, and `Content-Length`: the HTTP client constructs the upstream host and frames the actual outgoing body rather than reusing a length that OAuth rewriting could invalidate. In either mode, the request body is fully buffered with an inclusive **10 MiB** cap. Read failures or an oversized body get **400**, not 413; an OAuth body that requires parsing but is not valid JSON also gets 400 before account selection or any upstream send. The only OAuth parsing exemption is **zero body bytes with method GET or HEAD**, regardless of path or `Content-Type`. Whitespace is non-empty: non-empty GET/HEAD still parse JSON, while an empty POST still rejects with 400.

| Mode | Preparation and outgoing body |
| --- | --- |
| **Passthrough** (no `[oauth]`) | Keeps the body as opaque bytes, even if it is not JSON. Applies configured `[[headers]]` but never injects or replaces `Authorization`. Returns no account ID. |
| **OAuth pool** (`[oauth]` present) | Ignores static `[[headers]]`. Parses the original JSON once unless this is an empty GET/HEAD. On each account attempt, selects a pool token, removes client `Authorization` and `x-api-key`, injects the selected Bearer token, merges Anthropic beta flags, applies the provider's compatibility headers and system-prompt edits, and sends the reserialized body when JSON was parsed. For exempt bodyless requests it still prepares OAuth headers but forwards the original **zero bytes**, not serialized `null` or `{}`. See the [Anthropic Client Contract](../integrations/anthropic-client-contract.md) for the wire rules. |

The [`Provider` interface](../../crates/provider/src/lib.rs) separates request preparation and account/error policy from HTTP mechanics. `needs_body` controls whether JSON parsing is needed, subject to the empty GET/HEAD exception. Each outer attempt clones the pristine filtered headers and parsed JSON; when no JSON was parsed, it passes `Value::Null` to `prepare_request` instead. Only a present parsed value selects serialization of the mutated body; otherwise the original bytes are used, even if preparation changed the placeholder. Mutations from a previous account attempt never become input to the next. The optional account ID from preparation determines whether the proxy invokes `classify_error` and which account it passes to `report_error`.

## Initial-response retries and quota failover

- **Connect:** The shared reqwest client has a fixed **5-second connect timeout**. If `req.send()` returns an error first (for example, a refused connection or a reqwest connect timeout), the proxy returns **502** immediately. It does not retry based on reqwest's error type.
- **Initial response:** At startup, [configuration loading](../../services/oauth-proxy/src/config.rs#L143-L148) rejects zero for `[proxy].timeout_secs`; [service setup](../../services/oauth-proxy/src/main.rs#L247-L256) stores it as a duration. The [send loop](../../services/oauth-proxy/src/proxy.rs#L357-L371) applies that duration separately to each `req.send()`, through receipt of response status and headers. If that outer timer elapses, the proxy waits **100 ms** and replays the same method, URL, prepared headers and body without reselecting an account. Two retries means **three total sends** at most for that preparation; a third elapsed deadline returns **504**. The replay is not restricted to idempotent methods: a timeout does not prove that the upstream never received the request.
- **Account attempt budget:** At startup, passthrough gets one outer attempt; OAuth gets the number of initial account IDs, with a minimum of one. Those IDs come from `[oauth].providers`, or from the credential store if that list is empty. Admin enrollment adds an account to the live pool but does **not** recompute the budget in `ProxyState`. Each [outer attempt](../../services/oauth-proxy/src/proxy.rs#L305-L341) calls OAuth preparation, which awaits [`Pool::select`](../../crates/anthropic-pool/src/pool.rs#L129-L208) before the send timer starts. Selection scans the current pool from a rotating start, skips unavailable accounts, restores eligibility when cooldowns expire, and can refresh a near-expiry token inline. The handler keeps no per-request set of tried IDs, so the budget does not guarantee a different account on every attempt. See [Account Pool](../concepts/account-pool.md) for eligibility and refresh details.

When an upstream **4xx or 5xx** arrives with an account ID, the proxy reads the body before deciding what to return. The [quota classifier](../../crates/anthropic-pool/src/quota.rs) looks for known subscription-limit phrases such as `5-hour` or `usage limit for your plan` in a **429** body, case-insensitively. A match reports `QuotaExceeded`, puts the account in cooldown for `[oauth].cooldown_secs`, and repeats provider preparation only if the startup budget has another slot. A **401 or 403** reports `Permanent`, disables the account, and returns that upstream error immediately. Other errors, including a generic 429 and 5xx, are `Transient`: **return the upstream response without retry, failover, or a pool state change**.

If a quota response arrives on the final allowed account attempt, the proxy returns **that buffered upstream 429**. If selection instead fails before a send (including selection after an earlier quota response), `prepare_request` fails and the proxy returns **503** rather than falling back to the earlier 429. The same 503 path handles other preparation errors. Proxy-generated 400, 502, 503, and 504 responses use the JSON envelope `error.type = "proxy_error"` with `message` and `request_id`; there is no separate top-level `pool_exhausted` HTTP error type. An upstream response can have the same numeric status as a proxy-generated error, so check the body and logs rather than inferring the cause from status alone.

## Response body delivery and diagnosis

Both response builders preserve the upstream status and copy headers except for the fixed hop-by-hop list. Account-associated errors are buffered using `response.bytes()` before classification; this read is **outside** the send deadline and does **not** use the streaming idle wrapper. A body read error there leaves empty bytes for classification and any buffered return.

Other responses, including successful SSE and passthrough HTTP errors, go through `bytes_stream()` and `IdleTimeoutStream`. The same `timeout_secs` value (180 seconds by default and in the [committed Kubernetes configuration](../../k8s/config.toml#L1-L5)) now acts as a **body idle window**, not a total stream lifetime. Each successful byte chunk resets the deadline, independent of SSE event boundaries. After the original status and headers are handed back, an idle expiry logs `upstream idle timeout` and ends the body with EOF: no replacement 504, injected SSE error event, or replay. A body transport error is propagated as a stream error, not converted into that idle EOF.

### Early SSE error inspection

On the non-4xx/5xx streaming path, [`SseErrorInspector`](../../services/oauth-proxy/src/sse_inspect.rs) observes bodies whose media type is exactly `text/event-stream` (case-insensitive, ignoring parameters). Non-SSE bodies bypass inspection, as do passthrough HTTP errors. The inspector sits **inside** `IdleTimeoutStream`: it examines copies as chunks arrive and returns every original chunk unchanged and in order. It does not buffer the full response or delay delivery until an SSE event is complete.

Inspection stops at the first complete `message_start`, the first error event, or **8 KiB of decoded input**. Consequently an error after `message_start` or beyond the cap is not counted. The parser handles events split across chunks, LF/CRLF/CR line endings, multiline `data:`, and a JSON `type` fallback when no `event:` name is supplied. Identity and gzip (`gzip` or `x-gzip`) are supported for inspection only; gzip is decoded on a copy in 64-byte compressed feed steps, not rewritten on the wire. Unsupported encodings or detected gzip decode errors stop inspection and increment `proxy_sse_uninspected_total`, with DEBUG `upstream stream not inspectable`; this is a coverage gap, not an upstream-error classification.

An early error emits at most one `proxy_upstream_errors_total` increment and WARN `upstream stream reported an error event` with the proxy `request_id` and a bounded `error_type` label:

| SSE `error.type` | Metric label |
| --- | --- |
| `overloaded_error` | `stream_overloaded_error` |
| `api_error` | `stream_api_error` |
| `rate_limit_error` | `stream_rate_limit_error` |
| Missing, unknown, or malformed error data | `stream_other` |

Only the error type is classified; message text and event content are not logged. This is **observability only**: an SSE error does not invoke account classification/reporting, cooldown, retry, or failover. It changes neither HTTP status/headers/body nor the already-finished request span or request-duration accounting. A 200 request metric and successful span can therefore coexist with a later `stream_overloaded_error` counter increment. It is not equivalent to a buffered HTTP 429 quota response.

### Logs, metrics, and span boundaries

The `proxy_request` tracing span carries the proxy-generated `request_id`, inbound method, and path. An upstream request ID in a forwarded response header or error body belongs to the upstream service: it is not the generated `req_` ID, and the proxy does not translate between the two.

| Exit or event | Structured log and accounting |
| --- | --- |
| Body read/size or JSON rejection | WARN `request rejected` with `status`, `latency_ms`, `reason` (`body_read_error` or `invalid_json`), and parser/read `error`; increments local `errors_total` and `proxy_upstream_errors_total{error_type="invalid_request"}` even though no upstream send occurred. No request body is logged. |
| Preparation failure | ERROR `provider prepare_request failed` with `status=503`, `latency_ms`, and `error`; increments local `errors_total`. |
| Send error / final send deadline | ERROR `upstream request failed` / `upstream response timeout after all retries`, with status and latency; the timeout exit also records `timeout_secs` and `attempts`. Each increments local `errors_total`. Retry warnings carry the retry `attempt`. |
| Classified HTTP error | Quota warns with account and failover index and increments quota/failover counters; the cooldown status gauge is derived from pool health on `/metrics` scrapes, not written by this request branch; a final quota return warns `request failed (all accounts quota exhausted)` with status, latency, and `failovers`. Permanent errors warn with account, status, and latency. Final quota and permanent returns increment local `errors_total`; transient returns log INFO `request completed (transient error)` and do not increment that local counter. |
| Streamed response returned | INFO `request completed` with upstream status and handler latency, including passthrough HTTP errors; later idle expiry is a separate warning, not another request completion. |

All normal exit branches record `proxy_requests_total` by status/method and `proxy_request_duration_seconds` by status. The health endpoint's local `errors_total` is branch-specific, not a count of every HTTP status >=400.

When `OTEL_EXPORTER_OTLP_ENDPOINT` is set, a drop guard records the span's HTTP method/status, path, upstream server address, and JSON `metadata`: account ID, pool mode, proxy request ID, zero-based outer failover index, and classification error type. The classification field is **not** a copy of the upstream-error metric label: invalid-request, preparation, connection, and timeout exits do not set it; classified quota/permanent/transient exits do, and a later successful failover clears it. OTel status is derived from the final HTTP status (>=400 is error). Recording occurs when the handler exits, not when its returned body finishes.

[`ProxyParams`](../../services/oauth-proxy/src/params.rs) extracts content-free parameters from the pristine parsed JSON before provider mutation without reparsing: model, thinking/token/sampling/stream settings, presence flags, counts, and tool-choice type, never messages, system text, or tool schemas. Missing/wrong-shaped optional fields remain null; a shape mismatch sets `proxy.body_parse_error` without rejecting the request. Passthrough, exempt bodyless requests, non-object JSON, and early validation failures keep default null parameters with the flag false. This flag is distinct from the 400-producing JSON syntax failure.

For a partial stream with a 200, check the idle warning even if the request metrics show success: the handler records request duration and releases its in-flight counter at response return, not at the end of body streaming. For 502 versus 504, look at `proxy_upstream_errors_total` (`connection` versus `timeout`). For provider 503, check OAuth pool health and the `provider prepare_request failed` log. A quota event can increment `pool_failovers_total` even on the final slot, so the counter alone does not prove a second account was reached. See [Diagnose the Proxy](../operations/diagnose-the-proxy.md) for operational checks and the [streaming timeout spec](../../specs/streaming-timeout-fix.md) for why the old whole-response timeout was removed.

## Regression checks

The [local mock-upstream tests](../../services/oauth-proxy/src/main.rs) exercise the router and real upstream HTTP transport without Anthropic credentials. Run individual cases with `cargo test -p oauth-proxy <test-name>`; see [Validation](../testing/validation.md) for broader checks.

| What to check | Representative evidence |
| --- | --- |
| Request integrity | [`proxy_query_string_forwarded_to_upstream`](../../services/oauth-proxy/src/main.rs#L980-L1010) checks the path and query; the [over-limit](../../services/oauth-proxy/src/main.rs#L1329-L1373) and [exact-limit](../../services/oauth-proxy/src/main.rs#L1720-L1750) cases pin the body cap. The [OAuth preparation seam test](../../services/oauth-proxy/tests/inc_2026_001_seam.rs) checks credential replacement and preservation of non-system JSON. |
| Empty OAuth bodies and rejection observability | The [empty GET/HEAD cases](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs#L74-L334) check OAuth headers, query preservation, and zero bytes on both GET sends across quota failover. The [rejection cases](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs#L336-L597) check that non-empty GET parses valid JSON and rejects malformed JSON, and that empty POST (even with an empty pool) and oversized bodies are rejected. They also check content-free WARN logs and matching proxy request IDs. |
| Span parameters | [`params_tests.rs`](../../services/oauth-proxy/src/params_tests.rs) and [`telemetry_tests.rs`](../../services/oauth-proxy/src/telemetry_tests.rs) pin typed/null parameter extraction and metadata serialization. |
| 502 versus 504 | [`proxy_does_not_retry_non_timeout_errors`](../../services/oauth-proxy/src/main.rs#L1498-L1546) closes the socket and asserts one connection and 502. [`proxy_retries_timeout_exactly_three_attempts`](../../services/oauth-proxy/src/main.rs#L1432-L1497) stalls before headers and asserts three attempts and 504. [`proxy_resends_body_on_timeout_retry`](../../services/oauth-proxy/src/main.rs#L2391-L2505) checks that the repeated POST carries the original body. |
| OAuth classification | [`oauth_provider_quota_failover`](../../services/oauth-proxy/src/main.rs#L3476-L3554) asserts two calls for a quota 429 followed by a 200; the [permanent-error case](../../services/oauth-proxy/src/main.rs#L3556-L3613) asserts one call and a returned 401. Despite its name, [`oauth_provider_pool_exhausted_returns_503`](../../services/oauth-proxy/src/main.rs#L3615-L3666) asserts **429** on the one-account final slot. The [structured error-exit test](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs#L599-L689) checks that final 429 separately from the **503** returned when preparation finds an empty pool. |
| Early SSE errors | [`sse_inspect_tests.rs`](../../services/oauth-proxy/src/sse_inspect_tests.rs) checks split events, line endings, gzip byte preservation, one outcome per stream, bounded labels, stop-at-`message_start` and byte-cap behavior, and unsupported/corrupt encodings. [`proxy_records_in_stream_overloaded_error_without_altering_body`](../../services/oauth-proxy/src/main.rs#L1854-L1902) keeps HTTP 200 and identical bytes while recording the error; [`proxy_counts_uninspectable_sse_outside_upstream_errors`](../../services/oauth-proxy/src/main.rs#L1904-L1956) keeps coverage gaps separate from upstream errors. |
| Idle after headers | [`proxy_stream_idle_timeout_terminates_stalled_stream`](../../services/oauth-proxy/src/main.rs#L3706-L3821) sends 200 and two SSE chunks, then holds the upstream socket open. The proxy keeps the 200 and both chunks, and the body finishes without waiting for the upstream socket to close. |
