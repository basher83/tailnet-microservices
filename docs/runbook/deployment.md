# Deployment & Operations

> **Operational Runbook** · [Index](./README.md) · [Deployment](./deployment.md) · [Accounts](./accounts.md) · [Monitoring](./monitoring.md) · [Troubleshooting](./troubleshooting.md) · [Clients](./clients.md) · [Header Parity](./header-parity.md)

## How Deployments Work

`.github/workflows/ci.yml` runs Rust lint, audit, test, release build and Docker validation for qualifying PRs and pushes. Passing CI is not permission to ship: a push to `main` publishes only if its full pushed range changes the Dockerfile, its context exclusions, the Cargo manifests or lockfile, the workspace crates, or the proxy service (Markdown files excepted, since the Docker context excludes them). A CI-only change still validates but does not publish. If Git cannot establish the range, the policy fails without publishing. A `v*` release tag may publish explicitly but does not update the Kubernetes pin.

After a qualifying `main` image is pushed to GHCR, the deploy job runs `scripts/pin-image.sh`. It writes both the tag (`newTag`) and the pushed image's digest (`digest`) to `k8s/kustomization.yaml`, renders it, and fails unless the Deployment image is pinned to that digest. It then pushes a `[skip ci]` commit to `main`. A missing digest fails the job instead of creating a tag-only reference.

`scripts/push-image-pin.sh` builds that commit on the current tip of `main`, not on the release commit, because a CI-only push can land while the image builds and its run will not pin. A rejected push is retried on the new tip, up to five attempts. If `main` already holds newer image inputs by then, the job stands down: that later run publishes and pins its own image, and an older pin must not overwrite it. If the newer run fails before publishing, or its push carried `[skip ci]`, the pin stays on the previous image until the next release input lands. A job that is still rejected after the last attempt fails, and re-running it is safe.

The digest is the one `docker/build-push-action` reports: the OCI image index GHCR serves for the tag (one `linux/amd64` manifest plus a buildx attestation). A `sha-<7char>` tag can be overwritten by a rebuild of the same commit; the digest pins exactly the image the Docker job pushed.

Changes under `k8s/` trigger the separate `.github/workflows/manifests.yml` workflow, which only renders and validates the manifests. A commit containing both runtime and Kubernetes changes triggers both workflows. Markdown-only changes trigger neither workflow.

ArgoCD watches `main` at path `k8s/` but **has no automated sync policy** (checked 2026-09-23: `spec.syncPolicy` carries only `CreateNamespace=true` and `ServerSideApply=true`). This is an intentional manual promotion gate owned by the GitOps repository: a CI image-tag commit leaves the Application `OutOfSync` until someone syncs it. Do not enable auto-sync as a workaround.

`mise run live:validate` prints the image tag on `origin/main`, the image the Deployment is running, and the last ArgoCD sync time, and warns (without failing) when they differ. `Healthy` alone does not mean the running code is current: on 2026-11-07 the Application was Healthy while still running `sha-76c2c4a` from its 2026-09-23 sync.

To promote, either use the `argocd` CLI (`argocd app sync anthropic-oauth-proxy`, needs a live login) or request the sync through the Kubernetes API, which is what the CLI does underneath:

```bash
kubectl -n argocd patch application anthropic-oauth-proxy --type merge -p '{
  "operation": {
    "initiatedBy": {"username": "<who>"},
    "info": [{"name": "reason", "value": "<why>"}],
    "sync": {"revision": "main", "prune": false,
             "syncOptions": ["CreateNamespace=true", "ServerSideApply=true"]}}}'
kubectl -n argocd get application anthropic-oauth-proxy \
  -o jsonpath='{.status.operationState.phase} {.status.operationState.syncResult.revision}{"\n"}'
kubectl -n anthropic-oauth-proxy rollout status deploy/anthropic-oauth-proxy
```

Capture the current pod's logs **before** syncing (see [Monitoring](./monitoring.md)); they are gone once the pod is replaced. The Deployment runs one replica with no surge, so expect a short window (10 to 25 s observed) of 502s from the tailnet ingress while the pod is swapped.

