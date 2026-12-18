# Performance Benchmarks

This document describes the benchmark strategy, covered workloads, expected
baselines, and regression-detection workflow for SorobanAnchor.

## Overview

SorobanAnchor maintains a Criterion-based benchmark suite (`benches/load_benchmarks.rs`)
that covers the most performance-sensitive paths in the contract and host layers.
Benchmarks run automatically on every push to `main` and results are stored as
GitHub Actions artifacts for trend analysis.

## Covered Benchmark Groups

| Group | What is measured | Hot path |
|-------|-----------------|----------|
| `attestation_verification` | Payload hash check + issuer lookup, single and batch | Every attestation submission |
| `batch_attestor_registration` | Uniqueness check + registry insertion at 10/50/100 attestors | Onboarding bursts |
| `rate_limit_check` | Token-bucket window enforcement at 100/500/1 000 concurrent calls | Every API call |
| `anchor_routing` | Fee-sorted anchor selection across 10/25/50 anchors | Every route call |
| `quote_routing` | Multi-anchor quote selection with expiry filtering at 10/25/50 quotes | Every settlement |
| `metadata_cache_lookup` | Hot-path cache hits and cold-path misses at 100/500/1 000 entries | Every metadata read |
| `transaction_status_normalization` | SEP-6/24 status string → `TransactionStatus` enum mapping | Every status poll |
| `replay_detection` | Hash-set lookup (replay) and insertion (new submission) | Every attestation |
| `deterministic_hash` | Canonical SHA-256-style 32-byte payload hashing | Every attestation hash |
| `batch_attestation` | Combined verify + replay-guard over 10/50/100 entries | Batch workflows |

## Performance Baselines

