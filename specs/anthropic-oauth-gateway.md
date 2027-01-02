---
status: Active
created: 2026-02-08
---

# Spec: Anthropic OAuth Gateway

**Status:** Implemented; runtime PKCE provisioning fixed 2026-08-26 (three request-shape bugs: `code=true`, `state` format, verifier length) deployed as `sha-3b30262`, and used on the live proxy. See docs/runbook/troubleshooting.md
**Created:** 2026-02-09
**Author:** Brent + Cowork
**Supersedes:** `oauth-proxy.md` (header injector → full OAuth gateway)

---

## Overview

Evolve the anthropic-oauth-proxy from a static header injector into a full OAuth 2.0 gateway with subscription pooling. The proxy supports a backward-compatible passthrough mode, but the committed Kubernetes config currently runs OAuth mode. In OAuth mode the gateway manages its own credentials, refreshes access tokens, selects accounts from a round-robin pool, fails over on quota exhaustion, and injects the full Anthropic header contract.

Clients on the tailnet send unauthenticated requests. The gateway handles everything.

**Pins:**

| Reference | What it provides |
|-----------|-----------------|
| Loom `specs/claude-subscription-auth.md` | OAuth 2.0 PKCE flow, token exchange/refresh, credential storage, header contract |
| Loom `specs/anthropic-oauth-pool.md` | Subscription pooling, round-robin failover, quota detection, health reporting |
| Loom `specs/anthropic-max-pool-management.md` | Admin API patterns, proactive token refresh, account lifecycle |
| Aperture by Tailscale | Multi-provider gateway architecture, Tailscale identity, model-based routing |

**Design Principles (carried forward):**

| Principle | Implementation |
|-----------|----------------|
| Single responsibility | One binary, one provider (Anthropic) |
| Provider trait | Multi-provider interface designed in, only Anthropic implemented |
| Tailnet-native | MagicDNS identity via Tailscale Operator |
| Pure state machines | Auth state, pool state, service lifecycle — all explicit |
| Zero client credentials | Clients send bare requests; gateway injects everything |

---

## Architecture

```text
┌──────────────────────────────────────────────────────────────────────────┐
│                              Tailnet                                      │
│                                                                           │
│  ┌──────────┐     ┌──────────────┐     ┌──────────────────────────────┐  │
│  │ Aperture │────►│  Tailscale   │────►│  anthropic-oauth-proxy       │  │
│  │ (http://ai/)   │  Operator    │     │                              │  │
│  └──────────┘     │  Ingress     │     │  ┌────────────────────────┐  │  │
│                   └──────────────┘     │  │     OAuth Pool         │  │  │
│  ┌──────────┐                          │  │  ┌──────┐ ┌──────┐    │  │  │
│  │ForgeFlare│─────────────────────────►│  │  │ Max1 │ │ Max2 │... │  │  │
│  └──────────┘                          │  │  │  ✓   │ │  ⏳  │    │  │  │
│                                        │  │  └──────┘ └──────┘    │  │  │
│  ┌──────────┐                          │  └───────────┬────────────┘  │  │
│  │ Claude   │─────────────────────────►│              │               │  │
│  │ Code     │                          │              ▼               │  │
│  └──────────┘                          │  ┌────────────────────────┐  │  │
│                                        │  │  Header Injection      │  │  │
│                                        │  │  + System Prompt Gate  │  │  │
│                                        │  │  + Token Refresh       │  │  │
│                                        │  └───────────┬────────────┘  │  │
│                                        └──────────────┼───────────────┘  │
│                                                       │                  │
│                                                       ▼                  │
│                                              api.anthropic.com           │
└──────────────────────────────────────────────────────────────────────────┘
```

MagicDNS hostname remains `anthropic-oauth-proxy`. Same Tailscale Ingress, same K8s footprint. Binary name unchanged. The upgrade is internal.

---

## Auth Modes

The gateway supports two mutually exclusive auth modes, determined at startup:

| Mode | Source | Behavior |
|------|--------|----------|
| **Passthrough** (current) | `[headers]` config with no `[oauth]` section | Inject static headers, pass through client Authorization. Backward compatible. |
| **OAuth Pool** | `[oauth]` section present | Manage credentials, inject Bearer token + full header contract. Client Authorization ignored. |

This preserves backward compatibility. Existing deployments with `[[headers]]` config continue to work. Adding an `[oauth]` section activates the new behavior.

---

## Multi-Provider Interface

The gateway is Anthropic-only but the provider abstraction is designed for future extension.

### Provider Trait

