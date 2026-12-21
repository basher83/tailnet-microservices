---
type: integration contract
title: Anthropic Client Compatibility Contract
description: Defines Anthropic-compatible client setup, proxy-owned OAuth identity and body mutations, and safe checks that separate synthetic regressions from live upstream acceptance.
tags: [anthropic, oauth, client compatibility, request contract]
verified:
  - by: openwiki/0.9.0
    at: 2026-12-20T15:04:56.471Z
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
generated: { by: "openwiki/0.9.0", at: "2026-12-20T15:04:56.471Z" }
---

For changes to what OAuth mode sends upstream, start at [`AnthropicOAuthProvider::prepare_request`](../../services/oauth-proxy/src/provider_impl.rs). This is the mutation boundary: it owns credential replacement and compatibility edits; the [proxy handler](../../services/oauth-proxy/src/proxy.rs) owns HTTP forwarding and retries. A request that passes the local contract can still be rejected by Anthropic, and a live HTTP 200 does not tell you which plan paid for it.

## Supported client request shapes

The gateway forwards the incoming path and query to the configured upstream. It is **not an OpenAI protocol translator or a local model catalogue**: model discovery is an upstream request, not a proxy-maintained list. Use Anthropic request shapes, especially `POST /v1/messages` for chat and bodyless `GET /v1/models` for model discovery. OpenAI-style `/chat/completions`, `/responses`, or `/models` are not remapped to Anthropic endpoints. See the [client runbook](../../docs/runbook/clients.md) for detailed setup and smoke procedures.

### Pi: explicit Anthropic-compatible provider

The [Pi runbook](../../docs/runbook/clients.md) uses a separate provider named `anthropic-proxy` with `type: anthropic`, a gateway base URL such as `https://gateway.example.invalid`, and the fake key `sk-ant-oat-proxy-placeholder`. The OAuth-looking key is a Pi/pi-ai **client-shaping hint**, not an upstream credential: it influences the headers and tool naming Pi emits, while the proxy replaces authentication. Select it explicitly with `--provider anthropic-proxy --model <model-id>`; redirecting Pi's built-in `anthropic` provider would change the default Anthropic route. The Pi configuration files are local to the client, not shipped repository configuration.

### Copilot Desktop: Anthropic custom provider

Configure **Anthropic** (`anthropic`), not OpenAI-compatible:

| Setting | Value or behavior |
| --- | --- |
| Base URL | A bare origin such as `https://gateway.example.invalid`, **without `/v1`**. Copilot appends `/v1/models` and `/v1/messages`; a `/v1` suffix produces `/v1/v1/...`. |
| API key | A non-empty placeholder such as `sk-ant-oat-proxy-placeholder`, never a real Anthropic API key. OAuth mode replaces client auth. |
| Settings validation | Bodyless `GET /v1/models`, forwarded with the selected account's OAuth headers. The returned models come from upstream. |
| Chat | `POST /v1/messages` with Anthropic JSON. |

The runbook records a successful Desktop “Gateway test” with `claude-sonnet-5-5`; that client smoke is not an evergreen guarantee of model availability.

### Standalone Copilot CLI and gh-aw BYOK

Standalone Copilot needs `COPILOT_MODEL` or `--model <id>`. If `COPILOT_PROVIDER_MODEL_ID` is set, it overrides the **wire model**, so `--model` alone will not switch the upstream model. Keep them aligned, or leave the provider model ID unset when switching with `--model`.

For example, with placeholder deployment details:

```yaml
COPILOT_MODEL: claude-opus-5-5
COPILOT_PROVIDER_TYPE: anthropic
COPILOT_PROVIDER_BASE_URL: https://gateway.example.invalid
COPILOT_PROVIDER_API_KEY: unused-gateway-strips-auth
COPILOT_PROVIDER_MODEL_ID: claude-opus-5-5
```

In gh-aw, `engine.model` compiles to `COPILOT_MODEL`; the committed workflows pair it with matching `COPILOT_PROVIDER_MODEL_ID`. BYOK uses environment configuration, with AWF's API-proxy sidecar holding the gateway address and rewriting the sandbox's base URL. Use a non-empty placeholder key: the sidecar refuses keyless upstreams, and a bare `-` breaks gh-aw YAML generation.

**Keep inference, catalogue discovery, and evaluation separate.** The current [`ci-failure-triage.md`](../../.github/workflows/ci-failure-triage.md) and [`repo-assist.md`](../../.github/workflows/repo-assist.md) both omit `engine.model-catalog`; neither generated lock workflow contains a catalogue setting or explicit catalogue probe. The [client runbook](../../docs/runbook/clients.md) still recommends `model-catalog: false` to avoid an OpenAI-style `/models` probe. That recommendation is not the committed configuration, and absence of a generated probe is not proof about discovery inside the external runtime. When diagnosing `catalog_unavailable`, check the compiler/runtime version and actual requested path rather than assuming either workflow disables discovery. Anthropic bodyless `GET /v1/models` forwarding does not add OpenAI-style `/models` support or prove `POST /v1/messages` acceptance.

