//! What this process really takes, and a Rust heap that hands freed pages back to macOS right away.
//!
//! macOS's `xzone_malloc` keeps tens of megabytes of freed small allocations dirty even after
//! `malloc_zone_pressure_relief`. Routing Rust allocations through page-backed slabs lets closed
//! terminals and chats return their physical memory immediately.
//!
//! Threads allocate from separate shards, so busy ones do not queue for the same lock. The last slab
//! of a size stays mapped until [`release`], or a value made and dropped in a loop would ask macOS
//! for a page every time around.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, UnsafeCell};
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};

/// macOS page size on the target architecture.
const PAGE: usize = if cfg!(target_arch = "aarch64") {
    16 * 1024
} else {
    4 * 1024
};
const SMALL_SLAB: usize = 16 * 1024;
const MEDIUM_SLAB: usize = 32 * 1024;
const HEADER: usize = 64;

/// Size classes served from page-backed slabs (16 KB for <= 6 KB, 32 KB for 8 KB).
const SMALL_CLASSES: usize = 17;
const CLASSES: [usize; 18] = [
    16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096, 6144, 8192,
];
const LARGEST: usize = CLASSES[CLASSES.len() - 1];

/// The class for a size, counted in steps of 16 bytes.
static CLASS_OF: [u8; LARGEST / 16 + 1] = {
    let mut table = [0; LARGEST / 16 + 1];
    let (mut step, mut class) = (0, 0);
    while step < table.len() {
        if step * 16 > CLASSES[class] {
            class += 1;
        }
        table[step] = class as u8;
        step += 1;
    }
    table
};

const SHARDS: usize = 8;

#[repr(C, align(64))]
struct Slab {
    prev: *mut Slab,
    next: *mut Slab,
    free: *mut *mut u8,
    bump: u32,
    used: u32,
    capacity: u16,
    class: u8,
    shard: u8,
}

const _: () = assert!(std::mem::size_of::<Slab>() == HEADER);

struct Class {
    lock: UnsafeCell<libc::os_unfair_lock>,
    /// Doubly-linked list of slabs with `used < capacity`.
    partial: UnsafeCell<*mut Slab>,
}

impl Class {
    const fn new() -> Self {
        Self {
            lock: UnsafeCell::new(libc::OS_UNFAIR_LOCK_INIT),
            partial: UnsafeCell::new(null_mut()),
        }
    }

    #[inline]
    fn lock(&self) {
        // SAFETY: `self.lock` is a valid, pinned `os_unfair_lock` initialized to `OS_UNFAIR_LOCK_INIT`.
        unsafe { libc::os_unfair_lock_lock(self.lock.get()) };
    }

    #[inline]
    fn unlock(&self) {
        // SAFETY: called only by the thread currently holding `self.lock`.
        unsafe { libc::os_unfair_lock_unlock(self.lock.get()) };
    }
}

// SAFETY: every mutable field inside `Class` is accessed only while holding `self.lock`.
unsafe impl Sync for Class {}

static HEAP: [[Class; CLASSES.len()]; SHARDS] =
    [const { [const { Class::new() }; CLASSES.len()] }; SHARDS];

