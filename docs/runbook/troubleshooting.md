# Troubleshooting & Known Issues

> **Operational Runbook** · [Index](./README.md) · [Deployment](./deployment.md) · [Accounts](./accounts.md) · [Monitoring](./monitoring.md) · [Troubleshooting](./troubleshooting.md) · [Clients](./clients.md) · [Header Parity](./header-parity.md)

## Troubleshooting

### Pod Not Starting

The startup probe allows up to 60 seconds (30 failures x 2-second period) for the proxy to bind its listener and respond to `/health`. This should happen within seconds under normal conditions. If the startup probe exhausts its budget, Kubernetes restarts the container.

Check container logs for configuration errors. Common causes: missing or malformed ConfigMap, invalid `upstream_url`, or `listen_addr` already in use.

### Tailnet Not Reachable

If the proxy pod is running but not reachable via MagicDNS (`anthropic-oauth-proxy`), the issue is with the Tailscale Operator. Check that the Operator created its proxy StatefulSet from the Ingress resource:

```bash
kubectl -n anthropic-oauth-proxy get statefulset
kubectl -n anthropic-oauth-proxy get pods -l app=tailscale
kubectl -n anthropic-oauth-proxy get ingress
```

Only one Tailscale proxy pod should exist. If there are two (a symptom of dual-proxy conflict from Service annotations), ensure `k8s/service.yaml` has no `tailscale.com/expose` or `tailscale.com/hostname` annotations. The Ingress resource handles all tailnet exposure.

### Proxy Returning 502 Bad Gateway

The upstream at `https://api.anthropic.com` is unreachable or returning connection errors. Use port-forwarding to test from your workstation:

```bash
kubectl -n anthropic-oauth-proxy port-forward deployment/anthropic-oauth-proxy 8080:8080 &
curl -s -o /dev/null -w '%{http_code}' http://localhost:8080/health
```

If DNS or TLS fails inside the pod, check that the runtime image has `ca-certificates` installed (it does in the default Dockerfile) and that the pod has outbound internet access.

If the message starts with `failed to read upstream <status> error body`, Anthropic did answer, with that status, but the connection broke before the whole error arrived. The log line `failed to read upstream error body` carries the same status as `upstream_status`.

### Proxy Returning 504 Gateway Timeout

Upstream did not respond within the configured `timeout_secs`. The code default is 180 seconds, and the production K8s config currently sets `timeout_secs = 180`. The proxy automatically retries initial-response timeouts up to 2 times (3 total attempts) with 100ms backoff between attempts. If all attempts time out, it returns 504.

For sustained 504s, check Anthropic API status. If the API is healthy, consider increasing `timeout_secs` in the ConfigMap for long-running requests.

### Proxy Returning 400 Bad Request

**"You're out of extra usage" from a Pi/OpenClaw-style client while `curl` works.** The request was classified as extra usage, almost always because the client's system prompt reached Anthropic with content the classifier flags. See [Clients](./clients.md) for the Pi documentation-hint sanitizer and how to capture what the client actually sends. Do not reach for identity-header changes first; test the exact deployed proxy code locally with the failing client before blaming a proxy change.

A `400` can originate from the proxy (oversized >10 MiB or malformed JSON body) or from Anthropic upstream (invalid request fields, extra-usage classification, or an outdated `USER_AGENT` such as `claude_code_version_too_old`). Distinguish proxy-generated errors from upstream Anthropic rejections first:

- **Proxy-rejected `400`** (`"type": "proxy_error"`, e.g. `Invalid JSON body: ...` or `invalid request body: ...`): the response carries the proxy's `request_id` (`req_<hex>`), which matches `span.request_id` on the `WARN` log line (`message="request rejected"`, `status=400`, `latency_ms`, and `reason` = `invalid_json` or `body_read_error`). Empty-body `GET` and `HEAD` requests (such as `GET /v1/models`) skip JSON parsing in OAuth mode, while empty `POST`/`PUT`/`PATCH`/`DELETE` requests are rejected locally before touching the account pool.
- **Upstream Anthropic `400`** (`"type": "invalid_request_error"`): forwarded verbatim, so any `request_id` in the JSON body (`req_011C...`) is Anthropic's upstream ID rather than the proxy's `span.request_id`. Correlate in proxy logs by timestamp, `method`, `path`, and `status=400` at `INFO` (`message="request completed (transient error)"` in OAuth mode, or `message="request completed"` in passthrough mode).

