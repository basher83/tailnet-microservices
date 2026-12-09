#!/usr/bin/env bash
# Measure one CI bench job and write its result as JSON.
# Usage: measure.sh <cold|warm> <variant> <rep> <env-spec> <cache-hit> <out.json>
# Runs `mise run test` (the CI Test job's command) and records timings and
# sizes measured inside this job. The report job aggregates these files.
set -euo pipefail
phase=$1 variant=$2 rep=$3 spec=$4 cache_hit=$5 out=$6

dir_mb() { { du -scm "$@" 2>/dev/null || true; } | tail -1 | cut -f1; }
cargo_home=${CARGO_HOME:-$HOME/.cargo}

# Uncompressed size of what rust-cache restored (warm) or found (cold), before the build.
cache_content_mb=$(dir_mb target "$cargo_home/registry/index" "$cargo_home/registry/cache" "$cargo_home/git")

start=$(date +%s.%N)
set +e
mise run test 2>&1 | tee test.log
rc=${PIPESTATUS[0]}
set -e
end=$(date +%s.%N)

# Cargo's own compile time, e.g. "Finished `test` profile [unoptimized] target(s) in 1m 06s".
compile=$(sed 's/\x1b\[[0-9;]*m//g' test.log | grep -oE 'Finished `test` profile .* in [0-9m .]+s$' | tail -1 | sed -E 's/.* in //' || true)

jq -n \
  --arg phase "$phase" --arg variant "$variant" --argjson rep "$rep" --arg env "$spec" \
  --arg cache_hit "$cache_hit" --argjson rc "$rc" \
  --arg test_s "$(awk -v a="$start" -v b="$end" 'BEGIN{printf "%.3f", b-a}')" --arg compile "$compile" \
  --argjson cache_content_mb "${cache_content_mb:-0}" --argjson target_mb "$(dir_mb target)" \
  --arg job "$GITHUB_JOB" --arg run_id "$GITHUB_RUN_ID" --arg attempt "$GITHUB_RUN_ATTEMPT" \
  --arg runner "${RUNNER_NAME:-}" \
  '{phase:$phase, variant:$variant, rep:$rep, env:$env, cache_hit:($cache_hit=="true"),
    exit_code:$rc, test_s:($test_s|tonumber), cargo_compile:$compile,
    cache_content_mb:$cache_content_mb, target_mb:$target_mb,
    run_id:$run_id, attempt:$attempt, runner:$runner}' > "$out"
cat "$out"
exit "$rc"
