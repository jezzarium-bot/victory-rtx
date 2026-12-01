//! Probes hardware D3D12 capabilities on the primary NVIDIA RTX GPU:
//! - Feature tiers (DXR RaytracingTier, MeshShaderTier, EnhancedBarriers, GPUUploadHeap/ReBAR)
//! - DXGI VRAM budget (QueryVideoMemoryInfo)
//! - Hardware verification of OpenExistingHeapFromAddress / Address1 / FileMapping (SEC_COMMIT vs SEC_RESERVE)
//! - Bandwidth comparison: In-place L0 heap vs standard L0 write-back upload vs ReBAR GPU_UPLOAD
//!
//!     cargo run --release -p victory-gpu --example rtx_probe

use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;
use windows_sys::Win32::System::Memory as mem;

const K64: usize = 64 << 10;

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
    // SAFETY: plain D3D12 buffer creation.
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

struct ProbeRig {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    event: HANDLE,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence_val: u64,
}

impl ProbeRig {
    unsafe fn copy_and_wait(
        &mut self,
        dst: &ID3D12Resource,
        src: &ID3D12Resource,
        bytes: u64,
    ) -> windows::core::Result<f64> {
        // SAFETY: valid D3D12 objects and buffer ranges.
        unsafe {
            let t0 = Instant::now();
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            self.list.CopyBufferRegion(dst, 0, src, 0, bytes);
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.fence_val += 1;
            self.queue.Signal(&self.fence, self.fence_val)?;
            self.fence.SetEventOnCompletion(self.fence_val, self.event)?;
            WaitForSingleObject(self.event, 20_000);
            self.device.GetDeviceRemovedReason()?;
            Ok(t0.elapsed().as_secs_f64() * 1e3)
        }
    }
}

