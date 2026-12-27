---
type: validation guide
title: Validation and Safe Change Gates
description: Map proxy changes to focused local regressions, release-policy and manifest gates, CI benchmark evidence, and bounded agent automation. Separate source checks from live deployment, Anthropic acceptance, and Phoenix visibility.
tags: [testing, validation, proxy, oauth, telemetry, kubernetes, ci]
verified:
  - by: openwiki/0.11.0
    at: 2026-12-27T15:53:24.397Z
sources:
  - id: openwiki-source-14fcfeee91981c7294f136c3
    resource: repo://.agents/skills/agentic-workflows/SKILL.md
  - id: openwiki-source-4d259fc7f98c8f971718ac20
    resource: repo://.github/workflows/agentic-locks.yml
  - id: openwiki-source-5674eab2f3d92a7838973bb1
    resource: repo://.github/workflows/ci-bench.yml
  - id: openwiki-source-ff41e795bd69490f19c541dd
    resource: repo://.github/workflows/ci-failure-triage.lock.yml
  - id: openwiki-source-7e557f213bd767975baa4dce
    resource: repo://.github/workflows/ci-failure-triage.md
  - id: openwiki-source-45eeef5191adf8863da38662
    resource: repo://.github/workflows/ci-stats.yml
  - id: openwiki-source-164e2da859b5277df81c7d94
    resource: repo://.github/workflows/ci.yml
  - id: openwiki-source-bcb8af6ef9f61f8f2d672f0c
    resource: repo://.github/workflows/copilot-setup-steps.yml
  - id: openwiki-source-1fc37e33d01a7200a7bd9790
    resource: repo://.github/workflows/manifests.yml
  - id: openwiki-source-6d4b4e707b8d60b6ccfa3425
    resource: repo://.github/workflows/openwiki-update.yml
  - id: openwiki-source-af524729ce28fd8758122104
    resource: repo://.github/workflows/repo-assist.lock.yml
  - id: openwiki-source-05bdb3714010f18bcb185276
    resource: repo://.github/workflows/repo-assist.md
  - id: openwiki-source-8037e2358a2c4f9b2c722a11
    resource: repo://AGENTS.md
  - id: openwiki-source-16e6e7418602542c69565bde
    resource: repo://Cargo.lock
  - id: openwiki-source-651d1fb6c9e49916a916ab51
    resource: repo://Cargo.toml
  - id: openwiki-source-2b99d82ac13689479111e524
    resource: repo://crates/anthropic-auth/Cargo.toml
  - id: openwiki-source-a68657f2e9f62ccb5e5dd7d1
    resource: repo://crates/anthropic-auth/src/credentials.rs
  - id: openwiki-source-b1d6d4c402655017c5a9b1e7
    resource: repo://crates/anthropic-auth/src/token.rs
  - id: openwiki-source-b43b73a616ed93f754de4d78
    resource: repo://crates/anthropic-pool/src/mock_token_endpoint.rs
  - id: openwiki-source-ec887a3675112afd94d6663b
    resource: repo://crates/anthropic-pool/src/pool.rs
  - id: openwiki-source-1b45624694f39f2a3c659d33
    resource: repo://crates/anthropic-pool/src/refresh.rs
  - id: openwiki-source-e08cfe4f5c56b4cdbf4613f5
    resource: repo://docs/runbook/accounts.md
  - id: openwiki-source-67e61ec6580967608edcffb9
    resource: repo://docs/runbook/clients.md
  - id: openwiki-source-e9f07ce7cfa9ec73eb1d49cb
    resource: repo://docs/runbook/deployment.md
  - id: openwiki-source-273b8b64d84e3854a41af2ed
    resource: repo://evals/repo-assist/README.md
  - id: openwiki-source-0f24cfd890095b5ea1b2b4f6
    resource: repo://evals/repo-assist/test_grade.py
  - id: openwiki-source-7384af88823ba80150ef7049
    resource: repo://k8s/deployment.yaml
  - id: openwiki-source-72b5d686f860ea86c8592080
    resource: repo://mise.toml
  - id: openwiki-source-b14dda5105e05824f45f15d6
    resource: repo://scripts/ci-bench/measure.sh
  - id: openwiki-source-3b773714d652ae7845a5aff6
    resource: repo://scripts/ci-bench/report.py
  - id: openwiki-source-937ad801bbfe3276b2018810
    resource: repo://scripts/ci-bench/test_report.py
  - id: openwiki-source-e360b8cb591a03eac7ff1312
    resource: repo://scripts/ci-stats/test_report.py
  - id: openwiki-source-c0143ada32d3e1da0867c7b9
    resource: repo://scripts/image-publication.sh
  - id: openwiki-source-09b96128fe74d5d0332a5b44
    resource: repo://scripts/pin-image.sh
  - id: openwiki-source-ffcaf3c93de0711605d6b843
    resource: repo://scripts/push-image-pin.sh
  - id: openwiki-source-f15dc06ef954840a69de9546
    resource: repo://scripts/test-image-publication.sh
  - id: openwiki-source-86cb875d1959ad1deadaa9d0
    resource: repo://scripts/test-push-image-pin.sh
  - id: openwiki-source-38a1bd773a03afba79317534
    resource: repo://services/oauth-proxy/Cargo.toml
  - id: openwiki-source-12c638addc0c5618eddcb3ee
    resource: repo://services/oauth-proxy/src/admin.rs
  - id: openwiki-source-c0563a6d9ba77c0a588dd047
    resource: repo://services/oauth-proxy/src/bodyless_and_rejection_tests.rs
  - id: openwiki-source-d3bd7a03738f70416156dc9b
    resource: repo://services/oauth-proxy/src/main.rs
  - id: openwiki-source-74ef110b1894f3dbb2c2d3b8
    resource: repo://services/oauth-proxy/src/metrics.rs
  - id: openwiki-source-29bcf00f6acd22f879896896
    resource: repo://services/oauth-proxy/src/params_tests.rs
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

