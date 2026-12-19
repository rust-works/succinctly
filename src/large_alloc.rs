//! On macOS, a block of [`LARGE`] bytes or more gets pages of its own, and a few freed ones are kept
//! for reuse (#8061).
//!
//! `range(100) | [range(1e6)] | length` peaked at 1,964 MB on an M4 Pro, where jq 1.7.1 stays near
//! 50 MB. Nothing held the arrays: mid-run, `heap` counted 34 MB of live allocations while `vmmap`
//! showed 1.9 GB resident in 64 `MALLOC_LARGE (empty)` regions of about 32 MB. macOS's allocator
//! keeps freed large blocks in a cache, resident, and a `Vec` growing by `realloc` leaves one there
//! at every doubling that it does not hand out again. Linux's glibc unmaps a freed large block and
//! stays flat.
//!
//! [`LargeAlloc`] is the binary's global allocator on macOS (`src/main.rs`; the library installs
//! none). A block below [`LARGE`] is `System`'s, cache and all (but for the growth into a mapping
//! below), and its path through the allocator is one out-of-line call: a compare and a tail call to
//! `malloc`/`free`/`realloc`, with no stack frame (a frame set up for the rare paths cost every
//! small allocation 6.6% more instructions on a fold that allocates constantly). A block of
//! [`LARGE`] or more is a mapping of its own (`mmap`),
//! and a freed one goes into the cache (`State::cache`): at most [`CACHE_SLOTS`] regions and
//! [`CACHE_BYTES`] in all, the least recently freed unmapped first. A large allocation takes the
//! smallest cached region that holds it, so a run that builds and drops a large array once per
//! output reuses one warm region instead of faulting fresh pages in each time (where macOS's cache
//! kept up to 64 regions).
//!
//! A region is longer than its block's pages in three cases: a block below [`LARGE`] that a shrink
//! left in place; a `System` block of [`KEPT_BELOW`] or more that grew to [`GROWS_INTO`] or more and
//! moved into a region of at least [`LARGE`] bytes ([`grow_into_mapping`]), so that the block it
//! leaves in macOS's cache is at most [`GROWS_INTO`] and its growth past [`LARGE`] starts in place;
//! and such a block that then grew in place without reaching its region's end. Its length is kept
//! in `State::lengths`; a region not listed there is exactly its block's pages. A cached region
//! taken for a smaller fresh block gives the part the block does not use back to the system; one
//! taken by [`grow_into_mapping`] is kept whole and warm, for the block to grow into. So the memory
//! this allocator holds that no block uses is the cache, at most [`CACHE_BYTES`], and the tails of
//! grown blocks that stopped short of their region's end: at most [`LENGTH_SLOTS`] such blocks of
//! at least [`GROWS_INTO`], each in a region of at most [`CACHE_BYTES`], so 32 × 60 MiB =
//! 1,920 MiB in the worst case (as before #8061's review, when every reused region kept its tail).
//! A shrink's tail is not among them: its pages are given back.
//!
//! A `realloc` of a mapped block stays in place when the region holds the new size, or when the
//! pages right after it can be mapped (an address hint, never `MAP_FIXED`); otherwise its pages move
//! to a new block with `mach_vm_remap` (no copy, never resident twice; the old range is unmapped,
//! and the moved pages are faulted back into the page table so that the process's footprint counts
//! them, [`move_pages`]), or, if the kernel declines, are copied. A shrink stays where it is and
//! gives the region past its new end back to the system: a block that stays at [`LARGE`] or more
//! unmaps it; one cut back to [`KEPT_BELOW`] or more maps fresh pages over it (`MAP_FIXED`), keeping
//! the range reserved for the block's listing; one cut back further is copied to `System` and its
//! region unmapped. A failed allocation answers null and leaves the old block as it was.
//!
//! Which allocator owns a block follows from its layout's size, and `GlobalAlloc` passes `dealloc`
//! and `realloc` the layout the block was allocated (or last reallocated) with, so a mapped block is
//! always returned here and a `System` block always to `System`. Nothing here allocates: the cache
//! and the table are fixed arrays behind a spin lock, and `munmap` runs after the lock is released.
//!
//! `SUCCINCTLY_DEBUG_PLAIN_REALLOC` set to any non-empty value but `0` makes every block `System`'s,
//! as before #8061, for an A/B within one binary. It is read with `getenv` (which allocates nothing)
//! the first time a block of [`KEPT_BELOW`] or more is freed or resized, or one of [`LARGE`] or more
//! is allocated (an allocation below [`LARGE`] goes straight to `malloc`), and that answer holds for
//! the rest of the process.

#![allow(unsafe_code)] // a `GlobalAlloc`: `mmap`/`munmap`, `System`, and copies between live blocks

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

/// The size from which a block is mapped: 8 MiB.
///
/// Below it a block is `System`'s, whose own cache is what makes repeated mid-size allocations
/// cheap: at 1 MiB, an array that grows past the threshold is copied into its mapping, which cost
/// 6-8% on allocation-heavy folds (#8061's third round). A growing block crosses into a mapping a
/// step earlier ([`GROWS_INTO`]), so the `System` block it leaves in macOS's cache is at most 4 MiB:
/// crossing at 8 MiB left a 4-8 MiB one, +4-10% peak RSS on single-shot programs (#8061's fourth
/// round); see `docs/optimizations/cache-memory.md`.
pub const LARGE: usize = 8 << 20;

/// The most freed regions kept for reuse.
pub const CACHE_SLOTS: usize = 4;

/// The most bytes kept in freed regions; a region longer than this is never kept.
pub const CACHE_BYTES: usize = 64 << 20;

/// The most live blocks whose region is longer than their pages (a shrink left in place, a growth
/// into a mapping): see the module comment.
const LENGTH_SLOTS: usize = 32;

/// 0: not decided yet; 1: large blocks are mapped; 2: `SUCCINCTLY_DEBUG_PLAIN_REALLOC` asked for
/// `System` everywhere.
static MODE: AtomicU8 = AtomicU8::new(0);

/// The page size, read once (`sysconf` allocates nothing).
static PAGE: AtomicUsize = AtomicUsize::new(0);

/// Whether a `SUCCINCTLY_DEBUG_PLAIN_REALLOC` value asks for `System` everywhere: any non-empty
/// value but `0`.
fn plain_requested(value: Option<&[u8]>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != b"0")
}

/// Whether blocks of [`LARGE`] or more are mapped in this process; decided once.
fn maps_large() -> bool {
    match MODE.load(Ordering::Relaxed) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    // SAFETY: `getenv` reads the environment block and allocates nothing; the name is a C string.
    let raw = unsafe { libc::getenv(c"SUCCINCTLY_DEBUG_PLAIN_REALLOC".as_ptr()) };
    let value = if raw.is_null() {
        None
    } else {
        // SAFETY: a non-null `getenv` answer is a NUL-terminated string.
        Some(unsafe { std::ffi::CStr::from_ptr(raw) }.to_bytes())
    };
    let mode = if plain_requested(value) { 2 } else { 1 };
    // The first decision wins, so every thread sees the same one for the life of the process.
    match MODE.compare_exchange(0, mode, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => mode == 1,
        Err(decided) => decided == 1,
    }
}

fn page() -> usize {
    match PAGE.load(Ordering::Relaxed) {
        0 => {
            // SAFETY: `sysconf` takes no pointers.
            let size =
                usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096);
            PAGE.store(size, Ordering::Relaxed);
            size
        }
        size => size,
    }
}

