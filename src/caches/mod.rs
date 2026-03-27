use std::collections::HashMap;
use std::sync::Arc;

use rand::prelude::*;
use rand_distr::Zipf;

pub mod moka;
pub mod quick_cache;
pub mod schnellru;
pub mod stretto;
pub mod lrucache;
pub mod tinyufo;
pub mod minimoka;
pub mod foyer_cache;
pub mod cached_lru;
pub mod clru_cache;
pub mod lrumem;
pub mod sieve;
pub mod two_queue;
pub mod s3dashmap;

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
    /// Independent Zipf keyspace size. Decoupled from ops volume so that increasing
    /// num_keys_per_task for longer runs does not accidentally inflate the keyspace
    /// and collapse the hit rate. Set to ~10–20x cache_size for realistic fill ratios.
    pub num_distinct_keys: usize,
    pub read_write_ratio: f64,
    /// 0.0 = all writes update existing Zipf keys; 1.0 = all writes insert fresh keys
    pub write_new_key_fraction: f64,
    pub value_size: usize,
    pub num_iterations: usize,
    pub warmup_iterations: usize,
    pub access_pattern: AccessPattern,
    /// Zipf skew exponent: 1.07 ≈ 80/20 hotspot; higher = more skewed
    pub zipf_exponent: f64,
    /// Skip pre-population warmup to measure cold ramp-up; false = steady-state
    pub cold_start: bool,
    /// Minimum key string length (zero-padded); 0 = natural numeric length
    pub key_size: usize,
    pub value_pool_size: usize,
    /// Sample latency every Nth op (deterministic); 10 = ~10% sample rate, no RNG cost
    pub latency_sample_every: usize,
    /// Base RNG seed for fully reproducible runs across invocations
    pub rng_seed: u64,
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
}

pub fn generate_fixed_value(size: usize) -> String {
    rand::rng()
        .sample_iter(&rand::distr::Alphanumeric)
        .take(size)
        .map(char::from)
        .collect()
}

/// Pre-allocates a pool of values to eliminate allocation overhead during benchmarking.
/// Uses Arc<String> to avoid expensive clones — only the Arc is cloned (8 bytes), not the data.
pub fn generate_value_pool(pool_size: usize, value_size: usize) -> Arc<Vec<Arc<String>>> {
    let pool: Vec<Arc<String>> = (0..pool_size)
        .map(|_| Arc::new(generate_fixed_value(value_size)))
        .collect();
    Arc::new(pool)
}

/// Pre-allocate all key strings to eliminate `to_string()` allocation in hot path.
/// When key_size > 0, keys are zero-padded to at least key_size characters, so that
/// short numeric strings ("0"–"N") can be replaced with realistic-length keys
/// (e.g. key_size=32 approximates UUID-length keys that stress hash table differently).
///
/// Generates num_keys total entries:
///   [0, total_keys)       — primary Zipf keyspace
///   [total_keys, num_keys) — fresh-insert keyspace for write_new_key_fraction > 0
pub fn generate_key_pool(num_keys: usize, key_size: usize) -> Arc<Vec<String>> {
    Arc::new((0..num_keys).map(|i| {
        let s = i.to_string();
        if key_size > s.len() {
            format!("{:0>width$}", i, width = key_size)
        } else {
            s
        }
    }).collect())
}

/// Returns the number of primary benchmark keys (the Zipf keyspace).
/// The full key pool is 2× this value to accommodate write_new_key_fraction.
pub fn total_benchmark_keys(cfg: &BenchConfig) -> usize {
    cfg.num_distinct_keys
}

/// Key generator that supports different access patterns.
pub struct KeyGenerator {
    pattern: AccessPattern,
    total_keys: usize,
    zipf: Option<Zipf<f64>>,
}

