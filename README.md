# rust-cache-benchmarks

Concurrent in-memory cache benchmarks for Rust. Compares throughput, hit rate, and latency across 14 caching libraries under a realistic Zipfian workload.

## Caches compared

| Crate | Strategy |
|---|---|
| [moka](https://crates.io/crates/moka) | TinyLFU / W-TinyLFU |
| [mini-moka](https://crates.io/crates/mini-moka) | TinyLFU (lighter weight) |
| [quick_cache](https://crates.io/crates/quick_cache) | LRU / CLOCK-Pro |
| [schnellru](https://crates.io/crates/schnellru) | LRU |
| [stretto](https://crates.io/crates/stretto) | Ristretto (TinyLFU) |
| [lru](https://crates.io/crates/lru) | LRU |
| [TinyUFO](https://crates.io/crates/TinyUFO) | TinyUFO |
| [foyer](https://crates.io/crates/foyer) | S3-FIFO |
| [cached](https://crates.io/crates/cached) | LRU (proc-macro) |
| [clru](https://crates.io/crates/clru) | Count-Min LRU |
| [lru-mem](https://crates.io/crates/lru-mem) | Memory-bounded LRU |
| [sieve-cache](https://crates.io/crates/sieve-cache) | SIEVE |
| [caches](https://crates.io/crates/caches) | Two-Queue |
| [s3dashmap](https://github.com/shopify-playground/s3dashmap) | S3-FIFO + DashMap |

## Requirements

- Rust toolchain (pinned in `rust-toolchain.toml` — installed automatically via `rustup`)
- For best results, run on a quiet machine (no other heavy processes)

## Build and run

```bash
# Run all caches (release build is required for meaningful numbers)
cargo run --release

# Run a subset
cargo run --release -- --caches moka,quick_cache,s3dashmap

# Override config parameters at runtime (no recompile needed)
cargo run --release -- --size 10000 --zipf 0.9
cargo run --release -- --pattern uniform --ratio 0.5
cargo run --release -- --size 50000 --keys 800000 --iters 20

# Print brief flag summary
cargo run --release -- --help

# Print full configuration reference, CLI flags, and benchmark methodology
cargo run --release -- --info
```

> **Note:** `.cargo/config.toml` sets `-C target-cpu=native` so the binary is
> optimised for the machine it is built on. Do not compare binaries built on
> different machines.

## Output

```
❯ cargo run --release
    Finished `release` profile [optimized] target(s) in 0.11s
     Running `target/release/cache-bench`
cache_size=30000 tasks=16 keys=16x value=5KB r/w=80/20 n=30 warmup=1 pattern=Zipfian zipf=1.07 key_size=0 cold-start=no
zipf: top-20% got 84.9% of ops, 17.5% key coverage  OK

cache          ops/sec  ±ci95      cv%    n    p50µs    p99µs   tailµs  p99cv%  wp99µs    hit%   ±hitci
---------------------------------------------------------------------------------------------------
s3dashmap   28,255,455   1.5%    4.4%   18    0.12    1.67    1.54   7.8%    0.45   84.9%   ±0.020
tinyufo     21,022,997   1.6%    4.3%   17    0.17    2.42    2.25   9.1%    0.78   84.5%   ±0.020
quick_cache 19,679,070   2.2%    5.9%   20    0.25    2.79    2.54  10.3%    1.12   84.9%   ±0.020
...

throughput: s3dashmap (28,255,455 ops/s)  p99-latency: s3dashmap (1.67 µs)  consistency: s3dashmap (tail 1.54 µs)
```

> Numbers above are illustrative — actual values depend on hardware and CPU count.

### Output column definitions

| Column | Meaning |
|---|---|
| `ops/sec` | Median throughput across all measurement iterations — total operations (reads + writes) per wall-clock second |
| `±ci95` | 95% CI half-width as a percentage of the mean throughput (uses the actual `n` for this cache). Two caches whose CI ranges don't overlap are distinguishable at the 95% level |
| `cv%` | Coefficient of variation (`stddev / mean × 100`). < 3% = stable; > 10% = noisy, flagged with `!` |
| `n` | Actual number of measurement iterations run. Adaptive early stopping may converge before the 30-iteration maximum |
| `p50µs` | Median of per-iteration p50 latencies in µs — the typical latency of a representative single run |
| `p99µs` | Median of per-iteration p99 latencies in µs — avoids the pooling bias of aggregating all iterations before computing percentiles |
| `tailµs` | Tail amplification = `p99µs − p50µs` (both medians) in µs. Lower = more consistent per-op cost |
| `p99cv%` | CV% of per-iteration p99 latencies — measures tail latency *stability*; high = occasional spikes invisible in the median |
| `wp99µs` | Median of per-iteration **write-only** p99 latencies in µs. Isolates write cost from the read-dominated `p99µs`; especially diagnostic for mutex-backed caches where writes hold an exclusive lock. Shows `--` if no write samples exist |
| `hit%` | Cache hit rate — fraction of reads that found the key; purely a function of eviction policy and access pattern |
| `±hitci` | 95% CI half-width for hit rate in absolute percentage points (e.g. `±0.020` = ±0.020 pp). Three decimal places avoids the misleading `±0.00` display when CI is very tight but nonzero |

> **Note on latency floor:** Each sampled latency is bracketed by two TSC reads (~10–20 ns each on Linux via vDSO). The combined ~20–40 ns overhead inflates `p50µs`/`p99µs` for the fastest caches. Use latency numbers for relative comparison, not absolute wall-clock cost.

## Configuration

All parameters have sensible defaults and can be overridden via CLI flags without recompiling. Full reference: `cargo run --release -- --info`.

| Parameter | Flag | Default | Notes |
|---|---|---|---|
| `cache_size` | `--size` | 30,000 | Max entries per cache |
| `num_tasks` | `--tasks` | CPU count | Parallel workers (one per logical CPU) |
| `num_distinct_keys` | `--keys` | 480,000 | Zipf keyspace (16× cache_size) |
| `read_write_ratio` | `--ratio` | 0.80 | 80% reads, 20% writes |
| `value_size` | `--value-size` | 5,120 B | 5 KB cached values |
| `num_iterations` | `--iters` | 30 (max) | Hard cap; adaptive early stopping may converge sooner |
| `warmup_iterations` | `--warmup` | 1 | One ~3 s pass primes branch predictors and engages Turbo Boost |
| `zipf_exponent` | `--zipf` | 1.07 | ≈ 80/20 hotspot skew; sweep 0.8–1.5 |
| `access_pattern` | `--pattern` | zipfian | `zipfian`, `uniform`, or `sequential` |
| `cold_start` | `--cold-start` | false | Start with empty cache |
| `latency_sample_every` | `--sample-every` | 10 | Bernoulli sampling rate (~10% of ops) |
| `rng_seed` | `--seed` | 42 | Base seed for reproducible runs |

`num_keys_per_task` is calibrated automatically per cache (max 2M) to target ~3 s/iter; it is not CLI-configurable.

## Benchmark methodology

- **Task-parallel, OS-thread model** — each task runs in a `tokio::task::spawn_blocking` thread for true parallelism
- **Barrier-synchronized start** — all tasks start simultaneously; throughput = `total_ops / wall_time_of_slowest_task`
- **Per-cache ops calibration** — a 200 K-op/task calibration pass before warmup measures each cache's throughput and sets `num_keys_per_task = clamp(3 s × throughput / num_tasks, 500 K, 2 M)`, targeting ~3 s wall time per iteration; prevents slow global-mutex caches from dominating total runtime
- **Per-iteration randomised ordering** — the remaining active caches are shuffled each iteration to eliminate thermal/position bias
- **Adaptive early stopping** — after each iteration, any cache with ≥ 15 samples and 95% CI < 0.75% of mean is retired; the `n` column shows actual iterations run
- **Median throughput** — robust to single-iteration outliers from thermal throttling or OS scheduling
- **95% confidence intervals** — reported on both throughput (`±ci95`) and hit rate (`±hitci`)
- **Per-iteration latency percentiles** — p50/p99 computed per iteration then summarised with the median; avoids the pooling bias of aggregating all samples before computing percentiles
- **Bernoulli latency sampling** — each op is sampled with probability 1/N from the task's existing RNG; avoids phase-locking with periodic cache slow paths that deterministic modulo sampling can miss
- **Noisy-run flagging** — throughput CV% > 10 is marked with `!` in the output table; a footnote is printed below the table when triggered

## License

MIT