/// `size` rounded up to whole pages; `None` past `usize`.
fn mapped_len(size: usize) -> Option<usize> {
    let page = page();
    size.checked_add(page - 1).map(|n| n & !(page - 1))
}

/// Whether a block of `size` bytes is a mapped one.
fn is_mapped(size: usize) -> bool {
    size >= LARGE && maps_large()
}

/// The smallest a mapped block can be: one that shrinks below [`LARGE`] stays mapped down to this
/// size (hysteresis), so a block cut back (a `shrink_to_fit`) is not copied out to `System`; and a
/// `System` block this large that grows to [`GROWS_INTO`] or more takes a mapping
/// ([`grow_into_mapping`]).
const KEPT_BELOW: usize = LARGE / 4;

/// Whether the live block at `ptr` of `size` bytes is a mapped one: every block of [`LARGE`] or
/// more, and a block between [`KEPT_BELOW`] and [`LARGE`] that [`Lengths`](State::lengths) lists (a
/// mapped block that shrank; no `System` block is ever listed, and two live blocks never share an
/// address).
fn owns_mapped(ptr: *mut u8, size: usize) -> bool {
    if size >= LARGE {
        return maps_large();
    }
    if size < KEPT_BELOW || !maps_large() {
        return false;
    }
    locked(|s| s.lengths.iter().any(|&(at, _)| at == ptr as usize))
}

/// The state behind [`LOCK`]: freed regions kept for reuse, and the lengths of live regions longer
/// than their block. Plain fields, touched only while the lock is held.
struct State {
    /// `(address, length, age)`; an address of 0 is an empty slot.
    cache: [(usize, usize, u64); CACHE_SLOTS],
    cached_bytes: usize,
    clock: u64,
    /// `(address, region length)` of live blocks whose region is longer than their pages.
    lengths: [(usize, usize); LENGTH_SLOTS],
}

static LOCK: AtomicBool = AtomicBool::new(false);
static mut STATE: State = State {
    cache: [(0, 0, 0); CACHE_SLOTS],
    cached_bytes: 0,
    clock: 0,
    lengths: [(0, 0); LENGTH_SLOTS],
};

/// Runs `f` on the state with the lock held.
fn locked<R>(f: impl FnOnce(&mut State) -> R) -> R {
    while LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        std::hint::spin_loop();
    }
    // SAFETY: the lock gives this thread the only access to `STATE` until it is released below.
    let r = f(unsafe { &mut *std::ptr::addr_of_mut!(STATE) });
    LOCK.store(false, Ordering::Release);
    r
}

/// The length of the region holding the mapped block at `ptr` of `size` bytes.
fn region_len(ptr: usize, size: usize) -> usize {
    let pages = mapped_len(size).expect("a mapped block's length fit when it was mapped");
    locked(|s| {
        s.lengths
            .iter()
            .find(|&&(at, _)| at == ptr)
            .map_or(pages, |&(_, len)| len)
    })
}

/// Records that the live block at `ptr` sits in a region of `len` bytes (forgets it when `len` is
/// just its own pages). `false` when the table is full, and the caller must make the region exact.
fn set_region_len(ptr: usize, len: usize, pages: usize) -> bool {
    locked(|s| {
        let at = s.lengths.iter().position(|&(a, _)| a == ptr);
        if len == pages {
            if let Some(i) = at {
                s.lengths[i] = (0, 0);
            }
            return true;
        }
        match at.or_else(|| s.lengths.iter().position(|&(a, _)| a == 0)) {
            Some(i) => {
                s.lengths[i] = (ptr, len);
                true
            }
            None => false,
        }
    })
}

/// Unmaps `len` bytes at `ptr`.
fn unmap_raw(ptr: usize, len: usize) {
    if len > 0 {
        // SAFETY: the callers pass whole pages of a region that nothing uses any more.
        unsafe { libc::munmap(ptr as *mut libc::c_void, len) };
    }
}

/// Gives the pages of `[at, at + len)`, whole pages of a mapping this allocator owns, back to the
/// system, leaving the range mapped (fresh zero pages, faulted in when next touched).
fn release(at: usize, len: usize) {
    // SAFETY: `MAP_FIXED` over whole pages of a region this allocator owns that no live block
    // uses; the range stays mapped, so the region's length is unchanged.
    let got = unsafe {
        libc::mmap(
            at as *mut libc::c_void,
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED,
            -1,
            0,
        )
    };
    if got == libc::MAP_FAILED {
        // The range may no longer be mapped, and the region's length says it is.
        std::process::abort();
    }
}

