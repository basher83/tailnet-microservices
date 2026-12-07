# Client Semantics (Pi / Copilot / OpenClaw)

> **Operational Runbook** · [Index](./README.md) · [Deployment](./deployment.md) · [Accounts](./accounts.md) · [Monitoring](./monitoring.md) · [Troubleshooting](./troubleshooting.md) · [Clients](./clients.md) · [Header Parity](./header-parity.md)

## Pi / OpenClaw Client Semantics

Future-me intent: OpenAI Codex stays the default Pi model. Claude Max is available on demand through a separate Pi provider named `anthropic-proxy`; do not point Pi's built-in `anthropic` provider at this gateway unless you intentionally want proxy-Claude to become the default Anthropic path.

Local Pi config lives outside this repo:

- `~/.pi/agent/models.json` defines provider `anthropic-proxy`
- `~/.pi/agent/settings.json` enables `anthropic-proxy/*` models while keeping the default model on `openai-codex/gpt-5.5`

The provider shape is intentionally Anthropic-compatible but uses a fake OAuth-looking key:

```json
{
  "providers": {
    "anthropic-proxy": {
      "type": "anthropic",
      "baseUrl": "https://anthropic-oauth-proxy.tailfb3ea.ts.net",
      "apiKey": "sk-ant-oat-proxy-placeholder"
    }
  }
}
```

The fake `sk-ant-oat-*` key is not a secret. It is a client-shaping hint for Pi/pi-ai: Pi emits Claude-Code/OAuth-style request headers, beta flags, user-agent, and tool naming. In OAuth mode the proxy strips/replaces client `Authorization` and injects the real Claude Max bearer token from the credential pool, so clients should not send real Anthropic API keys to this gateway.

Use proxy-Claude explicitly from Pi:

```bash
pi -p \
  --provider anthropic-proxy \
  --model claude-haiku-5-5 \
  --thinking off \
  --no-tools \
  --no-context-files \
  'Reply exactly: ok'
```

Expected smoke-test result:

```text
ok
```

A useful routing check is the health request counter:

```bash
before=$(curl -fsS https://anthropic-oauth-proxy.tailfb3ea.ts.net/health | jq -r .requests_served)
pi -p --provider anthropic-proxy --model claude-haiku-5-5 --thinking off --no-tools --no-context-files 'Reply exactly: ok'
after=$(curl -fsS https://anthropic-oauth-proxy.tailfb3ea.ts.net/health | jq -r .requests_served)
echo "before=$before after=$after"
```

For Pi/OpenClaw traffic, the proxy does more than token injection:

- strips any client-supplied `x-anthropic-billing-header` (retired 2026-09-23; see [Header Parity](./header-parity.md))
- injects required OAuth Anthropic beta/version/user-agent headers
- prepends the required Claude Code system prompt prefix when absent
- removes Pi's local documentation-routing hint from system prompts, because Anthropic's Max-plan classifier treats that hint as extra-usage traffic even with Claude Code attribution. The sanitizer matches the hint text `Pi documentation (read only when`, in both shapes Pi has used: a bare paragraph (Pi < 0.87.1) and a `<docs>…</docs>` element (Pi ≥ 0.87.1, 2026-09-23). **When Pi changes its prompt layout again, this sanitizer silently stops matching and every Pi request through the proxy gets the extra-usage 400 below, while curl keeps working.** The regression tests in `provider_impl.rs` (`sanitize_pi_documentation_block_*`) pin both shapes; add the new shape there first.

If Pi returns:

```text
400 You're out of extra usage. Add more at claude.ai/settings/usage and keep going.
```

then the request was classified as billable API/extra usage rather than Claude Max plan usage. First suspect a Pi update: check `pi --version` against the shapes the sanitizer knows, and capture what Pi actually sends (put `mitmdump --mode reverse:http://127.0.0.1:<local-proxy-port>` in front of a locally built proxy, point a temporary Pi provider at it with `NODE_EXTRA_CA_CERTS=~/.mitmproxy/mitmproxy-ca-cert.pem`, and dump the `system` array). If the hint survives the proxy, extend the sanitizer test-first and verify with the smoke test through the local build before pushing. A raw `curl` request succeeds while Pi fails precisely because curl sends no Pi system prompt. Observed 2026-09-23 with Pi 0.87.1 (INC-2026-001 R018): a proxy-side identity change had been deployed the same day and was initially blamed; the exact pre-change proxy code failed identically, which is the check that isolated the client update.

Do not use `claude -p --bare` as a validation substitute. `--bare` bypasses Claude Code's normal OAuth/keychain path and can fail with `Not logged in` even when regular Claude Code and the proxy are healthy.

## GitHub Copilot Client Semantics

### Copilot Desktop App (Custom Provider / BYOK)

