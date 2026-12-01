//! ReBAR (`D3D12_HEAP_TYPE_GPU_UPLOAD`) ring-buffer interface and device-backed
//! Tier 2 streaming upload ring.
//!
//! RTX hardware probe (`upload_heap_probe`) measured ~10.6 GB/s sequential CPU
//! writes into `GPU_UPLOAD` heaps and confirmed that `VirtualProtect` /
//! `MEM_PRESERVE_PLACEHOLDER` are disallowed on ReBAR mappings. [`DeviceRebarRing`]
//! owns a host `D3D12_HEAP_TYPE_GPU_UPLOAD` buffer paired with [`RebarRing`]
//! arithmetic and fence retirement so CPU writes stay strictly write-only.

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::Host;

/// Required D3D12 alignment for constant-buffer and streaming upload sub-slices.
pub(crate) const REBAR_ALIGN: u64 = 256;

/// Configuration for the Tier 2 ReBAR upload ring buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RebarConfig {
    /// Total ring capacity in bytes (must be non-zero).
    pub capacity_bytes: u64,
    /// Per-draw/allocation maximum slice before falling back to `VramShadow`.
    pub max_slice_bytes: u64,
}

impl Default for RebarConfig {
    fn default() -> Self {
        Self {
            capacity_bytes: 128 << 20,
            max_slice_bytes: 16 << 20,
        }
    }
}

/// An allocated byte slice within a [`RebarRing`], tagged with the fence value
/// that will retire it for reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RebarSlice {
    pub offset: u64,
    pub size: u64,
    pub fence_value: u64,
}

/// Fence-retired FIFO ring bookkeeping for a fixed-size ReBAR upload buffer.
#[derive(Debug)]
pub(crate) struct RebarRing {
    capacity: u64,
    head: u64,
    tail: u64,
    used: u64,
    in_flight: std::collections::VecDeque<RebarSlice>,
}

impl RebarRing {
    /// Creates an empty ring allocator with capacity aligned down to `REBAR_ALIGN`.
    pub(crate) fn new(capacity_bytes: u64) -> Self {
        let capacity = (capacity_bytes / REBAR_ALIGN) * REBAR_ALIGN;
        Self {
            capacity,
            head: 0,
            tail: 0,
            used: 0,
            in_flight: std::collections::VecDeque::new(),
        }
    }

    /// Reclaims all slices completed up through `completed_fence`.
    pub(crate) fn retire(&mut self, completed_fence: u64) {
        while let Some(&front) = self.in_flight.front() {
            if front.fence_value > completed_fence {
                break;
            }
            self.in_flight.pop_front();
            self.tail = (front.offset + front.size) % self.capacity;
            self.used = self.used.saturating_sub(front.size);
        }
        if self.in_flight.is_empty() {
            self.head = 0;
            self.tail = 0;
            self.used = 0;
        }
    }

    /// Attempts to reserve an aligned contiguous slice in the ring for `fence_value`.
    /// Returns `None` if `size == 0`, exceeds capacity, or overlaps unretired data.
    pub(crate) fn allocate(&mut self, raw_size: u64, align: u64, fence_value: u64) -> Option<RebarSlice> {
        if raw_size == 0 || self.capacity == 0 {
            return None;
        }
        let align = align.max(REBAR_ALIGN);
        let size = align_up(raw_size, align)?;
        if size > self.capacity {
            return None;
        }

        if let Some(start) = self.try_place(size, align) {
            let advance = if start >= self.head {
                (start - self.head) + size
            } else {
                (self.capacity - self.head) + size
            };
            if self.used + advance > self.capacity {
                return None;
            }
            self.used += advance;
            self.head = (start + size) % self.capacity;
            let slice = RebarSlice {
                offset: start,
                size: advance,
                fence_value,
            };
            self.in_flight.push_back(slice);
            return Some(RebarSlice {
                offset: start,
                size,
                fence_value,
            });
        }
        None
    }

    #[allow(dead_code)]
    pub(crate) fn used_bytes(&self) -> u64 {
        self.used
    }

    #[allow(dead_code)]
    pub(crate) fn capacity_bytes(&self) -> u64 {
        self.capacity
    }

    fn try_place(&self, size: u64, align: u64) -> Option<u64> {
        if self.used == self.capacity {
            return None;
        }
        if self.head >= self.tail {
            let aligned_head = align_up(self.head, align)?;
            if aligned_head + size <= self.capacity {
                return Some(aligned_head);
            }
            // Wrap to offset 0 if it fits cleanly before tail.
            if size <= self.tail {
                return Some(0);
            }
            None
        } else {
            let aligned_head = align_up(self.head, align)?;
            if aligned_head + size <= self.tail {
                Some(aligned_head)
            } else {
                None
            }
        }
    }
}

/// Device-backed ReBAR (`D3D12_HEAP_TYPE_GPU_UPLOAD`) streaming upload ring.
///
/// The CPU pointer is write-combined device memory; callers MUST ONLY perform
/// sequential writes via [`DeviceRebarRing::allocate_and_write`] and never read
/// back through it.
pub(crate) struct DeviceRebarRing {
    ring: RebarRing,
    buffer: ID3D12Resource,
    data: *mut u8,
    gpu_va: u64,
    max_slice_bytes: u64,
}