# Validation and Safe Change Gates

Start with the smallest check that can fail for the change. A local upstream can reproduce a quota response or a stalled stream without a real account; it cannot tell you whether Anthropic accepts the deployed request or whether Phoenix receives the span. Conversely, a live success does not exercise the failure cases pinned by local tests.

## Choose and report the gate

Follow [AGENTS.md](../../AGENTS.md): reproduce a bug with a failing test at the layer that owns the behavior **before** changing the implementation. If the old signature prevents compilation, report that compile failure accurately rather than claiming an observed failing assertion. Use deterministic local HTTP mocks, inert credentials, and placeholder deployment details; do not add default tests that contact Anthropic, Kubernetes, or tailnet infrastructure.

While iterating, run focused tests; before finalizing ordinary source changes, run `mise run check`. Dependency, release, Docker, and Kubernetes changes escalate to `mise run ci`, plus the separate shell/render gates relevant below. In the PR’s **Verification** section, record each command, its outcome, and where it ran (cloud session, MacBook Pro, Mac Studio, or GitHub runner). Quote warnings or blocked checks and say what blocked them and where they can run. Name any live behavior still unverified. A source review or a configured workflow is not an executed check. This page describes checks from source; this refresh did not run Rust tests, workflow jobs, grader proofs, or live probes.

Get explicit maintainer approval **before adding any new direct dependency**, including build/dev dependencies. Explain why existing dependencies, local code, and the standard library are insufficient, and document footprint and maintenance tradeoffs in the PR. Routine updates to existing dependencies follow normal review, with relevant transitive additions/removals called out.

## Default tests: change-to-test matrix

Run from the repository root. For rows listing test names rather than commands, use `cargo test -p oauth-proxy <test-name>` with one filter per run. The [proxy HTTP tests](../../services/oauth-proxy/src/main.rs) commonly call the Axum router in process and use a real loopback connection to a fake upstream. They need permission to bind loopback sockets, not Kubernetes access or enrolled accounts.

