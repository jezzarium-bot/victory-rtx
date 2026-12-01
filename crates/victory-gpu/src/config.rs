//! Centralized runtime configuration for `victory-gpu`.
//!
//! Core `VICTORY_*` submission, unified-memory, dirty-tracking, texture,
//! ray-tracing, and diagnostics flags are parsed once into a typed
//! [`GpuConfig`] accessed via [`get`].
//!
//! Where a switch supports live A/B cycling in `diagnostics` builds
//! (`crate::ab`), [`effective`] applies the `VICTORY_AB` override while
//! compiling down to the static default in release builds.

use std::sync::OnceLock;

/// Tri-state mode for GPU compute texture detiling (`VICTORY_GPU_DETILE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DetileMode {
    Off,
    On,
    /// Alternates every 20 seconds between CPU and GPU detiling for A/B checks.
    Alternate,
}

/// Submission pipeline, worker thread, and queue settings.
#[derive(Debug, Clone)]
pub(crate) struct SubmitConfig {
    pub(crate) split: bool,
    pub(crate) ask_first: bool,
    pub(crate) off_line: bool,
    pub(crate) guard_batch: bool,
    pub(crate) card_batch: bool,
    pub(crate) rehash_runs: bool,
    pub(crate) bury_aside: bool,
    pub(crate) bury_lag: Option<u64>,
    pub(crate) copies_in_place: bool,
    pub(crate) send_own: bool,
    pub(crate) under_words: bool,
    pub(crate) send_bar: bool,
    pub(crate) send_wb: bool,
    /// Minimum MiB threshold in bytes for copy-queue snapshot uploads (`VICTORY_UPLOAD_QUEUE`).
    pub(crate) upload_queue_min_bytes: Option<u64>,
    pub(crate) wide_refresh: bool,
    pub(crate) wide_fills: bool,
    pub(crate) wide_textures: bool,
    pub(crate) wide_merge: bool,
    pub(crate) wide_back: bool,
    pub(crate) wide_threads: Option<usize>,
    pub(crate) direct_writes: bool,
    pub(crate) thin: bool,
    pub(crate) thin_bake: u8,
    pub(crate) thin_threads: usize,
    /// `0` = off, `1` = basic relay, `2` = exact per-range relay (`VICTORY_RELAY`).
    pub(crate) relay_stage: u8,
    pub(crate) relay_copy: bool,
    pub(crate) late_wait_lists: usize,
    pub(crate) late_wait_writes: bool,
    pub(crate) async_submit: bool,
    pub(crate) refresh_ahead: bool,
    pub(crate) refresh_front: bool,
    pub(crate) prelude_pool: bool,
    pub(crate) fresh_open: bool,
    pub(crate) card_steps: u32,
    pub(crate) card_steps_join: usize,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) recorder_pool_cap: usize,
}

/// Windows unified-memory, VRAM shadow, ReBAR, and budget settings.
#[derive(Debug, Clone)]
pub(crate) struct MemoryConfig {
    pub(crate) hybrid_uma: bool,
    pub(crate) rebar_ring_mb: u64,
    pub(crate) rebar_scratch: bool,
    pub(crate) inplace_level: u8,
    pub(crate) inplace_probe: u8,
    pub(crate) inplace_mb: Option<u64>,
    pub(crate) port_constants: bool,
    pub(crate) wc_bar: bool,
    pub(crate) wc_bar_min_bytes: u64,
    pub(crate) wc_no_back: bool,
    pub(crate) wc_no_back_min_bytes: u64,
    pub(crate) card_buffers: bool,
    pub(crate) card_buffers_min_mb: Option<u64>,
    pub(crate) card_buffers_max_mb: Option<u64>,
    pub(crate) card_buffers_min_kib: Option<u64>,
    pub(crate) card_all: bool,
    pub(crate) card_room_for_buffers: bool,
    pub(crate) card_hash_len: bool,
    pub(crate) card_windows_mb: Option<u64>,
    pub(crate) vram_budget_mb: Option<u64>,
    pub(crate) upload_low: bool,
    pub(crate) snapshot_pool: usize,
    pub(crate) memory_card_mb: Option<u64>,
    pub(crate) exact_back: bool,
    pub(crate) exact_pool_mb: Option<u64>,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) spans_quick: bool,
    /// Dedicated VRAM reserved for NVIDIA Streamline/DLSS/FG optical-flow &
    /// history surfaces (`VICTORY_DLSS_RESERVE_MB`, default `768` under
    /// `VICTORY_HYBRID_UMA=1` or active Streamline, else `0`).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) dlss_reserve_mb: u64,
    /// Hard cap on kept idle scratch staging chunks (`VICTORY_STAGING_POOL_MB`,
    /// default `256` under `VICTORY_HYBRID_UMA=1` else `512`, clamped `32..=1024`).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) staging_pool_cap_mb: u64,
}