/// The shard this thread allocates from. The first thread to ask, the main one, gets its own.
#[inline]
fn shard() -> usize {
    static THREADS: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        // Const and without a destructor, so reading it never allocates.
        static SHARD: Cell<usize> = const { Cell::new(usize::MAX) };
    }
    SHARD.with(|mine| {
        if mine.get() == usize::MAX {
            let turn = THREADS.fetch_add(1, Ordering::Relaxed);
            mine.set(if turn == 0 {
                0
            } else {
                1 + (turn - 1) % (SHARDS - 1)
            });
        }
        mine.get()
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    Slab(usize),
    Direct(usize),
    System,
}

#[inline]
const fn slab_size_of(class: usize) -> usize {
    if class < SMALL_CLASSES {
        SMALL_SLAB
    } else {
        MEDIUM_SLAB
    }
}

#[inline]
fn route(layout: Layout) -> Route {
    let size = layout.size();
    let align = layout.align();
    if size == 0 || align > PAGE {
        return Route::System;
    }
    if align <= HEADER && size <= LARGEST {
        let mut class = usize::from(CLASS_OF[size.div_ceil(16)]);
        // Every class is a multiple of 16, and the largest one of `HEADER`.
        while CLASSES[class] & (align - 1) != 0 {
            class += 1;
        }
        return Route::Slab(class);
    }
    match size.checked_add(PAGE - 1) {
        Some(sum) => Route::Direct(sum & !(PAGE - 1)),
        None => Route::System,
    }
}

/// Maps `bytes` of anonymous zero-filled pages.
unsafe fn map_pages(bytes: usize) -> *mut u8 {
    // SAFETY: requesting anonymous private read/write memory with a null hint is always valid.
    let mapped = unsafe {
        libc::mmap(
            null_mut(),
            bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if mapped == libc::MAP_FAILED {
        null_mut()
    } else {
        mapped.cast()
    }
}

/// Unmaps a previously `mmap`'d region of `bytes`.
unsafe fn unmap_pages(ptr: *mut u8, bytes: usize) {
    // SAFETY: caller guarantees `[ptr, ptr + bytes)` was mapped via `mmap`.
    unsafe {
        libc::munmap(ptr.cast(), bytes);
    }
}

/// Maps a slab aligned to its own size and initializes its header.
unsafe fn map_slab(shard: usize, class: usize) -> *mut Slab {
    let slab_size = slab_size_of(class);
    let raw = if slab_size == PAGE {
        // SAFETY: `PAGE`-sized `mmap` is always `PAGE`-aligned.
        unsafe { map_pages(slab_size) }
    } else {
        let over = slab_size + slab_size - PAGE;
        // SAFETY: over-allocating by `slab_size - PAGE` guarantees an aligned `slab_size` window.
        let mapped = unsafe { map_pages(over) };
        if mapped.is_null() {
            return null_mut();
        }
        let base = mapped as usize;
        let aligned = (base + slab_size - 1) & !(slab_size - 1);
        let prefix = aligned - base;
        if prefix > 0 {
            // SAFETY: `[mapped, aligned)` is a page-aligned prefix of the mapping just created.
            unsafe { unmap_pages(mapped, prefix) };
        }
        let suffix = (base + over) - (aligned + slab_size);
        if suffix > 0 {
            // SAFETY: `[aligned + slab_size, base + over)` is a page-aligned suffix of the mapping.
            unsafe { unmap_pages((aligned + slab_size) as *mut u8, suffix) };
        }
        aligned as *mut u8
    };
    if raw.is_null() {
        return null_mut();
    }
    let slot = CLASSES[class];
    let capacity = ((slab_size - HEADER) / slot) as u16;
    let slab = raw.cast::<Slab>();
    // SAFETY: `slab` is 64-byte aligned (at least `PAGE`) and owns the first `HEADER` bytes.
    unsafe {
        slab.write(Slab {
            prev: null_mut(),
            next: null_mut(),
            free: null_mut(),
            bump: HEADER as u32,
            used: 0,
            capacity,
            class: class as u8,
            shard: shard as u8,
        });
    }
    slab
}

unsafe fn push_partial(head: &mut *mut Slab, slab: *mut Slab) {
    let old = *head;
    // SAFETY: caller holds the class lock; `slab` and `old` (if non-null) are valid slabs.
    unsafe {
        (*slab).prev = null_mut();
        (*slab).next = old;
        if !old.is_null() {
            (*old).prev = slab;
        }
    }
    *head = slab;
}

unsafe fn unlink_partial(head: &mut *mut Slab, slab: *mut Slab) {
    // SAFETY: caller holds the class lock and `slab` is currently linked in `*head`.
    unsafe {
        let prev = (*slab).prev;
        let next = (*slab).next;
        if !prev.is_null() {
            (*prev).next = next;
        } else {
            *head = next;
        }
        if !next.is_null() {
            (*next).prev = prev;
        }
        (*slab).prev = null_mut();
        (*slab).next = null_mut();
    }
}

fn alloc_from_class(class_idx: usize) -> *mut u8 {
    let shard = shard();
    let class = &HEAP[shard][class_idx];
    let slot_size = CLASSES[class_idx];
    class.lock();
    // SAFETY: class lock is held for all accesses to `partial`.
    let mut slab = unsafe { *class.partial.get() };
    if slab.is_null() {
        class.unlock();
        // SAFETY: maps a fresh aligned slab outside the lock.
        slab = unsafe { map_slab(shard, class_idx) };
        if slab.is_null() {
            return null_mut();
        }
        class.lock();
        // SAFETY: class lock is held; `slab` is newly mapped and not in any list.
        unsafe { push_partial(&mut *class.partial.get(), slab) };
    }
    // SAFETY: `slab` is on `partial`, so it has at least one free slot (`used < capacity`).
    let ptr = unsafe {
        let s = &mut *slab;
        let out = if !s.free.is_null() {
            let p = s.free;
            s.free = (*p).cast();
            p.cast::<u8>()
        } else {
            let p = slab.cast::<u8>().add(s.bump as usize);
            s.bump += slot_size as u32;
            p
        };
        s.used += 1;
        if s.used == u32::from(s.capacity) {
            unlink_partial(&mut *class.partial.get(), slab);
        }
        out
    };
    class.unlock();
    ptr
}

unsafe fn dealloc_to_class(ptr: *mut u8, class_idx: usize) {
    let slab_size = slab_size_of(class_idx);
    let slab = ((ptr as usize) & !(slab_size - 1)) as *mut Slab;
    // SAFETY: caller guarantees `ptr` came from `alloc_from_class(class_idx)`, so its aligned base is
    // a live `Slab`; `shard` is written once, before the slab is shared.
    let class = &HEAP[usize::from(unsafe { (*slab).shard })][class_idx];
    let mut to_unmap: *mut Slab = null_mut();
    class.lock();
    // SAFETY: the slab is owned by `class`, and we hold `class.lock`.
    unsafe {
        let s = &mut *slab;
        let node = ptr.cast::<*mut u8>();
        *node = s.free.cast();
        s.free = node;
        let head = &mut *class.partial.get();
        if s.used == u32::from(s.capacity) {
            push_partial(head, slab);
        }
        s.used -= 1;
        let only = *head == slab && s.next.is_null();
        if s.used == 0 && !only {
            unlink_partial(head, slab);
            to_unmap = slab;
        }
    }
    class.unlock();
    if !to_unmap.is_null() {
        // SAFETY: `to_unmap` has `used == 0`, is unlinked from every list, and spans `slab_size`.
        unsafe { unmap_pages(to_unmap.cast(), slab_size) };
    }
}

/// Unmaps the empty slabs kept for the next allocation of their size.
fn unmap_spares() {
    for class in HEAP.iter().flatten() {
        let mut spares: *mut Slab = null_mut();
        class.lock();
        // SAFETY: we hold `class.lock`, so every slab on `partial` is live and ours to unlink.
        unsafe {
            let head = &mut *class.partial.get();
            let mut slab = *head;
            while !slab.is_null() {
                let next = (*slab).next;
                if (*slab).used == 0 {
                    unlink_partial(head, slab);
                    (*slab).next = spares;
                    spares = slab;
                }
                slab = next;
            }
        }
        class.unlock();
        while !spares.is_null() {
            // SAFETY: nothing is allocated from it and no list has it, so only we can reach it.
            unsafe {
                let next = (*spares).next;
                unmap_pages(spares.cast(), slab_size_of(usize::from((*spares).class)));
                spares = next;
            }
        }
    }
}

/// Global allocator for Rust code: page-backed slabs that unmap emptied memory.
pub struct Heap;

// SAFETY: `alloc`, `dealloc`, `alloc_zeroed`, and `realloc` uphold `GlobalAlloc`'s alignment,
// size, and lifetime contracts; `route(layout)` is a pure function of `layout`.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match route(layout) {
            Route::Slab(idx) => alloc_from_class(idx),
            // SAFETY: `bytes` is non-zero and page-aligned.
            Route::Direct(bytes) => unsafe { map_pages(bytes) },
            // SAFETY: delegates directly to `System` with the same `layout`.
            Route::System => unsafe { System.alloc(layout) },
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        match route(layout) {
            Route::Slab(idx) => {
                let p = alloc_from_class(idx);
                if !p.is_null() {
                    // SAFETY: `p` points to at least `layout.size()` writable bytes.
                    unsafe { ptr::write_bytes(p, 0, layout.size()) };
                }
                p
            }
            // SAFETY: `MAP_ANON` mappings are already zero-filled by the kernel.
            Route::Direct(bytes) => unsafe { map_pages(bytes) },
            // SAFETY: delegates directly to `System` with the same `layout`.
            Route::System => unsafe { System.alloc_zeroed(layout) },
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        match route(layout) {
            // SAFETY: `ptr` was allocated with the same `layout`, hence the same slab class.
            Route::Slab(idx) => unsafe { dealloc_to_class(ptr, idx) },
            // SAFETY: `ptr` was mapped with `map_pages(bytes)`.
            Route::Direct(bytes) => unsafe { unmap_pages(ptr, bytes) },
            // SAFETY: `ptr` was allocated by `System` with `layout`.
            Route::System => unsafe { System.dealloc(ptr, layout) },
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
            return null_mut();
        };
        let old_route = route(layout);
        let new_route = route(new_layout);
        if old_route == new_route {
            return match old_route {
                Route::Slab(_) | Route::Direct(_) => ptr,
                // SAFETY: both old and new layouts route to `System`.
                Route::System => unsafe { System.realloc(ptr, layout, new_size) },
            };
        }
        // SAFETY: `new_layout` is a valid non-zero layout (or handled cleanly if zero).
        let fresh = unsafe { self.alloc(new_layout) };
        if !fresh.is_null() {
            let copy = layout.size().min(new_size);
            // SAFETY: `ptr` and `fresh` do not overlap and are valid for `copy` bytes.
            unsafe {
                ptr::copy_nonoverlapping(ptr, fresh, copy);
                self.dealloc(ptr, layout);
            }
        }
        fresh
    }
}

/// Bytes, or zero when macOS does not say.
pub fn footprint() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: the buffer is as large as this flavor asks for, and zero is a valid value of it.
    unsafe {
        let read = libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            usage.as_mut_ptr().cast(),
        );
        if read == 0 {
            usage.assume_init().ri_phys_footprint
        } else {
            0
        }
    }
}

