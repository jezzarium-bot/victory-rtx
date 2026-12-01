//! End-to-end 3-tier Hybrid Windows UMA benchmark and hardware verification
//! on the NVIDIA RTX GPU:
//! - Tier 1 (`DirectL0`): `SEC_COMMIT` section + `OpenExistingHeapFromFileMapping`
//! - Tier 2 (`RebarRing`): `D3D12_HEAP_TYPE_GPU_UPLOAD` zero-staging write + GPU read
//! - Tier 3 (`VramShadow`): Legacy `UPLOAD` -> `DEFAULT` VRAM vs dedicated async `COPY` queue
//!
//!     cargo run --release -p victory-gpu --example uma_bench

use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Memory as mem;

fn buffer_desc(size: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    }
}

fn committed_buffer(
    device: &ID3D12Device,
    heap: &D3D12_HEAP_PROPERTIES,
    size: u64,
    state: D3D12_RESOURCE_STATES,
) -> windows::core::Result<ID3D12Resource> {
    let mut res: Option<ID3D12Resource> = None;
    // SAFETY: plain D3D12 committed resource creation.
    unsafe {
        device.CreateCommittedResource(
            heap,
            D3D12_HEAP_FLAG_NONE,
            &buffer_desc(size, D3D12_RESOURCE_FLAG_NONE),
            state,
            None,
            &mut res,
        )?;
    }
    res.ok_or_else(windows::core::Error::empty)
}

fn fill_pattern(slice: &mut [u8], seed: u8) {
    for (i, byte) in slice.iter_mut().enumerate() {
        *byte = (i as u8).wrapping_mul(29).wrapping_add(seed);
    }
}

fn verify_pattern(slice: &[u8], seed: u8, label: &str) {
    for (i, &byte) in slice.iter().enumerate() {
        let expected = (i as u8).wrapping_mul(29).wrapping_add(seed);
        assert_eq!(
            byte, expected,
            "{label}: mismatch at byte {i} (got {byte:#x}, expected {expected:#x})"
        );
    }
}

struct BenchQueue {
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    event: HANDLE,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    val: u64,
}

impl BenchQueue {
    unsafe fn new(
        device: &ID3D12Device,
        kind: D3D12_COMMAND_LIST_TYPE,
    ) -> windows::core::Result<Self> {
        // SAFETY: standard D3D12 queue/fence/list creation on caller's valid device.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: kind,
                ..Default::default()
            })?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, kind, &allocator, None)?;
            list.Close()?;
            Ok(Self {
                queue,
                fence,
                event,
                allocator,
                list,
                val: 0,
            })
        }
    }

    unsafe fn copy_sync(
        &mut self,
        device: &ID3D12Device,
        dst: &ID3D12Resource,
        src: &ID3D12Resource,
        bytes: u64,
    ) -> windows::core::Result<f64> {
        // SAFETY: caller ensures resources stay valid for the duration of the sync copy.
        unsafe {
            let t0 = Instant::now();
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            self.list.CopyBufferRegion(dst, 0, src, 0, bytes);
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.val += 1;
            self.queue.Signal(&self.fence, self.val)?;
            self.fence.SetEventOnCompletion(self.val, self.event)?;
            WaitForSingleObject(self.event, 20_000);
            device.GetDeviceRemovedReason()?;
            Ok(t0.elapsed().as_secs_f64() * 1e3)
        }
    }
}

impl Drop for BenchQueue {
    fn drop(&mut self) {
        // SAFETY: owned Win32 event handle.
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

fn open_nvidia_device() -> windows::core::Result<(String, ID3D12Device)> {
    // SAFETY: DXGI / D3D12 enumeration and device initialization.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        for i in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(i) else {
                break;
            };
            let desc = adapter.GetDesc1()?;
            if desc.VendorId == 0x10de {
                let name = String::from_utf16_lossy(&desc.Description)
                    .trim_end_matches('\0')
                    .to_owned();
                let mut dev: Option<ID3D12Device> = None;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut dev)?;
                return Ok((name, dev.ok_or_else(windows::core::Error::empty)?));
            }
        }
    }
    Err(windows::core::Error::empty())
}

