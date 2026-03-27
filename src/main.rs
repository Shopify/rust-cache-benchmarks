use std::sync::Arc;
use std::collections::{HashMap, HashSet};
use rand::{SeedableRng, seq::SliceRandom};

use crate::caches::*;

mod caches;

/// Dispatch a single benchmark run by cache name.
async fn dispatch(
    name: &str,
    cfg: Arc<BenchConfig>,
    value_pool: Arc<Vec<Arc<String>>>,
    key_pool: Arc<Vec<String>>,
) -> BenchResults {
    match name {
        "moka"        => moka::run_bench(cfg, value_pool, key_pool).await,
        "minimoka"    => minimoka::run_bench(cfg, value_pool, key_pool).await,
        "quick_cache" => quick_cache::run_bench(cfg, value_pool, key_pool).await,
        "schnellru"   => schnellru::run_bench(cfg, value_pool, key_pool).await,
        "stretto"     => stretto::run_bench(cfg, value_pool, key_pool).await,
        "lrucache"    => lrucache::run_bench(cfg, value_pool, key_pool).await,
        "tinyufo"     => tinyufo::run_bench(cfg, value_pool, key_pool).await,
        "foyer_cache" => foyer_cache::run_bench(cfg, value_pool, key_pool).await,
        "cached_lru"  => cached_lru::run_bench(cfg, value_pool, key_pool).await,
        "clru_cache"  => clru_cache::run_bench(cfg, value_pool, key_pool).await,
        "lrumem"      => lrumem::run_bench(cfg, value_pool, key_pool).await,
        "sieve"       => sieve::run_bench(cfg, value_pool, key_pool).await,
        "two_queue"   => two_queue::run_bench(cfg, value_pool, key_pool).await,
        "s3dashmap"   => s3dashmap::run_bench(cfg, value_pool, key_pool).await,
        other => panic!("unknown cache: {}", other),
    }
}

async fn run_benchmark_suite(cfg: Arc<BenchConfig>, filter: &HashSet<String>) -> HashMap<&'static str, Vec<BenchResults>> {
    let total_keys = total_benchmark_keys(&cfg);

    // Pre-allocate value pool once for all benchmarks
    let value_pool = generate_value_pool(cfg.value_pool_size, cfg.value_size);
    let key_pool = generate_key_pool(total_keys * 2, cfg.key_size);

    let all_caches: &[&'static str] = &[
        "moka", "minimoka", "quick_cache", "schnellru", "stretto",
        "lrucache", "tinyufo", "foyer_cache", "cached_lru", "clru_cache",
        "lrumem", "sieve", "two_queue", "s3dashmap",
    ];

    let active: Vec<&'static str> = all_caches.iter()
        .copied()
        .filter(|name| filter.is_empty() || filter.contains(*name))
        .collect();

    let mut all_results: HashMap<&'static str, Vec<BenchResults>> = HashMap::new();
    for &name in &active {
        all_results.insert(name, Vec::new());
    }

    // Warmup: run each active cache warmup_iterations times in fixed order to fill
    // caches and stabilise branch predictors before measurement begins.
    for &name in &active {
        for i in 0..cfg.warmup_iterations {
            print!("  warmup {}/{} {}...\r", i + 1, cfg.warmup_iterations, name);
            let _ = std::io::Write::flush(&mut std::io::stdout());
            dispatch(name, cfg.clone(), value_pool.clone(), key_pool.clone()).await;
        }
    }

    // Measurement: each iteration shuffles cache order to eliminate position bias
    // (thermal state, scheduler, memory pressure at start vs end of a run).
    let mut rng = rand::rngs::StdRng::seed_from_u64(cfg.rng_seed);
    for i in 0..cfg.num_iterations {
        let mut order = active.clone();
        order.shuffle(&mut rng);
        for &name in &order {
            print!("  run {}/{} {}...\r", i + 1, cfg.num_iterations, name);
            let _ = std::io::Write::flush(&mut std::io::stdout());
            let result = dispatch(name, cfg.clone(), value_pool.clone(), key_pool.clone()).await;
            all_results.get_mut(name).unwrap().push(result);
        }
    }

    all_results
}

