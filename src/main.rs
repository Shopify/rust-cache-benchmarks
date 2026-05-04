use rand::{seq::SliceRandom, SeedableRng};
use std::collections::HashMap;
use std::io::IsTerminal;
use std::sync::Arc;
use std::sync::OnceLock;

use crate::caches::*;

// ANSI colour escapes are written through these helpers so they collapse to
// empty strings when stdout is not a TTY (piped to a file, captured by CI).
// Writing the escape bytes to a non-terminal sink produces literal `\x1b[2m`
// in the output, which would be unhelpful for anyone diffing benchmark logs.
fn ansi_enabled() -> bool {
    static CACHED: OnceLock<bool> = OnceLock::new();
    *CACHED.get_or_init(|| std::io::stdout().is_terminal())
}
fn dim() -> &'static str {
    if ansi_enabled() {
        "\x1b[2m"
    } else {
        ""
    }
}
fn reset() -> &'static str {
    if ansi_enabled() {
        "\x1b[0m"
    } else {
        ""
    }
}
fn bold() -> &'static str {
    if ansi_enabled() {
        "\x1b[1m"
    } else {
        ""
    }
}
fn green() -> &'static str {
    if ansi_enabled() {
        "\x1b[32m"
    } else {
        ""
    }
}
fn yellow() -> &'static str {
    if ansi_enabled() {
        "\x1b[33m"
    } else {
        ""
    }
}
fn cyan() -> &'static str {
    if ansi_enabled() {
        "\x1b[36m"
    } else {
        ""
    }
}

mod caches;

/// Canonical list of cache implementations. Used both for `--caches`
/// validation in `parse_args` and for the active set in `run_benchmark_suite`,
/// so the two cannot drift apart.
const ALL_CACHES: &[&str] = &[
    "moka",
    "minimoka",
    "quick_cache",
    "schnellru",
    "stretto",
    "lrucache",
    "tinyufo",
    "foyer_cache",
    "cached_lru",
    "clru_cache",
    "lrumem",
    "sieve",
    "two_queue",
    // `neocache` is deliberately not in this public list — see the
    // comment in `caches/mod.rs` and `Cargo.toml` for why. Internal
    // users carrying the overlay should add the entry back here in
    // the same alphabetical-by-introduction order.
];

/// Dispatch a single benchmark run by cache name.
async fn dispatch(
    name: &str,
    cfg: Arc<BenchConfig>,
    value_pool: Arc<Vec<Arc<String>>>,
    key_pool: Arc<Vec<String>>,
) -> BenchResults {
    match name {
        "moka" => moka::run_bench(cfg, value_pool, key_pool).await,
        "minimoka" => minimoka::run_bench(cfg, value_pool, key_pool).await,
        "quick_cache" => quick_cache::run_bench(cfg, value_pool, key_pool).await,
        "schnellru" => schnellru::run_bench(cfg, value_pool, key_pool).await,
        "stretto" => stretto::run_bench(cfg, value_pool, key_pool).await,
        "lrucache" => lrucache::run_bench(cfg, value_pool, key_pool).await,
        "tinyufo" => tinyufo::run_bench(cfg, value_pool, key_pool).await,
        "foyer_cache" => foyer_cache::run_bench(cfg, value_pool, key_pool).await,
        "cached_lru" => cached_lru::run_bench(cfg, value_pool, key_pool).await,
        "clru_cache" => clru_cache::run_bench(cfg, value_pool, key_pool).await,
        "lrumem" => lrumem::run_bench(cfg, value_pool, key_pool).await,
        "sieve" => sieve::run_bench(cfg, value_pool, key_pool).await,
        "two_queue" => two_queue::run_bench(cfg, value_pool, key_pool).await,
        // Cache names are validated against `ALL_CACHES` in `parse_args`, so any
        // unknown name here indicates a programmer error (a name was added to
        // `ALL_CACHES` without a matching arm here).
        other => unreachable!("unhandled cache name {other:?}"),
    }
}

