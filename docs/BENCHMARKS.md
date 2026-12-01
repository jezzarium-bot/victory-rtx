# victory-rtx Benchmarks & Hardware Probes

## Machine Under Test
- **OS**: Windows 11 Pro (Build 26300)
- **CPU**: Intel Core i5-12600KF (6 cores / 12 logical processors)
- **RAM**: ~27 GB usable (`28,242,348 KB` visible) + 4,000 MB `C:\pagefile.sys` (~31 GB commit limit)
- **GPU**: NVIDIA GeForce RTX 5070 Ti (`vendor=0x10de`, `device=0x2c05`, Driver `32.0.16.1088`)
- **Rust**: `rustc 1.100.1` (`cargo 1.100.1`)

---

## Baseline Test Suite (Commit `7281175`)
All builds (`release` and `diag`) compiled cleanly. Test results:

| Crate / Suite | Passed | Failed | Ignored | Notes |
|---|---:|---:|---:|---|
| `victory-core` (lib) | 13 | 0 | 0 | — |
| `victory-pe` (lib) | 36 | 0 | 0 | — |
| `victory-formats` (lib) | 43 | 0 | 5 | — |
| `victory-pipeline` (lib) | 7 | 0 | 0 | — |
| `victory-hle` (lib + integration) | 180 | 0 | 2 | 179 lib + 1 `no_dll_planting` |
| `victory-loader` (lib + integration) | 46 | 0 | 0 | 43 lib + 2 `load_probe` + 1 `title_dlls` |
| `victory-shader` (lib) | 291 | 0 | 4 | Includes WARP DXIL/VALU GPU tests (342.24s) |
| `victory-gpu` (lib, `--test-threads=1`) | 471 | 0 | 37 | Serialized WARP + unit suite (6.28s) |

---

## Hardware & D3D12 Capability Probes (RTX 5070 Ti)

### Streamline / DLSS (`victory upscaler-check --device`)
- **Streamline SDK**: `2.14.16` (`C:\Users\llama\AppData\Local\victory\nvidia-sdk\Streamline\bin\x64\sl.interposer.dll`), Authenticode signatures verified.
- **NGX DLSS SR**: `310.9.16` (`dlss=true`)
- **NGX DLSS Frame Generation**: `310.9.16` (`framegen=true`, HAGS enabled)
- **Reflex**: Supported & active (`code=0`)
- **Wave size**: `min=32, max=32` (Wave32)
- **1440p render sizes**: Quality `1707x960`, Balanced `1485x835`, Performance `1280x720`, Ultra Performance `853x480`

### D3D12 Feature & Memory Probes (`rtx_probe`, `gpu_copy_probe`, `upload_heap_probe`)
- **VRAM**: `15,995 MiB` dedicated (`DXGI` local budget `15,227 MiB`, non-local sysmem budget `13,022 MiB`).
- **D3D12 Feature Tiers**:
  - `ID3D12Device3 = true`, `ID3D12Device5 = true`, `ID3D12Device13 = true`
  - `ResourceHeapTier = 2`
  - `CrossAdapterRowMajorTextureSupported = false` (in-place `OpenExistingHeap*` must target **buffers** only, not textures)
  - `RaytracingTier = 12` (`D3D12_RAYTRACING_TIER_1_2` — DXR `RayQuery` / `TraceRayInline` supported)
  - `MeshShaderTier = 10` (`D3D12_MESH_SHADER_TIER_1`)
  - `EnhancedBarriersSupported = true`
  - `GPUUploadHeapSupported (ReBAR) = true`
- **Tier 1 (`DirectL0`) Zero-Copy Verification on RTX 5070 Ti**:
  - `OpenExistingHeapFromAddress` (whole `VirtualAlloc`): **Ok**
  - `OpenExistingHeapFromAddress1` (sub-region of `MEM_WRITE_WATCH` private memory): **Ok** — hardware GPU readback (`0x3C`, `1.04 ms`) and GPU→CPU write (`0xA7`) both verified bit-exact.
  - `OpenExistingHeapFromFileMapping(SEC_RESERVE)`: **Refused** (`0x80070057`, `E_INVALIDARG`).
  - `OpenExistingHeapFromFileMapping(SEC_COMMIT, 64 MiB)`: **Ok** in `5.92 ms`.
  - **64 MiB GPU pull → VRAM**: `OpenExistingHeapFromFileMapping` = `2.29 ms` (**`29.4 GB/s`**) vs `D3D12_HEAP_TYPE_UPLOAD` = `2.41 ms` (`27.9 GB/s`).