The generated [triage workflow](../../.github/workflows/ci-failure-triage.lock.yml) and [repo-assist workflow](../../.github/workflows/repo-assist.lock.yml) set both `COPILOT_MODEL` and `COPILOT_PROVIDER_MODEL_ID` to `claude-opus-5-5` in the executable **agent and threat-detection steps**. All four steps use `COPILOT_PROVIDER_TYPE: anthropic`, the same bare-origin gateway base URL (represented here as `https://gateway.example.invalid`), and the non-empty placeholder key. Their generated AWF configurations enable `apiProxy` and set `targets.copilot.host` to that gateway host for both phases. Do not infer the actual inference destination from `GH_AW_LLM_PROVIDER: github` alone: the provider environment and AWF target define this BYOK route.

Review action-pin updates separately from request behavior: a dependency pin alone does not establish a changed inference route, a disabled catalogue probe, or live Anthropic acceptance. Recheck the executable environment and AWF target after regeneration, not just the lock header's action manifest. Keep automation execution/version details in [Validation](../testing/validation.md#author-compile-then-inspect-the-executable-policy), rather than treating an action inventory as a wire-contract change.

Both workflows also configure a **separate external evaluation judge**, outside the agent sandbox, for OpenAI `/v1/decisions`. The generated evaluation steps set `GH_AW_DECISIONS_BASE_URL: https://api.openai.com/v1`, provider `openai`, model `openai/gpt-6-luna`, and obtain a real evaluation credential from repository secrets (Codex key with OpenAI-key fallback). This is not Anthropic inference, a model-catalogue preflight, or traffic authenticated by the gateway's placeholder key. The source comments mention the OpenAI key; consult the generated steps for the actual secret-selection expression.

## Where the mutation contract applies

At startup, `[oauth]` selects the pool-backed provider and takes precedence over `[[headers]]`, as in the [committed Kubernetes config](../../k8s/config.toml). Without `[oauth]`, [`PassthroughProvider`](../../crates/provider/src/passthrough.rs) injects valid configured headers without injecting or overwriting `Authorization`; it does not select an account or modify the body. In particular, static `anthropic-beta` injection replaces an existing value in passthrough mode rather than merging it.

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

The handler drops hop-by-hop headers, `Host`, and `Content-Length` before preparation. The outbound HTTP client sets the host from the upstream URL and determines the length from the new body, not from the original JSON's byte count. OAuth mode parses JSON once, **except for empty-body GET and HEAD**: these still run provider preparation with a null JSON value, acquire OAuth headers, and forward zero body bytes rather than serialized `null`. A non-empty GET/HEAD body still requires valid JSON. Empty POST and malformed JSON return 400 before account selection; a preparation error, such as no available account, returns 503 rather than forwarding with the client's credentials.

The pool selects round-robin among usable accounts and can refresh a near-expiry token inline. A quota-classified upstream failure puts the selected account into cooldown and starts the next failover attempt from the original filtered headers and parsed JSON; transport timeout retries within an attempt reuse the prepared request. Bodyless discovery requests use the same quota failover mechanism while retaining an empty body. See [Account Pool](../concepts/account-pool.md) and [Proxy Request](../workflows/proxy-request.md) for the full lifecycle.

## What the OAuth provider changes

| Input or header | Outbound contract |
| --- | --- |
| `Authorization`, `x-api-key` | Remove both client credentials. Set `Authorization` to a Bearer credential from the selected pool account; do not forward `x-api-key`. Clients should not supply a real Anthropic API key to the OAuth gateway. |
| `anthropic-beta` | Start with the ten entries in `REQUIRED_BETA_FLAGS`, then append unique client flags in encounter order. The implementation reads one header value with `HeaderMap::get`, splits it on commas, trims whitespace, ignores empty entries, and writes a single comma-separated value. It does not gather separately repeated header fields or merge flags from the body. |
| `user-agent`, `x-app` | Overwrite with `claude-cli/2.1.332 (external, sdk-cli)` and `cli`, respectively. |
| `anthropic-version`, `anthropic-dangerous-direct-browser-access` | Overwrite with `2023-06-01` and `true`, respectively. |
| `x-anthropic-billing-header` | Strip any client value and do not inject a replacement. The proxy does not synthesize the attribution system block observed in genuine Claude Code. |

The identity and version values are source constants, not settings supplied by generic clients. Read audit entries as dated observations rather than current implementation descriptions: the provenance audit's **2026-12-11 correction** supersedes the July note that `x-app` was missing. Injection actually shipped on 2026-07-02, and the current provider and seam test both require `x-app: cli`. The current User-Agent matches the **2026-12-05 on-wire capture of Claude Code 2.1.332**. The ten forced betas still mirror the 2.1.198 capture, in this implementation order:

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

