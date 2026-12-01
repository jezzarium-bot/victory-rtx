//! Dirty-memory tracking subsystem (write-watch page journal, vectored guard
//! pages, and multi-view physical-page alias coherency).

pub(crate) mod aliasing;
pub(crate) mod guard_pages;
pub(crate) mod journal;
pub(crate) mod write_watch;

#[cfg(test)]
mod tests;

pub use aliasing::{
    SoftViews, soft_view_guards, title_memory_freed, title_memory_made_real, title_memory_reading,
    title_memory_remapped, title_memory_remapping, title_memory_splitting, title_memory_unmapping,
    title_memory_written, use_lazy_views, use_soft_views,
};
pub use guard_pages::{KernelWrite, kernel_writing, title_memory_allocated, writing};

#[allow(unused_imports)]
pub(crate) use aliasing::{
    MANY_VIEWS, Remapping, WRITTEN, again_after_change, change_over, changes, lost, materialize,
    page_writes, soft, soft_runs, title_memory_reading_now, views_mapped,
};
#[allow(unused_imports)]
pub(crate) use guard_pages::{
    Beside, block_published, faults_again, guard_ahead, guarded, guards_any, install, landed_beside,
    landed_lately, landing, light, look_at_holes, nothing_put, opened_for_writing, put_beside,
    written_since_taken,
};
#[cfg(test)]
pub(crate) use guard_pages::test_books;
#[allow(unused_imports)]
pub(crate) use journal::{
    JournalRead, PAGE, Tracked, journal_fast_path_stats, kept, nothing_new_in, parts_written,
    parts_written_into, read_journal, track,
};
#[allow(unused_imports)]
pub(crate) use write_watch::{
    AskedFirst, ask_ahead, ask_ahead_done, ask_first, ask_more, ask_once, ask_once_end, asked,
    first, once, writes, writes_into, wrote,
};

#[cfg(feature = "diagnostics")]
pub(crate) use aliasing::ALIASES;
#[cfg(feature = "diagnostics")]
pub(crate) use guard_pages::asks;
#[cfg(feature = "diagnostics")]
pub(crate) use journal::lock_waits;
#[cfg(feature = "diagnostics")]
pub(crate) use write_watch::{early_asks, slow_asks};
