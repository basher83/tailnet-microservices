---
type: maintainer quickstart
title: Quickstart and Maintainer Task Map
description: Build and test the Rust proxy workspace, identify service and crate ownership, and route changes or incidents to focused code, tests, and operator guidance.
tags: [quickstart, rust, oauth-proxy, testing, maintenance]
verified:
  - by: openwiki/0.9.0
    at: 2026-12-20T15:04:56.471Z
sources:
  - id: openwiki-source-ff41e795bd69490f19c541dd
    resource: repo://.github/workflows/ci-failure-triage.lock.yml
  - id: openwiki-source-7e557f213bd767975baa4dce
    resource: repo://.github/workflows/ci-failure-triage.md
  - id: openwiki-source-164e2da859b5277df81c7d94
    resource: repo://.github/workflows/ci.yml
  - id: openwiki-source-1fc37e33d01a7200a7bd9790
    resource: repo://.github/workflows/manifests.yml
  - id: openwiki-source-05bdb3714010f18bcb185276
    resource: repo://.github/workflows/repo-assist.md
  - id: openwiki-source-170cbd0167bbc92b3765471a
    resource: repo://anthropic-oauth-proxy.example.toml
  - id: openwiki-source-651d1fb6c9e49916a916ab51
    resource: repo://Cargo.toml
  - id: openwiki-source-a68657f2e9f62ccb5e5dd7d1
    resource: repo://crates/anthropic-auth/src/credentials.rs
  - id: openwiki-source-bf9fe83fb6ebaf7c4dd8337d
    resource: repo://crates/anthropic-auth/src/lib.rs
  - id: openwiki-source-b1d6d4c402655017c5a9b1e7
    resource: repo://crates/anthropic-auth/src/token.rs
  - id: openwiki-source-ec887a3675112afd94d6663b
    resource: repo://crates/anthropic-pool/src/pool.rs
  - id: openwiki-source-3c94ab1e83420e982583204a
    resource: repo://crates/anthropic-pool/src/quota.rs
  - id: openwiki-source-1b45624694f39f2a3c659d33
    resource: repo://crates/anthropic-pool/src/refresh.rs
  - id: openwiki-source-aec46f907a2e8dc37d8573cd
    resource: repo://crates/common/src/error.rs
  - id: openwiki-source-6af7188449c35f6cb33e572e
    resource: repo://crates/provider/src/lib.rs
  - id: openwiki-source-3acfce0a2f33a10cf08cf422
    resource: repo://crates/provider/src/passthrough.rs
  - id: openwiki-source-e9f07ce7cfa9ec73eb1d49cb
    resource: repo://docs/runbook/deployment.md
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
  - id: openwiki-source-23775c3de52f3ab95a13cb8b
    resource: repo://README.md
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
  - id: openwiki-source-4d1e56cae3ae14999c81b6cd
    resource: repo://services/oauth-proxy/src/config.rs
  - id: openwiki-source-d3bd7a03738f70416156dc9b
    resource: repo://services/oauth-proxy/src/main.rs
  - id: openwiki-source-40df2f7564b01a441385749e
    resource: repo://services/oauth-proxy/src/provider_impl.rs
  - id: openwiki-source-d4f0ea705063a137812f11b7
    resource: repo://services/oauth-proxy/src/proxy.rs
  - id: openwiki-source-19c5675f24d7a14eae573e3c
    resource: repo://services/oauth-proxy/src/telemetry_tests.rs
  - id: openwiki-source-a1332098b686097cb3d4782f
    resource: repo://services/oauth-proxy/tests/inc_2026_001_seam.rs
  - id: openwiki-source-041a906960c3a2419b4580ad
    resource: repo://specs/README.md
generated: { by: "openwiki/0.9.0", at: "2026-12-20T15:04:56.471Z" }
---

## First build and test

From the repository root, with stable Rust and Cargo:

```sh
cargo build --workspace
cargo test --workspace
```

The [workspace](../Cargo.toml) contains one service package and four supporting crates. Use `-p oauth-proxy` to select the [Cargo package](../services/oauth-proxy/Cargo.toml); its executable is `anthropic-oauth-proxy`, not `oauth-proxy`. The [mise setup](../mise.toml) selects stable Rust with `rustfmt` and `clippy`.

