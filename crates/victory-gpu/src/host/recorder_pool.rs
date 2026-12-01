//! Pooled per-thread D3D12 command recorders (`ID3D12CommandAllocator` +
//! `ID3D12GraphicsCommandList`) for contention-free multi-threaded command
//! recording with fence-gated reclamation and capped free-list retention.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

/// Paired D3D12 command allocator and graphics command list owned exclusively
/// by one worker thread while recording, then recycled by fence completion.
#[allow(dead_code)]
pub(crate) struct CommandRecorder {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    closed: bool,
}

// SAFETY: D3D12 command allocators and command lists are free-threaded when
// externally synchronized, and `CommandRecorder` enforces unique `&mut` access.
unsafe impl Send for CommandRecorder {}

#[allow(dead_code)]
impl CommandRecorder {
    /// Creates a new allocator and open command list for `kind`.
    pub(crate) fn new(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE) -> windows::core::Result<Self> {
        // SAFETY: `device` is live and `kind` is a valid D3D12 command list type.
        unsafe {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None)?;
            Ok(Self {
                allocator,
                list,
                closed: false,
            })
        }
    }

    /// Closes the command list if still open, then resets both allocator and
    /// list for reuse. Must only be called once prior GPU work on it has finished.
    pub(crate) fn reset(&mut self) -> windows::core::Result<()> {
        self.close()?;
        // SAFETY: caller/pool guarantees GPU fence completion before reset.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
        }
        self.closed = false;
        Ok(())
    }

    /// Closes the command list if it is currently open.
    pub(crate) fn close(&mut self) -> windows::core::Result<()> {
        if !self.closed {
            // SAFETY: list is currently open and exclusively owned by `&mut self`.
            unsafe { self.list.Close()? };
            self.closed = true;
        }
        Ok(())
    }

    /// Borrows the underlying `ID3D12GraphicsCommandList`.
    pub(crate) fn list(&self) -> &ID3D12GraphicsCommandList {
        &self.list
    }
}

/// Snapshot of pool lifecycle and reuse metrics.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RecorderPoolStats {
    pub(crate) created: u64,
    pub(crate) reused: u64,
    pub(crate) reclaimed: u64,
    pub(crate) dropped: u64,
    pub(crate) free: usize,
    pub(crate) in_flight: usize,
}

/// Thread-safe bounded pool of reusable [`CommandRecorder`]s.
#[allow(dead_code)]
pub(crate) struct CommandRecorderPool {
    device: ID3D12Device,
    kind: D3D12_COMMAND_LIST_TYPE,
    max_pooled: usize,
    free: Mutex<Vec<CommandRecorder>>,
    in_flight: Mutex<VecDeque<(u64, CommandRecorder)>>,
    created: AtomicU64,
    reused: AtomicU64,
    reclaimed: AtomicU64,
    dropped: AtomicU64,
}

// SAFETY: `ID3D12Device` is free-threaded and mutable pool state is mutex-guarded.
unsafe impl Sync for CommandRecorderPool {}
// SAFETY: `ID3D12Device` is free-threaded.
unsafe impl Send for CommandRecorderPool {}

