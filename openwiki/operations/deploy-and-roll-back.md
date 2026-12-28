---
type: operational guide
title: Deploy, Promote, and Roll Back
description: Follow release inputs through CI, immutable image pinning, and manual ArgoCD promotion. Verify running code separately from Git state and restore an exact image or rebuild reverted code without losing credentials.
tags: [kubernetes, deployment, gitops, rollback, operations]
verified:
  - by: openwiki/0.11.0
    at: 2026-12-27T15:53:24.397Z
sources:
  - id: openwiki-source-715dace563ef484b6e8bd1e2
    resource: repo://.dockerignore
  - id: openwiki-source-164e2da859b5277df81c7d94
    resource: repo://.github/workflows/ci.yml
  - id: openwiki-source-1fc37e33d01a7200a7bd9790
    resource: repo://.github/workflows/manifests.yml
  - id: openwiki-source-a68657f2e9f62ccb5e5dd7d1
    resource: repo://crates/anthropic-auth/src/credentials.rs
  - id: openwiki-source-ec887a3675112afd94d6663b
    resource: repo://crates/anthropic-pool/src/pool.rs
  - id: openwiki-source-bb1ebe868e35e9e500714501
    resource: repo://Dockerfile
  - id: openwiki-source-e08cfe4f5c56b4cdbf4613f5
    resource: repo://docs/runbook/accounts.md
  - id: openwiki-source-e9f07ce7cfa9ec73eb1d49cb
    resource: repo://docs/runbook/deployment.md
  - id: openwiki-source-05899233bb967a09e7850ab0
    resource: repo://docs/runbook/monitoring.md
  - id: openwiki-source-3ec5f4536083ecf9d9d9d6d8
    resource: repo://docs/runbook/README.md
  - id: openwiki-source-3c35fd493dca7153863f3ed5
    resource: repo://docs/runbook/troubleshooting.md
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
  - id: openwiki-source-ec26d539ccd071cf5ec74a8f
    resource: repo://k8s/pvc.yaml
  - id: openwiki-source-ed52ddcd0ae761d2dd9b5071
    resource: repo://k8s/service.yaml
  - id: openwiki-source-72b5d686f860ea86c8592080
    resource: repo://mise.toml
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
  - id: openwiki-source-12c638addc0c5618eddcb3ee
    resource: repo://services/oauth-proxy/src/admin.rs
  - id: openwiki-source-d3bd7a03738f70416156dc9b
    resource: repo://services/oauth-proxy/src/main.rs
  - id: openwiki-source-40df2f7564b01a441385749e
    resource: repo://services/oauth-proxy/src/provider_impl.rs
  - id: openwiki-source-f9962f3f6432e20b3f8a6c5a
    resource: repo://services/oauth-proxy/src/service.rs
generated: { by: "openwiki/0.11.0", at: "2026-12-27T15:53:24.397Z" }
---

# Deploy, Promote, and Roll Back

**Green CI is validation, not deployment.** Publication, the image-pin commit in Git, external ArgoCD promotion, and a successful Kubernetes rollout are separate steps. A CI-only push can be green without publishing anything; a pinned image can remain unpromoted.

Cluster and Git mutations below are only for operators with the required approval and access. Follow the [deployment runbook](../../docs/runbook/deployment.md) for detailed procedures; do not change the externally owned `mothership-gitops` repository as part of this guide.

## From change to promotion