```rust
use std::future::Future;
use std::pin::Pin;

/// Trait for LLM provider authentication and request preparation.
/// Anthropic is the only implementation. Designed for future providers
/// (OpenAI, Google) without breaking changes.
pub trait Provider: Send + Sync {
    /// Provider identifier (e.g., "anthropic")
    fn id(&self) -> &str;

    /// Whether this provider needs to inspect/modify the request body.
    fn needs_body(&self) -> bool;

    /// Prepare an outbound request: inject auth headers, modify body if needed.
    /// Returns the account ID used for this request, or None for passthrough.
    fn prepare_request<'a>(
        &'a self,
        headers: &'a mut reqwest::header::HeaderMap,
        body: &'a mut serde_json::Value,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>>> + Send + 'a>>;

    /// Classify an upstream error for failover decisions.
    fn classify_error(&self, status: u16, body: &str) -> ErrorClassification;

    /// Report an error back to the provider (e.g., mark account as cooling).
    /// `sent_headers` show which credential the failed request carried.
    fn report_error<'a>(
        &'a self,
        account_id: &'a str,
        sent_headers: &'a reqwest::header::HeaderMap,
        classification: ErrorClassification,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

    /// Health status for the /health endpoint.
    fn health(&self) -> Pin<Box<dyn Future<Output = ProviderHealth> + Send + '_>>;
}
```

### Error Classification

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorClassification {
    /// Transient error, retry on same account (via existing retry loop)
    Transient,
    /// Quota exhausted, failover to next account in pool
    QuotaExceeded,
    /// Permanent error (bad credentials), disable account
    Permanent,
}
```

---

## OAuth Implementation

### Constants

```rust
/// Anthropic's public OAuth client ID (same as Claude CLI)
pub const ANTHROPIC_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";

/// OAuth redirect URI (Anthropic's hosted callback page)
pub const REDIRECT_URI: &str = "https://platform.claude.com/oauth/code/callback";

/// Token endpoint for code exchange and token refresh
pub const TOKEN_ENDPOINT: &str = "https://platform.claude.com/v1/oauth/token";

/// Authorization endpoint (Pro/Max subscriptions)
pub const AUTHORIZE_ENDPOINT: &str = "https://claude.ai/oauth/authorize";

/// OAuth scopes required for inference access.
/// `user:sessions:claude_code` is required for Sonnet/Opus access.
/// `user:mcp_servers` is required by the authorization grant.
/// Note: org:create_api_key is NOT included — that's for Console OAuth (API key creation),
/// which is out of scope. This gateway only does Max (claude.ai) authorization.
pub const SCOPES: &str =
    "user:profile user:inference user:sessions:claude_code user:mcp_servers";

/// Required system prompt prefix for Claude Code credential compatibility
pub const REQUIRED_SYSTEM_PROMPT_PREFIX: &str =
    "You are Claude Code, Anthropic's official CLI for Claude.";
```

### PKCE Flow

Standard OAuth 2.0 with PKCE (RFC 7636). No client secret (public client).

```text
Admin CLI                    Gateway                     claude.ai
    │                           │                            │
    │  add-account              │                            │
    ├──────────────────────────►│                            │
    │                           │  Generate PKCE pair        │
    │                           │  (verifier + S256 challenge)
    │  authorization_url        │                            │
    │◄──────────────────────────┤                            │
    │                           │                            │
    │  Open browser ───────────────────────────────────────►│
    │                           │                            │
    │  User authorizes          │                            │
    │◄──────────────────────────────────────────────────────┤
    │                           │                            │
    │  Paste code#{state}       │                            │
    ├──────────────────────────►│                            │
    │                           │  POST /v1/oauth/token      │
    │                           ├───────────────────────────►│
    │                           │  {access, refresh, expires}│
    │                           │◄───────────────────────────┤
    │                           │                            │
    │                           │  Store credentials         │
    │                           │  Add to pool (hot-reload)  │
    │  Account added            │                            │
    │◄──────────────────────────┤                            │
```

### Credential Storage

JSON file on disk, keyed by account ID. Mounted as a PersistentVolume in K8s.

#### Field Reference

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `type` | string | yes | Always `"oauth"`. Discriminator for future credential types. Deserialized via `#[serde(rename = "type")]`. |
| `refresh` | string | yes | Refresh token for obtaining new access tokens. Prefix: `sk-ant-ort*`. Used by background refresh and request-time refresh. |
| `access` | string | yes | Current Bearer token for API calls. Prefix: `sk-ant-oat*`. Injected as `Authorization: Bearer {access}`. |
| `expires` | u64 | yes | Absolute expiration as unix timestamp in **milliseconds**. Computed from `TokenResponse.expires_in` (seconds delta) + current time at storage. |

The account ID key (e.g., `claude-max-1739059200`) is an opaque string. The admin API generates IDs in the format `claude-max-{unix_timestamp}`. Manually created entries can use any unique string.

#### Example `credentials.json`

```json
{
  "claude-max-1739059200": {
    "type": "oauth",
    "refresh": "sk-ant-ort01-example...",
    "access": "sk-ant-oat01-example...",
    "expires": 1739073600000
  },
  "claude-max-1739145600": {
    "type": "oauth",
    "refresh": "sk-ant-ort01-example...",
    "access": "sk-ant-oat01-example...",
    "expires": 1739160000000
  }
}
```