| Change | Focused check | What a pass proves |
| --- | --- | --- |
| Forwarding, headers, or body | `proxy_injects_headers_and_forwards`, `proxy_forwards_request_body_to_upstream`, `proxy_query_string_forwarded_to_upstream`, `proxy_strips_hop_by_hop_from_response` | The loopback upstream sees the expected request mutations, body, and query; hop-by-hop response headers are not forwarded. |
| OAuth bodyless discovery | `oauth_bodyless_get_forwards_empty_body_with_oauth_headers`, `oauth_bodyless_head_forwards_empty_body_with_oauth_headers_and_get_supports_failover` | Empty GET and HEAD forward zero bytes with OAuth headers, replacing client auth and stripping client keys. GET preserves its query. HEAD returns an empty body and the upstream response header. A quota 429 on GET switches accounts while both GET attempts remain zero-byte requests. |
| JSON rejection ordering | `oauth_non_empty_get_parses_json_and_rejects_malformed_json`, `oauth_empty_post_rejected_locally_and_logged_at_warn` | A non-empty GET still parses JSON: `{}` forwards, malformed JSON returns 400 without another upstream call. Empty POST returns 400 even with an empty pool, proving rejection precedes account selection. Rejections increment the error counter. |
| Body limits and rejection diagnostics | `oversized_body_rejected_and_logged_at_warn`; the rejection tests above | A body larger than `MAX_BODY_SIZE` returns **400**, not 413, with reason `body_read_error`. Invalid JSON uses `invalid_json`. JSON WARN logs contain status, numeric `latency_ms`, and request-span context; the malformed-prompt sentinel must not appear in logs. |
| Error-exit log fields | `error_exits_include_status_and_latency_ms_in_logs` | Empty-pool preparation logs ERROR with status 503 and latency; final quota exhaustion logs WARN with status 429, latency, and failover count. These are local structured-log checks, not Phoenix ingestion checks. |
| OAuth quota failover | `oauth_provider_quota_failover`, `oauth_provider_permanent_error_returns_immediately`, `oauth_provider_pool_exhausted_returns_503` | A quota-shaped 429 can lead to a second upstream call and success; an inference 401 returns after one call. Despite its name, the last test asserts that a one-account request returns the upstream **429** at the attempt limit, not that it returns 503. |
| Initial response timeout vs. stalled body | `proxy_retries_timeout_exactly_three_attempts`, `proxy_resends_body_on_timeout_retry`, `proxy_does_not_retry_non_timeout_errors`, `proxy_stream_idle_timeout_terminates_stalled_stream` | Before response headers, a timeout gets three attempts and ends in 504 if all time out; retries can resend the body, while a connection failure gets one attempt and a 502. After HTTP 200, the idle-stream test receives both mock SSE chunks and then finishes without waiting for the upstream socket to close. |
| Admin PKCE state and route isolation | `cargo test -p oauth-proxy admin::tests` | Init puts `code=true` and a random state distinct from the account ID in the authorization URL. Completion rejects missing, unknown, expired, or mismatched state/account input before token exchange and consumes a found state even on account mismatch. The isolation test checks that `/v1/messages` is a 404 on the **admin router**; it does not probe a deployed network boundary. In the binary, enabled OAuth admin routes are served on a separate listener. |
| Credential storage and refresh classification | `cargo test -p anthropic-auth credentials::tests`; `cargo test -p anthropic-auth classify_` | Temporary-directory tests cover cold start and save/reload; `update_token_persists_across_reload` checks the rotated access/refresh pair and expiry, `remove_persists_across_reload` checks removal without losing the other account, and `load_rejects_malformed_file_without_overwriting_it` requires a parse error and preservation of the malformed bytes. On Unix, `file_permissions_are_0600` checks the persisted file; `temp_file_is_private_before_tokens_are_written` checks both fresh and stale `0644` temporary files are empty and `0600` before the caller writes tokens. These are local filesystem checks, not PVC, crash-durability, or non-Unix permission evidence. Pure classifiers distinguish HTTP 401/403 or JSON `invalid_grant` (including HTTP 400) from ordinary 400s, 429s, and 5xx responses without `invalid_grant`. The background cycle disables on permanent rejection, leaves state unchanged on transient failure, and attempts to persist the returned token pair and expiry on success. |
| Inline refresh and account selection | `cargo test -p anthropic-pool inline_refresh_` | A loopback token response returns the refreshed access token and updates the stored pair and millisecond expiry. HTTP 400 `invalid_grant` disables that account and selects the valid fallback; a 503 skips it for this scan but leaves it available with unchanged credentials. |
| Background refresh lifecycle | `cargo test -p anthropic-pool refresh_cycle_`; `cargo test -p anthropic-pool refresh_resumes_` | Success updates the stored pair and expiry; permanent rejection disables; transient failure retains state and tokens. Valid tokens and disabled accounts send no refresh. Re-adding a disabled ID resumes refresh; cooling-down accounts still refresh. These are cycle-level checks, not production scheduler timing evidence. |
| Pool-gauge synchronization | `cargo test -p oauth-proxy sync_pool_account_status_`; `cargo test -p oauth-proxy metrics_endpoint_` | Scrapes derive status gauges from pool health, zero all statuses for removed accounts, and expose build info before traffic. A stalled health provider must not hang the scrape: the handler waits at most one second, then serves existing series, which may be stale. Unit snapshot and endpoint tests cover this, not a live Prometheus scrape. |
| SSE inspection and encoding gaps | `cargo test -p oauth-proxy sse_inspect::tests`; `proxy_records_in_stream_overloaded_error_without_altering_body`; `proxy_counts_uninspectable_sse_outside_upstream_errors` | Split events, CR/LF variants, bounded error kinds and gzip inspection preserve outbound bytes. An early HTTP-200 overload is counted as an upstream stream error without rewriting HTTP status/body. Unsupported `br` and corrupt gzip pass through and report an inspection gap, not an upstream error. Inspection stops after the first error, `message_start`, or 8 KiB decoded data; it is not full-stream validation. |
| Anthropic request identity and mutations | `cargo test -p oauth-proxy --test inc_2026_001_seam`; for Pi prompt changes, `cargo test -p oauth-proxy sanitize_pi_documentation_block` | The incident seam runs the real `prepare_request` twice with inert, unexpired credentials and a frozen client fixture, without sending inference. It pins the captured User-Agent, absence of the retired billing header, client credential replacement, beta union and deduplication, and body preservation except for the expected system-prefix addition. Pi tests pin both the legacy documentation paragraph and the newer `<docs>…</docs>` hint shape. |
| Span fields or request parameter extraction | `cargo test -p oauth-proxy params::tests`; `cargo test -p oauth-proxy telemetry::tests` | Parameter tests distinguish absent input from a wrong-shaped value (null plus a parse flag). Metadata tests verify routing fields coexist with native JSON numbers, booleans, and nulls inside the serialized `metadata` attribute. The proxy extracts from pre-mutation OAuth JSON, not the rewritten outbound body; passthrough does not parse the body for these fields. These tests do not exercise OTLP delivery. |

SSE inspection observes a copy while forwarding each original chunk unchanged and in order. It records only bounded error types, not event messages. Its metric/log outcome arrives while the body is consumed; the request span was finalized at response headers, so an HTTP-200 stream error does not retroactively mark that span failed or trigger account failover. Encoding gaps increment `proxy_sse_uninspected_total`, separately from `proxy_upstream_errors_total`.

The bodyless/rejection cases live in [bodyless_and_rejection_tests.rs](../../services/oauth-proxy/src/bodyless_and_rejection_tests.rs); run the whole group with `cargo test -p oauth-proxy bodyless_and_rejection_tests`. The [request path](../../services/oauth-proxy/src/proxy.rs) skips JSON parsing only for **empty GET/HEAD** in OAuth mode, not arbitrary malformed bodies.

### Synthetic seam versus upstream acceptance

The [INC-2026-001 seam](../../services/oauth-proxy/tests/inc_2026_001_seam.rs) currently pins `claude-cli/2.1.332 (external, sdk-cli)`, captured from genuine Claude Code on 2026-12-05. It also protects `anthropic-version: 2023-06-01`, `x-app: cli`, browser-access compatibility, the frozen beta union, and unchanged model/messages/stream and whole body except the required system addition. Both sanitized observations must agree and all protections must pass. Keep fixtures **synthetic-only**: never insert real tokens, serialize the credential store, or dump the full credential-bearing header map. The test prints only allowlisted identity headers and protection booleans.

A seam pass proves deterministic local mutation, **not live Anthropic acceptance**. When updating identity, use the [client contract](../integrations/anthropic-client-contract.md) and [header-parity runbook](../../docs/runbook/header-parity.md), then use the separately authorized live inference and actual-client smoke checks below if the change requires live evidence.

