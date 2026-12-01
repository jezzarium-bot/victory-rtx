//! Write-watch page write journal, 64-shard address-bucketed storage, sub-page
//! dirty parts, and lock-wait/fast-path counters.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};

#[cfg(feature = "diagnostics")]
use super::guard_pages::FAULTS;
use super::guard_pages::{PageHash, published};
use super::write_watch::writes;

/// The unit tracked and copied: 64 KiB, the console's page (the kernel's
/// 4 KiB pages fold into it). Finer units made the checks of the world's
/// big buffers cost more than the copies they saved.
pub(crate) const PAGE: usize = 64 << 10;
/// The kernel's page, the unit of its answers.
pub(super) const KERNEL_PAGE: usize = 4096;

/// The parts of a page.
pub(super) const PARTS: usize = PAGE / KERNEL_PAGE;
/// All of them.
pub(super) const WHOLE: u16 = u16::MAX;

/// Number of address-bucketed journal shards.
pub(super) const JOURNAL_SHARDS: usize = 64;
/// 64 contiguous 64 KiB pages (4 MiB) map to one shard before wrapping so
/// typical buffer ranges touch only 1–2 shards instead of contending globally.
pub(super) const BUCKET_SHIFT: usize = 6;

#[inline]
pub(super) const fn shard_for(page: usize) -> usize {
    (page >> BUCKET_SHIFT) & (JOURNAL_SHARDS - 1)
}

/// Whether the parts of a page that the kernel names are kept, and a refresh
/// copies those (`VICTORY_PAGE_PARTS=0`: the 64 KiB page, as before).
///
/// The kernel says which 4 KiB pages were written, and a copy took the 64 KiB
/// around each: 29 MB a frame written so were most of 114 MB copied, and as
/// much sent up and hashed again on the card (session play-1125-0203, run
/// cpu-2). What is checked is as before, a page.
pub(super) fn parts_on() -> bool {
    crate::config::get().dirty.page_parts
}

/// Per-shard dirty-page timestamps and 4 KiB sub-page dirty masks.
pub(super) struct PageShard {
    /// Page number → the asking that last found it written.
    pub(super) written: BTreeMap<usize, u64>,
    /// O(1) lookup mirror of `written` for narrow page spans.
    pub(super) written_fast: std::collections::HashMap<usize, u64, std::hash::BuildHasherDefault<PageHash>>,
    /// The same for each of a page's sixteen parts ([`KERNEL_PAGE`]), where
    /// the parts are known ([`parts_on`]); a page that is not here was
    /// written whole, as far as anyone knows.
    pub(super) parts: std::collections::HashMap<usize, [u64; PARTS], std::hash::BuildHasherDefault<PageHash>>,
}

impl PageShard {
    pub(super) const fn new() -> Self {
        Self {
            written: BTreeMap::new(),
            written_fast: std::collections::HashMap::with_hasher(std::hash::BuildHasherDefault::new()),
            parts: std::collections::HashMap::with_hasher(std::hash::BuildHasherDefault::new()),
        }
    }

    /// Page `page` was found written by asking `now`: the parts in `parts`
    /// (a bit each). The asking that found it written before (0: none).
    pub(super) fn note(&mut self, page: usize, parts: u16, now: u64) -> u64 {
        let before = self.written.insert(page, now).unwrap_or(0);
        self.written_fast.insert(page, now);
        if parts == WHOLE || !parts_on() {
            self.parts.remove(&page);
            return before;
        }
        let all = self.parts.entry(page).or_insert([before; PARTS]);
        for (k, at) in all.iter_mut().enumerate() {
            if parts >> k & 1 != 0 {
                *at = now;
            }
        }
        before
    }

    /// The parts of `page` written by an asking after `taken`.
    pub(super) fn parts_since(&self, page: usize, taken: u64) -> u16 {
        match self.parts.get(&page) {
            Some(all) => all.iter().enumerate().filter(|(_, at)| **at > taken).fold(0, |m, (k, _)| m | 1 << k),
            None => WHOLE,
        }
    }
}

/// Cache-line padded shard slot preventing false sharing on `max_write`.
#[repr(align(64))]
pub(super) struct ShardSlot {
    /// Highest `now` asking committed into `inner`, written with `Release`
    /// under `inner.write()` so clean-range checks can skip locking.
    max_write: AtomicU64,
    inner: RwLock<PageShard>,
}

impl ShardSlot {
    const fn new() -> Self {
        Self {
            max_write: AtomicU64::new(0),
            inner: RwLock::new(PageShard::new()),
        }
    }