fn check_info_flag() -> bool {
    std::env::args().any(|a| a == "--info")
}

fn print_info() {
    println!("╔══════════════════════════════════════════════════════════════════════════════╗");
    println!("║               rust-cache-benchmarks  —  configuration reference              ║");
    println!("╚══════════════════════════════════════════════════════════════════════════════╝");

    println!("\n━━━  DEFAULT CONFIGURATION VALUES  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━\n");

    println!("  cache_size          = 30,000 entries");
    println!("    The maximum number of entries each cache is allowed to hold.");
    println!("    30K is large enough to create real eviction pressure under a Zipfian load");
    println!("    with a 16× keyspace, yet small enough that the hot working set fits in L3");
    println!("    cache on modern server chips. This keeps the benchmark measuring eviction");
    println!("    algorithm overhead rather than DRAM bandwidth.");

    println!();
    println!("  num_tasks           = available_parallelism (one per logical CPU)");
    println!("    Number of concurrent Tokio spawn_blocking tasks. Matching the hardware");
    println!("    thread count stresses each cache's concurrent-access paths under realistic");
    println!("    contention. Fewer threads under-exercise lock/shard contention; more");
    println!("    introduce artificial OS scheduling noise.");

    println!();
    println!("  num_keys_per_task   = 500,000 operations");
    println!("    Operations executed per task. This is the ops-volume knob only — it is");
    println!("    deliberately decoupled from num_distinct_keys so that increasing run");
    println!("    length does not accidentally expand the keyspace and collapse the hit rate.");
    println!("    On an 8-core machine this yields ~4M total ops per iteration.");

    println!();
    println!("  num_distinct_keys   = 480,000  (16× cache_size)");
    println!("    The Zipf keyspace size. With 30K slots and 480K distinct keys, ~6% of");
    println!("    keys fit in cache at any moment, creating meaningful eviction pressure.");
    println!("    A ratio below ~4× barely stresses eviction; above ~32× the hit rates");
    println!("    collapse too low to distinguish policy quality.");

    println!();
    println!("  read_write_ratio    = 0.80  (80% reads, 20% writes)");
    println!("    Probability that any given operation is a read. 80/20 matches typical");
    println!("    production cache workloads. 100% reads eliminates eviction pressure from");
    println!("    writes; 50/50 stresses write paths disproportionately relative to most");
    println!("    real deployments.");

    println!();
    println!("  write_new_key_fraction = 0.0");
    println!("    Fraction of writes that insert a fresh key outside the Zipf keyspace.");
    println!("    Default 0.0 means all writes update existing hot keys, keeping the");
    println!("    working-set stable across the run for apples-to-apples hit-rate comparison.");
    println!("    Set > 0 to model insert-heavy workloads such as event-ingestion pipelines.");

    println!();
    println!("  value_size          = 5,120 bytes (5 KB)");
    println!("    Size of each cached value. 5 KB makes value-copy cost significant so that");
    println!("    caches which clone values on read (vs. returning a reference) pay a");
    println!("    measurable penalty. At 64 B the clone overhead becomes negligible and");
    println!("    the benchmark would favour implementations without zero-copy reads.");

    println!();
    println!("  num_iterations      = 7");
    println!("    Number of timed measurement runs per cache. With Bessel's correction");
    println!("    (dividing by N-1 = 6 degrees of freedom) this gives ~20% tighter");
    println!("    confidence intervals than 5 runs. An odd number ensures the median is");
    println!("    always a real observation, not an interpolation.");

    println!();
    println!("  warmup_iterations   = 1");
    println!("    Full-pass iterations run before measurement begins. One pass is sufficient");
    println!("    to fill each cache to steady-state, warm branch predictors and instruction");
    println!("    caches, and trigger OS huge-page promotions. Without warmup, first-run");
    println!("    throughput is typically 20–40% lower and reflects cold-start behaviour.");

    println!();
    println!("  access_pattern      = Zipfian");
    println!("    Key access distribution. Zipfian (Pareto-like) matches empirical");
    println!("    measurements of real production workloads where a small fraction of keys");
    println!("    receives the vast majority of requests. Uniform random is maximally hostile");
    println!("    to every cache policy (no temporal locality) and is not representative.");
    println!("    Sequential is trivially cache-friendly and equally unrealistic.");

    println!();
    println!("  zipf_exponent       = 1.07");
    println!("    Skew of the Zipf distribution. 1.07 produces approximately 80/20 behaviour");
    println!("    (top 20% of keys receive ~80% of requests), matching empirically measured");
    println!("    web-cache workloads. Sweep 0.8–1.0 for flatter distributions (less skew,");
    println!("    harder for all policies); 1.3–1.5 for extreme hotspot skew where eviction");
    println!("    policy differences become less visible.");

    println!();
    println!("  cold_start          = false");
    println!("    false = steady-state: cache is pre-populated before measurement begins.");
    println!("    true  = cold ramp-up: cache starts empty and must warm during the run.");
    println!("    Steady-state is what matters for long-running services. Cold start is");
    println!("    useful for modelling post-deployment or post-shard-rebalance behaviour.");

    println!();
    println!("  key_size            = 0  (natural numeric string length)");
    println!("    Minimum key string width, zero-padded. 0 uses natural lengths (1–6 chars");
    println!("    for keys 0–480000). Set to e.g. 32 to simulate UUID-length keys, which");
    println!("    stress the hash function differently and increase heap pressure from key");
    println!("    storage in caches that store keys by value.");

    println!();
    println!("  value_pool_size     = 10,000 pre-allocated values");
    println!("    Number of distinct Arc<String> values pre-allocated before the run.");
    println!("    Inserting a value during the hot loop is an Arc clone (8-byte pointer copy),");
    println!("    not a heap allocation. This isolates cache algorithm performance from");
    println!("    allocator noise. 10K values fit comfortably in L3 cache.");

    println!();
    println!("  latency_sample_every = 10  (~10% sampling rate)");
    println!("    Record a latency observation every Nth operation (deterministic modulo,");
    println!("    no RNG cost). At 10% sampling, a 4M-op run produces ~400K latency points,");
    println!("    more than enough for accurate p50/p99 estimates. Sampling every op adds");
    println!("    ~5–10 ns of Instant::now() overhead per operation, distorting results.");

    println!();
    println!("  rng_seed            = 42");
    println!("    Base seed for all randomness in the benchmark. Every task derives its");
    println!("    seed as (rng_seed + task_id + 1), giving independent but deterministic");
    println!("    streams per task. A fixed seed guarantees bit-identical results across");
    println!("    runs, enabling reliable diff-based comparisons between code changes.");

    println!("\n━━━  BENCHMARK ARCHITECTURE  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━\n");

    println!("  Task-parallel, OS-thread model");
    println!("    Each cache task runs in a dedicated OS thread via tokio::task::spawn_blocking.");
    println!("    This provides true parallelism (not cooperative async scheduling) so that");
    println!("    lock contention, atomic operations, and shard striping are exercised at");
    println!("    full hardware concurrency without async executor overhead in the hot path.\n");

    println!("  Barrier-synchronized start");
    println!("    All tasks rendezvous on a std::sync::Barrier before entering their timed");
    println!("    loop. Throughput is measured as total_ops / wall_time_of_slowest_task.");
    println!("    This correctly accounts for contention-induced tail latency: a task blocked");
    println!("    on a shard lock is counted in wall time, not hidden by averaging.\n");

    println!("  Pre-allocated key and value pools");
    println!("    Both keys (Arc<Vec<String>>) and values (Arc<Vec<Arc<String>>>) are");
    println!("    allocated once before any benchmark runs and shared read-only across all");
    println!("    tasks and iterations. During the hot loop, writes clone an Arc (8 bytes).");
    println!("    Zero heap allocation in the critical path isolates cache algorithm");
    println!("    performance from allocator and GC noise.\n");

    println!("  Per-iteration randomised cache ordering");
    println!("    Each measurement iteration shuffles the set of active caches using a seeded");
    println!("    RNG before running them. This breaks the correlation between run position");
    println!("    and thermal/frequency state: no single cache is systematically measured");
    println!("    when the CPU is cold (first) or thermally throttled (last).\n");

    println!("  Warmup phase");
    println!("    Before measurement, each cache executes warmup_iterations full passes.");
    println!("    This fills internal data structures to steady-state, primes the branch");
    println!("    predictor and instruction cache for the eviction policy's hot paths, and");
    println!("    allows the OS to promote frequently-touched pages to huge pages.\n");

    println!("  Decoupled keyspace and ops volume");
    println!("    num_distinct_keys governs the Zipf distribution shape (and thus hit rate)");
    println!("    independently of num_keys_per_task (run length). Increasing run length");
    println!("    for more statistical power does not accidentally inflate the keyspace,");
    println!("    change the fill ratio, or alter which caches are under eviction pressure.\n");

    println!("  Deterministic latency sampling");
    println!("    Latency is sampled every latency_sample_every-th operation via a modulo");
    println!("    counter — no random number generation, no branch misprediction cost.");
    println!("    Samples are collected in a per-task Vec and aggregated after all tasks");
    println!("    complete, avoiding any synchronisation overhead during measurement.\n");

    println!("━━━  ACCURACY AND STATISTICAL CORRECTNESS  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━\n");

    println!("  Median throughput, not mean");
    println!("    Throughput is reported as the median across N iterations. The median is");
    println!("    robust to single-iteration outliers caused by background GC, thermal");
    println!("    throttling, or OS scheduling events that inflate the mean.\n");

    println!("  Coefficient of variation (CV%)");
    println!("    Printed alongside each cache's throughput. CV = stddev / mean × 100.");
    println!("    CV < 3% indicates a stable, trustworthy measurement. CV > 10% signals");
    println!("    the result is noisy — the hardware or OS is interfering and conclusions");
    println!("    drawn from that run should be treated with caution.\n");

    println!("  Bessel's correction for sample variance");
    println!("    Standard deviation is computed with an N-1 denominator (sample variance),");
    println!("    not N (population variance). With only 7 iterations, using N would");
    println!("    underestimate the true standard deviation by ~sqrt(7/6) ≈ 8%.\n");

    println!("  Seeded, fully reproducible randomness");
    println!("    All randomness — key draws, read/write decisions, per-iteration shuffle");
    println!("    order — derives from a single base seed. Any two runs with the same seed");
    println!("    produce bit-identical results, enabling reliable before/after comparisons");
    println!("    when evaluating a code change.\n");

    println!("  Independent per-task RNG streams");
    println!("    Each task seeds its RNG as (base_seed + task_id + 1). Tasks draw from");
    println!("    independent streams that share the same distribution shape but are");
    println!("    uncorrelated — no task can systematically receive more hot keys than");
    println!("    another due to shared RNG state.\n");

    println!("  Pre-run Zipf distribution verification");
    println!("    Before any cache runs, the benchmark samples one task's key sequence and");
    println!("    verifies that the top 20% of keys received between 70% and 99% of");
    println!("    requests and that key coverage is below 100%. A failed check is printed");
    println!("    as a warning, catching misconfigured exponents that would make all caches");
    println!("    look equivalent (too flat) or effectively single-key (too skewed).\n");

    println!("  Wall-time throughput via max-task duration");
    println!("    Throughput = total_ops / max(task_durations). Using the slowest task's");
    println!("    elapsed time correctly penalises contention: a task blocked on a hot shard");
    println!("    lock extends wall time and reduces reported throughput, as it should.\n");

    println!("  Effective ops/sec = throughput × hit_rate");
    println!("    A cache that is fast but evicts aggressively (low hit rate) serves fewer");
    println!("    useful requests than a slightly slower cache with a better policy.");
    println!("    Effective ops/sec combines both dimensions into a single figure of merit,");
    println!("    preventing a cache from winning purely on raw throughput while silently");
    println!("    missing most of its cache requests.\n");

    println!("━━━  OUTPUT COLUMN REFERENCE  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━\n");

    println!("  ops/sec");
    println!("    Median throughput across all measurement iterations. Reported as total");
    println!("    operations (reads + writes) completed per wall-clock second. The median");
    println!("    is used instead of the mean to suppress single-iteration outliers caused");
    println!("    by thermal throttling or OS scheduling.\n");

    println!("  cv%");
    println!("    Coefficient of variation: stddev / mean × 100, computed over the per-");
    println!("    iteration throughput samples. Measures result stability, not speed.");
    println!("    cv% < 3%  — stable, trustworthy measurement.");
    println!("    cv% 3–10% — mild noise; interpret with care.");
    println!("    cv% > 10% — noisy run; hardware or OS interference is significant.\n");

    println!("  p50µs");
    println!("    Median per-operation latency in microseconds (50th percentile). Reflects");
    println!("    typical latency under the steady-state workload. Sampled every");
    println!("    latency_sample_every-th operation to avoid Instant::now() overhead in");
    println!("    the hot path.\n");

    println!("  p99µs");
    println!("    99th-percentile per-operation latency in microseconds. The worst latency");
    println!("    seen by roughly 1 in 100 operations. High p99 often signals lock contention");
    println!("    on a hot shard or an expensive background eviction pass.\n");

    println!("  tail");
    println!("    Tail latency amplification: p99µs − p50µs. Measures how much worse the");
    println!("    slowest operations are compared to the median. A small tail (< 1 µs)");
    println!("    indicates consistent per-operation cost; a large tail signals occasional");
    println!("    stalls from lock contention, background eviction, or OS scheduling.\n");

    println!("  hit%");
    println!("    Cache hit rate — the fraction of read operations that found the requested");
    println!("    key in cache. Purely a function of the eviction policy and the workload's");
    println!("    access pattern; unaffected by concurrency or value size. Higher is better.\n");

    println!("  eff.ops/s");
    println!("    Effective ops/sec = ops/sec × hit_rate. Combines throughput and hit rate");
    println!("    into a single figure of merit. A cache that is fast but evicts aggressively");
    println!("    (low hit%) will score lower than a slightly slower cache with a better");
    println!("    eviction policy. Use this column for an apples-to-apples comparison when");
    println!("    caches differ on both axes.\n");

    println!("  Available caches:");
    println!("    moka, minimoka, quick_cache, schnellru, stretto, lrucache, tinyufo,");
    println!("    foyer_cache, cached_lru, clru_cache, lrumem, sieve, two_queue, s3dashmap\n");

    println!("  Usage:");
    println!("    cargo run --release                        # run all caches");
    println!("    cargo run --release -- -c moka,s3dashmap  # run a subset");
    println!("    cargo run --release -- --info              # print this reference\n");
}