async fn run_benchmark_suite(
    cfg: Arc<BenchConfig>,
    filter: &std::collections::HashSet<String>,
) -> HashMap<&'static str, Vec<BenchResults>> {
    let total_keys = total_benchmark_keys(&cfg);

    // Spinner for progress indicators — cycles through braille dots on each update.
    let spinners = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let mut spin_idx: usize = 0;

    // Pre-allocate value pool once for all benchmarks. Seeded from the same
    // base seed as the rest of the benchmark, so re-running with the same
    // `--seed` produces bit-identical value bytes (matching the
    // reproducibility guarantee printed by `--info`).
    let value_pool = generate_value_pool(cfg.value_pool_size, cfg.value_size, cfg.rng_seed);
    let key_pool = generate_key_pool(total_keys * 2, cfg.key_size);

    let active: Vec<&'static str> = ALL_CACHES
        .iter()
        .copied()
        .filter(|name| filter.is_empty() || filter.contains(*name))
        .collect();

    let mut all_results: HashMap<&'static str, Vec<BenchResults>> = HashMap::new();
    for &name in &active {
        all_results.insert(name, Vec::new());
    }

    // Calibration: run each cache for CAL_OPS/task, measure throughput, then set
    // num_keys_per_task = clamp(TARGET_SECS × throughput / num_tasks, MIN, MAX).
    // Prevents slow global-mutex caches from dominating total runtime — a cache
    // 10× slower than the fastest would otherwise spend 10× longer per iteration.
    const CAL_OPS: usize = 200_000;
    const TARGET_SECS: f64 = 3.0;
    const MIN_OPS: usize = 500_000;
    const MAX_OPS: usize = 2_000_000;

    // Calibration runs with `cold_start = true` so we measure pure hot-loop
    // throughput, not (pre-pop cost + hot-loop) / wall_time. Caches with
    // expensive pre-population (stretto's 3-phase warmup, lru-mem's per-byte
    // tracking) would otherwise be under-calibrated relative to caches with
    // cheap pre-pop, giving them a smaller `num_keys_per_task` budget than
    // their steady-state throughput justifies.
    let cal_cfg = Arc::new(BenchConfig {
        num_keys_per_task: CAL_OPS,
        cold_start: true,
        ..(*cfg).clone()
    });
    let mut per_cache_cfg: HashMap<&'static str, Arc<BenchConfig>> = HashMap::new();

    let total_active = active.len();
    for (cal_idx, &name) in active.iter().enumerate() {
        let sp = spinners[spin_idx % 10];
        spin_idx += 1;
        print!(
            "{:<65}\r",
            format!(
                "  {} {DIM}calibrating{RESET} [{}/{}] {}...",
                sp,
                cal_idx + 1,
                total_active,
                name,
                DIM = dim(),
                RESET = reset(),
            )
        );
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let result = dispatch(name, cal_cfg.clone(), value_pool.clone(), key_pool.clone()).await;
        let target_ops = ((TARGET_SECS * result.throughput / cfg.num_tasks as f64) as usize)
            .clamp(MIN_OPS, MAX_OPS);
        per_cache_cfg.insert(
            name,
            Arc::new(BenchConfig {
                num_keys_per_task: target_ops,
                ..(*cfg).clone()
            }),
        );
    }
    print!("{:<50}\r", "");
    let _ = std::io::Write::flush(&mut std::io::stdout());

    // Warmup: use per-cache calibrated configs so each warmup pass is ≈ TARGET_SECS.
    for &name in &active {
        let cache_cfg = per_cache_cfg[name].clone();
        for i in 0..cfg.warmup_iterations {
            let sp = spinners[spin_idx % 10];
            spin_idx += 1;
            print!(
                "{:<65}\r",
                format!(
                    "  {} {YELLOW}warmup{RESET} {}/{} {}...",
                    sp,
                    i + 1,
                    cfg.warmup_iterations,
                    name,
                    YELLOW = yellow(),
                    RESET = reset(),
                )
            );
            let _ = std::io::Write::flush(&mut std::io::stdout());
            dispatch(
                name,
                cache_cfg.clone(),
                value_pool.clone(),
                key_pool.clone(),
            )
            .await;
        }
    }

    // Allow CPU frequency to stabilize after warmup before measurement begins.
    // Turbo Boost transients can take 100-500ms to settle to a stable P-state.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    // Adaptive measurement: after each full pass, remove any cache whose 95% CI
    // has dropped below CI_STOP_PCT (provided it has at least N_MIN samples).
    // Remaining caches are re-shuffled each iteration to eliminate position bias.
    const N_MIN: usize = 15;
    const CI_STOP_PCT: f64 = 0.75;

    let mut remaining: Vec<&'static str> = active.clone();
    let mut rng = rand::rngs::StdRng::seed_from_u64(cfg.rng_seed);

    for _ in 0..cfg.num_iterations {
        if remaining.is_empty() {
            break;
        }
        remaining.shuffle(&mut rng);
        for &name in &remaining {
            let n = all_results[name].len() + 1;
            let sp = spinners[spin_idx % 10];
            spin_idx += 1;
            print!(
                "{:<65}\r",
                format!(
                    "  {} {CYAN}{BOLD}run{RESET} {} {}...",
                    sp,
                    n,
                    name,
                    CYAN = cyan(),
                    BOLD = bold(),
                    RESET = reset(),
                )
            );
            let _ = std::io::Write::flush(&mut std::io::stdout());
            let result = dispatch(
                name,
                per_cache_cfg[name].clone(),
                value_pool.clone(),
                key_pool.clone(),
            )
            .await;
            all_results.get_mut(name).unwrap().push(result);
        }
        remaining.retain(|&name| {
            let results = &all_results[name];
            if results.len() < N_MIN {
                return true;
            }
            let stats = AggregatedStats::from_results(results);
            stats.throughput_ci95_pct >= CI_STOP_PCT
        });
    }

    all_results
}

