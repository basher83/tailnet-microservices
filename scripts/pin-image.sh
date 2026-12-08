#!/usr/bin/env bash
# Pin the proxy image in a kustomization to an immutable tag@digest, then
# render the kustomization and fail unless the Deployment image carries that
# digest.
#
# CI's deploy job runs this on k8s/ with the digest docker/build-push-action
# reported. The manifests workflow runs it with --check on a scratch copy
# and a synthetic digest, so the rendered form is verified on every PR that
# touches this script, k8s/, or the workflow.
#
# Usage: scripts/pin-image.sh [--check] <kustomization-dir> <tag> <digest>
# Needs: kustomize (standalone, for `edit`) and kubectl (for `kustomize`).
set -euo pipefail

IMAGE="ghcr.io/basher83/tailnet-microservices/anthropic-oauth-proxy"

check=false
if [[ "${1:-}" == "--check" ]]; then
  check=true
  shift
fi
if [[ $# -ne 3 ]]; then
  echo "usage: $0 [--check] <kustomization-dir> <tag> <digest>" >&2
  exit 2
fi
dir="$1" tag="$2" digest="$3"

if [[ ! "$tag" =~ ^sha-[0-9a-f]{7}$ ]]; then
  echo "refusing to pin: tag '$tag' is not sha-<7 hex>" >&2
  exit 1
fi
if [[ ! "$digest" =~ ^sha256:[0-9a-f]{64}$ ]]; then
  echo "refusing to pin: digest '$digest' is not sha256:<64 hex>" >&2
  exit 1
fi

if $check; then
  scratch="$(mktemp -d)"
  trap 'rm -rf "$scratch"' EXIT
  cp -R "$dir/." "$scratch/"
  dir="$scratch"
fi

(cd "$dir" && kustomize edit set image "${IMAGE}:${tag}@${digest}")

grep -q "newTag: ${tag}$" "$dir/kustomization.yaml" || {
  echo "kustomization.yaml lacks newTag: ${tag}" >&2
  exit 1
}
grep -q "digest: ${digest}$" "$dir/kustomization.yaml" || {
  echo "kustomization.yaml lacks digest: ${digest}" >&2
  exit 1
}

rendered="$(kubectl kustomize "$dir" | awk '$1 == "image:" || $1 == "-" && $2 == "image:" { print $NF }' | grep -F "$IMAGE" || true)"
echo "rendered image: ${rendered:-<none>}"
if [[ -z "$rendered" || "$(wc -l <<<"$rendered")" -ne 1 ]]; then
  echo "expected exactly one rendered proxy image" >&2
  exit 1
fi
if [[ "$rendered" != *"@${digest}" ]]; then
  echo "rendered image is not pinned to ${digest}" >&2
  exit 1
fi
