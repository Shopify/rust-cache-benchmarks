use std::sync::Arc;
use std::collections::HashMap;

use crate::caches::*;

mod caches;

fn run_benchmark_suite(cfg: Arc<BenchConfig>) -> HashMap<&'static str, Vec<BenchResults>> {
    let mut all_results = HashMap::new();

    // Pre-allocate value pool once for all benchmarks
    println!("\n🔧 Pre-allocating {} values of {} bytes...", cfg.value_pool_size, cfg.value_size);
    let value_pool = generate_value_pool(cfg.value_pool_size, cfg.value_size);
    println!("✅ Value pool ready ({:.2} MB)",
             (cfg.value_pool_size * cfg.value_size) as f64 / 1_048_576.0);

    // List of all benchmarks
    let benchmarks = vec![
        ("moka", moka::run_bench as fn(Arc<BenchConfig>, Arc<Vec<Arc<String>>>) -> BenchResults),
        ("minimoka", minimoka::run_bench),
        ("dashmap", dashmap::run_bench),
        ("quick_cache", quick_cache::run_bench),
        ("schnellru", schnellru::run_bench),
        ("stretto", stretto::run_bench),
        ("lrucache", lrucache::run_bench),
        ("evmap", evmap::run_bench),
        ("tinyufo", tinyufo::run_bench),
        ("foyer_cache", foyer_cache::run_bench),
        ("cached_lru", cached_lru::run_bench),
        ("clru_cache", clru_cache::run_bench),
        ("lrumem", lrumem::run_bench),
    ];

    for (name, bench_fn) in benchmarks {
        let mut results = Vec::new();

        // Warmup phase
        if cfg.warmup_iterations > 0 {
            println!("\n🔥 Warming up {}...", name);
            for i in 0..cfg.warmup_iterations {
                print!("  Warmup {}/{}...\r", i + 1, cfg.warmup_iterations);
                bench_fn(cfg.clone(), value_pool.clone());
            }
            println!();
        }

        // Measurement phase
        for _ in 0..cfg.num_iterations {
            let result = bench_fn(cfg.clone(), value_pool.clone());
            results.push(result);
        }

        all_results.insert(name, results);
    }

    all_results
}

