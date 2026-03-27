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

# Print configuration reference and benchmark methodology
cargo run --release -- --info
```

> **Note:** `.cargo/config.toml` sets `-C target-cpu=native` so the binary is
> optimised for the machine it is built on. Do not compare binaries built on
> different machines.

## Output

```
cache_size=30000 keys=16x ops=28M/run value=5KB r/w=80/20 n=7 warmup=1 ...
zipf: top-20% got 81.3% of ops, 63.2% keys hit  OK

cache        ops/sec    cv%    p50µs    p99µs     tail      hit%   eff.ops/s
------------------------------------------------------------------------------
quick_cache  9,842,011  1.2%     0.41     2.13     1.72    82.4%   8,109,417
moka         8,234,502  1.8%     0.53     3.01     2.48    83.1%   6,842,871
...

throughput: quick_cache  p99-latency: schnellru  consistency: lru
```

### Output column definitions

| Column | Meaning |
|---|---|
| `ops/sec` | Median throughput across iterations — total operations completed per wall-clock second |
| `cv%` | Coefficient of variation (`stddev / mean × 100`). < 3% = stable result; > 10% = noisy, treat with caution |
| `p50µs` | Median per-operation latency in microseconds (50th percentile) |
| `p99µs` | 99th-percentile latency in microseconds — the worst latency seen by 1 in 100 operations |
| `tail` | Tail amplification = `p99µs − p50µs`. How much worse the slowest requests are vs. the median; lower is better |
| `hit%` | Cache hit rate — fraction of read operations that found the key in cache |
| `eff.ops/s` | Effective ops/sec = `ops/sec × hit%`. Combines throughput and hit rate into one figure; penalises caches that are fast but evict aggressively |

## Configuration

All parameters are hardcoded in `main.rs` and documented via `--info`. Key defaults:

| Parameter | Default | Notes |
|---|---|---|
| `cache_size` | 30,000 | Max entries per cache |
| `num_tasks` | CPU count | Parallel workers |
| `num_keys_per_task` | 500,000 | Ops per task per iteration |
| `num_distinct_keys` | 480,000 | Zipf keyspace (16× cache_size) |
| `read_write_ratio` | 0.80 | 80% reads, 20% writes |
| `value_size` | 5,120 B | 5 KB cached values |
| `num_iterations` | 7 | Measurement runs (median reported) |
| `zipf_exponent` | 1.07 | ≈ 80/20 hotspot skew |

## Benchmark methodology

- **Task-parallel, OS-thread model** — each task runs in a `tokio::task::spawn_blocking` thread for true parallelism
- **Barrier-synchronized start** — all tasks start simultaneously; throughput = total_ops / wall_time_of_slowest_task
- **Per-iteration randomised ordering** — cache run order is shuffled each iteration to eliminate thermal/position bias
- **Median throughput** — robust to single-iteration outliers from thermal throttling or OS scheduling
- **Coefficient of variation (CV%)** — CV < 3% indicates a stable measurement; CV > 10% means results are noisy
- **Effective ops/sec** — throughput × hit_rate, penalising caches that are fast but evict aggressively

## License

MIT