// SAFETY: `ID3D12Resource` is free-threaded, and access to `ring` / `data` is
// serialized by callers (e.g., `Mutex<DeviceRebarRing>`).
unsafe impl Send for DeviceRebarRing {}

#[allow(dead_code)]
impl DeviceRebarRing {
    /// Allocates a persistently mapped `D3D12_HEAP_TYPE_GPU_UPLOAD` ring buffer.
    /// Returns `None` if ReBAR GPU upload heaps are unsupported or allocation fails.
    pub(crate) fn new(host: &Host, cfg: RebarConfig) -> Option<Self> {
        let cap = (cfg.capacity_bytes / REBAR_ALIGN) * REBAR_ALIGN;
        if cap == 0 {
            return None;
        }
        let (buffer, data) = host.mapped_card_buffer(cap, false)?;
        crate::host::name(&buffer, || format!("victory Tier 2 ReBAR upload ring ({} MiB)", cap >> 20));
        // SAFETY: live committed `ID3D12Resource` buffer.
        let gpu_va = unsafe { buffer.GetGPUVirtualAddress() };
        Some(Self {
            ring: RebarRing::new(cap),
            buffer,
            data,
            gpu_va,
            max_slice_bytes: cfg.max_slice_bytes.min(cap),
        })
    }

    /// Reclaims slices retired up through `completed_fence`.
    pub(crate) fn retire(&mut self, completed_fence: u64) {
        self.ring.retire(completed_fence);
    }

    /// Retires completed fences, reserves an aligned slice, copies `bytes` into
    /// the write-combined ReBAR mapping sequentially, and returns
    /// `(resource, offset, gpu_virtual_address)`.
    pub(crate) fn allocate_and_write(
        &mut self,
        bytes: &[u8],
        align: u64,
        fence_value: u64,
        completed_fence: u64,
    ) -> Option<(&ID3D12Resource, u64, u64)> {
        self.ring.retire(completed_fence);
        let len = bytes.len() as u64;
        if len == 0 || len > self.max_slice_bytes {
            return None;
        }
        let slice = self.ring.allocate(len, align, fence_value)?;
        // SAFETY: `slice.offset + bytes.len() <= capacity`, non-overlapping
        // unretired range within our persistent `GPU_UPLOAD` CPU mapping.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.data.add(slice.offset as usize),
                bytes.len(),
            );
        }
        Some((&self.buffer, slice.offset, self.gpu_va + slice.offset))
    }

    pub(crate) fn used_bytes(&self) -> u64 {
        self.ring.used_bytes()
    }

    pub(crate) fn capacity_bytes(&self) -> u64 {
        self.ring.capacity_bytes()
    }
}

static GLOBAL_REBAR: OnceLock<Option<Mutex<DeviceRebarRing>>> = OnceLock::new();

/// Returns the process-wide Tier 2 [`DeviceRebarRing`], initializing it once
/// using [`MemoryConfig::rebar_ring_mb`].
#[allow(dead_code)]
pub(crate) fn global_rebar_ring(host: &Host) -> Option<&'static Mutex<DeviceRebarRing>> {
    GLOBAL_REBAR
        .get_or_init(|| {
            let cap_mb = crate::config::get().memory.rebar_ring_mb;
            let cfg = RebarConfig {
                capacity_bytes: cap_mb << 20,
                max_slice_bytes: super::policy::REBAR_MAX_SLICE_BYTES.min(cap_mb << 20),
            };
            let made = DeviceRebarRing::new(host, cfg);
            if made.is_some() {
                tracing::info!(capacity_mb = cap_mb, "Tier 2 DeviceRebarRing initialized");
            }
            made.map(Mutex::new)
        })
        .as_ref()
}

/// Retires global Tier 2 ReBAR slices completed by the GPU up to `completed_fence`.
pub(crate) fn retire_global_rebar(completed_fence: u64) {
    if let Some(Some(ring)) = GLOBAL_REBAR.get()
        && let Ok(mut guard) = ring.lock()
    {
        guard.retire(completed_fence);
    }
}