    #[inline]
    fn read(&self) -> RwLockReadGuard<'_, PageShard> {
        if let Ok(g) = self.inner.try_read() {
            return g;
        }
        waited(1, || self.inner.read().unwrap_or_else(|e| e.into_inner()))
    }

    #[inline]
    fn write(&self) -> RwLockWriteGuard<'_, PageShard> {
        if let Ok(g) = self.inner.try_write() {
            return g;
        }
        waited(2, || self.inner.write().unwrap_or_else(|e| e.into_inner()))
    }
}

static SHARDS: [ShardSlot; JOURNAL_SHARDS] = [const { ShardSlot::new() }; JOURNAL_SHARDS];

static FAST_PATH_HITS: AtomicU64 = AtomicU64::new(0);
static FAST_PATH_MISSES: AtomicU64 = AtomicU64::new(0);

/// Cumulative `(lock_free_bucket_skips, shard_lock_fallbacks)` in `nothing_new_in`.
pub(crate) fn journal_fast_path_stats() -> (u64, u64) {
    (
        FAST_PATH_HITS.load(Ordering::Relaxed),
        FAST_PATH_MISSES.load(Ordering::Relaxed),
    )
}

pub(crate) fn bench_journal_threads(threads: usize, iters_per_thread: usize) -> (f64, u64, u64) {
    let base_piece = 130 * super::guard_pages::Bits::WORDS * 64;
    let total_pages = threads * (1 << BUCKET_SHIFT);
    for p in base_piece..base_piece + total_pages {
        super::guard_pages::PUBLISHED.set(p);
    }
    let before = journal_fast_path_stats();
    let began = std::time::Instant::now();
    std::thread::scope(|s| {
        for t in 0..threads {
            s.spawn(move || {
                let p0 = base_piece + t * (1 << BUCKET_SHIFT);
                let mut copied = vec![next_asking() + 1; 8];
                let mut out = Vec::new();
                for step in 0..iters_per_thread {
                    if step % 200 == 0 {
                        // Periodic CPU write + copy refresh advances `copied` past `now`.
                        let now = next_asking();
                        note_pages([(p0 + (step % 8), WHOLE)], now);
                        written_in_shards(p0, p0 + 8, &mut out);
                        let refreshed_at = next_asking();
                        copied.fill(refreshed_at);
                    }
                    let j = read_journal();
                    let _ = nothing_new_in(&j, p0 * PAGE, (p0 + 8) * PAGE, p0, &copied, 0);
                }
            });
        }
    });
    let elapsed_s = began.elapsed().as_secs_f64();
    let after = journal_fast_path_stats();
    super::guard_pages::PUBLISHED.clear_all(base_piece, base_piece + total_pages);
    let ops = (threads * iters_per_thread) as f64;
    (ops / elapsed_s / 1e6, after.0 - before.0, after.1 - before.1)
}

#[cfg(test)]
pub(crate) fn reset_journal_fast_path_stats() {
    FAST_PATH_HITS.store(0, Ordering::Relaxed);
    FAST_PATH_MISSES.store(0, Ordering::Relaxed);
}

/// Notes `(page, parts)` at asking `now` across touched shards, acquiring at
/// most one shard write lock at a time in ascending shard order.
///
/// Updates `max_write` with `Release` under the shard write lock before
/// dropping it, ensuring callers that later publish or install `ahead`
/// establish a happens-before edge.
pub(super) fn note_pages(pages: impl IntoIterator<Item = (usize, u16)>, now: u64) {
    let mut grouped: Vec<(usize, usize, u16)> = pages
        .into_iter()
        .map(|(page, parts)| (shard_for(page), page, parts))
        .collect();
    if grouped.is_empty() {
        return;
    }
    grouped.sort_unstable_by_key(|&(shard, page, _)| (shard, page));
    let mut i = 0;
    while i < grouped.len() {
        let shard_idx = grouped[i].0;
        let mut end = i + 1;
        while end < grouped.len() && grouped[end].0 == shard_idx {
            end += 1;
        }
        let slot = &SHARDS[shard_idx];
        let mut shard = slot.write();
        for &(_, page, parts) in &grouped[i..end] {
            shard.note(page, parts, now);
        }
        slot.max_write.fetch_max(now, Ordering::Release);
        drop(shard);
        i = end;
    }
}

