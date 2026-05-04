use std::collections::HashMap;
use std::sync::Arc;

use rand::prelude::*;
use rand_distr::Zipf;

pub mod cached_lru;
pub mod clru_cache;
pub mod foyer_cache;
pub mod lrucache;
pub mod lrumem;
pub mod minimoka;
pub mod moka;
// `neocache` is intentionally not benchmarked from this public repo:
// the upstream crate lives in a private Shopify repo and so cannot be
// cloned by external users or CI runners. See the comment in
// `Cargo.toml` and the README. To benchmark `neocache` internally,
// keep the dependency, this `pub mod`, and the corresponding entry in
// `ALL_CACHES`/`dispatch` in a private overlay branch.
pub mod quick_cache;
pub mod schnellru;
pub mod sieve;
pub mod stretto;
pub mod tinyufo;
pub mod two_queue;

#[derive(Debug, Clone, Copy)]
pub enum AccessPattern {
    /// Cyclic sequential walk: key index = `seq_key % total_keys`. Each task
    /// walks its own seq range modulo the keyspace, so for runs longer than
    /// the keyspace the walk wraps around and repeats. Trivially
    /// cache-friendly — useful as an upper bound on hit rate.
    Sequential,
    /// Uniform random over `[0, total_keys)`. Maximally hostile to every
    /// eviction policy because there is no temporal locality — useful as a
    /// lower bound on hit rate.
    Uniform,
    /// Zipfian skew (default; ~80/20 at exponent 1.07). Models real
    /// production workloads where a small fraction of keys gets the
    /// majority of requests.
    Zipfian,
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
    /// Skip pre-population warmup to measure cold ramp-up; false = steady-state.
    ///
    /// Also set internally to `true` for the calibration pass so that
    /// calibration measures pure hot-loop throughput, not
    /// `(pre-pop cost + hot-loop) / wall_time` — caches with expensive
    /// pre-pop (e.g. stretto's 3-phase warmup, lru-mem's per-byte tracking)
    /// would otherwise be under-calibrated and assigned a smaller
    /// `num_keys_per_task` than is actually warranted.
    pub cold_start: bool,
    /// Minimum key string length (zero-padded); 0 = natural numeric length
    pub key_size: usize,
    pub value_pool_size: usize,
    /// Sample latency with probability 1/N per op (Bernoulli draw from task RNG); 10 = ~10% rate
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
    pub total_reads: usize, // Actual read operations performed
    #[allow(dead_code)]
    pub total_hits: usize,
    pub latencies_ns: Vec<u64>, // Sampled latencies (reads + writes) in nanoseconds
    pub write_latencies_ns: Vec<u64>, // Sampled write-only latencies in nanoseconds
}

/// Generate a single random alphanumeric string of `size` bytes from the
/// caller-supplied RNG. Taking the RNG by reference lets the value pool be
/// generated deterministically from the benchmark's base seed instead of from
/// an unseeded thread RNG — a precondition of the project's reproducibility
/// guarantee documented in `--info`.
pub fn generate_fixed_value(rng: &mut impl rand::Rng, size: usize) -> String {
    rng.sample_iter(&rand::distr::Alphanumeric)
        .take(size)
        .map(char::from)
        .collect()
}

/// Pre-allocates a pool of values to eliminate allocation overhead during benchmarking.
/// Uses Arc<String> to avoid expensive clones — only the Arc is cloned (8 bytes), not the data.
///
/// `seed` is taken from `BenchConfig::rng_seed`, with a fixed offset so it
/// cannot collide with the per-task seeds derived as `(rng_seed + task_id + 1)`.
/// Re-running with the same seed therefore produces bit-identical value bytes,
/// which is what `--info` claims and what before/after diff comparisons rely on.
pub fn generate_value_pool(
    pool_size: usize,
    value_size: usize,
    seed: u64,
) -> Arc<Vec<Arc<String>>> {
    // Offset chosen to leave the [seed, seed + num_tasks] range free for the
    // per-task RNGs in every cache implementation. 0xC0FFEE is arbitrary
    // — the only requirement is that it is large enough to not collide with
    // realistic task counts.
    const VALUE_POOL_SEED_OFFSET: u64 = 0x00C0_FFEE;
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed.wrapping_add(VALUE_POOL_SEED_OFFSET));
    let pool: Vec<Arc<String>> = (0..pool_size)
        .map(|_| Arc::new(generate_fixed_value(&mut rng, value_size)))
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
    Arc::new(
        (0..num_keys)
            .map(|i| {
                let s = i.to_string();
                if key_size > s.len() {
                    format!("{:0>width$}", i, width = key_size)
                } else {
                    s
                }
            })
            .collect(),
    )
}

