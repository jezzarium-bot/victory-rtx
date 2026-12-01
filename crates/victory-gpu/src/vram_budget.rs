//! Unified GPU VRAM and host physical RAM pressure coordinator.
//!
//! Combines DXGI local/shared video memory budgets ([`Host::video_memory`]),
//! physical host RAM availability ([`available_physical_ram`]), and the
//! configured NVIDIA Streamline / DLSS scratch reserve (`VICTORY_DLSS_RESERVE_MB`)
//! into a single pure pressure classification ([`MemoryPressure`]) that host
//! pools and texture eviction policies consult without circular dependencies.

use std::sync::atomic::{AtomicU8, Ordering};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;

static LAST_PRESSURE: AtomicU8 = AtomicU8::new(0);

/// Discrete memory pressure bands across local VRAM and host physical RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum MemoryPressure {
    /// Ample local VRAM headroom and host physical RAM (`>= 6 GiB` free).
    Normal = 0,
    /// Elevated VRAM (`>= 75%` of effective budget) or RAM below `6 GiB`: trim spare host pools.
    Elevated = 1,
    /// High VRAM (`>= 85%`) or RAM below `4 GiB`: tighten idle texture eviction and trim pools.
    High = 2,
    /// Critical VRAM (`>= 95%`) or RAM below `2 GiB`: aggressive pool reclamation.
    Critical = 3,
}

impl MemoryPressure {
    /// Short lowercase identifier for diagnostics and telemetry summaries.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Elevated => "elevated",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Elevated,
            2 => Self::High,
            3 => Self::Critical,
            _ => Self::Normal,
        }
    }
}

/// Zero-syscall cached pressure band updated whenever [`snapshot`] runs.
pub(crate) fn cached_pressure() -> MemoryPressure {
    MemoryPressure::from_u8(LAST_PRESSURE.load(Ordering::Relaxed))
}

/// Point-in-time snapshot of GPU + host memory utilization and headroom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VramBudgetSnapshot {
    pub(crate) vram_budget: u64,
    pub(crate) vram_used: u64,
    pub(crate) shared_budget: u64,
    pub(crate) shared_used: u64,
    pub(crate) avail_phys_ram: Option<u64>,
    pub(crate) dlss_reserve: u64,
    pub(crate) effective_vram_budget: u64,
    pub(crate) vram_headroom: u64,
    pub(crate) pressure: MemoryPressure,
}

impl VramBudgetSnapshot {
    /// Available local VRAM bytes before entering eviction/demotion territory.
    pub(crate) const fn headroom_bytes(&self) -> u64 {
        self.vram_headroom
    }

    /// True when spare host upload/command/staging pools should be trimmed.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn should_trim_pools(&self) -> bool {
        matches!(
            self.pressure,
            MemoryPressure::Elevated | MemoryPressure::High | MemoryPressure::Critical
        )
    }

    /// True when VRAM-backed texture stores should accelerate idle eviction.
    pub(crate) const fn should_evict_textures(&self) -> bool {
        matches!(self.pressure, MemoryPressure::High | MemoryPressure::Critical)
    }

    /// Human-readable single-line summary for diagnostics.
    pub(crate) fn format_summary(&self) -> String {
        let ram_mib = self
            .avail_phys_ram
            .map_or_else(|| "n/a".to_owned(), |b| format!("{}", b / MIB));
        format!(
            "pressure={} vram={}/{}MiB (eff={}MiB reserve={}MiB headroom={}MiB) shared={}/{}MiB free_ram={}MiB",
            self.pressure.as_str(),
            self.vram_used / MIB,
            self.vram_budget / MIB,
            self.effective_vram_budget / MIB,
            self.dlss_reserve / MIB,
            self.vram_headroom / MIB,
            self.shared_used / MIB,
            self.shared_budget / MIB,
            ram_mib,
        )
    }
}

/// Pure classifier mapping raw DXGI + GlobalMemoryStatusEx telemetry to [`VramBudgetSnapshot`].
pub(crate) fn evaluate(
    video_memory: Option<[u64; 4]>,
    avail_phys_ram: Option<u64>,
    dlss_reserve_bytes: u64,
) -> VramBudgetSnapshot {
    let [vram_budget, vram_used, shared_budget, shared_used] = video_memory.unwrap_or([0; 4]);
    let effective_vram_budget = vram_budget.saturating_sub(dlss_reserve_bytes);
    let vram_headroom = effective_vram_budget.saturating_sub(vram_used);

    let vram_pct = if effective_vram_budget > 0 {
        ((u128::from(vram_used) * 100) / u128::from(effective_vram_budget)) as u64
    } else if vram_budget > 0 && dlss_reserve_bytes > 0 {
        100
    } else {
        0
    };

    let ram_critical = avail_phys_ram.is_some_and(|r| r < 2 * GIB);
    let ram_high = avail_phys_ram.is_some_and(|r| r < 4 * GIB);
    let ram_elevated = avail_phys_ram.is_some_and(|r| r < 6 * GIB);

    let pressure = if vram_pct >= 95 || ram_critical {
        MemoryPressure::Critical
    } else if vram_pct >= 85 || ram_high {
        MemoryPressure::High
    } else if vram_pct >= 75 || ram_elevated {
        MemoryPressure::Elevated
    } else {
        MemoryPressure::Normal
    };

    VramBudgetSnapshot {
        vram_budget,
        vram_used,
        shared_budget,
        shared_used,
        avail_phys_ram,
        dlss_reserve: dlss_reserve_bytes,
        effective_vram_budget,
        vram_headroom,
        pressure,
    }
}

