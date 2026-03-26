# Repository Deep Dive: `rust-cache-benchmarks`

## Overview

This is a **Rust-based comparative benchmark suite** for in-process caching libraries. It evaluates **13 different cache implementations** head-to-head under identical workload conditions, measuring throughput (ops/sec), latency percentiles (P50/P95/P99), hit rate, and consistency (CV%).

**Package**: `cache-bench v0.1.0`  
**Rust edition**: 2021  
**Toolchain**: rustc 1.90.0  
**Total source**: ~2,225 lines across 15 files  

---

## Architecture

```
src/
├── main.rs              (205 lines) — Orchestrator: config, runner, stats aggregation, reporting
└── caches/
    ├── mod.rs           (246 lines) — Shared types: BenchConfig, BenchResults, KeyGenerator, statistics
    ├── moka.rs          (135 lines) — moka::future::Cache (async, concurrent)
    ├── minimoka.rs      (135 lines) — mini_moka::sync::Cache (sync, concurrent)
    ├── dashmap.rs       (135 lines) — DashMap (sharded concurrent HashMap, NO eviction policy)
    ├── quick_cache.rs   (135 lines) — quick_cache::sync::Cache (concurrent, LRU-like)
    ├── schnellru.rs     (136 lines) — schnellru::LruMap + FxHasher (Mutex-wrapped LRU)
    ├── stretto.rs       (137 lines) — stretto::Cache (TinyLFU/W-TinyLFU, concurrent)
    ├── lrucache.rs      (137 lines) — lru::LruCache (Mutex-wrapped classic LRU)
    ├── evmap.rs         (143 lines) — evmap (left-right concurrent map, NO eviction)
    ├── tinyufo.rs       (135 lines) — TinyUFO (lock-free, frequency-based)
    ├── foyer_cache.rs   (136 lines) — foyer::CacheBuilder (S3-FIFO/LRU hybrid)
    ├── cached_lru.rs    (137 lines) — cached::SizedCache (Mutex-wrapped sized cache)
    ├── clru_cache.rs    (136 lines) — clru::CLruCache (Mutex-wrapped, callback LRU)
    └── lrumem.rs        (137 lines) — lru_mem::LruCache (byte-size-aware LRU, Mutex-wrapped)
```

---

## Cache Libraries Under Test (13 total)

| # | Library | Crate | Concurrency Model | Eviction Policy | Key Distinction |
|---|---------|-------|--------------------|----------------|-----------------|
| 1 | **Moka** | `moka 0.12.10` | Lock-free (async) | TinyLFU | Production-grade, Java Caffeine port |
| 2 | **MiniMoka** | `mini-moka 0.10.3` | Segment-locked (sync) | TinyLFU | Lighter Moka, no async overhead |
| 3 | **DashMap** | `dashmap 6.1.0` | Sharded RwLock | **None** (unbounded!) | Pure concurrent HashMap |
| 4 | **QuickCache** | `quick_cache 0.6.18` | Sharded (sync) | LRU-like | Designed for speed |
| 5 | **Schnellru** | `schnellru 0.2.3` | `Mutex<LruMap>` | LRU (by-length) | FxHasher for speed |
| 6 | **Stretto** | `stretto 0.8.4` | Lock-free | TinyLFU/W-TinyLFU | Dgraph Ristretto port |
| 7 | **LruCache** | `lru 0.16.0` | `Mutex<LruCache>` | Classic LRU | Standard reference impl |
| 8 | **EvMap** | `evmap 11.0.0` | Left-right (lock-free reads) | **None** (unbounded!) | Optimized for read-heavy |
| 9 | **TinyUFO** | `TinyUFO 0.6.0` | Lock-free | UFO (freq-based) | Cloudflare Pingora's cache |
| 10 | **Foyer** | `foyer 0.20.0` | Sharded (concurrent) | S3-FIFO/LRU | Hybrid in-memory + disk |
| 11 | **Cached** | `cached 0.56.0` | `Mutex<SizedCache>` | LRU (sized) | Macro-driven caching |
| 12 | **CLru** | `clru 0.6.2` | `Mutex<CLruCache>` | LRU (with callbacks) | Eviction callbacks |
| 13 | **LRU-Mem** | `lru-mem 0.3.0` | `Mutex<LruCache>` | LRU (byte-size) | Memory-aware eviction |

### Concurrency Categories

- **Natively concurrent** (no global lock): Moka, MiniMoka, DashMap, QuickCache, Stretto, TinyUFO, Foyer
- **Mutex-wrapped** (global lock): Schnellru, LruCache, Cached, CLru, LRU-Mem
- **Left-right** (lock-free reads, locked writes): EvMap

---

## Benchmark Configuration (Current)

