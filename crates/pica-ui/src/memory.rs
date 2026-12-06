//! Giving freed memory back to the operating system.
//!
//! Closing the last open document frees its text, syntax tree, display
//! projection, block heights and render caches at once. glibc keeps those
//! pages for reuse instead of returning them, so the process stays hundreds of
//! megabytes above its idle footprint for as long as the user keeps Pica open.
//! One trim after the buffers are gone returns them.

use std::time::Duration;

/// How long to wait before trimming, so background work that still holds
/// buffers of the closed document has released them.
const SETTLE: Duration = Duration::from_millis(750);

/// Returns the heap pages freed by closing the last open document to the
/// operating system.
///
/// The trim runs after a short delay on a thread of its own: it walks the
/// allocator's arenas, which must never delay a paint or an input event.
pub(crate) fn release_freed_memory() {
    std::thread::spawn(|| {
        std::thread::sleep(SETTLE);
        pica_alloc::release_unused_memory();
    });
}
