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
❯ cargo run --release
    Finished `release` profile [optimized] target(s) in 0.11s
     Running `target/release/cache-bench`
cache_size=30000 keys=16x ops=6M/run value=5KB r/w=80/20 n=7 warmup=1 pattern=Zipfian zipf=1.07 key_size=0 cold=false
zipf: top-20% got 84.9% of ops, 17.5% keys hit  OK
  run 7/7 cached_lru.......
cache            ops/sec    cv%    p50µs    p99µs     tail      hit%   eff.ops/s
------------------------------------------------------------------------------
s3dashmap       28255455   4.4%     0.12     1.67     1.54     84.9%    23981291
tinyufo         21022997   4.3%     0.17     2.42     2.25     84.5%    17763999
quick_cache     19679070   5.9%     0.25     2.79     2.54     84.9%    16713550
sieve            6159274   3.5%     0.25    28.79    28.54     83.7%     5156083
moka             5982190   3.6%     0.71    14.83    14.12     84.7%     5067791
minimoka         4827739   4.7%     0.88    22.62    21.75     84.4%     4076478
stretto          4284045   2.1%     0.33    52.17    51.83     44.2%     1893712
foyer_cache      3935658   2.5%     0.83    25.88    25.04     83.1%     3269590
schnellru        2952660   0.9%     0.29    68.46    68.17     83.3%     2458777
lrucache         2733857   2.7%     0.25    72.75    72.50     83.3%     2276599
lrumem           2491280   2.2%     0.29    77.12    76.83     83.2%     2072692
clru_cache       2473213   1.8%     0.29    78.88    78.58     83.3%     2059519
cached_lru       2448871   1.1%     0.29    79.12    78.83     82.9%     2030738
two_queue        2324779   2.7%     0.29    81.29    81.00     84.3%     1960050

throughput: s3dashmap  p99-latency: s3dashmap  consistency: s3dashmap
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
