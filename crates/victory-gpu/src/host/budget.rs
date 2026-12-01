//! DRED switches, chunk scratch pools, card-side compute compare shaders, and list upload buffer pools.

#[allow(unused_imports)]
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicBool, Ordering};
#[allow(unused_imports)]
use std::sync::{Mutex, OnceLock};

#[allow(unused_imports)]
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
#[allow(unused_imports)]
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
#[allow(unused_imports)]
use windows::Win32::Graphics::Direct3D12::*;
#[allow(unused_imports)]
use windows::Win32::Graphics::Dxgi::Common::*;
#[allow(unused_imports)]
use windows::Win32::Graphics::Dxgi::*;
#[allow(unused_imports)]
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
#[allow(unused_imports)]
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
#[allow(unused_imports)]
use windows::Win32::UI::WindowsAndMessaging::*;
#[allow(unused_imports)]
use windows::core::{Interface, PCWSTR, w};

#[allow(unused_imports)]
use super::*;
/// Whether device-removed data is on (`VICTORY_D3D12_DRED`, diagnostics
/// builds).
pub(crate) fn dred_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cfg!(feature = "diagnostics") && crate::switch::on("VICTORY_D3D12_DRED") && !dred_faults() && !dred_light())
}

/// Breadcrumbs and the faulting address, but no markers and no texts
/// (`VICTORY_D3D12_DRED=light`): which list a removed device stopped in, at
/// which of its commands, and the pipelines the list binds; formatting a text
/// for every command is what makes the whole of it slow.
pub(crate) fn dred_light() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(feature = "diagnostics") && std::env::var_os("VICTORY_D3D12_DRED").is_some_and(|v| v == "light")
    })
}

/// Any of the three.
pub(crate) fn dred_any() -> bool {
    dred_on() || dred_light() || dred_faults()
}

/// Whether only the faulting address of a removed device is kept
/// (`VICTORY_D3D12_DRED=faults`): no breadcrumbs, no markers and no texts, so
/// it costs next to nothing and can stay on while the title is played.
pub(crate) fn dred_faults() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(feature = "diagnostics") && std::env::var_os("VICTORY_D3D12_DRED").is_some_and(|v| v == "faults")
    })
}

/// The lists alive while device-removed data is on, by the number their name
/// ends in, with their marker texts and the pipelines they bind: a report made
/// on another thread than the one that submits has no lists of its own.
#[cfg(feature = "diagnostics")]
#[allow(clippy::type_complexity)]
pub(super) static LIST_NOTES: Mutex<
    std::collections::BTreeMap<
        u32,
        (
            std::sync::Weak<Mutex<Vec<Note>>>,
            std::sync::Weak<Mutex<std::collections::BTreeSet<String>>>,
            std::sync::Weak<Mutex<indirects::Indirects>>,
        ),
    >,
> = Mutex::new(std::collections::BTreeMap::new());

/// The number in the name of a list of ours ("victory host list 7", which the
/// debug layer ends with a note of its own in brackets).
#[cfg(feature = "diagnostics")]
pub(super) fn list_number(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("victory host list ")?;
    let digits = rest.split(' ').next()?;
    (rest.len() == digits.len() || rest[digits.len()..].starts_with(" (")).then(|| digits.parse().ok()).flatten()
}

/// Indirect mesh dispatches since the last frame line: the largest group
/// count a record asked for, and the groups asked in all (from the lists'
/// budget buffers, a run late).
pub(super) static MESH_GROUPS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Indirect records that ran empty for want of their list's budget, and the
/// largest cost of one (told from 2^22 on), likewise.
pub(super) static BUDGET_NOTES: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Whether a list's indirect-work budget lives in the card's own memory
/// (`VICTORY_INDIRECT_CARD_BUDGET=0` keeps it in memory the CPU maps, as
/// before). The clamp charges it with atomics, at least two in a row for
/// every clamp; in mapped memory on a card of its own each of them
/// crosses the bus.
pub(super) fn card_budget() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_INDIRECT_CARD_BUDGET").is_none_or(|v| v != "0"))
}

/// Whether each list of a submission runs and is timed on its own, slow
/// ones logged with their commands (`VICTORY_GPU_TIMING`, diagnostics
/// builds; the commands are noted with `VICTORY_D3D12_DRED` on).
#[cfg(feature = "diagnostics")]
pub(super) fn timing() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_GPU_TIMING"))
}

/// `VICTORY_SPLIT_SUBMIT=N` (off by default): a submission goes to the
/// queue as one ExecuteCommandLists per N of its runs (each run with its
/// prelude) instead of one call for all, still followed by one signal (and,
/// in order, one wait). Sent ahead (late wait), the cuts add to those of
/// `VICTORY_JOIN_PARTS`. On a 12 GB RDNA2 card near its memory budget the
/// timing run (`VICTORY_GPU_TIMING`), which sends each list on its own,
/// took 209 ms of card time a frame against 800-1250 ms for the same frames
/// in one call: every call's memory has to be resident together, and a call
/// that names more than fits is paged.
pub(super) fn split_submit() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        let n = std::env::var("VICTORY_SPLIT_SUBMIT").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        if n > 0 {
            tracing::info!(runs_per_call = n, "submissions split into one ExecuteCommandLists per {n} runs (VICTORY_SPLIT_SUBMIT)");
        }
        n
    })
}