/// Maps `len` fresh, zeroed bytes; at `hint` when that range is free (never replacing a mapping).
fn map_raw(len: usize, hint: usize) -> Option<usize> {
    // SAFETY: an anonymous private mapping; without `MAP_FIXED` a hint is only a hint.
    let got = unsafe {
        libc::mmap(
            hint as *mut libc::c_void,
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    (got != libc::MAP_FAILED).then_some(got as usize)
}

/// Takes the smallest cached region of at least `len` bytes, if any: `(address, length)`.
fn cache_take(len: usize) -> Option<(usize, usize)> {
    locked(|s| {
        let best = (0..CACHE_SLOTS)
            .filter(|&i| s.cache[i].0 != 0 && s.cache[i].1 >= len)
            // The smallest that holds it, and of equal ones the most recently freed (the warmest).
            .min_by_key(|&i| (s.cache[i].1, std::cmp::Reverse(s.cache[i].2)))?;
        let (at, region, _) = s.cache[best];
        s.cache[best] = (0, 0, 0);
        s.cached_bytes -= region;
        Some((at, region))
    })
}

/// Keeps the freed region `(ptr, len)` for reuse, unmapping the least recently freed regions that
/// no longer fit (or this one, when it is longer than the whole cache).
fn cache_put(ptr: usize, len: usize) {
    if len > CACHE_BYTES {
        return unmap_raw(ptr, len);
    }
    let mut evicted = [(0usize, 0usize); CACHE_SLOTS];
    locked(|s| {
        let mut n = 0;
        loop {
            let free_slot = s.cache.iter().position(|&(a, _, _)| a == 0);
            if free_slot.is_some() && s.cached_bytes + len <= CACHE_BYTES {
                break;
            }
            let oldest = (0..CACHE_SLOTS)
                .filter(|&i| s.cache[i].0 != 0)
                .min_by_key(|&i| s.cache[i].2)
                .expect("a full cache, or one over its bytes, holds a region");
            let (at, region, _) = s.cache[oldest];
            s.cache[oldest] = (0, 0, 0);
            s.cached_bytes -= region;
            evicted[n] = (at, region);
            n += 1;
        }
        let slot = s
            .cache
            .iter()
            .position(|&(a, _, _)| a == 0)
            .expect("a slot was freed");
        s.clock += 1;
        s.cache[slot] = (ptr, len, s.clock);
        s.cached_bytes += len;
    });
    for (at, region) in evicted {
        unmap_raw(at, region);
    }
}

/// A mapped block for `layout`: a cached region that holds it, or a fresh mapping. `zeroed` takes
/// only a fresh mapping (anonymous pages are zero; a cached region is not). `grows` keeps a longer
/// cached region whole for a block about to grow into it ([`grow_into_mapping`]); otherwise the
/// part the block does not use goes back to the system. Null on failure.
fn map(layout: Layout, zeroed: bool, grows: bool) -> *mut u8 {
    let page = page();
    let Some(len) = mapped_len(layout.size()) else {
        return std::ptr::null_mut();
    };
    if layout.align() <= page && !zeroed {
        if let Some((at, region)) = cache_take(len) {
            if region > len && !(grows && set_region_len(at, region, len)) {
                // The block keeps the region's head, warm, and the tail goes back to the system:
                // kept, its pages (dirty from the region's last block) stayed resident outside the
                // cache's bound, so 16 rounds of a 64 MiB block freed and a 9 MiB one kept held
                // 1,024 MiB more for 144 MiB live (#8061's review). A block about to grow keeps
                // it, warm, to grow into: given back, `range(10) | [range(1e6)] | length` faulted
                // its 32 MiB arrays in afresh each time (+17% cycles).
                unmap_raw(at + len, region - len);
            }
            return at as *mut u8;
        }
    }
    // A mapping is page-aligned; a larger alignment maps `align` bytes more and trims both ends.
    let extra = if layout.align() > page {
        layout.align()
    } else {
        0
    };
    let Some(total) = len.checked_add(extra) else {
        return std::ptr::null_mut();
    };
    let Some(base) = map_raw(total, 0) else {
        return std::ptr::null_mut();
    };
    if extra == 0 {
        return base as *mut u8;
    }
    let start = (base + layout.align() - 1) & !(layout.align() - 1);
    // Both ends are whole pages: `align` is a power of two above the page size.
    unmap_raw(base, start - base);
    unmap_raw(start + len, extra - (start - base));
    start as *mut u8
}

/// Returns the mapped block at `ptr` of `size` bytes: its region goes to the cache.
fn unmap(ptr: *mut u8, size: usize) {
    let region = region_len(ptr as usize, size);
    let pages = mapped_len(size).expect("a mapped block's length fit when it was mapped");
    set_region_len(ptr as usize, pages, pages);
    cache_put(ptr as usize, region);
}

/// Unmaps the mapped block at `ptr` of `size` bytes without caching its region: its pages were
/// moved elsewhere by [`move_pages`], so the region must not be handed out again, or its contents
/// were copied to a `System` block by a shrink.
fn discard(ptr: *mut u8, size: usize) {
    let region = region_len(ptr as usize, size);
    let pages = mapped_len(size).expect("a mapped block's length fit when it was mapped");
    set_region_len(ptr as usize, pages, pages);
    unmap_raw(ptr as usize, region);
}

#[allow(non_camel_case_types)]
type kern_return_t = libc::c_int;

extern "C" {
    /// The task's own port (`<mach/mach_init.h>`'s `mach_task_self()` reads this variable).
    static mach_task_self_: libc::mach_port_t;

    /// `mach_vm_remap` (`<mach/mach_vm.h>`): maps `size` bytes of `src_address` at
    /// `*target_address`; with `copy` false the two ranges share the pages.
    fn mach_vm_remap(
        target_task: libc::mach_port_t,
        target_address: *mut u64,
        size: u64,
        mask: u64,
        flags: libc::c_int,
        src_task: libc::mach_port_t,
        src_address: u64,
        copy: libc::c_int,
        cur_protection: *mut libc::c_int,
        max_protection: *mut libc::c_int,
        inheritance: libc::c_uint,
    ) -> kern_return_t;
}

/// Moves the first `len` bytes (whole pages) of the mapping at `src` over the start of the mapping
/// at `dst`, by remapping the pages rather than copying them, as `realloc` does for a large block:
/// no page is copied or zero-filled, and the pages are never resident twice; they are then faulted
/// back into the page table (`MADV_WILLNEED`, soft faults) so that the footprint counts them.
/// `false` when the kernel declines, and the caller copies instead. On success the source range
/// shares the pages and must be unmapped, never reused ([`discard`]).
fn move_pages(src: *mut u8, len: usize, dst: *mut u8) -> bool {
    let mut target = dst as u64;
    let (mut cur, mut max) = (0, 0);
    // `<mach/vm_statistics.h>`: place at `*target` exactly, replacing what is mapped there.
    const VM_FLAGS_FIXED: libc::c_int = 0x0000;
    const VM_FLAGS_OVERWRITE: libc::c_int = 0x4000;
    // SAFETY: a variable libSystem sets before `main` and never changes.
    let task = unsafe { mach_task_self_ };
    // SAFETY: both ranges are whole pages of mappings this allocator owns; the target is replaced
    // (`VM_FLAGS_OVERWRITE`) only within the block it just allocated.
    let kr = unsafe {
        mach_vm_remap(
            task,
            &raw mut target,
            len as u64,
            0,
            VM_FLAGS_FIXED | VM_FLAGS_OVERWRITE,
            task,
            src as u64,
            0,
            &raw mut cur,
            &raw mut max,
            1, // VM_INHERIT_COPY, the default for an anonymous mapping
        )
    };
    if kr == 0 && target == dst as u64 {
        // The moved pages are resident but in no page table until something touches them, so the
        // process's footprint and resident size, the figures the call machine's memory limit reads
        // (#8064), leave them out: a run that grew 44 arrays this way read 216 MB while holding
        // about 570 MB, and finished past a 256 MiB limit unrefused. `MADV_WILLNEED` enters them
        // again (soft faults, no zeroing or copying), so they are counted from here on.
        // SAFETY: advice on whole pages of the block just filled; it changes no contents.
        unsafe { libc::madvise(dst.cast(), len, libc::MADV_WILLNEED) };
        #[cfg(test)]
        tests::MOVES.fetch_add(1, Ordering::Relaxed);
        return true;
    }
    // Whatever a failed remap did to the target, it is the caller's own new block: map fresh pages
    // over it so the copy the caller falls back to lands in memory that is there.
    // SAFETY: `MAP_FIXED` over `[dst, dst + len)`, a range of the block this allocator just made
    // for the caller and that nothing else uses.
    let again = unsafe {
        libc::mmap(
            dst.cast(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED,
            -1,
            0,
        )
    };
    if again == libc::MAP_FAILED {
        // The target cannot be made usable; there is no safe way to answer.
        std::process::abort();
    }
    false
}

/// Resizes the mapped block at `ptr` from `old` to `new` bytes where it is: within its region, or
/// by mapping the pages right after the region when that range is free. `false`, with nothing
/// changed, when it cannot.
fn resize_in_place(ptr: *mut u8, old: usize, new: usize) -> bool {
    let at = ptr as usize;
    let (Some(_), Some(new_len)) = (mapped_len(old), mapped_len(new)) else {
        return false;
    };
    let region = region_len(at, old);
    if new_len <= region {
        let shrinks = mapped_len(old).is_some_and(|old_len| new_len < old_len);
        if shrinks || !set_region_len(at, region, new_len) {
            // A shrink gives the region past its new end back to the system (a block of `LARGE` or
            // more needs no listing, so its region becomes exactly its pages); so does a growth
            // within the region when there is no room to remember the longer region.
            unmap_raw(at + new_len, region - new_len);
            set_region_len(at, new_len, new_len);
        }
        return true;
    }
    let Some(got) = map_raw(new_len - region, at + region) else {
        return false;
    };
    if got == at + region {
        set_region_len(at, new_len, new_len);
        return true;
    }
    unmap_raw(got, new_len - region);
    false
}

/// The binary's allocator on macOS: `System`, except that a block of [`LARGE`] bytes or more is a
/// mapping of its own, reused through a small cache (see the module comment).
pub struct LargeAlloc;

// SAFETY: a block is mapped exactly when its layout's size is at least `LARGE` and `maps_large` (a
// per-process constant once decided) is on, and the layout `dealloc`/`realloc` get is the one the
// block was allocated or last reallocated with, so every block returns to the allocator that made
// it. A mapped block is page-aligned (or aligned to `layout.align()` above a page, never from the
// cache), at least its size long, and its region's length is tracked until it is unmapped or cached.
// `alloc_zeroed` takes only fresh, zero-filled mappings. `realloc` copies the smaller of the two
// sizes between two live, distinct blocks and frees the old one only once the new one exists.
unsafe impl GlobalAlloc for LargeAlloc {
    // Each method's common case is a compare or two and a tail call to the C allocator, exactly
    // what `System` compiles to for an alignment `malloc` already gives, with no stack frame: the
    // methods run for every allocation the program makes, and a frame set up for the rare paths
    // cost every small call (the neutral fold was 9% slower on an M4 Pro with it, #8061). The rare
    // paths (a large block, a larger alignment) are out of line.
    //
    // The methods themselves are never inlined, so every allocation site calls one of them as it
    // called `malloc`/`free` before. Inlined, their size checks went into some 16,000 drop sites
    // (+454 KB of text), and fat LTO laid the binary out so that unchanged hot code ran slower on
    // Apple cores: `to_entries` on a 10 MB object was 14.3% slower on an M4 Pro (7% more cycles
    // on an M5 Max) at the same instruction count, its hottest function (`JsonCursor::
    // text_position`) byte-identical and only at another address. No allocator work caused it: a
    // pass-through allocator to `System` measured as main, and so did this one out of line (+0.5%,
    // within noise). Inlining only some of the methods kept it (+7-11%). What that leaves: an
    // extra call per allocation, about +1% on a fold of 1 MB arrays and +0.8% on a startup.

    #[inline(never)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() < LARGE && fits_malloc(layout.align(), layout.size()) {
            // SAFETY: a non-zero size (the caller's contract), and an alignment `malloc` gives.
            return unsafe { libc::malloc(layout.size()) }.cast();
        }
        // SAFETY: the caller's contract for `alloc`.
        unsafe { alloc_slow(layout, false) }
    }

    #[inline(never)]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if layout.size() < LARGE && fits_malloc(layout.align(), layout.size()) {
            // SAFETY: as `alloc`.
            return unsafe { libc::calloc(layout.size(), 1) }.cast();
        }
        // SAFETY: the caller's contract for `alloc_zeroed`.
        unsafe { alloc_slow(layout, true) }
    }

    #[inline(never)]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.size() < KEPT_BELOW {
            // SAFETY: a block this small came from the C allocator (`System` frees every alignment
            // with `free` too).
            return unsafe { libc::free(ptr.cast()) };
        }
        // SAFETY: the caller's contract for `dealloc`.
        unsafe { large_dealloc(ptr, layout) }
    }

    #[inline(never)]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if layout.size() < KEPT_BELOW
            && new_size < GROWS_INTO
            && fits_malloc(layout.align(), new_size)
        {
            // SAFETY: a block this small came from the C allocator and stays there; `realloc`
            // keeps an alignment `malloc` gives.
            return unsafe { libc::realloc(ptr.cast(), new_size) }.cast();
        }
        // SAFETY: the caller's contract for `realloc`.
        unsafe { large_realloc(ptr, layout, new_size) }
    }
}

