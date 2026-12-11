#!/usr/bin/env bash
# Exercise the same publication decision used by CI, using only a scratch Git repo.
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
git init -q
git config user.name "Image policy test"
git config user.email "image-policy@example.invalid"
mkdir -p .github/workflows crates/common/src services/oauth-proxy/src scripts k8s
touch Cargo.toml Cargo.lock Dockerfile .dockerignore crates/common/src/lib.rs \
  services/oauth-proxy/src/main.rs .github/workflows/ci.yml scripts/pin-image.sh k8s/kustomization.yaml
git add .
git commit -qm "initial image inputs"
initial="$(git rev-parse HEAD)"

check() {
  local want="$1" actual
  shift
  actual="$("$repo/scripts/image-publication.sh" "$@")"
  if [[ "$want" != "$actual" ]]; then
    printf 'Expected %s, got %s for %s\n' "$want" "$actual" "$*" >&2
    exit 1
  fi
}

# The benchmark PR changes CI workflow, helper scripts, and docs only.
echo 'CARGO_PROFILE_DEV_DEBUG: "0"' >> .github/workflows/ci.yml
touch .github/workflows/ci-bench.yml scripts/ci-bench-report.py CHANGELOG.md
git add .
git commit -qm "CI-only optimization"
ci="$(git rev-parse HEAD)"
check false push refs/heads/main "$initial" "$ci"
check false push refs/heads/main "$ci" "$ci"
check false pull_request refs/pull/113/merge '' "$ci"
check true push refs/tags/v1.2.3 '' "$ci"
check false push refs/heads/feature '' "$ci"
check false push refs/tags/not-release '' "$ci"

# Each image input makes the aggregate pushed range publish.
for path in Dockerfile .dockerignore Cargo.toml Cargo.lock crates/common/src/lib.rs services/oauth-proxy/src/main.rs; do
  git reset -q --hard "$ci"
  echo 'changed' >> "$path"
  git add "$path"
  git commit -qm "change $path"
  check true push refs/heads/main "$ci" "$(git rev-parse HEAD)"
  check true push refs/heads/main "$initial" "$(git rev-parse HEAD)"
done
git reset -q --hard "$ci"
git rm -q services/oauth-proxy/src/main.rs
git commit -qm "delete source"
check true push refs/heads/main "$ci" "$(git rev-parse HEAD)"
check false pull_request refs/pull/42/merge '' "$(git rev-parse HEAD)"
git reset -q --hard "$ci"
echo 'changed' >> k8s/kustomization.yaml
echo 'changed' >> scripts/pin-image.sh
git add .
git commit -qm "manifest validation only"
check false push refs/heads/main "$ci" "$(git rev-parse HEAD)"

# Markdown is excluded from the Docker context and from CI triggers, so a
# README under an image-input directory neither changes nor publishes the image.
git reset -q --hard "$ci"
mkdir -p crates/common services/oauth-proxy
echo 'docs' >crates/common/README.md
echo 'docs' >services/oauth-proxy/NOTES.md
git add .
git commit -qm "docs under image inputs"
check false push refs/heads/main "$ci" "$(git rev-parse HEAD)"

# Missing or invalid history must stop publication rather than guess.
for before in '' "$(printf '%040d' 0)" "$(printf '%040d' 1)"; do
  if "$repo/scripts/image-publication.sh" push refs/heads/main "$before" "$ci" >out 2>err; then
    echo "Missing comparison base was accepted" >&2
    exit 1
  fi
  test ! -s out
  grep -q 'Cannot determine image inputs' err
done

# The release inventory must stay consistent with what the Docker builder copies.
expected=$'COPY Cargo.toml Cargo.lock ./\nCOPY crates/ crates/\nCOPY services/oauth-proxy/ services/oauth-proxy/'
actual="$(grep '^COPY ' "$repo/Dockerfile" | grep -v '^COPY --from=')"
if [[ "$actual" != "$expected" ]]; then
  echo 'Docker build inputs changed; update the publication inventory and tests together.' >&2
  exit 1
fi
echo 'Image publication policy tests passed'
