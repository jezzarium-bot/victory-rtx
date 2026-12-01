//! D3D12 DXR Tier 1.1 (`ID3D12Device5`) BLAS/TLAS builder, Tier 1 (`DirectL0`)
//! compacted-size readback slot, and SM 6.5 `RayQuery` compute dispatcher.

use std::sync::OnceLock;

use victory_shader::emit::dxr::{RayHit, RayInput, compile_rayquery_cs};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32G32B32_FLOAT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

use super::bvh_extract::ExtractedGeometry;

const AS_ALIGNMENT: u64 = 256;

fn align_up(value: u64, alignment: u64) -> u64 {
    debug_assert!(alignment.is_power_of_two());
    (value + alignment - 1) & !(alignment - 1)
}

/// Whether opt-in RTX DXR acceleration (`VICTORY_DXR_RT=1`) is enabled.
pub(crate) fn enabled() -> bool {
    crate::config::get().rt.dxr_rt
}

/// Queries the host device's D3D12 Raytracing Tier (`D3D12_FEATURE_D3D12_OPTIONS5`).
pub(crate) fn probe_tier(device: &ID3D12Device) -> Option<D3D12_RAYTRACING_TIER> {
    let mut o5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
    // SAFETY: valid output struct pointer matching size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>().
    unsafe {
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS5,
                (&raw mut o5).cast(),
                size_of_val(&o5) as u32,
            )
            .ok()?;
    }
    Some(o5.RaytracingTier)
}

/// Logs DXR capability when `VICTORY_DXR_RT=1` or diagnostic probing runs at startup.
pub(crate) fn log_capabilities(device: &ID3D12Device) {
    let Some(tier) = probe_tier(device) else {
        return;
    };
    if enabled() {
        tracing::info!(
            tier = tier.0,
            tier_1_1 = tier.0 >= D3D12_RAYTRACING_TIER_1_1.0,
            "DXR hardware ray tracing enabled (VICTORY_DXR_RT=1)"
        );
    } else {
        tracing::debug!(tier = tier.0, "DXR device capability probed (opt-in off)");
    }
}

/// Aggregate build and compaction counters recorded by [`DxrBackend`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct DxrStats {
    pub(crate) blas_builds: u64,
    pub(crate) blas_compactions: u64,
    pub(crate) tlas_builds: u64,
    pub(crate) triangles_uploaded: u64,
    pub(crate) pre_compact_bytes: u64,
    pub(crate) post_compact_bytes: u64,
}

/// Bottom-level acceleration structure holding triangle geometry in `DEFAULT` VRAM.
pub(crate) struct DxrBlas {
    pub(crate) resource: ID3D12Resource,
    pub(crate) raw_size: u64,
    pub(crate) compacted_size: u64,
    pub(crate) triangle_count: u32,
}

impl DxrBlas {
    pub(crate) fn gpu_va(&self) -> u64 {
        // SAFETY: live D3D12 buffer resource.
        unsafe { self.resource.GetGPUVirtualAddress() }
    }
}

/// Top-level acceleration structure referencing one or more [`DxrBlas`] instances.
pub(crate) struct DxrTlas {
    pub(crate) resource: ID3D12Resource,
    pub(crate) size: u64,
}

impl DxrTlas {
    pub(crate) fn gpu_va(&self) -> u64 {
        // SAFETY: live D3D12 buffer resource.
        unsafe { self.resource.GetGPUVirtualAddress() }
    }

    /// Writes a D3D12 `RAYTRACING_ACCELERATION_STRUCTURE` SRV descriptor at `dest_handle`.
    pub(crate) fn write_srv(&self, device: &ID3D12Device, dest_handle: D3D12_CPU_DESCRIPTOR_HANDLE) {
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_UNKNOWN,
            ViewDimension: D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                RaytracingAccelerationStructure: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_SRV {
                    Location: self.gpu_va(),
                },
            },
        };
        // SAFETY: `None` resource pointer is required for acceleration structure SRVs; `dest_handle` is valid.
        unsafe { device.CreateShaderResourceView(None, Some(&desc), dest_handle) };
    }
}

/// One top-level BLAS instance record encoded into `D3D12_RAYTRACING_INSTANCE_DESC`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DxrInstance {
    pub(crate) transform: [f32; 12],
    pub(crate) instance_id: u32,
    pub(crate) mask: u8,
    pub(crate) hit_group_offset: u32,
    pub(crate) flags: i32,
    pub(crate) blas_va: u64,
}