```text
runtime commit on main
  → CI required by docker: lint + audit + test + release build
  → CI docker job: build + push to ghcr.io (tagged sha-<7char>)
  → CI deploy job: pin kustomization.yaml newTag + digest, commit [skip ci]
  → ArgoCD: Application goes OutOfSync; manual sync promotes (see above)

CI-only commit on main
  → CI validation, including Docker build without push
  → no image publication or Kubernetes image-pin change

k8s-only commit on main
  → Kubernetes Manifests: render + validate
  → ArgoCD: Application goes OutOfSync; manual sync promotes
```

The `newTag` and `digest` fields in `k8s/kustomization.yaml` are machine-managed by CI. Do not edit them manually — the next CI run will overwrite them. `newTag` is kept for people reading the file; the digest is what pins the image.

The manifests workflow runs `scripts/pin-image.sh --check` on a scratch copy of `k8s/` with a synthetic digest, so a change to the script or the kustomization that breaks the pin fails on the pull request.

## Bootstrap Deploy

For first-time setup before ArgoCD is configured, or to apply manifests directly:

```bash
kubectl apply -k k8s/
```

No secrets are required. The container image is public on GHCR (anonymous pull). Tailnet authentication is handled by the Tailscale Operator. This creates the namespace, ServiceAccount, ConfigMap, PVC, Deployment, Services (proxy + admin), and Ingress. The Tailscale Operator detects the Ingress and creates a StatefulSet to proxy from the tailnet to the ClusterIP.

## Verify Deployment

```bash
kubectl -n anthropic-oauth-proxy get pods
kubectl -n anthropic-oauth-proxy logs deployment/anthropic-oauth-proxy
```

A healthy startup sequence in the logs (JSON structured):

```text
{"message":"starting anthropic-oauth-proxy",...}
{"message":"loading configuration","path":"/etc/anthropic-oauth-proxy/config.toml",...}
{"message":"configuration loaded","listen_addr":"0.0.0.0:8080",...}
{"message":"state: Starting",...}
{"message":"state: Running — accepting requests","addr":"0.0.0.0:8080",...}
```

Verify the Tailscale Operator created its proxy StatefulSet:

```bash
kubectl -n anthropic-oauth-proxy get statefulset
```

## End-to-End Test

Test the full request path over the tailnet. Requests must use HTTPS against the Tailscale FQDN (not the short MagicDNS name, which lacks a valid TLS cert for curl). No credentials are needed in the request — the proxy injects everything.

```bash
curl -s -X POST "https://anthropic-oauth-proxy.tailfb3ea.ts.net/v1/messages" \
  -H "Content-Type: application/json" \
  -d '{
    "model": "claude-haiku-4-5-20251001",
    "max_tokens": 64,
    "messages": [{"role": "user", "content": "Say hello in exactly 5 words."}]
  }' | jq .
```

A successful response contains `"type": "message"` with a `content` array and `usage` block. The request path is:

```text
curl → tailnet (WireGuard) → Tailscale Ingress (TLS termination)
     → Service (ClusterIP :80) → proxy (:8080, OAuth token injection)
     → api.anthropic.com → 200 OK
```

Common failures at this stage:

| Symptom | Cause |
|---------|-------|
| Connection refused on port 80 | Using `http://` instead of `https://`, or using the short MagicDNS name without port 443 |
| TLS handshake error | Using the short name `anthropic-oauth-proxy` instead of the FQDN `anthropic-oauth-proxy.tailfb3ea.ts.net` |
| 400 from Cloudflare | Request reached Anthropic but was malformed — check proxy logs for the request_id |
| 401 Unauthorized | Token expired or invalid — check `curl -s http://localhost:9090/admin/pool \| jq .` (requires admin port-forward) |
| 503 Service Unavailable | Pool exhausted — no available accounts |


## Updating Configuration

The ConfigMap is generated from `k8s/config.toml` by kustomize. To change configuration, edit the file, commit, and push to `main`. ArgoCD detects the ConfigMap hash change and triggers a rollout.

