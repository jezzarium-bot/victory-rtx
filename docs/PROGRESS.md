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

## 2026-11-30 — Phase 1 Complete: Modular `victory-gpu` Architecture & Phase 2 Hooks
- **`6f6a20d` — Centralized Configuration (`config.rs`)**: Consolidated scattered `OnceLock`/`env::var` switches across 20+ modules into typed [`GpuConfig`](../crates/victory-gpu/src/config.rs) (`SubmitConfig`, `MemoryConfig`, `DirtyConfig`, `TextureConfig`, `RtConfig`, `DiagConfig`) with unit tests for defaults, dependent constraints, `VICTORY_UPLOAD_QUEUE`, and `VICTORY_WIDE_REFRESH`; verified `victory-gpu` `478 passed; 0 failed` (`38 ignored`), `clippy -D warnings`, and `diag`.
- **`8b1d869` — Dirty Memory Subsystem (`dirty/`)**: Decomposed `watch.rs` (~5,903 lines → 14-line facade) into `dirty/mod.rs` (50 lines), `dirty/journal.rs` (347), `dirty/write_watch.rs` (795), `dirty/guard_pages.rs` (1,930), `dirty/aliasing.rs` (684), and `dirty/tests.rs` (2,164); `478 passed; 0 failed`, `clippy -D warnings`, `diag` clean.
- **`92f2033` — Shadow UMA Subsystem (`shadow/`)**: Decomposed `shadow.rs` (7,292 → 398 lines) into `shadow/vram.rs` (2,248), `shadow/refresh.rs` (1,366), `shadow/readback.rs` (1,741), `shadow/tests.rs` (1,533), plus Phase 2 foundation modules `shadow/policy.rs` (143 lines, `PlacementTier::{DirectL0, RebarRing, VramShadow}` + `AccessStats` + 5 unit tests) and `shadow/rebar.rs` (204 lines, `RebarRing` fence-retired ring allocator arithmetic + 4 unit tests); `487 passed; 0 failed`, `clippy -D warnings`, `diag` clean.
- **`d32e611` — Host Backend Submodules (`host/`)**: Decomposed `host.rs` (13,430 → 412 lines) alongside existing `host/*` modules into `host/retire.rs` (893), `host/device.rs` (2,443), `host/budget.rs` (840), `host/late.rs` (1,817), `host/submit.rs` (3,779), `host/record.rs` (2,070), and `host/tests.rs` (1,376); `487 passed; 0 failed`, `clippy -D warnings`, `diag` clean.
- **`fe456de` — Draw Pipeline Submodules (`draw/`)**: Decomposed `draw.rs` (6,720 → 1,137 lines) into `draw/bakes.rs` (717), `draw/bindless.rs` (1,488), `draw/descriptors.rs` (2,974), and `draw/tests.rs` (547); full workspace verification passed: `victory-gpu` **487 passed, 0 failed** (`38 ignored`), `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings across all crates), `cargo check --profile diag -p victory --features diagnostics` (0 errors/warnings), `cargo xtask policy` (`320 files ok`).
- Next: Phase 1 checkpoint review, then Phase 2 (3-Tier Hybrid Windows UMA implementation).

## 2026-11-30 — Phase 2 Complete: 3-Tier Hybrid Windows UMA Architecture
- **`6941404` — Typed Config & Policy Hysteresis (`config.rs`, `shadow/policy.rs`)**: Added `VICTORY_HYBRID_UMA` (defaults `rebar_scratch=true`, `rebar_ring_mb=128`, `upload_queue=4 MiB`, `gpu_detile=1`, `port_constants=true` with explicit overrides), lock-free `AccessTracker`, hysteresis migration rules (`PlacementTier::recommend_migration`), and `TierMetrics`.
- **`e9fd75b` — Tier 2 ReBAR Ring & Scratch (`shadow/rebar.rs`, `host/budget.rs`, `host/retire.rs`)**: Implemented `DeviceRebarRing` over `D3D12_HEAP_TYPE_GPU_UPLOAD` with `bury()` fence retirement (`retire_global_rebar`), ReBAR-backed `HostList` scratch chunks in `take_chunk`, and live RTX 5070 Ti GPU wrap-around + bit-exact readback test (`device_rebar_ring_uploads_wraps_and_reads_back_bit_exact`); `victory-gpu` 491 passed.
- **`230e27a` — Tier 1 Safe `SEC_COMMIT` & Unified Routing (`xmem.rs`, `shadow/vram.rs`)**: Added `section_commit_limit_bytes` in `xmem.rs` (256 MiB safe Windows cap under `VICTORY_HYBRID_UMA=1` with automatic `SEC_RESERVE` retry) + 4 unit tests, and unified buffer routing in `allocate_shadow_buffer` via `PlacementTier::select`; `victory-hle` 185 passed, `victory-gpu` 491 passed, workspace `clippy -D warnings` & `diag` clean.
- **Hardware Benchmark (`examples/uma_bench.rs`)**: Verified bit-exact RTX 5070 Ti transfers across Tier 1 (`DirectL0` 64 MiB pull `14.41 GB/s`), Tier 2 (`RebarRing` `10.65 GB/s` CPU write / `24.03 GB/s` GPU read with zero staging hop), and Tier 3 (`UPLOAD` + `DEFAULT` VRAM via async `COPY` queue). (`9b15e70`)
- Pushed `main` to GitHub (`https://github.com/jezzarium-bot/victory-rtx`).