/// Whether `malloc` of `size` bytes is aligned to `align`: `System`'s own test (`MIN_ALIGN` is 16
/// on the 64-bit Apple targets).
#[inline(always)]
const fn fits_malloc(align: usize, size: usize) -> bool {
    align <= 16 && align <= size
}

/// [`LargeAlloc::alloc`] and `alloc_zeroed` past the common case: a block of [`LARGE`] bytes or
/// more, or an alignment `malloc` does not give.
///
/// # Safety
/// `GlobalAlloc::alloc`'s contract.
#[cold]
#[inline(never)]
unsafe fn alloc_slow(layout: Layout, zeroed: bool) -> *mut u8 {
    if layout.size() >= LARGE {
        return large_alloc(layout, zeroed);
    }
    // SAFETY: the caller's contract, passed on.
    unsafe {
        if zeroed {
            System.alloc_zeroed(layout)
        } else {
            System.alloc(layout)
        }
    }
}

/// [`LargeAlloc::alloc`] and `alloc_zeroed` for a block of [`LARGE`] bytes or more.
#[cold]
#[inline(never)]
fn large_alloc(layout: Layout, zeroed: bool) -> *mut u8 {
    if maps_large() {
        return map(layout, zeroed, false);
    }
    // SAFETY: a valid, non-zero layout (the caller's).
    unsafe {
        if zeroed {
            System.alloc_zeroed(layout)
        } else {
            System.alloc(layout)
        }
    }
}

/// [`LargeAlloc::dealloc`] for a block of [`KEPT_BELOW`] bytes or more.
///
/// # Safety
/// `GlobalAlloc::dealloc`'s contract.
#[cold]
#[inline(never)]
unsafe fn large_dealloc(ptr: *mut u8, layout: Layout) {
    if owns_mapped(ptr, layout.size()) {
        return unmap(ptr, layout.size());
    }
    // SAFETY: a block not mapped came from `System`.
    unsafe { System.dealloc(ptr, layout) }
}

/// The size from which a `System` block of [`KEPT_BELOW`] or more that grows takes a mapping
/// ([`grow_into_mapping`]): a growing vector's step before the one that would cross [`LARGE`].
const GROWS_INTO: usize = LARGE / 2;

/// Grows the `System` block at `ptr` (at least [`KEPT_BELOW`] bytes) to `new_size`, between
/// [`GROWS_INTO`] and [`LARGE`], in a mapped region of [`LARGE`] bytes, listed so that it is
/// returned here; `None` when the region cannot be had or listed, and the caller leaves it to
/// `System`.
///
/// A vector that grows past [`LARGE`] crosses into a mapping somewhere, and the `System` block it
/// leaves goes to macOS's cache, resident. Crossing at the step into [`GROWS_INTO`] leaves a block
/// of at most [`GROWS_INTO`] rather than [`LARGE`] there (`System`'s own growth frees that block
/// too), and the step to [`LARGE`] then stays in the region: `[range(1e6)] | length` peaked 4 MB
/// over the system allocator with the crossing at [`LARGE`] (#8061).
///
/// # Safety
/// `GlobalAlloc::realloc`'s contract, for a block `System` holds.
#[cold]
#[inline(never)]
unsafe fn grow_into_mapping(ptr: *mut u8, layout: Layout, new_size: usize) -> Option<*mut u8> {
    if layout.align() > page() || new_size <= layout.size() {
        return None;
    }
    let pages = mapped_len(new_size)?;
    if pages >= LARGE {
        // A block whose pages fill the region would not be listed (a region exactly its block's
        // pages is not), and a block below `LARGE` that is not listed is returned to `System`.
        return None;
    }
    let region_layout = Layout::from_size_align(LARGE, layout.align()).ok()?;
    let new = map(region_layout, false, true);
    if new.is_null() {
        return None;
    }
    let region = region_len(new as usize, LARGE);
    if !set_region_len(new as usize, region, pages) {
        // No room to list it: as a block of `LARGE` bytes it is returned whole.
        unmap(new, LARGE);
        return None;
    }
    // SAFETY: two live, distinct blocks, each holding at least the old size; the old one is
    // `System`'s, freed with its own layout.
    unsafe {
        std::ptr::copy_nonoverlapping(ptr, new, layout.size());
        System.dealloc(ptr, layout);
    }
    Some(new)
}