```mermaid
flowchart TD
    Change["PR or qualifying push"] --> Gates["Lint, audit, tests, release build, image policy"]
    Gates --> Decision{"Publication allowed?"}
    Decision -->|No| Validated["Build image without publishing"]
    Decision -->|Yes| Publish["Build and publish image to GHCR"]
    Publish --> MainCheck{"Main push?"}
    MainCheck -->|Yes| Fetch["Fetch current main"]
    MainCheck -->|No| TagOnly["Release image only, no Kubernetes pin"]
    Fetch --> Newer{"Newer image inputs on main?"}
    Newer -->|Yes| StandDown["Stand down for newer release"]
    Newer -->|No| Commit["Render-check pin on current main and push if changed"]
    Commit --> Desired["Desired Git state at k8s/"]
    Manifests["Manifest change"] --> Validate["Offline render, schema and pin check"]
    Manifests --> Desired
    Desired --> Review["Operator reviews intended revision"]
    Validate -.-> Review
    Review --> Sync["Manual ArgoCD promotion"]
    Sync --> Rollout["Verify rollout and live request path"]
```
*CI can publish an image and record its pin in Git; neither action performs the manual ArgoCD sync.*

### Validation versus release inputs

The [runtime workflow](../../.github/workflows/ci.yml) runs independent lint (formatting and Clippy), dependency audit, workspace tests, and release-build jobs. Docker requires all four **and** the image-publication policy job. The release-build task also checks that the proxy binary exists, is nonempty, and is at most 15 MiB. A newer push to the same PR cancels the older PR run; pushes to `main` and release tags get separate concurrency groups, so this policy does not cancel them. Overlapping main runs are resolved at the pin step, not by CI cancellation.

The [publication policy](../../scripts/image-publication.sh) is narrower than the workflow trigger:

- On a push to `main`, compare the **entire pushed range** (`before` to `after`), not just the tip commit. Publish only for changes to `Dockerfile`, `.dockerignore`, `Cargo.toml`, `Cargo.lock`, `crates/`, or `services/oauth-proxy/`, excluding Markdown. These inputs match the Docker builder's explicit `COPY` sources plus its build/context rules. Keep that inventory and its tests aligned when extending the image build.
- [`.dockerignore`](../../.dockerignore) excludes Markdown from the context; a README under `crates/` or the proxy service is not a release input. Runtime workflow path exclusions also suppress documentation-only runs. CI workflow/helper changes can still run validation, including a Docker build, **without registry login, image publication, or a Kubernetes pin update**.
- Pull requests build without publishing. Explicit `v*` tag pushes may publish regardless of changed paths, but do **not** update the Kubernetes image pin. Generated image tags include a commit SHA tag, with branch/semver tags where applicable.
- Missing, malformed, or unavailable comparison commits and `git diff` errors **fail closed**: the policy fails rather than guessing that publication is allowed. Main's policy checkout fetches full history.

### Pinning while main advances

After an eligible main image is pushed, CI passes the Docker action's digest and full release commit SHA to [`push-image-pin.sh`](../../scripts/push-image-pin.sh). [`pin-image.sh`](../../scripts/pin-image.sh) writes `newTag: sha-<7char>` **and** `digest: sha256:…` in the [Kustomization](../../k8s/kustomization.yaml#L3-L6). It validates their formats, checks that both fields were written, renders the manifests, and requires exactly one proxy image ending in the requested digest. Missing or invalid digests fail instead of producing a tag-only deploy.

The human-readable SHA tag identifies the source commit; the digest identifies the exact pushed image. The runbook describes this digest as the GHCR OCI index containing the image manifest and buildx attestation. Rebuilding the same commit can move its SHA tag, so a tag alone is not an exact-image guarantee. Kustomize replaces the base Deployment's `:main` reference; inspect the rendered image rather than deploying the base file alone. CI normally owns both pin fields; the deliberate rollback procedure below is the exception.

Pinning is a Git concurrency operation, **not** ArgoCD promotion:

1. Fetch current `main` and require that it still contains the release commit. A rewritten branch that excludes the release fails.
2. Compare release-to-current-tip image inputs with the same fail-closed policy. If newer inputs exist, exit successfully without pinning the older image. The newer run owns publication/pinning; an older job must not overwrite it.
3. Otherwise rebuild the pin commit on that current tip, preserving concurrent CI-only, documentation, or manifest changes. Use the release's helper scripts even if current main changes those scripts.
4. Push `deploy: pin image … [skip ci]`. Rejected pushes trigger a fresh fetch, supersession check, and rebuilt commit, bounded to **five attempts** by default with increasing waits (`PIN_ATTEMPTS` and `PIN_BACKOFF` configure the script). Exhaustion fails the job; rerunning is safe. If the same tag and digest already landed, the rerun adds no commit.

