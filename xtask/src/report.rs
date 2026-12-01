//! Offline telemetry & screenshot analyzer (`cargo xtask report`).
//!
//! Reads JSONL telemetry produced by `VICTORY_TELEMETRY` and `frame-*.png`
//! captures produced by `VICTORY_CAPTURE`, computes frame-time percentiles,
//! cache/dedup ratios, visual anomaly metrics (black/clipped/magenta pixels,
//! luma variance), and pairwise MAE/PSNR against an optional baseline run.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

#[derive(Debug, Default, Clone)]
struct MetaInfo {
    hybrid_uma: Option<bool>,
    thin: Option<bool>,
    rebar_scratch: Option<bool>,
    upload_queue_mb: Option<u64>,
    gpu_detile: Option<bool>,
    vram_budget_mb: Option<u64>,
}

#[derive(Debug, Default, Clone)]
struct FrameRow {
    frame: u64,
    elapsed_ms: f64,
    frame_ms: f64,
    draws: u64,
    dispatches: u64,
    dropped: u64,
    fast_hits: u64,
    fast_misses: u64,
    dedup_skip: u64,
    dedup_emit: u64,
    vram_used_mb: u64,
    vram_budget_mb: u64,
    ram_avail_mb: u64,
    tier1_bytes: u64,
    tier2_bytes: u64,
    tier3_bytes: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct TelemetrySummary {
    meta: MetaInfo,
    frames: usize,
    duration_s: f64,
    mean_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
    mean_fps: f64,
    low_1pct_fps: f64,
    avg_draws: f64,
    avg_dispatches: f64,
    total_dropped: u64,
    fast_path_pct: Option<f64>,
    dedup_pct: Option<f64>,
    peak_vram_mb: u64,
    budget_vram_mb: u64,
    min_ram_avail_mb: u64,
    tier_mib: [f64; 3],
}

#[derive(Debug, Clone)]
pub(crate) struct DecodedImage {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgb: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct ImageMetrics {
    pub(crate) name: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) mean_luma: f64,
    pub(crate) luma_stddev: f64,
    pub(crate) black_pct: f64,
    pub(crate) clipped_pct: f64,
    pub(crate) magenta_pct: f64,
    pub(crate) flag: &'static str,
}

#[derive(Debug, Clone)]
pub(crate) struct ImageDiff {
    pub(crate) mae: f64,
    pub(crate) psnr_db: f64,
    pub(crate) changed_pct: f64,
}

pub fn run(run_path: &Path, baseline: Option<&Path>, markdown: bool) -> Result<()> {
    let (run_dir, telemetry_file) = resolve_paths(run_path);
    let current_telem = telemetry_file
        .as_deref()
        .filter(|p| p.is_file())
        .map(parse_telemetry)
        .transpose()?
        .flatten();

    let baseline_telem = baseline
        .and_then(|b| resolve_paths(b).1)
        .filter(|p| p.is_file())
        .map(|p| parse_telemetry(&p))
        .transpose()?
        .flatten();

    let mut current_imgs = collect_images(run_dir.as_deref())?;
    current_imgs.sort_by(|a, b| a.0.cmp(&b.0));

    let baseline_imgs: BTreeMap<String, DecodedImage> = if let Some(base) = baseline {
        let (base_dir, _) = resolve_paths(base);
        let mut map = BTreeMap::new();
        for (name, decoded) in collect_images(base_dir.as_deref())? {
            map.insert(name, decoded);
        }
        map
    } else {
        BTreeMap::new()
    };

    if current_telem.is_none() && current_imgs.is_empty() {
        bail!(
            "no telemetry JSONL or frame-*.png screenshots found at {}",
            run_path.display()
        );
    }

    if let Some(ref summary) = current_telem {
        print_telemetry(summary, baseline_telem.as_ref(), markdown);
    }
    if !current_imgs.is_empty() {
        print_images(&current_imgs, &baseline_imgs, markdown);
    }
    Ok(())
}

fn resolve_paths(path: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    if path.is_dir() {
        (Some(path.to_path_buf()), Some(path.join("telemetry.jsonl")))
    } else {
        (path.parent().map(Path::to_path_buf), Some(path.to_path_buf()))
    }
}

fn collect_images(dir: Option<&Path>) -> Result<Vec<(String, DecodedImage)>> {
    let Some(dir) = dir.filter(|d| d.is_dir()) else {
        return Ok(Vec::new());
    };
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("reading capture directory {}", dir.display()))?
        .filter_map(|e| e.ok().map(|d| d.path()))
        .filter(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("png")))
        .collect();
    entries.sort();

    let mut decoded = Vec::new();
    for path in entries {
        let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        match decode_png(&bytes) {
            Ok(img) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "frame.png".into());
                decoded.push((name, img));
            }
            Err(e) => {
                eprintln!("warning: skipping {}: {e}", path.display());
            }
        }
    }
    Ok(decoded)
}