> **Important — informational reference only:** The numbers in this table are
> **not enforced as hard gates** in CI or in any automated check.  They are
> reference points measured on a known machine configuration so that developers
> have a stable frame of reference when reading Criterion output.  A result
> outside the range below does **not** fail a build or block a merge.  See
> [CI Integration](#ci-integration) for the exact CI behavior.

Baselines are measured on a single core (x86-64 @ ~3 GHz, Ubuntu 22.04) without
parallelism. These numbers serve as a guide for manual investigation; CI hardware
variance can cause fluctuations of 10–20 % without any real regression.

| Benchmark | Expected throughput / latency |
|-----------|-------------------------------|
| `attestation_verification/single_attestation_verification` | > 5 M ops/s |
| `attestation_verification/batch_attestation_verification_100` | > 3 M ops/s |
| `batch_attestor_registration/100` | < 50 µs |
| `rate_limit_check/1000` | > 10 M ops/s |
| `anchor_routing/50` | < 5 µs |
| `quote_routing/50` | < 10 µs |
| `metadata_cache_lookup/hit/1000` | > 20 M ops/s |
| `metadata_cache_lookup/miss/1000` | > 10 M ops/s |
| `transaction_status_normalization/single_normalize` | > 20 M ops/s |
| `transaction_status_normalization/batch_normalize_100` | > 15 M ops/s |
| `replay_detection/lookup_replay/10000` | > 20 M ops/s |
| `replay_detection/insert_new/10000` | < 500 ns per entry |
| `deterministic_hash/hash_32_bytes` | < 500 ns |
| `deterministic_hash/hash_1000_sequential` | < 1 ms |
| `batch_attestation/100` | < 200 µs |

## Running Benchmarks

```bash
# Run all benchmark groups (HTML reports at target/criterion/report/index.html)
cargo bench --bench load_benchmarks

# Save the current results as a named baseline
cargo bench --bench load_benchmarks -- --save-baseline main

# Compare future results against the saved baseline
cargo bench --bench load_benchmarks -- --baseline main

# Using the convenience script (documents all groups and baselines)
./scripts/run_benchmarks.sh
./scripts/run_benchmarks.sh --save main
./scripts/run_benchmarks.sh --compare main

# Using Make
make bench
make bench-save BASELINE=main
make bench-compare BASELINE=main
```

## Regression Detection

Criterion flags a regression when the confidence interval of the new measurement
does not overlap with the saved baseline. The CI workflow (`benchmarks` job in
`.github/workflows/ci.yml`) stores results as artifacts tagged with the commit
SHA, enabling:

1. **Post-merge comparison**: Download the artifact from a previous `main` push
   and compare it against the artifact from the current push.
2. **Manual comparison**: Save a local baseline before a change, apply the change,
   then run `--baseline` to see the delta.

### Interpreting Criterion output

- `change: [-2.5% -0.8% +1.1%]` — acceptable variance, no regression.
- `Performance has regressed. Old [X ns] New [Y ns]` — regression flagged.
- `Performance has improved. Old [X ns] New [Y ns]` — improvement detected.

For which results to trust and which runs you can compare, see the
[Interpretation Guide](#interpretation-guide).

## Interpretation Guide

Read this section before you act on a benchmark result or quote one in a pull
request.

### What the suite measures

Every group in `benches/load_benchmarks.rs` runs a simplified model of a hot
path. The types and functions are defined in the benchmark file itself. The
suite does not call the `anchorkit` crate, and `deterministic_hash` uses a
byte-mixing function, not SHA-256. As a result:

- A change under `src/` does not move these numbers. Only changes to
  `benches/load_benchmarks.rs`, the Rust toolchain, or dependencies do.
- The numbers say nothing about on-chain cost. For Soroban resource fees and
  storage rent, see [gas-and-storage-costs.md](gas-and-storage-costs.md).

### Reading a Criterion result

The output below is illustrative. The numbers are not measurements.

```text
anchor_routing/50       time:   [1.2001 µs 1.2104 µs 1.2215 µs]
                        thrpt:  [40.934 Melem/s 41.309 Melem/s 41.663 Melem/s]
                 change:
                        time:   [-0.9071% +0.3120% +1.4410%] (p = 0.62 > 0.05)
                        No change in performance detected.
```

| Field | Meaning | How to use it |
| --- | --- | --- |
| `time` | Lower bound, estimate, and upper bound of a 95 % confidence interval for one iteration | Compare the middle value. The width of the interval is the noise for that run. |
| `thrpt` | `time` converted using the group's `Throughput` annotation | Compare only for the same benchmark ID. Check the caveats below before you rely on it. |
| `change` | Difference from the saved baseline, with a p-value | Criterion reports a change only when p < 0.05 and the interval lies outside its ±1 % noise threshold (Criterion defaults). |
| `Found N outliers among 100 measurements` | Samples far from the rest | A high count usually means the machine was busy. Rerun before you read `change`. |

### Signal and noise by benchmark

| Benchmark IDs | What dominates the timing | How to read it |
| --- | --- | --- |
| `transaction_status_normalization/single_normalize`, `deterministic_hash/hash_32_bytes`, `attestation_verification/single_attestation_verification` | One operation of a few nanoseconds | Most sensitive to noise: a few percent is a fraction of a nanosecond. `single_normalize` always passes `"completed"`, so it is a best case; `batch_normalize_100` cycles through ten statuses and is more representative. |
| `replay_detection/lookup_replay/*` | One `contains` call per iteration | Use `time`, not `thrpt`. The group declares `Throughput::Elements(set_size)` for a single lookup, so `thrpt` is inflated by the set size. |
| `replay_detection/insert_new/*` | One insert, plus freeing the cloned set | Setup is excluded, but the routine owns the cloned set, so dropping it is timed. Compare only at the same set size; do not read it as pure insert cost. |
| `metadata_cache_lookup/hit/*`, `metadata_cache_lookup/miss/*` | Building each key with `format!`, then a lookup | Sensitive to the allocator and platform. Measures string allocation as much as the lookup. |
| `batch_attestor_registration/*` | Allocating a `HashMap` and cloning each attestor | Allocator-bound. Compare across runs on the same OS only. |
| `rate_limit_check/*` | One integer comparison per element | Reflects loop overhead more than rate-limit logic. Low relevance on its own. |
| `anchor_routing/*`, `quote_routing/*`, `batch_attestation/*`, `attestation_verification/batch_attestation_verification_100`, `transaction_status_normalization/batch_normalize_100` | A scan or loop over N elements | Best signal. Check how `time` grows across sizes: a change in growth rate matters more than a flat shift. |
| `deterministic_hash/hash_1000_sequential` | 1,024 hashes (256 × 4) | Throughput is declared as 1,000 elements, so `thrpt` is about 2 % low. Compare `time`. |

### When two results are comparable

Compare two results only when all of the following match:

- **Benchmark ID**: the same `group/function/parameter`. Throughput units differ
  between groups, so do not compare one group's `Melem/s` with another's.
- **Machine**: the same hardware, OS, and power state (on mains power, not
  thermally throttled), with no other heavy work running.
- **Toolchain and dependencies**: the same `rustc --version` output and the same
  resolved dependency versions.
- **Bench code**: if a pull request changes the function for a benchmark ID in
  `benches/load_benchmarks.rs`, the old baseline for that ID is no longer
  comparable. Say so in the pull request.

Results from two different machines are not comparable. That includes two CI
runs, because `ubuntu-latest` runners vary. Use the CI artifacts for trends
over many runs, not for a single before-and-after comparison. The
[Performance Baselines](#performance-baselines) table is a reference only:
compare your own before and after runs, not your machine against the table.

### Deciding whether a regression is real

1. Save a baseline before the change with `make bench-save BASELINE=before`.
2. Apply the change and run `make bench-compare BASELINE=before`, or
   `./scripts/run_benchmarks.sh --compare before`. The script exits non-zero
   when Criterion prints `Performance has regressed`. This is a local check
   only and does not run in CI.
3. Rerun the comparison. Treat the regression as real only when it
   reproduces. For the few-nanosecond IDs above, also check that the
   difference is larger than the spread between two runs without the change.
4. Check the cause. If neither `benches/load_benchmarks.rs`, the toolchain, nor
   dependencies changed, a flagged regression is noise.

### Reporting results in a pull request

When a pull request changes `benches/load_benchmarks.rs` or claims a
performance effect, include in the pull request description:

- The commands you ran and the baseline name.
- The `rustc --version` output, and the CPU model and OS.
- The `change` lines for each affected benchmark ID.

Do not paste hostnames, usernames, or absolute local paths from your machine.

## Adding New Benchmarks

When adding a new feature or changing a critical path:

1. Add a `fn bench_<group>(c: &mut Criterion)` function in `benches/load_benchmarks.rs`.
2. Add the function to the `criterion_group!` targets list.
3. Document the expected baseline in this file.
4. Save a baseline after the PR merges: `make bench-save BASELINE=main`.

### Guidelines

- Keep benchmark functions **pure** — no I/O, no random state, no side effects.
- Use `black_box()` on all inputs to prevent dead-code elimination.
- Size the `throughput()` annotation correctly (Elements, Bytes, or none).
- Use `BenchmarkId` for parameterised groups so Criterion tracks each size separately.

## CI Integration

The `benchmarks` job in `.github/workflows/ci.yml`:

- Runs **only on push to `main`** — it does not run on pull requests, so it
  never blocks or delays PR review.
- Executes `cargo bench --bench load_benchmarks -- --save-baseline ci` which
  **saves** the current run as a named baseline; it does **not** compare
  against a previous baseline and therefore cannot produce a pass/fail result.
- Uploads the Criterion HTML reports and raw JSON data as a GitHub Actions
  artifact named `benchmark-results-<sha>` with 90-day retention.
- **Does not fail the build on regression.** This is a deliberate design
  choice: CI hardware variance (CPU throttling, container scheduling, shared
  runners) routinely produces 10–20 % swings that do not reflect real code
  changes.  Treating these as failures would create flaky CI without
  providing useful signal.

> **Summary:** Benchmark results in CI are **purely informational**.  A slow
> benchmark result does not block a merge, does not fail a job, and is not a
> correctness signal.  The numbers are for trend analysis only.

To enforce hard regression gates in the future, parse
`target/criterion/*/estimates.json` in a post-benchmark step and compare
against stored baseline JSON files from a reference run.
