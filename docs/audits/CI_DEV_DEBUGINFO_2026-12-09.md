# CI dev-profile debuginfo — 2026-12-09

Repo Assist measurement backing `CARGO_PROFILE_DEV_DEBUG: "0"` in `.github/workflows/ci.yml`.

![Benchmark chart](CI_DEV_DEBUGINFO_2026-12-09.svg)

## Hosted-runner reproduction

Everything below is Repo Assist's own measurement, taken with its own script
inside its agent job. The hosted-runner check is the CI bench
(`.github/workflows/ci-bench.yml`), which writes its own report to the run's job
summary, a PR comment, and the `ci-bench-report` artifact. For this change, see the
bench report on PR 113.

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

Warm `--no-run` compile medians from a separate set of local runs (not the raw runs above, which time the full warm Test job), same method:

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
- Hosted-runner timings were not measured by Repo Assist. Superseded: hosted
  results come from the CI bench (see "Hosted-runner reproduction" above), and its
  report, not this document's local table, is the hosted result.