/// Names a host object for the device-removed report, which names the
/// allocations a page fault hit (only with device-removed data on), or for
/// the frame recorder (`VICTORY_RECORD`).
pub(crate) fn name(object: &impl Interface, text: impl FnOnce() -> String) {
    #[cfg(feature = "diagnostics")]
    if crate::book::on()
        && let Ok(resource) = object.cast::<ID3D12Resource>()
    {
        let text = text();
        crate::book::made(&resource, || text.clone());
        return name_it(object, || text);
    }
    name_it(object, text);
}

fn name_it(object: &impl Interface, text: impl FnOnce() -> String) {
    #[cfg(feature = "diagnostics")]
    if crate::replay::record::on() {
        let text = text();
        crate::replay::record::name(object, &text);
        if dred_any()
            && let Ok(object) = object.cast::<ID3D12Object>()
        {
            // SAFETY: a plain call on a live object.
            let _ = unsafe { object.SetName(&windows::core::HSTRING::from(text)) };
        }
        return;
    }
    if dred_any()
        && let Ok(object) = object.cast::<ID3D12Object>()
    {
        // SAFETY: a plain call on a live object.
        let _ = unsafe { object.SetName(&windows::core::HSTRING::from(text())) };
    }
}

/// One in [`ALIVE`]`[0]` while it lives (a host list), and one in
/// [`LISTS`]`[3]` until it is first reset.
pub(super) struct Counted {
    /// Not reset since it was made.
    pub(super) fresh: std::sync::atomic::AtomicBool,
}

impl Counted {
    pub(super) fn new() -> Counted {
        ALIVE[0].fetch_add(1, Ordering::Relaxed);
        LISTS[3].fetch_add(1, Ordering::Relaxed);
        Counted {
            fresh: std::sync::atomic::AtomicBool::new(true),
        }
    }

    /// The list is reset: it is in use.
    pub(super) fn used(&self) {
        if self.fresh.swap(false, Ordering::Relaxed) {
            LISTS[3].fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        ALIVE[0].fetch_sub(1, Ordering::Relaxed);
        self.used();
    }
}

/// A chunk of upload memory for lists' scratch data: the buffer, its
/// mapping, and its cached GPU virtual address.
pub(super) struct Chunk {
    pub(super) buffer: ID3D12Resource,
    pub(super) data: usize,
    pub(super) gpu: u64,
}

// SAFETY: a D3D12 resource (free-threaded) and its persistent mapping,
// written only by the list that holds the chunk.
unsafe impl Send for Chunk {}

/// Upload chunks handed out front to back: the chunks (each with its
/// bytes), the one in use and the bytes used in it.
#[derive(Default)]
pub(super) struct Scratch {
    pub(super) chunks: Vec<(Chunk, u64)>,
    pub(super) current: usize,
    pub(super) used: u64,
}

// SAFETY: the chunk pointers are persistent mappings of upload buffers.
unsafe impl Send for Scratch {}

impl Drop for Scratch {
    fn drop(&mut self) {
        give_chunks(std::mem::take(&mut self.chunks));
    }
}

pub(super) const SCRATCH_CHUNK: u64 = 4 << 20;
/// A list's first chunk when the chunks are shared ([`scratch_pool`]): most
/// lists put a few constants or a rectangle's corners there, and every
/// list that did took 4 MiB of the PC's memory for it.
pub(super) const SCRATCH_FIRST: u64 = 256 << 10;
/// The most bytes of chunks kept while no list holds them.
const SPARE_MOST: u64 = 128 << 20;
/// The same with [`keep_freed`].
const SPARE_KEPT: u64 = 1 << 30;

/// Whether lists share their scratch chunks: a list takes a chunk when it
/// first needs one, a small one first, and gives all of them back when it
/// is reset or dropped, for the next list. Before, a list kept every chunk
/// it ever took (4 MiB each) for as long as it lived, used or not, and the
/// host lists of held submissions, which live for one submission, each
/// made theirs anew: some 57 upload buffers of 4 MiB made, zeroed and
/// freed per frame of gameplay (run 60).
/// `VICTORY_SCRATCH_POOL=0`: chunks of 4 MiB kept by their list, as before.
pub(super) fn scratch_pool() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SCRATCH_POOL").is_none_or(|v| v != "0"))
}

/// Things of some sizes that nothing holds now, kept for whoever next asks
/// for one of the same size.
pub(super) struct Spare<T> {
    pub(super) kept: Vec<(T, u64)>,
    pub(super) bytes: u64,
}

impl<T> Spare<T> {
    pub(super) const fn new() -> Self {
        Spare { kept: Vec::new(), bytes: 0 }
    }

    /// A kept thing of `size` bytes, the one given last.
    pub(super) fn take(&mut self, size: u64) -> Option<T> {
        let at = self.kept.iter().rposition(|(_, s)| *s == size)?;
        self.bytes -= size;
        Some(self.kept.remove(at).0)
    }