/// Returns the number of primary benchmark keys (the Zipf keyspace).
/// The full key pool is 2× this value to accommodate `write_new_key_fraction`.
///
/// ## Fresh-key window (write_new_key_fraction > 0)
///
/// Each cache implementation computes a fresh-key index as:
///
/// ```text
///     idx = total_keys + ((seq_start + fresh_write_count) % total_keys)
/// ```
///
/// so `idx` lives in `[total_keys, 2 × total_keys)`. Because the modulus is
/// `total_keys` (not `total_keys * num_tasks`), two tasks with identical
/// `seq_start mod total_keys` will rotate through the **same** fresh-key
/// indices. With the default 8 tasks × 2 M ops over a 480 K Zipf keyspace,
/// each task wraps the fresh-key window every ~60 K ops.
///
/// This is intentional: the goal of `write_new_key_fraction` is to model
/// insert-heavy workloads (event ingestion, telemetry firehoses) by injecting
/// keys outside the Zipf hot-set, not to allocate a fully unique fresh-key
/// stream per task. Documenting it here so the bound on the fresh-key pool
/// is auditable and the wraparound is not surprising.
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
            AccessPattern::Zipfian => Some(Zipf::new(total_keys as f64, zipf_exponent).unwrap()),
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
    ///
    /// All return values are guaranteed to be in `[0, total_keys)` so that
    /// callers can index into the key pool without bounds checks.
    pub fn next_key(&self, sequential_key: usize, rng: &mut impl RngExt) -> usize {
        match self.pattern {
            // Wrap so a long task run cannot exceed the keyspace and trip an
            // out-of-bounds index into key_pool. Without the modulo, defaults
            // (8 tasks × 2M ops vs a 480 K keyspace) panic immediately.
            AccessPattern::Sequential => sequential_key % self.total_keys,
            AccessPattern::Uniform => rng.random_range(0..self.total_keys),
            AccessPattern::Zipfian => {
                if let Some(ref zipf) = self.zipf {
                    // rand_distr::Zipf returns 1-indexed f64, convert to 0-indexed usize
                    let raw = zipf.sample(rng) as usize;
                    raw.saturating_sub(1).min(self.total_keys - 1)
                } else {
                    sequential_key % self.total_keys
                }
            }
        }
    }
}

/// Two-tailed 95% CI critical value t_{0.975, df}.
/// Returns 1.960 (large-sample limit) for df not in the table.
/// Table covers df=1–30 completely (all values in the adaptive-stopping range
/// N_MIN=15..num_iterations=30) plus common larger values.
pub fn t_critical_95(df: usize) -> f64 {
    match df {
        1 => 12.706,
        2 => 4.303,
        3 => 3.182,
        4 => 2.776,
        5 => 2.571,
        6 => 2.447,
        7 => 2.365,
        8 => 2.306,
        9 => 2.262,
        10 => 2.228,
        11 => 2.201,
        12 => 2.179,
        13 => 2.160,
        14 => 2.145,
        15 => 2.131,
        16 => 2.120,
        17 => 2.110,
        18 => 2.101,
        19 => 2.093,
        20 => 2.086,
        21 => 2.080,
        22 => 2.074,
        23 => 2.069,
        24 => 2.064,
        25 => 2.060,
        26 => 2.056,
        27 => 2.052,
        28 => 2.048,
        29 => 2.045,
        30 => 2.042,
        40 => 2.021,
        60 => 2.000,
        120 => 1.980,
        _ => 1.960,
    }
}