/// Hands unused heap pages back to macOS after large views or buffers close.
pub fn release() {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut libc::c_void, goal: libc::size_t)
            -> libc::size_t;
    }
    unmap_spares();
    // SAFETY: a null zone asks libmalloc to relieve every zone; goal 0 releases all unused pages.
    unsafe {
        malloc_zone_pressure_relief(null_mut(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static MEASURE_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn grows_with_what_is_kept() {
        let _guard = MEASURE_LOCK.lock().unwrap();
        let before = footprint();
        let kept = vec![1_u8; 32 << 20];
        assert!(footprint() >= before + (24 << 20));
        assert_eq!(kept[kept.len() - 1], 1);
        drop(kept);
        release();
    }

    #[test]
    fn heap_alloc_realloc_zeroed_and_alignments() {
        let heap = Heap;
        let sizes = [
            1, 8, 16, 24, 32, 48, 63, 64, 96, 128, 255, 512, 1024, 1500, 2400, 4096, 8192, 12288,
            12289, 16384, 32768, 100_000,
        ];
        let aligns = [1, 2, 4, 8, 16, 32, 64, 128, 4096, 16384, 32768];
        for &align in &aligns {
            for &size in &sizes {
                let layout = Layout::from_size_align(size, align).unwrap();
                // SAFETY: valid non-zero layout; pointer is checked and freed with same layout.
                unsafe {
                    let p = heap.alloc_zeroed(layout);
                    assert!(!p.is_null());
                    assert_eq!((p as usize) % align, 0);
                    let slice = std::slice::from_raw_parts_mut(p, size);
                    assert!(slice.iter().all(|&b| b == 0));
                    slice.fill(0x5A);

                    let bigger = size + 500;
                    let grown = heap.realloc(p, layout, bigger);
                    assert!(!grown.is_null());
                    assert_eq!((grown as usize) % align, 0);
                    assert!(std::slice::from_raw_parts(grown, size)
                        .iter()
                        .all(|&b| b == 0x5A));
                    let new_layout = Layout::from_size_align(bigger, align).unwrap();
                    heap.dealloc(grown, new_layout);
                }
            }
        }
        release();
    }

    #[test]
    fn heap_reclaims_terminal_row_burst() {
        let _guard = MEASURE_LOCK.lock().unwrap();
        // Simulates 5,000 terminal rows (~2.4 KB each = ~12 MB) across many slabs, then closes them.
        let heap = Heap;
        let layout = Layout::from_size_align(2400, 8).unwrap();
        let before = footprint();
        let mut ptrs = Vec::with_capacity(6000);
        // SAFETY: every allocated pointer is initialized and freed with the same `layout`.
        unsafe {
            for i in 0..6000_usize {
                let p = heap.alloc(layout);
                assert!(!p.is_null());
                ptr::write_bytes(p, (i & 0xFF) as u8, 2400);
                ptrs.push(p);
            }
            let peak = footprint();
            assert!(
                peak >= before + (12 << 20),
                "expected peak >= before + 12MB, got before={before} peak={peak}"
            );
            for p in ptrs.drain(..) {
                heap.dealloc(p, layout);
            }
        }
        release();
        let after = footprint();
        assert!(
            after <= before + (4 << 20),
            "expected footprint to return near baseline: before={before} after={after}"
        );
    }

    #[test]
    fn classes_fit_and_align() {
        for size in 1..=LARGEST {
            for align in [1, 8, 16, 32, 64] {
                let Route::Slab(class) = route(Layout::from_size_align(size, align).unwrap())
                else {
                    panic!("{size} bytes aligned to {align} should come from a slab");
                };
                assert!(CLASSES[class] >= size && CLASSES[class].is_multiple_of(align));
                let tighter = CLASSES[..class]
                    .iter()
                    .any(|it| *it >= size && it % align == 0);
                assert!(
                    !tighter,
                    "{size} bytes aligned to {align} waste space in {class}"
                );
            }
        }
    }

    #[test]
    fn heap_survives_frees_from_other_threads() {
        // Values are made on one thread and dropped on another, as every backend answer is.
        let _guard = MEASURE_LOCK.lock().unwrap();
        let (give, take) = std::sync::mpsc::sync_channel::<(usize, Layout, u8)>(256);
        std::thread::scope(|all| {
            for made in 0..4_u8 {
                let give = give.clone();
                all.spawn(move || {
                    for i in 0..4000_usize {
                        let layout = Layout::from_size_align(1 + (i * 37) % 9000, 8).unwrap();
                        // SAFETY: written within bounds; the receiver frees it with this layout.
                        let p = unsafe {
                            let p = Heap.alloc(layout);
                            ptr::write_bytes(p, made + 1, layout.size());
                            p
                        };
                        give.send((p as usize, layout, made + 1)).unwrap();
                        if i % 500 == 0 {
                            unmap_spares();
                        }
                    }
                });
            }
            drop(give);
            all.spawn(move || {
                for (p, layout, made) in take {
                    let p = p as *mut u8;
                    // SAFETY: the sender allocated it with this layout and has let go of it.
                    unsafe {
                        let bytes = std::slice::from_raw_parts(p, layout.size());
                        assert!(bytes.iter().all(|it| *it == made));
                        Heap.dealloc(p, layout);
                    }
                }
            });
        });
    }

    #[test]
    fn heap_handles_concurrent_threads() {
        let _guard = MEASURE_LOCK.lock().unwrap();
        let mut handles = Vec::new();
        for t in 0..8_usize {
            handles.push(std::thread::spawn(move || {
                let heap = Heap;
                let mut live = Vec::new();
                for i in 0..500_usize {
                    let size = 16 + ((i * 73 + t * 19) % 20_000);
                    let layout = Layout::from_size_align(size, 8).unwrap();
                    // SAFETY: pointer is written within bounds and freed below with the same layout.
                    unsafe {
                        let p = heap.alloc(layout);
                        assert!(!p.is_null());
                        ptr::write_bytes(p, (t as u8).wrapping_add(1), size);
                        live.push((p, layout));
                    }
                    if live.len() > 64 {
                        let (p, l) = live.swap_remove(i % live.len());
                        // SAFETY: `(p, l)` came from `heap.alloc(l)`.
                        unsafe { heap.dealloc(p, l) };
                    }
                }
                for (p, l) in live {
                    // SAFETY: `(p, l)` came from `heap.alloc(l)`.
                    unsafe { heap.dealloc(p, l) };
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        release();
    }
}