    /// Keeps `thing` (`size` bytes) unless that takes the kept bytes past
    /// `most`: then it comes back.
    pub(super) fn give(&mut self, thing: T, size: u64, most: u64) -> Option<T> {
        if self.bytes + size > most {
            return Some(thing);
        }
        self.bytes += size;
        self.kept.push((thing, size));
        None
    }

    /// Trims kept entries down to `max_bytes`, returning evicted items to drop outside locks.
    pub(super) fn trim_to(&mut self, max_bytes: u64) -> Vec<(T, u64)> {
        let mut evicted = Vec::new();
        while self.bytes > max_bytes {
            let Some((item, size)) = self.kept.pop() else {
                self.bytes = 0;
                break;
            };
            self.bytes = self.bytes.saturating_sub(size);
            evicted.push((item, size));
        }
        evicted
    }
}

/// Computes the idle scratch-chunk cache byte cap for the current pressure band.
pub(super) fn scratch_pool_limit(
    pressure: crate::vram_budget::MemoryPressure,
    cap_bytes: u64,
    keep_freed: bool,
    limited_ram: bool,
) -> u64 {
    use crate::vram_budget::MemoryPressure;
    match pressure {
        MemoryPressure::Critical => 0,
        MemoryPressure::High => (cap_bytes / 4).min(32 << 20),
        MemoryPressure::Elevated => (cap_bytes / 2).min(64 << 20),
        MemoryPressure::Normal => {
            if keep_freed && !limited_ram {
                cap_bytes.min(SPARE_KEPT)
            } else {
                SPARE_MOST.min(cap_bytes)
            }
        }
    }
}

/// Computes the idle list-upload staging cache byte cap for the current pressure band.
pub(super) const fn list_upload_pool_limit(pressure: crate::vram_budget::MemoryPressure) -> u64 {
    use crate::vram_budget::MemoryPressure;
    match pressure {
        MemoryPressure::Critical => 0,
        MemoryPressure::High => LIST_UPLOAD_POOL_PRESSURED,
        MemoryPressure::Elevated => LIST_UPLOAD_POOL_LIMIT / 2,
        MemoryPressure::Normal => LIST_UPLOAD_POOL_LIMIT,
    }
}

fn staging_cap_bytes() -> u64 {
    crate::config::get().memory.staging_pool_cap_mb << 20
}

/// Scratch chunks no list holds.
pub(super) static SPARE: Mutex<Spare<Chunk>> = Mutex::new(Spare::new());

/// Whether [`HostList`] scratch chunks use CPU write-back (`L0`) memory
/// instead of write-combined upload memory (on by default;
/// `VICTORY_SCRATCH_WB=0`: write-combined upload heap, as before).
/// Scratch chunks hold a small hot working set (~4–12 MiB of constant buffers,
/// draw arguments and uniforms) that fits in L3/3D V-Cache, cutting batch fill
/// and command translation latency while staying coherent for GPU reads.
pub(super) fn scratch_wb() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SCRATCH_WB").is_none_or(|v| v != "0"))
}

/// A scratch chunk of `size` bytes: one kept ([`SPARE`]) or a new one.
pub(super) fn take_chunk(host: &Host, size: u64) -> Option<Chunk> {
    if scratch_pool()
        && let Some(chunk) = SPARE.lock().unwrap_or_else(|e| e.into_inner()).take(size)
    {
        ALIVE[3].fetch_sub(1, Ordering::Relaxed);
        ALIVE[4].fetch_sub(size, Ordering::Relaxed);
        ALIVE[5].fetch_add(1, Ordering::Relaxed);
        return Some(chunk);
    }
    let rebar_wanted = crate::config::get().memory.rebar_scratch && host.mapped_card_memory();
    let (buffer, data) = if rebar_wanted
        && let Some((buf, ptr)) = host.mapped_card_buffer(size, false)
    {
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| {
            tracing::info!(size, "host scratch chunks backed by Tier 2 ReBAR GPU_UPLOAD heap");
        });
        crate::shadow::policy::note_rebar_scratch(size);
        (buf, ptr)
    } else {
        if rebar_wanted {
            crate::shadow::policy::note_rebar_fallback();
        }
        if scratch_wb() {
            host.writeback_upload_buffer(size).or_else(|| host.upload_buffer(size))?
        } else {
            host.upload_buffer(size)?
        }
    };
    name(&buffer, || "list scratch".into());
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    ALIVE[1].fetch_add(1, Ordering::Relaxed);
    ALIVE[2].fetch_add(size, Ordering::Relaxed);
    Some(Chunk {
        buffer,
        data: data as usize,
        gpu,
    })
}