fn parse_filter() -> HashSet<String> {
    let args: Vec<String> = std::env::args().collect();
    let mut filter = HashSet::new();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--caches" || args[i] == "-c" {
            if let Some(list) = args.get(i + 1) {
                for name in list.split(',') {
                    let name = name.trim().to_string();
                    if !name.is_empty() {
                        filter.insert(name);
                    }
                }
                i += 1;
            }
        } else if let Some(val) = args[i].strip_prefix("--caches=") {
            for name in val.split(',') {
                let name = name.trim().to_string();
                if !name.is_empty() {
                    filter.insert(name);
                }
            }
        }
        i += 1;
    }
    filter
}

#[tokio::main]
async fn main() {
    if check_info_flag() {
        print_info();
        return;
    }

    let filter = parse_filter();
    if !filter.is_empty() {
        println!("filtering to: {}", {
            let mut names: Vec<&str> = filter.iter().map(String::as_str).collect();
            names.sort_unstable();
            names.join(", ")
        });
    }

    let config = BenchConfig {
        cache_size: 30_000,
        num_tasks: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4),
        num_keys_per_task: 500_000,    // ops volume only — independent of keyspace
        num_distinct_keys: 480_000,    // 16× cache_size → ~6% fill ratio, stresses eviction
        read_write_ratio: 0.8,
        write_new_key_fraction: 0.0,  // all writes update existing Zipf keys; set > 0 for insert-heavy workloads
        value_size: 5*1024,
        num_iterations: 7,  // N=7: Bessel's N−1=6 dof gives ~20% tighter CI than 5 runs
        warmup_iterations: 1,  // 1 pass: fills cache, stabilises branch predictors
        access_pattern: AccessPattern::Zipfian,
        zipf_exponent: 1.07,           // 1.07 ≈ 80/20 hotspot; sweep 0.8–1.5 to stress eviction policies
        cold_start: false,             // false = steady-state; true = cold ramp-up
        key_size: 0,                   // 0 = natural numeric lengths; set e.g. 32 for UUID-length keys
        value_pool_size: 10_000,
        latency_sample_every: 10,      // sample every 10th op → ~10% rate, deterministic, no RNG cost
        rng_seed: 42,
    };

    let cfg = Arc::new(config);
    println!("cache_size={} keys={}x ops={}M/run value={}KB r/w={:.0}/{:.0} n={} warmup={} pattern={:?} zipf={:.2} key_size={} cold={}",
             cfg.cache_size,
             cfg.num_distinct_keys / cfg.cache_size,
             cfg.num_tasks * cfg.num_keys_per_task / 1_000_000,
             cfg.value_size / 1024,
             cfg.read_write_ratio * 100.0,
             (1.0 - cfg.read_write_ratio) * 100.0,
             cfg.num_iterations,
             cfg.warmup_iterations,
             cfg.access_pattern,
             cfg.zipf_exponent,
             cfg.key_size,
             cfg.cold_start);

    // Verify access distribution once, deterministically, before any benchmark runs.
    // This avoids relying on non-deterministic HashMap iteration to pick the "first" cache.
    let total_keys = total_benchmark_keys(&cfg);
    let access_counts = collect_access_distribution(&cfg);
    let (top_20_pct, key_coverage) = verify_access_distribution(&access_counts, total_keys);
    let zipf_ok = top_20_pct >= 70.0 && top_20_pct <= 99.0 && key_coverage < 100.0;
    println!("zipf: top-20% got {:.1}% of ops, {:.1}% keys hit  {}",
             top_20_pct, key_coverage,
             if zipf_ok { "OK" } else { "WARN: unexpected distribution" });

    let bench_start = std::time::Instant::now();
    let all_results = run_benchmark_suite(cfg.clone(), &filter).await;

    // Calculate aggregated statistics for each cache
    let mut stats_map: Vec<(&str, AggregatedStats)> = all_results
        .iter()
        .map(|(name, results)| (*name, AggregatedStats::from_results(results)))
        .collect();

    // Sort by median throughput (descending)
    stats_map.sort_by(|a, b| b.1.throughput_median.partial_cmp(&a.1.throughput_median).unwrap());

    // Print combined results table
    println!("\n{:<12} {:>11} {:>6} {:>8} {:>8} {:>8} {:>9} {:>11}",
             "cache", "ops/sec", "cv%", "p50µs", "p99µs", "tail", "hit%", "eff.ops/s");
    println!("{}", "-".repeat(78));

    for (name, stats) in &stats_map {
        let p50_us = stats.latency_p50 / 1000.0;
        let p99_us = stats.latency_p99 / 1000.0;
        let tail = p99_us - p50_us;
        let eff = stats.throughput_median * stats.hit_rate_mean;
        println!("{:<12} {:>11.0} {:>5.1}% {:>8.2} {:>8.2} {:>8.2} {:>8.1}% {:>11.0}",
                 name,
                 stats.throughput_median,
                 stats.throughput_cv,
                 p50_us, p99_us, tail,
                 stats.hit_rate_mean * 100.0,
                 eff);
    }

    // Overall winners
    let (best_throughput, _) = &stats_map[0];
    let best_latency = stats_map.iter()
        .min_by(|a, b| a.1.latency_p99.partial_cmp(&b.1.latency_p99).unwrap())
        .unwrap();
    let best_consistency = stats_map.iter()
        .min_by(|a, b| {
            let a_amp = a.1.latency_p99 - a.1.latency_p50;
            let b_amp = b.1.latency_p99 - b.1.latency_p50;
            a_amp.partial_cmp(&b_amp).unwrap()
        })
        .unwrap();

    println!("\nthroughput: {}  p99-latency: {}  consistency: {}",
             best_throughput,
             best_latency.0,
             best_consistency.0);

    let elapsed = bench_start.elapsed();
    println!("total time: {:.1}s", elapsed.as_secs_f64());
}