To force a restart without a config change (e.g., to pick up refreshed credentials from the PVC), first check the log for [credentials that are not saved yet](./monitoring.md#credential-save-failures):

```bash
kubectl -n anthropic-oauth-proxy rollout restart deployment/anthropic-oauth-proxy
```

ArgoCD will not revert a manual restart — the Deployment spec hasn't changed, only the pod template annotation has.

## Rollback

There are two Git rollback paths. Without auto-sync, a manual `rollout undo` is not reverted by ArgoCD, but it is also invisible to Git, so prefer one of these.

**Restore the exact previous image** (fastest, no rebuild). Revert the `deploy:` commit that pinned the bad image. The revert re-pins the previous `newTag` and `digest`. It touches only `k8s/`, so CI does not run, but the manifests workflow validates it on push. The deploy commit's message carries `[skip ci]`, and `git revert`'s default message would copy it and skip that validation too, so write your own message:

```bash
git log --oneline -- k8s/kustomization.yaml | head -3   # find the bad "deploy: pin image ..." commit
git revert --no-commit <deploy-commit>
git commit -m "revert: restore previous proxy image pin"
git push origin main
```

Before syncing, confirm GHCR still serves the restored digest itself (not what the tag points to now; a rebuild can move the tag while the old digest stays pullable). Expect `HTTP/2 200`:

```bash
IMAGE=basher83/tailnet-microservices/anthropic-oauth-proxy
DIGEST=$(awk '/digest:/ {print $2}' k8s/kustomization.yaml)
TOKEN=$(curl -s "https://ghcr.io/token?scope=repository:${IMAGE}:pull" | jq -r .token)
curl -sI -H "Authorization: Bearer ${TOKEN}" \
  -H 'Accept: application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json' \
  "https://ghcr.io/v2/${IMAGE}/manifests/${DIGEST}" | head -1
```

One exception: reverting the *first* digest-pinned deploy commit restores a tag-only pin, because the commit before it had no `digest:`. In that case look up the previous tag's digest and pin it in the same revert commit, so the restored deploy is still pinned. Run this between `git revert --no-commit` and `git commit`, with `IMAGE` and `TOKEN` set as in the check above (it needs standalone `kustomize` and `kubectl`):

```bash
TAG=$(awk '/newTag:/ {print $2}' k8s/kustomization.yaml)   # after `git revert --no-commit`
DIGEST=$(curl -sI -H "Authorization: Bearer ${TOKEN}" \
  -H 'Accept: application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json' \
  "https://ghcr.io/v2/${IMAGE}/manifests/${TAG}" | awk 'tolower($1) == "docker-content-digest:" {print $2}' | tr -d '\r')
scripts/pin-image.sh k8s "$TAG" "$DIGEST"
git add k8s/kustomization.yaml
```

That digest is whatever the tag points to now. It matches the image that ran before unless the tag was overwritten by a rebuild after that deploy.

**Revert the code.** Revert the code commit on `main` and push. CI rebuilds the previous code and pins the new build. The rebuild is not bit-reproducible, so this produces a *new* digest, not the one that ran before. Then sync the Application as above.

```bash
git revert <code-commit>
git push origin main
```

If you take the first path, follow up with a code revert or fix as well: the next runtime commit on `main` pins a fresh build of whatever code is there.

For emergencies where you need to act faster than the CI pipeline:

```bash
kubectl -n anthropic-oauth-proxy rollout undo deployment/anthropic-oauth-proxy
```

The next manual sync will overwrite that state with whatever `main` says, so follow up with a Git revert.


## Graceful Shutdown

On SIGTERM (Kubernetes pod termination), the proxy stops accepting new connections and waits for in-flight requests to complete. The `in_flight` atomic counter tracks active requests. The proxy enforces a 5-second `DRAIN_TIMEOUT` starting from when it receives the signal. If in-flight requests complete within 5 seconds, shutdown is clean. If not, the proxy force-exits after 5 seconds regardless of the Kubernetes `terminationGracePeriodSeconds`.

The shutdown sequence logged:

```text
{"message":"received SIGTERM, shutting down",...}
{"message":"all in-flight requests drained",...}
{"message":"shutdown complete",...}
```

If requests are still in flight when the 5-second drain timeout expires:

```text
{"message":"drain timeout exceeded, forcing shutdown","remaining":3,"drain_timeout_secs":5,...}
```

## Resource Limits

Default resource configuration from `k8s/deployment.yaml`:

| Container | CPU request | CPU limit | Memory request | Memory limit |
|-----------|-------------|-----------|----------------|--------------|
| proxy | 50m | 500m | 32Mi | 128Mi |

The proxy binary is approximately 5MB and has minimal memory overhead. Increase memory limits if serving large request/response bodies concurrently, though the 10 MiB body size limit provides a natural ceiling.