**Token regressions now use local endpoints, not bogus requests to Anthropic.** Run `cargo test -p anthropic-auth token::tests` for exchange/refresh wire and classifier tests; use the pool filters above for [account-pool](../concepts/account-pool.md) lifecycle behavior. `mise run test` still runs `cargo test --workspace`, but the former `refresh_cycle_attempts_refresh_on_expiring_token` smoke has been replaced by deterministic success/permanent/transient checks. The auth rejection tests inject loopback responses and require `TokenExchange` containing HTTP 400 for an invalid code and `InvalidCredentials` for refresh `invalid_grant`, rather than accepting any transport error. `exchange_code_sends_pkce_form_and_parses_tokens` checks the complete PKCE form (including state, client ID and redirect URI) and parsed tokens; the refresh rejection test checks its grant form too.

The pool's [mock token endpoint](../../crates/anthropic-pool/src/mock_token_endpoint.rs) records bodies before replying, bypasses environment proxies, and uses a five-second client timeout. Endpoint injection on `Pool` is test-only; production still defaults to `TOKEN_ENDPOINT`. These checks need loopback binding, not hosted browser consent, vendor availability, or real refresh credentials. Do not infer hosted consent or current vendor acceptance from them.

## Opt-in load and soak

These ignored tests use a real local proxy listener and a mock upstream. They are not default CI gates or production benchmarks.

- `cargo test -p oauth-proxy -- --ignored load_test_sustains_100_rps` — checks at least 100 requests/s and successful completion of 1,000 requests across 50 tasks, with a matching proxy counter.
- `cargo test -p oauth-proxy -- --ignored memory_soak_test_zero_growth` — checks less than 5 MiB of post-warmup RSS growth over 20,000 requests. This is a compressed regression check, not a 24-hour soak; RSS sampling is implemented for Linux and macOS, and the test skips if it cannot measure RSS.

## CI and manifest validation

The [Rust workflow](../../.github/workflows/ci.yml) maps tasks to separate jobs:

| Job | Local entrypoint | Gate |
| --- | --- | --- |
| Lint | `mise run fmt:check`; `mise run lint` | Non-editing `cargo fmt --all --check`, then workspace Clippy with warnings denied. |
| Audit | `mise run audit` | `cargo audit` against resolved dependencies. |
| Test | `mise run test` | Default `cargo test --workspace`, including local token-endpoint regressions but excluding ignored tests. |
| Build | `mise run build:release` | Workspace release compilation; `target/release/anthropic-oauth-proxy` must exist, be nonempty, and be at most **15,728,640 bytes (15 MiB)**. |
| Image publication policy | `scripts/test-image-publication.sh`; `scripts/test-push-image-pin.sh` | Scratch-Git tests, then an explicit fail-closed publication decision from event/ref and the full pushed range. |
| Docker | Inspect/build the `Dockerfile` | Depends on Lint, Audit, Test, Build **and Image publication policy**. It builds even when publication is false; registry login and push require the policy output `true`. |
| Update K8s Tag | Inspect the pin commit/push | Main pushes with publication `true` only, after Docker. Pins both tag and pushed digest through `scripts/push-image-pin.sh`; this is not deployment promotion. |

CI watches main pushes, `v*` tags, and PRs to main. Its push/PR ignore lists exclude Markdown, `k8s/**`, `openwiki/**`, `specs/**`, `LICENSE`, `renovate.json`, `.gitignore`, `loop.sh`, and the manifest workflow. Do not assume a documentation-only or manifest-only change ran Rust checks.

For Kubernetes changes, `mise run k8s:validate` runs `kubectl kustomize k8s/` and validates the render with `kubeconform`. This is offline **with respect to the cluster**: it checks rendering and schemas, not admission, reconciliation, or ingress. The separate [manifest workflow](../../.github/workflows/manifests.yml) runs **Validate K8s Manifests** for changes under `k8s/` or to its workflow, `mise.toml`, or `scripts/pin-image.sh` on main pushes/PRs to main. It additionally runs `scripts/pin-image.sh --check` with a synthetic tag/digest on a scratch copy, requiring the rendered Deployment image to be digest-pinned without modifying the checkout. `kubectl` is a prerequisite for rendering; the pin check also requires **standalone `kustomize`** for `kustomize edit set image`. Neither executable is provisioned by the `[tools]` section of `mise.toml`; ensure they are on `PATH` rather than assuming `mise install` supplies them. Use `mise run ci` for the local composite: `check`, `audit`, `build:release`, and `k8s:validate`. `check` also runs a debug build. Despite its name, the composite does **not** run Docker, shell publication/pin-race tests, the manifest workflow's extra pin-render check, CI bench, agent execution, or the live gate. Run the relevant extra checks explicitly. See [mise tasks](../../mise.toml) and the [deployment runbook](../../docs/runbook/deployment.md).

### Publication policy and pin-race regressions

Passing Rust CI is not permission to publish. [image-publication.sh](../../scripts/image-publication.sh) publishes for explicit `v*` tag pushes, or main pushes whose **whole before/after range** changes `Dockerfile`, `.dockerignore`, `Cargo.toml`, `Cargo.lock`, `crates/`, or `services/oauth-proxy/`, excluding Markdown. CI-only changes still build Docker but do not publish or update the Kubernetes pin. PRs never publish. Missing comparison history or a failed diff fails closed rather than guessing.

Run both shell suites when changing release policy:

```bash
scripts/test-image-publication.sh
scripts/test-push-image-pin.sh
```

The [publication suite](../../scripts/test-image-publication.sh) covers multi-commit ranges, deletions, docs inside image-input directories, tags, PRs, missing history, and alignment with Docker's explicit `COPY` inventory. The [pin-race suite](../../scripts/test-push-image-pin.sh) uses a scratch origin and a fake pin writer: it verifies plain pins, rebuilding the pin atop concurrent CI/docs-only pushes without overwriting them, standing down for newer runtime inputs (including mid-run races), persistent-contention failure, rewritten-history rejection, idempotent reruns, and policy-error propagation. It does not contact GHCR, ArgoCD, or Kubernetes; the manifest pin-render check covers the real pin writer separately.

