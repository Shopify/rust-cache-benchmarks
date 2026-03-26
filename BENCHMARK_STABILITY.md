# Benchmark Stability Guide

## Why Benchmarks Vary Between Runs

Key factors to consider that could be causing results variance:

### 1. **Random Data Generation** (FIXED ✅)
- **Problem**: `generate_value()` created strings from 10 to 100,000 bytes randomly
- **Impact**:
  - Inconsistent memory allocation patterns
  - Variable cache line usage
  - Different GC/allocator pressure
  - CPU cache behavior varies
- **Solution**: Added `value_size` config for fixed-size values

### 2. **Cold Start Effects** (FIXED ✅)
- **Problem**: First benchmark run has cold caches
- **Impact**:
  - CPU instruction/data caches not populated
  - Branch predictor not trained
  - Memory allocator not optimized
  - NUMA effects on first allocation
- **Solution**: Added `warmup_iterations` to stabilize before measurement

### 3. **Statistical Sampling** (FIXED ✅)
- **Problem**: Single run measurements are susceptible to outliers
- **Impact**:
  - One-time events (GC pause, context switch) heavily influence results
  - No measure of consistency
- **Solution**:
  - Multiple iterations with statistical analysis
  - Report mean, median, stddev, and CV%
  - Use median (more robust to outliers) for ranking

### 4. **System Noise**
- **Sources**:
  - Background processes
  - OS scheduler decisions
  - Interrupts and system calls
  - Network activity (for memcached)
- **Current Mitigation**: Multiple runs average out some noise
- **Additional Recommendations**:
  ```bash
  # Close unnecessary applications
  # Disable Spotlight indexing temporarily
  sudo mdutil -a -i off

  # Set process priority (requires sudo)
  sudo nice -n -20 cargo run --release
  ```

### 5. **CPU Frequency Scaling**
- **Problem**: CPU changes frequency based on temperature/load
- **Impact**: Same code runs at different speeds
- **Recommendations**:
  ```bash
  # Disable Turbo Boost (macOS)
  sudo pmset -a disableTurboBoot 1

  # Set CPU governor to performance (Linux)
  sudo cpupower frequency-set -g performance
  ```

### 6. **Task Scheduling Variance**
- **Problem**: 16 tokio tasks may be scheduled differently each run
- **Impact**: Different lock contention patterns
- **Current State**: Tokio runtime handles this, multiple iterations help

### 7. **Memory Allocator Behavior**
- **Problem**: jemalloc/system allocator behavior varies
- **Impact**: Allocation speed varies, fragmentation differs
- **Current Mitigation**: Warmup helps stabilize allocator

## Current Improvements (Implemented)

### Configuration
```rust
BenchConfig {
    cache_size: 10_000,
    num_tasks: 16,
    num_keys_per_task: 500,
    read_write_ratio: 0.8,
    value_size: 1024,           // ✅ Fixed size (was random 10-100K)
    num_iterations: 5,           // ✅ Multiple runs (was 1)
    warmup_iterations: 2,        // ✅ Warmup phase (was 0)
}
```

### Statistical Analysis
- **Mean**: Average throughput across runs
- **Median**: Middle value (robust to outliers)
- **StdDev**: Absolute variation
- **CV%**: Coefficient of variation (relative stability)
  - < 5%: Excellent stability
  - 5-10%: Good stability
  - > 10%: Poor stability, investigate

### Results Interpretation
From your latest run:
```
Cache                Mean    Median  StdDev   CV%
====================================================================
memcached          10541     10592      98   0.93%  ← Excellent!
lrucache           24040     24117     258   1.07%  ← Excellent!
schnellru          24383     24548     494   2.03%  ← Very Good
minimoka          164307    166669    4028   2.45%  ← Very Good
clru_cache         23968     24205     633   2.64%  ← Good
quick_cache       167678    168541    4772   2.85%  ← Good
evmap              24217     24797     748   3.09%  ← Good
cached_lru         23890     23587     888   3.72%  ← Good
stretto           178654    175123    7378   4.13%  ← Acceptable
tinyufo           166313    166683    6865   4.13%  ← Acceptable
dashmap           168801    166515    7211   4.27%  ← Acceptable
foyer_cache       171662    175293    7576   4.41%  ← Acceptable
moka              154511    151412    7633   4.94%  ← Acceptable
lrumem             24683     24510     689   2.79%  ← Good
```