#[allow(dead_code)]
impl CommandRecorderPool {
    /// Creates an empty pool capped at `max_pooled` idle allocators/lists.
    pub(crate) fn new(device: ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE, max_pooled: usize) -> Self {
        Self {
            device,
            kind,
            max_pooled: max_pooled.max(1),
            free: Mutex::new(Vec::new()),
            in_flight: Mutex::new(VecDeque::new()),
            created: AtomicU64::new(0),
            reused: AtomicU64::new(0),
            reclaimed: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    /// Acquires a reset, open command recorder from the free pool or creates one.
    pub(crate) fn acquire(&self) -> windows::core::Result<CommandRecorder> {
        let pooled = {
            let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
            free.pop()
        };
        if let Some(mut rec) = pooled {
            rec.reset()?;
            self.reused.fetch_add(1, Ordering::Relaxed);
            return Ok(rec);
        }
        let rec = CommandRecorder::new(&self.device, self.kind)?;
        self.created.fetch_add(1, Ordering::Relaxed);
        Ok(rec)
    }

    /// Retires a recorded list behind `fence_value` so it is reclaimed once
    /// the GPU passes that submission fence.
    pub(crate) fn recycle(&self, mut rec: CommandRecorder, fence_value: u64) {
        if rec.close().is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mut in_flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        in_flight.push_back((fence_value, rec));
    }

    /// Reclaims all recorders whose retirement fence is `<= completed_fence`.
    /// Excess entries beyond `max_pooled` are dropped to bound host commit.
    pub(crate) fn reclaim(&self, completed_fence: u64) -> usize {
        let ready: Vec<CommandRecorder> = {
            let mut in_flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            let mut ready = Vec::new();
            let mut remaining = VecDeque::with_capacity(in_flight.len());
            while let Some((fence, rec)) = in_flight.pop_front() {
                if fence <= completed_fence {
                    ready.push(rec);
                } else {
                    remaining.push_back((fence, rec));
                }
            }
            *in_flight = remaining;
            ready
        };

        let count = ready.len();
        if count == 0 {
            return 0;
        }
        let mut overflow = Vec::new();
        {
            let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
            for rec in ready {
                if free.len() < self.max_pooled {
                    free.push(rec);
                } else {
                    overflow.push(rec);
                }
            }
        }
        let dropped = overflow.len() as u64;
        drop(overflow);
        self.reclaimed
            .fetch_add(count as u64 - dropped, Ordering::Relaxed);
        if dropped > 0 {
            self.dropped.fetch_add(dropped, Ordering::Relaxed);
        }
        count
    }

    /// Returns a point-in-time snapshot of pool metrics.
    pub(crate) fn stats(&self) -> RecorderPoolStats {
        let free = self.free.lock().unwrap_or_else(|e| e.into_inner()).len();
        let in_flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).len();
        RecorderPoolStats {
            created: self.created.load(Ordering::Relaxed),
            reused: self.reused.load(Ordering::Relaxed),
            reclaimed: self.reclaimed.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
            free,
            in_flight,
        }
    }
}

static GLOBAL_DIRECT: OnceLock<Option<CommandRecorderPool>> = OnceLock::new();

/// Lazily initialized global pool for direct command list recording.
#[allow(dead_code)]
pub(crate) fn global_direct_pool() -> Option<&'static CommandRecorderPool> {
    GLOBAL_DIRECT
        .get_or_init(|| {
            let host = super::host()?;
            let cap = crate::config::get().submit.recorder_pool_cap;
            Some(CommandRecorderPool::new(
                host.device.clone(),
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                cap,
            ))
        })
        .as_ref()
}

/// Reclaims any retired direct recorders whose fence has completed (no-op if
/// the global pool was never initialized).
pub(super) fn reclaim_global_direct(completed_fence: u64) {
    if let Some(Some(pool)) = GLOBAL_DIRECT.get() {
        pool.reclaim(completed_fence);
    }
}

