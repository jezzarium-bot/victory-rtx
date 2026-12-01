# Visual Progression & Artifact Log (`victory-rtx`)

Tracks visual output, screenshot regression metrics, and rendering artifact fixes across milestones using `VICTORY_CAPTURE`, `VICTORY_CAPTURE_WORLD=1`, `VICTORY_CAPTURE_EVERY=<N>`, and `cargo xtask report`.

> [!NOTE]
> All raw captures (`telemetry.jsonl`, `frame-*.png`, logs) are stored outside the repository at `C:\victory-rtx-runs\<timestamp>-<label>\` per [asset-policy.md](asset-policy.md). Summaries, metrics, and visual inspection findings are recorded here.

---

## Automated Screenshot Quality Checks (`cargo xtask report`)

Every captured PNG (`frame-*.png`) is automatically decoded and checked for:
- **Mean Luma & StdDev**: Detects black frames (`BLACK_FRAME`, >= 98% pixels with luma < 8) and frozen/solid passes (`FLAT_FRAME`, stddev < 1.5).
- **Clipped White %**: Highlights blown-out HDR/tonemap issues (`OVEREXPOSED`, >= 50% pixels > 248 luma).
- **Magenta Artifact %**: Flags uninitialized/missing-shader/NaN fallback colors (`R > 200, G < 60, B > 200`, threshold >= 0.5%).
- **Baseline Regression Diff**: Computes pixel `MAE`, `PSNR (dB)`, and `Changed %` against matched frames in `--baseline`.

---

## Visual Run Log

| Date | Label | Commit | Flags | Frames Captured | Status / Summary | Key Observations |
| --- | --- | --- | --- | ---: | --- | --- |
| 2026-11-30 | `phase3-hybrid` | `1e6e579` + Phase 3.4 | `--profile diag`, `VICTORY_HYBRID_UMA=1` | 1,380 frames (`960x540` PNGs) | **OK** (`0` dropped draws, `0.00%` magenta) | Clean boot through black loading (`frames 1..160`) into `ACCOUNT PICKER (Y) PLAYER (A)` UI (`mean_luma=33.2`, `std=8.2`). Sharp glyph/button rendering. |
| 2026-11-30 | `phase3-hybrid-thin` | `1e6e579` + Phase 3.4 | `--profile diag`, `VICTORY_HYBRID_UMA=1`, `VICTORY_THIN=1` | 690 frames (`960x540` PNGs) | **OK** (`MAE=0.00`, `PSNR=99.00 dB` steady state) | Reached Account Picker UI ~48 frames earlier (`frame-176`); pixel-identical output (`frames 240..688`), 1%-low FPS improved `+4.2%`. |
| 2026-11-30 | `phase3-3d-story` | `32f5ddb` | `--profile diag`, `HYBRID_UMA=1`, `THIN=1`, `-AutoStory` | 1,440 frames (`960x540` PNGs, 90 s) | **OK** (entered 3D cutscene at frame ~1427) | `VICTORY_AUTO_INPUT` cleanly navigated Account Picker → Leonida splash (`frame-480`) → `R*` splash (`frame-630`) → Lucia loading art (`frame-1080`) → 3D car interior cutscene (`frame-1431`, sunset light + depth bokeh). |
| 2026-12-01 | `phase4-3d-story` | `c10d12d` | `--profile diag`, `HYBRID_UMA=1`, `THIN=1`, `-AutoStory` | 1,500 frames (`960x540` PNGs, 120 s) | **OK** (deep 3D prison-office character scene) | Reached Lucia 3D character interior cutscene (`frame-1470`..`frame-1503`, `0.00%` magenta); exposed blocky surface patches & facial vertex/shader artifacts for follow-up triage. |
| 2026-12-01 | `fix-3d-5min` | `fix-patch` | `--profile diag`, `series-x` (`1440p`), `DLSS=quality`, `HYBRID_UMA=1`, `THIN=1`, `-AutoStory` | 5,370 frames (`1280x720` PNGs, 300 s) | **CLEAN** (`0.00%` magenta; artifacts resolved) | Fixed `<1 MiB` `WC_BAR` write-back bypass + `port_constants` PCIe/skinning race + `bury()` pool thrash; Lucia's face (`frame-2400`), officers (`frame-1504`), coastal truck (`frame-3600`), and boat (`frame-5320`) all render cleanly with `18.50` mean / `6.12` 1%-low FPS even in `diag`. |

### Live Visual Inspection Notes (`phase3-hybrid`, `phase3-3d-story`, `phase4-3d-story`, & `fix-3d-5min`)

- **`frame-1.png` – `frame-160.png`**: Expected initial splash/pre-swapchain black frames (`BLACK_FRAME`, 0 dropped draws).
- **`frame-240.png` – `frame-1380.png` (`phase3-hybrid`) & `frame-176.png` – `frame-688.png` (`phase3-hybrid-thin`)**: Direct inspection of PNG captures confirmed clean dark slate UI backdrop with sharp white `ACCOUNT PICKER (Y) PLAYER (A)` button prompt at bottom-right (`0.1%` black, `0.1%` bright text highlights, `0.00%` magenta/NaN artifacts).
- **Feedback-Loop Finding (`phase3-hybrid`)**: Automated runs without input idle on the Xbox `Account Picker` prompt (~9–11 draws/frame). Added `VICTORY_AUTO_INPUT` + `-AutoStory` (`32f5ddb`).
- **`phase3-3d-story` (90 s Story Mode Entry)**:
  - Verified full automated navigation through `frame-480.png` (Leonida splash), `frame-630.png` (`R*` neon logo — intentional 0.12% glow), `frame-1080.png` (Lucia loading screen), into **real 3D world geometry at `frame-1431.png`** (3D vehicle interior silhouette + warm sunset bokeh lighting, `0.00%` magenta).
- **`phase4-3d-story` (120 s Deep 3D Cutscene Validation)**:
  - Progressed into the Lucia prison-office 3D cutscene (`frame-1470.png`: interior door handle, chair, sunlit window; `frame-1500.png` / `frame-1503.png`: close-up of Lucia's hair strands, left eye, shoulders, and warm scene lighting) at `0.00%` magenta across all inspected frames, with `VramBudget` holding peak VRAM at `14,058 / 15,227 MiB` and free RAM at `3,076 MiB` minimum without crashing.
  - Visual artifacts identified from `frame-1470.png` & `frame-1503.png` (recorded in Issue #2 below): blocky/dithered wall & window texture patches in `frame-1470` and radiating vertex-fan streaks + colored facet blocks on half of Lucia's face in `frame-1500`/`frame-1503` (correlating with `44,697` initial PSO warmup / skipped resolve passes).

---

## Known Visual Artifacts & Fix Queue

1. **Dynamic BVH Compacted-Size Readback Overlap** *(Targeted in Phase 5)*:
   Emulated compute BVH builds currently overlap dynamic scratch/compacted-size buffers on discrete VRAM shadows. Phase 5 routes compacted-size readbacks through Tier 1 (`DirectL0`) and lifts RT queries to DXR `RayQuery`.
2. **Deep 3D Character & Surface Artifacts (`phase4-3d-story` → FIXED in `fix-3d-5min`)**:
   - **Root causes fixed**: (1) `PlacementTier::RebarRing` in `shadow/vram.rs` bypassed `VICTORY_WC_BAR_MIN_KB` and placed `< 1 MiB` write-combined buffers (exposure/lighting/skinning) into `GPU_UPLOAD` without GPU→CPU write-back; (2) `VICTORY_PORT_CONSTANTS=1` defaulted on under `VICTORY_HYBRID_UMA=1`, exposing the 174 MiB graphics heap to un-synchronized CPU reads racing with GPU skinning writes.
   - **Verified fixed (`fix-3d-5min`, 5 minutes Series X 1440p + DLSS Quality)**: Inspected `frame-1504.png` (police car & officers), `frame-2400.png` (Lucia close-up), `frame-3600.png` (coastal truck), and `frame-5320.png` (boat scene) — blocky wall tiles, colored patches, and radiating facial streaks are completely eliminated.
