//! Placement tier policy, access-pattern profiling, and migration hysteresis
//! for the 3-tier Hybrid Windows UMA design (Phase 2).
//!
//! Classifies GPU buffer allocations into:
//! - [`PlacementTier::DirectL0`]: `OpenExistingHeapFromAddress` / section mapping
//!   over system-memory allocations (zero copy on PC, buffer resources only).
//! - [`PlacementTier::RebarRing`]: ReBAR `D3D12_HEAP_TYPE_GPU_UPLOAD` CPU-write-only
//!   ring buffer (~10.6 GB/s CPU write, zero staging copy, no GPU readback).
//! - [`PlacementTier::VramShadow`]: `D3D12_HEAP_TYPE_DEFAULT` VRAM shadow copy
//!   with write-watch/guard-page dirty tracking and COPY-queue upload.

use std::sync::atomic::{AtomicU64, Ordering};

/// Resident storage tier for a title buffer or upload slice on Windows + NVIDIA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum PlacementTier {
    /// Host GPU reads/writes title physical pages directly over PCIe/L0.
    DirectL0,
    /// Write-combined CPU-visible VRAM ring (`D3D12_HEAP_TYPE_GPU_UPLOAD`).
    RebarRing,
    /// Discrete VRAM (`D3D12_HEAP_TYPE_DEFAULT`) with dirty-page shadow refresh.
    VramShadow,
}

/// Hardware capabilities queried once per host device for tier placement decisions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct TierCaps {
    pub rebar_available: bool,
    pub direct_l0_available: bool,
}

/// Observed CPU/GPU access profile used by [`PlacementTier::select`] and
/// [`PlacementTier::recommend_migration`].
#[derive(Debug, Clone, Copy, Default)]
#[allow(dead_code)]
pub(crate) struct AccessStats {
    pub cpu_writes: u64,
    pub gpu_reads: u64,
    pub gpu_writes: u64,
    pub size_bytes: u64,
    pub alias_count: u32,
    pub write_combined: bool,
    pub pinned_host_visible: bool,
}

/// Per-buffer lock-free access counter feeding hysteresis migration decisions.
#[derive(Debug, Default)]
#[allow(dead_code)]
pub(crate) struct AccessTracker {
    cpu_writes: AtomicU64,
    gpu_reads: AtomicU64,
    gpu_writes: AtomicU64,
}

#[allow(dead_code)]
impl AccessTracker {
    pub(crate) const fn new() -> Self {
        Self {
            cpu_writes: AtomicU64::new(0),
            gpu_reads: AtomicU64::new(0),
            gpu_writes: AtomicU64::new(0),
        }
    }