fn check_info_flag() -> bool {
    std::env::args().any(|a| a == "--info")
}

fn check_help_flag() -> bool {
    std::env::args().any(|a| a == "--help" || a == "-h")
}

/// Single source of truth for the user-facing flag table.
///
/// Both `print_help` (`--help`) and `print_info` (`--info`) render from this
/// list so they cannot drift apart. When adding or renaming a flag, update
/// **only** this table plus the matching arm in `parse_args`.
struct FlagDoc {
    /// Human-readable invocation form, e.g. `"--size N"` or `"--caches / -c LIST"`.
    form: &'static str,
    /// One-line description suitable for both the brief and full references.
    /// Includes the default value where applicable.
    desc: &'static str,
}

#[rustfmt::skip]
const FLAG_TABLE: &[FlagDoc] = &[
    FlagDoc { form: "--size N",            desc: "cache_size (default: 30000)" },
    FlagDoc { form: "--keys N",            desc: "num_distinct_keys (default: 480000, i.e. 16× cache_size)" },
    FlagDoc { form: "--tasks N",           desc: "num_tasks (default: available_parallelism)" },
    FlagDoc { form: "--iters N",           desc: "num_iterations max (default: 30; adaptive stopping may run fewer)" },
    FlagDoc { form: "--warmup N",          desc: "warmup_iterations (default: 1)" },
    FlagDoc { form: "--ratio F",           desc: "read_write_ratio 0.0–1.0 (default: 0.80)" },
    FlagDoc { form: "--value-size N",      desc: "value size in bytes (default: 5120)" },
    FlagDoc { form: "--zipf F",            desc: "Zipf exponent (default: 1.07)  sweep 0.8–1.5" },
    FlagDoc { form: "--pattern P",         desc: "access pattern: zipfian|uniform|sequential (default: zipfian)" },
    FlagDoc { form: "--cold-start",        desc: "start with empty cache instead of pre-populated" },
    FlagDoc { form: "--key-size N",        desc: "minimum key string width, zero-padded (default: 0)" },
    FlagDoc { form: "--write-new F",       desc: "fraction of writes inserting a fresh key (default: 0.0)" },
    FlagDoc { form: "--seed N",            desc: "RNG seed (default: 42)" },
    FlagDoc { form: "--pool-size N",       desc: "value pool size (default: 10000)" },
    FlagDoc { form: "--sample-every N",    desc: "latency sampling rate 1/N (default: 10)" },
    FlagDoc { form: "--caches / -c LIST",  desc: "comma-separated list of caches to run" },
    FlagDoc { form: "--info",              desc: "full reference: config, methodology, column definitions" },
    FlagDoc { form: "--help / -h",         desc: "print brief flag summary" },
];

fn print_flag_table() {
    for f in FLAG_TABLE {
        println!("  {:<19} {}", f.form, f.desc);
    }
}

fn print_help() {
    println!("rust-cache-benchmarks — concurrent in-memory cache benchmark\n");
    println!("USAGE:");
    println!("  cargo run --release [-- [FLAGS]]\n");
    println!("FLAGS:");
    print_flag_table();
    println!();
    println!("  All flags accept both space-separated and = forms: --zipf 1.2  --zipf=1.2\n");
    println!("AVAILABLE CACHES:");
    println!("  moka, minimoka, quick_cache, schnellru, stretto, lrucache, tinyufo,");
    println!("  foyer_cache, cached_lru, clru_cache, lrumem, sieve, two_queue\n");
    println!("EXAMPLES:");
    println!("  cargo run --release                                    # run all caches");
    println!("  cargo run --release -- -c moka,quick_cache            # run a subset");
    println!("  cargo run --release -- --size 10000 --zipf 0.9         # custom config");
    println!("  cargo run --release -- --pattern uniform --ratio 0.5   # different workload");
    println!("  cargo run --release -- --info                          # full reference\n");
}