/// A list is done with `chunks` (it was reset after its submissions ran,
/// or dropped): kept for the next list, or freed past the current pressure
/// budget and without the pool.
pub(super) fn give_chunks(chunks: Vec<(Chunk, u64)>) {
    if chunks.is_empty() {
        return;
    }
    let pressure = crate::vram_budget::cached_pressure();
    let cap_bytes = staging_cap_bytes();
    let keep = keep_freed();
    let limited_ram = crate::residency::limited_host_ram();
    let limit = scratch_pool_limit(pressure, cap_bytes, keep, limited_ram);
    let mut freed = Vec::new();
    {
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        for (chunk, size) in chunks {
            let back = if scratch_pool() {
                spare.give(chunk, size, limit)
            } else {
                Some(chunk)
            };
            match back {
                None => {
                    ALIVE[3].fetch_add(1, Ordering::Relaxed);
                    ALIVE[4].fetch_add(size, Ordering::Relaxed);
                }
                Some(chunk) => {
                    ALIVE[1].fetch_sub(1, Ordering::Relaxed);
                    ALIVE[2].fetch_sub(size, Ordering::Relaxed);
                    freed.push(chunk);
                }
            }
        }
    }
    // Freed outside the lock.
    drop(freed);
}

/// Trims spare scratch chunks, idle list uploads, and cached preludes down to
/// the byte/object ceilings allowed under `pressure`. Returns `(freed_scratch, freed_upload)`.
pub(super) fn trim_host_pools(pressure: crate::vram_budget::MemoryPressure) -> (u64, u64) {
    use crate::vram_budget::MemoryPressure;
    let scratch_limit = scratch_pool_limit(
        pressure,
        staging_cap_bytes(),
        keep_freed(),
        crate::residency::limited_host_ram(),
    );
    let freed_chunks = {
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        spare.trim_to(scratch_limit)
    };
    let scratch_count = freed_chunks.len() as u64;
    let scratch_bytes: u64 = freed_chunks.iter().map(|(_, s)| *s).sum();
    if scratch_count > 0 {
        ALIVE[1].fetch_sub(scratch_count, Ordering::Relaxed);
        ALIVE[2].fetch_sub(scratch_bytes, Ordering::Relaxed);
        ALIVE[3].fetch_sub(scratch_count, Ordering::Relaxed);
        ALIVE[4].fetch_sub(scratch_bytes, Ordering::Relaxed);
        drop(freed_chunks);
    }

    let upload_limit = list_upload_pool_limit(pressure);
    let mut upload_bytes = 0u64;
    let freed_uploads: Vec<ListUpload> = {
        let mut pool = LIST_UPLOAD_POOL.lock().unwrap_or_else(|e| e.into_inner());
        let mut evicted = Vec::new();
        while pool.1 > upload_limit {
            let Some(item) = pool.0.pop() else {
                pool.1 = 0;
                break;
            };
            pool.1 = pool.1.saturating_sub(item.size);
            upload_bytes += item.size;
            evicted.push(item);
        }
        evicted
    };
    drop(freed_uploads);

    let prelude_keep = match pressure {
        MemoryPressure::Critical => Some(16),
        MemoryPressure::High => Some(64),
        MemoryPressure::Normal | MemoryPressure::Elevated => None,
    };
    if let Some(keep_cap) = prelude_keep {
        let freed_preludes: Vec<Prelude> = {
            let mut preludes = super::PRELUDES.lock().unwrap_or_else(|e| e.into_inner());
            if preludes.len() > keep_cap {
                preludes.drain(keep_cap..).collect()
            } else {
                Vec::new()
            }
        };
        if !freed_preludes.is_empty() {
            let count = freed_preludes.len() as u64;
            drop(freed_preludes);
            super::PRELUDES_ALIVE.fetch_sub(count, Ordering::Relaxed);
        }
    }

    (scratch_bytes, upload_bytes)
}

/// What the host keeps for copies in the card's own memory
/// ([`crate::shadow::cards`]): three lists of ours and the compare.
pub(super) struct CardWork {
    /// Before a submission's lists: what changed on the copies' CPU side
    /// goes to their card side. Those not in use: a plan takes one and
    /// gives it back when its submission has run (`Host::card_done`), so
    /// that submissions sent ahead ([`late`]) each have their own.
    pub(super) sync: Vec<Prelude>,
    /// After them, in the same submission: the compare of the declared
    /// ranges with their bytes from before. As `sync`.
    pub(super) check: Vec<Prelude>,
    /// After it ran: the pieces that differ come down.
    pub(super) fetch: Prelude,
    pub(super) root: ID3D12RootSignature,
    pub(super) pso: ID3D12PipelineState,
    /// Batched piece-table variant ([`CARD_COMPARE_BATCH`]): collapses many
    /// scattered spans of one copy into a single dispatch.
    pub(super) batch_root: ID3D12RootSignature,
    pub(super) batch_pso: ID3D12PipelineState,
    /// Persistent upload ring of `[piece, out_at_bytes]` job entries read by
    /// [`CARD_COMPARE_BATCH`] (buffer, mapping, bytes).
    pub(super) jobs: (ID3D12Resource, usize, u64),
    /// Job entries in `jobs` taken by plans still in flight.
    pub(super) jobs_taken: u32,
    /// One dword per piece compared, odd where the piece differs: PC
    /// memory, mapped (buffer, mapping, bytes).
    pub(super) differs: (ID3D12Resource, usize, u64),
    /// Where the pieces that differ are fetched to: PC memory, mapped.
    pub(super) fetched: Option<(ID3D12Resource, usize, u64)>,
    /// The dwords of `differs` taken by plans whose results were not read
    /// yet.
    pub(super) taken: u32,
    /// Plans made and not done with (`Host::card_done`).
    pub(super) out: u32,
}