    #[inline]
    pub(crate) fn record_cpu_write(&self) {
        self.cpu_writes.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn record_gpu_read(&self) {
        self.gpu_reads.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn record_gpu_write(&self) {
        self.gpu_writes.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn snapshot(
        &self,
        size_bytes: u64,
        alias_count: u32,
        write_combined: bool,
        pinned_host_visible: bool,
    ) -> AccessStats {
        AccessStats {
            cpu_writes: self.cpu_writes.load(Ordering::Relaxed),
            gpu_reads: self.gpu_reads.load(Ordering::Relaxed),
            gpu_writes: self.gpu_writes.load(Ordering::Relaxed),
            size_bytes,
            alias_count,
            write_combined,
            pinned_host_visible,
        }
    }
}

#[allow(dead_code)]
pub(crate) const REBAR_MAX_SLICE_BYTES: u64 = 16 << 20;

impl PlacementTier {
    /// Chooses the lowest-overhead storage tier permitted by access semantics
    /// and adapter capabilities.
    #[allow(dead_code)]
    pub(crate) fn select(
        stats: &AccessStats,
        rebar_available: bool,
        direct_l0_available: bool,
    ) -> Self {
        if stats.pinned_host_visible && direct_l0_available {
            return Self::DirectL0;
        }
        // Shader UAV writes or multi-view aliasing require dedicated VRAM shadows
        // so readbacks and GPU coherence do not pay 2,500 ns uncached PCIe reads.
        if stats.gpu_writes > 0 || stats.alias_count > 1 {
            return Self::VramShadow;
        }
        // Small or streaming CPU->GPU write-mostly buffers fit directly in the
        // ReBAR heap without staging/copy-queue overhead.
        if rebar_available
            && (stats.write_combined || stats.cpu_writes >= stats.gpu_reads)
            && stats.size_bytes <= REBAR_MAX_SLICE_BYTES
        {
            return Self::RebarRing;
        }
        if direct_l0_available && stats.cpu_writes > 0 && stats.gpu_reads <= 1 {
            return Self::DirectL0;
        }
        Self::VramShadow
    }

    /// Recommends whether an existing buffer on `current` should migrate to a
    /// different tier, applying asymmetric thresholds (hysteresis) to prevent
    /// ping-pong oscillation.
    #[allow(dead_code)]
    pub(crate) fn recommend_migration(
        stats: &AccessStats,
        current: Self,
        caps: TierCaps,
    ) -> Option<Self> {
        match current {
            Self::DirectL0 | Self::RebarRing => {
                if stats.gpu_writes > 0
                    || stats.alias_count > 1
                    || (stats.gpu_reads >= 8
                        && stats.gpu_reads >= stats.cpu_writes.saturating_mul(4))
                {
                    Some(Self::VramShadow)
                } else {
                    None
                }
            }
            Self::VramShadow => {
                if caps.rebar_available
                    && stats.write_combined
                    && stats.gpu_writes == 0
                    && stats.alias_count <= 1
                    && stats.size_bytes <= REBAR_MAX_SLICE_BYTES
                    && stats.cpu_writes >= 4
                    && stats.cpu_writes >= stats.gpu_reads.saturating_mul(2)
                {
                    Some(Self::RebarRing)
                } else {
                    None
                }
            }
        }
    }
}

/// Process-wide counters tracking 3-tier Hybrid UMA placements, ReBAR scratch
/// allocations, fallbacks, and migrations.
pub(crate) struct TierMetrics {
    pub l0_count: AtomicU64,
    pub l0_bytes: AtomicU64,
    pub rebar_count: AtomicU64,
    pub rebar_bytes: AtomicU64,
    pub rebar_scratch_count: AtomicU64,
    pub rebar_scratch_bytes: AtomicU64,
    pub vram_count: AtomicU64,
    pub vram_bytes: AtomicU64,
    pub rebar_fallbacks: AtomicU64,
    pub migrations: AtomicU64,
}

impl TierMetrics {
    const fn new() -> Self {
        Self {
            l0_count: AtomicU64::new(0),
            l0_bytes: AtomicU64::new(0),
            rebar_count: AtomicU64::new(0),
            rebar_bytes: AtomicU64::new(0),
            rebar_scratch_count: AtomicU64::new(0),
            rebar_scratch_bytes: AtomicU64::new(0),
            vram_count: AtomicU64::new(0),
            vram_bytes: AtomicU64::new(0),
            rebar_fallbacks: AtomicU64::new(0),
            migrations: AtomicU64::new(0),
        }
    }

    pub(crate) fn note_placement(&self, tier: PlacementTier, bytes: u64) {
        match tier {
            PlacementTier::DirectL0 => {
                self.l0_count.fetch_add(1, Ordering::Relaxed);
                self.l0_bytes.fetch_add(bytes, Ordering::Relaxed);
            }
            PlacementTier::RebarRing => {
                self.rebar_count.fetch_add(1, Ordering::Relaxed);
                self.rebar_bytes.fetch_add(bytes, Ordering::Relaxed);
            }
            PlacementTier::VramShadow => {
                self.vram_count.fetch_add(1, Ordering::Relaxed);
                self.vram_bytes.fetch_add(bytes, Ordering::Relaxed);
            }
        }
    }

    #[allow(dead_code)]
    pub(crate) fn note_rebar_scratch(&self, bytes: u64) {
        self.rebar_scratch_count.fetch_add(1, Ordering::Relaxed);
        self.rebar_scratch_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    #[allow(dead_code)]
    pub(crate) fn note_rebar_fallback(&self) {
        self.rebar_fallbacks.fetch_add(1, Ordering::Relaxed);
    }

    #[allow(dead_code)]
    pub(crate) fn note_migration(&self, _from: PlacementTier, _to: PlacementTier) {
        self.migrations.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn format_summary(&self) -> String {
        let mib = |b: u64| b as f64 / (1 << 20) as f64;
        format!(
            "tiers: L0 {} ({:.1} MiB), ReBAR {} ({:.1} MiB) + scratch {} ({:.1} MiB), VRAM {} ({:.1} MiB), fallbacks {}, migrations {}",
            self.l0_count.load(Ordering::Relaxed),
            mib(self.l0_bytes.load(Ordering::Relaxed)),
            self.rebar_count.load(Ordering::Relaxed),
            mib(self.rebar_bytes.load(Ordering::Relaxed)),
            self.rebar_scratch_count.load(Ordering::Relaxed),
            mib(self.rebar_scratch_bytes.load(Ordering::Relaxed)),
            self.vram_count.load(Ordering::Relaxed),
            mib(self.vram_bytes.load(Ordering::Relaxed)),
            self.rebar_fallbacks.load(Ordering::Relaxed),
            self.migrations.load(Ordering::Relaxed),
        )
    }
}

#[allow(dead_code)]
static METRICS: TierMetrics = TierMetrics::new();

#[allow(dead_code)]
pub(crate) fn note_placement(tier: PlacementTier, bytes: u64) {
    METRICS.note_placement(tier, bytes);
}

#[allow(dead_code)]
pub(crate) fn note_rebar_scratch(bytes: u64) {
    METRICS.note_rebar_scratch(bytes);
}

#[allow(dead_code)]
pub(crate) fn note_rebar_fallback() {
    METRICS.note_rebar_fallback();
}

#[allow(dead_code)]
pub(crate) fn note_migration(from: PlacementTier, to: PlacementTier) {
    METRICS.note_migration(from, to);
}

#[allow(dead_code)]
pub(crate) fn summary() -> String {
    METRICS.format_summary()
}

/// Returns cumulative `(l0_bytes, rebar_bytes, vram_bytes)` placed across the 3 tiers.
#[allow(dead_code)]
pub(crate) fn tier_bytes() -> (u64, u64, u64) {
    (
        METRICS.l0_bytes.load(Ordering::Relaxed),
        METRICS.rebar_bytes.load(Ordering::Relaxed),
        METRICS.vram_bytes.load(Ordering::Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_written_buffers_stay_in_vram_shadow() {
        let stats = AccessStats {
            cpu_writes: 10,
            gpu_reads: 10,
            gpu_writes: 1,
            size_bytes: 256 << 10,
            alias_count: 1,
            write_combined: false,
            pinned_host_visible: false,
        };
        assert_eq!(PlacementTier::select(&stats, true, true), PlacementTier::VramShadow);
    }

    #[test]
    fn streaming_cpu_write_prefers_rebar_when_available() {
        let stats = AccessStats {
            cpu_writes: 8,
            gpu_reads: 4,
            gpu_writes: 0,
            size_bytes: 512 << 10,
            alias_count: 1,
            write_combined: true,
            pinned_host_visible: false,
        };
        assert_eq!(PlacementTier::select(&stats, true, true), PlacementTier::RebarRing);
        assert_eq!(PlacementTier::select(&stats, false, true), PlacementTier::VramShadow);
    }

    #[test]
    fn pinned_host_visible_uses_direct_l0_when_supported() {
        let stats = AccessStats {
            pinned_host_visible: true,
            gpu_writes: 2,
            size_bytes: 64 << 20,
            ..Default::default()
        };
        assert_eq!(PlacementTier::select(&stats, true, true), PlacementTier::DirectL0);
        assert_eq!(PlacementTier::select(&stats, true, false), PlacementTier::VramShadow);
    }

    #[test]
    fn aliased_views_fall_back_to_vram_shadow() {
        let stats = AccessStats {
            cpu_writes: 12,
            gpu_reads: 4,
            gpu_writes: 0,
            size_bytes: 1 << 20,
            alias_count: 2,
            write_combined: true,
            pinned_host_visible: false,
        };
        assert_eq!(PlacementTier::select(&stats, true, true), PlacementTier::VramShadow);
    }

    #[test]
    fn oversized_read_mostly_buffer_uses_vram_shadow() {
        let stats = AccessStats {
            cpu_writes: 2,
            gpu_reads: 64,
            gpu_writes: 0,
            size_bytes: 128 << 20,
            alias_count: 1,
            write_combined: false,
            pinned_host_visible: false,
        };
        assert_eq!(PlacementTier::select(&stats, true, true), PlacementTier::VramShadow);
    }

    #[test]
    fn migration_hysteresis_avoids_oscillation() {
        let caps = TierCaps {
            rebar_available: true,
            direct_l0_available: true,
        };
        // Balanced reads & writes stay in place regardless of current tier.
        let balanced = AccessStats {
            cpu_writes: 4,
            gpu_reads: 4,
            gpu_writes: 0,
            size_bytes: 1 << 20,
            alias_count: 1,
            write_combined: true,
            pinned_host_visible: false,
        };
        assert_eq!(
            PlacementTier::recommend_migration(&balanced, PlacementTier::RebarRing, caps),
            None
        );
        assert_eq!(
            PlacementTier::recommend_migration(&balanced, PlacementTier::VramShadow, caps),
            None
        );

        // Read-heavy pattern (4x reads over writes, >= 8 reads) promotes ReBAR/L0 -> VRAM.
        let read_heavy = AccessStats {
            cpu_writes: 2,
            gpu_reads: 16,
            ..balanced
        };
        assert_eq!(
            PlacementTier::recommend_migration(&read_heavy, PlacementTier::RebarRing, caps),
            Some(PlacementTier::VramShadow)
        );
        assert_eq!(
            PlacementTier::recommend_migration(&read_heavy, PlacementTier::DirectL0, caps),
            Some(PlacementTier::VramShadow)
        );
        // Once in VRAM, the same stats never bounce back to ReBAR.
        assert_eq!(
            PlacementTier::recommend_migration(&read_heavy, PlacementTier::VramShadow, caps),
            None
        );

        // Write-heavy WC stream (>= 4 writes and >= 2x reads) moves VRAM -> ReBAR.
        let write_heavy = AccessStats {
            cpu_writes: 10,
            gpu_reads: 2,
            ..balanced
        };
        assert_eq!(
            PlacementTier::recommend_migration(&write_heavy, PlacementTier::VramShadow, caps),
            Some(PlacementTier::RebarRing)
        );
        // And stays in ReBAR once migrated.
        assert_eq!(
            PlacementTier::recommend_migration(&write_heavy, PlacementTier::RebarRing, caps),
            None
        );
    }

    #[test]
    fn tracker_and_metrics_record_accurately() {
        let tracker = AccessTracker::new();
        tracker.record_cpu_write();
        tracker.record_cpu_write();
        tracker.record_gpu_read();
        let snap = tracker.snapshot(4096, 1, true, false);
        assert_eq!(snap.cpu_writes, 2);
        assert_eq!(snap.gpu_reads, 1);
        assert_eq!(snap.gpu_writes, 0);

        let m = TierMetrics::new();
        m.note_placement(PlacementTier::DirectL0, 1 << 20);
        m.note_placement(PlacementTier::RebarRing, 2 << 20);
        m.note_rebar_scratch(512 << 10);
        m.note_placement(PlacementTier::VramShadow, 4 << 20);
        m.note_rebar_fallback();
        m.note_migration(PlacementTier::RebarRing, PlacementTier::VramShadow);
        let text = m.format_summary();
        assert!(text.contains("L0 1 (1.0 MiB)"));
        assert!(text.contains("ReBAR 1 (2.0 MiB)"));
        assert!(text.contains("scratch 1 (0.5 MiB)"));
        assert!(text.contains("VRAM 1 (4.0 MiB)"));
        assert!(text.contains("fallbacks 1"));
        assert!(text.contains("migrations 1"));
    }
}
