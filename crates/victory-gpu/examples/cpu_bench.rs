//! Phase 3 CPU Submission & Contention Microbenchmark on RTX 5070 Ti + i5-12600KF:
//! 1. 64-shard Dirty-Page Journal (`nothing_new_in` + disjoint writes) across 1/4/8 threads
//! 2. `CommandRecorderPool` parallel D3D12 recording + GPU submit/fence reclaim across 1/2/4/6 threads
//! 3. `DynamicSlotPool` (`u64` bitset) across 393,216 NVIDIA dynamic slots (1, 16, 64 slots)
//! 4. `BindCache` + `IaCache` per-draw root & IA deduplication throughput
//!
//!     cargo run --release -p victory-gpu --example cpu_bench

use victory_gpu::bench_hooks;

fn main() {
    println!("=== victory-rtx Phase 3 CPU Bottleneck & Contention Benchmark ===\n");

    println!("[1] 64-Shard Dirty-Page Journal (disjoint 4 MiB buckets + lock-free clean fast path)");
    for threads in [1usize, 4, 8] {
        let iters = 50_000;
        let (mops, hits, misses) = bench_hooks::dirty_journal(threads, iters);
        let pct = hits as f64 * 100.0 / (hits + misses).max(1) as f64;
        println!(
            "  threads={threads}: throughput={mops:6.2} Mops/s | fast_hits={hits} fast_misses={misses} ({pct:.1}% lock-free)"
        );
    }

    println!("\n[2] CommandRecorderPool (live RTX 5070 Ti parallel D3D12 record + ExecuteCommandLists + fence reclaim)");
    for threads in [1usize, 2, 4, 6] {
        let rounds = 25;
        let per_thread = 4;
        match bench_hooks::recorder_pool(threads, rounds, per_thread) {
            Some((ms, lps, created, reused, reclaimed)) => {
                let reuse_pct = reused as f64 * 100.0 / (created + reused).max(1) as f64;
                println!(
                    "  threads={threads} (lists={}): {ms:6.2} ms | {lps:8.0} lists/s | created={created} reused={reused} reclaimed={reclaimed} ({reuse_pct:.1}% reused)",
                    threads * rounds * per_thread
                );
            }
            None => {
                println!("  threads={threads}: skipped (no D3D12 device)");
                break;
            }
        }
    }

    println!("\n[3] DynamicSlotPool (u64 bitset over 393,216 NVIDIA dynamic descriptor slots, 50,000 ops each)");
    for run_len in [1usize, 16, 64] {
        let ns = bench_hooks::dynamic_slot_pool(393_216, run_len, 50_000);
        println!("  table_slots={run_len:2}: {ns:6.1} ns/alloc+release");
    }

    println!("\n[4] BindCache + IaCache Per-Draw Root/IA Deduplication (50,000 draws, 8-draw state reuse batches)");
    let (ns, skipped, emitted, pct) = bench_hooks::draw_dedup(50_000);
    println!(
        "  50,000 draws: {ns:5.1} ns/draw | skipped={skipped} emitted={emitted} ({pct:.1}% D3D12 binds elided)"
    );
}
