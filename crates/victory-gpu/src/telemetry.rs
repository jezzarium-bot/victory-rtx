//! Opt-in structured JSONL per-frame telemetry exporter (`VICTORY_TELEMETRY=<path.jsonl>`).
//!
//! Zero heap/IO overhead when unset; designed for offline frame-time percentile,
//! cache/contention efficiency, and memory comparison via `cargo xtask report`.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::config::GpuConfig;

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CountersSnapshot {
    pub(crate) draws: u64,
    pub(crate) dispatches: u64,
    pub(crate) dropped: u64,
    pub(crate) fast_hits: u64,
    pub(crate) fast_misses: u64,
    pub(crate) dedup_skip: u64,
    pub(crate) dedup_emit: u64,
    pub(crate) vram_used_mb: u64,
    pub(crate) vram_budget_mb: u64,
    pub(crate) ram_avail_mb: u64,
    pub(crate) tier1_bytes: u64,
    pub(crate) tier2_bytes: u64,
    pub(crate) tier3_bytes: u64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameSample {
    pub(crate) frame: u64,
    pub(crate) elapsed_ms: f64,
    pub(crate) frame_ms: f64,
    pub(crate) draws: u64,
    pub(crate) dispatches: u64,
    pub(crate) dropped: u64,
    pub(crate) fast_hits: u64,
    pub(crate) fast_misses: u64,
    pub(crate) dedup_skip: u64,
    pub(crate) dedup_emit: u64,
    pub(crate) vram_used_mb: u64,
    pub(crate) vram_budget_mb: u64,
    pub(crate) ram_avail_mb: u64,
    pub(crate) tier1_bytes: u64,
    pub(crate) tier2_bytes: u64,
    pub(crate) tier3_bytes: u64,
}

impl FrameSample {
    pub(crate) fn write_json(&self, w: &mut impl Write) -> std::io::Result<()> {
        writeln!(
            w,
            "{{\"kind\":\"frame\",\"frame\":{},\"elapsed_ms\":{:.3},\"frame_ms\":{:.3},\"draws\":{},\"dispatches\":{},\"dropped\":{},\"fast_hits\":{},\"fast_misses\":{},\"dedup_skip\":{},\"dedup_emit\":{},\"vram_used_mb\":{},\"vram_budget_mb\":{},\"ram_avail_mb\":{},\"tier1_bytes\":{},\"tier2_bytes\":{},\"tier3_bytes\":{}}}",
            self.frame,
            self.elapsed_ms,
            self.frame_ms,
            self.draws,
            self.dispatches,
            self.dropped,
            self.fast_hits,
            self.fast_misses,
            self.dedup_skip,
            self.dedup_emit,
            self.vram_used_mb,
            self.vram_budget_mb,
            self.ram_avail_mb,
            self.tier1_bytes,
            self.tier2_bytes,
            self.tier3_bytes,
        )
    }
}

pub(crate) struct TelemetryWriter {
    writer: BufWriter<File>,
    started_at: Instant,
    last_present: Instant,
    prev: CountersSnapshot,
    cached_vram_used_mb: u64,
    cached_vram_budget_mb: u64,
    cached_ram_avail_mb: u64,
}

impl TelemetryWriter {
    pub(crate) fn open(path: &Path, cfg: &GpuConfig, initial_vram_budget_mb: u64) -> std::io::Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).write(true).truncate(true).open(path)?;
        let mut writer = BufWriter::new(file);
        writeln!(
            writer,
            "{{\"kind\":\"meta\",\"hybrid_uma\":{},\"thin\":{},\"rebar_scratch\":{},\"upload_queue_mb\":{},\"gpu_detile\":{},\"vram_budget_mb\":{}}}",
            cfg.memory.hybrid_uma,
            cfg.submit.thin,
            cfg.memory.rebar_scratch,
            cfg.submit.upload_queue_min_bytes.map_or(0, |b| b >> 20),
            cfg.texture.gpu_detile != crate::config::DetileMode::Off,
            initial_vram_budget_mb,
        )?;
        writer.flush()?;
        let now = Instant::now();
        Ok(Self {
            writer,
            started_at: now,
            last_present: now,
            prev: CountersSnapshot::default(),
            cached_vram_used_mb: 0,
            cached_vram_budget_mb: initial_vram_budget_mb,
            cached_ram_avail_mb: 0,
        })
    }

    pub(crate) fn record_snapshot(&mut self, frame: u64, now_snap: CountersSnapshot, refresh_mem: bool) {
        let now = Instant::now();
        let frame_ms = now.saturating_duration_since(self.last_present).as_secs_f64() * 1e3;
        let elapsed_ms = now.saturating_duration_since(self.started_at).as_secs_f64() * 1e3;
        self.last_present = now;

        if refresh_mem || frame == 1 {
            self.cached_vram_used_mb = now_snap.vram_used_mb;
            if now_snap.vram_budget_mb > 0 {
                self.cached_vram_budget_mb = now_snap.vram_budget_mb;
            }
            self.cached_ram_avail_mb = now_snap.ram_avail_mb;
        }

        let sample = FrameSample {
            frame,
            elapsed_ms,
            frame_ms,
            draws: now_snap.draws.saturating_sub(self.prev.draws),
            dispatches: now_snap.dispatches.saturating_sub(self.prev.dispatches),
            dropped: now_snap.dropped.saturating_sub(self.prev.dropped),
            fast_hits: now_snap.fast_hits.saturating_sub(self.prev.fast_hits),
            fast_misses: now_snap.fast_misses.saturating_sub(self.prev.fast_misses),
            dedup_skip: now_snap.dedup_skip.saturating_sub(self.prev.dedup_skip),
            dedup_emit: now_snap.dedup_emit.saturating_sub(self.prev.dedup_emit),
            vram_used_mb: self.cached_vram_used_mb,
            vram_budget_mb: self.cached_vram_budget_mb,
            ram_avail_mb: self.cached_ram_avail_mb,
            tier1_bytes: now_snap.tier1_bytes,
            tier2_bytes: now_snap.tier2_bytes,
            tier3_bytes: now_snap.tier3_bytes,
        };
        self.prev = now_snap;
        let _ = sample.write_json(&mut self.writer);
        if frame.is_multiple_of(30) || frame <= 4 {
            let _ = self.writer.flush();
        }
    }
}