fn main() -> windows::core::Result<()> {
    // SAFETY: D3D12 / DXGI / Win32 memory probes on self-owned buffers.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let mut chosen: Option<IDXGIAdapter1> = None;
        for i in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(i) else { break };
            let desc = adapter.GetDesc1()?;
            let name = String::from_utf16_lossy(&desc.Description)
                .trim_end_matches('\0')
                .to_owned();
            println!(
                "adapter {i}: {name} (vendor={:#x}, device={:#x}, dedicated_vram={} MiB)",
                desc.VendorId,
                desc.DeviceId,
                desc.DedicatedVideoMemory >> 20
            );
            if desc.VendorId == 0x10de && chosen.is_none() {
                chosen = Some(adapter);
            }
        }
        let adapter = chosen.expect("NVIDIA adapter not found");
        if let Ok(a3) = adapter.cast::<IDXGIAdapter3>() {
            let mut local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            let mut non_local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            if a3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local).is_ok() {
                println!(
                    "DXGI local VRAM: budget={} MiB, current_usage={} MiB, avail_for_res={} MiB",
                    local.Budget >> 20,
                    local.CurrentUsage >> 20,
                    local.AvailableForReservation >> 20
                );
            }
            if a3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut non_local).is_ok() {
                println!(
                    "DXGI non-local sysmem: budget={} MiB, current_usage={} MiB",
                    non_local.Budget >> 20,
                    non_local.CurrentUsage >> 20
                );
            }
        }

        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device)?;
        let device = device.ok_or_else(windows::core::Error::empty)?;

        let mut opt0 = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        let _ = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut opt0).cast(), size_of_val(&opt0) as u32);
        let mut opt5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        let _ = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut opt5).cast(), size_of_val(&opt5) as u32);
        let mut opt7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
        let _ = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS7, (&raw mut opt7).cast(), size_of_val(&opt7) as u32);
        let mut opt12 = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        let _ = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS12, (&raw mut opt12).cast(), size_of_val(&opt12) as u32);
        let mut opt16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        let _ = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, (&raw mut opt16).cast(), size_of_val(&opt16) as u32);

        println!(
            "features: Device3={}, Device5={}, Device13={}, HeapTier={}, CrossAdapterRowMajor={}, RaytracingTier={}, MeshShaderTier={}, EnhancedBarriers={}, GPUUploadHeap(ReBAR)={}",
            device.cast::<ID3D12Device3>().is_ok(),
            device.cast::<ID3D12Device5>().is_ok(),
            device.cast::<ID3D12Device13>().is_ok(),
            opt0.ResourceHeapTier.0,
            opt0.CrossAdapterRowMajorTextureSupported.as_bool(),
            opt5.RaytracingTier.0,
            opt7.MeshShaderTier.0,
            opt12.EnhancedBarriersSupported.as_bool(),
            opt16.GPUUploadHeapSupported.as_bool(),
        );

        let mut rig = ProbeRig {
            device: device.clone(),
            queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })?,
            fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
            event: CreateEventW(None, false, false, None)?,
            allocator: device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?,
            list: {
                let a: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                let l: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None)?;
                l.Close()?;
                l
            },
            fence_val: 0,
        };
        rig.list = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &rig.allocator, None)?;
        rig.list.Close()?;

        // 1. Test OpenExistingHeapFromAddress / Address1 on MEM_WRITE_WATCH private memory
        let dev3 = device.cast::<ID3D12Device3>()?;
        let dev13 = device.cast::<ID3D12Device13>()?;
        let priv_bytes = 64 * K64;
        let base = mem::VirtualAlloc(
            std::ptr::null(),
            priv_bytes,
            mem::MEM_RESERVE | mem::MEM_COMMIT | 0x20_0000, // MEM_WRITE_WATCH
            mem::PAGE_READWRITE,
        )
        .cast::<u8>();
        assert!(!base.is_null());
        let whole_heap: windows::core::Result<ID3D12Heap> = dev3.OpenExistingHeapFromAddress(base.cast());
        println!("OpenExistingHeapFromAddress (whole): {:?}", whole_heap.as_ref().map(|_| "Ok"));
        drop(whole_heap);

        let part_at = base.add(16 * K64);
        let part_bytes = 16 * K64;
        let part_heap: windows::core::Result<ID3D12Heap> = dev13.OpenExistingHeapFromAddress1(part_at.cast(), part_bytes);
        println!("OpenExistingHeapFromAddress1 (part): {:?}", part_heap.as_ref().map(|_| "Ok"));
        if let Ok(heap) = part_heap {
            let mut placed: Option<ID3D12Resource> = None;
            device.CreatePlacedResource(
                &heap,
                K64 as u64,
                &buffer_desc(4 * K64 as u64, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut placed,
            )?;
            let placed = placed.unwrap();
            let mem_ptr = part_at.add(K64);
            std::ptr::write_bytes(mem_ptr, 0x3C, 4 * K64);

            // GPU reads from placed L0 buffer into readback buffer
            let rb = committed_buffer(
                &device,
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                4 * K64 as u64,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )?;
            let ms = rig.copy_and_wait(&rb, &placed, 4 * K64 as u64)?;
            let mut rb_ptr = std::ptr::null_mut();
            rb.Map(0, None, Some(&mut rb_ptr))?;
            let read_ok = std::slice::from_raw_parts(rb_ptr.cast::<u8>(), 4 * K64).iter().all(|&b| b == 0x3C);
            rb.Unmap(0, None);

            // GPU writes into placed L0 buffer via CopyBufferRegion from upload buffer
            let up = committed_buffer(
                &device,
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
                K64 as u64,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            )?;
            let mut up_ptr = std::ptr::null_mut();
            up.Map(0, None, Some(&mut up_ptr))?;
            std::ptr::write_bytes(up_ptr.cast::<u8>(), 0xA7, K64);
            up.Unmap(0, None);
            let _ = rig.copy_and_wait(&placed, &up, K64 as u64)?;
            let write_ok = std::slice::from_raw_parts(mem_ptr, K64).iter().all(|&b| b == 0xA7);
            println!("  Hardware GPU read from OpenExistingHeapFromAddress1: {read_ok} ({ms:.2} ms), write back to CPU RAM: {write_ok}");
        }
        mem::VirtualFree(base.cast(), 0, mem::MEM_RELEASE);

        // 2. Test OpenExistingHeapFromFileMapping (SEC_RESERVE vs SEC_COMMIT)
        let invalid = windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let sec_bytes = 64u64 << 20;
        let res_sec = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_RESERVE, 0, sec_bytes as u32, std::ptr::null());
        if !res_sec.is_null() {
            let h: windows::core::Result<ID3D12Heap> = dev3.OpenExistingHeapFromFileMapping(HANDLE(res_sec));
            println!("OpenExistingHeapFromFileMapping (SEC_RESERVE): {:?}", h.as_ref().map(|_| "Ok"));
            windows_sys::Win32::Foundation::CloseHandle(res_sec);
        }
        let com_sec = mem::CreateFileMappingW(invalid, std::ptr::null(), mem::PAGE_READWRITE | mem::SEC_COMMIT, 0, sec_bytes as u32, std::ptr::null());
        if !com_sec.is_null() {
            let t_open = Instant::now();
            let h: windows::core::Result<ID3D12Heap> = dev3.OpenExistingHeapFromFileMapping(HANDLE(com_sec));
            let open_ms = t_open.elapsed().as_secs_f64() * 1e3;
            println!("OpenExistingHeapFromFileMapping (SEC_COMMIT 64 MiB): {:?} in {open_ms:.2} ms", h.as_ref().map(|_| "Ok"));
            if let Ok(heap) = h {
                let mut placed: Option<ID3D12Resource> = None;
                device.CreatePlacedResource(
                    &heap,
                    0,
                    &buffer_desc(sec_bytes, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut placed,
                )?;
                let placed = placed.unwrap();
                let vram = committed_buffer(
                    &device,
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    sec_bytes,
                    D3D12_RESOURCE_STATE_COMMON,
                )?;
                let copy_l0_ms = rig.copy_and_wait(&vram, &placed, sec_bytes)?;

                let up = committed_buffer(
                    &device,
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
                    sec_bytes,
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                )?;
                let copy_up_ms = rig.copy_and_wait(&vram, &up, sec_bytes)?;
                println!(
                    "64 MiB GPU pull -> VRAM: OpenExistingHeapFromFileMapping={copy_l0_ms:.2} ms ({:.1} GB/s), D3D12_HEAP_TYPE_UPLOAD={copy_up_ms:.2} ms ({:.1} GB/s)",
                    (sec_bytes as f64 / 1e9) / (copy_l0_ms / 1e3),
                    (sec_bytes as f64 / 1e9) / (copy_up_ms / 1e3),
                );
            }
            windows_sys::Win32::Foundation::CloseHandle(com_sec);
        }

        let _ = CloseHandle(rig.event);
    }
    Ok(())
}
