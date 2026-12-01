//! Hardware ray tracing support for NVIDIA RTX GPUs (`VICTORY_DXR_RT=1`).
//!
//! Structured as two clean layers:
//! - [`bvh_extract`]: pure parser lifting Xbox RDNA2 64-byte/128-byte BVH buffers
//!   (matching `victory_shader::bvh`) into indexed DXR triangle/instance geometry.
//! - [`dxr`]: D3D12 DXR Tier 1.1 (`ID3D12Device5`) BLAS/TLAS acceleration-structure
//!   manager, Tier 1 (`DirectL0`) compacted-size readbacks, and `RayQuery` runner.

#![cfg_attr(not(test), allow(dead_code))]

pub(crate) mod bvh_extract;
pub(crate) mod dxr;