/// Benchmarks multi-threaded D3D12 command list recording + batched submission
/// + fence reclamation using [`CommandRecorderPool`] on the live adapter.
pub(crate) fn bench_parallel_recording(
    threads: usize,
    rounds: usize,
    lists_per_thread: usize,
) -> Option<(f64, f64, RecorderPoolStats)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::core::Interface;

    let host = super::host()?;
    let pool = CommandRecorderPool::new(
        host.device.clone(),
        D3D12_COMMAND_LIST_TYPE_DIRECT,
        (threads * lists_per_thread).max(16),
    );
    // SAFETY: local benchmark fence and event.
    let fence: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
    let event = unsafe { super::CreateEventW(None, false, false, None) }.ok()?;
    if event.is_invalid() {
        return None;
    }

    let started = std::time::Instant::now();
    for round in 0..rounds {
        let recorded: Vec<CommandRecorder> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|_| {
                    s.spawn(|| {
                        let mut local = Vec::with_capacity(lists_per_thread);
                        for _ in 0..lists_per_thread {
                            let mut rec = pool.acquire().expect("acquire recorder");
                            // SAFETY: valid open list.
                            unsafe {
                                rec.list().IASetPrimitiveTopology(
                                    windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
                                );
                            }
                            rec.close().expect("close recorder");
                            local.push(rec);
                        }
                        local
                    })
                })
                .collect();
            handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });

        let cmd_lists: Vec<Option<ID3D12CommandList>> = recorded
            .iter()
            .map(|r| Some(r.list().cast::<ID3D12CommandList>().expect("cast list")))
            .collect();
        let fence_value = (round + 1) as u64;
        // SAFETY: all lists are closed and match `host.queue`.
        unsafe {
            host.queue.ExecuteCommandLists(&cmd_lists);
            let _ = host.queue.Signal(&fence, fence_value);
            if fence.GetCompletedValue() < fence_value {
                let _ = fence.SetEventOnCompletion(fence_value, event);
                super::WaitForSingleObject(event, super::INFINITE);
            }
        }
        for rec in recorded {
            pool.recycle(rec, fence_value);
        }
        pool.reclaim(fence_value);
    }

    // SAFETY: benchmark handle cleanup.
    unsafe {
        let _ = CloseHandle(event);
    }
    let elapsed = started.elapsed();
    let total_lists = (threads * rounds * lists_per_thread) as f64;
    let ms = elapsed.as_secs_f64() * 1e3;
    Some((ms, total_lists / elapsed.as_secs_f64(), pool.stats()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::CloseHandle;
    use windows::core::Interface;

    #[test]
    fn command_recorder_pool_parallel_workers_record_execute_and_reclaim() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let pool = CommandRecorderPool::new(
            host.device.clone(),
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            8,
        );
        // SAFETY: creating a test-local fence and auto-reset Win32 event.
        let fence: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
            .expect("CreateFence");
        let event = unsafe { super::super::CreateEventW(None, false, false, None) }
            .expect("CreateEventW");
        assert!(!event.is_invalid());

        for round in 0..3u64 {
            let workers = 4usize;
            let recorded: Vec<CommandRecorder> = std::thread::scope(|s| {
                let handles: Vec<_> = (0..workers)
                    .map(|_| {
                        s.spawn(|| {
                            let mut rec = pool.acquire().expect("acquire recorder");
                            let _raw = rec.list();
                            rec.close().expect("close recorder");
                            rec
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });

            let cmd_lists: Vec<Option<ID3D12CommandList>> = recorded
                .iter()
                .map(|r| Some(r.list().cast::<ID3D12CommandList>().expect("cast list")))
                .collect();
            let fence_value = round + 1;
            // SAFETY: all lists in `cmd_lists` are closed and valid for `host.queue`.
            unsafe {
                host.queue.ExecuteCommandLists(&cmd_lists);
                host.queue.Signal(&fence, fence_value).expect("Signal");
                if fence.GetCompletedValue() < fence_value {
                    fence
                        .SetEventOnCompletion(fence_value, event)
                        .expect("SetEventOnCompletion");
                    super::super::WaitForSingleObject(event, super::super::INFINITE);
                }
            }
            for rec in recorded {
                pool.recycle(rec, fence_value);
            }
            let reclaimed = pool.reclaim(fence_value);
            assert_eq!(reclaimed, workers, "round {round} should reclaim all {workers} lists");
        }

        // SAFETY: `event` was opened by `CreateEventW` and is no longer awaited.
        unsafe {
            let _ = CloseHandle(event);
        }

        let stats = pool.stats();
        assert!(stats.created <= 4, "pool should create at most 4 allocators, got {}", stats.created);
        assert!(stats.reused >= 8, "rounds 1 and 2 must reuse all 8 slots, got {}", stats.reused);
        assert_eq!(stats.in_flight, 0);
        assert_eq!(stats.free, 4);
    }
}