```mermaid
flowchart TD
    Checks["Lint, audit, test, release build"] --> Docker["Docker build"]
    Policy["Shell regressions and publication decision"] --> Docker
    Docker --> Allowed{"Publish policy true?"}
    Allowed -->|No| Stop["Validation only"]
    Allowed -->|Yes| Push["Push image and capture digest"]
    Push --> Main{"Main push?"}
    Main -->|No| Tag["Tag release without K8s pin"]
    Main -->|Yes| Pin["Race-safe tag and digest pin on main"]
    Pin --> Manual["Manual ArgoCD promotion"]
```
*Docker validation is broader than publication; even a committed image pin does not promote the live deployment.*

### CI benchmark evidence

[CI bench](../../.github/workflows/ci-bench.yml) is manual, and also runs for PRs touching its workflow or `scripts/ci-bench/**`. It compares Cargo environment variants of the Test job, not proxy throughput. Normal Rust CI sets `CARGO_PROFILE_DEV_DEBUG=0`; release compilation is unaffected by that dev-profile override. See the [benchmark audit](../../docs/audits/CI_DEV_DEBUGINFO_2026-12-09.md) for the motivation and historical measurements rather than treating those numbers as a fresh hosted result.

Each variant/repetition gets a **cold job**, saving a run/attempt/variant/rep-specific rust-cache, followed by a separate **warm job** restoring that exact key with saving disabled. Variant environment is applied before cache-key hashing. Keep cold target size, restored uncompressed cache content, test-command wall time, and Cargo’s compile time separate. None measures compressed cache transfer size or end-to-end workflow duration.

Inputs accept space-separated restricted `CARGO_*=value` pairs. Incremental settings (`CARGO_INCREMENTAL`, `CARGO_BUILD_INCREMENTAL`, `CARGO_PROFILE_*_INCREMENTAL`) and relocation (`CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR`, `CARGO_HOME`) are rejected: rust-cache forces incremental off and assumes the cached target location. Repetitions are 1–15, default 10. The [reporter](../../scripts/ci-bench/report.py) requires **at least five samples per variant per metric** before any “proven” verdict, and a 95% bootstrap interval wholly below/above zero or inside ±5% for equivalence. Five is necessary, not sufficient; otherwise the result is inconclusive.

Sanity checks require every planned cold/warm result, successful tests, no cold cache hits, exact warm hits, and parseable compile times. Reports go to the job summary and artifacts; PR commenting is best-effort and skipped for fork PRs. A denied bot-token comment must not mask evidence failure: the comment step uses `continue-on-error`, and the final sanity-check failure remains authoritative.

Run `python3 -m unittest discover -s scripts/ci-bench -v` after changing the reporter. The fixed cases check that failed runs or cache mismatches do not feed verdicts, small samples remain inconclusive, and a zero baseline produces no percentage verdict and fails report sanity.

### CI stats: timing observed runs

[CI stats](../../.github/workflows/ci-stats.yml) reads GitHub PR and Actions history rather than running a controlled Cargo comparison. It runs manually (14-day default) or on PRs touching the stats workflow or helpers. It runs `python3 -m unittest discover -s scripts/ci-stats -v` before producing Markdown and JSON reports. [The offline tests](../../scripts/ci-stats/test_report.py) distinguish runner queue time and the critical path from work that ran in parallel, exclude partial reruns from wall timing while counting their runner time, and distinguish approval wait, green-to-merge on the final head, and time since the first green before a rebase. Use it to diagnose observed latency, not to certify a Rust change or infer that a Cargo setting caused an improvement.

### Troubleshooting dependency-audit failures

Reproduce the Audit job with `mise run audit`, then match the advisory ID and affected versions against the resolved graph in [Cargo.lock](../../Cargo.lock). The task runs `cargo audit`, not proxy inference tests. A dependency/lockfile remediation is distinct from changing runtime request handling: update the affected dependency resolution as appropriate, review the lockfile diff, rerun the audit, and run the relevant build/tests for the changed graph. A historical advisory fix is not proof that today's entire graph is vulnerability-free.

Review the shared [workspace constraints](../../Cargo.toml), the [proxy manifest](../../services/oauth-proxy/Cargo.toml), and the [auth manifest](../../crates/anthropic-auth/Cargo.toml), not just a transitive package name. Current examples for reproducing the build/test/audit graph are:

| Area | Workspace requirement | Committed `Cargo.lock` resolution |
| --- | --- | --- |
| OpenTelemetry API, SDK, OTLP | `opentelemetry = "0.33"`, `opentelemetry_sdk = "0.33.0"`, `opentelemetry-otlp = "0.33"` (gRPC/trace features) | API, SDK, OTLP and `opentelemetry-proto` resolve to `0.33.1`. |
| Tracing bridge | `tracing-opentelemetry = "0.34"` | `0.34.0` |
| Auth hashing dependency | `sha2 = "0.11"` | `sha2 0.11.3`, depending on `digest 0.11.3` |
| Encoding | `base64 = "0.23"` | Auth uses `0.23.1`; `0.22.1` remains through dependencies such as `hyper-util` and `tonic`. Multiple versions are not by themselves a resolution failure. |

The SDK comment still records the historical `>= 0.32.1` GHSA floor and explicitly says that advisory is not in RustSec; it is **not** the current requirement. `cargo audit` alone cannot establish coverage of every advisory source. Inspect duplicate versions and reverse dependencies without rewriting the lockfile, for example:

```bash
cargo tree --locked -d
cargo tree --locked -i opentelemetry_sdk
cargo tree --locked -i sha2
cargo tree --locked -i base64@0.22.1
cargo tree --locked -i base64@0.23.1
cargo test --locked -p anthropic-auth
cargo test --locked -p oauth-proxy telemetry::tests
```

