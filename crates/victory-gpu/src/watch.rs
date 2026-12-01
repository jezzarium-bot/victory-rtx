//! Which title memory the title wrote since a host copy took it (decision
//! 0007, "Copies of title memory").
//!
//! This module is a thin compatibility facade over [`crate::dirty`].

#[allow(unused_imports)]
pub use crate::dirty::{
    KernelWrite, SoftViews, kernel_writing, soft_view_guards, title_memory_allocated, title_memory_freed,
    title_memory_made_real, title_memory_reading, title_memory_remapped, title_memory_remapping,
    title_memory_splitting, title_memory_unmapping, title_memory_written, use_lazy_views, use_soft_views, writing,
};

#[allow(unused_imports)]
pub(crate) use crate::dirty::*;
