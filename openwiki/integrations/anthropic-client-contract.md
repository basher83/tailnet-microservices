---
type: integration contract
title: Anthropic Client Compatibility Contract
description: Defines Anthropic-compatible client setup, proxy-owned OAuth request mutations, and checks that distinguish local behavior from live upstream acceptance and billing.
tags: [anthropic, oauth, client compatibility, request contract]
verified:
  - by: openwiki/0.11.0
    at: 2026-12-27T15:53:24.397Z
sources:
  - id: openwiki-source-ff41e795bd69490f19c541dd
    resource: repo://.github/workflows/ci-failure-triage.lock.yml
  - id: openwiki-source-7e557f213bd767975baa4dce
    resource: repo://.github/workflows/ci-failure-triage.md
  - id: openwiki-source-af524729ce28fd8758122104
    resource: repo://.github/workflows/repo-assist.lock.yml
  - id: openwiki-source-05bdb3714010f18bcb185276
    resource: repo://.github/workflows/repo-assist.md
  - id: openwiki-source-ec4f1f87f5041613a707a769
    resource: repo://crates/anthropic-auth/src/constants.rs
  - id: openwiki-source-ec887a3675112afd94d6663b
    resource: repo://crates/anthropic-pool/src/pool.rs
  - id: openwiki-source-6af7188449c35f6cb33e572e
    resource: repo://crates/provider/src/lib.rs
  - id: openwiki-source-3acfce0a2f33a10cf08cf422
    resource: repo://crates/provider/src/passthrough.rs
  - id: openwiki-source-b5382457619a56957148471a
    resource: repo://docs/audits/anthropic-beta-flags.md
  - id: openwiki-source-62667ad4bf2d5e56d7b5331b
    resource: repo://docs/audits/header-provenance.md
  - id: openwiki-source-67e61ec6580967608edcffb9
    resource: repo://docs/runbook/clients.md
  - id: openwiki-source-97e9d2392bbb827b40be6fe9
    resource: repo://docs/runbook/header-parity.md
  - id: openwiki-source-56b66945b623519874389001
    resource: repo://k8s/config.toml
  - id: openwiki-source-c0563a6d9ba77c0a588dd047
    resource: repo://services/oauth-proxy/src/bodyless_and_rejection_tests.rs
  - id: openwiki-source-4d1e56cae3ae14999c81b6cd
    resource: repo://services/oauth-proxy/src/config.rs
  - id: openwiki-source-d3bd7a03738f70416156dc9b
    resource: repo://services/oauth-proxy/src/main.rs
  - id: openwiki-source-40df2f7564b01a441385749e
    resource: repo://services/oauth-proxy/src/provider_impl.rs
  - id: openwiki-source-d4f0ea705063a137812f11b7
    resource: repo://services/oauth-proxy/src/proxy.rs
  - id: openwiki-source-21ef042763adf6aba55e62e6
    resource: repo://services/oauth-proxy/tests/D002-fixture.json
  - id: openwiki-source-a1332098b686097cb3d4782f
    resource: repo://services/oauth-proxy/tests/inc_2026_001_seam.rs
  - id: openwiki-source-712e06938d93b80f1eb19575
    resource: repo://specs/generic-client-support.md
  - id: openwiki-source-930a9e3e8f704b71c21551df
    resource: repo://specs/openclaw-tool-rewrite.md
  - id: openwiki-source-041a906960c3a2419b4580ad
    resource: repo://specs/README.md
generated: { by: "openwiki/0.11.0", at: "2026-12-27T15:53:24.397Z" }
---

