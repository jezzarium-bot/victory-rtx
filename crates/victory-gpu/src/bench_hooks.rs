//! Stable benchmark entrypoints invoked by `examples/cpu_bench.rs`.

use crate::draw::cache::{BindCache, IaCache, ViewKind, dedup_stats, reset_dedup_stats};
use windows::Win32::Graphics::Direct3D12::{D3D12_INDEX_BUFFER_VIEW, D3D12_VERTEX_BUFFER_VIEW};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT;

/// Benchmarks the 64-shard dirty journal under `threads` concurrent workers.
/// Returns `(mops_per_sec, lock_free_hits, lock_fallbacks)`.
pub fn dirty_journal(threads: usize, iters_per_thread: usize) -> (f64, u64, u64) {
    crate::dirty::journal::bench_journal_threads(threads, iters_per_thread)
}

/// Benchmarks `CommandRecorderPool` multi-threaded D3D12 recording + execution + reclaim.
/// Returns `(elapsed_ms, lists_per_sec, created, reused, reclaimed)`.
pub fn recorder_pool(threads: usize, rounds: usize, lists_per_thread: usize) -> Option<(f64, f64, u64, u64, u64)> {
    let (ms, lps, stats) =
        crate::host::recorder_pool::bench_parallel_recording(threads, rounds, lists_per_thread)?;
    Some((ms, lps, stats.created, stats.reused, stats.reclaimed))
}

/// Benchmarks `DynamicSlotPool` (`u64` bitset) allocation + release in ns/op.
pub fn dynamic_slot_pool(len: usize, run_len: usize, iters: usize) -> f64 {
    crate::descriptor::bench_dynamic_slot_pool(len, run_len, iters)
}

/// Benchmarks `BindCache` + `IaCache` over `draws` simulated draws (representative
/// GTA6 batch repetition: state changes every ~8 draws).
/// Returns `(ns_per_draw, skipped, emitted, dedup_pct)`.
pub fn draw_dedup(draws: usize) -> (f64, u64, u64, f64) {
    reset_dedup_stats();
    let mut cache = BindCache::default();
    let mut ia = IaCache::default();
    let consts = [1u32, 2, 3, 4, 5, 6, 7, 8];
    let started = std::time::Instant::now();
    for i in 0..draws {
        let group = (i / 8) as u64;
        let vb = D3D12_VERTEX_BUFFER_VIEW {
            BufferLocation: 0x1_0000_0000 + (group & 0xf) * 4096,
            SizeInBytes: 65536,
            StrideInBytes: 32,
        };
        let ib = D3D12_INDEX_BUFFER_VIEW {
            BufferLocation: 0x2_0000_0000 + (group & 0x7) * 4096,
            SizeInBytes: 32768,
            Format: DXGI_FORMAT_R32_UINT,
        };
        std::hint::black_box(ia.should_set_vbs(std::slice::from_ref(&vb)));
        std::hint::black_box(ia.should_set_ib(&ib));
        std::hint::black_box(cache.should_set_constants(0, &consts));
        std::hint::black_box(cache.should_set_view(1, ViewKind::Srv, 0x3_0000_0000 + (group & 0xf) * 256));
        std::hint::black_box(cache.should_set_view(2, ViewKind::Table, 0x4_0000_0000 + (i as u64 / 4) * 64));
    }
    let ns = started.elapsed().as_nanos() as f64 / draws.max(1) as f64;
    let (skipped, emitted) = dedup_stats();
    let total = (skipped + emitted).max(1) as f64;
    (ns, skipped, emitted, skipped as f64 * 100.0 / total)
}