These are reproduction checks to run, not results from this documentation refresh. The auth tests check functional compatibility; telemetry metadata/no-layer tests do not exercise exporter delivery. Dependency version movement establishes neither changed cryptographic security nor successful live Phoenix ingestion.

Check the environment before blaming the latest code change. `mise.toml` selects `cargo-audit` and `kubeconform` as `latest` and Rust as `stable`; a tool release or a new RustSec advisory can make an unchanged checkout fail. Compare `Cargo.lock`, the advisory database, tool versions, and the same failure on `main` before attributing a dependency PR's red check to that PR. See the [triage classification guidance](../../.github/workflows/ci-failure-triage.md#3-diagnose-and-derive-a-stable-failure-key).

## Bounded repository automation: CI Failure Triage and Repo Assist

### Author, compile, then inspect the executable policy

Edit [ci-failure-triage.md](../../.github/workflows/ci-failure-triage.md) or [repo-assist.md](../../.github/workflows/repo-assist.md), then run `gh aw compile` and review the corresponding [triage lock](../../.github/workflows/ci-failure-triage.lock.yml) or [Repo Assist lock](../../.github/workflows/repo-assist.lock.yml). Do not hand-edit generated YAML. Compilation validates/generates workflow configuration; it does not prove model connectivity, authorize a dispatch, or run Rust gates. Before execution, inspect generated triggers, permissions, network/API-proxy targets, safe-output handler configuration, memory validation, and eval credentials. The [repository skill pointer](../../.agents/skills/agentic-workflows/SKILL.md) directs maintainers to the current upstream gh-aw authoring skill.

[Agentic Workflow Locks](../../.github/workflows/agentic-locks.yml) covers workflow Markdown and lock changes on main pushes and PRs to main, independently of Rust CI. It requires one `compiler_version` across the lock headers, installs that CLI, and recompiles with `gh aw compile --purge --no-check-update`. The compile must succeed and explicitly report **0 warnings**, including when the engine-release age check cannot be verified. The job compares the first metadata line (including source hashes) for committed and regenerated locks; it deliberately does not compare the bodies, where Renovate updates executable action pins. A pass is evidence of source/lock consistency, not a review of the executable jobs. Review actual `uses:` steps and generated policies separately; compiler metadata and embedded manifests do not establish what executed.

[Copilot Setup Steps](../../.github/workflows/copilot-setup-steps.yml) sets up the Copilot environment on manual dispatch or pushes changing its definition or lock YAML. It uses read-only contents permission and non-persisting checkout credentials. Like the lock gate, it reads a common compiler version from the committed headers and passes it to `setup-cli`; the setup action’s own pin is independent of that CLI version. Setup is not evidence of Rust tests or live model success.

Repo Assist sets `max-daily-ai-credits: 20K`, compiled as `GH_AW_MAX_DAILY_AI_CREDITS: "20000"`. Its source explains that BYOK does not report AI Credits, so the guardrail charges a 1K fallback estimate per agent run (roughly twenty runs per rolling 24 hours, not metered vendor spend). Do not confuse this daily guardrail with the separate generated per-run `GH_AW_MAX_AI_CREDITS` default of 1000.

| Boundary | CI Failure Triage | Repo Assist |
| --- | --- | --- |
| Activation | Compiled schedule Tuesday/Friday **09:39 UTC**, plus manual dispatch; not `workflow_run`. | Daily schedule, manual command input, and `/repo-assist` activation. Command mode is exclusive, not followed by scheduled task work. |
| Work | Diagnose unrecovered failures from CI and Kubernetes Manifests only; no builds/installs in its GitHub-only diagnostic network. | Three weighted tasks with local fallbacks and a bounded generic sweep; explicit `rust` network allowance permits Rust dependency/tool access. |
| Trust and writes | Untrusted logs/PR text/commit messages are evidence only; redact secrets. Diagnostic issue creation is capped at five. No fixes, PRs, existing-incident comments, reruns, dispatches, or deployment promotion. | GitHub tools now configure `min-integrity: none` in source and compiled proxy policies, permitting examination/commenting across issues and PRs. This broadens read trust, not merge authority. Safe outputs allow bounded comments, allowlisted labels, new issues and updates to its own prefixed issues, **one review-ready PR** per run, and up to **four** pushes to PR branches owned by the Repo Assist app. PR titles do not carry the old `[repo-assist]` prefix; issue titles retain it. Maintainers decide whether to merge. |
| Code boundary | Remediation steps for humans, never applying them. | Both PR outputs exclude `openwiki/**` and explicitly allow workflow-file changes via the configured GitHub App, whose installation needs Workflows write permission. PR creation requests review for protected files; branch updates use the `allowed` protected-file policy and enforce app authorship. README and CHANGELOG are excluded from protection. Workflow changes can run in CI before human review: review the workflow diff and its credential exposure, not just a green check. |
| Persistence | Best-effort JSON cache, not durable incident storage. | Git-backed `memory/repo-assist-memory`, exactly one schema-validated `notes.json`. |

**Scheduled capacity is enforced twice for Repo Assist.** At four or more open PRs authored by `basher83-repo-assist[bot]`, task selection switches to maintenance-only Tasks 6, 1, and 2 and no new PRs. Before processing safe outputs, a scheduled-only generated pre-step recounts live open PRs by that app and rejects a batch when open plus requested exceeds four. Manual/command runs still have the one-new-PR-per-run limit, but not that scheduled-only capacity check. PR descriptions must disclose AI authorship and report build/format/lint/test status; failures caused by the change block PR creation, while infrastructure failures must be documented.