Standing down is not a promise that a newer image will eventually deploy: if the newer run fails before publishing or was skipped with `[skip ci]`, the previous pin remains until a later release input lands. Check the actual pin before promotion.

### Manifest validation and external promotion

A `k8s/`-only change bypasses runtime CI but triggers the separate [manifest workflow](../../.github/workflows/manifests.yml) on main pushes and PRs targeting main. It also watches `mise.toml`, its own workflow file, and `scripts/pin-image.sh`. Mixed runtime/Kubernetes changes can trigger both workflows. It is configured to run `mise run k8s:validate` and a scratch-copy `pin-image.sh --check` with a synthetic tag/digest to catch broken pin rendering without modifying the checkout. These are offline manifest checks, not image builds, publication, or cluster deployment. The generated `[skip ci]` pin commit has its own render check in the pin helper; do not assume it started a separate manifest workflow run.

Tooling matters: `k8s:validate` invokes **`kubectl kustomize`** and **`kubeconform`**; `pin-image.sh` additionally invokes standalone **`kustomize edit set image`**, then renders with `kubectl kustomize`. The workflow uses `mise-action`, but [`mise.toml`](../../mise.toml) declares `kubeconform`, not `kubectl` or standalone `kustomize`. Ensure `kubectl` and standalone `kustomize` are available in the execution environment. A workflow invoking these commands is not evidence that mise provisions all prerequisites or that a hosted run passed. For mixed releases, wait for the intended image-pin commit and review both the rendered image and config before promotion.