/// Variant of [`note_pages`] that also returns the previous asking timestamp for
/// each `(block, parts)` entry and notes `extra` alias blocks as [`WHOLE`].
pub(super) fn note_pages_with_before(
    blocks: &[(usize, u16)],
    extra_blocks: &[usize],
    now: u64,
) -> Vec<(usize, u64)> {
    let mut grouped: Vec<(usize, usize, u16, Option<usize>)> =
        Vec::with_capacity(blocks.len() + extra_blocks.len());
    for (idx, &(block, parts)) in blocks.iter().enumerate() {
        grouped.push((shard_for(block), block, parts, Some(idx)));
    }
    for &block in extra_blocks {
        grouped.push((shard_for(block), block, WHOLE, None));
    }
    if grouped.is_empty() {
        return Vec::new();
    }
    let mut before = vec![0u64; blocks.len()];
    grouped.sort_unstable_by_key(|&(shard, block, _, pos)| (shard, block, pos));
    let mut i = 0;
    while i < grouped.len() {
        let shard_idx = grouped[i].0;
        let mut end = i + 1;
        while end < grouped.len() && grouped[end].0 == shard_idx {
            end += 1;
        }
        let slot = &SHARDS[shard_idx];
        let mut shard = slot.write();
        for &(_, block, parts, pos) in &grouped[i..end] {
            let prev = shard.note(block, parts, now);
            if let Some(orig_idx) = pos {
                before[orig_idx] = prev;
            }
        }
        slot.max_write.fetch_max(now, Ordering::Release);
        drop(shard);
        i = end;
    }
    blocks
        .iter()
        .zip(before)
        .map(|(&(block, _), prev)| (block, prev))
        .collect()
}

/// Fills `out` with `(page, asking)` in strictly ascending `page` order for `[first, last)`.
pub(super) fn written_in_shards(first: usize, last: usize, out: &mut Vec<(usize, u64)>) {
    out.clear();
    if first >= last {
        return;
    }
    if last - first <= 4 {
        for page in first..last {
            let slot = &SHARDS[shard_for(page)];
            if slot.max_write.load(Ordering::Acquire) == 0 {
                continue;
            }
            if let Some(&w) = slot.read().written_fast.get(&page) {
                out.push((page, w));
            }
        }
        return;
    }
    // Walk contiguous 4 MiB buckets left-to-right so `out` stays sorted even
    // when a large span wraps around `JOURNAL_SHARDS`.
    let mut page = first;
    while page < last {
        let bucket_end = ((page >> BUCKET_SHIFT) + 1) << BUCKET_SHIFT;
        let chunk_end = bucket_end.min(last);
        let slot = &SHARDS[shard_for(page)];
        if slot.max_write.load(Ordering::Acquire) != 0 {
            let shard = slot.read();
            out.extend(shard.written.range(page..chunk_end).map(|(&p, &w)| (p, w)));
        }
        page = chunk_end;
    }
}

/// Looks up the latest recorded asking for `page` across shards.
#[cfg(test)]
pub(super) fn written_at(page: usize) -> Option<u64> {
    let slot = &SHARDS[shard_for(page)];
    if slot.max_write.load(Ordering::Acquire) == 0 {
        return None;
    }
    slot.read().written.get(&page).copied()
}

/// Of the pages of a copy that were written after it took them (page number,
/// the asking it took the page at): the parts to take again, a bit for each
/// 4 KiB, in the same order.
pub(crate) fn parts_written(pages: &[(usize, u64)]) -> Vec<u16> {
    let mut out = Vec::with_capacity(pages.len());
    parts_written_into(pages, &mut out);
    out
}

/// Fills `out` with the 4 KiB part masks for each `(page, taken)` entry,
/// reusing the caller's buffer.
pub(crate) fn parts_written_into(pages: &[(usize, u64)], out: &mut Vec<u16>) {
    out.clear();
    if pages.is_empty() {
        return;
    }
    out.resize(pages.len(), WHOLE);
    let mut grouped: Vec<(usize, usize, u64, usize)> = pages
        .iter()
        .enumerate()
        .map(|(idx, &(page, taken))| (shard_for(page), page, taken, idx))
        .collect();
    grouped.sort_unstable_by_key(|&(shard, page, _, _)| (shard, page));
    let mut i = 0;
    while i < grouped.len() {
        let shard_idx = grouped[i].0;
        let mut end = i + 1;
        while end < grouped.len() && grouped[end].0 == shard_idx {
            end += 1;
        }
        let slot = &SHARDS[shard_idx];
        if slot.max_write.load(Ordering::Acquire) != 0 {
            let shard = slot.read();
            for &(_, page, taken, orig_idx) in &grouped[i..end] {
                out[orig_idx] = shard.parts_since(page, taken);
            }
        }
        i = end;
    }
}

/// Numbers the askings; 0 is "never".
pub(super) static ASKED: AtomicU64 = AtomicU64::new(0);