**`claude_code_version_too_old` (per-model minimum version).** If the body is
`{"type":"error","error":{"type":"invalid_request_error","details":{"error_code":"claude_code_version_too_old"},"message":"Claude Code X does not support this model; version Y or newer is required. ..."}}`,
Anthropic is enforcing a Claude Code minimum for that model against the proxy's hardcoded
`USER_AGENT` (`services/oauth-proxy/src/provider_impl.rs`). Only that header matters: bumping the
billing header's `cc_version` does nothing. Fix: run `mise run headers:capture` against a current
Claude Code, set `USER_AGENT` to the captured value, run `mise run check`, commit, and promote. First
seen 2026-09-18 for `claude-fable-5-1` (floor 2.1.251, proxy advertised 2.1.198; resolved 2026-09-23
with 2.1.280, INC-2026-001 in Lab Operations); recurred 2026-12-05 for `claude-fable-5-2` (floor
2.1.290, proxy advertised 2.1.280; resolved with 2.1.332).

### Proxy Returning 429 (OAuth Mode)

In OAuth mode, the proxy attempts failover to the next available account when the current account's quota is exhausted (429 with quota message). If the last selected account returns a quota 429, that upstream response can pass through to the client. If no account can be selected because the pool is empty, cooling down, disabled, or missing credentials, the proxy returns 503 Service Unavailable.

Check pool status via the health endpoint or admin API to see which accounts are cooling down and when they will become available again. Default cooldown is 2 hours (configurable via `cooldown_secs`).

### Pool Exhausted (OAuth Mode)

When all accounts are unavailable because they are in `cooling_down` or `disabled` state, or because the pool is empty, the proxy returns 503 Service Unavailable before forwarding the request. To resolve:

