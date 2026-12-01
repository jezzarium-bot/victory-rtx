//! Hardware ray tracing support for NVIDIA RTX GPUs (`VICTORY_DXR_RT=1`).
//!
//! Structured as two clean layers:
//! - [`bvh_extract`]: pure parser lifting Xbox RDNA2 64-byte/128-byte BVH buffers
//!   (matching `victory_shader::bvh`) into indexed DXR triangle/instance geometry.

#![cfg_attr(not(test), allow(dead_code))]

pub(crate) mod bvh_extract;
