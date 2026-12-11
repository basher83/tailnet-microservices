#!/usr/bin/env bash
# Print a single true/false decision for CI. Errors must fail closed.
set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "Usage: $0 <event> <ref> <before> <after>" >&2
  exit 2
fi

event="$1" ref="$2" before="$3" after="$4"
case "$event:$ref" in
  push:refs/tags/v*) echo true; exit 0 ;;
  push:refs/heads/main) ;;
  *) echo false; exit 0 ;;
esac

# Compare the full pushed range, not just the tip commit or a path-filtered API list.
for sha in "$before" "$after"; do
  if ! [[ "$sha" =~ ^[0-9a-f]{40}$ ]] || ! git cat-file -e "$sha^{commit}" 2>/dev/null; then
    echo "Cannot determine image inputs: push comparison commit is unavailable; not publishing." >&2
    exit 1
  fi
done

# Keep this inventory aligned with the builder's explicit COPY sources.
# The Dockerfile and its context-exclusion rules also affect the image.
# Markdown is excluded from the Docker context (.dockerignore) and from CI
# triggers (paths-ignore), so it neither changes nor publishes an image.
status=0
git diff --no-ext-diff --no-renames --quiet "$before" "$after" -- \
  Dockerfile .dockerignore Cargo.toml Cargo.lock crates/ services/oauth-proxy/ \
  ':(exclude)*.md' || status=$?
case "$status" in
  0) echo false ;;
  1) echo true ;;
  *)
    echo "Cannot determine image inputs: git diff failed ($status); not publishing." >&2
    exit "$status"
    ;;
esac