impl DxrInstance {
    /// Identity-transform instance referencing `blas`.
    pub(crate) fn identity(blas: &DxrBlas, instance_id: u32) -> Self {
        Self {
            transform: [
                1.0, 0.0, 0.0, 0.0, //
                0.0, 1.0, 0.0, 0.0, //
                0.0, 0.0, 1.0, 0.0, //
            ],
            instance_id,
            mask: 0xFF,
            hit_group_offset: 0,
            flags: D3D12_RAYTRACING_INSTANCE_FLAG_NONE.0,
            blas_va: blas.gpu_va(),
        }
    }

    fn into_d3d(self) -> D3D12_RAYTRACING_INSTANCE_DESC {
        D3D12_RAYTRACING_INSTANCE_DESC {
            Transform: self.transform,
            _bitfield1: (self.instance_id & 0x00ff_ffff) | (u32::from(self.mask) << 24),
            _bitfield2: (self.hit_group_offset & 0x00ff_ffff) | ((self.flags as u32) << 24),
            AccelerationStructure: self.blas_va,
        }
    }
}

struct RayQueryPipeline {
    root_sig: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

/// Dedicated DXR Tier 1.1 acceleration-structure and `RayQuery` compute manager.
pub(crate) struct DxrBackend {
    device: ID3D12Device,
    device5: ID3D12Device5,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list4: ID3D12GraphicsCommandList4,
    fence: ID3D12Fence,
    fence_value: u64,
    event: HANDLE,
    tier: D3D12_RAYTRACING_TIER,
    stats: DxrStats,
    pipeline: Option<RayQueryPipeline>,
}

impl Drop for DxrBackend {
    fn drop(&mut self) {
        if !self.event.is_invalid() {
            // SAFETY: owned Win32 event handle created by `CreateEventW`.
            unsafe {
                let _ = CloseHandle(self.event);
            }
        }
    }
}

fn buffer_desc(size: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: size.max(4),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
    }
}

fn err_str(ctx: &str, e: impl std::fmt::Display) -> String {
    format!("DXR {ctx}: {e}")
}

impl DxrBackend {
    /// Initializes DXR Tier 1.1 interfaces on `device`. Fails cleanly if Tier 1.1 is unavailable.
    pub(crate) fn new(device: &ID3D12Device) -> Result<Self, String> {
        let tier = probe_tier(device).ok_or_else(|| "D3D12_FEATURE_D3D12_OPTIONS5 unsupported".to_owned())?;
        if tier.0 < D3D12_RAYTRACING_TIER_1_1.0 {
            return Err(format!("DXR Tier 1.1 required for RayQuery (got tier {})", tier.0));
        }
        let device5: ID3D12Device5 = device
            .cast()
            .map_err(|e| err_str("cast ID3D12Device5", e))?;
        // SAFETY: plain D3D12 queue/allocator/list/fence/event creation.
        unsafe {
            let queue: ID3D12CommandQueue = device5
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .map_err(|e| err_str("CreateCommandQueue", e))?;
            let allocator: ID3D12CommandAllocator = device5
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .map_err(|e| err_str("CreateCommandAllocator", e))?;
            let list4: ID3D12GraphicsCommandList4 = device5
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .map_err(|e| err_str("CreateCommandList", e))?;
            list4.Close().map_err(|e| err_str("initial Close", e))?;
            let fence: ID3D12Fence = device5
                .CreateFence(0, D3D12_FENCE_FLAG_NONE)
                .map_err(|e| err_str("CreateFence", e))?;
            let event = CreateEventW(None, false, false, None)
                .map_err(|e| err_str("CreateEventW", e))?;
            Ok(Self {
                device: device.clone(),
                device5,
                queue,
                allocator,
                list4,
                fence,
                fence_value: 0,
                event,
                tier,
                stats: DxrStats::default(),
                pipeline: None,
            })
        }
    }

    pub(crate) const fn tier(&self) -> D3D12_RAYTRACING_TIER {
        self.tier
    }

    pub(crate) const fn stats(&self) -> DxrStats {
        self.stats
    }