impl KeyGenerator {
    pub fn new(pattern: AccessPattern, total_keys: usize, zipf_exponent: f64) -> Self {
        let zipf = match pattern {
            AccessPattern::Zipfian => {
                Some(Zipf::new(total_keys as f64, zipf_exponent).unwrap())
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
    /// Takes an explicit RNG so callers can reuse their local `thread_rng()` handle
    /// instead of paying three separate TLS lookups per hot-loop iteration.
    pub fn next_key(&self, sequential_key: usize, rng: &mut impl RngExt) -> usize {
        match self.pattern {
            AccessPattern::Sequential => sequential_key,
            AccessPattern::Uniform => rng.random_range(0..self.total_keys),
            AccessPattern::Zipfian => {
                if let Some(ref zipf) = self.zipf {
                    // rand_distr::Zipf returns 1-indexed f64, convert to 0-indexed usize
                    let raw = zipf.sample(rng) as usize;
                    raw.saturating_sub(1).min(self.total_keys - 1)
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

    // Bessel's correction: divide by N-1 (sample variance, not population variance).
    // With as few as 5 iterations, using N understates stddev by ~sqrt(5/4) ≈ 12%.
    let variance = if values.len() > 1 {
        values.iter()
            .map(|v| (v - mean).powi(2))
            .sum::<f64>() / (values.len() - 1) as f64
    } else {
        0.0
    };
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
    pub throughput_median: f64,
    pub throughput_cv: f64,
    pub hit_rate_mean: f64,
    pub latency_p50: f64,  // nanoseconds
    pub latency_p99: f64,  // nanoseconds
}

impl AggregatedStats {
    pub fn from_results(results: &[BenchResults]) -> Self {
        if results.is_empty() {
            return AggregatedStats {
                throughput_median: 0.0,
                throughput_cv: 0.0,
                hit_rate_mean: 0.0,
                latency_p50: 0.0,
                latency_p99: 0.0,
            };
        }

        // Throughput statistics
        let throughputs: Vec<f64> = results.iter().map(|r| r.throughput).collect();
        let (_tp_mean, tp_median, _tp_stddev, tp_cv) = calculate_statistics(&throughputs);

        // Hit rate average
        let hit_rate_mean = results.iter().map(|r| r.hit_rate).sum::<f64>() / results.len() as f64;

        // Aggregate all latencies and calculate percentiles
        let mut all_latencies: Vec<u64> = results
            .iter()
            .flat_map(|r| r.latencies_ns.iter().copied())
            .collect();

        let (p50, _p95, p99) = calculate_latency_percentiles(&mut all_latencies);

        AggregatedStats {
            throughput_median: tp_median,
            throughput_cv: tp_cv,
            hit_rate_mean,
            latency_p50: p50,
            latency_p99: p99,
        }
    }
}

/// Simulate one task's worth of key accesses and return a count map.
/// Used once before the benchmark suite to verify the Zipf distribution
/// without polluting every BenchResults with a large HashMap.
pub fn collect_access_distribution(cfg: &BenchConfig) -> HashMap<usize, usize> {
    let total_keys = total_benchmark_keys(cfg);
    let key_gen = KeyGenerator::new(cfg.access_pattern, total_keys, cfg.zipf_exponent);
    // Use task-0's seed so the sample is representative of actual benchmark draws.
    let mut rng = rand::rngs::StdRng::seed_from_u64(cfg.rng_seed + 1);
    let mut counts: HashMap<usize, usize> = HashMap::new();
    for i in 0..cfg.num_keys_per_task {
        let key_idx = key_gen.next_key(i, &mut rng);
        *counts.entry(key_idx).or_insert(0) += 1;
    }
    counts
}

/// Verify that the access pattern follows the expected distribution.
/// For Zipfian, we expect top 20% of keys to receive ~80% of requests.
pub fn verify_access_distribution(
    key_access_counts: &HashMap<usize, usize>,
    total_keys: usize,
) -> (f64, f64) {
    if key_access_counts.is_empty() {
        return (0.0, 0.0);
    }

    let mut sorted: Vec<_> = key_access_counts.iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(a.1));  // Sort by access count descending

    // Compute 80/20 over ACCESSED keys only. Using total_keys would include the
    // (potentially large) unaccessed tail: take(total_keys*0.2) on a smaller
    // accessed-key list consumes everything, always returning 100% — a vacuous result.
    let accessed_keys = key_access_counts.len();
    let top_20_pct_count = ((accessed_keys as f64 * 0.2).ceil() as usize).max(1);
    let top_20_requests: usize = sorted.iter().take(top_20_pct_count).map(|(_, &count)| count).sum();
    let total_requests: usize = sorted.iter().map(|(_, &count)| count).sum();

    let top_20_percentage = (top_20_requests as f64 / total_requests as f64) * 100.0;

    // What fraction of the total keyspace was touched at all
    let key_coverage = (accessed_keys as f64 / total_keys as f64) * 100.0;

    (top_20_percentage, key_coverage)
}