For a local start, copy the [sample config](../anthropic-oauth-proxy.example.toml). It binds to all interfaces by default; change `listen_addr` to `127.0.0.1:8080` before starting if you only want local access.

```sh
cp anthropic-oauth-proxy.example.toml anthropic-oauth-proxy.toml
# Edit listen_addr for local-only access before starting.
cargo run -p oauth-proxy --bin anthropic-oauth-proxy -- --config anthropic-oauth-proxy.toml
```

From another terminal, `curl -fsS http://127.0.0.1:8080/health` checks the local listener without forwarding a request to Anthropic. Read the JSON `status`, not just the HTTP status: `/health` returns 200 even for an unhealthy OAuth pool. The [config loader](../services/oauth-proxy/src/config.rs) resolves the path in order: `--config`, `CONFIG_PATH`, then `anthropic-oauth-proxy.toml`. The sample exercises static headers, not enrollment or managed credentials. The [cluster config](../k8s/config.toml) enables OAuth and admin; `[oauth]` takes precedence over `[[headers]]`.

## Who owns what

```mermaid
flowchart TD
    A["Service loads config"] --> B{"OAuth section present?"}
    B -->|No| C["Passthrough provider injects static headers"]
    B -->|Yes| D["OAuth provider uses the account pool"]
    D --> E["Pool reads tokens from CredentialStore"]
    D --> F["Optional admin listener shares the pool"]
```
The config selects the provider, and only OAuth mode can start the account-management listener.

| Owner | What belongs there |
| --- | --- |
| [`services/oauth-proxy`](../services/oauth-proxy/src/main.rs) | Binary entrypoint, config validation, listener wiring, health and metrics, and shutdown. `proxy.rs` owns forwarding, retries, and streaming; `provider_impl.rs` owns Anthropic-specific request shaping; `admin.rs` owns enrollment orchestration. `/health` and `/metrics` bypass the proxy concurrency limit; admin runs on a separate listener. |
| [`common`](../crates/common/src/error.rs) | Shared configuration, I/O, and TOML parse errors used by the config loader. |
| [`provider`](../crates/provider/src/lib.rs) | Extension boundary for request preparation, error classification and reporting, and provider health. Its static passthrough implementation leaves the body untouched, refuses to overwrite `Authorization`, and has no pool. |
| [`anthropic-auth`](../crates/anthropic-auth/src/lib.rs) | PKCE helpers, token exchange and refresh calls, and `CredentialStore` for persistent token data. The admin handler persists a credential before adding its account to the pool. |
| [`anthropic-pool`](../crates/anthropic-pool/src/pool.rs) | Round-robin selection and in-memory cooldown/disabled state; inline refresh during selection and proactive background refresh. The configured credential file is on the PVC in Kubernetes; pool statuses are rebuilt at startup, not restored from that file. |

**Request summary:** [`proxy.rs`](../services/oauth-proxy/src/proxy.rs) buffers the inbound body and delegates authentication to the provider. In OAuth mode, empty-body `GET` and `HEAD` (for example `/v1/models`) skip JSON parsing but still receive pool-selected OAuth headers and forward zero body bytes, including across quota failover. Non-empty `GET`/`HEAD` still take the JSON path; an empty `POST` is not exempt. See [Trace a Proxy Request](workflows/proxy-request.md) for the full retry and rejection flow rather than treating every request as a JSON message.

## Where to go next

