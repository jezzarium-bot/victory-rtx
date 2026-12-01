//! ReBAR (`D3D12_HEAP_TYPE_GPU_UPLOAD`) ring-buffer interface for Tier 2
//! zero-staging streaming uploads.
//!
//! RTX hardware probe (`upload_heap_probe`) measured ~10.6 GB/s sequential CPU
//! writes into `GPU_UPLOAD` heaps and confirmed that `VirtualProtect` /
//! `MEM_PRESERVE_PLACEHOLDER` are disallowed on ReBAR mappings. Phase 2 wires a
//! device-owned `GPU_UPLOAD` committed/placed ring resource behind [`RebarRing`]
//! while keeping all ring arithmetic and fence retirement pure and testable here.

/// Required D3D12 alignment for constant-buffer and streaming upload sub-slices.
#[allow(dead_code)]
pub(crate) const REBAR_ALIGN: u64 = 256;

/// Configuration for the Tier 2 ReBAR upload ring buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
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
#[allow(dead_code)]
pub(crate) struct RebarSlice {
    pub offset: u64,
    pub size: u64,
    pub fence_value: u64,
}

/// Fence-retired FIFO ring bookkeeping for a fixed-size ReBAR upload buffer.
#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct RebarRing {
    capacity: u64,
    head: u64,
    tail: u64,
    used: u64,
    in_flight: std::collections::VecDeque<RebarSlice>,
}

#[allow(dead_code)]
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
            return Some(RebarSlice { offset: start, size, fence_value });
        }
        None
    }

    pub(crate) fn used_bytes(&self) -> u64 {
        self.used
    }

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
}