Repo Assist memory has 64 KiB file/patch limits and one-file JSON restrictions. Its validator checks exact version-1 keys (`cursors`, `issues`, `fixes`, `checks`, `completed_actions`, `priorities`, plus `version`), bounded arrays/text, valid states, date shapes, and uniqueness. After changes, the prompt requires `jq empty /tmp/gh-aw/repo-memory/default/notes.json`, then successful `push_repo_memory`; JSON syntax alone does not satisfy the compiled schema validator. Memory is still a hint: verify current issues/PRs before acting.

### Triage evidence and incident lifecycle

Each run collects a rolling seven-day UTC window, requesting up to **200 runs per monitored workflow** and selecting only `failure`, `timed_out`, and `startup_failure`. Cancellations and approval gates are not failures. The runner pre-step downloads failed logs for up to 40 runs, pinned to the recorded attempt, retaining the last 120 lines per failed job plus attempt-specific failed jobs/steps and annotations. The agent reads those files rather than trying the sandbox-blocked job-log API.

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
*The triage policy groups unrecovered failures into incidents; cache memory supports but never replaces authoritative issue searches.*

- **Filter and diagnose:** skip self-recovered failures after a later same-workflow success on the branch or a successful rerun, counting them as flakes; skip failures on gone PR branches unless the cause also affects `main`. Diagnose the first causal error, classify it as Bug, Flaky, Environment, or Pipeline (or explicitly Unclassified), and check whether it is pre-existing on `main`.
- **Stable identity:** use `ci-triage:<workflow>:<job>:<step>:<error-signature>`, with a normalized signature such as a RustSec ID or test path, never a date, SHA, run ID, or branch. Search open issues for the exact key in the body even if memory is empty. An open match is tracked. A closed **not planned** match is declined without another issue; recurrence after **completed** gets a new linked regression issue.
- **Bounded diagnostics:** one `[ci-triage]` issue per new key, most frequent first, at most five per run. Include root cause, redacted evidence (at most 30 log lines), blast radius, run/branch links, local reproduction, remediation steps, and trends. Overflow keys/URLs go in the fifth issue. Nothing actionable means `noop`. If logs are unavailable, a jobs-file annotation naming a specific error can support an explicitly inferred diagnosis; a generic exit code or step name cannot. Insufficient evidence means `report_incomplete`, unless other keys can still be reported.
- **Best-effort cache:** `/tmp/gh-aw/cache-memory/ci-failure-triage/state.json`, logical key `ci-failure-triage-state`, JSON only. Missing/unreadable/evicted memory starts empty with that limitation reported. Keep 12 weekly entries, replace the current ISO week's entry on Friday, leave weekly history untouched midweek, and prune incidents unseen for 12 weeks. Midweek comparisons use `last 7 days vs. week ending <date>` because windows overlap. Twice-weekly access aims to stay within the cache's seven-day inactivity window; it does not make it durable.

Neither automation replaces required CI checks or rollout authority. Keep production investigation in [Diagnose the Proxy](../operations/diagnose-the-proxy.md) and promotion/rollback in [Deploy and Roll Back](../operations/deploy-and-roll-back.md).

### BYOK inference is not eval-judge traffic

Both compiled workflows select the **bare** model `claude-opus-5-5` with matching `COPILOT_MODEL` and `COPILOT_PROVIDER_MODEL_ID`, Anthropic provider type, and `COPILOT_PROVIDER_BASE_URL` pointing to `https://<proxy-tailnet-host>`. Configuration is environment-based; there is no current `providers.json` registry to maintain. The nonempty API-key value is a placeholder, not a production credential: the gateway replaces client auth in OAuth mode. The compiler's literal base URL establishes BYOK/API-proxy routing and gateway network allowance; verify the generated target rather than merely reading source comments.

Both workflows restore the runner’s `systemd-resolved` stub before the inference agent and threat-detection jobs join the tailnet via OIDC-backed Tailscale setup. They put MagicDNS first for AWF’s egress proxy and fail early if it is not first, cannot resolve `https://<proxy-tailnet-host>`’s hostname, or returns loopback for `api.github.com`. An empty public lookup warns rather than failing, and a separate pre-agent check verifies resolver order again. Diagnosis and assistance can fail on DNS, tailnet, or proxy availability even when the original failure was unrelated.

**Neither workflow currently configures the catalog safeguard.** Both Markdown sources omit `model-catalog: false`, and neither generated lock emits `GH_AW_MODEL_CATALOG`. The client runbook recommends disabling catalog lookup, but that recommendation is not the executable configuration. The problematic gh-aw discovery path is OpenAI-style **`/models`**, not Anthropic **`/v1/models`**: the latter is now supported by bodyless OAuth forwarding and used by Copilot Desktop. Triage configures no fallback-model chain. Aperture is a documented endpoint alternative requiring an explicit base-URL change, not a registered automatic failover provider.

The generated eval jobs call **external** OpenAI Decisions at `https://api.openai.com/v1` with `openai/gpt-6-luna` and `CODEX_API_KEY || OPENAI_API_KEY`, outside the agent sandbox. The tailnet Anthropic gateway cannot substitute for this `/v1/decisions` dependency. Triage questions assess diagnostic value, evidence, reproduction, deduplication, and trends. Repo Assist questions are scenario-scoped (PR disclosure and test status, untouched `openwiki/`, labels, nonredundant comments, grounded no-op); the source directs UNKNOWN when a scenario did not occur. Treat evals as output-quality evidence, not proof that proposed Rust changes passed tests or that a deployment is healthy.

### Local Repo Assist grader