fn main() {
    let config = BenchConfig {
        cache_size: 30_000, // Smaller than total_keys (48k) to test eviction behavior
        num_tasks: 48, // 48 tasks to saturate the CPU
        num_keys_per_task: 1000, // 1000 keys per task (total: 48k keys)
        read_write_ratio: 0.8, // 80% read, 20% write
        value_size: 5*1024,  // 5KB fixed size for consistency
        num_iterations: 5,  // Run 5 times to measure variance
        warmup_iterations: 1,  // 1 warmup run to stabilize
        access_pattern: AccessPattern::Zipfian,  // Realistic 80/20 hotspot distribution
        value_pool_size: 10_000,  // Pre-allocate 10k unique values (moderate duplication)
        latency_sample_rate: 0.05,  // Sample 5% of operations to reduce measurement overhead
    };

    let cfg = Arc::new(config);
    println!("⚙️ Configuration:");
    println!("  • Cache size: {} entries", cfg.cache_size);
    println!("  • Total keys: {} ({}x key space)",
             cfg.num_tasks * cfg.num_keys_per_task,
             (cfg.num_tasks * cfg.num_keys_per_task) as f64 / cfg.cache_size as f64);
    println!("  • Value size: {} bytes ({} KB)", cfg.value_size, cfg.value_size / 1024);
    println!("  • Value pool: {} unique values ({:.1}% deduplication)",
             cfg.value_pool_size,
             (1.0 - cfg.value_pool_size as f64 / (cfg.num_tasks * cfg.num_keys_per_task) as f64) * 100.0);
    println!("  • Access pattern: {:?} (realistic hotspot behavior)", cfg.access_pattern);
    println!("  • Read/Write ratio: {:.0}%/{:.0}%",
             cfg.read_write_ratio * 100.0,
             (1.0 - cfg.read_write_ratio) * 100.0);
    println!("  • Measurement runs: {}", cfg.num_iterations);
    println!("  • Warmup runs: {}", cfg.warmup_iterations);
    println!("  • Latency sampling: {:.1}% (reduces measurement overhead)",
             cfg.latency_sample_rate * 100.0);
    println!("\n🎯 Accuracy Improvements:");
    println!("  ✓ Arc<String> value pool (eliminates clone overhead)");
    println!("  ✓ Zipfian warmup matching measurement pattern");
    println!("  ✓ Latency sampling to reduce measurement interference");
    println!("  ✓ Actual read count for accurate hit rate");
    println!("  ✓ Distribution verification (validates 80/20 pattern)");

    let all_results = run_benchmark_suite(cfg.clone());

    // Calculate aggregated statistics for each cache
    let mut stats_map: Vec<(&str, AggregatedStats)> = all_results
        .iter()
        .map(|(name, results)| (*name, AggregatedStats::from_results(results)))
        .collect();

    // Sort by median throughput (descending)
    stats_map.sort_by(|a, b| b.1.throughput_median.partial_cmp(&a.1.throughput_median).unwrap());

    // Print comprehensive results
    println!("\n📊 Throughput Results:");
    println!("{:<15} {:>12} {:>12} {:>12} {:>8}",
             "Cache", "Median", "Mean", "StdDev", "CV%");
    println!("{}", "=".repeat(63));

    for (name, stats) in &stats_map {
        println!("{:<15} {:>12.0} {:>12.0} {:>12.0} {:>7.2}%",
                 name,
                 stats.throughput_median,
                 stats.throughput_mean,
                 stats.throughput_stddev,
                 stats.throughput_cv);
    }

    println!("\n⚡ Latency Percentiles (microseconds):");
    println!("{:<15} {:>12} {:>12} {:>12} {:>12}",
             "Cache", "P50", "P95", "P99", "P99-P50");
    println!("{}", "=".repeat(63));

    for (name, stats) in &stats_map {
        let p50_us = stats.latency_p50 / 1000.0;
        let p95_us = stats.latency_p95 / 1000.0;
        let p99_us = stats.latency_p99 / 1000.0;
        let tail_amplification = p99_us - p50_us;

        println!("{:<15} {:>12.2} {:>12.2} {:>12.2} {:>12.2}",
                 name, p50_us, p95_us, p99_us, tail_amplification);
    }

    println!("\n🎯 Cache Effectiveness:");
    println!("{:<15} {:>12} {:>12}", "Cache", "Hit Rate", "Efficiency");
    println!("{}", "=".repeat(43));

    for (name, stats) in &stats_map {
        let efficiency = if stats.latency_p50 > 0.0 {
            stats.throughput_median / (stats.latency_p50 / 1000.0)
        } else {
            0.0
        };

        println!("{:<15} {:>11.2}% {:>12.0}",
                 name,
                 stats.hit_rate_mean * 100.0,
                 efficiency);
    }

    // Overall winners
    let (best_throughput, best_tp_stats) = &stats_map[0];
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

    println!("\n🏆 Winners:");
    println!("  • Highest Throughput: {} ({:.0} ops/sec)",
             best_throughput, best_tp_stats.throughput_median);
    println!("  • Lowest P99 Latency: {} ({:.2} μs)",
             best_latency.0, best_latency.1.latency_p99 / 1000.0);
    println!("  • Most Consistent: {} ({:.2} μs tail amplification)",
             best_consistency.0,
             (best_consistency.1.latency_p99 - best_consistency.1.latency_p50) / 1000.0);

    println!("\n💡 Top 3 by Throughput:");
    for (i, (name, stats)) in stats_map.iter().take(3).enumerate() {
        println!("  {}. {}: {:.0} ops/sec (CV: {:.2}%, Hit Rate: {:.1}%)",
                 i + 1, name, stats.throughput_median,
                 stats.throughput_cv, stats.hit_rate_mean * 100.0);
    }

    // Verify access distribution from first run of first cache
    if let Some((_, results)) = all_results.iter().next() {
        if let Some(first_result) = results.first() {
            let total_keys = cfg.num_tasks * cfg.num_keys_per_task;
            let (top_20_pct, key_coverage) = verify_access_distribution(
                &first_result.key_access_counts,
                total_keys
            );

            println!("\n🔍 Access Pattern Verification:");
            println!("  • Top 20% of keys received: {:.1}% of requests", top_20_pct);
            println!("  • Unique keys accessed: {:.1}% of keyspace", key_coverage);

            if (75.0..=85.0).contains(&top_20_pct) {
                println!("  ✅ Zipfian distribution validated (target: 80%)");
            } else {
                println!("  ⚠️  Distribution differs from expected 80/20");
            }
        }
    }
}
