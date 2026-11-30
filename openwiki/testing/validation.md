---
type: validation guide
title: Automated Checks and Live Validation
description: Choose focused Rust tests, CI checks, or live deployment probes for proxy, OAuth, telemetry, and Kubernetes changes. Understand what a pass proves at each boundary.
tags: [testing, validation, proxy, oauth, telemetry, kubernetes]
verified:
  - by: openwiki/0.9.0
    at: 2026-11-30T07:11:13.192Z
sources:
  - id: openwiki-source-84f9d091c978072cde31b104
    resource: repo://.github/aw/actions-lock.json
  - id: openwiki-source-e7ecbbb33c0cd669ab714537
    resource: repo://.github/aw/providers.json
  - id: openwiki-source-ff41e795bd69490f19c541dd
    resource: repo://.github/workflows/ci-failure-triage.lock.yml
  - id: openwiki-source-7e557f213bd767975baa4dce
    resource: repo://.github/workflows/ci-failure-triage.md
  - id: openwiki-source-164e2da859b5277df81c7d94
    resource: repo://.github/workflows/ci.yml
  - id: openwiki-source-1fc37e33d01a7200a7bd9790
    resource: repo://.github/workflows/manifests.yml
  - id: openwiki-source-6d4b4e707b8d60b6ccfa3425
    resource: repo://.github/workflows/openwiki-update.yml
  - id: openwiki-source-16e6e7418602542c69565bde
    resource: repo://Cargo.lock
  - id: openwiki-source-ec4f1f87f5041613a707a769
    resource: repo://crates/anthropic-auth/src/constants.rs
  - id: openwiki-source-a68657f2e9f62ccb5e5dd7d1
    resource: repo://crates/anthropic-auth/src/credentials.rs
  - id: openwiki-source-b1d6d4c402655017c5a9b1e7
    resource: repo://crates/anthropic-auth/src/token.rs
  - id: openwiki-source-1b45624694f39f2a3c659d33
    resource: repo://crates/anthropic-pool/src/refresh.rs
  - id: openwiki-source-e08cfe4f5c56b4cdbf4613f5
    resource: repo://docs/runbook/accounts.md
  - id: openwiki-source-67e61ec6580967608edcffb9
    resource: repo://docs/runbook/clients.md
  - id: openwiki-source-e9f07ce7cfa9ec73eb1d49cb
    resource: repo://docs/runbook/deployment.md
  - id: openwiki-source-7384af88823ba80150ef7049
    resource: repo://k8s/deployment.yaml
  - id: openwiki-source-72b5d686f860ea86c8592080
    resource: repo://mise.toml
  - id: openwiki-source-12c638addc0c5618eddcb3ee
    resource: repo://services/oauth-proxy/src/admin.rs
  - id: openwiki-source-d3bd7a03738f70416156dc9b
    resource: repo://services/oauth-proxy/src/main.rs
  - id: openwiki-source-29bcf00f6acd22f879896896
    resource: repo://services/oauth-proxy/src/params_tests.rs
  - id: openwiki-source-40df2f7564b01a441385749e
    resource: repo://services/oauth-proxy/src/provider_impl.rs
  - id: openwiki-source-d4f0ea705063a137812f11b7
    resource: repo://services/oauth-proxy/src/proxy.rs
  - id: openwiki-source-19c5675f24d7a14eae573e3c
    resource: repo://services/oauth-proxy/src/telemetry_tests.rs
  - id: openwiki-source-73343b6d775ff60ab885254f
    resource: repo://services/oauth-proxy/src/telemetry.rs
  - id: openwiki-source-a1332098b686097cb3d4782f
    resource: repo://services/oauth-proxy/tests/inc_2026_001_seam.rs
generated: { by: "openwiki/0.9.0", at: "2026-11-30T07:11:13.192Z" }
---

# Automated Checks and Live Validation

Start with the smallest check that can fail for the change. A local upstream can reproduce a quota response or a stalled stream without a real account; it cannot tell you whether Anthropic accepts the deployed request or whether Phoenix receives the span. Conversely, a live success does not exercise the failure cases pinned by local tests.