/// CPU dirty-page tracking (`MEM_WRITE_WATCH` + `PAGE_READONLY` guards).
#[derive(Debug, Clone)]
pub(crate) struct DirtyConfig {
    pub(crate) page_parts: bool,
    pub(crate) ask_once: bool,
    pub(crate) ask_hold_all: bool,
    pub(crate) light_refresh: bool,
    pub(crate) fault_ask: bool,
    pub(crate) known_holes: bool,
    pub(crate) guard_ask: bool,
    pub(crate) guard_holes: bool,
    pub(crate) view_guard: bool,
}

/// Texture staging, detiling, and upload settings.
#[derive(Debug, Clone)]
pub(crate) struct TextureConfig {
    pub(crate) gpu_detile: DetileMode,
    pub(crate) gpu_detile_raw: String,
    pub(crate) refresh_lockless: bool,
    pub(crate) plane_same: bool,
    pub(crate) plane_pin: bool,
    pub(crate) upload_ahead: bool,
}

/// Ray tracing (emulated Xbox BVH + Phase 5 DXR prototype).
#[derive(Debug, Clone)]
pub(crate) struct RtConfig {
    pub(crate) bvh_builder: bool,
    pub(crate) bvh_quarantine: bool,
    pub(crate) bvh_sizes_wait: bool,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(crate) bvh_trace: bool,
    pub(crate) activate_rays: bool,
    /// Opt-in RTX-native DXR `RayQuery` hardware ray tracing (`VICTORY_DXR_RT=1`).
    #[allow(dead_code)]
    pub(crate) dxr_rt: bool,
}

/// Diagnostics, validation, and debugging switches.
#[derive(Debug, Clone)]
pub(crate) struct DiagConfig {
    pub(crate) d3d12_debug: bool,
    pub(crate) d3d12_gbv: bool,
    pub(crate) d3d12_warp: bool,
    pub(crate) refresh_check: bool,
    pub(crate) fetch_check: bool,
    pub(crate) upcopy_check: bool,
    pub(crate) trail: bool,
    pub(crate) tearing: bool,
    pub(crate) sweep: bool,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) telemetry_path: Option<std::path::PathBuf>,
    #[cfg_attr(not(all(windows, feature = "diagnostics")), allow(dead_code))]
    pub(crate) capture_every: u64,
}

/// Complete typed runtime configuration for `victory-gpu`.
#[derive(Debug, Clone)]
pub(crate) struct GpuConfig {
    pub(crate) submit: SubmitConfig,
    pub(crate) memory: MemoryConfig,
    pub(crate) dirty: DirtyConfig,
    pub(crate) texture: TextureConfig,
    pub(crate) rt: RtConfig,
    pub(crate) diag: DiagConfig,
}

/// Returns the process-wide parsed [`GpuConfig`].
pub(crate) fn get() -> &'static GpuConfig {
    static CONFIG: OnceLock<GpuConfig> = OnceLock::new();
    CONFIG.get_or_init(|| GpuConfig::from_lookup(|name| std::env::var(name).ok()))
}

/// Resolves a boolean switch with optional `VICTORY_AB` live override in
/// `diagnostics` builds.
#[inline]
pub(crate) fn effective(default: bool, _name: &str) -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick(_name) {
        return on;
    }
    default
}

