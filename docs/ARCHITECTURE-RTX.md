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

## Phase 1 Modular Architecture (Completed)
At fork point (`7281175`), four monolith files held ~33,370 lines and scattered `OnceLock`/`env::var` helpers across `crates/victory-gpu/src/`:
- `watch.rs` (~5,918 lines) → **`dirty/` + `watch.rs` facade** (`8b1d869`)
- `shadow.rs` (~7,319 lines) → **`shadow/` + `shadow.rs` root** (`92f2033`)
- `host.rs` (~13,415 lines) → **`host/` + `host.rs` root** (`d32e611`)
- `draw.rs` (~6,720 lines) → **`draw/` + `draw.rs` root** (`fe456de`)

### Current Module Tree & Measured Line Counts
- **`crates/victory-gpu/src/config.rs`** (472 lines, `6f6a20d`):
  - Single typed `GpuConfig` initialized once via `OnceLock` with `SubmitConfig`, `MemoryConfig`, `DirtyConfig`, `TextureConfig`, `RtConfig` (includes `dxr_rt`), and `DiagConfig`. Deterministic `from_lookup` unit-tested without global env mutation.
- **`crates/victory-gpu/src/dirty/`** (thin `watch.rs` facade: 14 lines):
  - `mod.rs` (50): Narrow `pub` / `pub(crate)` re-exports (`SoftViews`, `kernel_writing`, `writing`, `writes*`, `guard_ahead`, `landed_*`, etc.).
  - `journal.rs` (347): `PAGE` / sub-page `PARTS` dirty bitmap, `Journal` epoch map, `Tracked`, `nothing_new_in`, lock-wait counters.
  - `write_watch.rs` (795): `GetWriteWatch` interrogation, overlap-serialized `ASKING`/`Askings`, `ask_ahead`/`ask_early`/`ask_once` prefetching.
  - `guard_pages.rs` (1,930): Vectored exception handler (`install`/`on_write`), atomic bitmaps (`PUBLISHED`, `PROTECTED`, `OPENING`, `BESIDE`), unlocked write faults, `Guards`, `Landed`.
  - `aliasing.rs` (684): Multi-view physical-page alias coherency (`cover`, `protect_alias`), DirectStorage `title_memory_written`, mapping-change coordination, lazy/soft views.
  - `tests.rs` (2,164): Unit and concurrency test suites cleanly isolated behind `#[cfg(test)]`.
- **`crates/victory-gpu/src/shadow/`** (root `shadow.rs`: 398 lines):
  - `policy.rs`: Phase 2 `PlacementTier::{DirectL0, RebarRing, VramShadow}`, `AccessTracker`, `PlacementTier::select()` & hysteresis `recommend_migration()`, and `TierMetrics`.
  - `rebar.rs`: Phase 2 `RebarRing` fence-retired ring allocator + live `DeviceRebarRing` (`D3D12_HEAP_TYPE_GPU_UPLOAD`) wired to `host/retire.rs::bury()`.
  - `vram.rs`: Card/window VRAM allocation caps, card-side buffer creation, buffer registry (`BUFFERS`), window grid (`LOOSE`), `EXACT` recycled buffer pool, and `PlacementTier`-routed `allocate_shadow_buffer()` under `VICTORY_HYBRID_UMA=1`.
  - `refresh.rs` (1,366): Snapshot pool, diff scanners, parallel `Workers` (`wide*`), partial-page updates, idle window reclamation.
  - `readback.rs` (1,741): GPU→CPU copy-back, relay `Flights`/`merge_piece`, write-combined tracking & bypass (`WC_BAR`/`WC_NO_BACK`).
  - `tests.rs` (1,533): Buffer, window, relay, and exact-pool unit tests.
- **`crates/victory-gpu/src/host/`** (root `host.rs`: 412 lines):
  - New submodules alongside existing 14 `host/*` helpers (`aside`, `awake`, `card_steps`, `indirects`, `panel`, `place`, `send`, `spans`, `stamps`, `torn`, `traffic`, `two_queues`, `upcheck`, `upq`):
  - `retire.rs` (893): Fence retirement queue, `bury` loop, `TRAIL`, `CardClock`, `PREPARING`/`MADE`/`ALIVE`/`LISTS`.
  - `device.rs` (2,443): D3D12 device/adapter/queue init, `on_failure`, twin `PlanePass` composer, DXGI `Presenter`/`Meter`, window helpers.
  - `budget.rs` (840): DRED switches, chunk `Scratch`/`Spare` pools, GPU compare shaders (`CARD_COMPARE*`), `ListUpload` pool, `Step`.
  - `late.rs` (1,817): Late-wait `Flight` scheduling, background `RelayBack` merge, `Handoff`/`SENDS`, blame tracking.
  - `submit.rs` (3,779): Command list submission assembly, refresh batching (`Batch`), `ByCopy`, `Split`, `ExecuteCommandLists`.
  - `record.rs` (2,070): `HostList` recording methods, safe mapped title memory reads/writes (`copy_mapped`, `read_sparse`, `write_mapped`).
  - `tests.rs` (1,376): Device naming, late-wait, relay, scratch, and refresh batch tests.