| Task or symptom | Code, focused check, and detailed page |
| --- | --- |
| Change startup, config, listener boundaries, or shutdown | [`main.rs`](../services/oauth-proxy/src/main.rs), [`config.rs`](../services/oauth-proxy/src/config.rs) → [Service Runtime and Exposure Boundaries](architecture/service-runtime.md). See the config precedence tests and `health_and_metrics_bypass_concurrency_limit`. |
| Change forwarding, timeouts, retries, or SSE | [`proxy.rs`](../services/oauth-proxy/src/proxy.rs) → [Trace a Proxy Request](workflows/proxy-request.md). The loopback regression `proxy_stream_idle_timeout_terminates_stalled_stream` checks that two SSE chunks arrive before a stalled stream terminates. |
| Change OAuth headers or generic-client JSON shaping | [`provider_impl.rs`](../services/oauth-proxy/src/provider_impl.rs) → [Anthropic Client and Wire Contract](integrations/anthropic-client-contract.md). Run `cargo test -p oauth-proxy --test inc_2026_001_seam` for the local mutation regression with inert credentials; it does not test live upstream acceptance. |
| Debug model discovery or rejected requests | [`bodyless_and_rejection_tests.rs`](../services/oauth-proxy/src/bodyless_and_rejection_tests.rs); run `cargo test -p oauth-proxy bodyless_and_rejection_tests`. Route client discovery/setup failures to [the client contract](integrations/anthropic-client-contract.md#supported-client-request-shapes), and local rejection or upstream error diagnosis to [Diagnose the Proxy](operations/diagnose-the-proxy.md#4-classify-the-actual-request-failure). |
| Change selection, refresh, or quota handling | [`anthropic-pool`](../crates/anthropic-pool/src/pool.rs) → [Account Pool, Refresh, and Quota Failover](concepts/account-pool.md). Start with `cargo test -p anthropic-pool` for selection, cooldown, and quota classification checks; see `oauth_provider_quota_failover` in the service tests for forwarding across accounts. |
| Add or replace an account, or debug rejected PKCE state | [`admin.rs`](../services/oauth-proxy/src/admin.rs), [`anthropic-auth`](../crates/anthropic-auth/src/lib.rs) → [OAuth Enrollment and Account Replacement](workflows/oauth-enrollment.md). See the state rejection and consumption tests in `admin.rs`. |
| Investigate `502`, `504`, `503 pool_exhausted`, or misleading green probes | [Diagnose Proxy and Pool Incidents](operations/diagnose-the-proxy.md) and the [runbook](../docs/runbook/README.md). |
| Diagnose CI failures, dependency-audit errors, or repository automation problems | [`mise.toml`](../mise.toml), [workflows](../.github/workflows/ci.yml) → [Validation and CI Evidence](testing/validation.md). Use its CI reproduction commands, audit troubleshooting, and automation constraints; production incidents belong in [Diagnose the Proxy](operations/diagnose-the-proxy.md). |
| Change Kubernetes config or exposure, promote an image, or roll back | [Kustomize](../k8s/kustomization.yaml) → [Deploy, Verify, and Roll Back](operations/deploy-and-roll-back.md). The Tailscale Ingress targets the proxy ClusterIP Service, not the separate admin Service. CI pinning an image tag and digest in Git is not a rollout; promotion requires a manual ArgoCD sync. |

## Deterministic checks, release-policy tests, and live smoke

- **Deterministic source checks:** `mise run check` adds formatting and Clippy to build and test. Auth token-exchange and refresh tests now use loopback token endpoints; pool inline and background refresh tests assert successful token persistence, permanent `invalid_grant` rejection, and transient failure behavior against local mocks. They do not require enrolled accounts or establish live Anthropic acceptance. `mise run k8s:validate` runs `kubectl kustomize k8s/` and checks the rendered result with `kubeconform`, without applying it. This checks rendering and schemas, not cluster admission or reconciliation. For telemetry changes, [`telemetry_tests.rs`](../services/oauth-proxy/src/telemetry_tests.rs) checks span metadata locally, not delivery to Phoenix.
- **Shell release-policy tests:** run `scripts/test-image-publication.sh` and `scripts/test-push-image-pin.sh` separately; `mise run check` and `mise run ci` do not include them. CI's image-policy job runs both. They use scratch Git repositories to check publication decisions and pin-push races, supersession, retries, and fail-closed behavior without publishing or deploying. For real image-pin rendering, the [manifests workflow](../.github/workflows/manifests.yml) also runs `scripts/pin-image.sh --check` on a scratch copy with a synthetic digest. That helper uses standalone `kustomize edit set image`, then `kubectl kustomize` to verify the rendered image carries the digest. Mise declares `kubeconform`, but not `kubectl` or standalone `kustomize`; ensure those executables are on `PATH`. Workflow configuration is not proof of tool availability or a passing hosted run. Follow [Validation and Safe Change Gates](testing/validation.md) for release-related changes.
- **Operator-only live smoke:** `mise run live:validate` needs the intended Kubernetes context, cluster/ArgoCD read access, Git access to `origin/main`, tailnet reachability, and local `kubectl`, `curl`, `jq`, configured Pi, and `npx`/Phoenix CLI tooling; these are not all provisioned by mise. Review the task's deployment-specific host settings and Pi provider before use (`https://<proxy-tailnet-fqdn>` and `https://<phoenix-tailnet-fqdn>`). It checks ArgoCD and image state, tailnet health reachability, a Pi proxy request, and Phoenix span presence. Desired tag/digest parsing strips YAML whitespace and list-item prefixes, so `- digest:` is recognized; image drift only warns. The health probe gates on HTTP 200, not JSON pool health. The Phoenix query retries for qualifying `proxy_request` spans with `/v1/messages` and OAuth pool mode, within its recent 30-minute query window and starting at or after the newest proxy pod's start time. This is a timestamp filter, not exact pod identity or correlation to the Pi request. It neither proves pool readiness from HTTP 200 nor establishes complete streaming correctness. This is not a GitHub CI gate or a substitute for source tests; use [Validation and Safe Change Gates](testing/validation.md) for the evidence limits and [Diagnose the Proxy](operations/diagnose-the-proxy.md) for failures.

**Publication is not promotion.** For qualifying CI runs, PRs and CI-only `main` changes validate Docker without publishing. A `main` push publishes only when its full pushed range changes image inputs (Dockerfile, `.dockerignore`, Cargo manifests/lockfile, crates, or the proxy service, excluding Markdown); missing comparison history fails closed. A `v*` release tag can publish explicitly but does not update the Kubernetes pin. Qualifying `main` publication pins both tag and digest; the pin push rebuilds its commit on the current `main` tip, retries rejected pushes, and stands down if newer image inputs supersede it. Manual ArgoCD sync is still the promotion gate. Use [Deploy, Promote, and Roll Back](operations/deploy-and-roll-back.md) for the procedure rather than equating a green build or Git pin with running code.

The scheduled [CI-failure triager](../.github/workflows/ci-failure-triage.md) is **diagnostic automation, not a required check or live smoke test**. Twice weekly, it examines the past seven days of CI and Kubernetes Manifests runs, groups unrecovered failures, and is instructed to create deduplicated `[ci-triage]` issues with log evidence and local reproduction/remediation steps. It does not fix code, rerun workflows, or deploy. Its inference depends on the deployed proxy and tailnet access; if the automation itself fails, follow the [automation dependency and BYOK checks](testing/validation.md#bounded-repository-automation-ci-failure-triage-and-repo-assist), not just the original failing job.

[Repo Assist](../.github/workflows/repo-assist.md) has a different role: daily and on-demand maintenance, issue triage, and small tested draft PRs, including upkeep of its own PRs. Its PR outputs exclude generated `openwiki/**`; the former narrow Rust/docs write allowlist is no longer configured. Protected-file handling requests review for new PRs and allows protected-file changes on its existing PR branches, with `README.md` and `CHANGELOG.md` excluded from those protections. Do not interpret this as permission to merge or deploy. Both its agent and threat-detection jobs also depend on tailnet access to the deployed proxy. See [Validation and CI Evidence](testing/validation.md#bounded-repository-automation-ci-failure-triage-and-repo-assist) for output limits, validation expectations, and inference-versus-eval constraints; neither automation replaces the source checks or live smoke above.

## Which design docs to trust

Use the [spec status index](../specs/README.md) before following a spec. The OAuth gateway spec is the current design with implementation phases retained as history; generic-client support describes current behavior with minor cleanup needed. Streaming timeout and OTLP tracing are implemented, but extended long-session soak and controlled error/failover metadata plus full Prometheus event coverage remain deferred in the index. The completed operator migration addendum describes current exposure. The OpenClaw tool rewrite is a deferred draft. The old passthrough proxy spec, tailscaled sidecar design, and pre-addendum traffic exposure assumptions are historical. Passthrough mode itself still ships. When sources disagree, use the code and focused tests for behavior, `kubectl kustomize k8s/` for intended deployment wiring, and the runbook for operator procedures.