Configure the proxy in Copilot settings as an **Anthropic** custom provider (verified in the `"Gateway test"` session with `claude-sonnet-5-5`):

- **Provider type:** `Anthropic` (`anthropic`). Do **not** choose OpenAI-compatible — the proxy forwards paths verbatim to Anthropic, so `/chat/completions` and `/responses` return Anthropic `404`s.
- **Base URL:** `https://anthropic-oauth-proxy.tailfb3ea.ts.net` (bare origin, **no `/v1` suffix** — the Anthropic client appends `/v1/messages` and `/v1/models`; adding `/v1` causes `/v1/v1/...` `404`s).
- **API Key:** any non-empty placeholder such as `sk-ant-oat-proxy-placeholder`. In OAuth mode the proxy strips client `Authorization` and `x-api-key` headers and injects the selected Claude Max bearer token; never enter a real Anthropic API key.
- **Model discovery & chat:** The settings dialog validates the provider with a bodyless `GET /v1/models`, which the proxy forwards with OAuth headers to return the Max account's available Claude models. Chat traffic sends `POST /v1/messages`.

### Copilot CLI / `gh-aw` Headless BYOK

Headless Copilot CLI runs (for example `.github/workflows/ci-failure-triage.md`) use the same Anthropic contract via environment variables:

```yaml
COPILOT_MODEL: claude-opus-5-5
COPILOT_PROVIDER_TYPE: anthropic
COPILOT_PROVIDER_BASE_URL: https://anthropic-oauth-proxy.tailfb3ea.ts.net
COPILOT_PROVIDER_API_KEY: unused-gateway-strips-auth
COPILOT_PROVIDER_MODEL_ID: claude-opus-5-5
```

Standalone Copilot CLI invocations require `COPILOT_MODEL` or `--model <id>`; if `COPILOT_PROVIDER_MODEL_ID` is set, it overrides the wire model sent upstream (`--model` alone will not change it), so either match `COPILOT_PROVIDER_MODEL_ID` to the selected model or leave it unset when switching via `--model`. `gh-aw` workflows set `engine.model` (which compiles to `COPILOT_MODEL`) alongside matching `COPILOT_PROVIDER_MODEL_ID`. Use a non-empty placeholder key (avoid a bare `-`, which breaks `gh-aw` YAML generation). In `gh-aw` workflows, keep `model-catalog: false`: `gh-aw`'s pre-run catalogue probe requests OpenAI-style `/models` (without `/v1`), which Anthropic answers with `404`, unlike the Copilot desktop app's `GET /v1/models`.

## Authentication Mode

The committed Kubernetes config in `k8s/config.toml` runs OAuth mode by default. The `[oauth]` and `[admin]` sections are active, and `[[headers]]` is ignored automatically because `[oauth]` takes precedence. To run passthrough mode instead, remove or comment the `[oauth]` and `[admin]` sections and keep the `[[headers]]` section. Commit and push to `main`; ArgoCD will roll out the ConfigMap change.

OAuth mode starts with whatever accounts exist in `/data/credentials.json` on the PVC. An empty credential file is valid, but the pool is unhealthy until an account is loaded. The preferred provisioning path is the PKCE admin flow, with keychain extraction as fallback; PKCE works as of 2026-08-26 (three request-shape bugs fixed, not policy — see [Known Issues](./troubleshooting.md#pkce-web-flow-failed-on-request-shape-not-policy-fixed-2026-08-26)) and is the preferred provisioning path.

## When the Client Gets 503 `pool_exhausted`

If Pi (or any client) returns:

```text
Error: 503 {"error":{"message":"provider error: pool exhausted: {\"error\":{\"message\":\"All accounts exhausted\",\"pool\":{\"accounts_available\":0,\"accounts_cooling_down\":0,\"accounts_disabled\":1,\"accounts_total\":1},\"type\":\"pool_exhausted\"}}","request_id":"req_…","type":"proxy_error"}}
```

nothing is wrong with the client or its config. Read the embedded `pool` summary: `accounts_disabled ≥ 1` means the proxy's refresh token for that account has expired or been invalidated, and the account will stay disabled until someone re-auths it — this does not clear on its own, and Pi retries will keep failing identically. Fix: re-auth with the [PKCE checklist](./accounts.md#adding-an-account-pkce-flow), which ends with this smoke test. [Keychain extraction](./accounts.md#adding-an-account-keychain-extraction) is the fallback if PKCE is unavailable. `accounts_cooling_down ≥ 1` with `accounts_disabled = 0` is the other case — quota, which clears by itself after the cooldown (default 2 h).

If you used keychain extraction: because the extracted credential is the same OAuth grant your local Claude Code uses, keep that local login healthy: if you `claude /logout` or let it lapse, the proxy's copy dies with it at the next refresh.

