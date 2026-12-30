//! Process memory accounting and global allocator on Windows.

use std::alloc::{GlobalAlloc, Layout, System};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Uses the standard Windows heap allocator.
pub struct Heap;

// SAFETY: Delegates directly to `std::alloc::System`, which upholds all `GlobalAlloc` invariants.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: Forwarded with caller's valid `layout`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: Forwarded with caller's valid `ptr` and `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: Forwarded with caller's valid `layout`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: Forwarded with caller's valid arguments.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// Returns the current working set size of this process in bytes.
pub fn footprint() -> u64 {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: `counters` is a valid writable `PROCESS_MEMORY_COUNTERS` struct of `size` bytes.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &raw mut counters, size) };
    if ok != 0 {
        counters.WorkingSetSize as u64
    } else {
        0
    }
}

/// Hint that large buffers were dropped; no-op on Windows standard heap.
pub fn release() {}