## Default tests: change-to-test matrix

Run from the repository root. For rows listing test names rather than commands, use `cargo test -p oauth-proxy <test-name>` with one filter per run. The [proxy HTTP tests](../../services/oauth-proxy/src/main.rs) commonly call the Axum router in process and use a real loopback connection to a fake upstream. They need permission to bind loopback sockets, not Kubernetes access or enrolled accounts.

| Change | Focused check | What a pass proves |
| --- | --- | --- |
| Forwarding, headers, or body | `proxy_injects_headers_and_forwards`, `proxy_forwards_request_body_to_upstream`, `proxy_query_string_forwarded_to_upstream`, `proxy_strips_hop_by_hop_from_response` | The loopback upstream sees the expected request mutations, body, and query; hop-by-hop response headers are not forwarded. |
| OAuth quota failover | `oauth_provider_quota_failover`, `oauth_provider_permanent_error_returns_immediately`, `oauth_provider_pool_exhausted_returns_503` | A quota-shaped 429 can lead to a second upstream call and success; an inference 401 returns after one call. Despite its name, the last test asserts that a one-account request returns the upstream **429** at the attempt limit, not that it returns 503. |
| Initial response timeout vs. stalled body | `proxy_retries_timeout_exactly_three_attempts`, `proxy_resends_body_on_timeout_retry`, `proxy_does_not_retry_non_timeout_errors`, `proxy_stream_idle_timeout_terminates_stalled_stream` | Before response headers, a timeout gets three attempts and ends in 504 if all time out; retries can resend the body, while a connection failure gets one attempt and a 502. After HTTP 200, the idle-stream test receives both mock SSE chunks and then finishes without waiting for the upstream socket to close. |
| Admin PKCE state and route isolation | `cargo test -p oauth-proxy admin::tests` | Init puts `code=true` and a random state distinct from the account ID in the authorization URL. Completion rejects missing, unknown, expired, or mismatched state/account input before token exchange and consumes a found state even on account mismatch. The isolation test checks that `/v1/messages` is a 404 on the **admin router**; it does not probe a deployed network boundary. In the binary, enabled OAuth admin routes are served on a separate listener. |
| Credential storage and refresh classification | `cargo test -p anthropic-auth credentials::tests`; `cargo test -p anthropic-auth classify_` | Synthetic credentials survive a save and reload in a temporary directory; storage tests also cover token updates and Unix `0600` permissions. Pure classifier tests distinguish HTTP 401/403 or JSON `invalid_grant` (including HTTP 400) from ordinary 400s, 429s, and 5xx responses without `invalid_grant`. The background cycle disables on permanent rejection, leaves state unchanged on transient failure, and writes the returned token pair and expiry on success. |
| Anthropic request identity and mutations | `cargo test -p oauth-proxy --test inc_2026_001_seam`; for Pi prompt changes, `cargo test -p oauth-proxy sanitize_pi_documentation_block` | The incident seam runs the real `prepare_request` twice with inert credentials and a frozen client fixture, without sending inference. It pins the captured User-Agent, absence of the retired billing header, client credential replacement, beta union and deduplication, and body preservation except for the expected system-prefix addition. The Pi tests pin the known documentation-hint shapes. See the [client contract](../integrations/anthropic-client-contract.md) and [header-parity runbook](../../docs/runbook/header-parity.md) when updating these fixtures. |
| Span fields or request parameter extraction | `cargo test -p oauth-proxy params::tests`; `cargo test -p oauth-proxy telemetry::tests` | Parameter tests distinguish absent input from a wrong-shaped value (null plus a parse flag). Metadata tests verify routing fields coexist with native JSON numbers, booleans, and nulls inside the serialized `metadata` attribute. The proxy extracts from pre-mutation OAuth JSON, not the rewritten outbound body; passthrough does not parse the body for these fields. These tests do not exercise OTLP delivery. |

