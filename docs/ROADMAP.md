# victory-rtx Roadmap

A modular, low-coupling, high-cohesion Windows + NVIDIA RTX fork of [foxhound](https://github.com/readmet3xt-lab/foxhound) (itself a fork of VIctory), combining proven optimizations from `VIctory-NVIDIA` with a 3-tier Hybrid Windows UMA design, parallel D3D12 submission, tight VRAM residency, and an RTX-native DXR `RayQuery` prototype.

Base commit: `7281175` (`foxhound`)  
Target hardware baseline: Intel Core i5-12600KF (6c/12t), ~27 GB RAM + 4 GB pagefile (31 GB commit), NVIDIA GeForce RTX 5070 Ti (16 GB VRAM), Windows 11 Pro 26300.

---

## Phase 0 — Fork Setup, Hardware Probes, Baseline & Cherry-Picks
- [x] Clone `d:\foxhound` (`7281175`) to `d:\victory-rtx`, set `upstream` and `vi-nvidia` remotes
- [x] Initialize `docs/ROADMAP.md`, `docs/PROGRESS.md`, `docs/ARCHITECTURE-RTX.md`, `docs/BENCHMARKS.md`
- [x] Verify baseline release & `diag` builds and full test suites (`victory-*`)
- [x] Run RTX 5070 Ti D3D12, `inplace`, ReBAR (`GPU_UPLOAD`), DXR Tier 1.1, and Streamline probes
- [x] Cherry-pick `108a897` (XMem physical page-ID recycling)
- [x] Cherry-pick `e179a70` (Epoch-validated texture reads)
- [x] Cherry-pick `e1dc770` (GPU compute texture detiling, `VICTORY_GPU_DETILE`)
- [x] Cherry-pick `6da6be5` + `ef87380` + `cf9a417` (Size-gated fenced `COPY` queue buffer uploads, `VICTORY_UPLOAD_QUEUE`)

## Phase 1 — Architectural Cleanup & De-Monolithing `victory-gpu`
- [x] Centralize `VICTORY_*` runtime switches into typed `crates/victory-gpu/src/config.rs` (`GpuConfig`) and prune dead legacy branches (`6f6a20d`)
- [x] Decompose `watch.rs` → `crates/victory-gpu/src/dirty/` (`mod.rs`, `journal.rs`, `write_watch.rs`, `guard_pages.rs`, `aliasing.rs`, `tests.rs`) (`8b1d869`)
- [x] Decompose `shadow.rs` → `shadow.rs` + `crates/victory-gpu/src/shadow/` (`policy.rs`, `rebar.rs`, `vram.rs`, `refresh.rs`, `readback.rs`, `tests.rs`) (`92f2033`)
- [x] Decompose `host.rs` → `host.rs` + `crates/victory-gpu/src/host/` (`retire.rs`, `device.rs`, `budget.rs`, `late.rs`, `submit.rs`, `record.rs`, `tests.rs`) (`d32e611`)
- [x] Decompose `draw.rs` → `draw.rs` + `crates/victory-gpu/src/draw/` (`bakes.rs`, `bindless.rs`, `descriptors.rs`, `tests.rs`) (`fe456de`)
- [x] Run workspace `clippy --workspace --all-targets -- -D warnings`, full `victory-gpu` tests (`487 passed; 0 failed`), `diag` check, `xtask policy`, update docs, and complete Phase 1 checkpoint review

## Phase 2 — 3-Tier Hybrid Windows UMA Architecture
- [x] Implement access-pattern profiler & placement policy (`shadow/policy.rs`: `AccessTracker`, `PlacementTier::{select, recommend_migration}`, `TierMetrics`) (`6941404`)
- [x] Implement Tier 1: Direct zero-copy L0 (`xmem.rs` safe `SEC_COMMIT` <= 256 MiB under `VICTORY_HYBRID_UMA=1` + `port_constants` enabled) (`230e27a`)
- [x] Implement Tier 2: Fenced multi-frame ring-buffered ReBAR (`shadow/rebar.rs` `DeviceRebarRing` + `host/budget.rs` ReBAR `Scratch` chunks + `host/retire.rs` fence retirement) (`e9fd75b`)
- [x] Tune Tier 3: Dedicated VRAM (`DEFAULT` heap) + GPU compute detiling + size-gated `COPY` queue (`host/upq.rs` 4 MiB default under `VICTORY_HYBRID_UMA=1`) (`6941404`, `230e27a`)
- [x] Validate correctness (`device_rebar_ring_uploads_wraps_and_reads_back_bit_exact`, `uma_bench` RTX 5070 Ti measurements, full test suites)

## Phase 3 — Breaking the Single-Threaded CPU Submission Bottleneck & Telemetry Feedback Loop
- [x] Push `victory-rtx` fork to GitHub (`jezzarium-bot/victory-rtx` via `gh` CLI) and maintain synchronized `origin/main` (`9b15e70`)
- [x] Build telemetry & visual feedback tools: opt-in JSONL `telemetry.rs`, `VICTORY_CAPTURE_EVERY`, `cargo xtask report` (percentiles + PNG decoder/anomaly/PSNR diff), `scripts/capture-run.ps1`, and `docs/VISUAL-LOG.md` (`5dcefe6`)
- [x] Shard dirty-page journal (`dirty/journal.rs`, `write_watch.rs`, `guard_pages.rs`) across 64 cache-line-aligned 4 MiB buckets with atomic `max_write` lock-free clean-range fast path (`c0e8cef`)
- [x] Parallelize host D3D12 command list recording (`host/recorder_pool.rs` `CommandRecorderPool` + fence reclamation in `bury()`) and add `TL_WORDS` thread-local word buffer cache in `list/thin.rs` (`7f5daf9`)
- [x] Replace dynamic descriptor `Vec<bool>` scan with 64-bit bitset `DynamicSlotPool` (`descriptor/host.rs`), wire `VICTORY_SPANS_QUICK`, and add inline per-draw root & IA binding dedup caches (`draw/cache.rs`) (`1e6e579`)
- [x] Benchmark against Phase 0/2 baseline (`examples/cpu_bench.rs` + live `scripts/capture-run.ps1` + screenshot inspection)

## Phase 4 — NVIDIA VRAM Budget, Commit Reduction & Polish
- [x] Unified `VramBudget` coordinator integrated with Streamline DLSS / Frame Generation headroom (`b948f48`)
- [x] Host RAM / commit reduction (`VICTORY_STAGING_POOL_MB`, pressure-scaled `SPARE` / `LIST_UPLOAD_POOL` / `PRELUDES` trimming in `sweep()` and every 64th `bury()`) (`44cf703`)
- [x] Extend `crates/victory-hle/src/modules/dsp/convolve.rs` to 512-frame & 2-channel stereo convolution + unit tests (`c10d12d`)
- [x] Live 120 s 3D smoke test & visual/stability audit (`phase4-3d-story`)

## Phase 5 — RTX-Native Hardware Ray Tracing Prototype (DXR `RayQuery`)
- [x] `crates/victory-gpu/src/rt/bvh_extract.rs`: Extract triangles & instances from rehydrated Xbox 64-byte/128-byte BVH nodes (`cb3c2a8`)
- [x] `crates/victory-gpu/src/rt/dxr.rs`: D3D12 DXR Tier 1.1 (`ID3D12Device5`) BLAS/TLAS builder & instance manager (`VICTORY_DXR_RT=1`) (`cc1a1aa`)
- [x] `crates/victory-shader/src/emit/dxr.rs`: Lower ray-intersection tests to SM 6.5+ `RayQuery` (`TraceRayInline`) (`cb3c2a8`)
- [x] Route BVH compacted-size readbacks through Tier 1 (`DirectL0` readback heap) to eliminate dynamic BVH overlap corruption (`cc1a1aa`)
- [x] Automated RTX 5070 Ti GPU verification test comparing DXR `RayQuery` results against `crates/victory-shader/src/bvh.rs` reference (`cc1a1aa`)
- [x] Final audit, clippy, full test suite, `xtask policy`, and documentation wrap-up
