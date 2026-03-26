#!/bin/bash
# Quick test to verify memcached warmup works

# Temporarily modify config for quick test
cat > /tmp/test_config.rs << 'EOF'
    let config = BenchConfig {
        cache_size: 100,  // Small for quick test
        num_tasks: 4,
        num_keys_per_task: 50,
        read_write_ratio: 0.8,
        value_size: 1024,
        num_iterations: 1,
        warmup_iterations: 1,
    };
EOF

echo "This would test memcached with small config"
echo "Current config has cache_size: 100,000 which will take ~10 minutes for memcached warmup"
echo "Each warmup iteration needs to write 100K * 5KB = 500MB over network"