// SAFETY: D3D12 objects (free-threaded) and persistent mappings, used only
// under the submission lock.
unsafe impl Send for CardWork {}

pub(super) static CARD_WORK: Mutex<Option<CardWork>> = Mutex::new(None);

/// The compare of a declared range of a copy in the card's memory with
/// its bytes from before, one group per 64 KiB piece (cut at multiples of
/// 64 KiB of title memory, as `Shadow::card_piece` cuts them): `differs`
/// gets a dword per piece, odd where a byte differs. The offsets are widened
/// to 16 bytes; buffers are multiples of 64 KiB, and a piece flagged for a
/// byte just outside the range costs a fetch that finds nothing.
///
/// A piece's 64 threads walk it side by side, each every 64th 16 bytes, and
/// one of them hashes their 64 hashes: 64 steps after one another. One thread
/// walked the piece before, 4,096 steps; the passes took 24.8 ms of a frame's
/// 82 on the card (capture replay1, 405 of them), most of it waiting for
/// those steps.
pub(crate) const CARD_COMPARE: &str = r#"
#define RS "RootConstants(num32BitConstants=6, b0), SRV(t0), UAV(u0), UAV(u1)"
cbuffer Span : register(b0) {
    uint first;    // the first piece
    uint skew;     // where the copy starts in its piece 0
    uint size;     // the copy's buffer, in bytes (a multiple of 64 KiB)
    uint pieces;
    uint out_at;   // the first piece's dword in `differs`, in bytes
    uint compare;  // 0: the hashes are stored; else compared with those stored (2: and then stored)
};
ByteAddressBuffer now : register(t0);
// 16 bytes per piece of the copy: the hash of its bytes when they were
// last sent up (or hashed whole, the first time).
RWByteAddressBuffer hashes : register(u0);
RWByteAddressBuffer differs : register(u1);
groupshared uint4 parts[64];
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_GroupID, uint thread : SV_GroupIndex) {
    uint piece = first + id.x;
    uint lo = piece * 65536u;
    lo = lo > skew ? lo - skew : 0u;
    uint hi = min((piece + 1u) * 65536u - skew, size);
    lo = lo & ~15u;
    hi = (hi + 15u) & ~15u;
    uint4 h = uint4(0x9E3779B9u, 0x85EBCA6Bu, 0xC2B2AE35u, 0x27D4EB2Fu) + thread;
    uint at = lo + thread * 16u;
    // Eight loads at once: one after the other, each waits for memory.
    [loop]
    for (; at + 7168u < hi; at += 8192u) {
        uint4 v0 = now.Load4(at + 0u);
        uint4 v1 = now.Load4(at + 1024u);
        uint4 v2 = now.Load4(at + 2048u);
        uint4 v3 = now.Load4(at + 3072u);
        uint4 v4 = now.Load4(at + 4096u);
        uint4 v5 = now.Load4(at + 5120u);
        uint4 v6 = now.Load4(at + 6144u);
        uint4 v7 = now.Load4(at + 7168u);
        h = (h ^ v0) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v1) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v2) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v3) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v4) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v5) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v6) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v7) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
    }
    [loop]
    for (; at < hi; at += 1024u) {
        h = (h ^ now.Load4(at)) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
    }
    parts[thread] = h;
    GroupMemoryBarrierWithGroupSync();
    if (thread != 0u) return;
    h = parts[0];
    [loop]
    for (uint i = 1u; i < 64u; ++i) {
        h = (h ^ parts[i]) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
    }
    if (compare != 0u) {
        // The flag, and above it 31 bits of the hash (`torn`).
        uint folded = h.x ^ (h.y * 3u) ^ (h.z * 5u) ^ (h.w * 7u);
        differs.Store(out_at + id.x * 4u, (folded << 1u) | (any(h != hashes.Load4(piece * 16u)) ? 1u : 0u));
        // With the copy-back on its own thread: the next compare of the
        // piece finds what is written from here on.
        if (compare == 2u) hashes.Store4(piece * 16u, h);
    } else {
        hashes.Store4(piece * 16u, h);
    }
}
"#;

/// The hash [`CARD_COMPARE`] gives of a piece with its flag.
#[cfg(test)]
pub(crate) fn piece_hash(bytes: &[u8]) -> u32 {
    torn::hash(bytes)
}

/// One pass of [`CARD_COMPARE`] over a span's pieces, into `differs` from
/// dword `at` on (`mode` as the shader's `compare`): a group per piece, in
/// parts a dispatch can hold.
///
/// # Safety
/// The list is open with the compare's root signature, pipeline and buffers
/// set, and the pieces lie in the buffer.
pub(super) unsafe fn card_pass(list: &ID3D12GraphicsCommandList, span: &crate::shadow::CardSpan, size: u32, at: u32, mode: u32) {
    const MOST: u32 = D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION;
    let mut done = 0;
    while done < span.pieces {
        let n = (span.pieces - done).min(MOST);
        let constants = [span.first + done, span.skew, size, n, (at + done) * 4, mode];
        // SAFETY: the caller's.
        unsafe {
            list.SetComputeRoot32BitConstants(0, 6, constants.as_ptr().cast(), 0);
            list.Dispatch(n, 1, 1);
        }
        done += n;
    }
}