fn flag_default_on(value: Option<&str>) -> bool {
    value != Some("0")
}

fn flag_asked_1(value: Option<&str>) -> bool {
    value == Some("1")
}

fn flag_set_nonzero(value: Option<&str>) -> bool {
    value.is_some_and(|v| v != "0")
}

fn parse_num<T: std::str::FromStr>(value: Option<&str>) -> Option<T> {
    value?.trim().parse::<T>().ok()
}

/// Parses `VICTORY_UPLOAD_QUEUE`: `None` if unset/0/unparseable/overflow,
/// `Some(0)` if `"1"`, else `Some(N * 1 MiB)`.
pub(crate) fn parse_upload_queue_bytes(value: Option<&str>) -> Option<u64> {
    let raw = parse_num::<u64>(value)?;
    match raw {
        0 => None,
        1 => Some(0),
        mib => mib.checked_mul(1 << 20),
    }
}

pub(crate) fn parse_wide_refresh(value: Option<&str>, logical_cpus: Option<usize>) -> bool {
    match value {
        Some("1") => true,
        Some("0") => false,
        _ => logical_cpus.is_some_and(|n| n >= 4),
    }
}

impl GpuConfig {
    /// Parses configuration from an arbitrary key-value lookup (used by [`get`]
    /// and deterministic unit tests).
    pub(crate) fn from_lookup(mut var: impl FnMut(&str) -> Option<String>) -> Self {
        let s = |k: &str, f: &mut dyn FnMut(&str) -> Option<String>| f(k);
        let on = |k: &str, f: &mut dyn FnMut(&str) -> Option<String>| flag_default_on(f(k).as_deref());
        let asked = |k: &str, f: &mut dyn FnMut(&str) -> Option<String>| flag_asked_1(f(k).as_deref());
        let nz = |k: &str, f: &mut dyn FnMut(&str) -> Option<String>| flag_set_nonzero(f(k).as_deref());

        let logical_cpus = std::thread::available_parallelism().ok().map(|n| n.get());

        let wide_refresh = parse_wide_refresh(s("VICTORY_WIDE_REFRESH", &mut var).as_deref(), logical_cpus);
        let light_refresh = on("VICTORY_LIGHT_REFRESH", &mut var);
        let ask_once = on("VICTORY_ASK_ONCE", &mut var);
        let relay_stage = match s("VICTORY_RELAY", &mut var).as_deref() {
            Some("1") => 1,
            Some("2") => 2,
            Some(_) => 0,
            None => {
                if cfg!(test) {
                    0
                } else {
                    2
                }
            }
        };
        let split = asked("VICTORY_SUBMIT_SPLIT", &mut var);
        let send_own = on("VICTORY_SEND_OWN", &mut var);
        let thin_bake = match s("VICTORY_THIN_BAKE", &mut var).as_deref().map(str::trim) {
            Some("0") => 0,
            Some("1") => 1,
            _ => 2,
        };
        let hybrid_uma = asked("VICTORY_HYBRID_UMA", &mut var);
        let rebar_ring_mb = parse_num::<u64>(s("VICTORY_REBAR_RING_MB", &mut var).as_deref())
            .unwrap_or(128)
            .clamp(16, 512);
        let rebar_scratch = match s("VICTORY_REBAR_SCRATCH", &mut var).as_deref() {
            Some("1") => true,
            Some("0") => false,
            _ => hybrid_uma,
        };
        let upload_queue_min_bytes = match s("VICTORY_UPLOAD_QUEUE", &mut var) {
            Some(v) => parse_upload_queue_bytes(Some(v.as_str())),
            None if hybrid_uma => Some(4 << 20),
            None => None,
        };

        let gpu_detile_raw = s("VICTORY_GPU_DETILE", &mut var)
            .unwrap_or_else(|| if hybrid_uma { "1" } else { "0" }.to_owned());
        let gpu_detile = match gpu_detile_raw.as_str() {
            "1" => DetileMode::On,
            "alt" => DetileMode::Alternate,
            _ => DetileMode::Off,
        };
        let card_steps = match s("VICTORY_CARD_STEPS", &mut var).as_deref() {
            Some("1") => 1,
            Some("2") => 2,
            _ => 0,
        };

        Self {
            submit: SubmitConfig {
                split,
                ask_first: ask_once && asked("VICTORY_ASK_FIRST", &mut var),
                off_line: asked("VICTORY_OFF_LINE", &mut var) && split,
                guard_batch: on("VICTORY_GUARD_BATCH", &mut var),
                card_batch: on("VICTORY_CARD_BATCH", &mut var),
                rehash_runs: asked("VICTORY_CARD_REHASH_RUNS", &mut var),
                bury_aside: on("VICTORY_BURY_ASIDE", &mut var),
                bury_lag: parse_num::<u64>(s("VICTORY_BURY_LAG", &mut var).as_deref()),
                copies_in_place: on("VICTORY_COPIES_IN_PLACE", &mut var),
                send_own,
                under_words: send_own && on("VICTORY_UNDER_WORDS", &mut var),
                send_bar: asked("VICTORY_SEND_BAR", &mut var),
                send_wb: asked("VICTORY_SEND_WB", &mut var),
                upload_queue_min_bytes,
                wide_refresh,
                wide_fills: on("VICTORY_WIDE_FILLS", &mut var) && wide_refresh,
                wide_textures: on("VICTORY_WIDE_TEXTURES", &mut var) && wide_refresh,
                wide_merge: asked("VICTORY_WIDE_MERGE", &mut var),
                wide_back: on("VICTORY_WIDE_BACK", &mut var),
                wide_threads: parse_num::<usize>(s("VICTORY_WIDE_THREADS", &mut var).as_deref())
                    .map(|n| n.clamp(1, 32)),
                direct_writes: on("VICTORY_DIRECT_WRITES", &mut var),
                thin: asked("VICTORY_THIN", &mut var),
                thin_bake,
                thin_threads: parse_num::<usize>(s("VICTORY_THIN_THREADS", &mut var).as_deref())
                    .unwrap_or(8)
                    .clamp(1, 32),
                relay_stage,
                relay_copy: asked("VICTORY_RELAY_COPY", &mut var),
                late_wait_lists: parse_num::<usize>(
                    s("VICTORY_LATE_WAIT_LISTS", &mut var).as_deref(),
                )
                .unwrap_or(256)
                .max(1),
                late_wait_writes: on("VICTORY_LATE_WAIT_WRITES", &mut var),
                async_submit: asked("VICTORY_ASYNC_SUBMIT", &mut var),
                refresh_ahead: on("VICTORY_REFRESH_AHEAD", &mut var) && wide_refresh && light_refresh,
                refresh_front: nz("VICTORY_REFRESH_FRONT", &mut var),
                prelude_pool: on("VICTORY_PRELUDE_POOL", &mut var),
                fresh_open: on("VICTORY_FRESH_OPEN", &mut var),
                card_steps,
                card_steps_join: parse_num::<usize>(
                    s("VICTORY_CARD_STEPS_JOIN", &mut var).as_deref(),
                )
                .unwrap_or(4096),
                recorder_pool_cap: parse_num::<usize>(
                    s("VICTORY_RECORDER_POOL_CAP", &mut var).as_deref(),
                )
                .unwrap_or(64)
                .clamp(4, 256),
            },
            memory: MemoryConfig {
                hybrid_uma,
                rebar_ring_mb,
                rebar_scratch,
                inplace_level: parse_num::<u8>(s("VICTORY_INPLACE", &mut var).as_deref()).unwrap_or(0),
                inplace_probe: parse_num::<u8>(s("VICTORY_INPLACE_PROBE", &mut var).as_deref())
                    .unwrap_or(0),
                inplace_mb: parse_num::<u64>(s("VICTORY_INPLACE_MB", &mut var).as_deref()),
                port_constants: match s("VICTORY_PORT_CONSTANTS", &mut var).as_deref().map(str::trim) {
                    Some("1") => true,
                    Some("0") => false,
                    _ => hybrid_uma,
                },
                wc_bar: asked("VICTORY_WC_BAR", &mut var),
                wc_bar_min_bytes: parse_num::<u64>(
                    s("VICTORY_WC_BAR_MIN_KB", &mut var).as_deref(),
                )
                .unwrap_or(0)
                    << 10,
                wc_no_back: asked("VICTORY_WC_NO_BACK", &mut var),
                wc_no_back_min_bytes: parse_num::<u64>(
                    s("VICTORY_WC_NO_BACK_MIN_KB", &mut var).as_deref(),
                )
                .unwrap_or(0)
                    * 1024,
                card_buffers: on("VICTORY_CARD_BUFFERS", &mut var),
                card_buffers_min_mb: parse_num::<u64>(
                    s("VICTORY_CARD_BUFFERS_MIN_MB", &mut var).as_deref(),
                ),
                card_buffers_max_mb: parse_num::<u64>(
                    s("VICTORY_CARD_BUFFERS_MB", &mut var).as_deref(),
                ),
                card_buffers_min_kib: parse_num::<u64>(
                    s("VICTORY_CARD_BUFFERS_MIN_KB", &mut var).as_deref(),
                )
                .filter(|&k| k > 0),
                card_all: asked("VICTORY_CARD_ALL", &mut var),
                card_room_for_buffers: on("VICTORY_CARD_ROOM_FOR_BUFFERS", &mut var),
                card_hash_len: on("VICTORY_CARD_HASH_LEN", &mut var),
                card_windows_mb: parse_num::<u64>(
                    s("VICTORY_CARD_WINDOWS_MB", &mut var).as_deref(),
                ),
                vram_budget_mb: parse_num::<u64>(
                    s("VICTORY_VRAM_BUDGET_MB", &mut var).as_deref(),
                )
                .map(|mb| mb.max(2048)),
                upload_low: on("VICTORY_UPLOAD_LOW", &mut var),
                snapshot_pool: parse_num::<usize>(
                    s("VICTORY_SNAPSHOT_POOL", &mut var).as_deref(),
                )
                .unwrap_or(1024),
                memory_card_mb: parse_num::<u64>(
                    s("VICTORY_MEMORY_CARD_MB", &mut var).as_deref(),
                ),
                exact_back: on("VICTORY_EXACT_BACK", &mut var),
                exact_pool_mb: parse_num::<u64>(s("VICTORY_EXACT_POOL_MB", &mut var).as_deref()),
                spans_quick: match s("VICTORY_SPANS_QUICK", &mut var).as_deref().map(str::trim) {
                    Some("1") => true,
                    Some("0") => false,
                    _ => hybrid_uma,
                },
                dlss_reserve_mb: parse_num::<u64>(
                    s("VICTORY_DLSS_RESERVE_MB", &mut var).as_deref(),
                )
                .unwrap_or_else(|| {
                    if hybrid_uma || on("VICTORY_DLSS", &mut var) || on("VICTORY_FRAMEGEN", &mut var)
                    {
                        768
                    } else {
                        0
                    }
                })
                .min(4096),
                staging_pool_cap_mb: parse_num::<u64>(
                    s("VICTORY_STAGING_POOL_MB", &mut var).as_deref(),
                )
                .unwrap_or(if hybrid_uma { 256 } else { 512 })
                .clamp(32, 1024),
            },
            dirty: DirtyConfig {
                page_parts: on("VICTORY_PAGE_PARTS", &mut var),
                ask_once,
                ask_hold_all: !asked("VICTORY_ASK_HOLD_ALL", &mut var),
                light_refresh,
                fault_ask: asked("VICTORY_FAULT_ASK", &mut var),
                known_holes: on("VICTORY_KNOWN_HOLES", &mut var) && light_refresh,
                guard_ask: asked("VICTORY_GUARD_ASK", &mut var),
                guard_holes: on("VICTORY_GUARD_HOLES", &mut var),
                view_guard: on("VICTORY_VIEW_GUARD", &mut var),
            },
            texture: TextureConfig {
                gpu_detile,
                gpu_detile_raw,
                refresh_lockless: asked("VICTORY_REFRESH_LOCKLESS", &mut var),
                plane_same: on("VICTORY_PLANE_SAME", &mut var),
                plane_pin: asked("VICTORY_PLANE_PIN", &mut var),
                upload_ahead: nz("VICTORY_UPLOAD_AHEAD", &mut var),
            },
            rt: RtConfig {
                bvh_builder: asked("VICTORY_BVH_BUILDER", &mut var),
                bvh_quarantine: asked("VICTORY_BVH_QUARANTINE", &mut var),
                bvh_sizes_wait: asked("VICTORY_BVH_SIZES_WAIT", &mut var),
                bvh_trace: asked("VICTORY_BVH_TRACE", &mut var),
                activate_rays: on("VICTORY_ACTIVATE_RAYS", &mut var),
                dxr_rt: asked("VICTORY_DXR_RT", &mut var),
            },
            diag: DiagConfig {
                d3d12_debug: cfg!(feature = "diagnostics") && nz("VICTORY_D3D12_DEBUG", &mut var),
                d3d12_gbv: nz("VICTORY_D3D12_GBV", &mut var),
                d3d12_warp: cfg!(feature = "diagnostics") && nz("VICTORY_D3D12_WARP", &mut var),
                refresh_check: asked("VICTORY_REFRESH_CHECK", &mut var),
                fetch_check: asked("VICTORY_FETCH_CHECK", &mut var),
                upcopy_check: asked("VICTORY_UPCOPY_CHECK", &mut var),
                trail: on("VICTORY_TRAIL", &mut var),
                tearing: s("VICTORY_TEARING", &mut var).is_none_or(|v| v.trim() != "0"),
                sweep: on("VICTORY_SWEEP", &mut var),
                telemetry_path: s("VICTORY_TELEMETRY", &mut var)
                    .map(|p| p.trim().to_owned())
                    .filter(|p| !p.is_empty())
                    .map(std::path::PathBuf::from),
                capture_every: parse_num::<u64>(s("VICTORY_CAPTURE_EVERY", &mut var).as_deref())
                    .unwrap_or(0),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_coherent() {
        let cfg = GpuConfig::from_lookup(|_| None);
        assert!(cfg.submit.guard_batch);
        assert!(cfg.submit.card_batch);
        assert!(cfg.submit.bury_aside);
        assert!(cfg.submit.send_own);
        assert!(cfg.submit.under_words);
        assert_eq!(cfg.submit.thin_threads, 8);
        assert_eq!(cfg.submit.late_wait_lists, 256);
        assert!(!cfg.submit.split);
        assert!(!cfg.submit.ask_first);
        assert!(!cfg.submit.off_line);
        assert_eq!(cfg.submit.upload_queue_min_bytes, None);
        assert!(cfg.submit.fresh_open);
        assert!(cfg.submit.prelude_pool);

        assert_eq!(cfg.memory.inplace_level, 0);
        assert!(!cfg.memory.hybrid_uma);
        assert_eq!(cfg.memory.rebar_ring_mb, 128);
        assert!(!cfg.memory.rebar_scratch);
        assert!(!cfg.memory.port_constants);
        assert!(!cfg.memory.wc_bar);

        assert!(cfg.dirty.page_parts);
        assert!(cfg.dirty.ask_once);
        assert!(cfg.dirty.light_refresh);
        assert!(cfg.dirty.view_guard);
        assert!(!cfg.dirty.fault_ask);

        assert_eq!(cfg.texture.gpu_detile, DetileMode::Off);
        assert!(!cfg.texture.refresh_lockless);
        assert!(cfg.texture.plane_same);

        assert!(!cfg.rt.bvh_builder);
        assert!(!cfg.rt.dxr_rt);
        assert!(cfg.rt.activate_rays);
    }

    #[test]
    fn parse_upload_queue_threshold_handles_all_cases() {
        assert_eq!(parse_upload_queue_bytes(None), None);
        assert_eq!(parse_upload_queue_bytes(Some("0")), None);
        assert_eq!(parse_upload_queue_bytes(Some("1")), Some(0));
        assert_eq!(parse_upload_queue_bytes(Some("4")), Some(4 << 20));
        assert_eq!(parse_upload_queue_bytes(Some("17592186044416")), None);
        assert_eq!(parse_upload_queue_bytes(Some("bad")), None);
    }

    #[test]
    fn flag_parsing_preserves_dependent_constraints() {
        let cfg = GpuConfig::from_lookup(|k| match k {
            "VICTORY_SUBMIT_SPLIT" => Some("0".to_owned()),
            "VICTORY_OFF_LINE" => Some("1".to_owned()),
            "VICTORY_ASK_ONCE" => Some("0".to_owned()),
            "VICTORY_ASK_FIRST" => Some("1".to_owned()),
            "VICTORY_GPU_DETILE" => Some("alt".to_owned()),
            "VICTORY_DXR_RT" => Some("1".to_owned()),
            _ => None,
        });
        assert!(!cfg.submit.off_line, "off_line requires split");
        assert!(!cfg.submit.ask_first, "ask_first requires ask_once");
        assert_eq!(cfg.texture.gpu_detile, DetileMode::Alternate);
        assert!(cfg.rt.dxr_rt);
    }

    #[test]
    fn parallel_refresh_is_default_on_multicore_and_can_be_overridden() {
        assert!(parse_wide_refresh(None, Some(4)));
        assert!(parse_wide_refresh(None, Some(16)));
        assert!(!parse_wide_refresh(None, Some(2)));
        assert!(!parse_wide_refresh(None, None));
        assert!(parse_wide_refresh(Some("1"), Some(1)));
        assert!(!parse_wide_refresh(Some("0"), Some(16)));
        assert!(parse_wide_refresh(Some("auto"), Some(4)));
    }

    #[test]
    fn hybrid_uma_enables_coordinated_defaults_and_respects_overrides() {
        let cfg = GpuConfig::from_lookup(|k| match k {
            "VICTORY_HYBRID_UMA" => Some("1".to_owned()),
            _ => None,
        });
        assert!(cfg.memory.hybrid_uma);
        assert!(cfg.memory.rebar_scratch);
        assert!(cfg.memory.port_constants);
        assert_eq!(cfg.memory.rebar_ring_mb, 128);
        assert_eq!(cfg.memory.dlss_reserve_mb, 768);
        assert_eq!(cfg.memory.staging_pool_cap_mb, 256);
        assert_eq!(cfg.submit.upload_queue_min_bytes, Some(4 << 20));
        assert_eq!(cfg.texture.gpu_detile, DetileMode::On);
        assert_eq!(cfg.texture.gpu_detile_raw, "1");

        let overridden = GpuConfig::from_lookup(|k| match k {
            "VICTORY_HYBRID_UMA" => Some("1".to_owned()),
            "VICTORY_UPLOAD_QUEUE" => Some("0".to_owned()),
            "VICTORY_GPU_DETILE" => Some("0".to_owned()),
            "VICTORY_REBAR_SCRATCH" => Some("0".to_owned()),
            "VICTORY_REBAR_RING_MB" => Some("9999".to_owned()),
            "VICTORY_DLSS_RESERVE_MB" => Some("1024".to_owned()),
            "VICTORY_STAGING_POOL_MB" => Some("128".to_owned()),
            _ => None,
        });
        assert!(overridden.memory.hybrid_uma);
        assert!(!overridden.memory.rebar_scratch);
        assert_eq!(overridden.memory.rebar_ring_mb, 512);
        assert_eq!(overridden.memory.dlss_reserve_mb, 1024);
        assert_eq!(overridden.memory.staging_pool_cap_mb, 128);
        assert_eq!(overridden.submit.upload_queue_min_bytes, None);
        assert_eq!(overridden.texture.gpu_detile, DetileMode::Off);
    }
}
