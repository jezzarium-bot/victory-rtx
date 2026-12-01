# victory-rtx Architecture

Living architectural map of `d:\victory-rtx`, focused on clean module boundaries, low coupling, high cohesion, and Windows + NVIDIA RTX execution.

---

## Workspace Crates
- `victory-core`: configuration primitives, logging, asset-policy guard
- `victory-pe`: read-only PE32+ and import-library parser
- `victory-loader`: prepares Xbox PE32+ images as Windows DLLs, redirects static TLS (`gs:[0x58]`), hot-patches Zen 2 instructions (`clzero`/`monitorx`/`mwaitx`), binds IAT slots
- `victory-hle`: Xbox OS/runtime HLE (`xmem`, `dstorage`, `xgameruntime`, `gameinput`, `fidelityfx` → Streamline, `dsp` convolution, `d3d12x`)
- `victory-formats`: texture swizzle/detile layouts, `BCPack`, `XMA2`/Opus helpers
- `victory-shader`: GFX10 (RDNA2) ISA → SSA IR → ROBDD structurization → SM 6.6 DXIL emitter (plus BVH reference & DXR `RayQuery` target in Phase 5)
- `victory-gpu`: D3D12.X → Host D3D12 backend, unified memory emulation, command list translation, residency, Streamline DLSS/FG integration
- `victory-pipeline` / `victory-game`: content-addressed caches & title-specific hooks
- `apps/victory`: CLI front end (`run`, `warm`, `translate`, `upscaler-check`, `replay`)
- `xtask`: asset-policy enforcement & git hooks

---

## Baseline Monolith Hotspots (To Be Decomposed in Phase 1)
At fork point (`7281175`), CPU submission & UMA logic in `crates/victory-gpu/src/` is concentrated in four oversized modules:
- `host.rs` (~13,415 lines): device creation, retirement, VRAM/RAM budgets, submission prep/send, command recording, GPU compare shaders
- `shadow.rs` (~7,319 lines): host shadow copies, VRAM backing, CPU→GPU refresh, GPU→CPU readbacks, experimental `WC_BAR`
- `draw.rs` (~6,720 lines): draw/dispatch state, descriptor resolution, bake uploads, bindless texture pass
- `watch.rs` (~5,918 lines): `MEM_WRITE_WATCH`, `PAGE_READONLY` guard faults, epoch journal, multi-view physical-page aliasing

In addition, 115+ `VICTORY_*` environment variables are read via scattered `OnceLock` helpers across `victory-gpu`.

---

## Target Modular Architecture (Phases 1–5)
1. **`crates/victory-gpu/src/config.rs`**: Single typed `GpuConfig` initialized once from env vars.
2. **`crates/victory-gpu/src/dirty/`**: Address-sharded `write_watch`, `guard_pages`, `journal`, and `aliasing`.
3. **`crates/victory-gpu/src/shadow/`**: 3-tier Hybrid Windows UMA (`policy`, `DirectL0` via `inplace`/`port`, `RebarRing` via `shadow/rebar.rs`, `VramShadow` via `vram.rs`/`refresh.rs`/`readback.rs`).
4. **`crates/victory-gpu/src/host/`**: Clean split of `device`, `retire`, `budget`, `submit`, `record`, `compare`, plus `upq` (size-gated `COPY` queue) and `send`.
5. **`crates/victory-gpu/src/draw/`**: Clean split of `mod`, `descriptors`, `bakes`, `bindless`.
6. **`crates/victory-gpu/src/rt/` & `crates/victory-shader/src/emit/dxr.rs`**: Modular DXR Tier 1.1 BLAS/TLAS + `RayQuery` hardware RT path.