[`AnthropicOAuthProvider::prepare_request`](../../services/oauth-proxy/src/provider_impl.rs#L103-L158) owns credential replacement and compatibility edits. The [proxy handler](../../services/oauth-proxy/src/proxy.rs) owns HTTP forwarding and retries. A request that satisfies this local contract can still be rejected by Anthropic, and a live HTTP 200 does not tell you which plan paid for it.

## Supported client request shapes

The gateway forwards the incoming path and query to the configured upstream. It is **not an OpenAI protocol translator or a local model catalogue**. Use Anthropic request shapes: `POST /v1/messages` for chat and bodyless `GET /v1/models` for upstream model discovery. OpenAI-style `/chat/completions`, `/responses`, and `/models` are not remapped. See the [client runbook](../../docs/runbook/clients.md) for setup and smoke checks.

### Pi: explicit Anthropic-compatible provider

The runbook uses a separate provider named `anthropic-proxy` with `type: anthropic`, a bare gateway origin such as `https://gateway.example.invalid`, and the fake key `sk-ant-oat-proxy-placeholder`. The OAuth-looking key is a Pi/pi-ai **client-shaping hint**, not an upstream credential: it influences the headers and tool naming Pi emits, while the proxy replaces authentication. Select it explicitly with `--provider anthropic-proxy --model <model-id>`; redirecting Pi's built-in `anthropic` provider would change its default Anthropic route. The Pi configuration files are local to the client, not shipped repository configuration.

### Copilot Desktop: Anthropic custom provider

Configure **Anthropic** (`anthropic`), not OpenAI-compatible:

| Setting | Value or behavior |
| --- | --- |
| Base URL | A bare origin such as `https://gateway.example.invalid`, **without `/v1`**. Copilot appends `/v1/models` and `/v1/messages`; adding `/v1` produces `/v1/v1/...`. |
| API key | A non-empty placeholder such as `sk-ant-oat-proxy-placeholder`, never a real Anthropic API key. OAuth mode replaces client auth. |
| Settings validation | Bodyless `GET /v1/models`, forwarded with the selected account's OAuth headers. The returned models come from upstream. |
| Chat | `POST /v1/messages` with Anthropic JSON. |

The runbook records a successful Desktop “Gateway test” with `claude-sonnet-5-5`. That smoke check does not guarantee current model availability.

### Standalone Copilot CLI and gh-aw BYOK

Standalone Copilot needs `COPILOT_MODEL` or `--model <id>`. If `COPILOT_PROVIDER_MODEL_ID` is set, it overrides the **wire model**, so `--model` alone will not switch the upstream model. Keep them aligned, or leave the provider model ID unset when switching with `--model`.

```yaml
COPILOT_MODEL: claude-opus-5-5
COPILOT_PROVIDER_TYPE: anthropic
COPILOT_PROVIDER_BASE_URL: https://gateway.example.invalid
COPILOT_PROVIDER_API_KEY: unused-gateway-strips-auth
COPILOT_PROVIDER_MODEL_ID: claude-opus-5-5
```

**Anthropic inference.** The [triage](../../.github/workflows/ci-failure-triage.md#L46-L56) and [repo-assist](../../.github/workflows/repo-assist.md#L58-L70) sources select `engine.model: claude-opus-5-5`. Their generated steps—triage [agent](../../.github/workflows/ci-failure-triage.lock.yml#L1139-L1147) and [threat detection](../../.github/workflows/ci-failure-triage.lock.yml#L2269-L2277), and repo-assist [agent](../../.github/workflows/repo-assist.lock.yml#L1707-L1715) and [threat detection](../../.github/workflows/repo-assist.lock.yml#L2944-L2952)—set both `COPILOT_MODEL` and `COPILOT_PROVIDER_MODEL_ID` to that model, use provider type `anthropic`, and share a bare-origin gateway URL and non-empty placeholder key. Both phases in both locks enable AWF `apiProxy` with `targets.copilot.host` pointing to the gateway. The sidecar holds the gateway address and rewrites the sandbox base URL, so `GH_AW_LLM_PROVIDER: github` alone does not identify the inference destination. The sidecar requires a key, but OAuth mode replaces client auth; avoid a bare `-`, which breaks gh-aw YAML generation.

**Catalogue discovery.** Neither workflow source sets `engine.model-catalog`, and neither lock includes an explicit catalogue setting or `/models` probe. This is not the same as the [client runbook's](../../docs/runbook/clients.md#L75-L88) recommendation to set `model-catalog: false`, nor does it prove what discovery the external runtime performs. For `catalog_unavailable`, check the runtime version and actual requested path. Anthropic's bodyless `GET /v1/models` forwarding is separate from OpenAI-style `/models` and does not prove `POST /v1/messages` acceptance.

**External evaluation.** The generated [triage](../../.github/workflows/ci-failure-triage.lock.yml#L2536-L2552) and [repo-assist](../../.github/workflows/repo-assist.lock.yml#L3212-L3228) evaluation steps use a separate OpenAI `/v1/decisions` judge outside the agent sandbox: `GH_AW_DECISIONS_BASE_URL: https://api.openai.com/v1`, provider `openai`, and model `openai/gpt-6-luna`. The generated secret expression selects `CODEX_API_KEY` with `OPENAI_API_KEY` as fallback, not the gateway placeholder. Evaluation traffic is neither Anthropic inference nor a catalogue preflight.

After regenerating a workflow, check its executable environment and AWF target rather than inferring wire behavior from action pins. See [Validation](../testing/validation.md#author-compile-then-inspect-the-executable-policy) for workflow policy and regeneration checks.

## Where the mutation contract applies

At startup, `[oauth]` selects the pool-backed provider and takes precedence over `[[headers]]`, as in the [committed Kubernetes config](../../k8s/config.toml). Without `[oauth]`, [`PassthroughProvider`](../../crates/provider/src/passthrough.rs) injects valid configured headers without injecting or overwriting `Authorization`; it does not select an account or modify the body. Static `anthropic-beta` injection replaces an existing value in passthrough mode rather than merging it. See the [OAuth gateway design](../../specs/anthropic-oauth-gateway.md#auth-modes) for the mode split and [Service Runtime](../architecture/service-runtime.md) for startup behavior.

```mermaid
sequenceDiagram
    participant C as Client
    participant H as Proxy handler
    participant P as OAuth provider
    participant A as Account pool
    participant U as Anthropic
    C->>H: POST /v1/messages
    Note over H: Filter transport headers and parse JSON once
    H->>P: Prepare from fresh copies of headers and JSON
    P->>A: Select an available account
    A-->>P: Selected credential and account ID
    Note over P: Replace auth, merge betas, set identity, edit system
    P-->>H: Mutated inputs and account ID
    H->>U: Send with serialized JSON and prepared headers
```

*The successful OAuth messages path separates HTTP forwarding from account selection and request mutation.*

The handler drops hop-by-hop headers, `Host`, and `Content-Length` before preparation. The outbound HTTP client sets the host from the upstream URL and determines the length from the new body, not the original JSON's byte count. OAuth mode parses JSON once, except for **empty-body GET and HEAD**. These still run provider preparation with a null JSON value, acquire OAuth headers, and forward zero body bytes rather than serialized `null`. A non-empty GET or HEAD body still requires valid JSON. Empty POST and malformed JSON return 400 before account selection. A preparation error, such as no available account, returns 503 rather than forwarding with the client's credentials.

The pool selects round-robin among usable accounts and can refresh a near-expiry token inline. A quota-classified upstream failure puts the selected account into cooldown and, if another attempt remains, starts failover from the original filtered headers and parsed JSON. Transport timeout retries within an attempt reuse the prepared request. Bodyless discovery requests use the same quota failover mechanism while retaining an empty body. See [Account Pool](../concepts/account-pool.md) and [Proxy Request](../workflows/proxy-request.md) for the full lifecycle.

## What the OAuth provider changes

| Input or header | Outbound contract |
| --- | --- |
| `Authorization`, `x-api-key` | Remove both client credentials. Set `Authorization` to a Bearer credential from the selected pool account; do not forward `x-api-key`. Clients should not supply a real Anthropic API key to the OAuth gateway. |
| `anthropic-beta` | Start with the ten entries in `REQUIRED_BETA_FLAGS`, then append unique client flags in encounter order. The implementation reads one header value with `HeaderMap::get`, splits it on commas, trims whitespace, ignores empty entries, and writes a single comma-separated value. It does not gather separately repeated header fields or merge flags from the body. |
| `user-agent`, `x-app` | Overwrite with `claude-cli/2.1.332 (external, sdk-cli)` and `cli`, respectively. |
| `anthropic-version`, `anthropic-dangerous-direct-browser-access` | Overwrite with `2023-06-01` and `true`, respectively. |
| `x-anthropic-billing-header` | Strip any client value and do not inject a replacement. The proxy does not synthesize the attribution system block observed in genuine Claude Code. |

The identity and version values are fixed in source. The provenance audit's **2026-12-11 correction** supersedes the July note that `x-app` was missing. Injection shipped on 2026-07-02, and the current provider and seam test both require `x-app: cli`. The current User-Agent matches the **2026-12-05 on-wire capture of Claude Code 2.1.332**. The ten forced betas still mirror the 2.1.198 capture, in this implementation order:

```text
oauth-2025-04-20
interleaved-thinking-2025-05-14
context-management-2025-06-27
claude-code-20250219
prompt-caching-scope-2026-01-05
advanced-tool-use-2025-11-20
extended-cache-ttl-2025-04-11
thinking-token-count-2026-05-13
advisor-tool-2026-03-01
cache-diagnosis-2026-04-07
```

The two additional flags seen in both 2.1.280 and 2.1.332, `thinking-binding-controls-2026-08-01` and `message-threads-2026-08-12`, are **not forced**; client-supplied extras can still join the union. Check the [beta audit](../../docs/audits/anthropic-beta-flags.md) before adding a flag: a forced flag applies to all OAuth clients, and acceptance alone does not rule out response-shape changes. Its dated streaming check found that `thinking-token-count-2026-05-13` adds nullable `estimated_tokens` to thinking deltas; a plain-request 200 is not sufficient validation of streaming consumers.

### System messages and client-specific behavior

`inject_system_prompt` uses [`REQUIRED_SYSTEM_PROMPT_PREFIX`](../../crates/anthropic-auth/src/constants.rs#L26-L31) whenever `model` is a string, including for Haiku. A missing `system` becomes an array with one prefix text block. A string becomes an array, with a separate prefix block only if the string does not already start with the prefix. For arrays, **any** text block whose text starts with the prefix prevents insertion; the provider does not move that block. Otherwise it prepends a prefix block and keeps the original blocks and metadata in order. Missing or non-string `model` skips prefix injection, and unsupported `system` types are left alone.

The [later-block and mid-text tests](../../services/oauth-proxy/src/provider_impl.rs#L690-L720) use synthetic requests: a prefix at the start of a later text block prevents insertion, but the phrase in the middle of a block does not. The [documented Claude Code 2.1.280 capture](../../docs/audits/header-provenance.md#L274-L278) records only the first `system` block, which contains the attribution string. It does not show where the prefix appeared in the rest of the array or what order Anthropic requires. Upstream ordering remains unverified in issue 208.

Next, the Pi sanitizer checks only `system` strings and the string `text` of system text blocks, not user messages or tools. For the recognized tagged shape it removes the matching `<docs>` element, keeping surrounding sections such as `<cwd>` and extension notes. For the older bare paragraph it retains the preceding text and the subsequent `Current date:` and `Current working directory:` lines, not the rest of the tail. It preserves existing block metadata such as `cache_control`. If neither layout matches, it makes no change to the text; prefix insertion, string-to-array conversion, and header replacement are separate steps that can still change the request.

If Pi alone gets an extra-usage 400 while a minimal client works, check the client version and whether its prompt layout still matches before changing identity headers. The [client runbook](../../docs/runbook/clients.md#L49-L63) records this regression with Pi 0.87.1. A minimal request does not exercise that Pi prompt shape.

The provider otherwise leaves parsed JSON values for model, messages, tools, parameters, and `stream` alone; the reserialized request is not necessarily byte-for-byte identical. The [generic-client spec](../../specs/generic-client-support.md) limits its claims to local request handling, not arbitrary-client authorization or current upstream acceptance. The provider does not ship tool-name mapping. [OpenClaw tool rewriting](../../specs/openclaw-tool-rewrite.md) is a [deferred draft](../../specs/README.md), not a supported proxy profile or a guarantee that arbitrary tool sets are accepted.

## Validate the right thing

1. **Local mutation and forwarding.** Run `cargo test -p oauth-proxy --test inc_2026_001_seam inc_2026_001_d002`. The [seam test](../../services/oauth-proxy/tests/inc_2026_001_seam.rs) calls the real provider twice with temporary stores and inert, non-expiring credentials. The synthetic [D002 fixture](../../services/oauth-proxy/tests/D002-fixture.json) supplies an overlapping beta and a client-only beta. The test checks the ordered union, exact captured User-Agent, other fixed headers, credential replacement, billing-header absence, and whole-body equality apart from the expected `system` addition. Both runs must agree. This does not send a request to Anthropic or exercise live SSE. For sanitizer changes, use the provider's focused tagged, legacy, and nonmatching tests; the seam fixture has no Pi prompt. Local echo tests separately exercise forwarding through the handler, including billing-header stripping and beta merging. The [bodyless tests](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs) cover GET path/query preservation, OAuth credential replacement, zero-byte GET/HEAD forwarding, GET quota failover, malformed non-empty GET, and empty POST rejection. Their model list comes from a local test server, not Anthropic. See [Validation](../testing/validation.md).
2. **Live acceptance and header parity.** Use the [header parity runbook](../../docs/runbook/header-parity.md) for re-capture and the [client runbook](../../docs/runbook/clients.md) for the affected client's smoke check. For `claude_code_version_too_old`, compare the on-wire `user-agent`, not the debug attribution version. The [provenance audit](../../docs/audits/header-provenance.md#L274-L299) records that for `claude-fable-5-1` in INC-2026-001, changing only the User-Agent cleared the 400; changing only the old billing version did not. On 2026-12-05, `claude-fable-5-2` rejected the old 2.1.280 identity with a 2.1.290 minimum, prompting the 2.1.332 capture and constant update. Earlier debug attribution lines did not establish that the string was an HTTP header. The 2.1.280 capture found attribution in a `system` block instead, and the 2026-09-23 live D003 A/B returned 200 with and without the legacy header. That is why the proxy strips it rather than updating the old constant or copying the block. These are dated observations, not guarantees for newer models or different request shapes. Update identity constants from capture evidence, review the effects of beta changes separately, update the seam expectation, and run `mise run ci` before a live affected-client smoke check.
3. **Plan usage.** The live A/B showed acceptance, not how the request was billed. Treat the Pi extra-usage symptom as a separate observation about client shape. Neither a passing seam test nor an HTTP 200 establishes Max-plan usage. For failures, see [Diagnose the Proxy](../operations/diagnose-the-proxy.md).

For shared diagnostics, follow the seam test's example: keep only allowlisted public compatibility headers, status or error codes, and boolean protection checks. Use placeholders for deployment details; do not include credentials, full header maps, or request content in examples, logs, or shared captures.
