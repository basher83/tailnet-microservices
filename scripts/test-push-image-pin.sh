#!/usr/bin/env bash
# shellcheck disable=SC2016 # RACE hooks are literal scripts, expanded when they run.
# Exercise the deploy job's pin push against a scratch origin, including a
# commit that lands on main while the release image is still building.
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

digest="sha256:$(printf 'a%.0s' {1..64})"
export PIN_BACKOFF=0
export GIT_AUTHOR_NAME="Pin test" GIT_AUTHOR_EMAIL="pin-test@example.invalid"
export GIT_COMMITTER_NAME="Pin test" GIT_COMMITTER_EMAIL="pin-test@example.invalid"

# Stand-in for scripts/pin-image.sh: write the tag and digest the real script
# writes, without needing kustomize. Before it returns, it runs whatever the
# test placed in $RACE, simulating pushes that land during the deploy job.
cat >"$scratch/fake-pin" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'newTag: %s\ndigest: %s\n' "$2" "$3" >"$1/kustomization.yaml"
if [[ -s "$RACE" ]]; then bash "$RACE"; fi
EOF
chmod +x "$scratch/fake-pin"
export PIN_IMAGE="$scratch/fake-pin" RACE="$scratch/race.sh"

# Push a commit touching $1 to origin from a second clone.
# RACE scripts below are written with single quotes on purpose: they expand when run.
cat >"$scratch/advance.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
cd "$SCRATCH/other"
git pull -q --ff-only origin main
echo "$RANDOM" >>"$1"
git add "$1"
git commit -qm "concurrent change to $1"
git push -q origin HEAD:main
EOF
chmod +x "$scratch/advance.sh"
export SCRATCH="$scratch"

setup() {
  rm -rf "$scratch/origin.git" "$scratch/work" "$scratch/other" "$RACE"
  git init -q --bare -b main "$scratch/origin.git"
  git clone -q "$scratch/origin.git" "$scratch/work" 2>/dev/null
  cd "$scratch/work"
  mkdir -p .github/workflows crates/common/src k8s scripts
  cp "$repo/scripts/image-publication.sh" scripts/
  touch Cargo.toml Cargo.lock Dockerfile .dockerignore crates/common/src/lib.rs \
    .github/workflows/ci.yml k8s/kustomization.yaml
  git add .
  git commit -qm "initial"
  echo 'fn main() {}' >crates/common/src/lib.rs
  git commit -qam "runtime change"
  git push -q origin HEAD:main
  release="$(git rev-parse HEAD)"
  git clone -q "$scratch/origin.git" "$scratch/other" 2>/dev/null
}

origin_log() { git --git-dir="$scratch/origin.git" log --format=%s main; }
pinned_tag() { git --git-dir="$scratch/origin.git" show main:k8s/kustomization.yaml | sed -n 's/^newTag: //p'; }

fail() {
  echo "FAIL: $*" >&2
  echo "origin main:" >&2
  origin_log >&2
  exit 1
}

run_pin() { "$repo/scripts/push-image-pin.sh" "$release" "$digest"; }

# 1. Nothing else lands: the pin commit goes straight on top of the release.
setup
run_pin >/dev/null || fail "plain pin push failed"
[[ "$(pinned_tag)" == "sha-${release:0:7}" ]] || fail "plain pin not recorded"
[[ "$(git --git-dir="$scratch/origin.git" log -1 --format=%s main)" == "deploy: pin image to sha-${release:0:7}@${digest:0:19} [skip ci]" ]] ||
  fail "unexpected pin commit message"

# 2. A CI-only push lands on main while the deploy job runs. Before the fix,
# the job pushed a commit based on the release commit and was rejected.
setup
echo '"$SCRATCH/advance.sh" .github/workflows/ci.yml; : >"$RACE"' >"$RACE"
run_pin >/dev/null || fail "pin push did not survive a concurrent CI-only push"
[[ "$(pinned_tag)" == "sha-${release:0:7}" ]] || fail "pin lost after concurrent CI-only push"
grep -q 'concurrent change to .github/workflows/ci.yml' <<<"$(origin_log)" ||
  fail "concurrent CI-only commit was overwritten"

# 3. A newer runtime change already reached main: its own run publishes and
# pins a newer image, so this older release must not pin over it.
setup
"$scratch/advance.sh" crates/common/src/lib.rs
out="$(run_pin)" || fail "superseded release should exit cleanly"
grep -q 'superseded' <<<"$out" || fail "superseded release did not say so"
[[ -z "$(pinned_tag)" ]] || fail "superseded release pinned an older image"

# 4. The newer runtime change races in during the job: re-check, then stand down.
setup
echo '"$SCRATCH/advance.sh" Cargo.lock; : >"$RACE"' >"$RACE"
out="$(run_pin)" || fail "release superseded mid-run should exit cleanly"
grep -q 'superseded' <<<"$out" || fail "mid-run supersession not reported"
[[ -z "$(pinned_tag)" ]] || fail "release superseded mid-run still pinned"

# 5. Contention that never clears fails the job instead of reporting success.
setup
echo '"$SCRATCH/advance.sh" .github/workflows/ci.yml' >"$RACE"
if PIN_ATTEMPTS=3 run_pin >/dev/null 2>&1; then fail "persistent rejection reported success"; fi
[[ -z "$(pinned_tag)" ]] || fail "persistent rejection left a pin"

# 6. A release commit that main no longer contains must not be pinned.
setup
git -C "$scratch/other" reset -q --hard HEAD~1
git -C "$scratch/other" commit -q --allow-empty -m "rewritten history"
git -C "$scratch/other" push -q -f origin HEAD:main
if run_pin >/dev/null 2>&1; then fail "pinned a release missing from main"; fi
[[ -z "$(pinned_tag)" ]] || fail "pinned a release missing from main"

# 7. A docs-only push under an image-input directory starts no CI run and
# publishes nothing, so it must not make the release stand down.
setup
echo '"$SCRATCH/advance.sh" crates/common/README.md; : >"$RACE"' >"$RACE"
run_pin >/dev/null 2>&1 || fail "docs-only push under crates/ broke the pin push"
[[ "$(pinned_tag)" == "sha-${release:0:7}" ]] || fail "docs-only push under crates/ suppressed the pin"

# 8. Re-running a job whose pin already landed succeeds without a new commit.
setup
run_pin >/dev/null || fail "first pin failed"
before="$(git --git-dir="$scratch/origin.git" rev-parse main)"
run_pin >/dev/null || fail "re-run after a successful pin failed"
[[ "$(git --git-dir="$scratch/origin.git" rev-parse main)" == "$before" ]] || fail "re-run added a commit"

# 9. A policy error must stop the job, not be read as "not superseded".
setup
printf '#!/usr/bin/env bash\necho broken >&2\nexit 3\n' >"$scratch/broken-policy"
chmod +x "$scratch/broken-policy"
if PIN_POLICY="$scratch/broken-policy" run_pin >/dev/null 2>&1; then fail "policy error reported success"; fi
[[ -z "$(pinned_tag)" ]] || fail "policy error still pinned"

echo 'Image pin push tests passed'
