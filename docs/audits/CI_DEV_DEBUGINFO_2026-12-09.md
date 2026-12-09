# CI dev-profile debuginfo — 2026-12-09

Repo Assist measurement backing `CARGO_PROFILE_DEV_DEBUG: "0"` in `.github/workflows/ci.yml`.

![Benchmark chart](CI_DEV_DEBUGINFO_2026-12-09.svg)

## Hosted-runner reproduction (added in PR 113)

The figures in the rest of this document are Repo Assist's own, measured with its
own script inside its agent job. They were re-measured on GitHub-hosted runners
with the real Test job steps (checkout, mise, `Swatinem/rust-cache`, `mise run test`).
Each of 3 reps × 3 attempts ran a cold job (empty rust-cache, which it then saved)
followed by a warm job that restored that cache. That gives n = 9 per variant, with
`debug=2` (Cargo's dev default, which is main) as the baseline.
Source: [run 48229840192](https://github.com/basher83/tailnet-microservices/actions/runs/48229840192), attempts 1–3.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="CI_DEV_DEBUGINFO_2026-12-09-hosted-dark.svg">
  <img alt="Claimed vs reproduced reduction" src="CI_DEV_DEBUGINFO_2026-12-09-hosted-light.svg">
</picture>

| Metric (median, n=9) | debug=2 | debug=0 | Hosted change | Agent claim | Reproduced? |
| --- | --- | --- | --- | --- | --- |
| Cold `target/` size | 1595 MB | 679 MB | −57.4% | −57.4% | Yes |
| rust-cache payload (upload bytes) | 284.5 MB | 205.4 MB | −27.8% | −42.6% (pruned `target/` MB, a different measure) | Partly |
| Cold `mise run test` step | 71 s | 63 s | −11.3% | −16.0% | Partly; ranges overlap (51–93 s vs 44–79 s) |
| Warm test compile (cargo "Finished") | 12.41 s | 11.88 s | −4.3% | −29.0% | **No**; ranges overlap (8.2–16.3 s vs 9.7–12.9 s) |
| Warm `mise run test` step | 16 s | 16 s | 0% | −27.2% | **No** |

What holds: the size reductions, and a modest cold-build gain. What does not hold on
hosted runners: the warm-cache time gains, which were the headline compile metric.
Cache restore and save steps took 0–11 s either way, too coarse to show a difference.
Step times have 1 s resolution. Cargo's "Finished" time is reported to 10 ms.

Raw data (`cache_bytes` is the upload size for cold jobs and the restored size for warm jobs):

```csv
attempt,phase,variant,rep,job_id,test_step_s,cargo_compile_s,job_s,cache_bytes,target_MB
1,cold,debug0,r1,148050597269,69,64.0,83,205435730,679
1,cold,debug0,r2,148050597410,44,41.21,56,205405142,679
1,cold,debug0,r3,148050597559,74,69.0,86,205437536,679
2,cold,debug0,r1,148052113824,63,59.17,81,205421733,679
2,cold,debug0,r2,148052113645,54,50.45,65,205419043,679
2,cold,debug0,r3,148052113627,78,74.0,114,205434789,679
3,cold,debug0,r1,148053438194,79,75.0,95,205428670,679
3,cold,debug0,r2,148053437931,52,49.25,92,205435696,679
3,cold,debug0,r3,148053438284,61,57.69,76,205428441,679
1,cold,debug2,r1,148050597332,70,66.0,99,285524959,1595
1,cold,debug2,r2,148050597560,93,87.0,105,284469214,1595
1,cold,debug2,r3,148050596918,71,66.0,84,284489505,1595
2,cold,debug2,r1,148052113692,51,48.27,64,284434504,1595
2,cold,debug2,r2,148052113687,89,84.0,103,284452853,1595
2,cold,debug2,r3,148052113652,68,63.0,87,284482481,1595
3,cold,debug2,r1,148053438324,88,83.0,102,284457174,1595
3,cold,debug2,r2,148053438342,66,61.0,83,284479625,1595
3,cold,debug2,r3,148053438250,91,86.0,109,284483651,1595
1,warm,debug0,r1,148051347625,16,12.28,31,205435730,
1,warm,debug0,r2,148051347802,13,9.78,26,205405142,
1,warm,debug0,r3,148051347644,16,12.86,44,205437536,
2,warm,debug0,r1,148052930813,13,9.65,23,205421733,
2,warm,debug0,r2,148052930785,17,12.36,32,205419043,
2,warm,debug0,r3,148052930788,16,12.26,43,205434789,
3,warm,debug0,r1,148054225311,15,10.72,27,205428670,
3,warm,debug0,r2,148054225344,16,11.88,27,205435696,
3,warm,debug0,r3,148054225363,14,10.84,28,205428441,
1,warm,debug2,r1,148051347703,16,12.21,27,285524959,
1,warm,debug2,r2,148051347752,21,16.28,39,284469214,
1,warm,debug2,r3,148051347652,12,8.33,22,284489505,
2,warm,debug2,r1,148052930737,17,12.41,29,284434504,
2,warm,debug2,r2,148052930789,17,12.91,28,284452853,
2,warm,debug2,r3,148052930809,13,8.15,21,284482481,
3,warm,debug2,r1,148054225431,15,12.12,47,284457174,
3,warm,debug2,r2,148054225551,16,12.73,30,284479625,
3,warm,debug2,r3,148054225319,20,16.24,35,284483651,
```

The A/B workflow that produced this ran from commit 1b5d06c and was removed before
merge. To re-run it, restore this file as `.github/workflows/bench-debuginfo.yml`
on a PR branch:

```yaml
# TEMPORARY: A/B measurement for PR 113 (CARGO_PROFILE_DEV_DEBUG=0).
# Remove before merge. Each matrix cell runs the real Test job steps
# (checkout, mise, Swatinem/rust-cache, `mise run test`) twice: a cold
# job with an empty cache that saves it, then a warm job that restores it.
name: Bench debuginfo (temporary)

on:
  pull_request:
    branches: [main]
    paths:
      - ".github/workflows/bench-debuginfo.yml"

permissions:
  contents: read

jobs:
  cold:
    name: cold ${{ matrix.variant }} r${{ matrix.rep }}
    runs-on: ubuntu-latest
    strategy:
      fail-fast: false
      matrix:
        variant: [debug2, debug0]
        rep: [1, 2, 3]
    env:
      CARGO_TERM_COLOR: always
      # debug2 = Cargo's dev default (Cargo.toml sets no [profile.dev]).
      CARGO_PROFILE_DEV_DEBUG: ${{ matrix.variant == 'debug0' && '0' || '2' }}
    steps:
      - uses: actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803 # v6
      - uses: jdx/mise-action@c2a87611a18de5b3828c5652fe268e992400cb5c # v4.3.0
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2
        with:
          prefix-key: bench-${{ github.run_id }}-${{ github.run_attempt }}
          shared-key: ${{ matrix.variant }}-r${{ matrix.rep }}
      - name: mise run test
        run: mise run test
      - name: target size
        run: du -sm target | tee -a "$GITHUB_STEP_SUMMARY"

  warm:
    name: warm ${{ matrix.variant }} r${{ matrix.rep }}
    needs: cold
    runs-on: ubuntu-latest
    strategy:
      fail-fast: false
      matrix:
        variant: [debug2, debug0]
        rep: [1, 2, 3]
    env:
      CARGO_TERM_COLOR: always
      CARGO_PROFILE_DEV_DEBUG: ${{ matrix.variant == 'debug0' && '0' || '2' }}
    steps:
      - uses: actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803 # v6
      - uses: jdx/mise-action@c2a87611a18de5b3828c5652fe268e992400cb5c # v4.3.0
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2
        with:
          prefix-key: bench-${{ github.run_id }}-${{ github.run_attempt }}
          shared-key: ${{ matrix.variant }}-r${{ matrix.rep }}
          save-if: false
      - name: mise run test
        run: mise run test
```

## Claim

CI never runs a debugger against dev/test binaries, yet the default dev profile
(`debug = 2`) emits full DWARF for every dependency and test binary. Turning it off
only in CI reduces the rust-cache payload and the Test job's link time. The
`release` profile (`lto`, `codegen-units = 1`, `strip`, `panic = "abort"`), the
Docker image, and local developer builds are unchanged.

## Method

Local runner: 4 vCPU, rustc/cargo 1.100.1, `CARGO_INCREMENTAL=0` (as set by
`Swatinem/rust-cache`). Three runs per variant; medians reported.

- **Cold Test job:** empty `target/`, then `cargo test --workspace`.
- **rust-cache target size:** after the cold build, `cargo clean -p` for each workspace
  package (what rust-cache does before saving), then `du -sm target/`.
- **Warm-cache test compile / Test job:** from that pruned target, `cargo test --workspace --no-run`
  and `cargo test --workspace` respectively (the common CI case: dependencies cached and
  workspace crates rebuilt).

| Metric | Baseline (`debug = 2`) | `CARGO_PROFILE_DEV_DEBUG=0` | Change |
| --- | --- | --- | --- |
| rust-cache target size | 937 MB | 538 MB | −42.6% |
| Cold `target/` size | 1595 MB | 679 MB | −57.4% |
| Warm-cache test compile | 10.1 s | 7.2 s | −29.0% |
| Warm-cache Test job | 15.4 s | 11.2 s | −27.2% |
| Cold Test job | 71.2 s | 59.7 s | −16.0% |

Raw runs (seconds or MB):

```csv
variant,metric,run1,run2,run3
baseline,cold_test_job_s,70.61,72.11,71.15
baseline,cold_target_mb,1595,1595,1595
baseline,rust_cache_target_mb,937,937,937
baseline,warm_compile_s,10.48,10.09,10.03
baseline,warm_test_job_s,15.44,14.99,15.51
ci_debug0,cold_test_job_s,61.08,59.74,59.70
ci_debug0,cold_target_mb,679,679,679
ci_debug0,rust_cache_target_mb,538,538,538
ci_debug0,warm_compile_s,6.96,7.38,7.16
ci_debug0,warm_test_job_s,11.10,11.33,11.24
```

All test runs passed in both variants.

## Variants considered

Warm `--no-run` compile medians, same method:

| Variant | Warm compile | Cached target |
| --- | --- | --- |
| Baseline | 10.2 s | 937 MB |
| Dependencies only `debug = false` | 9.6 s | 538 MB |
| Workspace `line-tables-only`, dependencies `false` | 7.7 s | 538 MB |
| Same plus `split-debuginfo = "unpacked"` | 7.8 s | 538 MB |
| `debug = 0` everywhere (chosen, CI only) | 7.0 s | 538 MB |

Linking workspace test binaries dominates the warm path, so trimming only dependency
debuginfo shrinks the cache but barely helps compile time.

## Unchanged and out of scope

- **Build job (critical path):** the cold release build was 137 s. Most of that is the
  `aws-lc-sys` C build (~56 s) followed by the fat-LTO, single-codegen-unit link
  (~54 s). Changing either would change the shipped binary or the TLS crypto provider,
  so neither was changed here.
- **Lint job:** `cargo clippy` does not emit debuginfo.
- **Trade-off:** CI panic backtraces lose file and line numbers. CI does not set
  `RUST_BACKTRACE`, and assertion messages still include the source location.
- **One-time cache miss:** rust-cache hashes `CARGO_*` env vars into its key, so the
  first run after the change rebuilds from cold.
- Hosted-runner timings were not measured; GitHub Actions numbers include cache
  download and upload, which should benefit further from the smaller payload.