/// [`LargeAlloc::realloc`] for a block that is, or becomes, a mapped one.
///
/// # Safety
/// `GlobalAlloc::realloc`'s contract.
#[cold]
#[inline(never)]
unsafe fn large_realloc(ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    let (old_mapped, new_mapped) = (owns_mapped(ptr, layout.size()), is_mapped(new_size));
    if !old_mapped && !new_mapped {
        if new_size >= GROWS_INTO && layout.size() >= KEPT_BELOW && maps_large() {
            // SAFETY: the caller's contract for `realloc`, passed on.
            if let Some(new) = unsafe { grow_into_mapping(ptr, layout, new_size) } {
                return new;
            }
        }
        // SAFETY: the caller's contract for `realloc`, passed on unchanged.
        return unsafe { System.realloc(ptr, layout, new_size) };
    }
    if old_mapped && new_mapped && resize_in_place(ptr, layout.size(), new_size) {
        return ptr;
    }
    if old_mapped && !new_mapped && new_size >= KEPT_BELOW {
        // A mapped block cut back a little stays where it is, listed so that it is still returned
        // here; when the table is full it moves to `System` below.
        let region = region_len(ptr as usize, layout.size());
        let pages = mapped_len(new_size).expect("smaller than a size that fit");
        if region > pages && set_region_len(ptr as usize, region, pages) {
            let old_pages = mapped_len(layout.size()).expect("a mapped block's length fit");
            if old_pages > pages {
                // A shrink gives back the pages past its new end, to the end of the region, which
                // `System`'s in-place shrink keeps only as free space in its own regions. They are
                // replaced with fresh pages (`MAP_FIXED`), not unmapped, so the range stays reserved
                // and the block stays listed (a block below `LARGE` must be).
                release(ptr as usize + pages, region - pages);
            }
            return ptr;
        }
    }
    // SAFETY: `realloc`'s contract says `new_size`, rounded up to `layout.align()`, does not overflow
    // `isize`, so this is a valid layout, and `new_size` is not zero.
    let new_layout = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
    // SAFETY: a valid, non-zero layout.
    let new = unsafe { LargeAlloc.alloc(new_layout) };
    if new.is_null() {
        return new;
    }
    if old_mapped && new_mapped {
        let old_pages = mapped_len(layout.size()).expect("a mapped block's length fit");
        // A growth (a shrink stayed in place): the old pages move to the new block's start.
        if old_pages <= mapped_len(new_size).unwrap_or(0) && move_pages(ptr, old_pages, new) {
            discard(ptr, layout.size());
            return new;
        }
    }
    // SAFETY: both blocks are live and distinct, and each holds at least the smaller size.
    unsafe { std::ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size)) };
    if old_mapped && !new_mapped {
        // A mapped block cut back to `System`'s sizes is a vector that finished growing (a
        // `shrink_to_fit`), not one a run builds and drops again: its region is unmapped rather
        // than kept for reuse, where it held the pages it had touched (#8061).
        discard(ptr, layout.size());
    } else {
        // SAFETY: the old block, freed with the layout it was allocated with.
        unsafe { LargeAlloc.dealloc(ptr, layout) };
    }
    new
}

#[cfg(test)]
mod tests {
    use super::{
        cache_take, map_raw, owns_mapped, unmap_raw, GROWS_INTO, KEPT_BELOW, LENGTH_SLOTS,
    };
    use super::{
        is_mapped, locked, mapped_len, page, plain_requested, region_len, LargeAlloc, CACHE_BYTES,
        CACHE_SLOTS, LARGE,
    };
    use std::alloc::{GlobalAlloc, Layout};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    /// The cache and the length table are process-wide; the tests that read them run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    /// Takes [`SERIAL`]. The lock holds no data, so a test that failed while holding it is no
    /// reason to fail the ones after it.
    fn serial() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Growths whose pages `move_pages` remapped.
    pub(super) static MOVES: AtomicUsize = AtomicUsize::new(0);