fn main() -> windows::core::Result<()> {
    let (adapter_name, device) = open_nvidia_device()?;
    println!("adapter: {adapter_name}");

    // SAFETY: queries feature support and exercises self-owned Win32/D3D12 buffers.
    unsafe {
        let mut opt16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        let rebar = device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS16,
                (&raw mut opt16).cast(),
                size_of_val(&opt16) as u32,
            )
            .is_ok()
            && opt16.GPUUploadHeapSupported.as_bool();
        println!("GPUUploadHeapSupported (ReBAR): {rebar}");

        let mut direct = BenchQueue::new(&device, D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let mut copy_q = BenchQueue::new(&device, D3D12_COMMAND_LIST_TYPE_COPY)?;

        // Tier 1 (DirectL0): OpenExistingHeapFromFileMapping(SEC_COMMIT) -> DEFAULT -> READBACK.
        {
            let size = 64usize << 20;
            let section = mem::CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                mem::PAGE_READWRITE | mem::SEC_COMMIT,
                (size as u64 >> 32) as u32,
                size as u32,
                std::ptr::null(),
            );
            assert!(!section.is_null(), "CreateFileMappingW(SEC_COMMIT) failed");
            let view = mem::MapViewOfFile(section, mem::FILE_MAP_ALL_ACCESS, 0, 0, size);
            assert!(!view.Value.is_null(), "MapViewOfFile failed");
            fill_pattern(std::slice::from_raw_parts_mut(view.Value.cast(), size), 0x11);

            let t_open = Instant::now();
            let dev3: ID3D12Device3 = device.cast()?;
            let heap: ID3D12Heap = dev3.OpenExistingHeapFromFileMapping(HANDLE(section))?;
            let open_ms = t_open.elapsed().as_secs_f64() * 1e3;

            let mut src: Option<ID3D12Resource> = None;
            device.CreatePlacedResource(
                &heap,
                0,
                &buffer_desc(size as u64, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER),
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut src,
            )?;
            let src = src.ok_or_else(windows::core::Error::empty)?;
            let vram = committed_buffer(
                &device,
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                size as u64,
                D3D12_RESOURCE_STATE_COMMON,
            )?;
            let rb = committed_buffer(
                &device,
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                size as u64,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )?;

            let pull_ms = direct.copy_sync(&device, &vram, &src, size as u64)?;
            let _ = direct.copy_sync(&device, &rb, &vram, size as u64)?;
            let mut rb_ptr = std::ptr::null_mut();
            rb.Map(0, None, Some(&mut rb_ptr))?;
            verify_pattern(
                std::slice::from_raw_parts(rb_ptr.cast(), 1 << 20),
                0x11,
                "Tier1 DirectL0",
            );
            rb.Unmap(0, None);
            println!(
                "Tier 1 DirectL0 (64 MiB): heap_open={open_ms:.2} ms, gpu_pull={pull_ms:.2} ms ({:.2} GB/s), verify=OK",
                (size as f64 / 1e9) / (pull_ms / 1e3)
            );
            let _ = mem::UnmapViewOfFile(view);
            let _ = CloseHandle(HANDLE(section));
        }

        // Tier 2 (RebarRing GPU_UPLOAD) vs Tier 3 (UPLOAD + DEFAULT) + Async COPY Queue.
        for &(mb, seed) in &[(16u64, 0x33u8), (64u64, 0x55u8)] {
            let size = (mb << 20) as usize;
            let payload: Vec<u8> = (0..size)
                .map(|i| (i as u8).wrapping_mul(29).wrapping_add(seed))
                .collect();

            let vram = committed_buffer(
                &device,
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                size as u64,
                D3D12_RESOURCE_STATE_COMMON,
            )?;
            let upload = committed_buffer(
                &device,
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_UPLOAD,
                    ..Default::default()
                },
                size as u64,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            )?;
            let rb = committed_buffer(
                &device,
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                size as u64,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )?;

            // Legacy two-hop UPLOAD write + DIRECT CopyBufferRegion.
            let mut up_ptr = std::ptr::null_mut();
            upload.Map(0, None, Some(&mut up_ptr))?;
            let t_up_cpu = Instant::now();
            std::ptr::copy_nonoverlapping(payload.as_ptr(), up_ptr.cast::<u8>(), size);
            let up_cpu_ms = t_up_cpu.elapsed().as_secs_f64() * 1e3;
            let up_gpu_ms = direct.copy_sync(&device, &vram, &upload, size as u64)?;

            // Tier 3 async COPY queue UPLOAD -> DEFAULT + fence wait on DIRECT.
            let t_copy_q = Instant::now();
            copy_q.allocator.Reset()?;
            copy_q.list.Reset(&copy_q.allocator, None)?;
            copy_q.list.CopyBufferRegion(&vram, 0, &upload, 0, size as u64);
            copy_q.list.Close()?;
            copy_q.queue.ExecuteCommandLists(&[Some(copy_q.list.cast()?)]);
            copy_q.val += 1;
            copy_q.queue.Signal(&copy_q.fence, copy_q.val)?;
            direct.queue.Wait(&copy_q.fence, copy_q.val)?;
            direct.allocator.Reset()?;
            direct.list.Reset(&direct.allocator, None)?;
            direct.list.CopyBufferRegion(&rb, 0, &vram, 0, size as u64);
            direct.list.Close()?;
            direct.queue.ExecuteCommandLists(&[Some(direct.list.cast()?)]);
            direct.val += 1;
            direct.queue.Signal(&direct.fence, direct.val)?;
            direct.fence.SetEventOnCompletion(direct.val, direct.event)?;
            WaitForSingleObject(direct.event, 20_000);
            let copy_q_roundtrip_ms = t_copy_q.elapsed().as_secs_f64() * 1e3;

            let mut rb_ptr = std::ptr::null_mut();
            rb.Map(0, None, Some(&mut rb_ptr))?;
            verify_pattern(
                std::slice::from_raw_parts(rb_ptr.cast(), 1 << 20),
                seed,
                "Tier3 COPY-queue VRAM",
            );
            rb.Unmap(0, None);
            upload.Unmap(0, None);

            // Tier 2 GPU_UPLOAD (ReBAR): zero-staging CPU write -> direct GPU readback.
            if rebar {
                let gpu_up = committed_buffer(
                    &device,
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_GPU_UPLOAD,
                        ..Default::default()
                    },
                    size as u64,
                    D3D12_RESOURCE_STATE_COMMON,
                )?;
                let mut gptr = std::ptr::null_mut();
                gpu_up.Map(0, None, Some(&mut gptr))?;
                let t_rebar_cpu = Instant::now();
                std::ptr::copy_nonoverlapping(payload.as_ptr(), gptr.cast::<u8>(), size);
                let rebar_cpu_ms = t_rebar_cpu.elapsed().as_secs_f64() * 1e3;
                gpu_up.Unmap(0, None);

                let rebar_gpu_ms = direct.copy_sync(&device, &rb, &gpu_up, size as u64)?;
                let mut rb_ptr = std::ptr::null_mut();
                rb.Map(0, None, Some(&mut rb_ptr))?;
                verify_pattern(
                    std::slice::from_raw_parts(rb_ptr.cast(), 1 << 20),
                    seed,
                    "Tier2 ReBAR GPU_UPLOAD",
                );
                rb.Unmap(0, None);
                println!(
                    "Size {mb:2} MiB | Tier2 ReBAR: cpu={rebar_cpu_ms:.2} ms ({:.2} GB/s), gpu_read={rebar_gpu_ms:.2} ms ({:.2} GB/s) | Tier3 UPLOAD+COPY: cpu={up_cpu_ms:.2} ms, direct_copy={up_gpu_ms:.2} ms, copy_q+fence+rb={copy_q_roundtrip_ms:.2} ms",
                    (size as f64 / 1e9) / (rebar_cpu_ms / 1e3),
                    (size as f64 / 1e9) / (rebar_gpu_ms / 1e3),
                );
            } else {
                println!(
                    "Size {mb:2} MiB | Tier3 UPLOAD+COPY: cpu={up_cpu_ms:.2} ms, direct_copy={up_gpu_ms:.2} ms, copy_q+fence+rb={copy_q_roundtrip_ms:.2} ms"
                );
            }
        }
    }

    Ok(())
}