/// Batched piece-table variant of [`CARD_COMPARE`]: instead of one `Dispatch`
/// per contiguous piece span, one dispatch processes an arbitrary list of
/// `(piece, out_at_bytes)` jobs for a `(copy, hashes, mode)` group. Produces
/// bit-identical hashes and `differs` dwords to [`CARD_COMPARE`].
pub(crate) const CARD_COMPARE_BATCH: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), SRV(t0), SRV(t1), UAV(u0), UAV(u1)"
cbuffer Batch : register(b0) {
    uint skew;     // where the copy starts in its piece 0
    uint size;     // the copy's buffer, in bytes (a multiple of 64 KiB)
    uint job_base; // byte offset of the first uint2(piece, out_at_bytes) job in `jobs`
    uint compare;  // 0: store hashes; 1: compare; 2: compare and store
};
ByteAddressBuffer now : register(t0);
ByteAddressBuffer jobs : register(t1);
RWByteAddressBuffer hashes : register(u0);
RWByteAddressBuffer differs : register(u1);
groupshared uint4 parts[64];
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_GroupID, uint thread : SV_GroupIndex) {
    uint2 job = jobs.Load2(job_base + id.x * 8u);
    uint piece = job.x;
    uint out_at = job.y;
    uint lo = piece * 65536u;
    lo = lo > skew ? lo - skew : 0u;
    uint hi = min((piece + 1u) * 65536u - skew, size);
    lo = lo & ~15u;
    hi = (hi + 15u) & ~15u;
    uint4 h = uint4(0x9E3779B9u, 0x85EBCA6Bu, 0xC2B2AE35u, 0x27D4EB2Fu) + thread;
    uint at = lo + thread * 16u;
    [loop]
    for (; at + 7168u < hi; at += 8192u) {
        uint4 v0 = now.Load4(at + 0u);
        uint4 v1 = now.Load4(at + 1024u);
        uint4 v2 = now.Load4(at + 2048u);
        uint4 v3 = now.Load4(at + 3072u);
        uint4 v4 = now.Load4(at + 4096u);
        uint4 v5 = now.Load4(at + 5120u);
        uint4 v6 = now.Load4(at + 6144u);
        uint4 v7 = now.Load4(at + 7168u);
        h = (h ^ v0) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v1) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v2) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v3) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v4) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v5) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v6) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
        h = (h ^ v7) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
    }
    [loop]
    for (; at < hi; at += 1024u) {
        h = (h ^ now.Load4(at)) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
    }
    parts[thread] = h;
    GroupMemoryBarrierWithGroupSync();
    if (thread != 0u) return;
    h = parts[0];
    [loop]
    for (uint i = 1u; i < 64u; ++i) {
        h = (h ^ parts[i]) * uint4(0x01000193u, 0x9E3779B1u, 0x85EBCA77u, 0xC2B2AE3Du);
        h = h.yzwx ^ (h >> 15);
    }
    if (compare != 0u) {
        uint folded = h.x ^ (h.y * 3u) ^ (h.z * 5u) ^ (h.w * 7u);
        differs.Store(out_at, (folded << 1u) | (any(h != hashes.Load4(piece * 16u)) ? 1u : 0u));
        if (compare == 2u) hashes.Store4(piece * 16u, h);
    } else {
        hashes.Store4(piece * 16u, h);
    }
}
"#;

/// Whether multi-span rehash and compare passes on a carded copy are batched
/// through [`CARD_COMPARE_BATCH`] (`VICTORY_CARD_BATCH=0`: off, per-span
/// `card_pass` as before).
pub(super) fn card_batch() -> bool {
    crate::config::get().submit.card_batch
}

/// Dispatches `count` pre-written `[piece, out_at_bytes]` entries starting at
/// job index `first_job` via [`CARD_COMPARE_BATCH`]. Returns the number of
/// `Dispatch` calls emitted.
///
/// # Safety
/// The list is open with `batch_root`, `batch_pso`, `now`, `jobs`, `hashes`,
/// and `differs` bound, and all job entries lie within `now`, `hashes`, and
/// `differs`.
pub(super) unsafe fn card_batch_pass(
    list: &ID3D12GraphicsCommandList,
    skew: u32,
    size: u32,
    first_job: u32,
    count: u32,
    mode: u32,
) -> u64 {
    const MOST: u32 = D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION;
    let mut done = 0u32;
    let mut dispatches = 0u64;
    while done < count {
        let n = (count - done).min(MOST);
        let constants = [skew, size, (first_job + done) * 8, mode];
        // SAFETY: the caller's.
        unsafe {
            list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
            list.Dispatch(n, 1, 1);
        }
        done += n;
        dispatches += 1;
    }
    dispatches
}