The [Repo Assist grader](../../evals/repo-assist/README.md) checks submitted revisions, not live workflow output. Its seven historical work cases include five PRs that needed fixes and two unchanged controls. Before grading a revision, run `evals/repo-assist/grade.py --prove` with the historical PR heads available: `start` must fail, `original` must fail exactly its recorded checks, and `good` must pass. The grader checks changed-file scope, runs repository checks where applicable, and tests whether deliberately broken behavior is caught. The two docs cases use a model judge through Aperture and require tailnet access; proof against the known revisions does not establish that the docs questions generalize.

Run `python3 -m unittest discover -s evals/repo-assist` for [local grader regressions](../../evals/repo-assist/test_grade.py). These cover scope for filenames with spaces, repository checks for a code-to-Markdown rename, mutations of quoted and indented config keys, ungradable inputs, rejection when the unmodified tests already fail, repeated-failure handling, and missing docs. The proof suite does not measure quiet/no-op runs: quiet cases and the result-producing runner are not built. The refresh case counts connections through an HTTPS proxy, and requiring two consecutive failures can miss a flaky test. None of this replaces human PR review or deployed smoke.

**Documentation automation is separate.** [OpenWiki Update](../../.github/workflows/openwiki-update.yml) delegates to a shared documentation workflow on Sundays at 09:00 UTC or by manual dispatch. It is neither monitored by this triager nor a rollout gate.

## Live validation: check the boundary you changed

Run `mise run live:validate` only when the task explicitly requires live evidence and the necessary access is authorized. Use an operator machine with the intended kube context and read access to ArgoCD and cluster resources, Git access to `origin/main`, tailnet reachability, and `kubectl`, `curl`, `jq`, configured Pi, and `npx` available. Live inference needs an available enrolled account; the telemetry leg also needs a working exporter configured through `OTEL_EXPORTER_OTLP_ENDPOINT` and access to the Phoenix project. The task does not promote the deployment or enroll an account.

```mermaid
flowchart TD
    Deploy["Check ArgoCD and deployed image"] --> Ingress["Check resources and tailnet HTTPS health"]
    Ingress --> Client["Run Pi inference smoke"]
    Client --> Trace["Query recent Phoenix spans"]
```
*The operator live task checks deployment, ingress, client inference, and telemetry in order; individual probes isolate the failed boundary.*

| Boundary | What to verify live |
| --- | --- |
| ArgoCD and Tailscale | Read the ArgoCD sync and health status, last sync time and revision, and compare the Deployment image against the pin on `origin/main`. Promotion is manual; a healthy but out-of-sync app can still be running old code. When reading `origin/main:k8s/kustomization.yaml`, the task strips leading whitespace and the YAML list-item `- ` prefix before matching `newTag:` or `digest:`; this handles the `- digest:` shape written by `pin-image.sh`. It prefers digest comparison when main has `digest`, falls back to tag comparison otherwise, and warns rather than fails on drift. The task checks cluster resources, the Tailscale proxy pod and ingress backend, then hits `/health` over HTTPS using the full tailnet hostname. HTTP 200 proves reachability, not pool readiness; read `status` and `pool` in the body. |
| Enrollment and inference | For an enrollment change, follow [OAuth enrollment](../workflows/oauth-enrollment.md): use the restricted admin path and browser consent, complete the flow, and confirm the account in `/admin/pool`. Then use the [runbook's direct `/v1/messages` probe](../../docs/runbook/deployment.md#end-to-end-test) without a client secret. A message response with content and usage tests ingress, credential injection, and Anthropic acceptance for that request; it does not test refresh or failover. |
| Pi and SSE | The task runs Pi with provider `anthropic-proxy` and model `claude-haiku-5-5`, disabling thinking, tools, context files, and session persistence. It compares only Pi’s last output line to `live-proxy-ok` and fails on a mismatch; this tests Pi's actual request shape and that Pi can consume the reply. A minimal curl success is not a substitute: Pi prompt changes can break the sanitizer independently. Do not substitute `claude -p --bare`, which bypasses normal OAuth/keychain login. For streaming changes, also send `stream: true` with an unbuffered client (`curl -N`) and watch `text/event-stream` events arrive incrementally and finish normally; Pi's string assertion does not inspect framing or timing. See the [client runbook](../../docs/runbook/clients.md) and [proxy request flow](../workflows/proxy-request.md). |
| Copilot provider/discovery | Select Anthropic, not OpenAI-compatible; use bare origin `https://<proxy-tailnet-host>` with **no `/v1` suffix** and a nonempty placeholder key. Desktop validation uses `GET /v1/models`; chat uses `POST /v1/messages`. Smoke both if changing discovery/auth behavior. Standalone CLI requires `COPILOT_MODEL` or `--model`; `COPILOT_PROVIDER_MODEL_ID`, when set, overrides the wire model, so keep it aligned. |
| Phoenix ingestion | Phoenix applies `--since` and `--name proxy_request` **server-side**, before the 50-span limit. The lower bound is the later of 30 minutes ago and the newest matching pod’s `.status.startTime`; the task expects a UTC timestamp and fails before querying if it is missing or cannot be parsed. Locally, the task requires at least one returned `proxy_request` span with path `/v1/messages` and `metadata.proxy.pool_mode` set to `oauth`. An empty match set allows up to **six queries**, with five seconds between attempts for batch export; CLI or parsing errors can abort instead. This is a pod-start cutoff, not proof of the emitting pod's identity, exact Pi-request correlation, changed field types, or SSE completion. For a telemetry change, correlate a controlled request by `metadata.proxy.request_id` and inspect the changed fields and their types in Phoenix. |

For promotion or rollback, see [Deploy and Roll Back](../operations/deploy-and-roll-back.md). If only one live stage fails, use [Diagnose the Proxy](../operations/diagnose-the-proxy.md) before repeating the whole gate.