```rust
BenchConfig {
    cache_size: 30_000,           // Cache can hold 30k entries
    num_tasks: 48,                // 48 tokio tasks (saturate CPU)
    num_keys_per_task: 1_000,     // 1k keys per task → 48k total keys
    read_write_ratio: 0.8,        // 80% read, 20% write
    value_size: 5 * 1024,         // 5KB values (fixed)
    num_iterations: 5,            // 5 measurement runs
    warmup_iterations: 1,         // 1 warmup run discarded
    access_pattern: Zipfian,      // Realistic 80/20 hotspot (exponent=1.07)
    value_pool_size: 10_000,      // 10k pre-allocated values
    latency_sample_rate: 0.05,    // Sample 5% of ops for latency
}
```

**Workload characteristics:**
- Total operations: 48 × 1,000 = **48,000 ops per run**
- Key space: 48,000 unique key IDs, but Zipfian concentrates ~80% on top 20%
- Eviction pressure: 48k keys / 30k capacity = **1.6× oversubscription**
- Memory footprint: ~30,000 × 5KB = **~150MB per cache** at capacity

---

## How Each Benchmark Works (Identical Pattern)

Every cache module follows the **exact same template** (only 3-5 lines differ per impl):

1. **Cache construction** — Library-specific initialization
2. **Zipfian warmup** — Fill cache with `total_keys` entries using same access pattern as measurement
3. **Atomic counters** — `op_count`, `read_count`, `hit_count` (AtomicUsize, Relaxed ordering)
4. **Spawn 48 tokio tasks**, each doing 1,000 ops:
   - Generate key via `KeyGenerator::next_key()` (Zipfian distribution)
   - Track key access counts (first 10k ops only)
   - 80% probability → read, 20% → write
   - Read: check cache, if hit → compute checksum via `black_box()` to prevent optimization
   - Write: get value from `Arc<Vec<Arc<String>>>` pool, dereference and clone String
   - 5% probability → measure latency via `Instant::now()`
5. **Await all tasks** → compute throughput, hit rate, collect latencies
6. **Repeat** for `num_iterations` measurement runs (after `warmup_iterations` discarded)

---

## Metrics Collected

| Metric | How Computed | Purpose |
|--------|-------------|---------|
| **Throughput** (ops/sec) | `total_ops / duration.as_secs_f64()` | Primary performance metric |
| **Throughput CV%** | stddev/mean × 100 across 5 runs | Stability indicator |
| **Hit Rate** | `total_hits / total_reads` | Cache effectiveness |
| **P50 Latency** | 50th percentile of sampled latencies | Typical operation cost |
| **P95 Latency** | 95th percentile | Tail latency |
| **P99 Latency** | 99th percentile | Worst-case tail |
| **Tail Amplification** | P99 − P50 | Consistency indicator |
| **Efficiency** | throughput_median / (P50_µs) | Composite quality metric |

---

## Accuracy Improvements Already Implemented

The codebase documents 5 specific accuracy fixes (marked in code comments):

1. **✅ Zipfian warmup** — Warmup uses same access pattern as measurement (not sequential fill)
2. **✅ Sampled latency** — Only 5% of ops measured to reduce `Instant::now()` overhead
3. **✅ Arc value pool** — Values are `Arc<String>`, pool is `Arc<Vec<Arc<String>>>`. Arc clone = 8 bytes, not 5KB
4. **✅ Actual read tracking** — Hit rate computed from real reads, not `total_ops × read_ratio`
5. **✅ Zipfian distribution verification** — Validates 80/20 pattern at end of run
6. **✅ `black_box(checksum)`** — Prevents compiler from optimizing away cache reads
7. **✅ Fixed-size values** — All values exactly 5KB (was previously random 10B–100KB)
8. **✅ Statistical reporting** — Mean, median, stddev, CV% across 5 runs

---

## Significant Benchmark Concerns & Observations

### 🔴 Critical Issues

1. **DashMap and EvMap are NOT caches** — They have **no eviction policy**. DashMap will grow unbounded; EvMap accumulates values. Comparing them against bounded LRU/LFU caches on hit rate is misleading. DashMap will always have 100% hit rate for any key it's seen.

2. **`#[tokio::main]` per benchmark call** — Every `run_bench()` is annotated with `#[tokio::main]`, which creates a **new Tokio runtime per invocation**. This means:
   - 13 caches × (1 warmup + 5 measurement) = **78 separate Tokio runtimes** are created and destroyed
   - Runtime startup/shutdown noise is included in measurements
   - Thread pool recycling behavior differs from a real application

3. **String key generation in hot path** — `key_idx.to_string()` allocates a new `String` on every operation (48k × 6 runs × 13 caches = ~3.7M allocations). This adds allocator noise that's identical across all caches, diluting the signal from actual cache performance.

4. **Value cloning on writes** — Despite the Arc pool, writes still do `(*value).clone()` which **deep-clones the 5KB String**. This is the same cost for every cache, but it means write operations measure `String::clone()` more than cache insertion.