/// Queries live DXGI video memory, physical RAM, and configured DLSS reserve.
pub(crate) fn snapshot() -> VramBudgetSnapshot {
    let cfg = crate::config::get();
    let mut video_memory = crate::host::host().and_then(|h| h.video_memory());
    if let (Some(cap_mb), Some(vm)) = (cfg.memory.vram_budget_mb, video_memory.as_mut()) {
        let cap_bytes = cap_mb * MIB;
        if vm[0] == 0 || vm[0] > cap_bytes {
            vm[0] = cap_bytes;
        }
    }
    let avail_ram = crate::host::available_physical_ram();
    let dlss_reserve = if crate::streamline::serving() || cfg.memory.hybrid_uma {
        cfg.memory.dlss_reserve_mb * MIB
    } else {
        0
    };
    let snap = evaluate(video_memory, avail_ram, dlss_reserve);
    LAST_PRESSURE.store(snap.pressure as u8, Ordering::Relaxed);
    snap
}

#[cfg(test)]
pub(crate) fn headroom_bytes() -> u64 {
    snapshot().headroom_bytes()
}

#[cfg(test)]
pub(crate) fn should_trim_pools() -> bool {
    snapshot().should_trim_pools()
}

#[cfg(test)]
pub(crate) fn should_evict_textures() -> bool {
    snapshot().should_evict_textures()
}

pub(crate) fn format_summary() -> String {
    snapshot().format_summary()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluate_classifies_vram_and_dlss_reserve_thresholds() {
        let budget = 16 * GIB;
        let reserve = 768 * MIB;
        // Effective budget = 16 GiB - 768 MiB = 15.25 GiB.
        // Normal at ~65% usage with plenty of RAM:
        let normal = evaluate(
            Some([budget, 10 * GIB, 14 * GIB, GIB]),
            Some(12 * GIB),
            reserve,
        );
        assert_eq!(normal.pressure, MemoryPressure::Normal);
        assert!(!normal.should_trim_pools());
        assert!(!normal.should_evict_textures());
        assert_eq!(normal.effective_vram_budget, budget - reserve);
        assert_eq!(normal.headroom_bytes(), budget - reserve - 10 * GIB);

        // Elevated at >= 75% of effective budget (~11.5 GiB / 15.25 GiB):
        let elevated = evaluate(
            Some([budget, 12 * GIB, 14 * GIB, 2 * GIB]),
            Some(10 * GIB),
            reserve,
        );
        assert_eq!(elevated.pressure, MemoryPressure::Elevated);
        assert!(elevated.should_trim_pools());
        assert!(!elevated.should_evict_textures());

        // High at >= 85%:
        let high = evaluate(
            Some([budget, 13 * GIB + 256 * MIB, 14 * GIB, 2 * GIB]),
            Some(10 * GIB),
            reserve,
        );
        assert_eq!(high.pressure, MemoryPressure::High);
        assert!(high.should_trim_pools());
        assert!(high.should_evict_textures());

        // Critical at >= 95%:
        let critical = evaluate(
            Some([budget, 15 * GIB, 14 * GIB, 3 * GIB]),
            Some(10 * GIB),
            reserve,
        );
        assert_eq!(critical.pressure, MemoryPressure::Critical);
        assert!(critical.should_trim_pools());
        assert!(critical.should_evict_textures());
    }

    #[test]
    fn evaluate_triggers_on_host_physical_ram_pressure_alone() {
        let vm = Some([16 * GIB, 4 * GIB, 14 * GIB, 512 * MIB]);
        assert_eq!(evaluate(vm, Some(5 * GIB), 0).pressure, MemoryPressure::Elevated);
        assert_eq!(evaluate(vm, Some(3 * GIB), 0).pressure, MemoryPressure::High);
        assert_eq!(evaluate(vm, Some(1536 * MIB), 0).pressure, MemoryPressure::Critical);
    }

    #[test]
    fn format_summary_and_live_snapshot_are_well_formed() {
        let snap = evaluate(
            Some([15227 * MIB, 11523 * MIB, 13800 * MIB, 1024 * MIB]),
            Some(4756 * MIB),
            768 * MIB,
        );
        let text = snap.format_summary();
        assert!(text.contains("pressure=elevated"), "{text}");
        assert!(text.contains("reserve=768MiB"), "{text}");
        assert!(text.contains("free_ram=4756MiB"), "{text}");

        // Smoke-check live host snapshot wrapper functions compile and run safely.
        let _ = headroom_bytes();
        let _ = should_trim_pools();
        let _ = should_evict_textures();
        assert!(!format_summary().is_empty());
    }
}