fn align_up(value: u64, align: u64) -> Option<u64> {
    let rem = value % align;
    if rem == 0 {
        Some(value)
    } else {
        value.checked_add(align - rem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_and_allocates_sequentially() {
        let mut ring = RebarRing::new(4096);
        let a = ring.allocate(100, 256, 1).expect("slice a");
        let b = ring.allocate(300, 256, 1).expect("slice b");
        assert_eq!((a.offset, a.size), (0, 256));
        assert_eq!((b.offset, b.size), (256, 512));
        assert_eq!(ring.used_bytes(), 768);
    }

    #[test]
    fn wraps_around_and_respects_unretired_tail() {
        let mut ring = RebarRing::new(1024);
        assert_eq!(ring.allocate(512, 256, 1).unwrap().offset, 0);
        assert_eq!(ring.allocate(256, 256, 2).unwrap().offset, 512);
        // Only 256 bytes left at end; 512-byte request cannot wrap because fence 1 owns [0..512).
        assert!(ring.allocate(512, 256, 3).is_none());
        // Retire fence 1 -> [0..512) is free for wrap-around!
        ring.retire(1);
        let wrapped = ring.allocate(512, 256, 3).expect("wraps into retired [0..512)");
        assert_eq!(wrapped.offset, 0);
    }

    #[test]
    fn retire_all_resets_head_and_tail() {
        let mut ring = RebarRing::new(2048);
        assert!(ring.allocate(1024, 256, 5).is_some());
        ring.retire(5);
        assert_eq!(ring.used_bytes(), 0);
        let fresh = ring.allocate(2048, 256, 6).expect("full ring available after full retire");
        assert_eq!(fresh.offset, 0);
    }

    #[test]
    fn rejects_zero_or_oversized_requests() {
        let mut ring = RebarRing::new(1024);
        assert!(ring.allocate(0, 256, 1).is_none());
        assert!(ring.allocate(2048, 256, 1).is_none());
    }

    #[test]
    fn device_rebar_ring_uploads_wraps_and_reads_back_bit_exact() {
        let Some(host) = crate::host::host() else {
            return;
        };
        if host.software || !host.mapped_card_memory() {
            return;
        }
        let mut ring = DeviceRebarRing::new(
            host,
            RebarConfig {
                capacity_bytes: 1 << 20,
                max_slice_bytes: 512 << 10,
            },
        )
        .expect("DeviceRebarRing allocation on ReBAR-capable GPU");
        assert_eq!(ring.capacity_bytes(), 1 << 20);

        let a: Vec<u8> = (0..(300usize << 10)).map(|i| (i.wrapping_mul(17) ^ 0x5a) as u8).collect();
        let b: Vec<u8> = (0..(512usize << 10)).map(|i| (i.wrapping_mul(31) ^ 0xa5) as u8).collect();
        let c: Vec<u8> = (0..(256usize << 10)).map(|i| (i.wrapping_mul(73) ^ 0x3c) as u8).collect();

        let total_rb = (a.len() + b.len() + c.len()) as u64;
        let readback = host.read_back_buffer(total_rb).expect("readback buffer");

        // Phase 1: upload A (fence 1) and B (fence 2), then confirm C cannot wrap while fence 1 is live.
        let list1 = host.new_list().expect("list1");
        {
            let (res_a, off_a, _) = ring.allocate_and_write(&a, REBAR_ALIGN, 1, 0).expect("alloc a");
            assert_eq!(off_a, 0);
            // SAFETY: valid open list and initialized ranges inside res_a / readback.
            unsafe { list1.list.CopyBufferRegion(&readback, 0, res_a, off_a, a.len() as u64) };
        }
        {
            let (res_b, off_b, _) = ring.allocate_and_write(&b, REBAR_ALIGN, 2, 0).expect("alloc b");
            assert_eq!(off_b, a.len() as u64);
            // SAFETY: valid open list and initialized ranges inside res_b / readback.
            unsafe {
                list1.list.CopyBufferRegion(
                    &readback,
                    a.len() as u64,
                    res_b,
                    off_b,
                    b.len() as u64,
                )
            };
        }
        // Only 212 KiB left at end, and fence 1 still owns [0..300 KiB), so 256 KiB C must wait.
        assert!(ring.allocate_and_write(&c, REBAR_ALIGN, 3, 0).is_none());
        // SAFETY: list1 was validly recorded above.
        unsafe { list1.list.Close().expect("close list1") };
        host.execute_sync_internal(&list1);

        // Phase 2: retire fence 1 so C wraps cleanly to offset 0 while fence 2 stays live in [300 KiB..812 KiB).
        let list2 = host.new_list().expect("list2");
        {
            let (res_c, off_c, _) = ring.allocate_and_write(&c, REBAR_ALIGN, 3, 1).expect("alloc c wrap");
            assert_eq!(off_c, 0);
            // SAFETY: valid open list and initialized range.
            unsafe {
                list2.list.CopyBufferRegion(
                    &readback,
                    (a.len() + b.len()) as u64,
                    res_c,
                    off_c,
                    c.len() as u64,
                )
            };
        }
        // SAFETY: list2 was validly recorded above.
        unsafe { list2.list.Close().expect("close list2") };
        host.execute_sync_internal(&list2);

        let mut ptr = std::ptr::null_mut();
        // SAFETY: GPU execution finished; map readback buffer for full verification.
        unsafe { readback.Map(0, None, Some(&mut ptr)).expect("map readback") };
        // SAFETY: readback buffer holds `total_rb` contiguous bytes.
        let got = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), total_rb as usize) };
        assert_eq!(&got[..a.len()], &a[..]);
        assert_eq!(&got[a.len()..a.len() + b.len()], &b[..]);
        assert_eq!(&got[a.len() + b.len()..], &c[..]);
        // SAFETY: matching Unmap for the Map above.
        unsafe { readback.Unmap(0, None) };
    }
}