## 2026-11-30 — Phase 3 Complete: Telemetry Feedback Loop, Sharded Journal, Parallel Recorders & Draw Cache
- **`5dcefe6` — Telemetry & Visual Regression Suite**: Added opt-in JSONL per-frame exporter (`crates/victory-gpu/src/telemetry.rs`), `VICTORY_CAPTURE_EVERY=<N>` in `capture.rs`, offline analyzer `cargo xtask report` (`xtask/src/report.rs` computing FPS/frame-time percentiles, cache hit rates, pure-Rust PNG anomaly checks, and MAE/PSNR diffs), [`scripts/capture-run.ps1`](../scripts/capture-run.ps1), and [`docs/VISUAL-LOG.md`](VISUAL-LOG.md).
- **`c0e8cef` — 64-Shard Dirty Journal (`dirty/`)**: Replaced global `RwLock<Journal>` bottleneck with 64 cache-line-aligned 4 MiB address-bucket shards (`ShardSlot` + `AtomicU64 max_write` lock-free clean-range skip) separated cleanly from `AHEAD`; `victory-gpu` `495 passed; 0 failed`.
- **`7f5daf9` — `CommandRecorderPool` & `TL_WORDS`**: Added fence-gated reusable `CommandRecorderPool` (`host/recorder_pool.rs`, hooked into `host/retire.rs::bury()`) and thread-local `TL_WORDS` stream cache (`list/thin.rs`); live RTX 5070 Ti multi-threaded test passed (`497 passed; 0 failed`).
- **`1e6e579` — `DynamicSlotPool` & `BindCache`/`IaCache`**: Replaced 384 KiB `Vec<bool>` dynamic descriptor scan with 48 KiB 64-bit bitset `DynamicSlotPool` (`descriptor/host.rs`, oracle-tested over 10k randomized ops), coordinated `VICTORY_SPANS_QUICK` under `VICTORY_HYBRID_UMA=1`, and added inline per-draw root/IA binding deduplication (`draw/cache.rs`); `victory-gpu` `499 passed; 0 failed`.
- **Phase 3 Benchmarks & Live Visual Baseline**: `examples/cpu_bench.rs` measured `25.09 Mops/s` (1T) / `19.21 Mops/s` (8T) 100% lock-free journal checks, `2.31x` multi-threaded D3D12 recording scaling (`38,484 lists/s` at 6 threads), `7.2–10.0 ns` dynamic slot allocs, and `87.5%` D3D12 bind dedup; live timed capture (`scripts/capture-run.ps1`) recorded `99.6–99.8%` journal fast-path hit rate, `0` dropped draws, and `PSNR=99.00 dB` pixel parity on the rendered UI frames.
- **Phase 4 VRAM Budget, Commit Trimming & Audio (`b948f48`, `44cf703`, `c10d12d`)**:
  - Unified `vram_budget.rs` (`MemoryPressure::{Normal, Elevated, High, Critical}`, `VICTORY_DLSS_RESERVE_MB`, default `768 MiB` under `HYBRID_UMA` or active Streamline DLSS/FG).
  - Bounded `VICTORY_STAGING_POOL_MB` (`256 MiB` under `HYBRID_UMA`) + automatic `trim_host_pools()` across `SPARE`, `LIST_UPLOAD_POOL`, and `PRELUDES` in `sweep()` and every 64th `bury()`.
  - Extended `victory-hle` `dsp/convolve.rs` & `dsp.rs` to `512`-frame & `1024`-frame mono/planar-stereo convolution (`StreamConvolver::{Mono, Stereo}`) with pre-allocated FFT buffers (`victory-hle`: `187+1 passed`).
  - Post-Phase-4 120 s 3D capture (`phase4-3d-story`, `-AutoStory`) reached deeper into the opening Lucia prison-office 3D cutscene (`239 / 221` avg draws/dispatches vs `37 / 26` in Phase 3, `27.6%` draw dedup, `1,500` frames cleanly without OOM at `14,058 / 15,227 MiB` VRAM and `3,076 MiB` min free RAM).
- **Phase 5 RTX-Native Hardware Ray Tracing Prototype (`cb3c2a8`, `cc1a1aa`)**:
  - `crates/victory-gpu/src/rt/bvh_extract.rs`: Cycle-guarded iterative Xbox RDNA2 BVH walker lifting 64-byte triangle/fp16-box and 128-byte fp32-box/instance nodes with canonical `[first, i, j]` vertex ordering matching `victory_shader::bvh`.
  - `crates/victory-shader/src/emit/dxr.rs`: SM 6.5 `RayQuery` (`TraceRayInline`) compute shader compiled via Windows SDK `dxc.exe -T cs_6_5` and verified by `dxil.dll`.
  - `crates/victory-gpu/src/rt/dxr.rs`: Opt-in `VICTORY_DXR_RT=1` DXR Tier 1.1 (`ID3D12Device5`) BLAS/TLAS manager with isolated Tier 1 compacted-size readbacks; RTX 5070 Ti hardware tests verified `1e-4` distance & barycentric parity against `victory_shader::bvh`, BLAS compaction (`2,816 -> 1,280 B`), and `32.82 Mrays/s` (incl. GPU readback, `105.38x` vs CPU reference).
- **Status**: Phases 0–5 complete and synchronized on `origin/main`.
