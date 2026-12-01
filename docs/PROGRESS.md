# victory-rtx Progress Log

Chronological engineering log for `d:\victory-rtx`.

---

## 2026-11-30 — Phase 0 Start: Fork & Documentation Initialization
- Cloned `d:\foxhound` (`7281175`) to `d:\victory-rtx`.
- Configured remotes: `upstream` → `d:\foxhound`, `vi-nvidia` → `d:\VIctory-NVIDIA` (fetched).
- Machine profile recorded: Windows 11 Pro 26300, Intel Core i5-12600KF (6 cores / 12 threads), ~27 GB physical RAM + 4 GB pagefile (~31 GB commit), NVIDIA GeForce RTX 5070 Ti (driver `32.0.16.1088`), Rust `1.100.1`.
- Build target directory kept on `C:\victory-rtx-target` via `CARGO_TARGET_DIR` (outside repo) to keep `D:` free space healthy.
- Created tracking docs: `docs/ROADMAP.md`, `docs/PROGRESS.md`, `docs/ARCHITECTURE-RTX.md`, `docs/BENCHMARKS.md`.
- Next: verify baseline builds (`release` & `diag`), baseline test suites, and run RTX 5070 Ti D3D12/Streamline capability probes.

## 2026-11-30 — Phase 0 Baseline Tests & RTX 5070 Ti Hardware Probes
- Built `release` and `diag` profiles cleanly and ran all workspace tests (`1,126 passed`, `0 failed`).
- Added `crates/victory-gpu/examples/rtx_probe.rs` and ran `upscaler-check --device`, `gpu_copy_probe`, `upload_heap_probe`, and `rtx_probe` on the RTX 5070 Ti.
- Verified:
  - Streamline `2.14.16` + DLSS SR/FG `310.9.16` + Reflex active.
  - `RaytracingTier = 12` (DXR `RayQuery` supported), `MeshShaderTier = 10`, `EnhancedBarriers = true`, `GPUUploadHeap (ReBAR) = true` (`10.6 GB/s` CPU write, `0.01 GB/s` CPU read).
  - `OpenExistingHeapFromAddress1` and `OpenExistingHeapFromFileMapping(SEC_COMMIT)` both pass hardware GPU read/write verification (`29.4 GB/s` GPU pull from `SEC_COMMIT` mapping); `CrossAdapterRowMajorTextureSupported = false` (buffers only).
- Next: cherry-pick the 4 proven `VIctory-NVIDIA` optimizations (`108a897`, `e179a70`, `e1dc770`, `6da6be5`+`ef87380`+`cf9a417`).

## 2026-11-30 — Phase 0 Complete: VIctory-NVIDIA Cherry-Picks Integrated
- Cherry-picked `108a897` (`47abf16` — XMem physical page-ID recycling before 21-bit overflow): `victory-hle` 179 lib + 1 integration passed.
- Cherry-picked `e179a70` (`31fda73` — `VICTORY_REFRESH_LOCKLESS` epoch-validated texture reads): `victory-gpu` 471 passed.
- Cherry-picked `e1dc770` (`ba639b4` — `gpudetile.rs` + `victory-formats` detile tables): resolved minor `lib.rs` conflict; `victory-formats` 44 passed (`detile_params_address_every_element_as_offset_does`), `victory-gpu` 472 passed (`the_card_detiles_as_the_cpu_does`), `clippy -D warnings` clean.
- Cherry-picked `6da6be5`, `ef87380`, `cf9a417` (`be727b0`, `c3ee622`, `b017d5a` — `host/upq.rs` size-gated fenced `COPY` queue uploads): adapted cleanly to `foxhound`'s `card_take` / `card_record` split and `send.rs` GPU VA handling; `victory-gpu` 475 passed, `clippy -D warnings` clean.
- Phase 0 complete! Moving to Phase 1 (Architectural Cleanup & Modular Decomposition).
