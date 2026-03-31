use crate::caches::{total_benchmark_keys, BenchConfig, BenchResults, KeyGenerator};
use rand::{RngExt, SeedableRng};
use std::sync::Arc;
use std::time::Instant;
use stretto::{Cache, CacheBuilder};

pub async fn run_bench(
    cfg: Arc<BenchConfig>,
    value_pool: Arc<Vec<Arc<String>>>,
    key_pool: Arc<Vec<String>>,
) -> BenchResults {
    let cache: Cache<String, Arc<String>> =
        CacheBuilder::new(cfg.cache_size * 10, cfg.cache_size as i64)
            .set_ignore_internal_cost(true)
            .set_buffer_size(cfg.num_tasks * 1024 * 4)
            .finalize()
            .unwrap();
    let total_keys = total_benchmark_keys(&cfg);

    // Stretto requires a 3-phase warmup because its TinyLFU frequency sketch is
    // updated only from reads, never from inserts. An insert-only warmup leaves all
    // keys at frequency 0, causing random admission behaviour (~45% hit rate).
    // Phase 1: fill store via batched inserts.
    // Phase 2: read pass to populate TinyLFU frequency counts.
    // Phase 3: re-insert pass so TinyLFU-informed admission evicts cold keys.

    if !cfg.cold_start {
        // PHASE 1
        {
            const BATCH: usize = 8_000;
            let warmup_key_gen =
                KeyGenerator::new(cfg.access_pattern, total_keys, cfg.zipf_exponent);
            let mut rng = rand::rngs::StdRng::seed_from_u64(cfg.rng_seed);
            let mut i = 0;
            while i < total_keys {
                let end = (i + BATCH).min(total_keys);
                for j in i..end {
                    let key_idx = warmup_key_gen.next_key(j, &mut rng);
                    let value = value_pool[key_idx % value_pool.len()].clone();
                    cache.insert(key_pool[key_idx].clone(), value, 1);
                }
                cache.wait().unwrap();
                i = end;
            }
        }

        // PHASE 2: read pass to push frequency counts into the TinyLFU sketch.
        {
            let read_key_gen = KeyGenerator::new(cfg.access_pattern, total_keys, cfg.zipf_exponent);
            let mut rng = rand::rngs::StdRng::seed_from_u64(cfg.rng_seed + 1);
            for j in 0..total_keys {
                let key_idx = read_key_gen.next_key(j, &mut rng);
                std::hint::black_box(cache.get(&key_pool[key_idx]));
            }
            // Wait for the PolicyProcessor OS thread to drain its channel.
            // tokio::time::sleep yields the task instead of blocking a worker thread.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        // PHASE 3: re-insert with TinyLFU-informed admission.
        {
            const BATCH: usize = 8_000;
            let warmup_key_gen2 =
                KeyGenerator::new(cfg.access_pattern, total_keys, cfg.zipf_exponent);
            let mut rng = rand::rngs::StdRng::seed_from_u64(cfg.rng_seed + 2);
            let mut i = 0;
            while i < total_keys {
                let end = (i + BATCH).min(total_keys);
                for j in i..end {
                    let key_idx = warmup_key_gen2.next_key(j, &mut rng);
                    let value = value_pool[key_idx % value_pool.len()].clone();
                    cache.insert(key_pool[key_idx].clone(), value, 1);
                }
                cache.wait().unwrap();
                i = end;
            }
        }
    }

    let key_gen = Arc::new(KeyGenerator::new(
        cfg.access_pattern,
        total_keys,
        cfg.zipf_exponent,
    ));
    let barrier = Arc::new(std::sync::Barrier::new(cfg.num_tasks));

    let tasks: Vec<_> = (0..cfg.num_tasks)
        .map(|i| {
            let my_cache = cache.clone();
            let value_pool = value_pool.clone();
            let key_pool = key_pool.clone();
            let key_gen = key_gen.clone();
            let seq_start = i * cfg.num_keys_per_task;
            let seq_end = (i + 1) * cfg.num_keys_per_task;
            let cfg = cfg.clone();
            let barrier = barrier.clone();

            tokio::task::spawn_blocking(move || {
                let mut local_latencies =
                    Vec::with_capacity(cfg.num_keys_per_task / cfg.latency_sample_every + 64);
                let mut local_write_latencies =
                    Vec::with_capacity(cfg.num_keys_per_task / cfg.latency_sample_every / 5 + 64);
                let mut local_reads = 0usize;
                let mut local_hits = 0usize;
                let mut fresh_write_count = 0usize;
                let mut rng = rand::rngs::StdRng::seed_from_u64(cfg.rng_seed + i as u64 + 1);

                barrier.wait();
                let task_start = Instant::now();

                for seq_key in seq_start..seq_end {
                    let key_idx = key_gen.next_key(seq_key, &mut rng);
                    let k = &key_pool[key_idx];

                    let is_read = rng.random_bool(cfg.read_write_ratio);
                    let should_measure = rng.random_bool(1.0 / cfg.latency_sample_every as f64);

                    if is_read {
                        local_reads += 1;
                        let op_start = if should_measure {
                            Some(Instant::now())
                        } else {
                            None
                        };
                        let hit = my_cache.get(k);
                        if let Some(t) = op_start {
                            local_latencies.push(t.elapsed().as_nanos() as u64);
                        }
                        if let Some(entry) = hit {
                            local_hits += 1;
                            let checksum: u32 = entry
                                .value()
                                .as_bytes()
                                .iter()
                                .step_by(256)
                                .map(|&b| b as u32)
                                .sum();
                            std::hint::black_box(checksum);
                        }
                    } else {
                        let write_key_idx = if cfg.write_new_key_fraction > 0.0
                            && rng.random_bool(cfg.write_new_key_fraction)
                        {
                            let idx = total_keys + ((seq_start + fresh_write_count) % total_keys);
                            fresh_write_count += 1;
                            idx
                        } else {
                            key_idx
                        };
                        let k_write = &key_pool[write_key_idx];
                        let value = value_pool[write_key_idx % value_pool.len()].clone();
                        let op_start = if should_measure {
                            Some(Instant::now())
                        } else {
                            None
                        };
                        my_cache.insert(k_write.clone(), value, 1);
                        if let Some(t) = op_start {
                            let ns = t.elapsed().as_nanos() as u64;
                            local_latencies.push(ns);
                            local_write_latencies.push(ns);
                        }
                    }
                }

                (
                    local_latencies,
                    local_write_latencies,
                    local_reads,
                    local_hits,
                    task_start.elapsed(),
                )
            })
        })
        .collect();

    let mut all_latencies = Vec::new();
    let mut all_write_latencies = Vec::new();
    let mut total_reads = 0usize;
    let mut total_hits = 0usize;
    let mut max_duration = std::time::Duration::ZERO;
    for handle in tasks {
        let (lat, wlat, reads, hits, duration) = handle.await.unwrap();
        all_latencies.extend(lat);
        all_write_latencies.extend(wlat);
        total_reads += reads;
        total_hits += hits;
        max_duration = max_duration.max(duration);
    }

    let total_ops = cfg.num_tasks * cfg.num_keys_per_task;
    let throughput = total_ops as f64 / max_duration.as_secs_f64();
    let hit_rate = if total_reads > 0 {
        total_hits as f64 / total_reads as f64
    } else {
        0.0
    };

    BenchResults {
        throughput,
        hit_rate,
        total_ops,
        total_reads,
        total_hits,
        latencies_ns: all_latencies,
        write_latencies_ns: all_write_latencies,
    }
}