pub fn calculate_statistics(values: &[f64]) -> (f64, f64, f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }

    let mean = values.iter().sum::<f64>() / values.len() as f64;

    let mut sorted = values.to_vec();
    // total_cmp instead of partial_cmp so a stray NaN sorts deterministically
    // to one end rather than panicking the whole benchmark summary.
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    let median = if n.is_multiple_of(2) {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    } else {
        sorted[n / 2]
    };

    // Bessel's correction: divide by N-1 (sample variance, not population variance).
    // With as few as 5 iterations, using N understates stddev by ~sqrt(5/4) ≈ 12%.
    let variance = if values.len() > 1 {
        values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (values.len() - 1) as f64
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
    /// Half-width of the 95% confidence interval as a percentage of the mean.
    /// CI = mean ± (t_{0.975,n-1} × stddev / √n); this field = CI_half / mean × 100.
    pub throughput_ci95_pct: f64,
    pub hit_rate_mean: f64,
    /// CI half-width of hit rate in absolute percentage points (not relative to mean).
    /// E.g. 0.8 means hit rate is within ±0.8 pp at 95% confidence.
    pub hit_rate_ci95_pp: f64,
    /// Median of per-iteration p50 latencies (ns).
    /// Computed by taking p50 of each iteration's samples separately, then taking
    /// the median across iterations — avoids pooling bias from noisy iterations.
    pub latency_p50_median: f64,
    /// Median of per-iteration p99 latencies (ns).
    pub latency_p99_median: f64,
    /// CV% of per-iteration p99 latencies. Measures tail latency stability:
    /// low CV = consistent tail; high CV = occasional latency spikes.
    pub latency_p99_cv: f64,
    /// Median of per-iteration write-only p99 latencies (ns).
    /// Computed using the same per-iteration approach as latency_p99_median.
    /// Isolates write cost from reads — useful for mutex-backed caches where
    /// writes hold an exclusive lock and have materially different latency.
    pub write_p99_median: f64,
    /// Number of measurement iterations actually run (may be < num_iterations
    /// when adaptive early stopping converged before the maximum was reached).
    pub iterations: usize,
}

