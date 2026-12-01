//! Per-command-list root parameter and input-assembler binding deduplication
//! caches to eliminate redundant D3D12 `Set*Root*` and `IASet*` driver calls
//! across consecutive draws/dispatches.

use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_INDEX_BUFFER_VIEW, D3D12_VERTEX_BUFFER_VIEW,
};

const MAX_ROOT_PARAMS: usize = 32;
const MAX_CONST_SLOTS: usize = 4;

static DEDUP_SKIPPED: AtomicU64 = AtomicU64::new(0);
static DEDUP_EMITTED: AtomicU64 = AtomicU64::new(0);

/// Returns cumulative `(skipped, emitted)` root/IA bind counts.
pub(crate) fn dedup_stats() -> (u64, u64) {
    (
        DEDUP_SKIPPED.load(Ordering::Relaxed),
        DEDUP_EMITTED.load(Ordering::Relaxed),
    )
}

#[allow(dead_code)]
pub(crate) fn reset_dedup_stats() {
    DEDUP_SKIPPED.store(0, Ordering::Relaxed);
    DEDUP_EMITTED.store(0, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub(crate) enum ViewKind {
    #[default]
    Empty = 0,
    Cbv = 1,
    Srv = 2,
    Uav = 3,
    Table = 4,
}

/// Inline root parameter binding cache for one root pipeline type (graphics or compute).
pub(crate) struct BindCache {
    views: [(u8, u64); MAX_ROOT_PARAMS],
    consts: [(u32, u8, [u32; 64]); MAX_CONST_SLOTS],
    consts_used: u8,
}

impl Default for BindCache {
    fn default() -> Self {
        Self {
            views: [(0, 0); MAX_ROOT_PARAMS],
            consts: [(0, 0, [0; 64]); MAX_CONST_SLOTS],
            consts_used: 0,
        }
    }
}

impl BindCache {
    /// Clears all cached root bindings (must be called on reset, replay,
    /// `SetDescriptorHeaps`, `Set*RootSignature`, or helper compute dispatches).
    pub(crate) fn invalidate(&mut self) {
        self.views.fill((0, 0));
        self.consts_used = 0;
    }

    /// Invalidates any cached root-constant array for `param` (used before a
    /// partial single-dword `SetComputeRoot32BitConstant` update).
    pub(crate) fn invalidate_param_constants(&mut self, param: u32) {
        let used = usize::from(self.consts_used);
        if let Some(pos) = self.consts[..used].iter().position(|c| c.0 == param) {
            let last = used - 1;
            self.consts.swap(pos, last);
            self.consts_used -= 1;
        }
    }

    /// Returns `true` if the view/table root binding at `param` differs from
    /// what is currently bound on the host command list.
    pub(crate) fn should_set_view(&mut self, param: u32, kind: ViewKind, addr: u64) -> bool {
        let idx = param as usize;
        if idx >= MAX_ROOT_PARAMS {
            DEDUP_EMITTED.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        let encoded = (kind as u8, addr);
        if self.views[idx] == encoded {
            DEDUP_SKIPPED.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.views[idx] = encoded;
        DEDUP_EMITTED.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Returns `true` if the 32-bit root constants at `param` differ from what
    /// is currently bound on the host command list.
    pub(crate) fn should_set_constants(&mut self, param: u32, values: &[u32]) -> bool {
        if values.len() > 64 {
            self.invalidate_param_constants(param);
            DEDUP_EMITTED.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        let len_u8 = values.len() as u8;
        let used = usize::from(self.consts_used);
        if let Some(entry) = self.consts[..used].iter_mut().find(|c| c.0 == param) {
            if entry.1 == len_u8 && &entry.2[..values.len()] == values {
                DEDUP_SKIPPED.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            entry.1 = len_u8;
            entry.2[..values.len()].copy_from_slice(values);
            DEDUP_EMITTED.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        let slot = if used < MAX_CONST_SLOTS {
            self.consts_used += 1;
            used
        } else {
            self.consts.copy_within(1..MAX_CONST_SLOTS, 0);
            MAX_CONST_SLOTS - 1
        };
        self.consts[slot].0 = param;
        self.consts[slot].1 = len_u8;
        self.consts[slot].2[..values.len()].copy_from_slice(values);
        DEDUP_EMITTED.fetch_add(1, Ordering::Relaxed);
        true
    }
}

/// Inline input-assembler vertex/index buffer binding cache for one command list.
#[derive(Default)]
pub(crate) struct IaCache {
    vb_count: usize,
    vb_valid: bool,
    vbs: [D3D12_VERTEX_BUFFER_VIEW; 32],
    ib: Option<D3D12_INDEX_BUFFER_VIEW>,
}

#[inline]
fn vb_eq(a: &D3D12_VERTEX_BUFFER_VIEW, b: &D3D12_VERTEX_BUFFER_VIEW) -> bool {
    a.BufferLocation == b.BufferLocation
        && a.SizeInBytes == b.SizeInBytes
        && a.StrideInBytes == b.StrideInBytes
}

#[inline]
fn ib_eq(a: &D3D12_INDEX_BUFFER_VIEW, b: &D3D12_INDEX_BUFFER_VIEW) -> bool {
    a.BufferLocation == b.BufferLocation
        && a.SizeInBytes == b.SizeInBytes
        && a.Format == b.Format
}

impl IaCache {
    /// Clears both vertex-buffer and index-buffer cached bindings.
    pub(crate) fn invalidate(&mut self) {
        self.vb_valid = false;
        self.vb_count = 0;
        self.ib = None;
    }

    /// Invalidates cached vertex-buffer bindings (used when a single slot is updated outside the batch path).
    pub(crate) fn invalidate_vb(&mut self) {
        self.vb_valid = false;
    }

    /// Returns `true` if `views` (bound at slot `0..views.len()`) differs from the cached bindings.
    pub(crate) fn should_set_vbs(&mut self, views: &[D3D12_VERTEX_BUFFER_VIEW]) -> bool {
        if views.len() > 32 {
            self.vb_valid = false;
            DEDUP_EMITTED.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        if self.vb_valid
            && self.vb_count == views.len()
            && self.vbs[..self.vb_count]
                .iter()
                .zip(views)
                .all(|(a, b)| vb_eq(a, b))
        {
            DEDUP_SKIPPED.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.vbs[..views.len()].copy_from_slice(views);
        self.vb_count = views.len();
        self.vb_valid = true;
        DEDUP_EMITTED.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Returns `true` if `view` differs from the cached index buffer binding.
    pub(crate) fn should_set_ib(&mut self, view: &D3D12_INDEX_BUFFER_VIEW) -> bool {
        if let Some(prev) = self.ib.as_ref()
            && ib_eq(prev, view)
        {
            DEDUP_SKIPPED.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.ib = Some(*view);
        DEDUP_EMITTED.fetch_add(1, Ordering::Relaxed);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT;

    #[test]
    fn bind_cache_deduplicates_views_constants_and_invalidates() {
        let mut cache = BindCache::default();
        assert!(cache.should_set_view(0, ViewKind::Srv, 0x1000));
        assert!(!cache.should_set_view(0, ViewKind::Srv, 0x1000));
        assert!(cache.should_set_view(0, ViewKind::Srv, 0x2000));
        assert!(cache.should_set_view(0, ViewKind::Cbv, 0x2000));

        assert!(cache.should_set_constants(2, &[1, 2, 3, 4]));
        assert!(!cache.should_set_constants(2, &[1, 2, 3, 4]));
        assert!(cache.should_set_constants(2, &[1, 2, 3, 5]));

        // Partial dword update invalidates constants for that param cleanly.
        cache.invalidate_param_constants(2);
        assert!(cache.should_set_constants(2, &[1, 2, 3, 5]));

        // Root params >= MAX_ROOT_PARAMS safely bypass cache without panic.
        assert!(cache.should_set_view(40, ViewKind::Table, 0x3000));
        assert!(cache.should_set_view(40, ViewKind::Table, 0x3000));

        // Full invalidate clears both views and constants.
        cache.invalidate();
        assert!(cache.should_set_view(0, ViewKind::Cbv, 0x2000));
        assert!(cache.should_set_constants(2, &[1, 2, 3, 5]));
    }

    #[test]
    fn ia_cache_deduplicates_vertex_and_index_buffers() {
        let mut ia = IaCache::default();
        let v0 = D3D12_VERTEX_BUFFER_VIEW {
            BufferLocation: 0x4000,
            SizeInBytes: 1024,
            StrideInBytes: 32,
        };
        let v1 = D3D12_VERTEX_BUFFER_VIEW {
            BufferLocation: 0x8000,
            SizeInBytes: 512,
            StrideInBytes: 16,
        };
        assert!(ia.should_set_vbs(&[v0, v1]));
        assert!(!ia.should_set_vbs(&[v0, v1]));
        assert!(ia.should_set_vbs(&[v0]));

        ia.invalidate_vb();
        assert!(ia.should_set_vbs(&[v0]));

        let ib = D3D12_INDEX_BUFFER_VIEW {
            BufferLocation: 0xC000,
            SizeInBytes: 2048,
            Format: DXGI_FORMAT_R32_UINT,
        };
        assert!(ia.should_set_ib(&ib));
        assert!(!ia.should_set_ib(&ib));
        ia.invalidate();
        assert!(ia.should_set_ib(&ib));
    }
}
