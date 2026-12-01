//! Placement tier policy for the 3-tier Hybrid Windows UMA design (Phase 2).
//!
//! Classifies GPU buffer allocations into:
//! - [`PlacementTier::DirectL0`]: `OpenExistingHeapFromAddress` / section mapping
//!   over system-memory allocations (zero copy on PC, buffer resources only).
//! - [`PlacementTier::RebarRing`]: ReBAR `D3D12_HEAP_TYPE_GPU_UPLOAD` CPU-write-only
//!   ring buffer (~10.6 GB/s CPU write, zero staging copy, no GPU readback).
//! - [`PlacementTier::VramShadow`]: `D3D12_HEAP_TYPE_DEFAULT` VRAM shadow copy
//!   with write-watch/guard-page dirty tracking and COPY-queue upload.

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

/// Observed CPU/GPU access profile used by [`PlacementTier::select`].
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

#[allow(dead_code)]
const REBAR_MAX_SLICE_BYTES: u64 = 16 << 20;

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
}