fn writer() -> Option<&'static Mutex<TelemetryWriter>> {
    static WRITER: OnceLock<Option<Mutex<TelemetryWriter>>> = OnceLock::new();
    WRITER
        .get_or_init(|| {
            let cfg = crate::config::get();
            let path = cfg.diag.telemetry_path.as_ref()?;
            #[cfg(windows)]
            let budget_mb = crate::host::host()
                .and_then(|h| h.video_memory())
                .map_or(0, |m| m[0] >> 20);
            #[cfg(not(windows))]
            let budget_mb = 0;
            match TelemetryWriter::open(path, cfg, budget_mb) {
                Ok(w) => {
                    tracing::info!(path = %path.display(), "JSONL telemetry active (VICTORY_TELEMETRY)");
                    Some(Mutex::new(w))
                }
                Err(e) => {
                    tracing::warn!(error = %e, path = %path.display(), "could not open telemetry file");
                    None
                }
            }
        })
        .as_ref()
}

/// Records one presented frame into `VICTORY_TELEMETRY` if enabled.
#[cfg(windows)]
pub(crate) fn record_frame(frame: u64) {
    let Some(lock) = writer() else {
        return;
    };
    let sample_mem = frame == 1 || frame.is_multiple_of(16);
    let (vram_used_mb, vram_budget_mb, ram_avail_mb) = if sample_mem {
        let vb = crate::vram_budget::snapshot();
        if vb.pressure >= crate::vram_budget::MemoryPressure::High {
            tracing::debug!(summary = %crate::vram_budget::format_summary(), "memory pressure high");
        }
        (
            vb.vram_used >> 20,
            vb.vram_budget >> 20,
            vb.avail_phys_ram.map_or(0, |b| b >> 20),
        )
    } else {
        (0, 0, 0)
    };
    let (fast_hits, fast_misses) = crate::dirty::journal_fast_path_stats();
    let (dedup_skip, dedup_emit) = crate::draw::cache::dedup_stats();
    let (tier1_bytes, tier2_bytes, tier3_bytes) = crate::shadow::policy::tier_bytes();
    let snap = CountersSnapshot {
        draws: crate::draw::drawn(),
        dispatches: crate::draw::dispatched(),
        dropped: crate::draw::dropped_now(),
        fast_hits,
        fast_misses,
        dedup_skip,
        dedup_emit,
        vram_used_mb,
        vram_budget_mb,
        ram_avail_mb,
        tier1_bytes,
        tier2_bytes,
        tier3_bytes,
    };
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    guard.record_snapshot(frame, snap, sample_mem);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_writer_emits_meta_and_frame_deltas() {
        let dir = std::env::temp_dir().join(format!(
            "victory-telemetry-test-{}",
            std::process::id()
        ));
        let path = dir.join("telemetry.jsonl");
        let cfg = GpuConfig::from_lookup(|k| match k {
            "VICTORY_HYBRID_UMA" => Some("1".to_owned()),
            "VICTORY_THIN" => Some("1".to_owned()),
            _ => None,
        });
        let mut w = TelemetryWriter::open(&path, &cfg, 15227).expect("open telemetry");
        w.record_snapshot(
            1,
            CountersSnapshot {
                draws: 100,
                dispatches: 20,
                dropped: 1,
                fast_hits: 40,
                fast_misses: 5,
                dedup_skip: 80,
                dedup_emit: 20,
                vram_used_mb: 1200,
                vram_budget_mb: 15227,
                ram_avail_mb: 14000,
                tier1_bytes: 1024,
                tier2_bytes: 2048,
                tier3_bytes: 4096,
            },
            true,
        );
        w.record_snapshot(
            2,
            CountersSnapshot {
                draws: 260,
                dispatches: 45,
                dropped: 1,
                fast_hits: 140,
                fast_misses: 7,
                dedup_skip: 200,
                dedup_emit: 60,
                ..Default::default()
            },
            false,
        );
        drop(w);

        let contents = std::fs::read_to_string(&path).expect("read telemetry");
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("\"kind\":\"meta\""));
        assert!(lines[0].contains("\"hybrid_uma\":true"));
        assert!(lines[1].contains("\"frame\":1"));
        assert!(lines[1].contains("\"draws\":100"));
        assert!(lines[2].contains("\"frame\":2"));
        assert!(lines[2].contains("\"draws\":160"));
        assert!(lines[2].contains("\"fast_hits\":100"));
        assert!(lines[2].contains("\"dedup_skip\":120"));
        assert!(lines[2].contains("\"vram_used_mb\":1200"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