    /// The process's physical footprint, the figure the call machine's memory limit reads (#8064).
    fn footprint() -> u64 {
        // SAFETY: `rusage_info_v2` is plain integers, for which all zeros is a value.
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        // SAFETY: `RUSAGE_INFO_V2` writes a `rusage_info_v2` into the buffer it is given.
        let read = unsafe {
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V2,
                std::ptr::addr_of_mut!(info).cast(),
            )
        };
        assert_eq!(read, 0);
        info.ri_phys_footprint
    }

    /// Whether `[ptr, ptr + len)` is mapped at all (`msync` answers `ENOMEM` for a range that is not).
    fn is_mapped_range(ptr: *mut u8, len: usize) -> bool {
        // SAFETY: `msync` reads no memory; an unmapped range is an error, not a fault.
        unsafe { libc::msync(ptr.cast(), len, libc::MS_ASYNC) == 0 }
    }

    /// Takes the page right after the region of the block at `ptr` of `size` bytes, so that a
    /// growth of it cannot stay where it is: where two blocks land is the kernel's choice, and a
    /// test that counted on them being neighbours failed when they were not (#9244). Answers the
    /// page to unmap, or `None` when something else already holds it, which blocks as well.
    fn block_growth(ptr: *mut u8, size: usize) -> Option<usize> {
        let end = ptr as usize + region_len(ptr as usize, size);
        let got = map_raw(page(), end).expect("one page maps");
        if got == end {
            return Some(got);
        }
        unmap_raw(got, page());
        assert!(
            is_mapped_range(end as *mut u8, page()),
            "the page after the region is free, but was not handed out"
        );
        None
    }

    /// A block of `size` bytes at `align`, filled with a pattern from `seed`.
    fn filled(size: usize, align: usize, seed: u8) -> (*mut u8, Layout) {
        let layout = Layout::from_size_align(size, align).unwrap();
        // SAFETY: a non-zero size.
        let ptr = unsafe { LargeAlloc.alloc(layout) };
        assert!(!ptr.is_null());
        assert_eq!(ptr as usize % align, 0, "{size} at {align}");
        for i in 0..size {
            // SAFETY: inside the block just allocated.
            unsafe { ptr.add(i).write(seed.wrapping_add((i % 251) as u8)) };
        }
        (ptr, layout)
    }

    /// Whether the first `len` bytes at `ptr` still hold `seed`'s pattern.
    fn holds(ptr: *const u8, len: usize, seed: u8) -> bool {
        // SAFETY: the callers pass a live block of at least `len` bytes.
        (0..len).all(|i| unsafe { ptr.add(i).read() } == seed.wrapping_add((i % 251) as u8))
    }

    /// `realloc` from `from` to `to` bytes at `align`: the pattern survives, the block is aligned,
    /// and it can be written to its new end and freed with its new layout.
    fn resize(from: usize, to: usize, align: usize) {
        let (ptr, layout) = filled(from, align, 7);
        // SAFETY: `ptr` came from this allocator with `layout`; `to` is non-zero and small.
        let new = unsafe { LargeAlloc.realloc(ptr, layout, to) };
        assert!(!new.is_null(), "{from} -> {to} at {align}");
        assert_eq!(
            new as usize % align,
            0,
            "{from} -> {to} keeps the {align}-byte alignment"
        );
        assert!(
            holds(new, from.min(to), 7),
            "{from} -> {to} at {align} kept the contents"
        );
        assert_eq!(
            owns_mapped(new, to),
            // SAFETY: `malloc_size` reads the allocator's own records; 0 for a pointer it does not hold.
            unsafe { libc::malloc_size(new.cast()) } == 0,
            "{from} -> {to} at {align}: owned by one allocator and returned to the other"
        );
        // SAFETY: the block now has `to` bytes.
        unsafe { new.add(to - 1).write(1) };
        // SAFETY: freed with the layout of its new size.
        unsafe { LargeAlloc.dealloc(new, Layout::from_size_align(to, align).unwrap()) };
    }

    #[test]
    fn a_block_keeps_its_contents_and_alignment_whatever_it_is_resized_to_8061() {
        let _serial = serial();
        let page = page();
        for align in [1, 8, 16, 64, 4096, page, page * 4, 1 << 20] {
            // Both sides below the threshold: `System`'s.
            resize(1_000, 4_000, align);
            resize(4_000, 1_000, align);
            // Growing into a mapped block, growing a mapped block, exactly to the threshold.
            resize(LARGE / 2, LARGE * 2, align);
            // Growing into a region a step early, and on through it.
            resize(KEPT_BELOW, GROWS_INTO, align);
            resize(KEPT_BELOW + 1, LARGE - 1, align);
            resize(KEPT_BELOW, LARGE - page - 1, align);
            resize(LARGE * 2, LARGE - 1, align);
            resize(GROWS_INTO, KEPT_BELOW, align);
            resize(LARGE * 2, LARGE * 4, align);
            resize(LARGE - 1, LARGE, align);
            // Shrinking a mapped block, and shrinking one back below the threshold.
            resize(LARGE * 4, LARGE * 2, align);
            resize(LARGE * 2, LARGE / 2, align);
            resize(LARGE, LARGE - 1, align);
            // Within the same pages.
            resize(LARGE + 1, LARGE + 2, align);
        }
    }

    #[test]
    fn a_shrink_stays_in_place_and_unmaps_the_rest_of_its_region_8061() {
        let _serial = serial();
        let (ptr, layout) = filled(LARGE * 4, 8, 5);
        // A shrink that stays at `LARGE` or more stays where it is and gives the region past its
        // new end back to the system.
        // SAFETY: as in `resize`.
        let shrunk = unsafe { LargeAlloc.realloc(ptr, layout, LARGE + 10) };
        assert_eq!(shrunk, ptr);
        assert!(holds(shrunk, LARGE + 10, 5));
        let small = Layout::from_size_align(LARGE + 10, 8).unwrap();
        let pages = mapped_len(LARGE + 10).unwrap();
        assert_eq!(region_len(ptr as usize, LARGE + 10), pages);
        // SAFETY: `ptr + pages` is inside the old region, which this allocator mapped.
        assert!(
            !is_mapped_range(unsafe { ptr.add(pages) }, page()),
            "the tail is still mapped"
        );
        // A growth back keeps the contents, wherever it lands.
        // SAFETY: as in `resize`.
        let grown = unsafe { LargeAlloc.realloc(shrunk, small, LARGE * 3) };
        assert!(holds(grown, LARGE + 10, 5));
        // SAFETY: freed with its new layout.
        unsafe { LargeAlloc.dealloc(grown, Layout::from_size_align(LARGE * 3, 8).unwrap()) };
    }

    /// A freed region is reused by the next allocation it holds, and the cache never keeps more
    /// than its slots and its bytes.
    #[test]
    fn a_freed_region_is_reused_and_the_cache_stays_bounded_8061() {
        let _serial = serial();
        let (a, la) = filled(LARGE * 2, 8, 1);
        // SAFETY: freed with its layout.
        unsafe { LargeAlloc.dealloc(a, la) };
        let (b, lb) = filled(LARGE * 2, 8, 2);
        assert_eq!(b, a, "the freed region was handed out again");
        // SAFETY: freed with its layout.
        unsafe { LargeAlloc.dealloc(b, lb) };
        // Free more regions than the cache holds, of every size up to its whole budget.
        let blocks: Vec<_> = (0..CACHE_SLOTS * 2)
            .map(|i| filled(LARGE + i * page(), 8, 3))
            .collect();
        for (ptr, layout) in blocks {
            // SAFETY: freed with its layout.
            unsafe { LargeAlloc.dealloc(ptr, layout) };
        }
        let (big, lbig) = filled(CACHE_BYTES + page(), 8, 4);
        // SAFETY: freed with its layout; longer than the cache, so it is unmapped.
        unsafe { LargeAlloc.dealloc(big, lbig) };
        locked(|s| {
            let kept = s.cache.iter().filter(|&&(at, _, _)| at != 0).count();
            let bytes: usize = s.cache.iter().map(|&(_, len, _)| len).sum();
            assert!(kept <= CACHE_SLOTS);
            assert_eq!(bytes, s.cached_bytes);
            assert!(bytes <= CACHE_BYTES, "{bytes} bytes cached");
        });
    }

    /// A cached region taken for a smaller fresh block gives back what the block does not use: the
    /// block's region is exactly its pages and the rest is unmapped. Kept, a 9 MiB block taking a
    /// 64 MiB region left 55 MiB of dirty pages resident outside the cache's bound (16 rounds held
    /// 1,024 MiB more for 144 MiB live, #8061's review). A block about to grow keeps the region
    /// whole, and grows into it in place.
    #[test]
    fn a_reused_region_gives_back_what_a_fresh_block_does_not_use_8061() {
        let _serial = serial();
        while let Some((at, len)) = cache_take(0) {
            unmap_raw(at, len);
        }
        let (big, lbig) = filled(CACHE_BYTES, 8, 61);
        // SAFETY: freed with its layout; no longer than the cache, so it is kept.
        unsafe { LargeAlloc.dealloc(big, lbig) };
        let small = Layout::from_size_align(LARGE + LARGE / 8, 8).unwrap();
        // SAFETY: a non-zero size.
        let q = unsafe { LargeAlloc.alloc(small) };
        assert_eq!(q, big, "the cached region was reused");
        let pages = mapped_len(small.size()).unwrap();
        assert_eq!(region_len(q as usize, small.size()), pages);
        // SAFETY: both addresses are inside the region this allocator mapped.
        unsafe {
            assert!(
                !is_mapped_range(q.add(pages), page()),
                "the tail is still mapped"
            );
            assert!(
                !is_mapped_range(q.add(CACHE_BYTES - page()), page()),
                "the region's end is still mapped"
            );
        }
        // SAFETY: freed with its layout.
        unsafe { LargeAlloc.dealloc(q, small) };
        // A block about to grow keeps the whole region to grow into.
        while let Some((at, len)) = cache_take(0) {
            unmap_raw(at, len);
        }
        let (big, lbig) = filled(LARGE * 4, 8, 62);
        // SAFETY: freed with its layout; kept by the cache.
        unsafe { LargeAlloc.dealloc(big, lbig) };
        let (a, la) = filled(KEPT_BELOW, 8, 63);
        // SAFETY: as in `resize`; a `System` block growing into a mapping.
        let grown = unsafe { LargeAlloc.realloc(a, la, GROWS_INTO) };
        assert_eq!(grown, big, "the cached region was reused");
        assert_eq!(
            region_len(grown as usize, GROWS_INTO),
            mapped_len(LARGE * 4).unwrap()
        );
        // SAFETY: inside the region this allocator mapped.
        assert!(
            is_mapped_range(unsafe { grown.add(LARGE * 4 - page()) }, page()),
            "the region a growing block took was cut"
        );
        // SAFETY: as in `resize`; the growth stays in the region.
        let large = unsafe {
            LargeAlloc.realloc(
                grown,
                Layout::from_size_align(GROWS_INTO, 8).unwrap(),
                LARGE * 3,
            )
        };
        assert_eq!(large, grown, "the growth stayed in the region it kept");
        assert!(holds(large, KEPT_BELOW, 63));
        // SAFETY: freed with its layout.
        unsafe { LargeAlloc.dealloc(large, Layout::from_size_align(LARGE * 3, 8).unwrap()) };
    }

    /// A growth that cannot extend its region (the page right after it is taken) moves its pages
    /// to the new block; the contents arrive and the old region is not handed out again.
    #[test]
    fn a_blocked_growth_moves_the_pages_8061() {
        let _serial = serial();
        for _ in 0..4 {
            let (a, la) = filled(LARGE * 2, 8, 11);
            let (b, lb) = filled(LARGE * 2, 8, 12);
            let blocker = block_growth(a, LARGE * 2);
            // SAFETY: as in `resize`.
            let grown = unsafe { LargeAlloc.realloc(a, la, LARGE * 8) };
            assert!(!grown.is_null());
            assert_ne!(grown, a, "the growth was not blocked");
            assert!(holds(grown, LARGE * 2, 11));
            assert!(holds(b, LARGE * 2, 12), "the neighbour was disturbed");
            // SAFETY: the new block has `LARGE * 8` bytes.
            unsafe { grown.add(LARGE * 8 - 1).write(1) };
            let (c, lc) = filled(LARGE * 2, 8, 13);
            assert!(
                holds(grown, LARGE * 2, 11),
                "a reused old region aliased the moved pages"
            );
            // SAFETY: each freed with its own layout.
            unsafe {
                LargeAlloc.dealloc(grown, Layout::from_size_align(LARGE * 8, 8).unwrap());
                LargeAlloc.dealloc(b, lb);
                LargeAlloc.dealloc(c, lc);
            }
            if let Some(at) = blocker {
                unmap_raw(at, page());
            }
        }
    }

    /// A growth that cannot stay in place moves its pages with `mach_vm_remap`: the contents
    /// arrive, and the old range is unmapped, so nothing can read it or be handed it again.
    #[test]
    fn a_moved_growth_unmaps_the_old_range_8061() {
        let _serial = serial();
        let mut seen = false;
        for _ in 0..8 {
            let (a, la) = filled(LARGE * 2, 8, 21);
            let (b, lb) = filled(LARGE * 2, 8, 22);
            let blocker = block_growth(a, LARGE * 2);
            let moves = MOVES.load(Ordering::Relaxed);
            // SAFETY: as in `resize`.
            let grown = unsafe { LargeAlloc.realloc(a, la, LARGE * 8) };
            let before = footprint();
            // Reads every moved page.
            assert!(holds(grown, LARGE * 2, 21));
            let after = footprint();
            if grown != a && MOVES.load(Ordering::Relaxed) > moves {
                seen = true;
                assert!(
                    !is_mapped_range(a, page()),
                    "the moved-from range is still mapped"
                );
                // The moved pages were counted before anything touched them: left out of the
                // page table, reading them added all of them to the footprint (#8064's refusal
                // then missed a run holding twice its limit).
                assert!(
                    after < before + (LARGE as u64),
                    "reading the moved pages added them to the footprint: {before} -> {after}"
                );
            }
            // SAFETY: each freed with its own layout.
            unsafe {
                LargeAlloc.dealloc(grown, Layout::from_size_align(LARGE * 8, 8).unwrap());
                LargeAlloc.dealloc(b, lb);
            }
            if let Some(at) = blocker {
                unmap_raw(at, page());
            }
        }
        assert!(seen, "no growth took the remap path");
    }

    /// A `System` block growing into [`GROWS_INTO`] moves into a region of [`LARGE`] bytes, is
    /// returned here, and grows on to [`LARGE`] where it is.
    #[test]
    fn a_growing_block_moves_into_a_region_and_grows_on_in_place_8061() {
        let _serial = serial();
        let (a, la) = filled(KEPT_BELOW, 8, 41);
        assert!(
            !owns_mapped(a, KEPT_BELOW),
            "a fresh block below LARGE is System's"
        );
        // SAFETY: as in `resize`.
        let grown = unsafe { LargeAlloc.realloc(a, la, GROWS_INTO) };
        assert!(owns_mapped(grown, GROWS_INTO));
        assert!(holds(grown, KEPT_BELOW, 41));
        let at = Layout::from_size_align(GROWS_INTO, 8).unwrap();
        // SAFETY: as in `resize`.
        let large = unsafe { LargeAlloc.realloc(grown, at, LARGE) };
        assert_eq!(large, grown, "the step to LARGE stays in the region");
        assert!(holds(large, KEPT_BELOW, 41));
        // SAFETY: the block has `LARGE` bytes.
        unsafe { large.add(LARGE - 1).write(1) };
        // SAFETY: freed with its layout.
        unsafe { LargeAlloc.dealloc(large, Layout::from_size_align(LARGE, 8).unwrap()) };
    }

    /// A growth into a fresh region of [`LARGE`] bytes, up to a size whose pages fill it, is still
    /// returned to this allocator: a block below [`LARGE`] is found by its listing, and a region
    /// exactly its block's pages is not listed, so such a growth stays `System`'s (an 8,385,536-byte
    /// buffer was freed to `System` from a mapping and aborted the process, `tests/jq_cli/i7554.rs`).
    #[test]
    fn a_growth_to_just_below_large_is_returned_to_its_own_allocator_8061() {
        let _serial = serial();
        for to in [
            GROWS_INTO,
            LARGE - page() - 1,
            LARGE - page(),
            LARGE - page() + 1,
            LARGE - 1,
        ] {
            // An empty cache, so the growth maps a fresh region of exactly `LARGE` bytes.
            while let Some((at, len)) = cache_take(0) {
                unmap_raw(at, len);
            }
            resize(KEPT_BELOW + 1, to, 8);
        }
    }

    /// A mapped block cut back in place gives back the pages past its new end; one cut back to
    /// `System`'s sizes is copied there and its region unmapped, not kept for reuse.
    #[test]
    fn a_shrink_gives_back_its_pages_8061() {
        let _serial = serial();
        let (a, la) = filled(LARGE * 2, 8, 51);
        let before = footprint();
        let small = KEPT_BELOW + page();
        // SAFETY: as in `resize`.
        let kept = unsafe { LargeAlloc.realloc(a, la, small) };
        let after = footprint();
        assert_eq!(kept, a, "kept in place");
        assert!(holds(kept, small, 51));
        assert!(
            after + (LARGE as u64) <= before,
            "the tail stayed resident: {before} -> {after}"
        );
        // SAFETY: as in `resize`.
        let moved =
            unsafe { LargeAlloc.realloc(kept, Layout::from_size_align(small, 8).unwrap(), 4096) };
        assert!(holds(moved, 4096, 51));
        assert!(!is_mapped_range(a, page()), "the region is still mapped");
        locked(|s| assert!(s.cache.iter().all(|&(at, _, _)| at != a as usize)));
        // SAFETY: freed with its layout.
        unsafe { LargeAlloc.dealloc(moved, Layout::from_size_align(4096, 8).unwrap()) };
    }

    /// Whether the page at `ptr` is resident (`mincore`).
    fn resident(ptr: *mut u8) -> bool {
        let mut vec = [0 as libc::c_char; 1];
        // SAFETY: one page of a range this test mapped; `mincore` writes one byte per page.
        let rc = unsafe { libc::mincore(ptr.cast(), page(), vec.as_mut_ptr()) };
        assert_eq!(rc, 0);
        vec[0] & libc::MINCORE_INCORE as libc::c_char != 0
    }

    /// A block that grew into a longer cached region and is then cut back to between
    /// [`KEPT_BELOW`] and [`LARGE`] gives back its region to the region's end, not only the pages it
    /// had grown to: the rest of the region holds the dirty pages of the block it was cached from.
    #[test]
    fn a_shrink_gives_back_its_whole_region_tail_8061() {
        let _serial = serial();
        while let Some((at, len)) = cache_take(0) {
            unmap_raw(at, len);
        }
        let (big, lbig) = filled(CACHE_BYTES, 8, 71);
        // SAFETY: freed with its layout; kept by the cache, dirty.
        unsafe { LargeAlloc.dealloc(big, lbig) };
        let (a, la) = filled(KEPT_BELOW, 8, 72);
        // SAFETY: as in `resize`; it takes the cached region whole, to grow into.
        let grown = unsafe { LargeAlloc.realloc(a, la, GROWS_INTO) };
        assert_eq!(grown, big, "the cached region was reused");
        // SAFETY: as in `resize`; the growth stays in the region.
        let larger = unsafe {
            LargeAlloc.realloc(
                grown,
                Layout::from_size_align(GROWS_INTO, 8).unwrap(),
                LARGE * 2,
            )
        };
        assert_eq!(larger, big);
        // SAFETY: inside the region this test mapped.
        let past = unsafe { big.add(LARGE * 2) };
        // SAFETY: as above.
        let last = unsafe { big.add(CACHE_BYTES - page()) };
        assert!(
            resident(past) && resident(last),
            "the cached region's pages were not dirty"
        );
        let small = KEPT_BELOW + page();
        // SAFETY: as in `resize`.
        let kept = unsafe {
            LargeAlloc.realloc(
                larger,
                Layout::from_size_align(LARGE * 2, 8).unwrap(),
                small,
            )
        };
        assert_eq!(kept, big, "kept in place");
        assert!(holds(kept, KEPT_BELOW, 72));
        assert!(
            !resident(past) && !resident(last),
            "the region past the pages the block had grown to stayed resident"
        );
        // SAFETY: freed with its layout.
        unsafe { LargeAlloc.dealloc(kept, Layout::from_size_align(small, 8).unwrap()) };
    }

    /// A mapped block cut back a little below the threshold stays mapped and is still returned
    /// here; one cut further moves to `System`; the length table never holds more than its slots.
    #[test]
    fn a_mapped_block_cut_back_a_little_stays_mapped_8061() {
        let _serial = serial();
        let (a, la) = filled(LARGE * 2, 8, 31);
        let small = KEPT_BELOW + page();
        // SAFETY: as in `resize`.
        let kept = unsafe { LargeAlloc.realloc(a, la, small) };
        assert_eq!(kept, a, "kept in place");
        assert!(owns_mapped(kept, small));
        assert!(holds(kept, small, 31));
        // Further down: copied to `System`.
        // SAFETY: as in `resize`.
        let moved =
            unsafe { LargeAlloc.realloc(kept, Layout::from_size_align(small, 8).unwrap(), 4096) };
        assert!(!owns_mapped(moved, 4096));
        assert!(holds(moved, 4096, 31));
        // SAFETY: freed with its layout.
        unsafe { LargeAlloc.dealloc(moved, Layout::from_size_align(4096, 8).unwrap()) };
        // More cut-back blocks than the table holds: the ones past it are copied out, and every
        // block is still freed by the allocator that holds it.
        let blocks: Vec<_> = (0..LENGTH_SLOTS + 8)
            .map(|i| {
                let (p, l) = filled(LARGE + page(), 8, i as u8);
                // SAFETY: as in `resize`.
                let q = unsafe { LargeAlloc.realloc(p, l, small) };
                assert!(holds(q, small, i as u8));
                q
            })
            .collect();
        locked(|s| assert!(s.lengths.iter().filter(|&&(at, _)| at != 0).count() <= LENGTH_SLOTS));
        for q in blocks {
            // SAFETY: freed with its layout, by whichever allocator holds it.
            unsafe { LargeAlloc.dealloc(q, Layout::from_size_align(small, 8).unwrap()) };
        }
    }

    #[test]
    fn a_mapped_block_from_alloc_zeroed_is_zeroed_8061() {
        let _serial = serial();
        assert!(is_mapped(LARGE), "the test binary maps large blocks");
        // Leave a dirty region in the cache first: `alloc_zeroed` must not take it.
        let (dirty, ld) = filled(LARGE * 3, 8, 9);
        // SAFETY: freed with its layout.
        unsafe { LargeAlloc.dealloc(dirty, ld) };
        let layout = Layout::from_size_align(LARGE * 3, 8).unwrap();
        // SAFETY: a non-zero size.
        let ptr = unsafe { LargeAlloc.alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        assert_eq!(ptr as usize % page(), 0);
        // SAFETY: inside the block.
        assert!((0..layout.size())
            .step_by(997)
            .all(|i| unsafe { ptr.add(i).read() } == 0));
        // SAFETY: freed with its layout.
        unsafe { LargeAlloc.dealloc(ptr, layout) };
    }

    /// A resize the system cannot satisfy answers null and leaves the old block as it was, as
    /// `realloc` does: the contents are still there and it is still freed with its old layout.
    #[test]
    fn a_failed_resize_answers_null_and_keeps_the_old_block_8061() {
        let _serial = serial();
        for (size, align) in [(LARGE / 2, 8), (LARGE * 2, 8), (LARGE * 2, page())] {
            let (ptr, layout) = filled(size, align, 3);
            // Far beyond any machine's memory, and still a valid layout (below `isize::MAX`).
            let huge = 1usize << 60;
            // SAFETY: `ptr` came from this allocator with `layout`; `huge` rounded to `align` does
            // not overflow `isize`.
            let new = unsafe { LargeAlloc.realloc(ptr, layout, huge) };
            assert!(new.is_null(), "a {huge}-byte block was allocated");
            assert!(
                holds(ptr, layout.size(), 3),
                "the failed resize disturbed the old block"
            );
            // SAFETY: still the caller's, with its old layout.
            unsafe { LargeAlloc.dealloc(ptr, layout) };
            // SAFETY: a valid, non-zero layout.
            let failed = unsafe { LargeAlloc.alloc(Layout::from_size_align(huge, align).unwrap()) };
            assert!(failed.is_null());
        }
    }

    #[test]
    fn the_debug_switch_reads_any_non_empty_value_but_zero_8061() {
        assert!(!plain_requested(None));
        assert!(!plain_requested(Some(b"")));
        assert!(!plain_requested(Some(b"0")));
        assert!(plain_requested(Some(b"1")));
        assert!(plain_requested(Some(b"yes")));
    }
}