- **Tier 2 (`D3D12_HEAP_TYPE_GPU_UPLOAD` / ReBAR) on RTX 5070 Ti**:
  - 5× 185 MiB allocations mapped cleanly above 4 GiB (`protect = 0x404` write-combined).
  - CPU sequential write throughput: **`10.6 GB/s`**.
  - CPU read throughput: **`0.01 GB/s`** (`2,554 ns` per scattered byte read) — confirms Tier 2 must be **strictly CPU-write-only / GPU-read**.
  - `VirtualProtect` and `VirtualFree(MEM_PRESERVE_PLACEHOLDER)` fail on `GPU_UPLOAD` mappings — confirms `xmem` cannot use `GPU_UPLOAD` directly; it belongs inside `victory-gpu`'s Tier 2 allocator.
- **Tier 3 (`UPLOAD` → `DEFAULT` VRAM `CopyBufferRegion` via `gpu_copy_probe`)**:
  - `256 B`: `1.5 ms`, `1 MiB`: `0.3 ms`, `8 MiB`: `0.6 ms`, `16 MiB`: `0.9 ms`, `32 MiB`: `1.4 ms`, `64 MiB`: `2.7 ms`, `256 MiB`: `7.8 ms` (`device Ok(())` at all sizes).

---

## Optimization Log (Before → After)
| Phase / Commit | Change | Metric | Before | After | Notes |
|---|---|---|---|---|---|
| Baseline (`7281175`) | Fork from `foxhound` | Workspace tests | — | 1,126 passed | 0 failed across 8 crates |
| Phase 0 (`b017d5a`) | Cherry-picks (`xmem` page reuse, lockless epoch read, `gpudetile`, `upq`) | `victory-formats` + `victory-gpu` tests | 43 + 471 | 44 + 475 | `the_card_detiles_as_the_cpu_does` + `upq` gate tests pass; clippy clean |
| Phase 1 (`fad3fb0`) | Decompose monoliths (`config`, `dirty/`, `shadow/`, `host/`, `draw/`) | `victory-gpu` tests / lint | 475 | 487 passed | 487 passed, 0 failed; workspace `clippy -D warnings` & `diag` clean |
| Phase 2 (`230e27a`) | 3-Tier Hybrid UMA (`DeviceRebarRing`, `SEC_COMMIT`, `PlacementTier`) | `victory-hle` + `victory-gpu` | 180 + 487 | 185 + 491 passed | Live RTX 5070 Ti `DeviceRebarRing` wrap+readback & 4 `xmem` commit policy tests pass |

---

## Phase 2 — 3-Tier Hybrid Windows UMA Benchmark (`uma_bench`, RTX 5070 Ti)
Command: `cargo run --release -p victory-gpu --example uma_bench` (`GPUUploadHeapSupported (ReBAR): true`):

| Tier | Workload | Metric | Measured Result | Verification |
|---|---|---|---:|---|
| **Tier 1 (`DirectL0`)** | 64 MiB `SEC_COMMIT` section + `OpenExistingHeapFromFileMapping` | Heap open / GPU pull | `8.66 ms` / `4.66 ms` (**`14.41 GB/s`**) | Bit-exact (`OK`) |
| **Tier 2 (`RebarRing`)** | 16 MiB `GPU_UPLOAD` zero-staging write → direct GPU readback | CPU write / GPU read | `1.58 ms` (**`10.65 GB/s`**) / `0.70 ms` (**`24.03 GB/s`**) | Bit-exact (`OK`) |
| **Tier 2 (`RebarRing`)** | 64 MiB `GPU_UPLOAD` zero-staging write → direct GPU readback | CPU write / GPU read | `6.39 ms` (**`10.50 GB/s`**) / `2.90 ms` (**`23.16 GB/s`**) | Bit-exact (`OK`) |
| **Tier 3 (`VramShadow`)** | 16 MiB `UPLOAD` → `DEFAULT` VRAM (`DIRECT` / async `COPY` + fence) | CPU / `DIRECT` / `COPY`+fence+RB | `1.31 ms` / `0.89 ms` / `1.15 ms` | Bit-exact (`OK`) |
| **Tier 3 (`VramShadow`)** | 64 MiB `UPLOAD` → `DEFAULT` VRAM (`DIRECT` / async `COPY` + fence) | CPU / `DIRECT` / `COPY`+fence+RB | `4.81 ms` / `2.60 ms` / `4.36 ms` | Bit-exact (`OK`) |
