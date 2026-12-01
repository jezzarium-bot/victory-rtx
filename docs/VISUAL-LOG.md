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
| Pending Phase 3.4 | `phase3-hybrid` | TBD | `--profile diag`, `VICTORY_HYBRID_UMA=1` | - | Scheduled | Live smoke + screenshot baseline capture |

---

## Known Visual Artifacts & Fix Queue

1. **Dynamic BVH Compacted-Size Readback Overlap** *(Targeted in Phase 5)*:
   Emulated compute BVH builds currently overlap dynamic scratch/compacted-size buffers on discrete VRAM shadows. Phase 5 routes compacted-size readbacks through Tier 1 (`DirectL0`) and lifts RT queries to DXR `RayQuery`.
2. **MSAA / Render-Target State & Missing Shader Artifacts** *(Inspected after first live screenshot run)*:
   To be triaged from actual `frame-*.png` captures during Phase 3.4 / Phase 4.
