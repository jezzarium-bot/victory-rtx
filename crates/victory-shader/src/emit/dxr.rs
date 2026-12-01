//! SM 6.5 DXR `RayQuery` (`TraceRayInline`) HLSL emitter and compiler.
//!
//! Produces a hardware-accelerated ray-traversal compute shader compiled via
//! Windows SDK `dxc.exe` (`cs_6_5`) and verified through `dxil.dll`
//! (`IDxcValidator`). Shares `#[repr(C)]` [`RayInput`] and [`RayHit`] ABI
//! definitions with `victory_gpu::rt::dxr`.

use std::path::PathBuf;
use std::process::Command;

use super::validator::Validator;

/// Per-ray input record matching HLSL `struct RayInput` (`t1, space0`, 32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RayInput {
    pub origin: [f32; 3],
    pub t_min: f32,
    pub direction: [f32; 3],
    pub t_max: f32,
}

/// Per-ray committed hit record matching HLSL `struct RayHit` (`u0, space0`, 32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RayHit {
    pub hit: u32,
    pub t: f32,
    pub bary: [f32; 2],
    pub primitive_id: u32,
    pub instance_id: u32,
    pub pad0: u32,
    pub pad1: u32,
}

const RAYQUERY_HLSL: &str = r#"
RaytracingAccelerationStructure SceneBvh : register(t0, space0);

struct RayInput {
    float3 origin;
    float t_min;
    float3 direction;
    float t_max;
};

struct RayHit {
    uint hit;
    float t;
    float2 bary;
    uint primitive_id;
    uint instance_id;
    uint pad0;
    uint pad1;
};

StructuredBuffer<RayInput> Rays : register(t1, space0);
RWStructuredBuffer<RayHit> Hits : register(u0, space0);

cbuffer DispatchInfo : register(b0, space0) {
    uint ray_count;
};

[numthreads(64, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= ray_count) {
        return;
    }

    RayInput r = Rays[tid.x];
    RayDesc desc;
    desc.Origin = r.origin;
    desc.TMin = r.t_min;
    desc.Direction = r.direction;
    desc.TMax = r.t_max;

    RayQuery<RAY_FLAG_NONE> q;
    q.TraceRayInline(SceneBvh, RAY_FLAG_NONE, 0xFF, desc);
    while (q.Proceed()) {
        if (q.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE) {
            q.CommitNonOpaqueTriangleHit();
        }
    }

    RayHit out_hit;
    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT) {
        out_hit.hit = 1u;
        out_hit.t = q.CommittedRayT();
        out_hit.bary = q.CommittedTriangleBarycentrics();
        out_hit.primitive_id = q.CommittedPrimitiveIndex();
        out_hit.instance_id = q.CommittedInstanceID();
    } else {
        out_hit.hit = 0u;
        out_hit.t = r.t_max;
        out_hit.bary = float2(0.0, 0.0);
        out_hit.primitive_id = 0xFFFFFFFFu;
        out_hit.instance_id = 0xFFFFFFFFu;
    }
    out_hit.pad0 = 0u;
    out_hit.pad1 = 0u;
    Hits[tid.x] = out_hit;
}
"#;

/// Returns the HLSL source of the SM 6.5 `RayQuery` compute traversal shader.
pub fn emit_rayquery_hlsl() -> &'static str {
    RAYQUERY_HLSL
}

/// Locates `dxc.exe` from `VICTORY_DXC`, Windows SDK `bin\*\x64\dxc.exe`, or `PATH`.
pub fn find_dxc_exe() -> PathBuf {
    if let Some(path) = std::env::var_os("VICTORY_DXC") {
        return PathBuf::from(path);
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(&kits) {
        let mut versions: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path().join(r"x64\dxc.exe"))
            .filter(|p| p.exists())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return latest;
        }
    }
    PathBuf::from("dxc.exe")
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Compiles [`emit_rayquery_hlsl`] with `dxc.exe -T cs_6_5 -E main` and validates via `dxil.dll`.
pub fn compile_rayquery_cs() -> Result<Vec<u8>, String> {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir();
    let src_path = dir.join(format!("victory-rayquery-{pid}-{seq}.hlsl"));
    let out_path = dir.join(format!("victory-rayquery-{pid}-{seq}.dxil"));
    let _src_guard = TempFileGuard(src_path.clone());
    let _out_guard = TempFileGuard(out_path.clone());

    std::fs::write(&src_path, RAYQUERY_HLSL)
        .map_err(|e| format!("failed to write temporary RayQuery HLSL: {e}"))?;

    let dxc = find_dxc_exe();
    let output = Command::new(&dxc)
        .args(["-T", "cs_6_5", "-E", "main", "-O3", "-Fo"])
        .arg(&out_path)
        .arg(&src_path)
        .output()
        .map_err(|e| format!("failed to invoke dxc at {}: {e}", dxc.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "dxc ({}) failed ({}): {stderr} {stdout}",
            dxc.display(),
            output.status
        ));
    }

    let mut dxil = std::fs::read(&out_path)
        .map_err(|e| format!("failed to read compiled RayQuery DXIL: {e}"))?;

    if let Some(dll) = Validator::default_path() {
        let mut validator = Validator::load(Some(&dll))?;
        validator.validate(&mut dxil)?;
    }

    Ok(dxil)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rayquery_sm65_shader_compiles_and_validates() {
        assert_eq!(std::mem::size_of::<RayInput>(), 32);
        assert_eq!(std::mem::size_of::<RayHit>(), 32);
        let hlsl = emit_rayquery_hlsl();
        assert!(hlsl.contains("TraceRayInline"));
        assert!(hlsl.contains("CommittedTriangleBarycentrics"));

        let dxil = compile_rayquery_cs().expect("compile & validate SM 6.5 RayQuery CS");
        assert!(dxil.len() > 256);
        assert_eq!(&dxil[0..4], b"DXBC");
    }
}