/// Whether the pieces hashed again after ranges were sent up to a copy in
/// the card's memory are hashed in runs of pieces that touch, each piece
/// once (`VICTORY_CARD_REHASH_RUNS=1`; off by default), and not in a pass
/// per range sent up.
///
/// These passes are ours, they run on the card before every submission's
/// lists: a pass takes the time of one piece however few its pieces are.
/// Run 102 sent up 514 ranges a frame: 514 such passes. The same pieces are hashed either way;
/// a piece hashed when it need not be, or not hashed when it should, costs
/// a fetch that finds nothing and loses no shader write.
pub(super) fn rehash_runs() -> bool {
    crate::config::get().submit.rehash_runs
}

/// Since the last frame-rate line, of our own passes over copies in the
/// card's memory: hash passes after ranges were sent up, the pieces they
/// hashed, and compare passes after the lists.
pub(super) static CARD_PASSES: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Whether what shaders wrote to copies in the card's memory is merged
/// into title memory on several threads (`VICTORY_WIDE_MERGE=1`; off by
/// default). The pieces the card's compare found differing come down in
/// one fetch and were then merged one after the other on the thread that
/// settles: about 630 pieces and 40 MB a frame (run 104), each compared
/// with the copy's CPU side byte by byte and put into title memory through
/// the kernel. A piece is its own bytes of its copy and of title memory,
/// so eight threads take an eighth of them each. (Not with [`relay`], whose
/// landings do not come here: `crate::land` has threads of its own.)
pub(super) fn wide_merge() -> bool {
    crate::config::get().submit.wide_merge
}

/// One declared range of a copy in the card's memory, in a submission.
pub(super) struct CardRange {
    pub(super) shadow: std::sync::Arc<crate::shadow::Shadow>,
    /// As declared (title addresses), for the statistics.
    pub(super) declared: (usize, usize),
    pub(super) span: crate::shadow::CardSpan,
    /// Its first piece's dword in the compare's results.
    pub(super) at: u32,
    /// Whether the card compares it; else every piece is fetched.
    pub(super) compared: bool,
    /// Looked at by `crate::picked`, and not declared: what is found changed
    /// there was written through a view nobody declared. Not landed.
    pub(super) picked: bool,
}

impl CardPlan {
    /// `crate::picked` is told where what it looked at changed, by the
    /// compare's results.
    pub(super) fn picked_found(&self, differs: &[u32]) {
        for r in self.ranges.iter().filter(|r| r.picked) {
            let changed = (0..r.span.pieces).find(|p| differs.get((r.at + p) as usize).is_some_and(|&d| torn::flagged(d)));
            if let Some(p) = changed {
                crate::picked::found(&r.shadow, r.shadow.card_piece(&r.span, p).0);
            }
        }
    }
}

/// What a submission does for copies in the card's memory.
pub(super) struct CardPlan {
    pub(super) ranges: Vec<CardRange>,
    /// The compare, run after the submission's lists.
    pub(super) check: Option<ID3D12CommandList>,
    /// The copies whose card side was brought up to date, alive until the
    /// submission has run.
    pub(super) _synced: Vec<std::sync::Arc<crate::shadow::Shadow>>,
    /// The lists of ours the plan recorded (whether the compare, the
    /// list), given back by `Host::card_done`.
    pub(super) lists: Vec<(bool, Prelude)>,
    /// With [`relay`]: the number of the send to copies in the card's memory
    /// that the submission ran behind ([`QUEUE_ORDER`]).
    pub(super) sent_as: u64,
    /// With [`upcheck`]: the look at what it sent up.
    pub(super) looks: Option<upcheck::Looks>,
    /// With [`send`]: the memory its sends come from.
    pub(super) sends: Option<send::Memory>,
    /// Held through completion of the DIRECT commands consuming the copy.
    pub(super) upload_slot: Option<upq::Slot>,
}

/// One piece of submission-time work, in recorded order.
pub(super) enum Step {
    /// A copy into title memory (destination, source, bytes): the title's
    /// buffer copies, which later refreshes must see.
    Copy(usize, usize, usize),
    /// A copy of title memory into the list's own upload memory, and how
    /// the card could bring the bytes instead.
    Fill(usize, usize, usize, Option<card_steps::FillTo>),
    /// Brings a range (address, bytes) of a buffer's host copy up to date:
    /// once per submission, whichever lists ask, until a `Copy` or `Run`
    /// intervenes.
    Refresh(std::sync::Arc<crate::shadow::Shadow>, usize, usize),
    /// Work that may write title memory.
    Run(Box<dyn Fn() + Send>),
    /// Work that writes host memory only, and the title memory it reads
    /// (from, to; empty for none).
    Host(Box<dyn Fn() + Send>, (usize, usize)),
    /// Shaders write a range (address, bytes) of a buffer's host copy.
    GpuWrite(std::sync::Arc<crate::shadow::Shadow>, usize, usize),
    /// Brings a texture's staging buffer up to date: once per submission,
    /// whichever lists sample it, until a `Copy` or `Run` intervenes.
    Texture(std::sync::Arc<crate::texture::Staging>),
    /// Reads a CPU-written linear movie plane into a per-list upload buffer.
    Plane((usize, usize), Box<dyn Fn() + Send>),
    /// A title buffer copy that the list does on the card ([`place`]): what
    /// is done on the CPU for it.
    Placed(place::Placed),
}