File permissions: `0600`, owned by container UID 1000 (non-root). Never exposed via API. Health endpoint shows account IDs and status only.

Missing or empty file (`{}`) is a valid cold start — the pool reports `unhealthy` until accounts are added. Omitting the `type` field causes a fatal parse error on startup.

**Atomic writes:** Credential file updates use write-to-temp + atomic rename to prevent corruption on crash mid-write, and sync the file and its directory so that a reported save is on disk. All writes acquire an in-memory `Mutex` to prevent concurrent modification from request-time refresh and background refresh tasks.

**Cold start:** If credential file does not exist, create it as `{}`. Pool starts with zero accounts, health reports `unhealthy` with `accounts_total: 0`. First request returns 503 until an account is added via admin API.

---

## Subscription Pool

### Account State Machine

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    /// Ready to serve requests
    Available,
    /// Hit 5-hour quota, cooling down
    CoolingDown { until: Instant },
    /// Permanently failed (invalid credentials, revoked token)
    Disabled,
}
```

### State Transitions

| Current | Trigger | New State | Action |
|---------|---------|-----------|--------|
| `Available` | Request succeeds | `Available` | None |
| `Available` | 429 + quota message | `CoolingDown` | Log, failover to next |
| `Available` | 401/403 on the account's current token | `Disabled` | Log error, return upstream error immediately |
| `Available` | 401/403 on a token that a refresh has replaced, or is replacing | `Available` | Log, return upstream error immediately; requests use the new token once it is stored |
| `Available` | Transient error | `Available` | Retry (existing retry loop) |
| `CoolingDown` | Cooldown expired | `Available` | Log recovery |
| `CoolingDown` | Token refresh permanently rejected | `Disabled` | Log error |
| `CoolingDown` | Token refresh fails transiently | `CoolingDown` | Log warning, retry next cycle |
| `Disabled` | Admin removes | (removed) | Persist credential file |
| `Disabled` | Pool `add_account` with the same ID, or process restart | `Available` | Background refresh resumes |

State transitions apply uniformly: a *permanent* token-refresh rejection — HTTP 401/403, or an OAuth `invalid_grant` (which Anthropic returns as HTTP **400**) — transitions the account to `Disabled` regardless of previous state, from both the request-time (inline) and background refresh paths. A *transient* refresh failure (network error, 5xx, 429) does **not** disable the account: the inline path skips it for that selection and the background task leaves it unchanged, so it is retried on the next request or refresh cycle.

### Account Selection (Round-Robin)

1. Start from `next_index`
2. Scan N accounts for `Available` status
3. Check `CoolingDown` accounts — if cooldown expired, transition to `Available`
4. Select first `Available`, advance `next_index`
5. If none available → 503 Service Unavailable:
```json
{
  "error": {
    "type": "pool_exhausted",
    "message": "All accounts exhausted",
    "pool": {
      "accounts_total": 2,
      "accounts_available": 0,
      "accounts_cooling_down": 2,
      "accounts_disabled": 0
    }
  }
}
```

### Quota Detection

Not all 429s are quota exhaustion. The classifier inspects the error message body:

| HTTP Status | Message Pattern | Classification |
|-------------|----------------|----------------|
| 429 | Contains "5-hour", "5 hour", "rolling window", "usage limit for your plan", "subscription usage limit" | `QuotaExceeded` |
| 429 | Other rate limit messages | `Transient` |
| 401, 403 | Any | `Permanent` |
| 408, 500, 502, 503, 504 | Any | `Transient` |

If the error body cannot be read, the client gets a proxy-generated 502 instead of the upstream status. A 401 or 403 is still a rejection, so it disables the account under the same conditions as one with a readable body. A 429 leaves it available, because the quota message is unknown.

### Cooldown

Default: 2 hours (configurable via `cooldown_secs`). Conservative — the actual 5-hour window is rolling, so 2h is a safe recovery margin.

---

## Request Pipeline

The gateway modifies both headers and body before forwarding.

In both modes, hop-by-hop headers are removed from requests and responses: the fixed list in `proxy.rs`, plus any header the sender names in `Connection` (RFC 9110 section 7.6.1). Request headers are removed before the provider injects its own, so a client can't use `Connection` to drop an injected header.

### Header Injection (OAuth Mode)

| Header | Value | Notes |
|--------|-------|-------|
| `Authorization` | `Bearer {access_token}` | From selected pool account. Client-provided `Authorization` and `x-api-key` are **ignored** (both stripped before injection). |
| `anthropic-beta` | The 10 flags in `REQUIRED_BETA_FLAGS` (`provider_impl.rs`), starting `oauth-2025-04-20,interleaved-thinking-2025-05-14,context-management-2025-06-27,claude-code-20250219,…` | Must include `oauth-2025-04-20`. Mirrors Claude Code's beta set; see `docs/audits/anthropic-beta-flags.md` |
| `anthropic-dangerous-direct-browser-access` | `true` | Required for OAuth |
| `user-agent` | `claude-cli/2.1.332 (external, sdk-cli)` | Captured from Claude CLI traffic; the server enforces per-model Claude Code minimum versions on this header. See `docs/audits/header-provenance.md` |
| `anthropic-version` | `2023-06-01` | API version |
| `x-app` | `cli` | Sent by genuine Claude Code on every `/v1/messages` request. See `docs/audits/header-provenance.md` |
| `x-anthropic-billing-header` | *(not sent; stripped if client-supplied)* | Injected May–September 2026 as an attribution marker. Retired 2026-09-23: genuine Claude Code never sends it as a header (2.1.280 sends the string as the first `system` block), and a present/absent A/B returned 200 both ways. See `docs/audits/header-provenance.md`. |

Client-provided `anthropic-beta` values are merged (deduplicated) with the required set. No billing attribution is sent: the server does not use it for the per-model Claude Code version floor (that is `user-agent`), genuine Claude Code 2.1.280 sends the attribution as the first `system` block rather than a header with conversation-derived digests the proxy does not mirror, and the pre-specified present/absent A/B returned 200 both ways. Decision and evidence: Lab Operations `incidents/2026/INC-2026-001/references/D003-attribution-decision.md` (2026-09-23).

### System Prompt Prefix Injection

OAuth mode injects the required system prompt prefix for all models, including Haiku. Earlier versions treated Haiku as exempt, but current code applies the prefix consistently to avoid credential-validation edge cases. At least one `system` text block must start with the exact phrase; it need not be the first block:

```text
You are Claude Code, Anthropic's official CLI for Claude.
```

The gateway inspects the request body:

| Condition | Action |
|-----------|--------|
| No `model` field | Skip body modification |
| No `system` field | Create `system` as an array with a prefix text block |
| String `system` with prefix | Convert to a one-block array preserving content |
| String `system` without prefix | Convert to an array and prepend the prefix block |
| Array `system` with a prefixed text block | No modification |
| Array `system` without a prefixed text block | Prepend a prefix text block and preserve existing blocks |
| Other `system` shape | Leave unchanged |

The array rule accepts the prefix in any text block. That fits genuine Claude Code 2.1.280, whose first `system` block was captured as its attribution string, not the prefix (see `docs/audits/header-provenance.md`). The capture notes do not record the later blocks, and no live request has tested whether Anthropic accepts the prefix outside the first block ([#208](https://github.com/basher83/tailnet-microservices/issues/208)).

```rust
fn inject_system_prompt(body: &mut serde_json::Value) {
    if body.get("model").and_then(|m| m.as_str()).is_none() {
        return;
    }

    let prefix = REQUIRED_SYSTEM_PROMPT_PREFIX;

    match body.get("system") {
        None => {
            body["system"] = serde_json::json!([
                { "type": "text", "text": prefix }
            ]);
        }
        Some(existing) if existing.is_string() => {
            let existing_str = existing.as_str().unwrap();
            if existing_str.starts_with(prefix) {
                body["system"] = serde_json::json!([
                    { "type": "text", "text": existing_str }
                ]);
            } else {
                body["system"] = serde_json::json!([
                    { "type": "text", "text": prefix },
                    { "type": "text", "text": existing_str }
                ]);
            }
        }
        Some(existing) if existing.is_array() => {
            let arr = existing.as_array().unwrap();
            let has_prefix = arr.iter().any(|block| {
                block.get("type").and_then(|t| t.as_str()) == Some("text")
                    && block
                        .get("text")
                        .and_then(|t| t.as_str())
                        .is_some_and(|t| t.starts_with(prefix))
            });
            if !has_prefix {
                let mut next = vec![serde_json::json!({ "type": "text", "text": prefix })];
                next.extend(arr.iter().cloned());
                body["system"] = serde_json::Value::Array(next);
            }
        }
        _ => {}
    }
}
```

After prefix injection, the gateway removes Pi's local documentation-routing hint (`Pi documentation (read only when…`) from string and text-block `system` content, because Anthropic's Max-plan classifier treats it as extra-usage traffic. See `docs/runbook/clients.md` for the supported prompt shapes and regression tests.

### Model Extraction

The gateway checks for a string `model` field before modifying the body. If the model is missing or not a string, system prompt injection is skipped because the request does not match the expected Anthropic messages shape.

```rust
fn extract_model(body: &serde_json::Value) -> Option<&str> {
    body.get("model").and_then(|v| v.as_str())
}
```

### Body Handling Path

The current proxy forwards request bodies as opaque bytes. OAuth mode requires body modification (system prompt injection), which means `bytes → serde_json::Value → modify → serialize → forward`. This is the riskiest refactor — it touches the hot path and introduces a JSON round-trip that could alter field ordering, whitespace, or unicode escapes.

| Mode | Body Path | Cost |
|------|-----------|------|
| Passthrough | Opaque bytes forwarded unchanged | Zero overhead (existing behavior) |
| OAuth (body present, or non-`GET`/`HEAD`) | Deserialize → modify → serialize | JSON round-trip on every request |
| OAuth (empty-body `GET` / `HEAD`) | Skip JSON parse → inject OAuth headers → forward 0-byte body | Zero JSON overhead |

Design choice: **deserialize in OAuth mode whenever a body is present or expected, and skip JSON parsing only for empty-body `GET` and `HEAD` requests.** The latency of an Anthropic API call (seconds) dwarfs JSON serde time (microseconds), while bodyless `GET` and `HEAD` requests (such as `GET /v1/models` for client model discovery) still run OAuth account selection, header injection, and quota failover without failing JSON deserialization or emitting a `"null"` body. Non-empty `GET`/`HEAD` bodies still parse as JSON, and empty bodies on `POST`/`PUT`/`PATCH`/`DELETE` still fail locally with `400 Bad Request` (`Invalid JSON body`) before touching the pool.

The `Provider` trait receives `&mut serde_json::Value` (passing `serde_json::Value::Null` when no body was parsed) so providers that don't need body modification (future OpenAI provider) can simply no-op. The deserialization happens once in `proxy.rs` before calling `provider.prepare_request()`, only when the provider is in OAuth mode and the request is not an empty-body `GET`/`HEAD`.

---

## Token Refresh

### Auto-Refresh on Request

Before each proxied request, the gateway checks the selected account's token expiration:

| Condition | Action |
|-----------|--------|
| Token valid (>60s remaining) | Use current access token |
| Token expiring (<60s) or expired | Refresh via `POST /v1/oauth/token` with `grant_type=refresh_token` |
| Refresh succeeds | Update in-memory + persist to credential file |
| Refresh permanently rejected (`invalid_grant` / 401 / 403) | Mark account `Disabled`, failover to next |
| Refresh fails transiently (network / 5xx / 429) | Leave account `Available`, skip this selection, failover to next |

### One Refresh at a Time

A refresh token works once: the token endpoint issues a new one with every successful refresh. The proxy treats a rejected refresh token as a dead grant and disables the account, so sending one that was already used takes a healthy account out of the pool. Requests and the background task share one refresh path, `Pool::refresh_if_expiring`:

- One refresh runs per account at a time. A caller that waited reads the stored token again before deciding to refresh.
- If the refresh it waited for failed, the waiting caller fails too, without its own attempt.
- The refresh runs in its own task, so a client that disconnects does not stop the new tokens from being stored.
- A caller waits up to 30 seconds and then treats the refresh as a transient failure. The refresh itself keeps waiting for an answer for 120 seconds, and no other refresh of that account starts until it ends.

The account can still be lost if the endpoint uses up the refresh token and the new one never reaches the credential file. That happens when the answer is lost or takes over 120 seconds, when the process exits during a refresh, or when the file write fails and the process restarts before a later write succeeds. Each background cycle retries a failed write and counts it in `pool_credential_save_failures_total`.

### Proactive Background Refresh

A background tokio task runs independently of request flow:

| Parameter | Default | Config Key |
|-----------|---------|------------|
| Check interval | 5 minutes | `refresh_interval_secs` |
| Refresh threshold | 15 minutes | `refresh_threshold_secs` |

The task iterates all `Available` and `CoolingDown` accounts, refreshing any token expiring within the threshold. `Disabled` accounts are skipped: their refresh token is known to be dead, so retrying would only repeat the vendor call, the WARN, and the failure metric every cycle. `CoolingDown` accounts are still refreshed so they hold a valid token when the cooldown expires. PKCE re-auth adds a *new* `Available` account (fresh `claude-max-<timestamp>` ID); the old `Disabled` account stays skipped until removed. Background attempts stop while an account remains `Disabled`. A restart resets every account to `Available`, so a dead grant is retried and disabled again after each restart. This prevents mid-request refresh latency under normal operation. A permanent rejection (`invalid_grant` / 401 / 403) marks the account `Disabled`; a transient failure leaves the account unchanged and is retried on the next cycle, so a temporary token-endpoint outage never disables an otherwise-valid account.

---

## Configuration

### File Format (TOML)

```toml
# anthropic-oauth-proxy.toml

[proxy]
listen_addr = "0.0.0.0:8080"
upstream_url = "https://api.anthropic.com"
timeout_secs = 180
max_connections = 1000

# OAuth pool configuration (presence activates OAuth mode)
[oauth]
credential_file = "/data/credentials.json"
cooldown_secs = 7200          # 2 hours
refresh_interval_secs = 300   # 5 minutes
refresh_threshold_secs = 900  # 15 minutes

# Static accounts to load from credential file at startup
# New accounts can be added at runtime via admin API
providers = ["claude-max-1", "claude-max-2"]

# Admin API (for account management)
[admin]
enabled = true
listen_addr = "0.0.0.0:9090"  # Separate port, not exposed via Ingress
```

When `[oauth]` is absent, the gateway falls back to passthrough mode using `[[headers]]` (backward compatible with current config). If both `[oauth]` and `[[headers]]` are present, `[oauth]` takes precedence and `[[headers]]` is ignored.

### Environment Variables

| Variable | Description |
|----------|-------------|
| `CONFIG_PATH` | Config file path (existing) |
| `LOG_LEVEL` | Logging verbosity (existing; falls back to `RUST_LOG`, then `info`) |
| `CREDENTIAL_FILE` | Override credential file path |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Enables OpenTelemetry trace export when set |

---

## Admin API

Separate listener on a non-Ingress port. Accessed via `kubectl port-forward` (authenticated by Kubernetes kubeconfig). Not exposed to the tailnet.

**Single-pod requirement:** PKCE state is in-memory. The gateway runs as a single-replica Deployment. Multi-pod is not supported for the admin API flow (init-oauth on pod A, complete-oauth on pod B would fail). This is acceptable — account management is a rare admin operation, not a hot path.

### Endpoints

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/admin/accounts` | List accounts with status |
| `POST` | `/admin/accounts/init-oauth` | Start OAuth PKCE flow, returns authorization URL |
| `POST` | `/admin/accounts/complete-oauth` | Complete OAuth flow with authorization code |
| `DELETE` | `/admin/accounts/{id}` | Remove account from pool |
| `GET` | `/admin/pool` | Pool status summary |

### Account ID Generation

New accounts are assigned IDs in the format `claude-max-{unix_timestamp}` (e.g., `claude-max-1739059200`). Must be unique within the credential file.

### PKCE State Storage

Between `init-oauth` and `complete-oauth`, the gateway stores PKCE verifiers in an in-memory `HashMap<String, PkceState>` keyed by account ID. Entries expire after 10 minutes. No persistence needed — if the gateway restarts mid-flow, the admin simply re-initiates.

```rust
struct PkceState {
    verifier: String,
    created_at: Instant,
}
```

### Init OAuth Response

```json
{
  "authorization_url": "https://claude.ai/oauth/authorize?client_id=...&code_challenge=...&state=...",
  "account_id": "claude-max-1739059200",
  "instructions": "Open the URL in a browser, authorize, then paste the code to complete-oauth"
}
```

### Complete OAuth Request

```json
{
  "account_id": "claude-max-1739059200",
  "code": "{authorization_code}#{state}"
}
```

---

## Health Endpoint (Upgraded)

The existing `/health` endpoint expands to include pool status:

### Passthrough Mode (backward compatible)

```json
{
  "status": "healthy",
  "mode": "passthrough",
  "uptime_seconds": 3600,
  "requests_served": 12345,
  "errors_total": 0
}
```

### OAuth Pool Mode

```json
{
  "status": "degraded",
  "mode": "anthropic",
  "uptime_seconds": 3600,
  "requests_served": 12345,
  "errors_total": 0,
  "pool": {
    "status": "degraded",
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

### Health Status Mapping

| Pool State | Status |
|------------|--------|
| All available | `healthy` |
| ≥1 available, some cooling/disabled | `degraded` |
| All cooling or disabled | `unhealthy` (still returns 200 — Kubernetes probes check JSON) |

---

## Metrics (Extended)

Existing metrics are preserved. New metrics for OAuth:

| Metric | Type | Labels |
|--------|------|--------|
| `proxy_requests_total` | Counter | `status`, `method` (existing) |
| `proxy_request_duration_seconds` | Histogram | `status` (existing) |
| `proxy_upstream_errors_total` | Counter | `error_type` (existing) |
| `proxy_build_info` | Gauge | `version` (always 1) |
| `proxy_sse_uninspected_total` | Counter | none |
| `pool_account_status` | Gauge | `account_id`, `status` |
| `pool_failovers_total` | Counter | `from_account`, `reason` |
| `pool_token_refreshes_total` | Counter | `account_id`, `result` |
| `pool_credential_save_failures_total` | Counter | none |
| `pool_quota_exhaustions_total` | Counter | `account_id` |

---

## Project Structure

```text
crates/
  common/               # Shared configuration/error support
  provider/             # Provider trait, ErrorClassification, PassthroughProvider
  anthropic-auth/       # OAuth PKCE, token exchange/refresh, credential storage
  anthropic-pool/       # Subscription pool, round-robin, quota detection, cooldown, background refresh
services/
  oauth-proxy/
    src/
      main.rs           # Process assembly and listener startup
      config.rs         # Config loading, [oauth]/[admin] sections, mode detection
      service.rs        # Service lifecycle state machine
      proxy.rs          # Proxy transaction loop: provider.prepare_request(), retry, failover, streaming
      provider_impl.rs  # AnthropicOAuthProvider implementing Provider
      admin.rs          # Admin API routes
      metrics.rs        # Prometheus metrics
      telemetry.rs      # OpenTelemetry span export (see otel-trace-instrumentation.md)
      params.rs         # Content-free request-parameter span attributes
      sse_inspect.rs    # Content-free inspection of the head of SSE responses
    tests/              # INC-2026-001 request-mutation seam regression
```

Most service tests live in each module's `tests` submodule or a sibling `*_tests.rs` file.

See `specs/README.md` for the status of each spec.

### Crate Dependency Graph

```text
oauth-proxy (binary)
  ├── common
  ├── provider          (trait definition)
  ├── anthropic-auth    (PKCE, token refresh, credentials)
  └── anthropic-pool    (pool state, selection, failover)
        ├── anthropic-auth
        └── provider
```

---

## Deployment

The manifests in `k8s/` are assembled by `k8s/kustomization.yaml` and synced by ArgoCD. Operator procedures live in `docs/runbook/`.

### PersistentVolumeClaim

The credential file must survive pod restarts. `k8s/pvc.yaml` defines the PVC, which the Deployment mounts at `/data/`:

```yaml
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: anthropic-oauth-credentials
  namespace: anthropic-oauth-proxy
  labels:
    app: anthropic-oauth-proxy
spec:
  accessModes:
    - ReadWriteOnce
  resources:
    requests:
      storage: 1Mi
```

Because the volume is `ReadWriteOnce` and PKCE state is in memory, the Deployment runs one replica with the `Recreate` strategy.

### ConfigMap

Kustomize's `configMapGenerator` builds the `anthropic-oauth-proxy` ConfigMap from `k8s/config.toml`, which includes the `[oauth]` and `[admin]` sections. Removing `[oauth]` reverts to passthrough mode.

### Service (Admin)

`k8s/admin-service.yaml` defines the ClusterIP Service `anthropic-oauth-proxy-admin` on port 9090. It is not exposed through Ingress. Operators reach it with `kubectl port-forward` (see `docs/runbook/accounts.md`).

### Image

`k8s/kustomization.yaml` pins the image by tag and digest. CI rewrites that pin on `main` after a release image is published. The binary detects its mode from config. The Ingress and MagicDNS hostname are unchanged.

---

## Implementation Phases

### Phase 1: Provider Abstraction + Mode Detection

- [x] Create `crates/provider/` with `Provider` trait and `ErrorClassification`
- [x] Create `PassthroughProvider` implementing `Provider` trait (wraps current header injection logic)
- [x] Extend `config.rs` with `[oauth]` section parsing and mode detection
- [x] Refactor `proxy.rs` to call `provider.prepare_request()` instead of inline header injection
- [x] Body handling fork: passthrough = opaque bytes, oauth = deserialize (stubbed — passthrough provider uses opaque path)
- [x] All existing tests pass, behavior unchanged (passthrough provider reproduces current behavior exactly)

### Phase 2: OAuth Foundation

- [x] Create `crates/anthropic-auth/` with PKCE generation (verifier + S256 challenge)
- [x] Implement token exchange (`authorization_code` grant)
- [x] Implement token refresh (`refresh_token` grant)
- [x] Implement credential file storage (read/write JSON, 0600 permissions)
- [x] Unit tests for PKCE, exchange, refresh, storage

### Phase 3: Subscription Pool

- [x] Create `crates/anthropic-pool/` with `AccountStatus` state machine
- [x] Implement round-robin account selection
- [x] Implement quota detection (429 message parsing)
- [x] Implement cooldown management
- [x] Implement proactive background refresh task
- [x] Unit tests for selection, failover, cooldown transitions, quota detection

### Phase 4: Gateway Integration

- [x] Implement `AnthropicOAuthProvider` using pool + auth crates
- [x] Header injection: Bearer token, beta flags, User-Agent, dangerous-direct-browser-access, Anthropic version, current billing attribution marker
- [x] System prompt prefix injection (body modification for all models, including Haiku)
- [x] Model extraction from request body
- [x] Extend config.rs with `[oauth]` section parsing
- [x] Mode detection: passthrough vs OAuthPool config mode
- [x] Extend health endpoint with pool status
- [x] Add pool metrics
- [x] Integration tests with mock Anthropic API

### Phase 5: Admin API

- [x] Implement admin router on separate port
- [x] `GET /admin/accounts` — list with pool status
- [x] `POST /admin/accounts/init-oauth` — generate PKCE, return authorization URL
- [x] `POST /admin/accounts/complete-oauth` — exchange code, store credentials, add to pool
- [x] `DELETE /admin/accounts/{id}` — remove from pool, update credential file
- [x] `GET /admin/pool` — pool summary

### Phase 6: Deployment

- [x] Add PVC manifest for credential storage
- [x] Update ConfigMap with `[oauth]` section
- [x] Optional admin Service manifest
- [x] Update the operational runbook (docs/runbook/) with OAuth operational procedures
- [x] E2E test: load account credentials → proxy request → verify Claude API response

---

## Success Criteria

- [x] Backward compatible: existing `[[headers]]` config works unchanged
- [x] OAuth PKCE endpoints implemented: admin can initiate and complete the flow if Anthropic allows the authorization grant
- [x] Token auto-refresh: no manual token management after initial auth
- [x] Pool failover: quota exhaustion on account A → automatic switch to account B
- [x] System prompt injection: all model requests with a valid `model` field get the required prefix
- [x] Health endpoint: reports pool status (available/cooling/disabled per account)
- [x] Credential persistence: pod restart preserves OAuth tokens
- [x] Zero client credentials: ForgeFlare/Claude Code send bare requests

---

## Security Considerations

1. **Credential isolation**: Each account's OAuth tokens independently managed
2. **No credential exposure**: Admin API and health endpoint show account IDs and status, never tokens
3. **File permissions**: Credential file 0600, owned by container user
4. **Admin API isolation**: Separate port, not exposed via Tailscale Ingress
5. **System prompt prefix**: Required for Claude Code credential compatibility — gateway handles this transparently for all models
6. **PKCE**: All OAuth flows use S256 challenge to prevent code interception

---

## Out of Scope

- **Non-Anthropic providers** — multi-provider trait is designed in, but only Anthropic is implemented
- **Web UI for account management** — admin API is CLI/curl-driven. Web UI is a future enhancement.
- **Session-level telemetry** — Aperture handles this upstream. This gateway emits API-boundary OpenTelemetry spans only; it does not own session reconstruction or user-level routing telemetry.
- **Rate limiting / access control** — Aperture handles per-user access. The gateway serves all tailnet traffic equally.
- **Console OAuth mode** — only Max (claude.ai) authorization is supported. API key creation via OAuth is not needed.

---

## Header Discovery Maintenance

Current header provenance is documented in `docs/audits/header-provenance.md` and operationalized in `docs/runbook/header-parity.md`. Key closeout status:

- `USER_AGENT` came from a Loom mitmproxy capture of Claude CLI v2.0.76 `/v1/messages` traffic; bumped to v2.1.198 on 2026-07-02 (fresh on-wire capture) to lock-step with the `cc_version` attribution; bumped to v2.1.280 on 2026-09-23 after Anthropic rejected `claude-fable-5-1` with `claude_code_version_too_old` (server-stated floor 2.1.251); bumped to v2.1.332 on 2026-12-05 after `claude-fable-5-2` required >= 2.1.290. A local A/B in INC-2026-001 showed the server reads the version from `user-agent`, not from `cc_version` in the retired billing header.
- `x-anthropic-billing-header` came from Claude Code v2.1.128 `--debug-file` output plus a successful direct proxy curl.
- A later Claude Code v2.1.132 local MITM capture saw the debug attribution line but did not see `x-anthropic-billing-header` on the actual `/v1/messages` request. Treat `cch=00000` as debug-attribution data with unknown semantics, not as a proven on-wire Claude Code header.
- 2026-09-23: the injection was removed after the pre-specified present/absent A/B returned 200 both ways (Lab Operations `incidents/2026/INC-2026-001/references/D003-attribution-decision.md`). The proxy strips any client-supplied `x-anthropic-billing-header`. The body-block attribution genuine Claude Code sends is not mirrored.

When Anthropic updates Claude CLI, required headers may change. Refresh by capturing actual `/v1/messages` wire traffic and comparing it with any Claude Code `--debug-file` attribution; do not infer constants from version numbers alone. Compare the captured values against `services/oauth-proxy/src/provider_impl.rs`, update only with evidence, and run `mise run ci`.

---

## References

- Loom `specs/claude-subscription-auth.md` — OAuth 2.0 PKCE implementation details
- Loom `specs/anthropic-oauth-pool.md` — Subscription pooling architecture
- Loom `specs/anthropic-max-pool-management.md` — Admin API patterns
- `aperture/aperture.md` — Multi-provider gateway reference architecture
- `specs/oauth-proxy.md` — Historical passthrough header-injector spec
- `specs/generic-client-support.md` — Follow-on request-shape findings for OAuth mode
- `specs/streaming-timeout-fix.md` — Follow-on streaming timeout implementation
- `specs/otel-trace-instrumentation.md` — Follow-on API-boundary tracing implementation
- [OAuth 2.0 PKCE RFC 7636](https://datatracker.ietf.org/doc/html/rfc7636)
- [Anthropic MAX Plan Implementation Guide](https://raw.githubusercontent.com/nsxdavid/anthropic-max-router/main/ANTHROPIC-MAX-PLAN-IMPLEMENTATION-GUIDE.md)

---

*Spec-first. Types define contract. State machine is the program.*