- **`crates/victory-gpu/src/draw/`** (root `draw.rs`: 1,137 lines):
  - `bakes.rs` (717): One-shot character/decoration bake heuristics and pre-draw early texture pass budgets.
  - `bindless.rs` (1,488): `HeapRanges`, dynamic slot sweeping, per-frame staging budget (`texspk_*`), bindless heap buffer/texture passes.
  - `descriptors.rs` (2,974): Draw/dispatch preparation (`prepare_for`, `bind`), root/table binding, `host_signature`, indirect execution, viewport/scissor setters.
  - `tests.rs` (547): Heap range, dispatch group, record hash, and staging budget tests.
- **`crates/victory-gpu/src/rt/` & `crates/victory-shader/src/emit/dxr.rs`** *(Phase 5)*: Modular DXR Tier 1.1 BLAS/TLAS + `RayQuery` hardware RT path.

### Coupling & Ownership Principles
- Parent modules (`dirty/mod.rs`, `shadow.rs`, `host.rs`, `draw.rs`) own shared types and define narrow `pub` / `pub(crate)` facades; internal helpers shared across sibling submodules use `pub(super)` rather than `pub(crate)`.
- `#[cfg(test)]` suites live in dedicated `tests.rs` submodules so production code stays concise and readable.
- All configuration switches flow through `crate::config::get()` (plus `VICTORY_AB` live overrides in `diagnostics` builds via `crate::ab::pick`), ready for Phase 2 (`PlacementTier` + `RebarRing` + `DirectL0`) without modifying unrelated crates.

---

## Phase 3 Parallel Submission & Low-Contention Architecture

- **64-Shard Dirty Journal (`dirty/journal.rs`)**: Splits page tracking across `64` cache-line-aligned 4 MiB address buckets (`ShardSlot { max_write: AtomicU64, inner: RwLock<PageShard> }`) separated from `AHEAD` (`AheadState`). Clean ranges where `max_write <= floor` bypass all shard locks (`99.6–99.8%` fast-path hit rate observed live). Strict lock ordering commits `note_pages()` (`Release`) before updating `AHEAD` or `PUBLISHED`.
- **Parallel D3D12 Recording (`host/recorder_pool.rs`, `list/thin.rs`)**: `CommandRecorderPool` manages reusable worker-exclusive `(ID3D12CommandAllocator, ID3D12GraphicsCommandList)` pairs retired behind GPU submission fences and reclaimed via `host/retire.rs::bury()`. In `list/thin.rs`, per-thread `TL_WORDS` caches eliminate global mutex contention during chunk handover.
- **Descriptor Bitset & Draw Bind Dedup (`descriptor/host.rs`, `draw/cache.rs`)**: `DynamicSlotPool` packs NVIDIA's `393,216` dynamic slots into a `48 KiB` `u64` bitset with O(1) full-word skipping (`7.2–10.0 ns/op`), while `BindCache` + `IaCache` elide redundant per-draw `Set*Root*`, `IASetVertexBuffers`, and `IASetIndexBuffer` calls (invalidated cleanly at every `SetDescriptorHeaps`, `Set*RootSignature`, `SetComputeRoot32BitConstant`, single-slot `IASetVertexBuffers`, compute helper clobber, `reset`, and `replay` boundary).
- **Telemetry & Visual Loop (`telemetry.rs`, `xtask/src/report.rs`, `scripts/capture-run.ps1`)**: Zero-overhead-when-off `VICTORY_TELEMETRY` JSONL frame logger paired with offline percentile + pure-Rust PNG anomaly/PSNR analysis (`cargo xtask report`).
- **Phase 4 Memory Pressure & Pool Governance (`vram_budget.rs`, `host/budget.rs`, `host/retire.rs`)**:
  - `VramBudgetSnapshot` merges DXGI local/shared usage (`Host::video_memory()`), free physical host RAM (`available_physical_ram()`), and Streamline/DLSS headroom (`VICTORY_DLSS_RESERVE_MB`) into `MemoryPressure::{Normal, Elevated, High, Critical}` with a zero-syscall `cached_pressure()` atomic.
  - Under `Elevated`/`High`/`Critical` pressure, `trim_host_pools()` scales down `SPARE` scratch staging chunks, `LIST_UPLOAD_POOL`, and `PRELUDES` outside locks while keeping hot pool return paths bounded.
- **Phase 4 Stereo/512-Frame DSP Convolution (`victory-hle/src/modules/dsp/convolve.rs`)**:
  - Partitioned overlap-save `Convolver` generalized to `N=1024` (`512`-frame) and `N=2048` (`1024`-frame) with `OnceLock<Fft>` twiddle tables and zero-allocation per-block FFT scratch buffers; `StreamConvolver::{Mono, Stereo}` supports shared and dual-channel `TRAILER`-delimited stereo IRs.
- **Phase 5 Hardware DXR `RayQuery` Prototype (`rt/bvh_extract.rs`, `rt/dxr.rs`, `victory-shader/src/emit/dxr.rs`)**:
  - `bvh_extract.rs` lifts Xbox RDNA2 64-byte/128-byte BVH nodes into canonical vertex/index/instance buffers preserving `bvh.rs` barycentric vertex mapping (`[first, i, j]`).
  - `dxr.rs` (`VICTORY_DXR_RT=1`) drives DXR Tier 1.1 (`ID3D12Device5`) BLAS/TLAS construction, Tier 1 (`READBACK`) compacted-size readback + `CopyRaytracingAccelerationStructure(..., MODE_COMPACT)`, and SM 6.5 `TraceRayInline` compute execution from `victory-shader/src/emit/dxr.rs`.