    fn create_buffer(
        &self,
        heap_type: D3D12_HEAP_TYPE,
        size: u64,
        flags: D3D12_RESOURCE_FLAGS,
        initial_state: D3D12_RESOURCE_STATES,
    ) -> Result<ID3D12Resource, String> {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: heap_type,
            ..Default::default()
        };
        let desc = buffer_desc(size, flags);
        let mut res: Option<ID3D12Resource> = None;
        // SAFETY: valid heap properties, buffer desc, and out resource pointer.
        unsafe {
            self.device5
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    initial_state,
                    None,
                    &mut res,
                )
                .map_err(|e| err_str("CreateCommittedResource", e))?;
        }
        res.ok_or_else(|| "CreateCommittedResource returned null".to_owned())
    }

    fn create_upload_bytes(&self, bytes: &[u8]) -> Result<ID3D12Resource, String> {
        let buf = self.create_buffer(
            D3D12_HEAP_TYPE_UPLOAD,
            bytes.len() as u64,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        )?;
        // SAFETY: UPLOAD buffer maps CPU-writable for its exact allocation byte length.
        unsafe {
            let mut ptr = std::ptr::null_mut();
            buf.Map(0, None, Some(&mut ptr))
                .map_err(|e| err_str("Map upload", e))?;
            if !bytes.is_empty() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len());
            }
            buf.Unmap(0, None);
        }
        Ok(buf)
    }

    fn begin_list(&self) -> Result<(), String> {
        // SAFETY: allocator & list are idle between fence waits in this backend.
        unsafe {
            self.allocator.Reset().map_err(|e| err_str("allocator Reset", e))?;
            self.list4
                .Reset(&self.allocator, None)
                .map_err(|e| err_str("list4 Reset", e))?;
        }
        Ok(())
    }

    fn submit_and_wait(&mut self) -> Result<(), String> {
        self.fence_value += 1;
        let target = self.fence_value;
        // SAFETY: closing recorded command list, submitting on owned queue, waiting for fence.
        unsafe {
            self.list4.Close().map_err(|e| err_str("list4 Close", e))?;
            let list_base: ID3D12CommandList = self.list4.cast().map_err(|e| err_str("cast CommandList", e))?;
            self.queue.ExecuteCommandLists(&[Some(list_base)]);
            self.queue.Signal(&self.fence, target).map_err(|e| err_str("queue Signal", e))?;
            if self.fence.GetCompletedValue() < target {
                self.fence
                    .SetEventOnCompletion(target, self.event)
                    .map_err(|e| err_str("SetEventOnCompletion", e))?;
                let _ = WaitForSingleObject(self.event, INFINITE);
            }
        }
        Ok(())
    }

    fn uav_barrier(&self, res: &ID3D12Resource) {
        let barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(res.clone())),
                }),
            },
        };
        // SAFETY: live resource referenced while list records.
        unsafe { self.list4.ResourceBarrier(&[barrier]) };
    }

    fn transition(
        &self,
        res: &ID3D12Resource,
        before: D3D12_RESOURCE_STATES,
        after: D3D12_RESOURCE_STATES,
    ) {
        let barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(res.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        };
        // SAFETY: valid state transition on live resource.
        unsafe { self.list4.ResourceBarrier(&[barrier]) };
    }

    /// Builds an uncompacted BLAS from extracted Xbox triangle geometry and reads back its
    /// postbuild compacted size through an isolated Tier 1 (`READBACK`) L0 buffer.
    pub(crate) fn build_blas(&mut self, geom: &ExtractedGeometry) -> Result<DxrBlas, String> {
        if geom.indices.is_empty() || !geom.indices.len().is_multiple_of(3) {
            return Err("ExtractedGeometry contains no valid triangles".to_owned());
        }

        let vb_bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(
                geom.vertices.as_ptr().cast(),
                std::mem::size_of_val(geom.vertices.as_slice()),
            )
        };
        let ib_bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(
                geom.indices.as_ptr().cast(),
                std::mem::size_of_val(geom.indices.as_slice()),
            )
        };
        let vb = self.create_upload_bytes(vb_bytes)?;
        let ib = self.create_upload_bytes(ib_bytes)?;

        // SAFETY: reading GPU virtual addresses of live buffers and querying prebuild info.
        let (geom_desc, prebuild) = unsafe {
            let geom_desc = D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                        Transform3x4: 0,
                        IndexFormat: DXGI_FORMAT_R32_UINT,
                        VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                        IndexCount: geom.indices.len() as u32,
                        VertexCount: geom.vertices.len() as u32,
                        IndexBuffer: ib.GetGPUVirtualAddress(),
                        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                            StartAddress: vb.GetGPUVirtualAddress(),
                            StrideInBytes: 12,
                        },
                    },
                },
            };
            let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
                Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION
                    | D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
                NumDescs: 1,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    pGeometryDescs: &geom_desc,
                },
            };
            let mut prebuild = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            self.device5
                .GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut prebuild);
            (geom_desc, prebuild)
        };

        let raw_size = align_up(prebuild.ResultDataMaxSizeInBytes, AS_ALIGNMENT);
        let scratch_size = align_up(prebuild.ScratchDataSizeInBytes, AS_ALIGNMENT);
        let blas_res = self.create_buffer(
            D3D12_HEAP_TYPE_DEFAULT,
            raw_size,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;
        let scratch = self.create_buffer(
            D3D12_HEAP_TYPE_DEFAULT,
            scratch_size,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COMMON,
        )?;

        // Tier 1 readback routing: dedicated 8-byte UAV + dedicated L0 READBACK buffer,
        // avoiding any aliasing with dynamic title shadow buffers.
        let size_uav = self.create_buffer(
            D3D12_HEAP_TYPE_DEFAULT,
            8,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COMMON,
        )?;
        let size_readback = self.create_buffer(
            D3D12_HEAP_TYPE_READBACK,
            8,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )?;

        self.begin_list()?;
        // SAFETY: live buffers & descriptors kept alive past submit_and_wait().
        unsafe {
            let build_desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: blas_res.GetGPUVirtualAddress(),
                Inputs: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                    Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
                    Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION
                        | D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
                    NumDescs: 1,
                    DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                    Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                        pGeometryDescs: &geom_desc,
                    },
                },
                SourceAccelerationStructureData: 0,
                ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
            };
            let postbuild = [D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                DestBuffer: size_uav.GetGPUVirtualAddress(),
                InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
            }];
            self.list4
                .BuildRaytracingAccelerationStructure(&build_desc, Some(&postbuild));
            self.uav_barrier(&blas_res);
            self.uav_barrier(&size_uav);
            self.transition(
                &size_uav,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            );
            self.list4.CopyBufferRegion(&size_readback, 0, &size_uav, 0, 8);
        }
        self.submit_and_wait()?;

        // SAFETY: GPU finished; read 8-byte compacted size from Tier 1 readback heap.
        let compacted_size = unsafe {
            let mut ptr = std::ptr::null_mut();
            size_readback
                .Map(0, None, Some(&mut ptr))
                .map_err(|e| err_str("Map compacted_size readback", e))?;
            let val = std::ptr::read_unaligned(
                ptr.cast::<D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE_DESC>(),
            )
            .CompactedSizeInBytes;
            size_readback.Unmap(0, None);
            align_up(val.max(256), AS_ALIGNMENT)
        };

        let tri_count = (geom.indices.len() / 3) as u32;
        self.stats.blas_builds += 1;
        self.stats.triangles_uploaded += u64::from(tri_count);
        self.stats.pre_compact_bytes += raw_size;

        Ok(DxrBlas {
            resource: blas_res,
            raw_size,
            compacted_size,
            triangle_count: tri_count,
        })
    }

    /// Compacts `blas` using [`CopyRaytracingAccelerationStructure`] (`MODE_COMPACT`).
    pub(crate) fn compact_blas(&mut self, blas: DxrBlas) -> Result<DxrBlas, String> {
        let target_size = blas.compacted_size.min(blas.raw_size);
        let dst = self.create_buffer(
            D3D12_HEAP_TYPE_DEFAULT,
            target_size,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;
        self.begin_list()?;
        // SAFETY: source BLAS is finished and stays alive across submit_and_wait().
        unsafe {
            self.list4.CopyRaytracingAccelerationStructure(
                dst.GetGPUVirtualAddress(),
                blas.gpu_va(),
                D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT,
            );
            self.uav_barrier(&dst);
        }
        self.submit_and_wait()?;

        self.stats.blas_compactions += 1;
        self.stats.post_compact_bytes += target_size;
        Ok(DxrBlas {
            resource: dst,
            raw_size: blas.raw_size,
            compacted_size: target_size,
            triangle_count: blas.triangle_count,
        })
    }

    /// Builds a top-level acceleration structure over `instances`.
    pub(crate) fn build_tlas(&mut self, instances: &[DxrInstance]) -> Result<DxrTlas, String> {
        if instances.is_empty() {
            return Err("build_tlas requires at least one instance".to_owned());
        }
        let d3d_instances: Vec<D3D12_RAYTRACING_INSTANCE_DESC> =
            instances.iter().map(|i| i.into_d3d()).collect();
        let inst_bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(
                d3d_instances.as_ptr().cast(),
                std::mem::size_of_val(d3d_instances.as_slice()),
            )
        };
        let inst_buf = self.create_upload_bytes(inst_bytes)?;

        // SAFETY: query prebuild info for TOP_LEVEL acceleration structure.
        let (inputs, prebuild) = unsafe {
            let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
                Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
                NumDescs: instances.len() as u32,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    InstanceDescs: inst_buf.GetGPUVirtualAddress(),
                },
            };
            let mut prebuild = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            self.device5
                .GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut prebuild);
            (inputs, prebuild)
        };

        let tlas_size = align_up(prebuild.ResultDataMaxSizeInBytes, AS_ALIGNMENT);
        let scratch_size = align_up(prebuild.ScratchDataSizeInBytes, AS_ALIGNMENT);
        let tlas_res = self.create_buffer(
            D3D12_HEAP_TYPE_DEFAULT,
            tlas_size,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;
        let scratch = self.create_buffer(
            D3D12_HEAP_TYPE_DEFAULT,
            scratch_size,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COMMON,
        )?;

        self.begin_list()?;
        // SAFETY: inst_buf, tlas_res, and scratch stay live past submit_and_wait().
        unsafe {
            let build_desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: tlas_res.GetGPUVirtualAddress(),
                Inputs: inputs,
                SourceAccelerationStructureData: 0,
                ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
            };
            self.list4.BuildRaytracingAccelerationStructure(&build_desc, None);
            self.uav_barrier(&tlas_res);
        }
        self.submit_and_wait()?;

        self.stats.tlas_builds += 1;
        Ok(DxrTlas {
            resource: tlas_res,
            size: tlas_size,
        })
    }

    fn ensure_pipeline(&mut self) -> Result<(&ID3D12RootSignature, &ID3D12PipelineState), String> {
        if self.pipeline.is_none() {
            static DXIL_CS: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
            let dxil = DXIL_CS
                .get_or_init(compile_rayquery_cs)
                .as_ref()
                .map_err(|e| e.clone())?;

            let params = [
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        Constants: D3D12_ROOT_CONSTANTS {
                            ShaderRegister: 0,
                            RegisterSpace: 0,
                            Num32BitValues: 1,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        Descriptor: D3D12_ROOT_DESCRIPTOR {
                            ShaderRegister: 0,
                            RegisterSpace: 0,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        Descriptor: D3D12_ROOT_DESCRIPTOR {
                            ShaderRegister: 1,
                            RegisterSpace: 0,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        Descriptor: D3D12_ROOT_DESCRIPTOR {
                            ShaderRegister: 0,
                            RegisterSpace: 0,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
            ];
            let rs_desc = D3D12_ROOT_SIGNATURE_DESC {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                NumStaticSamplers: 0,
                pStaticSamplers: std::ptr::null(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
            };
            // SAFETY: serialize root signature and create compute PSO from validated SM 6.5 DXIL.
            let made = unsafe {
                let mut blob = None;
                let mut err = None;
                D3D12SerializeRootSignature(
                    &rs_desc,
                    D3D_ROOT_SIGNATURE_VERSION_1,
                    &mut blob,
                    Some(&mut err),
                )
                .map_err(|e| err_str("D3D12SerializeRootSignature", e))?;
                let blob = blob.ok_or_else(|| "null serialized root signature blob".to_owned())?;
                let slice = std::slice::from_raw_parts(
                    blob.GetBufferPointer().cast::<u8>(),
                    blob.GetBufferSize(),
                );
                let root_sig: ID3D12RootSignature = self
                    .device
                    .CreateRootSignature(0, slice)
                    .map_err(|e| err_str("CreateRootSignature", e))?;
                let pso_desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::ManuallyDrop::new(Some(root_sig.clone())),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: dxil.as_ptr().cast(),
                        BytecodeLength: dxil.len(),
                    },
                    ..Default::default()
                };
                let pso: ID3D12PipelineState = self
                    .device
                    .CreateComputePipelineState(&pso_desc)
                    .map_err(|e| err_str("CreateComputePipelineState", e))?;
                RayQueryPipeline { root_sig, pso }
            };
            self.pipeline = Some(made);
        }
        let p = self.pipeline.as_ref().expect("pipeline initialized");
        Ok((&p.root_sig, &p.pso))
    }

    /// Traces `rays` through `tlas` using SM 6.5 hardware `RayQuery` and reads back hits.
    pub(crate) fn trace_rays(&mut self, tlas: &DxrTlas, rays: &[RayInput]) -> Result<Vec<RayHit>, String> {
        if rays.is_empty() {
            return Ok(Vec::new());
        }
        let ray_bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(rays.as_ptr().cast(), std::mem::size_of_val(rays))
        };
        let ray_buf = self.create_upload_bytes(ray_bytes)?;
        let out_bytes = (rays.len() * std::mem::size_of::<RayHit>()) as u64;
        let hit_uav = self.create_buffer(
            D3D12_HEAP_TYPE_DEFAULT,
            out_bytes,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COMMON,
        )?;
        let hit_readback = self.create_buffer(
            D3D12_HEAP_TYPE_READBACK,
            out_bytes,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )?;

        self.ensure_pipeline()?;
        self.begin_list()?;
        let tlas_va = tlas.gpu_va();
        let groups = (rays.len() as u32).div_ceil(64);
        // SAFETY: pipeline, root descriptors, UAV, and readback stay alive past submit_and_wait().
        unsafe {
            let p = self.pipeline.as_ref().expect("pipeline initialized");
            self.list4.SetComputeRootSignature(&p.root_sig);
            self.list4.SetPipelineState(&p.pso);
            self.list4
                .SetComputeRoot32BitConstant(0, rays.len() as u32, 0);
            self.list4.SetComputeRootShaderResourceView(1, tlas_va);
            self.list4
                .SetComputeRootShaderResourceView(2, ray_buf.GetGPUVirtualAddress());
            self.list4
                .SetComputeRootUnorderedAccessView(3, hit_uav.GetGPUVirtualAddress());
            self.list4.Dispatch(groups, 1, 1);
            self.uav_barrier(&hit_uav);
            self.transition(
                &hit_uav,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            );
            self.list4
                .CopyBufferRegion(&hit_readback, 0, &hit_uav, 0, out_bytes);
        }
        self.submit_and_wait()?;

        let mut out = Vec::with_capacity(rays.len());
        // SAFETY: GPU completed; read hit records from Tier 1 readback buffer.
        unsafe {
            let mut ptr = std::ptr::null_mut();
            hit_readback
                .Map(0, None, Some(&mut ptr))
                .map_err(|e| err_str("Map hits readback", e))?;
            let slice = std::slice::from_raw_parts(ptr.cast::<RayHit>(), rays.len());
            out.extend_from_slice(slice);
            hit_readback.Unmap(0, None);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rt::bvh_extract::{
        encode_pointer, extract_from_bvh, pointer_byte_offset,
        tests::{pack_box32_node, pack_triangle_node},
    };
    use victory_shader::bvh;

    fn read_words_128(buf: &[u8], offset: usize) -> [u32; 28] {
        let mut w = [0u32; 28];
        for (i, cell) in w.iter_mut().enumerate() {
            let at = offset + i * 4;
            if at + 4 <= buf.len() {
                *cell = u32::from_le_bytes(buf[at..at + 4].try_into().unwrap());
            }
        }
        w
    }

    fn cpu_trace_bvh(buf: &[u8], root: u32, ray: &RayInput) -> (bool, f32, [f32; 2]) {
        let mut bvh_ray = bvh::Ray::new(ray.origin, ray.direction, ray.t_max);
        let mut stack = vec![root];
        let mut best_t = ray.t_max;
        let mut best_bary = [0.0f32; 2];
        let mut hit = false;

        while let Some(ptr) = stack.pop() {
            if ptr == bvh::NONE {
                continue;
            }
            let kind = bvh::kind(u64::from(ptr));
            let offset = pointer_byte_offset(ptr);
            let words = read_words_128(buf, offset);
            match kind {
                0..=3 => {
                    let res = bvh::intersect(&words, kind, &bvh_ray, true).map(f32::from_bits);
                    let [t_num, det, i_num, j_num] = res;
                    if t_num != f32::INFINITY && det != 0.0 {
                        let t = t_num / det;
                        if t >= ray.t_min && t < best_t {
                            hit = true;
                            best_t = t;
                            best_bary = [i_num / det, j_num / det];
                            bvh_ray.extent = t;
                        }
                    }
                }
                4 | 5 => {
                    let next = bvh::intersect(&words, kind, &bvh_ray, true);
                    for &c in next.iter().rev() {
                        if c != bvh::NONE {
                            stack.push(c);
                        }
                    }
                }
                _ => {}
            }
        }
        (hit, best_t, best_bary)
    }

    fn build_sample_scene_bvh() -> (Vec<u8>, u32) {
        // Root FP32 box at offset 0 -> two triangle nodes at offsets 128 and 192:
        // - Tri 0 (z = 5): standard id_byte=9 (first=0, I=1, J=2)
        // - Tri 1 (z = 8): behind Tri 0, larger extent, permuted id_byte (I=2, J=0 => byte 2)
        // - Tri 2 (quad neighbor in node 1, k=1): stacked behind Tri 1 at z = 11
        let mut buf = vec![0u8; 256];
        let tri_a = [[0.0, 2.0, 5.0], [2.0, -2.0, 5.0], [-2.0, -2.0, 5.0]];
        let tri_a_words = pack_triangle_node(&tri_a, 9);

        let v0 = [-4.0, 3.0, 8.0];
        let v1 = [4.0, 3.0, 8.0];
        let v2 = [0.0, -4.0, 8.0];
        let v3 = [5.0, -2.0, 11.0];
        let v4 = [-5.0, -2.0, 11.0];
        // Note k=0 uses node vertices [0,1,2]; k=1 uses [1,3,2]; id_byte0 = 2 (I=2,J=0), id_byte1 = 9
        let tri_b_words = pack_triangle_node(&[v0, v1, v2, v3, v4], 2 | (9 << 8));

        let root_ptr = encode_pointer(0, 5);
        let c0 = encode_pointer(128, 0);
        let c1 = encode_pointer(192, 0);
        let c2 = encode_pointer(192, 1);
        let box_words = pack_box32_node(
            [c0, c1, c2, bvh::NONE],
            [
                [-2.0, -2.0, 5.0, 2.0, 2.0, 5.0],
                [-4.0, -4.0, 8.0, 4.0, 3.0, 8.0],
                [-5.0, -4.0, 8.0, 5.0, 3.0, 11.0],
                [0.0; 6],
            ],
        );

        let write = |dst: &mut [u8], at: usize, w: &[u32]| {
            for (i, val) in w.iter().enumerate() {
                dst[at + i * 4..at + i * 4 + 4].copy_from_slice(&val.to_le_bytes());
            }
        };
        write(&mut buf, 0, &box_words);
        write(&mut buf, 128, &tri_a_words);
        write(&mut buf, 192, &tri_b_words);
        (buf, root_ptr)
    }

    #[test]
    fn dxr_rayquery_matches_cpu_bvh_reference_on_rtx() {
        let Some(host) = crate::host::host() else {
            eprintln!("no host GPU available; skipped DXR parity test");
            return;
        };
        let Some(tier) = probe_tier(&host.device) else {
            eprintln!("D3D12_FEATURE_D3D12_OPTIONS5 unsupported; skipped");
            return;
        };
        if host.software || tier.0 < D3D12_RAYTRACING_TIER_1_1.0 {
            eprintln!("hardware DXR Tier 1.1 unavailable (tier={}); skipped", tier.0);
            return;
        }

        let (bvh_bytes, root_ptr) = build_sample_scene_bvh();
        let geom = extract_from_bvh(&bvh_bytes, root_ptr).expect("extract scene BVH");
        assert_eq!(geom.indices.len() / 3, 3);

        let mut backend = DxrBackend::new(&host.device).expect("create DXR Tier 1.1 backend");
        assert!(backend.tier().0 >= D3D12_RAYTRACING_TIER_1_1.0);

        let raw_blas = backend.build_blas(&geom).expect("build BLAS");
        assert!(raw_blas.compacted_size > 0 && raw_blas.compacted_size <= raw_blas.raw_size);
        let compacted_blas = backend.compact_blas(raw_blas).expect("compact BLAS");
        let tlas = backend
            .build_tlas(&[DxrInstance::identity(&compacted_blas, 42)])
            .expect("build TLAS");
        assert!(tlas.size > 0);

        // Verify TLAS SRV descriptor creation succeeds cleanly.
        unsafe {
            let srv_heap: ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })
                .expect("descriptor heap");
            tlas.write_srv(&host.device, srv_heap.GetCPUDescriptorHandleForHeapStart());
        }

        let rays = vec![
            // 1. Direct center hit on front triangle A (z=5)
            RayInput { origin: [0.0, 0.0, 0.0], t_min: 1e-4, direction: [0.0, 0.0, 1.0], t_max: 100.0 },
            // 2. Hit on permuted-barycentric triangle B (outside A)
            RayInput { origin: [2.5, 2.0, 0.0], t_min: 1e-4, direction: [0.0, 0.0, 1.0], t_max: 100.0 },
            // 3. Hit on third triangle C (k=1) at z=11
            RayInput { origin: [3.2, 0.5, 0.0], t_min: 1e-4, direction: [0.0, 0.0, 1.0], t_max: 100.0 },
            // 4. Oblique ray hitting front triangle A even though B sits behind it
            RayInput { origin: [0.5, -0.5, 1.0], t_min: 1e-4, direction: [0.05, 0.1, 1.0], t_max: 100.0 },
            // 5. Miss far to the side
            RayInput { origin: [12.0, 0.0, 0.0], t_min: 1e-4, direction: [0.0, 0.0, 1.0], t_max: 100.0 },
            // 6. Miss behind ray origin (pointing +Z from behind everything)
            RayInput { origin: [0.0, 0.0, 20.0], t_min: 1e-4, direction: [0.0, 0.0, 1.0], t_max: 100.0 },
            // 7. Reverse ray from behind hitting back face of A
            RayInput { origin: [0.25, -0.25, 6.5], t_min: 1e-4, direction: [0.0, 0.0, -1.0], t_max: 100.0 },
        ];

        let gpu_hits = backend.trace_rays(&tlas, &rays).expect("trace_rays via DXR RayQuery");
        assert_eq!(gpu_hits.len(), rays.len());

        for (idx, (ray, gpu)) in rays.iter().zip(&gpu_hits).enumerate() {
            let (cpu_hit, cpu_t, cpu_bary) = cpu_trace_bvh(&bvh_bytes, root_ptr, ray);
            assert_eq!(gpu.hit != 0, cpu_hit, "ray {idx} hit mismatch: gpu={gpu:?}");
            if cpu_hit {
                assert_eq!(gpu.instance_id, 42);
                assert!(
                    (gpu.t - cpu_t).abs() < 1e-4,
                    "ray {idx} t mismatch: gpu={} cpu={cpu_t}",
                    gpu.t
                );
                assert!(
                    (gpu.bary[0] - cpu_bary[0]).abs() < 1e-4
                        && (gpu.bary[1] - cpu_bary[1]).abs() < 1e-4,
                    "ray {idx} bary mismatch: gpu={:?} cpu={cpu_bary:?}",
                    gpu.bary
                );
            }
        }
    }

    #[test]
    fn dxr_rayquery_throughput_on_rtx() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let Some(tier) = probe_tier(&host.device) else {
            return;
        };
        if host.software || tier.0 < D3D12_RAYTRACING_TIER_1_1.0 {
            return;
        }

        let (bvh_bytes, root_ptr) = build_sample_scene_bvh();
        let geom = extract_from_bvh(&bvh_bytes, root_ptr).expect("extract scene BVH");
        let mut backend = DxrBackend::new(&host.device).expect("create DXR backend");
        let raw_blas = backend.build_blas(&geom).expect("build BLAS");
        let blas = backend.compact_blas(raw_blas).expect("compact BLAS");
        let tlas = backend.build_tlas(&[DxrInstance::identity(&blas, 0)]).expect("build TLAS");

        const N: usize = 65_536;
        let rays: Vec<RayInput> = (0..N)
            .map(|i| {
                let x = ((i % 256) as f32 / 255.0) * 10.0 - 5.0;
                let y = ((i / 256) as f32 / 255.0) * 10.0 - 5.0;
                RayInput {
                    origin: [x, y, 0.0],
                    t_min: 1e-4,
                    direction: [0.0, 0.0, 1.0],
                    t_max: 100.0,
                }
            })
            .collect();

        // Warmup dispatch + timed dispatch.
        let _ = backend.trace_rays(&tlas, &rays[..256]).expect("warmup dispatch");
        let t0 = std::time::Instant::now();
        let hits = backend.trace_rays(&tlas, &rays).expect("65k batch dispatch");
        let gpu_dt = t0.elapsed();
        let hit_count = hits.iter().filter(|h| h.hit != 0).count();
        assert!(hit_count > 10_000, "expected substantial hits, got {hit_count}");

        let t_cpu0 = std::time::Instant::now();
        let cpu_hits = rays
            .iter()
            .step_by(16)
            .filter(|r| cpu_trace_bvh(&bvh_bytes, root_ptr, r).0)
            .count();
        let cpu_dt_scaled = t_cpu0.elapsed().as_secs_f64() * 16.0;
        let stats = backend.stats();
        println!(
            "DXR RTX Bench: {} rays in {:.2} ms ({:.2} Mrays/s incl. readback) vs CPU ref est {:.2} ms ({:.2}x); BLAS {} -> {} B; hits={}/{} (cpu_sample={})",
            N,
            gpu_dt.as_secs_f64() * 1e3,
            (N as f64 / 1e6) / gpu_dt.as_secs_f64(),
            cpu_dt_scaled * 1e3,
            cpu_dt_scaled / gpu_dt.as_secs_f64(),
            stats.pre_compact_bytes,
            stats.post_compact_bytes,
            hit_count,
            N,
            cpu_hits
        );
    }
}