/// Parse CLI arguments into a BenchConfig and an optional cache filter.
///
/// Supports both space-separated (`--size 50000`) and `=`-form (`--size=50000`).
/// Validates types, ranges, enum values, and unknown flags up front so the
/// benchmark can never panic on user input. Returns a human-readable error
/// string on the first invalid argument.
fn parse_args() -> Result<(BenchConfig, std::collections::HashSet<String>), String> {
    let args: Vec<String> = std::env::args().collect();
    let mut filter = std::collections::HashSet::new();

    // Defaults
    let mut cache_size = 30_000usize;
    let mut num_tasks = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let mut num_distinct_keys = 480_000usize;
    let mut num_iterations = 30usize;
    let mut warmup_iterations = 1usize;
    let mut read_write_ratio = 0.8f64;
    let mut write_new_key_fraction = 0.0f64;
    let mut value_size = 5 * 1024usize;
    let mut value_pool_size = 10_000usize;
    let mut zipf_exponent = 1.07f64;
    let mut key_size = 0usize;
    let mut cold_start = false;
    let mut access_pattern = AccessPattern::Zipfian;
    let mut rng_seed = 42u64;
    let mut latency_sample_every = 10usize;

    // Helper: split a "--flag=value" into ("--flag", "value")
    fn split_eq(s: &str) -> Option<(&str, &str)> {
        s.find('=').map(|i| (&s[..i], &s[i + 1..]))
    }

    let mut i = 1usize;
    while i < args.len() {
        // Normalise "="-form: "--flag=value" → ("--flag", "value")
        let (flag, inline_val): (&str, Option<&str>) = if let Some((f, v)) = split_eq(&args[i]) {
            (f, Some(v))
        } else {
            (args[i].as_str(), None)
        };

        let mut consumed_next = false;

        // Resolve the value for a value-bearing flag from either the inline
        // form (--flag=value) or the next positional argument (--flag value).
        // Errors with a clear message if neither is present.
        macro_rules! take_str {
            () => {{
                if let Some(v) = inline_val {
                    v
                } else if let Some(v) = args.get(i + 1) {
                    consumed_next = true;
                    v.as_str()
                } else {
                    return Err(format!("{flag}: missing value"));
                }
            }};
        }
        macro_rules! take_usize {
            () => {{
                let v = take_str!();
                v.parse::<usize>()
                    .map_err(|_| format!("{flag}: expected non-negative integer, got '{v}'"))?
            }};
        }
        macro_rules! take_f64 {
            () => {{
                let v = take_str!();
                let parsed: f64 = v
                    .parse()
                    .map_err(|_| format!("{flag}: expected number, got '{v}'"))?;
                if !parsed.is_finite() {
                    return Err(format!("{flag}: must be finite, got '{v}'"));
                }
                parsed
            }};
        }
        macro_rules! take_u64 {
            () => {{
                let v = take_str!();
                v.parse::<u64>()
                    .map_err(|_| format!("{flag}: expected non-negative integer, got '{v}'"))?
            }};
        }

        // Boolean flags must not carry a value (`--cold-start=foo` is rejected).
        macro_rules! reject_inline_value {
            () => {{
                if inline_val.is_some() {
                    return Err(format!("{flag}: takes no value"));
                }
            }};
        }

        match flag {
            "--caches" | "-c" => {
                let list = take_str!();
                for name in list.split(',') {
                    let name = name.trim();
                    if name.is_empty() {
                        continue;
                    }
                    if !ALL_CACHES.contains(&name) {
                        return Err(format!(
                            "{flag}: unknown cache '{name}'. Valid: {}",
                            ALL_CACHES.join(", ")
                        ));
                    }
                    filter.insert(name.to_string());
                }
            }
            "--size" => {
                cache_size = take_usize!();
                if cache_size == 0 {
                    return Err("--size: must be > 0".into());
                }
            }
            "--tasks" => {
                num_tasks = take_usize!();
                if num_tasks == 0 {
                    return Err("--tasks: must be > 0".into());
                }
            }
            "--keys" => {
                num_distinct_keys = take_usize!();
                if num_distinct_keys == 0 {
                    return Err("--keys: must be > 0".into());
                }
            }
            "--iters" => {
                num_iterations = take_usize!();
                if num_iterations == 0 {
                    return Err("--iters: must be > 0".into());
                }
            }
            "--warmup" => {
                // 0 is allowed (skip warmup).
                warmup_iterations = take_usize!();
            }
            "--ratio" => {
                read_write_ratio = take_f64!();
                if !(0.0..=1.0).contains(&read_write_ratio) {
                    return Err(format!(
                        "--ratio: must be in [0.0, 1.0], got {read_write_ratio}"
                    ));
                }
            }
            "--write-new" => {
                write_new_key_fraction = take_f64!();
                if !(0.0..=1.0).contains(&write_new_key_fraction) {
                    return Err(format!(
                        "--write-new: must be in [0.0, 1.0], got {write_new_key_fraction}"
                    ));
                }
            }
            "--value-size" => {
                value_size = take_usize!();
                if value_size == 0 {
                    return Err("--value-size: must be > 0".into());
                }
            }
            "--pool-size" => {
                value_pool_size = take_usize!();
                if value_pool_size == 0 {
                    return Err("--pool-size: must be > 0".into());
                }
            }
            "--zipf" => {
                zipf_exponent = take_f64!();
                // rand_distr::Zipf requires exponent > 0.
                if zipf_exponent <= 0.0 {
                    return Err(format!("--zipf: must be > 0.0, got {zipf_exponent}"));
                }
            }
            "--key-size" => {
                // 0 = natural numeric length; any non-negative int is valid.
                key_size = take_usize!();
            }
            "--cold-start" => {
                reject_inline_value!();
                cold_start = true;
            }
            "--seed" => {
                rng_seed = take_u64!();
            }
            "--sample-every" => {
                latency_sample_every = take_usize!();
                if latency_sample_every == 0 {
                    return Err("--sample-every: must be > 0".into());
                }
            }
            "--pattern" => {
                let v = take_str!();
                access_pattern = match v.to_lowercase().as_str() {
                    "sequential" => AccessPattern::Sequential,
                    "uniform" => AccessPattern::Uniform,
                    "zipfian" => AccessPattern::Zipfian,
                    other => {
                        return Err(format!(
                            "--pattern: expected zipfian|uniform|sequential, got '{other}'"
                        ));
                    }
                };
            }
            other => {
                return Err(format!(
                    "unknown flag '{other}'. Run with --help for usage."
                ));
            }
        }

        if consumed_next {
            i += 1;
        }
        i += 1;
    }

    // Cross-flag validation. A keyspace smaller than the cache means the
    // cache will admit every key with no eviction pressure at all — the
    // benchmark stops measuring eviction policy quality and becomes a
    // hash-table micro-benchmark, which is not what this harness exists for.
    // Defaults set num_distinct_keys = 16 × cache_size; require at least 2×
    // for any user override so the comparison stays meaningful.
    if num_distinct_keys < cache_size * 2 {
        return Err(format!(
            "--keys ({num_distinct_keys}) must be at least 2× --size ({cache_size}) so the \
             cache experiences eviction pressure. Recommended ratio is 16× (the default)."
        ));
    }

    let config = BenchConfig {
        cache_size,
        num_tasks,
        num_keys_per_task: 2_000_000, // calibrated per cache; not overridable from CLI
        num_distinct_keys,
        read_write_ratio,
        write_new_key_fraction,
        value_size,
        num_iterations,
        warmup_iterations,
        access_pattern,
        zipf_exponent,
        cold_start,
        key_size,
        value_pool_size,
        latency_sample_every,
        rng_seed,
    };

    Ok((config, filter))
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
    println!("  num_keys_per_task   = calibrated per cache (max 2,000,000)");
    println!("    Set automatically by a 200 K-op calibration pass before warmup begins.");
    println!("    Target: each iteration runs for ~3 s of wall time. Formula:");
    println!("      target = clamp(3.0 × cal_throughput / num_tasks, 500 K, 2 M)");
    println!("    Without calibration, a global-mutex cache running 10× slower than a");
    println!("    sharded cache would spend 10× longer per iteration and ~10× longer");
    println!("    overall, despite converging statistically just as quickly.");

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
    println!("  num_iterations      = 30  (maximum; adaptive stopping may run fewer)");
    println!("    Maximum timed measurement runs per cache. A cache stops early once it");
    println!("    has ≥ 15 samples and its 95% CI drops below 0.75%% of the mean.");
    println!("    Typical fast sharded caches converge in 15–20 iterations; slow");
    println!("    mutex-saturated caches often converge in fewer due to low variance.");

    println!();
    println!("  warmup_iterations   = 1");
    println!("    Full passes run before measurement begins. One pass is sufficient because");
    println!("    each run_bench call pre-populates the cache before its timed loop (so");
    println!("    warmup is not needed for cache fill), and the calibrated ~3 s iteration");
    println!("    length is long enough for branch predictor training and CPU Turbo Boost");
    println!("    to engage. A 500 ms sleep after warmup lets the CPU governor settle.");
    println!("    Three passes were needed historically when iterations lasted < 0.5 s.");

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
    println!("    Record a latency observation with probability 1/N per operation, using");
    println!("    Bernoulli sampling from the task's existing RNG. At N=10 (~10% rate),");
    println!("    a 4M-op run produces ~400K latency points — enough for accurate p50/p99.");
    println!("    Bernoulli sampling avoids phase-locking with periodic cache slow paths");
    println!("    (e.g. every-N-th insert triggers a background eviction pass) that");
    println!("    deterministic modulo sampling could systematically miss or always hit.");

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
    println!("    Before measurement, each cache executes one full pass using its calibrated");
    println!("    ops count (~3 s). Each run_bench call already pre-populates the cache");
    println!("    before its timed loop, so warmup is not needed for fill — it exists to");
    println!("    train branch predictors, warm instruction caches, and allow Turbo Boost");
    println!("    to engage. A single ~3 s pass is sufficient for all three goals.\n");

    println!("  Decoupled keyspace and ops volume");
    println!("    num_distinct_keys governs the Zipf distribution shape (and thus hit rate)");
    println!("    independently of num_keys_per_task (run length). Increasing run length");
    println!("    for more statistical power does not accidentally inflate the keyspace,");
    println!("    change the fill ratio, or alter which caches are under eviction pressure.\n");

    println!("  Per-cache ops calibration");
    println!("    Before warmup, each cache runs a 200 K-op/task calibration pass. The");
    println!("    measured throughput sets num_keys_per_task = clamp(3 s × throughput /");
    println!("    num_tasks, 500 K, 2 M), targeting ~3 s wall time per iteration.");
    println!("    A global-Mutex cache running 10× slower than a sharded cache would");
    println!("    otherwise take 10× longer per iteration (and ~10× longer overall) with");
    println!("    no statistical benefit — calibration eliminates that imbalance.\n");

    println!("  Adaptive early stopping");
    println!("    After each measurement pass, any cache with ≥ 15 samples whose 95% CI");
    println!("    is below 0.75%% of its mean throughput is removed from the active set.");
    println!("    Remaining caches are re-shuffled and iterated until all converge or");
    println!("    num_iterations is reached. The actual iteration count per cache is");
    println!("    shown in the 'n' column of the output table.\n");

    println!("  Bernoulli latency sampling");
    println!("    Latency is sampled with probability 1/latency_sample_every per operation,");
    println!("    using a Bernoulli draw from the task's existing StdRng. This avoids");
    println!("    phase-locking with periodic cache slow paths that deterministic modulo");
    println!("    sampling can systematically miss or always hit. Samples are collected in");
    println!("    per-task Vecs and aggregated after all tasks complete, with no shared");
    println!("    state in the hot path.\n");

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

    println!("  Per-iteration latency percentiles");
    println!("    p50 and p99 are computed per iteration (from each iteration's sampled");
    println!("    latencies), and the reported values are the median of those per-iteration");
    println!("    estimates. Pooling all samples before computing percentiles is incorrect:");
    println!("    a single noisy iteration inflates the aggregate tail and the result is");
    println!("    not representative of any actual run.\n");

    println!("  95%% confidence interval on hit rate");
    println!("    The ±hitci column reports the CI half-width in absolute percentage");
    println!("    points, not relative to the mean. A value of ±0.05 means the true");
    println!("    steady-state hit rate is within ±0.05 pp of the reported value at 95%%");
    println!("    confidence. Hit rate CI is typically very tight (< 0.1 pp) because");
    println!("    it is a count ratio over millions of operations.\n");

    println!("━━━  OUTPUT COLUMN REFERENCE  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━\n");

    println!("  ops/sec");
    println!("    Median throughput across all measurement iterations. Reported as total");
    println!("    operations (reads + writes) completed per wall-clock second. The median");
    println!("    is used instead of the mean to suppress single-iteration outliers caused");
    println!("    by thermal throttling or OS scheduling.\n");

    println!("  ±ci95");
    println!("    Half-width of the 95% confidence interval as a percentage of the mean.");
    println!("    Computed as t(0.975, n-1) × stddev / (√n × mean) × 100, where n is the");
    println!("    actual iteration count for this cache (see the 'n' column). Two caches");
    println!("    whose ±ci95 ranges do not overlap are distinguishable at the 95% level.");
    println!("    Below ±1% = very tight; above ±5% = treat with caution.\n");

    println!("  cv%");
    println!("    Coefficient of variation: stddev / mean × 100, computed over the per-");
    println!("    iteration throughput samples. Measures run-to-run stability.");
    println!("    cv% < 3%  — stable, trustworthy measurement.");
    println!("    cv% 3–10% — mild noise; interpret with care.");
    println!("    cv% > 10% — noisy run; marked with '!' in the table.\n");

    println!("  n");
    println!("    Actual number of measurement iterations run for this cache. With adaptive");
    println!("    early stopping, fast-converging caches may run fewer than num_iterations.");
    println!("    A small n with a tight ±ci95 means the cache converged quickly and");
    println!("    additional iterations would not meaningfully narrow the CI.\n");

    println!("  p50µs");
    println!("    Median of per-iteration p50 latencies in microseconds. Computed by");
    println!("    taking the 50th percentile of each iteration's sampled latencies");
    println!("    separately, then taking the median across all iterations. Reflects");
    println!("    the typical latency of a representative single run.\n");

    println!("  p99µs");
    println!("    Median of per-iteration p99 latencies in microseconds. Computed");
    println!("    per-iteration then summarised with the median — avoids the pooling");
    println!("    bias where one noisy iteration inflates the aggregate tail. High p99");
    println!("    often signals lock contention or an expensive background eviction pass.\n");

    println!("  tailµs");
    println!("    Tail latency amplification: p99µs − p50µs (both medians), in µs. Measures");
    println!("    how much worse the slowest operations are compared to the median.");
    println!("    A small tail (< 1 µs) indicates consistent cost; a large tail signals");
    println!("    occasional stalls from lock contention, eviction, or OS scheduling.\n");

    println!("  p99cv%");
    println!("    Coefficient of variation of per-iteration p99 latencies. Measures");
    println!("    tail latency stability across runs: low = consistent tail behaviour;");
    println!("    high = occasional latency spikes that may be invisible in the median.\n");

    println!("  wp99µs");
    println!("    Median of per-iteration write-only p99 latencies in microseconds. Computed");
    println!("    from write operations only, using the same per-iteration-then-median method");
    println!("    as p99µs. For mutex-backed caches (lrucache, schnellru, etc.), writes hold");
    println!("    an exclusive lock that blocks all concurrent readers; wp99µs isolates that");
    println!("    cost from the read-dominated p99. Shown as '--' if no write samples exist.\n");

    println!("  hit%");
    println!("    Cache hit rate — the fraction of read operations that found the requested");
    println!("    key in cache. Purely a function of the eviction policy and the workload's");
    println!("    access pattern; unaffected by concurrency or value size. Higher is better.\n");

    println!("  ±hitci");
    println!("    95%% confidence interval half-width for hit rate, in absolute percentage");
    println!("    points. E.g. '±0.05' means the true hit rate is within ±0.05 pp at 95%%");
    println!("    confidence. Typically < 0.1 pp due to the large sample size.\n");

    println!("  Latency measurement floor");
    println!("    Each sampled latency is bracketed by two TSC reads (Instant::now() +");
    println!("    elapsed()). On Linux via vDSO, each read costs ~10–20 ns, so the combined");
    println!("    overhead is ~20–40 ns. For the fastest caches (p50 ≈ 20–50 ns), this floor");
    println!("    inflates reported p50/p99 by a significant fraction. Treat latency numbers");
    println!("    as indicative of relative ordering rather than absolute wall-clock cost.");
    println!("    Throughput (ops/sec) is not affected by this floor.\n");

    println!("━━━  CLI FLAGS  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━\n");

    print_flag_table();
    println!();

    println!("  All flags accept both space-separated and = forms:");
    println!("    --zipf 1.2    --zipf=1.2\n");

    println!("  Available caches:");
    println!("    moka, minimoka, quick_cache, schnellru, stretto, lrucache, tinyufo,");
    println!("    foyer_cache, cached_lru, clru_cache, lrumem, sieve, two_queue\n");

    println!("  Usage:");
    println!("    cargo run --release                                    # run all caches");
    println!("    cargo run --release -- -c moka,quick_cache            # run a subset");
    println!("    cargo run --release -- --size 10000 --zipf 0.9         # custom config");
    println!("    cargo run --release -- --pattern uniform --ratio 0.5   # different workload");
    println!("    cargo run --release -- --info                          # print this reference\n");
}