- Wait for cooldown timers to expire (check `cooldown_remaining_secs` in pool health)
- Add accounts through the [PKCE admin flow](./accounts.md#adding-an-account-pkce-flow)
- For disabled accounts, add a fresh PKCE grant, confirm it is available, then remove the disabled account by its exact ID

The client-visible error embeds the pool summary, which tells you which case you are in:

```text
503 {"error":{"message":"provider error: pool exhausted: {\"error\":{\"message\":\"All accounts exhausted\",
\"pool\":{\"accounts_available\":0,\"accounts_cooling_down\":0,\"accounts_disabled\":1,\"accounts_total\":1},
\"type\":\"pool_exhausted\"}}","request_id":"req_…","type":"proxy_error"}}
```

`accounts_disabled ≥ 1` means a refresh token was rejected. Confirm and date it from the pod logs:

```bash
kubectl -n anthropic-oauth-proxy logs deploy/anthropic-oauth-proxy --since=720h \
  | grep -E 'refresh.*rejected|refresh succeeded' | sed -n '1p;$p'
```

Date the first rejection **per account**, including `inline refresh rejected (permanent), disabling account` and `refresh token rejected, disabling account`. The last successful refresh before rejection dates when that grant was last known good. One disabled account is not necessarily a total outage: complete pool unavailability begins when the final usable account is lost. The filtered first/last lines above are only a starting point; inspect account IDs and timestamps in the preserved logs.

In the rejection's log line, `reason: expired` suggests server-side expiry; `reason: not found or invalid` suggests rotation or revocation. Those are inferences from error text, not confirmed vendor causes. Builds before [PR #223](https://github.com/basher83/tailnet-microservices/pull/223) log Anthropic's own text instead (`Refresh token expired`, `Refresh token not found or invalid`). The September 2026 keychain and PKCE grants both reported expiry at ~28–29.5 days, so plan re-auth around 30 days regardless of lineage. Use [PKCE re-auth](./accounts.md#refresh-token-lifetime-and-re-auth), then remove the disabled grant. `/health` still returns HTTP 200 when its body `status`/`pool.status` is `unhealthy`; a liveness-only check will not catch this.

### High Latency

Check `proxy_request_duration_seconds` histogram percentiles. Latency is dominated by upstream response time. The proxy adds negligible overhead (header injection, hop-by-hop stripping, JSON body modification in OAuth mode).

If latency correlates with high concurrency, check if `max_connections` (default: 1000) is being hit. The concurrency limiter queues excess requests rather than rejecting them, which manifests as increased latency rather than errors. Health and metrics endpoints are outside the concurrency limit and remain responsive regardless of proxy load.


## Known Issues

### PKCE Web Flow Failed on Request Shape, Not Policy (fixed 2026-08-26)

**History.** First seen ~2026-02-12: consent page rendered, clicking Authorize failed with `POST /v1/oauth/{session_id}/authorize → 400 "Invalid request format"`. The 2026-02-17 "Q13-gate" investigation (`52a8fee`, `d01eb8a`) aligned client id, redirect URI, scopes (adding `user:mcp_servers`) and S256 to CC CLI v2.1.44, saw the same failure, and recorded it as "Anthropic server-side enforcement blocking third-party OAuth consumers". That conclusion stood, untested, until 2026-08-26.

**Retest 2026-08-26 (bisected by hand-built authorize URLs on one live `init-oauth` challenge):**

| Variant | Delta from proxy's URL | Result |
|---|---|---|
| proxy as-is | — | fails **on page load**: "Authorization failed / Invalid request format" |
| A | `+ code=true` | consent renders → Authorize → "Invalid request format" |
| B | A + pi's 6 scopes | same as A |
| C | B + `redirect_uri=http://localhost:53692/callback` (pi's exact shape) | same as A |
| **D** | C + `state` = 43-char random base64url (instead of `claude-max-<ts>`) | **Authorize succeeds**, redirects to callback with `code=…&state=…` |

C and D differ only in `state`, so the Authorize POST rejection is isolated to the `state` format. The redirect URI is *not* gated: A/B (our `https://platform.claude.com/oauth/code/callback`) rendered consent identically to localhost, so the manual-paste flow can stay.

A **third** bug surfaced once the authorize step passed: the token endpoint answered `400 invalid_request: Invalid 'code_verifier'`. The proxy generated a 128-byte (171-char) verifier; RFC 7636 §4.1 caps it at 128 chars. 32 bytes (43 chars, what Claude Code and pi send) is accepted.

**Fixed 2026-08-26** in `b883966` (`code=true`, random 43-char `state`, PKCE map keyed by state, `state` echoed to the token endpoint) and the follow-up verifier-length commit. **Verified end to end** against a locally run build with an empty pool: `init-oauth` → browser Authorize → `complete-oauth` → `{"status":"added"}` → pool `healthy` → live `/v1/messages` → `ok`. Deployed as `sha-3b30262` (ArgoCD manual sync of `73b5615`) and used the same day to provision `claude-max-1787733199` on the live proxy; see [Accounts → Current Pool Composition](./accounts.md#current-pool-composition-2026-10-04). The change: in `crates/anthropic-auth` / `services/oauth-proxy/src/admin.rs`, (1) `code=true` on the authorize URL; (2) `state` = 32 random bytes base64url, the in-memory PKCE entry keyed by it and returned alongside `account_id` so `complete-oauth` can look it up from the pasted `code#state`; (3) verifier shortened to 32 bytes. Reference: `earendil-works/pi` `packages/ai/src/auth/oauth/anthropic.ts:248-252` and `pkce.ts`.

**Why this matters beyond convenience:** a PKCE-provisioned account owns its own refresh-token lineage. The keychain-extraction path shares one lineage with the local Claude Code login, creating a risk of competing refreshes. It does not explain every expiry: the independently provisioned PKCE account also reported `Refresh token expired` after ~29.5 days in September 2026 (see [Accounts](./accounts.md#refresh-token-lifetime-and-re-auth)).

Policy note: Anthropic's current terms (https://code.claude.com/docs/en/legal-and-compliance) still say OAuth is for "ordinary use of Claude Code and other native Anthropic applications" and that developers "may not collect, store, or intermediate Claude.ai credentials." The flow working is a technical fact, not a policy clearance.

### Disabled Accounts Never Auto-Recover

Once an account is `disabled` (permanent refresh failure: `invalid_grant` / 401 / 403), nothing in the proxy recovers it. A pod restart with the same credential file sets it back to `available`, but the same grant is rejected and the account is disabled again on its next refresh attempt. A successful refresh of another account does not re-enable it. An upstream 401/403 on an inference request also disables the account (`account disabled (permanent error)`) without touching the refresh token, and that grant may still refresh after a restart. The exception is a request whose token was replaced, or was being replaced, by a refresh in the meantime: the client still gets the 401/403, but that rejection does not disable the account, and the log says so (see the log lines in [Monitoring](./monitoring.md#token-refresh-troubleshooting)). Check which disabling log line names the account before you conclude the grant is dead. For a refresh rejection, recovery requires human re-auth: add a fresh grant through [PKCE](./accounts.md#adding-an-account-pkce-flow), confirm availability, then remove the disabled grant. September observations put both PKCE and keychain expiry near 30 days; a single-account pool loses availability at expiry. Plan browser re-auth ahead of that window and wire the proposed `accounts_disabled` alert in [Monitoring](./monitoring.md#key-alerts); service metrics were not scraped during the October 4 investigation.

### Background Refresh Keeps Retrying Disabled Accounts

Fixed in [PR #86](https://github.com/basher83/tailnet-microservices/pull/86) for [issue #85](https://github.com/basher83/tailnet-microservices/issues/85) (December 2026). Before the fix, `refresh_cycle` in `crates/anthropic-pool/src/refresh.rs` iterated `pool.account_ids()` without filtering on status. A `disabled` account past the refresh threshold was re-sent to Anthropic's token endpoint every cycle (default 5 minutes). Each attempt logged `WARN refresh token rejected, disabling account` and incremented `pool_token_refreshes_total{result="failure"}`. Observed 2026-08-01 → 2026-08-26 (one WARN every 5 min for 25 days) and again from 2026-12-06T14:13Z (111 WARNs and a failure counter of 92+ on a single-account pool).

The background task now skips `disabled` accounts; `cooling_down` accounts are still refreshed. After the fix, background refresh attempts stop while the account remains `disabled`. The counts before that vary. If an inline refresh in `Pool::select` sees the rejection first, it logs `inline refresh rejected (permanent), disabling account` and disables the account without incrementing `pool_token_refreshes_total`. The background task then skips it, so there is no background rejection WARN or failure increment. The exception is a background cycle that had already checked the account's status when the inline path disabled it: it can still try once, log the rejection WARN and increment the counter. Earlier transient background failures (`background refresh failed (transient)`) each add a failure increment before the account is disabled. A pod restart resets every account to `available`, so a dead grant is retried and disabled again after each restart. On builds that predate the fix, the WARN repeats; use the *first* occurrence as the onset, not the latest. Either way, the grant is dead when a `result="failure"` counter that has stopped climbing and an `invalid_grant` rejection carry the same `account_id` and line up in time. A flat counter on one account next to another account's `invalid_grant` does not show that the first account's grant is dead. For a dead grant, [re-auth](./accounts.md#refresh-token-lifetime-and-re-auth) that account.

### Credential File Missing `type` Field

The credential file requires a `type` field (value: `"oauth"`) on every credential entry. Omitting it causes a fatal parse error on startup (`missing field 'type'`), putting the pod into CrashLoopBackOff. If this happens, the PVC retains the bad file across restarts.

Recovery: scale the deployment to 0 (disable ArgoCD auto-sync first if enabled), run a temporary pod mounting the PVC, fix the file, then restore. See the field reference in `specs/anthropic-oauth-gateway.md` for the required format.