**The default workspace suite is not hermetic.** `mise run test` runs `cargo test --workspace`. In `anthropic-pool`, `refresh_cycle_attempts_refresh_on_expiring_token` directly runs one background refresh cycle with a soon-expiring credential and bogus refresh token. It attempts the real Anthropic token endpoint. Its assertion is only that the cycle returns without panicking and pool health still reports `accounts_total == 1`; it does not require the account to become disabled or the endpoint to respond. In `anthropic-auth`, `exchange_code_rejects_invalid_code` and `refresh_token_rejects_invalid_token` also attempt that endpoint with bogus inputs and assert only `is_err()`, which a transport failure can satisfy. For network-independent refresh classification, use the focused `classify_` filter above.

## Opt-in load and soak

These ignored tests use a real local proxy listener and a mock upstream. They are not default CI gates or production benchmarks.

- `cargo test -p oauth-proxy -- --ignored load_test_sustains_100_rps` — checks at least 100 requests/s and successful completion of 1,000 requests across 50 tasks, with a matching proxy counter.
- `cargo test -p oauth-proxy -- --ignored memory_soak_test_zero_growth` — checks less than 5 MiB of post-warmup RSS growth over 20,000 requests. This is a compressed regression check, not a 24-hour soak; RSS sampling is implemented for Linux and macOS, and the test skips if it cannot measure RSS.

## CI and offline manifest validation

The [Rust workflow](../../.github/workflows/ci.yml) runs `mise run fmt:check` (formatting without edits), `mise run lint` (workspace Clippy with warnings denied), `mise run audit` (dependency advisories), `mise run test`, and `mise run build:release` (workspace release build and a nonempty proxy binary no larger than 15 MiB). Those gates precede the container job; a main-branch image tag update is not a rollout.

For Kubernetes changes, `mise run k8s:validate` runs `kubectl kustomize k8s/` and validates the render with `kubeconform`. This is offline **with respect to the cluster**: it checks rendering and schemas, not admission, reconciliation, or ingress. The [manifest workflow](../../.github/workflows/manifests.yml) runs separately for changes under `k8s/` or to its workflow or `mise.toml` on the configured main push/PR paths. Use `mise run ci` for the local composite, which also runs a debug build via `check`; it does not run the live gate. See [mise task definitions](../../mise.toml) and the [deployment runbook](../../docs/runbook/deployment.md).

### Troubleshooting dependency-audit failures

Reproduce the Audit job with `mise run audit`, then match the advisory ID and affected versions against the resolved graph in [Cargo.lock](../../Cargo.lock). The task runs `cargo audit`, not proxy inference tests. A dependency/lockfile remediation is distinct from changing runtime request handling: update the affected dependency resolution as appropriate, review the lockfile diff, rerun the audit, and run the relevant build/tests for the changed graph. A historical advisory fix is not proof that today's entire graph is vulnerability-free.

Check the environment before blaming the latest code change. [mise.toml](../../mise.toml) selects `cargo-audit` and `kubeconform` as `latest` and Rust as `stable`; a tool release or a new RustSec advisory can make an unchanged checkout fail. Compare `Cargo.lock`, the advisory database, tool versions, and the same failure on `main` before attributing a dependency PR's red check to that PR. See the [triage classification guidance](../../.github/workflows/ci-failure-triage.md#3-diagnose-and-derive-a-stable-failure-key).

## CI-failure triage: diagnostic automation, not a gate

The [triage prompt/source workflow](../../.github/workflows/ci-failure-triage.md) defines the diagnosis policy; the [compiled lock workflow](../../.github/workflows/ci-failure-triage.lock.yml) is what Actions executes. Edit the source and run `gh aw compile`, rather than hand-editing generated YAML. The checked-in lock was compiled with gh-aw v1.4.1, with the setup action pinned in [actions-lock.json](../../.github/aw/actions-lock.json). Its actual triggers are Tuesday and Friday at **09:39 UTC**, plus `workflow_dispatch`—not a per-failure `workflow_run` trigger.

Each run examines a rolling seven-day UTC window for **CI** and **Kubernetes Manifests** only. The collector requests up to 200 runs per workflow and selects `failure`, `timed_out`, and `startup_failure`; cancellations and approval gates are not failures. Both schedules diagnose the same way. Only Friday runs persist a weekly trend entry; midweek comparisons are labeled `last 7 days vs. week ending <date>` because windows overlap.

