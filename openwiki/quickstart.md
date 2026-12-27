---
type: maintainer quickstart
title: Quickstart and Maintainer Task Map
description: Build and test the Rust proxy workspace, identify service and crate ownership, and route changes or incidents to focused code, tests, and operator guidance.
tags: [quickstart, rust, oauth-proxy, testing, maintenance]
verified:
  - by: openwiki/0.11.0
    at: 2026-12-27T15:53:24.397Z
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
generated: { by: "openwiki/0.11.0", at: "2026-12-27T15:53:24.397Z" }
---

## First build and test

From the repository root, with stable Rust and Cargo:

```sh
cargo build --workspace
cargo test --workspace
```

The [README](../README.md#quick-start) starts with the same two commands. The [workspace](../Cargo.toml) contains one service package and four supporting crates. Use `-p oauth-proxy` to select the [Cargo package](../services/oauth-proxy/Cargo.toml); its executable is `anthropic-oauth-proxy`, not `oauth-proxy`. The [mise setup](../mise.toml) selects stable Rust with `rustfmt` and `clippy`.

For a local start, copy the [sample config](../anthropic-oauth-proxy.example.toml). It binds to `0.0.0.0:8080`; change `listen_addr` to `127.0.0.1:8080` before starting for local-only access.

```sh
cp anthropic-oauth-proxy.example.toml anthropic-oauth-proxy.toml
# Edit listen_addr for local-only access before starting.
cargo run -p oauth-proxy --bin anthropic-oauth-proxy -- --config anthropic-oauth-proxy.toml
```

From another terminal, `curl -fsS http://127.0.0.1:8080/health` checks the local listener without forwarding to Anthropic. Read the JSON `status`, not just the HTTP status: `/health` returns 200 even for an unhealthy OAuth pool. The [config loader](../services/oauth-proxy/src/config.rs) resolves the file path in order: `--config`, `CONFIG_PATH`, then `anthropic-oauth-proxy.toml`.

## Modes and ownership

The local sample runs **passthrough** with static headers, not enrollment or managed credentials. The committed [Kubernetes config](../k8s/config.toml) runs **OAuth pool mode** with admin enabled. When `[oauth]` is present, the loader warns and ignores any configured `[[headers]]`.

```mermaid
flowchart TD
    A["Service loads config"] --> B{"OAuth section present?"}
    B -->|No| C["Passthrough provider injects configured static headers"]
    B -->|Yes| D["OAuth provider uses the account pool"]
    D --> E["Pool reads tokens from CredentialStore"]
    D --> F["If admin is enabled, a separate listener shares the pool"]
```
The TOML selects the provider; only OAuth mode can start the account-management listener.

| Owner | What belongs there |
| --- | --- |
| [`services/oauth-proxy`](../services/oauth-proxy/src/main.rs) | Binary entrypoint, config validation, listener wiring, health and metrics, and graceful proxy shutdown. `proxy.rs` owns forwarding, retries, and streaming; `provider_impl.rs` owns Anthropic-specific request shaping; `admin.rs` owns enrollment orchestration. `/health` and `/metrics` bypass the proxy concurrency limit. |
| [`common`](../crates/common/src/error.rs) | Shared configuration, I/O, and TOML parse errors used by the config loader. |
| [`provider`](../crates/provider/src/lib.rs) | Extension boundary for request preparation, error classification and reporting, and provider health. Static passthrough leaves the body untouched, refuses to overwrite `Authorization`, and has no pool. |
| [`anthropic-auth`](../crates/anthropic-auth/src/lib.rs) | PKCE helpers, token exchange and refresh calls, and `CredentialStore` for persistent token data. The admin handler persists a credential before adding its account to the pool. |
| [`anthropic-pool`](../crates/anthropic-pool/src/pool.rs) | Round-robin selection and in-memory cooldown/disabled state; inline refresh during selection and proactive background refresh. Kubernetes keeps the credential file on the PVC, but pool statuses are rebuilt at startup. |

**Request summary:** [`proxy.rs`](../services/oauth-proxy/src/proxy.rs) buffers the inbound body and delegates authentication to the provider. In OAuth mode, empty-body `GET` and `HEAD` (for example `/v1/models`) skip JSON parsing but still receive pool-selected OAuth headers and forward zero body bytes, including across quota failover. Non-empty `GET`/`HEAD` still take the JSON path; an empty `POST` is not exempt. See the [proxy request workflow](workflows/proxy-request.md) for the full retry and rejection flow.

## Where to go next

| Task or symptom | Owning code, focused check, and detailed guide |
| --- | --- |
| Change startup, config, listener boundaries, or shutdown | [`main.rs`](../services/oauth-proxy/src/main.rs) and [`config.rs`](../services/oauth-proxy/src/config.rs): see the config precedence tests and `health_and_metrics_bypass_concurrency_limit`. Read [Service Runtime and Exposure Boundaries](architecture/service-runtime.md). |
| Change forwarding, timeouts, retries, or SSE | [`proxy.rs`](../services/oauth-proxy/src/proxy.rs): `proxy_stream_idle_timeout_terminates_stalled_stream` checks that two SSE chunks arrive before a stalled stream terminates. Read the [proxy request workflow](workflows/proxy-request.md). |
| Change OAuth headers or generic-client JSON shaping | [`provider_impl.rs`](../services/oauth-proxy/src/provider_impl.rs): run `cargo test -p oauth-proxy --test inc_2026_001_seam` for the local mutation regression with inert credentials, not live upstream acceptance. Read the [Anthropic client contract](integrations/anthropic-client-contract.md). |
| Debug model discovery or rejected requests | [`bodyless_and_rejection_tests.rs`](../services/oauth-proxy/src/bodyless_and_rejection_tests.rs): run `cargo test -p oauth-proxy bodyless_and_rejection_tests`. Use the [client contract](integrations/anthropic-client-contract.md#supported-client-request-shapes) for discovery/setup, and [request-failure diagnosis](operations/diagnose-the-proxy.md#4-classify-the-actual-request-failure) for local rejections and upstream errors. |
| Change selection, refresh, or quota handling | [`anthropic-pool`](../crates/anthropic-pool/src/pool.rs): run `cargo test -p anthropic-pool` for selection, cooldown, and quota classification; see `oauth_provider_quota_failover` in the service tests for forwarding across accounts. Read the [account pool guide](concepts/account-pool.md). |
| Add or replace an account, or debug rejected PKCE state | [`admin.rs`](../services/oauth-proxy/src/admin.rs) and [`anthropic-auth`](../crates/anthropic-auth/src/lib.rs): see the state rejection and consumption tests in `admin.rs`. Read [OAuth Enrollment and Account Replacement](workflows/oauth-enrollment.md). |
| Investigate `502`, `504`, `503 pool_exhausted`, or misleading green probes | Start with [Diagnose the Proxy](operations/diagnose-the-proxy.md) and the [operator runbook index](../docs/runbook/README.md). |
| Diagnose CI, dependency audit, or repository automation failures | [`mise.toml`](../mise.toml) and the [CI workflow](../.github/workflows/ci.yml): follow [Validation and Safe Change Gates](testing/validation.md) for reproduction commands and audit troubleshooting. |
| Change Kubernetes config or exposure, promote an image, or roll back | [Kustomize](../k8s/kustomization.yaml): run `mise run k8s:validate`. The Tailscale Ingress targets the proxy ClusterIP Service, not the separate admin ClusterIP Service. Follow [Deploy, Promote, and Roll Back](operations/deploy-and-roll-back.md) for cluster operations. |

## Choose the right check

- **Source checks:** `mise run check` adds formatting and Clippy to build and test. Auth token-exchange and refresh tests use loopback endpoints; pool inline and background refresh tests assert token persistence, permanent `invalid_grant` rejection, and transient failure behavior against local mocks. They do not require enrolled accounts or establish live Anthropic acceptance. [`telemetry_tests.rs`](../services/oauth-proxy/src/telemetry_tests.rs) checks span metadata locally, not delivery to Phoenix.
- **Manifest checks:** `mise run k8s:validate` runs `kubectl kustomize k8s/` and `kubeconform` to check rendering and schemas without applying manifests. This does not test cluster admission or reconciliation. The [manifests workflow](../.github/workflows/manifests.yml) also runs `scripts/pin-image.sh --check` on a scratch copy with a synthetic digest. It uses standalone `kustomize edit set image`, then `kubectl kustomize` to verify the rendered digest. Mise provides `kubeconform`, not `kubectl` or standalone `kustomize`; supply those executables in the execution environment.
- **Release-policy checks:** CI runs `scripts/test-image-publication.sh` and `scripts/test-push-image-pin.sh`; run them separately from `mise run check` or `mise run ci`. They use scratch Git repositories to check publication and pin-push decisions, races, retries, supersession, and fail-closed behavior without publishing or deploying.
- **Operator-only smoke:** `mise run live:validate` requires the intended Kubernetes context and cluster/ArgoCD read access, Git access to `origin/main`, tailnet reachability, and local `kubectl`, `curl`, `jq`, configured Pi, and `npx`/Phoenix CLI tooling. Mise does not provision all of these. Review the task's deployment-specific Pi provider and host settings (`https://<proxy-tailnet-fqdn>` and `https://<phoenix-tailnet-fqdn>`) before running it. The task reports ArgoCD and image state, checks Kubernetes pod counts and the Ingress backend, and requires tailnet `/health` HTTP 200, a successful Pi request, and a matching Phoenix span. The Git pin parser strips YAML whitespace and list-item prefixes; image drift only warns. The retried Phoenix query filters by `proxy_request` name and start time on the server, using the later of the newest proxy pod's start time and 30 minutes ago. The task then filters the returned spans for `/v1/messages` and OAuth pool mode. This is not exact pod identification or correlation to the Pi request. HTTP 200 does not prove pool readiness, and the smoke does not establish complete streaming correctness. It is not a GitHub CI gate.

**Publication is not promotion.** Qualifying PRs and CI-only `main` changes validate Docker without publishing. A `main` push publishes only when the full pushed range changes image inputs (Dockerfile, `.dockerignore`, Cargo manifests or lockfile, crates, or the proxy service, excluding Markdown); missing comparison history fails closed. A `v*` release tag can publish explicitly but does not update the Kubernetes pin. Qualifying `main` publication pins both tag and digest; the pin push rebuilds its commit on the current `main` tip, retries rejected pushes, and stands down if newer image inputs supersede it. A Git pin does not change the running revision: promotion still requires a manual ArgoCD sync.

## Repository automation

The [CI-failure triager](../.github/workflows/ci-failure-triage.md) is **diagnostic**, not a required check or live smoke test. Twice weekly it reviews the last seven days of CI and Kubernetes Manifests runs and is instructed to turn distinct unrecovered failures into deduplicated `[ci-triage]` issues with log evidence and local reproduction or remediation steps. It does not fix code, rerun workflows, or deploy.

[Repo Assist](../.github/workflows/repo-assist.md) runs daily and on demand to triage issues, propose small tested PRs **ready for review**, and maintain its own PRs. It identifies those PRs by the GitHub App author (`basher83-repo-assist[bot]`), not a title prefix. Both PR outputs exclude `openwiki/**`.

Both workflows use the deployed proxy for inference, and their agent and threat-detection jobs join the tailnet before model calls. If the automation itself fails, check that dependency, not just the original CI job. See [Validation's automation guidance](testing/validation.md#bounded-repository-automation-ci-failure-triage-and-repo-assist) for write policies, output limits, and inference versus evaluation.

## Which design docs to trust

Start with the [spec status index](../specs/README.md). The OAuth gateway is the current design, with implementation phases retained as history; generic-client support describes current behavior with minor cleanup needed. Streaming timeout and OTLP tracing are implemented, but extended long-session soak, controlled error/failover metadata, and full Prometheus event coverage remain deferred in the index. Use the completed operator migration addendum for current exposure. The OpenClaw tool rewrite is a deferred draft. The old passthrough proxy spec, tailscaled sidecar design, and pre-addendum exposure assumptions are historical; passthrough mode itself still ships. When sources disagree, use code and focused tests for behavior, `kubectl kustomize k8s/` for intended deployment wiring, and the [runbook](../docs/runbook/README.md) for operator procedures.