5. **Mutex contention on latencies** — `latencies.lock().push(latency_ns)` acquires a `parking_lot::Mutex` **inside the timing window**. For the 5% sampled ops, the mutex acquisition is measured as part of the operation latency.

6. **Mutex contention on key_access_counts** — For the first 10k ops, every operation acquires `key_access_counts.lock()`. This global lock serializes all 48 tasks during the early phase of measurement.

### 🟡 Moderate Issues

7. **No memory measurement** — The suite measures throughput and latency but not **memory consumption**. A cache that uses 2× more memory for 10% more throughput isn't necessarily better.

8. **Single workload only** — Only one read/write ratio (80/20), one value size (5KB), one concurrency level (48 tasks). Real-world evaluation needs multiple scenarios.

9. **Sequential execution of benchmarks** — Caches run one after another in `run_benchmark_suite()`. Earlier caches may benefit from colder CPU caches; later caches may suffer from memory fragmentation. No randomization of order.

10. **EvMap publishes on every write** — `w.publish()` is called per-write, which is the most expensive EvMap operation. In real usage, you'd batch writes and publish periodically. This severely penalizes EvMap.

11. **Stretto's async nature** — `stretto::Cache::insert()` is non-blocking (buffered). Items may not be immediately visible. This gives Stretto artificially high write throughput but potentially lower read hit rates.

12. **Foyer disk storage disabled but overhead present** — `foyer` is designed as a hybrid in-memory/disk cache. Using only in-memory mode may carry overhead from its disk-storage abstractions.

### 🟢 Minor Issues

13. **`Ordering::Relaxed` for counters** — Correct choice for counters (no synchronization needed), but the atomic operations still add cacheline contention across 48 tasks.

14. **No CPU pinning** — Tasks may migrate between cores during execution.

15. **No outlier removal** — While CV% is reported, there's no trimmed-mean or IQR-based outlier removal for more robust statistics.

---

## File-Level Summary

| File | Lines | Purpose |
|------|-------|---------|
| `Cargo.toml` | 25 | 21 dependencies (13 caches + tokio, rand, etc.) |
| `Cargo.lock` | ~65K | Pinned dependency versions |
| `src/main.rs` | 205 | Config, benchmark orchestration, stats printing |
| `src/caches/mod.rs` | 246 | `BenchConfig`, `BenchResults`, `KeyGenerator`, statistics, distribution verification |
| `src/caches/*.rs` | 13×~136 | One file per cache, nearly identical template |
| `BENCHMARK_STABILITY.md` | 200 | Guide on variance sources and mitigation |
| `test_memcached.sh` | 15 | Quick-test script (memcached appears removed from benchmarks) |

---

## What's Missing (Referenced but not present)

- **Memcached benchmark** — Referenced in `BENCHMARK_STABILITY.md` and `test_memcached.sh`, but no `src/caches/memcached.rs` exists. Was apparently removed from the benchmark suite.
- **No `benches/` directory** — No Criterion.rs benchmarks (recommended in STABILITY doc but not implemented)
- **No CI/CD** — No `.github/workflows/`, no `Makefile`, no `justfile`
- **No `.gitignore`** — `.DS_Store` and `target/` are present in the working directory
- **No README.md** — Repository lacks a standard readme

---

## Dependency Graph (Key Libraries)

```
cache-bench
├── tokio (async runtime)
├── futures-util (async combinators)
├── rand + rand_distr (Zipfian generator)
├── parking_lot (fast Mutex)
├── fxhash (fast hasher for schnellru)
├── bytes (not actually used in benchmark code?)
└── 13 cache crates (see table above)
```

Note: `bytes = "1.7.0"` is declared in `Cargo.toml` but doesn't appear to be used in any source file — likely a leftover from when memcached was included.

---

## Execution Flow

```
main()
  ├── Create BenchConfig
  ├── Print config summary
  ├── run_benchmark_suite()
  │   ├── generate_value_pool() → Arc<Vec<Arc<String>>> (10k × 5KB = ~50MB)
  │   └── For each of 13 caches:
  │       ├── Warmup: run bench_fn() 1 time (discarded)
  │       └── Measure: run bench_fn() 5 times → Vec<BenchResults>
  ├── AggregatedStats::from_results() for each cache
  ├── Sort by median throughput (descending)
  └── Print tables:
      ├── Throughput (median, mean, stddev, CV%)
      ├── Latency percentiles (P50, P95, P99, tail amplification)
      ├── Cache effectiveness (hit rate, efficiency)
      ├── Winners (throughput, latency, consistency)
      └── Access pattern verification (Zipfian 80/20)
```

**Estimated runtime**: ~30-60 seconds (48k ops × 6 runs × 13 caches = ~3.7M total ops)