/// A pooled mapped buffer used by [`HostList::upload`].
pub(super) struct ListUpload {
    pub(super) buffer: ID3D12Resource,
    pub(super) data: usize,
    pub(super) size: u64,
    pub(super) shared: bool,
}
// SAFETY: D3D12 resources are free-threaded; the persistent mapping is
// exclusively written by the owning list while checked out, and returned
// only when no other reference remains (`references(&u.buffer) == 1`).
unsafe impl Send for ListUpload {}

const LIST_UPLOAD_MAX_BUCKET: u64 = 16 << 20;
pub(super) const LIST_UPLOAD_POOL_LIMIT: u64 = 64 << 20;
const LIST_UPLOAD_POOL_PRESSURED: u64 = 16 << 20;

pub(super) static LIST_UPLOAD_POOL: Mutex<(Vec<ListUpload>, u64)> = Mutex::new((Vec::new(), 0));

pub(super) fn take_list_upload(host: &Host, size: u64, shared: bool) -> Option<ListUpload> {
    let alloc_size = size.max(64 << 10).next_power_of_two();
    if alloc_size <= LIST_UPLOAD_MAX_BUCKET {
        let mut pool = LIST_UPLOAD_POOL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = pool.0.iter().position(|u| u.shared == shared && u.size == alloc_size) {
            let item = pool.0.swap_remove(pos);
            pool.1 = pool.1.saturating_sub(item.size);
            return Some(item);
        }
    }
    let make_size = if alloc_size <= LIST_UPLOAD_MAX_BUCKET { alloc_size } else { size };
    let (buffer, data) = if shared { host.shared_buffer(make_size)? } else { host.upload_buffer(make_size)? };
    name(&buffer, || format!("list upload {make_size:#x}"));
    Some(ListUpload { buffer, data: data as usize, size: make_size, shared })
}

pub(super) fn give_list_uploads(uploads: Vec<ListUpload>) {
    if uploads.is_empty() {
        return;
    }
    let pressure = if crate::residency::pressured() {
        crate::vram_budget::cached_pressure().max(crate::vram_budget::MemoryPressure::High)
    } else {
        crate::vram_budget::cached_pressure()
    };
    let limit = list_upload_pool_limit(pressure);
    let mut dropped = Vec::new();
    {
        let mut pool = LIST_UPLOAD_POOL.lock().unwrap_or_else(|e| e.into_inner());
        for u in uploads {
            if u.size <= LIST_UPLOAD_MAX_BUCKET
                && references(&u.buffer) == 1
                && pool.1.saturating_add(u.size) <= limit
            {
                pool.1 += u.size;
                pool.0.push(u);
            } else {
                dropped.push(u);
            }
        }
    }
    // Drop any excess or externally referenced buffers outside the pool mutex.
    drop(dropped);
}

#[cfg(test)]
mod pool_tests {
    use super::*;
    use crate::vram_budget::MemoryPressure;

    #[test]
    fn pressure_limits_scale_across_all_four_bands() {
        let cap = 256 << 20;
        assert_eq!(scratch_pool_limit(MemoryPressure::Normal, cap, true, false), cap);
        assert_eq!(
            scratch_pool_limit(MemoryPressure::Normal, 512 << 20, false, false),
            128 << 20
        );
        assert_eq!(scratch_pool_limit(MemoryPressure::Elevated, cap, true, false), 64 << 20);
        assert_eq!(scratch_pool_limit(MemoryPressure::High, cap, true, false), 32 << 20);
        assert_eq!(scratch_pool_limit(MemoryPressure::Critical, cap, true, false), 0);

        assert_eq!(list_upload_pool_limit(MemoryPressure::Normal), 64 << 20);
        assert_eq!(list_upload_pool_limit(MemoryPressure::Elevated), 32 << 20);
        assert_eq!(list_upload_pool_limit(MemoryPressure::High), 16 << 20);
        assert_eq!(list_upload_pool_limit(MemoryPressure::Critical), 0);
    }

    #[test]
    fn spare_trim_to_evicts_excess_bytes_and_tracks_remaining_total() {
        let mut spare = Spare::new();
        assert!(spare.give(1u32, 32 << 20, 256 << 20).is_none());
        assert!(spare.give(2u32, 64 << 20, 256 << 20).is_none());
        assert!(spare.give(3u32, 32 << 20, 256 << 20).is_none());
        assert_eq!(spare.bytes, 128 << 20);

        let trimmed_elevated = spare.trim_to(64 << 20);
        assert_eq!(trimmed_elevated.iter().map(|(_, s)| *s).sum::<u64>(), 96 << 20);
        assert_eq!(spare.bytes, 32 << 20);

        let trimmed_critical = spare.trim_to(0);
        assert_eq!(trimmed_critical.len(), 1);
        assert_eq!(spare.bytes, 0);
        assert!(spare.kept.is_empty());
    }
}