impl AggregatedStats {
    pub fn from_results(results: &[BenchResults]) -> Self {
        if results.is_empty() {
            return AggregatedStats {
                throughput_median: 0.0,
                throughput_cv: 0.0,
                throughput_ci95_pct: 0.0,
                hit_rate_mean: 0.0,
                hit_rate_ci95_pp: 0.0,
                latency_p50_median: 0.0,
                latency_p99_median: 0.0,
                latency_p99_cv: 0.0,
                write_p99_median: 0.0,
                iterations: 0,
            };
        }

        // Throughput statistics
        let throughputs: Vec<f64> = results.iter().map(|r| r.throughput).collect();
        let (tp_mean, tp_median, tp_stddev, tp_cv) = calculate_statistics(&throughputs);
        let n = throughputs.len();
        let t = t_critical_95(n.saturating_sub(1));
        let ci_half = t * tp_stddev / (n as f64).sqrt();
        let tp_ci95_pct = if tp_mean > 0.0 {
            ci_half / tp_mean * 100.0
        } else {
            0.0
        };

        // Hit rate with 95% CI in percentage points.
        // CI is on the raw fraction [0,1]; multiply by 100 to convert to pp.
        let hit_rates: Vec<f64> = results.iter().map(|r| r.hit_rate).collect();
        let (hr_mean, _, hr_stddev, _) = calculate_statistics(&hit_rates);
        let n_hr = hit_rates.len();
        let t_hr = t_critical_95(n_hr.saturating_sub(1));
        let hr_ci95_pp = t_hr * hr_stddev / (n_hr as f64).sqrt() * 100.0;

        // Per-iteration percentiles: compute p50/p99 for each iteration independently,
        // then summarise with median and CV across iterations.
        //
        // Pooling all samples across iterations before computing percentiles is incorrect:
        // a single noisy iteration can inflate the aggregate tail, and the result is not
        // representative of any actual run. Computing per-iteration then taking the
        // median gives the typical latency of a single representative run.
        let mut per_iter_p50s: Vec<f64> = Vec::with_capacity(results.len());
        let mut per_iter_p99s: Vec<f64> = Vec::with_capacity(results.len());
        let mut per_iter_write_p99s: Vec<f64> = Vec::with_capacity(results.len());
        for r in results {
            let mut lats = r.latencies_ns.clone();
            if !lats.is_empty() {
                let (p50, _, p99) = calculate_latency_percentiles(&mut lats);
                per_iter_p50s.push(p50);
                per_iter_p99s.push(p99);
            }
            let mut wlats = r.write_latencies_ns.clone();
            if !wlats.is_empty() {
                let (_, _, wp99) = calculate_latency_percentiles(&mut wlats);
                per_iter_write_p99s.push(wp99);
            }
        }

        let (_, p50_median, _, _) = calculate_statistics(&per_iter_p50s);
        let (_, p99_median, _, p99_cv) = calculate_statistics(&per_iter_p99s);
        let (_, write_p99_median, _, _) = calculate_statistics(&per_iter_write_p99s);

        AggregatedStats {
            throughput_median: tp_median,
            throughput_cv: tp_cv,
            throughput_ci95_pct: tp_ci95_pct,
            hit_rate_mean: hr_mean,
            hit_rate_ci95_pp: hr_ci95_pp,
            latency_p50_median: p50_median,
            latency_p99_median: p99_median,
            latency_p99_cv: p99_cv,
            write_p99_median,
            iterations: results.len(),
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
    sorted.sort_by(|a, b| b.1.cmp(a.1)); // Sort by access count descending

    // Compute 80/20 over ACCESSED keys only. Using total_keys would include the
    // (potentially large) unaccessed tail: take(total_keys*0.2) on a smaller
    // accessed-key list consumes everything, always returning 100% — a vacuous result.
    let accessed_keys = key_access_counts.len();
    let top_20_pct_count = ((accessed_keys as f64 * 0.2).ceil() as usize).max(1);
    let top_20_requests: usize = sorted
        .iter()
        .take(top_20_pct_count)
        .map(|(_, &count)| count)
        .sum();
    let total_requests: usize = sorted.iter().map(|(_, &count)| count).sum();

    let top_20_percentage = (top_20_requests as f64 / total_requests as f64) * 100.0;

    // What fraction of the total keyspace was touched at all
    let key_coverage = (accessed_keys as f64 / total_keys as f64) * 100.0;

    (top_20_percentage, key_coverage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    // ---- t_critical_95 -----------------------------------------------------

    #[test]
    fn t_critical_95_known_table_values() {
        // Spot checks against published Student's-t tables for two-tailed
        // alpha = 0.05 (i.e. t_{0.975, df}).
        assert_eq!(t_critical_95(1), 12.706);
        assert_eq!(t_critical_95(5), 2.571);
        // df = 14 corresponds to n = 15, the adaptive-stopping minimum.
        assert_eq!(t_critical_95(14), 2.145);
        // df = 29 corresponds to n = 30, the configured iteration cap.
        assert_eq!(t_critical_95(29), 2.045);
        assert_eq!(t_critical_95(40), 2.021);
        assert_eq!(t_critical_95(60), 2.000);
        assert_eq!(t_critical_95(120), 1.980);
    }

    #[test]
    fn t_critical_95_falls_through_to_large_sample_limit() {
        // Any df not in the explicit table returns the z_{0.975} = 1.960 limit.
        assert_eq!(t_critical_95(0), 1.960);
        assert_eq!(t_critical_95(31), 1.960);
        assert_eq!(t_critical_95(500), 1.960);
        assert_eq!(t_critical_95(usize::MAX), 1.960);
    }

    // ---- calculate_statistics ---------------------------------------------

    #[test]
    fn calculate_statistics_empty_returns_zeros() {
        let (mean, median, stddev, cv) = calculate_statistics(&[]);
        assert_eq!(mean, 0.0);
        assert_eq!(median, 0.0);
        assert_eq!(stddev, 0.0);
        assert_eq!(cv, 0.0);
    }

    #[test]
    fn calculate_statistics_single_value_has_zero_dispersion() {
        let (mean, median, stddev, cv) = calculate_statistics(&[5.0]);
        assert_eq!(mean, 5.0);
        assert_eq!(median, 5.0);
        // With n = 1, sample variance is undefined; the helper returns 0.
        assert_eq!(stddev, 0.0);
        assert_eq!(cv, 0.0);
    }

    #[test]
    fn calculate_statistics_odd_count_uses_middle_value_as_median() {
        let (_, median, _, _) = calculate_statistics(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(median, 3.0);
    }

    #[test]
    fn calculate_statistics_even_count_averages_middle_pair() {
        let (_, median, _, _) = calculate_statistics(&[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(median, 2.5);
    }

    #[test]
    fn calculate_statistics_uses_bessel_corrected_variance() {
        // Values: [1.0, 2.0, 3.0, 4.0, 5.0]
        //   mean   = 3.0
        //   stddev = sqrt(((-2)^2 + (-1)^2 + 0 + 1^2 + 2^2) / (n - 1))
        //          = sqrt(10/4) = sqrt(2.5)
        // The N-1 denominator (Bessel correction) is the contract being tested:
        // a population-variance helper would yield sqrt(10/5) = sqrt(2.0).
        let (mean, _, stddev, cv) = calculate_statistics(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        assert!((mean - 3.0).abs() < 1e-12);
        assert!((stddev - 2.5_f64.sqrt()).abs() < 1e-12);
        assert!((cv - 2.5_f64.sqrt() / 3.0 * 100.0).abs() < 1e-12);
    }

    #[test]
    fn calculate_statistics_does_not_mutate_input() {
        let input = [3.0, 1.0, 2.0];
        let original = input;
        let _ = calculate_statistics(&input);
        assert_eq!(input, original);
    }

    // ---- calculate_latency_percentiles ------------------------------------

    #[test]
    fn calculate_latency_percentiles_empty_returns_zeros() {
        let mut values: Vec<u64> = vec![];
        assert_eq!(calculate_latency_percentiles(&mut values), (0.0, 0.0, 0.0));
    }

    #[test]
    fn calculate_latency_percentiles_uses_index_based_quantiles() {
        // 100 values [1..=100]: implementation indexes at len*P/100, so
        //   p50 = values[50] = 51, p95 = values[95] = 96, p99 = values[99] = 100.
        let mut values: Vec<u64> = (1..=100).collect();
        let (p50, p95, p99) = calculate_latency_percentiles(&mut values);
        assert_eq!(p50, 51.0);
        assert_eq!(p95, 96.0);
        assert_eq!(p99, 100.0);
    }

    #[test]
    fn calculate_latency_percentiles_sorts_input_in_place() {
        let mut values: Vec<u64> = vec![100, 1, 50, 25, 75];
        let (p50, _, _) = calculate_latency_percentiles(&mut values);
        // Sorted: [1, 25, 50, 75, 100] -> p50 index = 5*50/100 = 2 -> 50
        assert_eq!(p50, 50.0);
        assert_eq!(values, vec![1, 25, 50, 75, 100]);
    }

    // ---- KeyGenerator ------------------------------------------------------

    #[test]
    fn key_generator_sequential_wraps_in_bounds() {
        // Regression test for the previous out-of-bounds panic on
        // `--pattern sequential`. With total_keys < seq_end, every returned
        // key index must still be < total_keys.
        let total = 100;
        let kg = KeyGenerator::new(AccessPattern::Sequential, total, 1.0);
        let mut rng = rand::rngs::StdRng::seed_from_u64(0);
        // Sequential is deterministic and ignores the RNG, but pass one in
        // anyway to exercise the real code path.
        for seq_key in 0..(total * 5 + 7) {
            let k = kg.next_key(seq_key, &mut rng);
            assert!(
                k < total,
                "sequential key {k} not < total {total} at seq_key {seq_key}"
            );
        }
        // First wrap: seq_key = total returns 0 again.
        assert_eq!(kg.next_key(0, &mut rng), 0);
        assert_eq!(kg.next_key(total, &mut rng), 0);
        assert_eq!(kg.next_key(total + 1, &mut rng), 1);
    }

    #[test]
    fn key_generator_uniform_stays_in_bounds() {
        let total = 100;
        let kg = KeyGenerator::new(AccessPattern::Uniform, total, 1.0);
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        for i in 0..1000 {
            let k = kg.next_key(i, &mut rng);
            assert!(k < total, "uniform key {k} not < total {total}");
        }
    }

    #[test]
    fn key_generator_zipfian_stays_in_bounds() {
        let total = 100;
        let kg = KeyGenerator::new(AccessPattern::Zipfian, total, 1.07);
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        for i in 0..10_000 {
            let k = kg.next_key(i, &mut rng);
            assert!(k < total, "zipfian key {k} not < total {total}");
        }
    }

    #[test]
    fn key_generator_zipfian_concentrates_on_low_indices() {
        // A skewed Zipf distribution (exponent > 1) must put most accesses on
        // the first few indices, otherwise the workload is not actually skewed
        // and the whole benchmark is meaningless.
        let total = 100;
        let kg = KeyGenerator::new(AccessPattern::Zipfian, total, 1.5);
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        let mut counts = vec![0usize; total];
        let n = 10_000;
        for i in 0..n {
            counts[kg.next_key(i, &mut rng)] += 1;
        }
        // Top 20 keys should soak up well over half of the accesses at zipf=1.5.
        let top20: usize = counts.iter().take(20).sum();
        assert!(
            top20 >= n / 2,
            "zipf=1.5 not skewed: top 20 of 100 keys got only {top20}/{n}"
        );
    }

    #[test]
    fn key_generator_is_deterministic_for_a_given_seed() {
        let total = 100;
        let kg = KeyGenerator::new(AccessPattern::Zipfian, total, 1.07);
        let draw = |seed: u64| -> Vec<usize> {
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
            (0..50).map(|i| kg.next_key(i, &mut rng)).collect()
        };
        assert_eq!(draw(7), draw(7));
        assert_ne!(draw(7), draw(8));
    }

    // ---- verify_access_distribution ---------------------------------------

    #[test]
    fn verify_access_distribution_empty_returns_zeros() {
        let counts = HashMap::new();
        assert_eq!(verify_access_distribution(&counts, 100), (0.0, 0.0));
    }

    #[test]
    fn verify_access_distribution_uniform_top20_is_20pct() {
        // 100 keys each accessed once: top 20% of accessed keys get exactly 20%
        // of the requests. Coverage is 100%.
        let mut counts = HashMap::new();
        for k in 0..100 {
            counts.insert(k, 1);
        }
        let (top_20_pct, coverage) = verify_access_distribution(&counts, 100);
        assert!((top_20_pct - 20.0).abs() < 1e-9);
        assert!((coverage - 100.0).abs() < 1e-9);
    }

    #[test]
    fn verify_access_distribution_skewed_concentration() {
        // 20 hot keys at 4 hits each (= 80) plus 80 cold keys at 1 hit each
        // (= 80). Top 20% of accessed keys = 20 hot keys = 80 / 160 = 50%.
        let mut counts = HashMap::new();
        for k in 0..20 {
            counts.insert(k, 4);
        }
        for k in 20..100 {
            counts.insert(k, 1);
        }
        let (top_20_pct, coverage) = verify_access_distribution(&counts, 100);
        assert!((top_20_pct - 50.0).abs() < 1e-9);
        assert!((coverage - 100.0).abs() < 1e-9);
    }

    #[test]
    fn verify_access_distribution_partial_coverage() {
        // 10 keys touched out of a 1000-key namespace = 1.0% coverage.
        let mut counts = HashMap::new();
        for k in 0..10 {
            counts.insert(k, 1);
        }
        let (_, coverage) = verify_access_distribution(&counts, 1000);
        assert!((coverage - 1.0).abs() < 1e-9);
    }
}