pub(super) fn next_asking() -> u64 {
    ASKED.fetch_add(1, Ordering::Relaxed) + 1
}

/// A title-memory range whose changed pages another subsystem needs to read.
pub(crate) struct Tracked {
    start: usize,
    end: usize,
    seen: Mutex<BTreeMap<usize, u64>>,
}

/// Tracks a runtime GPU-memory range, including physical-page views when
/// `views` is true. Other process memory is not tracked.
pub(crate) fn track(start: usize, len: usize, views: bool) -> Option<Tracked> {
    let end = start.checked_add(len)?;
    if len == 0 || writes(start, end, views).is_none() {
        return None;
    }
    Some(Tracked {
        start,
        end,
        seen: Mutex::default(),
    })
}

/// Page ranges prefetched (`ask_ahead` / `ask_once`) and served directly from
/// the sharded journal without re-invoking the kernel.
///
/// Lock ordering invariant: never acquire shard locks while holding `AHEAD`,
/// and never acquire `AHEAD` while holding a shard lock. Commit page entries via
/// [`note_pages`] before publishing ranges into [`AHEAD`].
pub(super) struct AheadState {
    pub(super) ahead: Vec<(usize, usize)>,
    pub(super) ahead_asked: u64,
    pub(super) kept: bool,
}

impl AheadState {
    pub(super) fn ahead_contains(&self, first: usize, last: usize) -> bool {
        let pos = self.ahead.partition_point(|&(a, _)| a <= first);
        pos > 0 && self.ahead[pos - 1].1 >= last
    }
}

pub(super) fn merge_ahead(ahead: &mut Vec<(usize, usize)>) {
    if ahead.len() < 2 {
        return;
    }
    ahead.sort_unstable();
    let mut out = 0usize;
    for i in 1..ahead.len() {
        let (a, b) = ahead[i];
        if a <= ahead[out].1 {
            ahead[out].1 = ahead[out].1.max(b);
        } else {
            out += 1;
            ahead[out] = (a, b);
        }
    }
    ahead.truncate(out + 1);
}

static AHEAD: RwLock<AheadState> = RwLock::new(AheadState {
    ahead: Vec::new(),
    ahead_asked: 0,
    kept: false,
});

pub(super) static KEPT: AtomicBool = AtomicBool::new(false);

/// Whether a submission's one asking (`ask_once`) currently stands.
pub(crate) fn kept() -> bool {
    KEPT.load(Ordering::Acquire)
}

pub(super) fn ahead_read() -> RwLockReadGuard<'static, AheadState> {
    if let Ok(j) = AHEAD.try_read() {
        return j;
    }
    waited(1, || AHEAD.read().unwrap_or_else(|e| e.into_inner()))
}

pub(super) fn ahead_write() -> RwLockWriteGuard<'static, AheadState> {
    if let Ok(j) = AHEAD.try_write() {
        return j;
    }
    waited(2, || AHEAD.write().unwrap_or_else(|e| e.into_inner()))
}

/// Since the last line: waits and nanoseconds of waiting, of all threads, for
/// the ranges held ([`ASKING`]), the journal to read it, the journal to note
/// in it, and the guards (faults of the title's among them).
#[cfg(feature = "diagnostics")]
static WAITS: [[AtomicU64; 2]; 4] = [const { [const { AtomicU64::new(0) }; 2] }; 4];

#[cfg(feature = "diagnostics")]
pub(super) fn waited<T>(what: usize, f: impl FnOnce() -> T) -> T {
    let began = std::time::Instant::now();
    let got = f();
    WAITS[what][0].fetch_add(1, Ordering::Relaxed);
    WAITS[what][1].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    got
}

#[cfg(not(feature = "diagnostics"))]
pub(super) fn waited<T>(_: usize, f: impl FnOnce() -> T) -> T {
    f()
}

/// [`WAITS`], taken, for the log: per frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn lock_waits(frames: f64) -> String {
    let of = |what: usize| {
        let [n, ns] = [0, 1].map(|i| WAITS[what][i].swap(0, Ordering::Relaxed));
        format!("{:.0} {:.2} ms", n as f64 / frames, ns as f64 / 1e6 / frames)
    };
    let [locked, waiting, holding, unlocked, opening, fell] =
        std::array::from_fn(|i| FAULTS[i].swap(0, Ordering::Relaxed) as f64 / frames);
    format!(
        "ranges held {}, journal read {}, journal noted in {}, guards {}; write faults opened under the guards' lock {locked:.0} \
         ({:.2} ms waiting for it, {:.2} ms holding it), without it {unlocked:.0} ({:.2} ms), going the locked way after all \
         {fell:.0} (VICTORY_FAULT_UNLOCKED)",
        of(0),
        of(1),
        of(2),
        of(3),
        waiting / 1e6,
        holding / 1e6,
        opening / 1e6
    )
}