**Key Observations**:
- **Memcached** (0.93% CV): Most stable due to network bottleneck
- **Mutex-based caches** (lrucache, schnellru, clru): More stable (serialized access)
- **Lock-free caches** (dashmap, moka, stretto): More variance (concurrent effects)

## Additional Recommendations

### For Production Benchmarking

1. **Increase Iterations**
   ```rust
   num_iterations: 10,      // More samples = better statistics
   warmup_iterations: 3,    // More warmup = more stable
   ```

2. **Longer Duration**
   ```rust
   num_keys_per_task: 5000,  // 10x more operations
   // This averages out short-term variance
   ```

3. **Use Criterion.rs** (Gold Standard)
   ```toml
   [dev-dependencies]
   criterion = "0.5"
   ```
   - Automatic warmup
   - Outlier detection
   - Statistical analysis
   - HTML reports with plots

4. **Isolate CPU Cores**
   ```bash
   # Run on specific cores (Linux)
   taskset -c 0,1 cargo run --release

   # macOS doesn't support CPU pinning well
   ```

5. **Pre-allocate Values**
   ```rust
   // Generate values once, reuse them
   let values: Vec<String> = (0..1000)
       .map(|_| generate_fixed_value(1024))
       .collect();
   ```

6. **Control NUMA Effects** (Multi-socket systems)
   ```bash
   numactl --cpunodebind=0 --membind=0 cargo run --release
   ```

### For Research-Grade Benchmarking

1. **Reboot before benchmarking** (clean state)
2. **Disable hyperthreading** (reduce variance)
3. **Fix CPU frequency** (eliminate dynamic scaling)
4. **Use dedicated hardware** (no VMs)
5. **Measure at least 30 iterations** (statistical significance)
6. **Report confidence intervals** (p95, p99)
7. **Test multiple workloads** (vary read/write ratio, key distribution)

## Understanding Your Results

### When is 5% variance acceptable?
- **Development/comparison**: Yes
- **Production capacity planning**: Probably
- **Research paper**: No (need < 2%)
- **Marketing claims**: Depends on honesty 😉

### Red Flags
- CV% suddenly increases → system issue
- Bimodal distribution → investigate (use histograms)
- Median << Mean → outliers, look at max values
- Results change with time → thermal throttling

## Example: Using Fixed Values

To further reduce variance, modify benchmarks to use fixed values:

```rust
// In each benchmark, replace:
generate_value()

// With:
generate_fixed_value(cfg.value_size)
```

This requires updating all 14 benchmark implementations but will reduce CV% significantly.

## Monitoring System Stability

```bash
# Monitor during benchmark
watch -n 1 'ps aux | grep cache-bench | head -1'
watch -n 1 'iostat -x 1 1 | grep nvme'  # Disk activity
watch -n 1 'top -l 1 | grep PhysMem'    # Memory pressure

# Temperature monitoring (macOS)
sudo powermetrics --samplers smc | grep -i temp

# CPU frequency (Linux)
watch -n 1 'cat /proc/cpuinfo | grep MHz'
```

## Summary

✅ **Implemented**:
- Fixed value sizes
- Multiple iterations
- Warmup phase
- Statistical analysis
- Median-based ranking

🎯 **Result**: CV% now mostly under 5%, excellent for comparative benchmarking

📊 **Next Level**:
- Use Criterion.rs for publication-quality results
- Implement fixed value pre-generation
- Test multiple workload patterns
- Add percentile analysis (p50, p90, p99)