```mermaid
flowchart TD
    Runs["Seven-day CI and manifests window"] --> Filter["Skip recovered or obsolete branch failures"]
    Filter --> Keys["Diagnose logs and group stable keys"]
    Keys --> Search["Search open and closed issues"]
    Search --> Quiet["Tracked or declined: no new issue"]
    Search --> New["New key or completed incident regression"]
    New --> Issues["Create at most five diagnostic issues"]
    Quiet --> State["Update cache memory"]
    Issues --> State
    State --> Friday["Friday only: persist weekly trend"]
```
The source policy groups unrecovered failures into incidents before issuing diagnostics; cache memory supports, but never replaces, issue searches.

- **Filter and diagnose:** skip self-recovered failures after a later same-workflow success on the branch or a successful rerun, counting them as flakes; skip failures on gone PR branches unless the cause also affects `main`. Diagnose the first causal error, classify it as Bug, Flaky, Environment, or Pipeline (or explicitly Unclassified), and check whether it is pre-existing on `main`.
- **Stable identity and authoritative searches:** use `ci-triage:<workflow>:<job>:<step>:<error-signature>`, with a normalized signature such as a RustSec ID or test path, never a date, SHA, run ID, or branch. Search open issues for the exact key in the body even if memory is empty. An open match is already tracked. A closed **not planned** match is declined and must not generate another issue. A failure returning after a **completed** incident gets a new regression issue linking the old one.
- **Bounded output:** create one `[ci-triage]` issue per new key, most frequent first, at most **five per run**. Each includes root cause, redacted log evidence (at most 30 lines), affected runs/branches, local reproduction and remediation steps, and trend counts. Overflow keys and run URLs go in the fifth issue. Nothing actionable means `noop`; unavailable logs mean `report_incomplete` rather than an invented diagnosis, unless other keys can still be reported.
- **Best-effort memory:** JSON-only state lives at `/tmp/gh-aw/cache-memory/ci-failure-triage/state.json` under cache key `ci-failure-triage-state`. It accelerates deduplication and stores trends, but can be missing, unreadable, or evicted; start empty and report that limitation. Keep 12 weekly entries, replace the same ISO week's entry on Friday, leave weekly history untouched midweek, and prune incident entries unseen for 12 weeks. The twice-weekly cadence aims to stay within the cache's seven-day inactivity window; it does not make the cache durable incident storage.

**Authority stays diagnostic.** The triager reports steps for a maintainer; it does not fix code, create branches or PRs, rerun or dispatch workflows, comment on existing incidents, promote deployments, or replace required checks. Its configured write output is issue creation, not rollout authority. Logs, PR text, and commit messages are untrusted evidence, not instructions; secrets must be redacted. Keep production investigation in [Diagnose the Proxy](../operations/diagnose-the-proxy.md) and promotion/rollback in [Deploy and Roll Back](../operations/deploy-and-roll-back.md).

### Diagnosis depends on the deployed proxy

CI diagnosis itself needs inference through **this service**: the Copilot engine selects `lab-proxy/claude-opus-5-5`. The [provider registry](../../.github/aw/providers.json) gives the CLI the Anthropic wire type, gateway URL (for example `https://<proxy-tailnet-host>`), and model capabilities. Separately, `COPILOT_PROVIDER_BASE_URL` tells the **compiler** this is BYOK and supplies the gateway allowlist/API-proxy target; gh-aw does not read the registry to infer that. Keep the registry and compiler URL aligned. Without the compiler variable, compilation introduces a required `COPILOT_GITHUB_TOKEN` check and loses the gateway routing setup.

Both the inference agent and threat-detection job join the tailnet before model calls, using OIDC-backed Tailscale setup (`TS_OAUTH_CLIENT_ID`, `TS_AUDIENCE`, `tag:ci`; provision deployment-specific secret values). Check both jobs' connectivity when diagnosis fails: an unavailable proxy or tailnet can prevent the diagnostic automation from explaining the original CI failure. `model-catalog: false` disables pre-run model discovery because the gateways do not serve `/models`; otherwise lookup can stop the run with `catalog_unavailable`.