The [runbook's promotion procedure](../../docs/runbook/deployment.md#how-deployments-work) documents an externally owned ArgoCD Application tracking `main` at `k8s/`, with manual rather than automated sync. **Repository workload manifests do not prove the external Application's current sync policy.** Check the live Application and GitOps owner before acting; do not enable auto-sync as a workaround. Under the documented manual gate, `OutOfSync` can be expected while a release awaits promotion. Use the documented CLI sync or Kubernetes Application operation, then verify its resulting revision.

For first-time setup or intentional direct apply, use the [bootstrap procedure](../../docs/runbook/deployment.md#bootstrap-deploy); the public GHCR image does not require a pull secret. A fresh PVC still needs [OAuth enrollment](../workflows/oauth-enrollment.md) before authenticated requests can succeed.

## What a rollout replaces—and what it keeps

The [Dockerfile](../../Dockerfile) builds the release `anthropic-oauth-proxy` binary in a Rust builder stage, copies it into a Debian slim runtime with CA certificates, and runs it directly as UID 1000. Both base images are digest-pinned; those pins are build inputs, distinct from the published proxy digest in the Kustomization. The [Deployment](../../k8s/deployment.yaml) enforces UID/GID 1000 and non-root execution, drops all capabilities, disables privilege escalation, and makes the root filesystem read-only. Pod-level `fsGroup: 1000` supplies the group ownership setting for mounted storage.

The Deployment mounts config read-only at `/etc/anthropic-oauth-proxy` and points `CONFIG_PATH` to the mounted `config.toml`. Change [k8s/config.toml](../../k8s/config.toml) in Git rather than editing a live ConfigMap. The [Kustomization](../../k8s/kustomization.yaml) generates a content-hashed ConfigMap name and rewrites the Deployment's volume reference. When a config change is synced, the new reference changes the pod template; the replacement process reads the file at startup rather than hot-reloading it.

- **Expect a brief interruption.** The Deployment has one replica and uses `Recreate`: on a template update, the old pod goes away before the new one comes up. Tailnet clients can see 502s until the replacement is ready. [Preserve the current pod's logs](../../docs/runbook/monitoring.md) before syncing, restarting, or undoing a rollout.
- **Credentials outlive the pod, not the claim.** The separate [PVC](../../k8s/pvc.yaml) is `ReadWriteOnce` and mounted at `/data`. The proxy loads `/data/credentials.json` at startup, so pod replacement or rollback reuses the credentials that are on disk now; it does not restore an older credential snapshot. Keep the claim intact. Pool cooldown/disabled status and the round-robin index are volatile: a new pool starts accounts as Available, which does not repair an expired grant. In-progress PKCE enrollment is also in process memory, so replacement loses it and separate replicas cannot share it. See [Account Pool](../concepts/account-pool.md) and the [credential persistence runbook](../../docs/runbook/accounts.md#credential-persistence).
- **The drain has its own deadline.** On SIGTERM the main HTTP server stops accepting new connections and gets up to five seconds to finish serving existing work. If the drain times out, the proxy logs a warning and proceeds to shutdown, including an OpenTelemetry flush attempt if enabled. Kubernetes gives the pod six seconds total before forced termination. Increasing that Kubernetes grace period alone does not extend the app's five-second drain; long requests or streams can be cut off.
- **Probes check the listener, not OAuth usability.** Startup, liveness, and readiness all hit `/health` on port 8080. Startup gates the other probes; liveness can restart a failing container and readiness controls whether it receives Service traffic. `/health` bypasses the proxy concurrency limiter and returns HTTP 200 even if the OAuth pool is unhealthy. Read the JSON `status` and `pool`, and test a real request before declaring success.

## Verify the promoted release

**Read the selected tag and digest from the [Kustomization](../../k8s/kustomization.yaml#L3-L6); do not infer them from the base Deployment's `:main`.** These are read-only source and render checks, not deployment. From the repository root, inspect the checkout you intend to promote:

```bash
set -eu
git rev-parse HEAD
TAG=$(awk '{sub(/^[[:space:]-]+/, "")} /^newTag:/ {print $2; exit}' k8s/kustomization.yaml)
DIGEST=$(awk '{sub(/^[[:space:]-]+/, "")} /^digest:/ {print $2; exit}' k8s/kustomization.yaml)
printf '%s\n' "$TAG" | grep -Eq '^sha-[0-9a-f]{7}$'
printf '%s\n' "$DIGEST" | grep -Eq '^sha256:[0-9a-f]{64}$'
kubectl kustomize k8s/ > /tmp/rendered.yaml
RENDERED_IMAGE=$(awk '$1 == "image:" || $1 == "-" && $2 == "image:" {print $NF}' /tmp/rendered.yaml \
  | grep -F 'ghcr.io/basher83/tailnet-microservices/anthropic-oauth-proxy')
test "$(printf '%s\n' "$RENDERED_IMAGE" | wc -l | tr -d '[:space:]')" = 1
test "${RENDERED_IMAGE##*@}" = "$DIGEST"
printf 'Selected: %s@%s\nRendered: %s\n' "$TAG" "$DIGEST" "$RENDERED_IMAGE"
```

Normalize the YAML list prefix before extracting fields: the committed layout uses `- digest: …`, for which `awk '/digest:/ {print $2}'` returns `digest:`, not its value. Check both `newTag` and `digest` in the Kustomization and ensure the rendered proxy reference ends in `@<selected-digest>` (normally `:<selected-tag>@<selected-digest>`), not `:main` or a tag alone. For remote desired state, run `git fetch origin main` and inspect `git show origin/main:k8s/kustomization.yaml`; rendering your checkout does not render `origin/main` unless they match. None of these checks establishes what is running.

1. **Git and ArgoCD:** Record the intended Git revision and rendered image. After [manual sync](../../docs/runbook/deployment.md#how-deployments-work), check the operation succeeded at that revision. `Healthy` alone does not establish that the intended revision was synced.
2. **Deployment and pod:** Compare the Deployment template image with the rendered digest-pinned reference, wait for `rollout status` to complete, then check the replacement pod is Ready and inspect its container image and image ID. The template may already name the new image while rollout is incomplete. The registry index digest and a runtime platform-manifest image ID may be different representations; do not mistake a template check for proof of the started container. Check the [replacement pod's startup logs](../../docs/runbook/deployment.md#verify-deployment).
3. **Client path:** Check `https://<proxy-tailnet-fqdn>/health` and read its body, then follow the [end-to-end request check](../../docs/runbook/deployment.md#end-to-end-test) with your deployment's HTTPS FQDN. Traffic goes through Tailscale Ingress to the proxy Service; it does not exercise the separate admin Service on 9090.

[`mise run live:validate`](../../mise.toml#L80-L187) is an operator-side check requiring cluster/tailnet access and local client tooling (`kubectl`, `curl`, `jq`, Pi, and `npx`/Phoenix CLI). Its host settings and Pi provider configuration are deployment-specific; review them for the approved environment, using `https://<proxy-tailnet-fqdn>` and `https://<phoenix-tailnet-fqdn>` rather than assuming the checked-in hosts apply to you.

- **Desired versus template:** it fetches `origin/main`, uses list-item-safe tag/digest extraction, compares the selected **digest** with the **Deployment template** image (falling back to tags for legacy tag-only pins), and prints the last ArgoCD sync revision/time. Drift or an unreadable legacy tag produces a **warning**, not a failure by itself. It does not wait for rollout completion or inspect running container image IDs; perform step 2 separately. It compares current main, which may have advanced beyond the revision you intentionally promoted.
- **Live failure checks:** it inspects Ingress, Services, pods, and PVCs; requires at least one proxy pod and exactly one Tailscale proxy pod; and checks for the expected Ingress backend entry and a tailnet HTTP 200 health response. It prints the health JSON but does not assert a healthy OAuth pool from its body. The Pi smoke uses provider `anthropic-proxy` and model `claude-haiku-5-5` with thinking off and no tools, context files, or session. It requires the last output line to be exactly `live-proxy-ok`. Failed checks stop validation rather than merely warning.
- **Export-delay-aware telemetry:** after the smoke request it reads the newest proxy pod's `status.startTime` and fails if it is missing or cannot be parsed. The Phoenix query starts at the later of that time and **30 minutes ago**, computed once before the retries. Phoenix filters by that lower bound and span name `proxy_request` before applying the **50-span limit per query**. The task then filters for `/v1/messages` and OAuth pool mode locally. It tries up to **six** queries, sleeping **five seconds** between queries with no matches (at most 25 seconds of sleep), then fails if no match appears. A query/tool error is not a successful presence check.

A passing Phoenix check means a matching span was found in that bounded window, not that it came from the newest pod or from this Pi request. Concurrent traffic can satisfy it; the task neither matches a request/trace ID nor requires a successful span status. Inspect the replacement container and correlate the exact request in logs or traces when stronger release evidence is needed. These are the task's configured checks, not evidence that a live run passed.

Offline checks cannot verify those live boundaries. `scripts/test-image-publication.sh` tests release inputs, full-range decisions, Markdown exclusions, explicit tags, missing history, and alignment with Docker `COPY` sources. `scripts/test-push-image-pin.sh` uses scratch Git remotes and a stub pin writer to exercise concurrent pushes, supersession before/during a push, bounded failure, rewritten history, docs-only races, idempotent reruns, and policy errors; it is not a live promotion or render test. Both run in the image-policy job. The manifest workflow separately checks real pin rendering. Runtime tests such as `health_and_metrics_bypass_concurrency_limit` and `roundtrip_save_load` test probe responsiveness and disk reload, not a real PVC. See [Validation](../testing/validation.md), [Service Runtime](../architecture/service-runtime.md), and [Diagnose the Proxy](diagnose-the-proxy.md).

## Reverse a bad rollout

**Live mutations:** bootstrap apply, ArgoCD sync, restart, and rollout undo change cluster state. Verification does not promote a release; an end-to-end smoke request does exercise the upstream API. Preserve logs before replacing the pod, keep the credentials PVC, and choose whether you need the **exact old artifact** or a **new build of reverted code**.

### Restore the exact previous image without rebuilding

Use the [exact-image rollback procedure](../../docs/runbook/deployment.md#rollback). Revert the bad **deploy pin commit**, not blindly `HEAD` and not the runtime commit. Avoid inheriting `[skip ci]` from the generated commit's default revert message:

```bash
git log --oneline -- k8s/kustomization.yaml | head -3
git revert --no-commit <deploy-commit>
git commit -m "revert: restore previous proxy image pin"
git push origin main
```

This restores the prior `newTag` **and** `digest`; a k8s-only revert takes manifest validation rather than image publication. Inspect the diff before committing, especially if the selected commit contains other changes. Before syncing, confirm the restored **digest itself** is still pullable from GHCR, not merely that its tag exists. For the deployment's repository:

```bash
set -eu
IMAGE="<owner>/<repository>/anthropic-oauth-proxy"
DIGEST=$(awk '{sub(/^[[:space:]-]+/, "")} /^digest:/ {print $2; exit}' k8s/kustomization.yaml)
printf '%s\n' "$DIGEST" | grep -Eq '^sha256:[0-9a-f]{64}$'
TOKEN=$(curl -fsS "https://ghcr.io/token?scope=repository:${IMAGE}:pull" | jq -er .token)
curl -sI -H "Authorization: Bearer ${TOKEN}" \
  -H 'Accept: application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json' \
  "https://ghcr.io/v2/${IMAGE}/manifests/${DIGEST}" | head -1
```

Require a successful registry response (the runbook expects `HTTP/2 200`), render and verify the restored digest, then manually promote and repeat the live checks. Treat tokens as credentials; do not paste them into logs or tickets.

**Legacy boundary:** reverting the first digest-pinned commit can restore a tag-only state. Before committing, follow the runbook to resolve the previous tag's current registry digest and run `scripts/pin-image.sh k8s "$TAG" "$DIGEST"`, staging the result in the same revert commit. A tag that moved after a rebuild no longer proves the exact earlier artifact. Do not silently promote an unpinned rollback or claim exact restoration when only the current tag target is known.

An exact-image rollback does **not** remove bad code from `main`. Follow it with a code revert or fix: the next runtime release builds whatever code is there.

### Revert code or configuration durably

- **Runtime code:** revert the offending code commit and push to main. Wait for CI publication and the new image-pin commit, then manually sync. The rebuild is not bit-reproducible: reverted code produces a **new digest**, not necessarily the image that previously ran.
- **Manifest/config:** revert the offending change, validate the rendered state, and manually sync. A manifest-only revert needs no image rebuild. Check image and config together for a mixed release; reverting config does not restore credentials.
- **Emergency Deployment undo:** use the [runbook's `rollout undo`](../../docs/runbook/deployment.md#rollback) only if an appropriate previous Deployment revision and dependencies remain available. It restores a pod template, not Git, separately managed resources, or PVC contents. If that template references a generated ConfigMap, the old ConfigMap must still exist. A later sync can overwrite the undo with `main`'s desired state; follow up in Git rather than relying on an assumed external sync policy.

Run the same revision, pod, and client checks after recovery. A Ready pod with rejected refresh grants needs [account recovery](../workflows/oauth-enrollment.md), not another rollout. Rolling back or restarting with the same stored credentials cannot restore an expired OAuth grant; inspect pool health and preserved logs through [Diagnose the Proxy](diagnose-the-proxy.md) before replacing it again.