/// Format a u64 with comma thousands-separators for human readability.
/// `26281650` → `"26,281,650"`
fn fmt_n(n: u64) -> String {
    let s = n.to_string();
    let mut result = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            result.push(',');
        }
        result.push(ch);
    }
    result.chars().rev().collect()
}

#[tokio::main]
async fn main() {
    if check_help_flag() {
        print_help();
        return;
    }
    if check_info_flag() {
        print_info();
        return;
    }

    let (config, filter) = match parse_args() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            eprintln!("run `cargo run --release -- --help` for usage");
            std::process::exit(2);
        }
    };
    if !filter.is_empty() {
        println!("filtering to: {}", {
            let mut names: Vec<&str> = filter.iter().map(String::as_str).collect();
            names.sort_unstable();
            names.join(", ")
        });
    }

    let cfg = Arc::new(config);
    println!("cache_size={} tasks={} keys={}x value={}KB r/w={:.0}/{:.0} n={} warmup={} pattern={:?} zipf={:.2} key_size={} cold-start={}",
             cfg.cache_size,
             cfg.num_tasks,
             cfg.num_distinct_keys / cfg.cache_size,
             cfg.value_size / 1024,
             cfg.read_write_ratio * 100.0,
             (1.0 - cfg.read_write_ratio) * 100.0,
             cfg.num_iterations,
             cfg.warmup_iterations,
             cfg.access_pattern,
             cfg.zipf_exponent,
             cfg.key_size,
             if cfg.cold_start { "yes" } else { "no" });

    // Verify access distribution once, deterministically, before any benchmark runs.
    // This avoids relying on non-deterministic HashMap iteration to pick the "first" cache.
    let total_keys = total_benchmark_keys(&cfg);
    let access_counts = collect_access_distribution(&cfg);
    let (top_20_pct, key_coverage) = verify_access_distribution(&access_counts, total_keys);
    let zipf_ok = (70.0..=99.0).contains(&top_20_pct) && key_coverage < 100.0;
    println!(
        "zipf: top-20% got {:.1}% of ops, {:.1}% key coverage  {}",
        top_20_pct,
        key_coverage,
        if zipf_ok {
            "OK"
        } else {
            "WARN: unexpected distribution"
        }
    );

    let bench_start = std::time::Instant::now();
    let all_results = run_benchmark_suite(cfg.clone(), &filter).await;

    // Calculate aggregated statistics for each cache
    let mut stats_map: Vec<(&str, AggregatedStats)> = all_results
        .iter()
        .map(|(name, results)| (*name, AggregatedStats::from_results(results)))
        .collect();

    // Sort by median throughput (descending). `total_cmp` instead of
    // `partial_cmp().unwrap()` so a NaN (which today cannot occur, but
    // `total_cmp` is one character longer and one defensive line shorter)
    // would simply sort to the end rather than panic the binary.
    stats_map.sort_by(|a, b| b.1.throughput_median.total_cmp(&a.1.throughput_median));

    // Print combined results table
    println!(
        "\n{BOLD}{:<12} {:>11} {:>6} {:>7} {:>4} {:>7} {:>7} {:>6} {:>7} {:>7} {:>7} {:>7}{RESET}",
        "cache",
        "ops/sec",
        "±ci95",
        "cv%",
        "n",
        "p50µs",
        "p99µs",
        "tailµs",
        "p99cv%",
        "wp99µs",
        "hit%",
        "±hitci",
        BOLD = bold(),
        RESET = reset(),
    );
    println!("{}", "─".repeat(99));

    for (name, stats) in &stats_map {
        let p50_us = stats.latency_p50_median / 1000.0;
        let p99_us = stats.latency_p99_median / 1000.0;
        let tail = p99_us - p50_us;
        let wp99_us = stats.write_p99_median / 1000.0;
        // Flag throughput cv% > 10 with '!' to make noisy runs obvious at a glance.
        let cv_str = if stats.throughput_cv > 10.0 {
            format!("{:.1}%!", stats.throughput_cv)
        } else {
            format!("{:.1}%", stats.throughput_cv)
        };
        // Hit rate CI in absolute percentage points (e.g. "±0.008" means ±0.008 pp).
        // Three decimal places avoids the misleading "±0.00" display when CI is very tight but nonzero.
        let hitci_str = format!("±{:.3}", stats.hit_rate_ci95_pp);
        // wp99µs: show "--" when no write samples exist (pure read-only run or write_new disabled)
        let wp99_str = if wp99_us > 0.0 {
            format!("{:.2}", wp99_us)
        } else {
            "--".to_string()
        };
        let ops_str = fmt_n(stats.throughput_median.round() as u64);
        println!("{:<12} {:>11} {:>5.1}% {:>7} {:>4} {:>7.2} {:>7.2} {:>6.2} {:>6.1}% {:>7} {:>6.1}% {:>7}",
                 name,
                 ops_str,
                 stats.throughput_ci95_pct,
                 cv_str,
                 stats.iterations,
                 p50_us, p99_us, tail,
                 stats.latency_p99_cv,
                 wp99_str,
                 stats.hit_rate_mean * 100.0,
                 hitci_str);
    }

    // Noisy-run footnote: only printed when at least one cache triggered the cv%>10% flag.
    if stats_map.iter().any(|(_, s)| s.throughput_cv > 10.0) {
        println!("  (!) cv% > 10%: throughput is noisy — consider rerunning on a quieter system");
    }

    println!(
        "{DIM}  legend: ops/sec=throughput  ±ci95=95% CI  cv%=variability  tailµs=p99−p50  wp99µs=write p99  ±hitci=hit-rate CI{RESET}",
        DIM = dim(),
        RESET = reset(),
    );

    // Overall winners. `total_cmp` everywhere so a NaN (which today cannot
    // occur, but defensive-cmp is cheap) cannot panic the summary line.
    let (best_throughput, best_throughput_stats) = &stats_map[0];
    let best_latency = stats_map
        .iter()
        .min_by(|a, b| a.1.latency_p99_median.total_cmp(&b.1.latency_p99_median))
        .unwrap();
    let best_consistency = stats_map
        .iter()
        .min_by(|a, b| {
            let a_amp = a.1.latency_p99_median - a.1.latency_p50_median;
            let b_amp = b.1.latency_p99_median - b.1.latency_p50_median;
            a_amp.total_cmp(&b_amp)
        })
        .unwrap();

    let best_tp_str = fmt_n(best_throughput_stats.throughput_median.round() as u64);
    let best_p99_us = best_latency.1.latency_p99_median / 1000.0;
    let best_tail_us =
        (best_consistency.1.latency_p99_median - best_consistency.1.latency_p50_median) / 1000.0;
    // Highlight winner names in bold green when comparing multiple caches.
    let multi = stats_map.len() > 1;
    let w = |s: &str| -> String {
        if multi {
            format!("{}{}{}{}", bold(), green(), s, reset())
        } else {
            s.to_string()
        }
    };
    println!(
        "\nthroughput: {} ({} ops/s)  p99-latency: {} ({:.2} µs)  consistency: {} (tail {:.2} µs)",
        w(best_throughput),
        best_tp_str,
        w(best_latency.0),
        best_p99_us,
        w(best_consistency.0),
        best_tail_us
    );

    let elapsed = bench_start.elapsed();
    println!("total time: {:.1}s", elapsed.as_secs_f64());
}