fn parse_flat_json(line: &str) -> BTreeMap<&str, &str> {
    let mut map = BTreeMap::new();
    let trimmed = line.trim();
    let inner = trimmed
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(trimmed);
    for pair in inner.split(',') {
        let Some((k, v)) = pair.split_once(':') else {
            continue;
        };
        let key = k.trim().trim_matches('"');
        let val = v.trim().trim_matches('"');
        map.insert(key, val);
    }
    map
}

fn parse_telemetry(path: &Path) -> Result<Option<TelemetrySummary>> {
    let raw = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut meta = MetaInfo::default();
    let mut rows = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let kv = parse_flat_json(trimmed);
        match kv.get("kind").copied() {
            Some("meta") => {
                meta.hybrid_uma = kv.get("hybrid_uma").and_then(|v| v.parse().ok());
                meta.thin = kv.get("thin").and_then(|v| v.parse().ok());
                meta.rebar_scratch = kv.get("rebar_scratch").and_then(|v| v.parse().ok());
                meta.upload_queue_mb = kv.get("upload_queue_mb").and_then(|v| v.parse().ok());
                meta.gpu_detile = kv.get("gpu_detile").and_then(|v| v.parse().ok());
                meta.vram_budget_mb = kv.get("vram_budget_mb").and_then(|v| v.parse().ok());
            }
            Some("frame") => {
                let g_u64 = |k: &str| kv.get(k).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                let g_f64 = |k: &str| kv.get(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                rows.push(FrameRow {
                    frame: g_u64("frame"),
                    elapsed_ms: g_f64("elapsed_ms"),
                    frame_ms: g_f64("frame_ms"),
                    draws: g_u64("draws"),
                    dispatches: g_u64("dispatches"),
                    dropped: g_u64("dropped"),
                    fast_hits: g_u64("fast_hits"),
                    fast_misses: g_u64("fast_misses"),
                    dedup_skip: g_u64("dedup_skip"),
                    dedup_emit: g_u64("dedup_emit"),
                    vram_used_mb: g_u64("vram_used_mb"),
                    vram_budget_mb: g_u64("vram_budget_mb"),
                    ram_avail_mb: g_u64("ram_avail_mb"),
                    tier1_bytes: g_u64("tier1_bytes"),
                    tier2_bytes: g_u64("tier2_bytes"),
                    tier3_bytes: g_u64("tier3_bytes"),
                });
            }
            _ => {}
        }
    }

    if rows.is_empty() {
        return Ok(None);
    }
    Ok(Some(summarize_telemetry(meta, &rows)))
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn summarize_telemetry(meta: MetaInfo, rows: &[FrameRow]) -> TelemetrySummary {
    let mut times: Vec<f64> = rows
        .iter()
        .map(|r| r.frame_ms)
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .collect();
    times.sort_by(f64::total_cmp);

    let count = rows.len();
    let mean_ms = if times.is_empty() {
        0.0
    } else {
        times.iter().sum::<f64>() / times.len() as f64
    };
    let p50_ms = percentile(&times, 0.50);
    let p95_ms = percentile(&times, 0.95);
    let p99_ms = percentile(&times, 0.99);
    let max_ms = times.last().copied().unwrap_or(0.0);
    let duration_s = rows.last().map_or(0.0, |r| r.elapsed_ms / 1e3);
    let mean_fps = if mean_ms > 0.0 { 1000.0 / mean_ms } else { 0.0 };
    let low_1pct_fps = if p99_ms > 0.0 { 1000.0 / p99_ms } else { 0.0 };

    let total_draws: u64 = rows.iter().map(|r| r.draws).sum();
    let total_dispatches: u64 = rows.iter().map(|r| r.dispatches).sum();
    let total_dropped: u64 = rows.iter().map(|r| r.dropped).sum();
    let fast_hits: u64 = rows.iter().map(|r| r.fast_hits).sum();
    let fast_misses: u64 = rows.iter().map(|r| r.fast_misses).sum();
    let dedup_skip: u64 = rows.iter().map(|r| r.dedup_skip).sum();
    let dedup_emit: u64 = rows.iter().map(|r| r.dedup_emit).sum();

    let fast_path_pct = (fast_hits + fast_misses > 0)
        .then(|| fast_hits as f64 * 100.0 / (fast_hits + fast_misses) as f64);
    let dedup_pct = (dedup_skip + dedup_emit > 0)
        .then(|| dedup_skip as f64 * 100.0 / (dedup_skip + dedup_emit) as f64);

    let peak_vram_mb = rows.iter().map(|r| r.vram_used_mb).max().unwrap_or(0);
    let budget_vram_mb = rows
        .iter()
        .map(|r| r.vram_budget_mb)
        .filter(|&b| b > 0)
        .max()
        .or(meta.vram_budget_mb)
        .unwrap_or(0);
    let min_ram_avail_mb = rows
        .iter()
        .map(|r| r.ram_avail_mb)
        .filter(|&m| m > 0)
        .min()
        .unwrap_or(0);
    let last = rows.last().unwrap();
    let mib = |b: u64| b as f64 / (1 << 20) as f64;

    let _ = rows.first().map(|r| r.frame);
    TelemetrySummary {
        meta,
        frames: count,
        duration_s,
        mean_ms,
        p50_ms,
        p95_ms,
        p99_ms,
        max_ms,
        mean_fps,
        low_1pct_fps,
        avg_draws: total_draws as f64 / count as f64,
        avg_dispatches: total_dispatches as f64 / count as f64,
        total_dropped,
        fast_path_pct,
        dedup_pct,
        peak_vram_mb,
        budget_vram_mb,
        min_ram_avail_mb,
        tier_mib: [
            mib(last.tier1_bytes),
            mib(last.tier2_bytes),
            mib(last.tier3_bytes),
        ],
    }
}

fn delta_pct(cur: f64, base: f64, lower_is_better: bool) -> String {
    if base.abs() < 1e-9 {
        return "-".into();
    }
    let pct = (cur - base) / base * 100.0;
    let good = if lower_is_better { pct <= 0.0 } else { pct >= 0.0 };
    let tag = if good { "better" } else { "worse" };
    format!("{pct:+.1}% ({tag})")
}

fn print_telemetry(cur: &TelemetrySummary, base: Option<&TelemetrySummary>, markdown: bool) {
    let opt_pct = |v: Option<f64>| v.map_or_else(|| "n/a".into(), |x| format!("{x:.1}%"));
    let config_line = format!(
        "Config: hybrid_uma={:?}, thin={:?}, rebar_scratch={:?}, upload_queue_mb={:?}, gpu_detile={:?}",
        cur.meta.hybrid_uma,
        cur.meta.thin,
        cur.meta.rebar_scratch,
        cur.meta.upload_queue_mb,
        cur.meta.gpu_detile
    );

    if markdown {
        println!("### Frame Telemetry Summary\n");
        println!("{config_line}\n");
        if let Some(b) = base {
            println!("| Metric | Current | Baseline | Delta |");
            println!("| --- | ---: | ---: | ---: |");
            println!("| Frames | {} | {} | - |", cur.frames, b.frames);
            println!(
                "| Mean FPS | {:.2} | {:.2} | {} |",
                cur.mean_fps,
                b.mean_fps,
                delta_pct(cur.mean_fps, b.mean_fps, false)
            );
            println!(
                "| 1%-Low FPS (p99) | {:.2} | {:.2} | {} |",
                cur.low_1pct_fps,
                b.low_1pct_fps,
                delta_pct(cur.low_1pct_fps, b.low_1pct_fps, false)
            );
            println!(
                "| Frame Time Mean (ms) | {:.2} | {:.2} | {} |",
                cur.mean_ms,
                b.mean_ms,
                delta_pct(cur.mean_ms, b.mean_ms, true)
            );
            println!(
                "| Frame Time p50 / p95 / p99 (ms) | {:.2} / {:.2} / {:.2} | {:.2} / {:.2} / {:.2} | {} |",
                cur.p50_ms,
                cur.p95_ms,
                cur.p99_ms,
                b.p50_ms,
                b.p95_ms,
                b.p99_ms,
                delta_pct(cur.p95_ms, b.p95_ms, true)
            );
            println!(
                "| Avg Draws / Dispatches | {:.0} / {:.0} | {:.0} / {:.0} | - |",
                cur.avg_draws, cur.avg_dispatches, b.avg_draws, b.avg_dispatches
            );
            println!(
                "| Dropped Draws | {} | {} | - |",
                cur.total_dropped, b.total_dropped
            );
            println!(
                "| Journal Fast-Path / Draw Dedup | {} / {} | {} / {} | - |",
                opt_pct(cur.fast_path_pct),
                opt_pct(cur.dedup_pct),
                opt_pct(b.fast_path_pct),
                opt_pct(b.dedup_pct)
            );
            println!(
                "| Peak VRAM / Budget (MiB) | {} / {} | {} / {} | {} |",
                cur.peak_vram_mb,
                cur.budget_vram_mb,
                b.peak_vram_mb,
                b.budget_vram_mb,
                delta_pct(cur.peak_vram_mb as f64, b.peak_vram_mb as f64, true)
            );
        } else {
            println!("| Metric | Value |");
            println!("| --- | ---: |");
            println!("| Frames | {} ({:.2} s) |", cur.frames, cur.duration_s);
            println!("| Mean FPS / 1%-Low FPS | {:.2} / {:.2} |", cur.mean_fps, cur.low_1pct_fps);
            println!(
                "| Frame Time Mean / p50 / p95 / p99 / Max (ms) | {:.2} / {:.2} / {:.2} / {:.2} / {:.2} |",
                cur.mean_ms, cur.p50_ms, cur.p95_ms, cur.p99_ms, cur.max_ms
            );
            println!(
                "| Avg Draws / Dispatches | {:.0} / {:.0} |",
                cur.avg_draws, cur.avg_dispatches
            );
            println!("| Total Dropped Draws | {} |", cur.total_dropped);
            println!(
                "| Journal Fast-Path / Draw Dedup | {} / {} |",
                opt_pct(cur.fast_path_pct),
                opt_pct(cur.dedup_pct)
            );
            println!(
                "| Peak VRAM / Budget / Min Free RAM (MiB) | {} / {} / {} |",
                cur.peak_vram_mb, cur.budget_vram_mb, cur.min_ram_avail_mb
            );
            println!(
                "| Tier Placement L0 / ReBAR / VRAM (MiB) | {:.1} / {:.1} / {:.1} |",
                cur.tier_mib[0], cur.tier_mib[1], cur.tier_mib[2]
            );
        }
        println!();
    } else {
        println!("=== Frame Telemetry Summary ===");
        println!("{config_line}");
        println!(
            "Frames: {} ({:.2} s) | FPS: {:.2} mean / {:.2} 1%-low",
            cur.frames, cur.duration_s, cur.mean_fps, cur.low_1pct_fps
        );
        println!(
            "Frame time (ms): mean={:.2} p50={:.2} p95={:.2} p99={:.2} max={:.2}",
            cur.mean_ms, cur.p50_ms, cur.p95_ms, cur.p99_ms, cur.max_ms
        );
        println!(
            "Work/frame: {:.0} draws, {:.0} dispatches | dropped={} | fast_path={} | dedup={}",
            cur.avg_draws,
            cur.avg_dispatches,
            cur.total_dropped,
            opt_pct(cur.fast_path_pct),
            opt_pct(cur.dedup_pct)
        );
        println!(
            "Memory (MiB): peak_vram={} / budget={} | min_ram_avail={} | tiers L0={:.1} ReBAR={:.1} VRAM={:.1}",
            cur.peak_vram_mb,
            cur.budget_vram_mb,
            cur.min_ram_avail_mb,
            cur.tier_mib[0],
            cur.tier_mib[1],
            cur.tier_mib[2]
        );
        if let Some(b) = base {
            println!(
                "Baseline delta: mean_fps={} p95_ms={} peak_vram={}",
                delta_pct(cur.mean_fps, b.mean_fps, false),
                delta_pct(cur.p95_ms, b.p95_ms, true),
                delta_pct(cur.peak_vram_mb as f64, b.peak_vram_mb as f64, true)
            );
        }
    }
}

fn print_images(
    imgs: &[(String, DecodedImage)],
    baseline: &BTreeMap<String, DecodedImage>,
    markdown: bool,
) {
    let has_base = imgs.iter().any(|(name, _)| baseline.contains_key(name));
    if markdown {
        println!("### Captured Screenshot Analysis\n");
        if has_base {
            println!("| File | Size | Mean Luma | StdDev | Black % | Clipped % | Magenta % | Status | MAE | PSNR (dB) |");
            println!("| --- | --- | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |");
        } else {
            println!("| File | Size | Mean Luma | StdDev | Black % | Clipped % | Magenta % | Status |");
            println!("| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |");
        }
    } else {
        println!("=== Captured Screenshot Analysis ({} PNGs) ===", imgs.len());
    }

    for (name, img) in imgs {
        let m = analyze_image(name, img);
        let diff = baseline
            .get(name)
            .filter(|b| b.width == img.width && b.height == img.height)
            .map(|b| diff_images(img, b));
        if markdown {
            if let Some(d) = diff {
                println!(
                    "| {} | {}x{} | {:.1} | {:.1} | {:.1}% | {:.1}% | {:.2}% | {} | {:.2} | {:.2} |",
                    m.name,
                    m.width,
                    m.height,
                    m.mean_luma,
                    m.luma_stddev,
                    m.black_pct,
                    m.clipped_pct,
                    m.magenta_pct,
                    m.flag,
                    d.mae,
                    d.psnr_db
                );
            } else if has_base {
                println!(
                    "| {} | {}x{} | {:.1} | {:.1} | {:.1}% | {:.1}% | {:.2}% | {} | - | - |",
                    m.name,
                    m.width,
                    m.height,
                    m.mean_luma,
                    m.luma_stddev,
                    m.black_pct,
                    m.clipped_pct,
                    m.magenta_pct,
                    m.flag
                );
            } else {
                println!(
                    "| {} | {}x{} | {:.1} | {:.1} | {:.1}% | {:.1}% | {:.2}% | {} |",
                    m.name,
                    m.width,
                    m.height,
                    m.mean_luma,
                    m.luma_stddev,
                    m.black_pct,
                    m.clipped_pct,
                    m.magenta_pct,
                    m.flag
                );
            }
        } else {
            let diff_str = diff.map_or_else(String::new, |d| {
                format!(
                    " | MAE={:.2} PSNR={:.2}dB changed={:.1}%",
                    d.mae, d.psnr_db, d.changed_pct
                )
            });
            println!(
                "{} ({}x{}): luma={:.1} std={:.1} black={:.1}% clipped={:.1}% magenta={:.2}% [{}]{diff_str}",
                m.name,
                m.width,
                m.height,
                m.mean_luma,
                m.luma_stddev,
                m.black_pct,
                m.clipped_pct,
                m.magenta_pct,
                m.flag
            );
        }
    }
}

pub(crate) fn analyze_image(name: &str, img: &DecodedImage) -> ImageMetrics {
    let pixels = (img.width as usize) * (img.height as usize);
    if pixels == 0 || img.rgb.len() < pixels * 3 {
        return ImageMetrics {
            name: name.to_owned(),
            width: img.width,
            height: img.height,
            mean_luma: 0.0,
            luma_stddev: 0.0,
            black_pct: 100.0,
            clipped_pct: 0.0,
            magenta_pct: 0.0,
            flag: "EMPTY",
        };
    }
    let mut sum = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut black = 0usize;
    let mut clipped = 0usize;
    let mut magenta = 0usize;

    for px in img.rgb.chunks_exact(3) {
        let (r, g, b) = (f64::from(px[0]), f64::from(px[1]), f64::from(px[2]));
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        sum += luma;
        sum_sq += luma * luma;
        if luma < 8.0 {
            black += 1;
        } else if luma > 248.0 {
            clipped += 1;
        }
        if px[0] > 200 && px[1] < 60 && px[2] > 200 {
            magenta += 1;
        }
    }
    let n = pixels as f64;
    let mean = sum / n;
    let variance = (sum_sq / n - mean * mean).max(0.0);
    let stddev = variance.sqrt();
    let black_pct = black as f64 * 100.0 / n;
    let clipped_pct = clipped as f64 * 100.0 / n;
    let magenta_pct = magenta as f64 * 100.0 / n;

    let flag = if black_pct >= 98.0 {
        "BLACK_FRAME"
    } else if magenta_pct >= 0.5 {
        "MAGENTA_ARTIFACT"
    } else if stddev < 1.5 {
        "FLAT_FRAME"
    } else if clipped_pct >= 50.0 {
        "OVEREXPOSED"
    } else {
        "OK"
    };

    ImageMetrics {
        name: name.to_owned(),
        width: img.width,
        height: img.height,
        mean_luma: mean,
        luma_stddev: stddev,
        black_pct,
        clipped_pct,
        magenta_pct,
        flag,
    }
}

pub(crate) fn diff_images(a: &DecodedImage, b: &DecodedImage) -> ImageDiff {
    let pixels = (a.width as usize) * (a.height as usize);
    if pixels == 0 {
        return ImageDiff {
            mae: 0.0,
            psnr_db: 99.0,
            changed_pct: 0.0,
        };
    }
    let mut abs_err = 0u64;
    let mut sq_err = 0u64;
    let mut changed = 0usize;

    for (pa, pb) in a.rgb.chunks_exact(3).zip(b.rgb.chunks_exact(3)) {
        let mut max_c = 0i32;
        for c in 0..3 {
            let d = i32::from(pa[c]) - i32::from(pb[c]);
            abs_err += d.unsigned_abs() as u64;
            sq_err += (d * d) as u64;
            max_c = max_c.max(d.abs());
        }
        if max_c > 4 {
            changed += 1;
        }
    }
    let channels = (pixels * 3) as f64;
    let mae = abs_err as f64 / channels;
    let mse = sq_err as f64 / channels;
    let psnr_db = if mse <= 1e-12 {
        99.0
    } else {
        20.0 * 255.0f64.log10() - 10.0 * mse.log10()
    };
    ImageDiff {
        mae,
        psnr_db,
        changed_pct: changed as f64 * 100.0 / pixels as f64,
    }
}

/// Decodes an 8-bit RGB or RGBA non-interlaced PNG image into packed RGB bytes.
pub(crate) fn decode_png(data: &[u8]) -> Result<DecodedImage> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if data.len() < 8 || &data[..8] != SIG {
        bail!("not a PNG signature");
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut idat = Vec::new();
    let mut saw_ihdr = false;

    while pos + 12 <= data.len() {
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into()?) as usize;
        let kind = &data[pos + 4..pos + 8];
        let payload_start = pos + 8;
        let payload_end = payload_start
            .checked_add(len)
            .filter(|&e| e + 4 <= data.len())
            .context("truncated PNG chunk")?;
        let payload = &data[payload_start..payload_end];
        match kind {
            b"IHDR" => {
                if payload.len() != 13 {
                    bail!("invalid IHDR length");
                }
                width = u32::from_be_bytes(payload[0..4].try_into()?);
                height = u32::from_be_bytes(payload[4..8].try_into()?);
                let bit_depth = payload[8];
                color_type = payload[9];
                let compression = payload[10];
                let filter = payload[11];
                let interlace = payload[12];
                if bit_depth != 8
                    || (color_type != 2 && color_type != 6)
                    || compression != 0
                    || filter != 0
                    || interlace != 0
                {
                    bail!(
                        "unsupported PNG format depth={bit_depth} color={color_type} interlace={interlace}"
                    );
                }
                saw_ihdr = true;
            }
            b"IDAT" => idat.extend_from_slice(payload),
            b"IEND" => break,
            _ => {}
        }
        pos = payload_end + 4;
    }

    if !saw_ihdr || width == 0 || height == 0 {
        bail!("missing IHDR or empty PNG dimensions");
    }
    let bpp = if color_type == 6 { 4 } else { 3 };
    let stride = (width as usize) * bpp;
    let expected = (stride + 1) * (height as usize);
    let raw = inflate_zlib(&idat, expected).context("decompressing PNG IDAT")?;

    let mut prev_row = vec![0u8; stride];
    let mut cur_row = vec![0u8; stride];
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);

    for y in 0..height as usize {
        let line = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        let filter = line[0];
        let src = &line[1..];
        for i in 0..stride {
            let a = if i >= bpp { cur_row[i - bpp] } else { 0 };
            let b = prev_row[i];
            let c = if i >= bpp { prev_row[i - bpp] } else { 0 };
            let recon = match filter {
                0 => src[i],
                1 => src[i].wrapping_add(a),
                2 => src[i].wrapping_add(b),
                3 => src[i].wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => src[i].wrapping_add(paeth(a, b, c)),
                other => bail!("unsupported PNG row filter {other}"),
            };
            cur_row[i] = recon;
        }
        if bpp == 3 {
            rgb.extend_from_slice(&cur_row);
        } else {
            for px in cur_row.chunks_exact(4) {
                rgb.extend_from_slice(&px[..3]);
            }
        }
        prev_row.copy_from_slice(&cur_row);
    }

    Ok(DecodedImage { width, height, rgb })
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i32::from(a), i32::from(b), i32::from(c));
    let p = ia + ib - ic;
    let pa = (p - ia).abs();
    let pb = (p - ib).abs();
    let pc = (p - ic).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn inflate_zlib(compressed: &[u8], expected: usize) -> Result<Vec<u8>> {
    let mut state = zlib_rs::Inflate::new(true, 15);
    let mut out = vec![0u8; expected];
    let (mut in_pos, mut out_pos) = (0usize, 0usize);
    loop {
        if out_pos == expected {
            let mut extra = [0u8; 1];
            let status = state
                .decompress(
                    &compressed[in_pos..],
                    &mut extra,
                    zlib_rs::InflateFlush::NoFlush,
                )
                .map_err(|e| anyhow::anyhow!("zlib inflate error: {e:?}"))?;
            if status == zlib_rs::Status::StreamEnd && state.total_out() as usize == expected {
                return Ok(out);
            }
            bail!("unexpected trailing PNG data or size mismatch");
        }
        let status = state
            .decompress(
                &compressed[in_pos..],
                &mut out[out_pos..],
                zlib_rs::InflateFlush::NoFlush,
            )
            .map_err(|e| anyhow::anyhow!("zlib inflate error: {e:?}"))?;
        let next_in = state.total_in() as usize;
        let next_out = state.total_out() as usize;
        match status {
            zlib_rs::Status::StreamEnd => {
                if next_out != expected {
                    bail!("PNG decoded {next_out} bytes, expected {expected}");
                }
                return Ok(out);
            }
            zlib_rs::Status::Ok if next_in != in_pos || next_out != out_pos => {
                in_pos = next_in;
                out_pos = next_out;
            }
            zlib_rs::Status::Ok | zlib_rs::Status::BufError => {
                bail!("truncated zlib stream in PNG");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_png(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
        let row = w as usize * 3;
        let mut raw = Vec::with_capacity((row + 1) * h as usize);
        for line in rgb.chunks_exact(row) {
            raw.push(0);
            raw.extend_from_slice(line);
        }
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend(w.to_be_bytes());
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        push_chunk(&mut png, b"IHDR", &ihdr);
        let mut compressed = vec![0u8; zlib_rs::compress_bound(raw.len())];
        let (idat, rc) =
            zlib_rs::compress_slice(&mut compressed, &raw, zlib_rs::DeflateConfig::new(3));
        assert_eq!(rc, zlib_rs::ReturnCode::Ok);
        push_chunk(&mut png, b"IDAT", idat);
        push_chunk(&mut png, b"IEND", &[]);
        png
    }

    fn push_chunk(dst: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
        dst.extend((payload.len() as u32).to_be_bytes());
        let start = dst.len();
        dst.extend(kind);
        dst.extend(payload);
        let mut crc = !0u32;
        for &b in &dst[start..] {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
            }
        }
        dst.extend((!crc).to_be_bytes());
    }

    #[test]
    fn telemetry_summary_computes_percentiles_and_ratios() {
        let dir = std::env::temp_dir().join(format!("xtask-report-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("telemetry.jsonl");
        let jsonl = concat!(
            "{\"kind\":\"meta\",\"hybrid_uma\":true,\"thin\":true,\"rebar_scratch\":true,\"upload_queue_mb\":4,\"gpu_detile\":true,\"vram_budget_mb\":15227}\n",
            "{\"kind\":\"frame\",\"frame\":1,\"elapsed_ms\":10.0,\"frame_ms\":10.0,\"draws\":1000,\"dispatches\":100,\"dropped\":0,\"fast_hits\":80,\"fast_misses\":20,\"dedup_skip\":500,\"dedup_emit\":500,\"vram_used_mb\":4000,\"vram_budget_mb\":15227,\"ram_avail_mb\":14000,\"tier1_bytes\":1048576,\"tier2_bytes\":2097152,\"tier3_bytes\":4194304}\n",
            "{\"kind\":\"frame\",\"frame\":2,\"elapsed_ms\":30.0,\"frame_ms\":20.0,\"draws\":1200,\"dispatches\":120,\"dropped\":1,\"fast_hits\":90,\"fast_misses\":10,\"dedup_skip\":750,\"dedup_emit\":250,\"vram_used_mb\":4500,\"vram_budget_mb\":15227,\"ram_avail_mb\":13500,\"tier1_bytes\":1048576,\"tier2_bytes\":2097152,\"tier3_bytes\":4194304}\n"
        );
        fs::write(&path, jsonl).unwrap();
        let summary = parse_telemetry(&path).unwrap().unwrap();
        assert_eq!(summary.frames, 2);
        assert!((summary.mean_ms - 15.0).abs() < 0.01);
        assert_eq!(summary.total_dropped, 1);
        assert_eq!(summary.peak_vram_mb, 4500);
        assert_eq!(summary.min_ram_avail_mb, 13500);
        assert!((summary.fast_path_pct.unwrap() - 85.0).abs() < 0.01);
        assert!((summary.dedup_pct.unwrap() - 62.5).abs() < 0.01);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_roundtrip_anomaly_and_diff_detection() {
        let mut rgb = Vec::with_capacity(4 * 4 * 3);
        for i in 0..16u8 {
            rgb.extend_from_slice(&[i * 15, i * 10, i * 5]);
        }
        let encoded = make_test_png(4, 4, &rgb);
        let decoded = decode_png(&encoded).unwrap();
        assert_eq!(decoded.width, 4);
        assert_eq!(decoded.height, 4);
        assert_eq!(decoded.rgb, rgb);
        let metrics = analyze_image("test.png", &decoded);
        assert_eq!(metrics.flag, "OK");

        // All magenta image triggers MAGENTA_ARTIFACT
        let magenta_rgb = [255u8, 0, 255].repeat(16);
        let magenta = decode_png(&make_test_png(4, 4, &magenta_rgb)).unwrap();
        assert_eq!(analyze_image("m.png", &magenta).flag, "MAGENTA_ARTIFACT");
        let d = diff_images(&decoded, &magenta);
        assert!(d.mae > 50.0);
        assert!(d.changed_pct > 90.0);
    }
}