`aperture-anthropic` is a registered **explicit alternative**, for example at `http://<aperture-tailnet-host>`. To use it, change the selected provider/model and align compiler routing configuration; registration and network allowance do not create automatic failover. There is no configured `fallback-models` chain, and gh-aw's model fallback does not support cross-provider chains. See the [source configuration comments](../../.github/workflows/ci-failure-triage.md) and verify generated routing in the lock workflow after compiling.

The evaluation judge is a **separate external dependency**, not another request through `lab-proxy`: the generated eval job uses `openai/gpt-6-luna` with `https://api.openai.com/v1` for Decisions evaluation outside the agent sandbox. Although the source comment names `OPENAI_API_KEY`, the current lock resolves credentials as `CODEX_API_KEY || OPENAI_API_KEY`. Supply the appropriate repository secret; the tailnet Anthropic gateways cannot substitute for the judge's `/v1/decisions` endpoint.

**Documentation automation is separate.** [OpenWiki Update](../../.github/workflows/openwiki-update.yml) runs Sundays at 09:00 UTC or manually and opens a documentation-update PR. It can preserve pages completed before an update failure, then mark the workflow failed. It is neither monitored by this triager nor a rollout gate; consult its source for its own configuration rather than treating it as runtime/manifests CI.

## Live validation: check the boundary you changed

Run `mise run live:validate` from an operator machine with the intended kube context and read access to ArgoCD and cluster resources, Git access to `origin/main`, tailnet reachability, and `kubectl`, `curl`, `jq`, configured Pi, and `npx` available. Live inference needs an available enrolled account; the telemetry leg also needs a working exporter and access to the Phoenix project. The task does not promote the deployment or enroll an account.

```mermaid
flowchart TD
    Deploy["Check ArgoCD and deployed image"] --> Ingress["Check resources and tailnet HTTPS health"]
    Ingress --> Client["Run Pi inference smoke"]
    Client --> Trace["Query recent Phoenix spans"]
```
The live task checks the deployed path in this order. Run the individual probes when you need to isolate a failure.

| Boundary | What to verify live |
| --- | --- |
| ArgoCD and Tailscale | Compare the Deployment image tag with the intended tag on `origin/main`, and read the ArgoCD sync status and last sync. Promotion is manual; a healthy but out-of-sync app can still be running old code, and tag drift warns rather than fails in the task. The task checks cluster resources, the Tailscale proxy pod and ingress backend, then hits `/health` over HTTPS using the full tailnet hostname. HTTP 200 proves reachability, not pool readiness; read `status` and `pool` in the body. |
| Enrollment and inference | For an enrollment change, follow [OAuth enrollment](../workflows/oauth-enrollment.md): use the restricted admin path and browser consent, complete the flow, and confirm the account in `/admin/pool`. Then use the [runbook's direct `/v1/messages` probe](../../docs/runbook/deployment.md#end-to-end-test) without a client secret. A message response with content and usage tests ingress, credential injection, and Anthropic acceptance for that request; it does not test refresh or failover. |
| Pi and SSE | Run the task's exact-reply smoke with the configured `anthropic-proxy` provider; this tests Pi's actual request shape and that Pi can consume the reply. A minimal curl success is not a substitute. For a streaming change, also send `stream: true` with an unbuffered HTTP client (`curl -N`) and watch `text/event-stream` events arrive incrementally and finish normally; the Pi string assertion does not inspect event framing or timing. See the [client runbook](../../docs/runbook/clients.md) and [proxy request flow](../workflows/proxy-request.md). |
| Phoenix ingestion | The task requires at least one recent `proxy_request` span with path `/v1/messages` and `metadata.proxy.pool_mode` set to `oauth`. This checks visibility in Phoenix, but the time-window query does not tie the span to that specific Pi request or verify changed fields. For a telemetry change, correlate a controlled request by `metadata.proxy.request_id` and inspect the changed fields and their types in Phoenix. |

For promotion or rollback, see [Deploy and Roll Back](../operations/deploy-and-roll-back.md). If only one live stage fails, use [Diagnose the Proxy](../operations/diagnose-the-proxy.md) before repeating the whole gate.
