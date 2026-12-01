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

### Live Visual Inspection Notes (`phase3-hybrid` & `phase3-hybrid-thin`)

- **`frame-1.png` – `frame-160.png`**: Expected initial splash/pre-swapchain black frames (`BLACK_FRAME`, 0 dropped draws).
- **`frame-240.png` – `frame-1380.png` (`phase3-hybrid`) & `frame-176.png` – `frame-688.png` (`phase3-hybrid-thin`)**: Direct inspection of PNG captures confirmed clean dark slate UI backdrop with sharp white `ACCOUNT PICKER (Y) PLAYER (A)` button prompt at bottom-right (`0.1%` black, `0.1%` bright text highlights, `0.00%` magenta/NaN artifacts).
- **Feedback-Loop Finding**: Automated runs idle on the Xbox `Account Picker` prompt without simulated `A`-button input, keeping draw complexity at ~9–11 draws/frame. Phase 4 live testing should optionally send an `A` input or drive saved/replay 3D scenes to capture world geometry & Streamline upscaling visuals.

---

## Known Visual Artifacts & Fix Queue

1. **Dynamic BVH Compacted-Size Readback Overlap** *(Targeted in Phase 5)*:
   Emulated compute BVH builds currently overlap dynamic scratch/compacted-size buffers on discrete VRAM shadows. Phase 5 routes compacted-size readbacks through Tier 1 (`DirectL0`) and lifts RT queries to DXR `RayQuery`.
2. **MSAA / Render-Target State & Missing Shader Artifacts** *(Inspected after first live screenshot run)*:
   To be triaged from actual `frame-*.png` captures during Phase 3.4 / Phase 4.