`inject_system_prompt` uses `REQUIRED_SYSTEM_PROMPT_PREFIX` whenever `model` is a string, including for Haiku. A missing `system` becomes an array with one prefix text block. A string becomes an array, with a separate prefix block only if the string does not already start with the prefix. An array keeps its blocks and metadata, including `cache_control`; the code checks **any** text block for the prefix at the start of its text before deciding whether to prepend it. Missing or non-string `model` skips prefix injection, and a `system` value that is neither a string nor an array is left alone.

Next, the Pi sanitizer checks only `system` strings and text blocks, not the user messages or tools. It removes the recognized Pi documentation-routing hint. For Pi 0.87.1's tagged shape it removes the matching `<docs>` element while keeping surrounding sections such as `<cwd>` and extension notes. For the older bare paragraph it retains the preceding text and the subsequent `Current date:` and `Current working directory:` lines, not the rest of the tail. Unmatched text is unchanged. If Pi alone starts getting an extra-usage 400 while a minimal client works, check the client version and whether the hint still matches before changing identity headers. The [client runbook](../../docs/runbook/clients.md) covers Pi's client-shaping placeholder and the observed prompt-layout regression.

The provider otherwise leaves the JSON values for model, messages, tools, parameters, and `stream` alone; this is not byte-for-byte preservation of the serialized body. The current [generic-client spec](../../specs/generic-client-support.md) explicitly limits its claims to local request handling: it does not establish arbitrary-client authorization or current Anthropic acceptance. There is no shipped tool-name mapping in this provider. [OpenClaw tool rewriting](../../specs/openclaw-tool-rewrite.md) is a [deferred draft](../../specs/README.md), not a supported proxy profile or a guarantee that arbitrary tool sets are accepted.

## Validate the right thing

1. **Local mutation regression.** Run `cargo test -p oauth-proxy --test inc_2026_001_seam inc_2026_001_d002`. The [seam test](../../services/oauth-proxy/tests/inc_2026_001_seam.rs) calls the real provider twice with temporary stores and inert, non-expiring credentials. The [D002 fixture](../../services/oauth-proxy/tests/D002-fixture.json) is synthetic, not a traffic capture; it supplies an overlapping beta and a client-only beta. The test checks the ordered union, exact captured User-Agent, other fixed headers, credential replacement, billing-header absence, and whole-body equality apart from the expected `system` addition. It requires consistent observations across both runs. It does not send the request to Anthropic or exercise live SSE. For a sanitizer change, extend the provider's focused tests for tagged, legacy, and nonmatching shapes; the seam fixture has no Pi prompt. The service's local echo tests separately exercise forwarding through the handler, including billing-header stripping and beta merging. The [bodyless tests](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs) cover GET path/query preservation, OAuth credential replacement, zero-byte GET/HEAD forwarding, GET quota failover, malformed non-empty GET, and empty POST rejection. These use a local upstream, not Anthropic's live model list. See [Validation](../testing/validation.md).
2. **Live acceptance and header parity.** Use the [header parity runbook](../../docs/runbook/header-parity.md) for re-capture and the [client runbook](../../docs/runbook/clients.md) for the affected client's smoke check. Compare the on-wire `user-agent`, not the debug attribution version, when investigating `claude_code_version_too_old`. The [provenance audit](../../docs/audits/header-provenance.md) records that for `claude-fable-5-1` in INC-2026-001, changing only the User-Agent cleared the 400; changing only the old billing version did not. On 2026-12-05, `claude-fable-5-2` rejected the old 2.1.280 identity with a 2.1.290 minimum, prompting the 2.1.332 capture and constant update. These are dated observations, not proof that a local test establishes acceptance for a newer model. Earlier debug attribution lines did not establish that the string was an HTTP header. The 2.1.280 capture found attribution in a `system` block instead, and the 2026-09-23 live D003 A/B got 200 both with and without the legacy header. That is why the proxy strips it instead of updating the old constant or copying the block. Update identity constants only from capture evidence, review beta blast radius separately, update the seam expectation, and run `mise run ci` before a live affected-client smoke.
3. **Plan usage.** The live A/B showed acceptance, not how the request was billed. Treat the Pi extra-usage symptom as a separate observation about client shape, not as proof that a successful seam test or a 200 implies Max-plan usage. For failures, see [Diagnose the Proxy](../operations/diagnose-the-proxy.md).

For shared diagnostics, follow the seam test's example: keep only allowlisted public compatibility headers, status or error codes, and boolean protection checks. Use placeholders for deployment details; do not include credentials, full header maps, or request content in examples, logs, or shared captures.