/// Whether nothing of `[start, end)` was written that a copy with the notes
/// `copied` (the asking after which each page from page `base` on was taken)
/// and `ranged` (the asking after which a range that holds this one was
/// taken whole, or 0) does not hold, as [`writes`] would answer with nothing
/// asked: the submission's asking covers the range, or its blocks are known
/// by their bits. `false` if something would have to be asked.
pub(crate) struct JournalRead(RwLockReadGuard<'static, AheadState>);

pub(crate) fn read_journal() -> JournalRead {
    JournalRead(ahead_read())
}

pub(crate) fn nothing_new_in(j: &JournalRead, start: usize, end: usize, base: usize, copied: &[u64], ranged: u64) -> bool {
    let (first, last) = (start / PAGE, end.div_ceil(PAGE));
    // The bits first, then the ahead state and shards, as in `writes`.
    let known = published(start, end);
    #[cfg(feature = "diagnostics")]
    if known {
        crate::faultbook::note(crate::faultbook::What::Known, first, last, 1);
    }
    if !known && !j.0.ahead_contains(first, last) {
        return false;
    }
    let Some(taken) = first.checked_sub(base).and_then(|from| copied.get(from..last - base)) else {
        return false;
    };
    if !(ranged != 0 || taken.iter().all(|&at| at != 0)) {
        return false;
    }
    let floor = taken.iter().copied().min().unwrap_or(0).max(ranged);
    let mut page = first;
    while page < last {
        let bucket_end = ((page >> BUCKET_SHIFT) + 1) << BUCKET_SHIFT;
        let chunk_end = bucket_end.min(last);
        let slot = &SHARDS[shard_for(page)];
        if slot.max_write.load(Ordering::Acquire) <= floor {
            FAST_PATH_HITS.fetch_add(1, Ordering::Relaxed);
            page = chunk_end;
            continue;
        }
        FAST_PATH_MISSES.fetch_add(1, Ordering::Relaxed);
        let shard = slot.read();
        if chunk_end - page <= 4 {
            for p in page..chunk_end {
                if let Some(&write) = shard.written_fast.get(&p)
                    && write > taken[p - first].max(ranged)
                {
                    return false;
                }
            }
        } else {
            for (&p, &write) in shard.written.range(page..chunk_end) {
                if write > taken[p - first].max(ranged) {
                    return false;
                }
            }
        }
        page = chunk_end;
    }
    true
}

impl Tracked {
    /// Takes changed pages of `[from, to)`, cut to the tracked range. A
    /// partial page stays changed so a later take can read its other bytes.
    pub(crate) fn take(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        let (from, to) = (from.max(self.start), to.min(self.end));
        if from >= to {
            return Vec::new();
        }
        let Some((_, pages)) = writes(from, to, true) else {
            return Vec::new();
        };
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let mut new: Vec<(usize, u64)> = Vec::new();
        for (page, write) in pages {
            let last = seen.get(&page).copied();
            if last.is_some_and(|last| last >= write) || (page * PAGE).max(from) >= ((page + 1) * PAGE).min(to) {
                continue;
            }
            // Keep partial pages dirty: the caller has not taken the rest.
            if (page * PAGE).max(self.start) >= from
                && ((page + 1) * PAGE).min(self.end) <= to
            {
                seen.insert(page, write);
            }
            new.push((page, last.unwrap_or(0)));
        }
        // Of a page taken before, the parts written since, where they are
        // known (`VICTORY_TAKE_PARTS=0`: the page).
        let parts = if crate::toggled!("VICTORY_TAKE_PARTS") { parts_written(&new) } else { vec![WHOLE; new.len()] };
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for (&(page, last), &parts) in new.iter().zip(&parts) {
            let mut parts = if last == 0 { WHOLE } else { parts };
            while parts != 0 {
                let first = parts.trailing_zeros() as usize;
                let past = first + (!(parts >> first)).trailing_zeros() as usize;
                parts &= if past >= PARTS { 0 } else { u16::MAX << past };
                let (start, end) = ((page * PAGE + first * KERNEL_PAGE).max(from), (page * PAGE + past.min(PARTS) * KERNEL_PAGE).min(to));
                if start >= end {
                    continue;
                }
                match ranges.last_mut() {
                    Some((_, last)) if *last == start => *last = end,
                    _ => ranges.push((start, end)),
                }
            }
        }
        ranges
    }
}
