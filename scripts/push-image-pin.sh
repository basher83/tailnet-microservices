#!/usr/bin/env bash
# Commit the deploy job's image pin to main, tolerating pushes that land on
# main while the release image builds.
#
# CI-only pushes validate without publishing, so their runs never pin. If one
# advances main during a release run, a pin commit based on the release commit
# would be rejected and nothing would repin. Instead, each attempt rebuilds the
# pin on the current tip of main and retries a rejected push. Before pinning,
# it stands down if main already holds newer image inputs: that run publishes
# and pins its own image, and an older pin must not overwrite it.
#
# Usage: scripts/push-image-pin.sh <release-commit-sha> <digest>
# Env:   PIN_ATTEMPTS (default 5), PIN_BACKOFF seconds (default 5),
#        PIN_IMAGE, PIN_POLICY (default scripts/pin-image.sh and
#        scripts/image-publication.sh; tests substitute stubs).
# Needs: a full-history checkout with push credentials, and git user config.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <release-commit-sha> <digest>" >&2
  exit 2
fi
release="$1" digest="$2"
if [[ ! "$release" =~ ^[0-9a-f]{40}$ ]]; then
  echo "refusing to pin: release '$release' is not a full commit SHA" >&2
  exit 1
fi
attempts="${PIN_ATTEMPTS:-5}" backoff="${PIN_BACKOFF:-5}"
tag="sha-${release::7}"

# Each attempt checks out main's tip, which can change scripts/. Run the
# helpers this release shipped with.
here="$(cd "$(dirname "$0")" && pwd)"
tools="$(mktemp -d)"
trap 'rm -rf "$tools"' EXIT
policy="${PIN_POLICY:-}"
if [[ -z "$policy" ]]; then
  cp "$here/image-publication.sh" "$tools/"
  policy="$tools/image-publication.sh"
fi
pin="${PIN_IMAGE:-}"
if [[ -z "$pin" ]]; then
  cp "$here/pin-image.sh" "$tools/"
  pin="$tools/pin-image.sh"
fi

for ((attempt = 1; ; attempt++)); do
  git fetch -q origin refs/heads/main
  tip="$(git rev-parse FETCH_HEAD)"
  if ! git merge-base --is-ancestor "$release" "$tip"; then
    echo "refusing to pin: $release is not on main ($tip)" >&2
    exit 1
  fi
  # Fails closed: a policy error stops the job rather than pinning.
  newer="$("$policy" push refs/heads/main "$release" "$tip")"
  if [[ "$newer" == true ]]; then
    echo "Release $tag superseded: main has newer image inputs, whose run pins its own image."
    exit 0
  fi

  git checkout -q --detach "$tip"
  "$pin" k8s "$tag" "$digest"
  git add k8s/kustomization.yaml
  if git diff --cached --quiet; then
    echo "main already pins $tag@$digest"
    exit 0
  fi
  git commit -qm "deploy: pin image to $tag@${digest:0:19} [skip ci]"
  if git push -q origin "HEAD:refs/heads/main"; then
    echo "Pinned $tag@$digest on main (attempt $attempt)"
    exit 0
  fi
  if ((attempt >= attempts)); then
    echo "Pin push for $tag rejected $attempt times; main kept moving. Re-run this job." >&2
    exit 1
  fi
  echo "Pin push for $tag rejected; main moved. Retrying on the new tip." >&2
  sleep $((backoff * attempt))
done
