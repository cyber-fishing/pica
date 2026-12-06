//! Returns freed heap pages to the operating system after a large document
//! has been closed.
//!
//! glibc keeps the pages a freed allocation used and only gives them back
//! under memory pressure. Measured on a 10 MiB Markdown document, closing the
//! tab leaves about 190 MiB of anonymous memory resident that one
//! `malloc_trim` call returns at once. Other allocators behave differently and
//! need no call: macOS, Windows and musl builds compile the call to a no-op.
//!
//! This crate is the second place with platform FFI (after `pica-media-avf`),
//! so it cannot inherit the workspace's `unsafe_code = "forbid"`. Every
//! `unsafe` block states the invariant it relies on.

#[cfg(all(target_os = "linux", target_env = "gnu"))]
unsafe extern "C" {
    /// glibc's `malloc_trim`: releases free heap pages above `pad` bytes.
    /// Returns 1 when memory was released, 0 otherwise.
    fn malloc_trim(pad: usize) -> std::ffi::c_int;
}

/// Asks the system allocator to give unused heap pages back to the operating
/// system.
///
/// Cheap when there is nothing to return, but not free: it walks the
/// allocator's arenas. Call it after a closed document's buffers were dropped,
/// from a background thread, never from the paint or input path.
pub fn release_unused_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: `malloc_trim` is a glibc function with no preconditions. It
        // takes a byte threshold (0 releases everything that is free), returns
        // 1 when memory was released, is thread-safe, and touches only the
        // calling process's own heap.
        unsafe {
            malloc_trim(0);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn releasing_memory_is_safe_to_call_at_any_time() {
        super::release_unused_memory();
        super::release_unused_memory();
    }
}
