use std::sync::Arc;

use rand::prelude::*;
use rand_distr::Zipf;

pub mod dashmap;
pub mod moka;
pub mod quick_cache;
pub mod schnellru;
pub mod stretto;
pub mod lrucache;
pub mod evmap;
pub mod tinyufo;
pub mod minimoka;
pub mod foyer_cache;
pub mod cached_lru;
pub mod clru_cache;
pub mod lrumem;

#[derive(Debug, Clone, Copy)]
pub enum AccessPattern {
    #[allow(dead_code)]
    Sequential,  // Original pattern: each task accesses its own key range
    #[allow(dead_code)]
    Uniform,     // Uniform random: all keys equally likely
    Zipfian,     // Zipfian (80/20): realistic hotspot behavior
}

#[derive(Debug, Clone)]
pub struct BenchConfig {
    pub cache_size: usize,
    pub num_tasks: usize,
    pub num_keys_per_task: usize,
    pub read_write_ratio: f64,
    pub value_size: usize,  // Fixed value size for consistency
    pub num_iterations: usize,  // Number of benchmark iterations
    pub warmup_iterations: usize,  // Warmup runs before measurement
    pub access_pattern: AccessPattern,  // Key access distribution
    pub value_pool_size: usize,  // Number of pre-allocated values
    pub latency_sample_rate: f64,  // Sample rate for latency measurement (0.0-1.0)
}

#[derive(Debug, Clone)]
pub struct BenchResults {
    pub throughput: f64,
    pub hit_rate: f64,
    #[allow(dead_code)]
    pub total_ops: usize,
    #[allow(dead_code)]
    pub total_reads: usize,   // Actual read operations performed
    #[allow(dead_code)]
    pub total_hits: usize,
    pub latencies_ns: Vec<u64>,  // Sampled latencies in nanoseconds
    pub key_access_counts: std::collections::HashMap<usize, usize>,  // For distribution verification
}

pub fn generate_fixed_value(size: usize) -> String {
    rand::thread_rng()
        .sample_iter(&rand::distributions::Alphanumeric)
        .take(size)
        .map(char::from)
        .collect()
}

/// Pre-allocates a pool of values to eliminate allocation overhead during benchmarking.
/// Uses Arc<String> to avoid expensive clones - only the Arc is cloned (8 bytes), not the data.
/// This is critical for accurate cache performance measurement.
pub fn generate_value_pool(pool_size: usize, value_size: usize) -> Arc<Vec<Arc<String>>> {
    let pool: Vec<Arc<String>> = (0..pool_size)
        .map(|_| Arc::new(generate_fixed_value(value_size)))
        .collect();
    Arc::new(pool)
}

/// Returns the total number of keys used in the benchmark.
/// Use this for cache warmup to ensure warmup keyspace matches benchmark keyspace.
pub fn total_benchmark_keys(cfg: &BenchConfig) -> usize {
    cfg.num_tasks * cfg.num_keys_per_task
}

/// Key generator that supports different access patterns.
pub struct KeyGenerator {
    pattern: AccessPattern,
    total_keys: usize,
    zipf: Option<Zipf<f64>>,
}

impl KeyGenerator {
    pub fn new(pattern: AccessPattern, total_keys: usize) -> Self {
        let zipf = match pattern {
            AccessPattern::Zipfian => {
                // Exponent of 1.07 creates realistic 80/20 distribution
                // (20% of keys receive ~80% of requests)
                Some(Zipf::new(total_keys as u64, 1.07).unwrap())
            }
            _ => None,
        };

        KeyGenerator {
            pattern,
            total_keys,
            zipf,
        }
    }

    /// Generate next key based on the access pattern.
    /// For Sequential: returns keys in the range [start..end)
    /// For Uniform: returns random key in [0..total_keys)
    /// For Zipfian: returns key following Zipf distribution (hotspot behavior)
    pub fn next_key(&self, sequential_key: usize) -> usize {
        match self.pattern {
            AccessPattern::Sequential => sequential_key,
            AccessPattern::Uniform => {
                rand::thread_rng().gen_range(0..self.total_keys)
            }
            AccessPattern::Zipfian => {
                if let Some(ref zipf) = self.zipf {
                    // rand_distr::Zipf returns 1-indexed f64, convert to 0-indexed usize
                    (zipf.sample(&mut rand::thread_rng()) as usize).saturating_sub(1)
                } else {
                    sequential_key
                }
            }
        }
    }
}

pub fn calculate_statistics(values: &[f64]) -> (f64, f64, f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }

    let mean = values.iter().sum::<f64>() / values.len() as f64;

    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = sorted[sorted.len() / 2];

    let variance = values.iter()
        .map(|v| (v - mean).powi(2))
        .sum::<f64>() / values.len() as f64;
    let stddev = variance.sqrt();

    let cv = (stddev / mean) * 100.0; // Coefficient of variation in %

    (mean, median, stddev, cv)
}

/// Calculate percentiles from latency data.
/// Returns (p50, p95, p99) in nanoseconds.
pub fn calculate_latency_percentiles(latencies: &mut [u64]) -> (f64, f64, f64) {
    if latencies.is_empty() {
        return (0.0, 0.0, 0.0);
    }

    latencies.sort_unstable();
    let len = latencies.len();

    let p50 = latencies[len * 50 / 100] as f64;
    let p95 = latencies[len * 95 / 100] as f64;
    let p99 = latencies[len * 99 / 100] as f64;

    (p50, p95, p99)
}

/// Aggregates statistics across multiple BenchResults.
pub struct AggregatedStats {
    pub throughput_mean: f64,
    pub throughput_median: f64,
    pub throughput_stddev: f64,
    pub throughput_cv: f64,
    pub hit_rate_mean: f64,
    pub latency_p50: f64,  // nanoseconds
    pub latency_p95: f64,  // nanoseconds
    pub latency_p99: f64,  // nanoseconds
}

impl AggregatedStats {
    pub fn from_results(results: &[BenchResults]) -> Self {
        if results.is_empty() {
            return AggregatedStats {
                throughput_mean: 0.0,
                throughput_median: 0.0,
                throughput_stddev: 0.0,
                throughput_cv: 0.0,
                hit_rate_mean: 0.0,
                latency_p50: 0.0,
                latency_p95: 0.0,
                latency_p99: 0.0,
            };
        }

        // Throughput statistics
        let throughputs: Vec<f64> = results.iter().map(|r| r.throughput).collect();
        let (tp_mean, tp_median, tp_stddev, tp_cv) = calculate_statistics(&throughputs);

        // Hit rate average
        let hit_rate_mean = results.iter().map(|r| r.hit_rate).sum::<f64>() / results.len() as f64;

        // Aggregate all latencies and calculate percentiles
        let mut all_latencies: Vec<u64> = results
            .iter()
            .flat_map(|r| r.latencies_ns.iter().copied())
            .collect();

        let (p50, p95, p99) = calculate_latency_percentiles(&mut all_latencies);

        AggregatedStats {
            throughput_mean: tp_mean,
            throughput_median: tp_median,
            throughput_stddev: tp_stddev,
            throughput_cv: tp_cv,
            hit_rate_mean,
            latency_p50: p50,
            latency_p95: p95,
            latency_p99: p99,
        }
    }
}

/// Verify that the access pattern follows the expected distribution.
/// For Zipfian, we expect top 20% of keys to receive ~80% of requests.
pub fn verify_access_distribution(
    key_access_counts: &std::collections::HashMap<usize, usize>,
    total_keys: usize,
) -> (f64, f64) {
    if key_access_counts.is_empty() {
        return (0.0, 0.0);
    }

    let mut sorted: Vec<_> = key_access_counts.iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(a.1));  // Sort by access count descending

    let top_20_pct_count = ((total_keys as f64 * 0.2).ceil() as usize).max(1);
    let top_20_requests: usize = sorted.iter().take(top_20_pct_count).map(|(_, &count)| count).sum();
    let total_requests: usize = sorted.iter().map(|(_, &count)| count).sum();

    let top_20_percentage = (top_20_requests as f64 / total_requests as f64) * 100.0;

    // Also calculate how many unique keys were accessed
    let unique_keys_accessed = key_access_counts.len();
    let key_coverage = (unique_keys_accessed as f64 / total_keys as f64) * 100.0;

    (top_20_percentage, key_coverage)
}

