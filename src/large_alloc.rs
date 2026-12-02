//! On macOS, a block of [`LARGE`] bytes or more gets pages of its own (#8061).
//!
//! `range(100) | [range(1e6)] | length` peaked at 1,964 MB on an M4 Pro, where jq 1.7.1 stays near
//! 50 MB. Nothing held the arrays: mid-run, `heap` counted 34 MB of live allocations while `vmmap`
//! showed 1.9 GB resident in 64 `MALLOC_LARGE (empty)` regions of about 32 MB. macOS's allocator
//! keeps freed large blocks in a cache, resident, and a `Vec` growing by `realloc` leaves one there
//! at every doubling that it does not hand out again. A libc-only probe shows it without succinctly:
//! growing a buffer to 32 MiB by `realloc` doubling, 40 times over, peaks at 1,294 MB. Freeing does
//! the same at other sizes: a piped read that grows its buffer by doubling, a large `sort` or
//! `tojson`, and a `shrink_to_fit` all leave their old blocks in that cache. Linux's glibc unmaps a
//! large block when it is freed, and stays flat on all of these.
//!
//! [`LargeAlloc`] is the binary's global allocator on macOS (`src/main.rs`; the library installs
//! none). A block below [`LARGE`] is `System`'s. A block of [`LARGE`] or more is mapped with
//! `mmap` and returned with `munmap` when it is freed, so its pages go back to the system at once
//! instead of into the allocator's cache. A `realloc` from one mapped size to another keeps the
//! block where it is when it can: the same pages, its tail pages unmapped, or pages mapped right
//! after it when that address range is free. Any other `realloc` that starts or ends at [`LARGE`] or
//! more allocates the new size (mapped or `System`'s, by the new size), copies the smaller of the
//! two sizes and frees the old block. A failed allocation answers null and leaves the old block as it was.
//!
//! Which allocator holds a block follows from its size alone, and `GlobalAlloc` passes `dealloc`
//! and `realloc` the layout the block was allocated (or last reallocated) with, so a mapped block
//! is always unmapped and a `System` block always freed by `System`.
//!
//! `SUCCINCTLY_DEBUG_PLAIN_REALLOC` set to any non-empty value but `0` makes every block `System`'s,
//! as before this change, for an A/B within one binary. It is read with `getenv` (which allocates
//! nothing) at the first large allocation, and that answer holds for the rest of the process, so a
//! block is never freed by the allocator that did not allocate it.

#![allow(unsafe_code)] // a `GlobalAlloc`: `mmap`/`munmap`, `System`, and copies between live blocks

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

/// The size from which a block is mapped: 1 MiB.
///
/// The reasons and the measurements behind the number are in `docs/optimizations/cache-memory.md`.
pub const LARGE: usize = 1 << 20;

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

/// Maps `layout.size()` bytes at `layout.align()`, zeroed; null on failure.
fn map(layout: Layout) -> *mut u8 {
    let page = page();
    let Some(len) = mapped_len(layout.size()) else {
        return std::ptr::null_mut();
    };
    // A mapping is page-aligned; a larger alignment maps `align` bytes more and trims both ends.
    let extra = if layout.align() > page {
        layout.align()
    } else {
        0
    };
    let Some(total) = len.checked_add(extra) else {
        return std::ptr::null_mut();
    };
    // SAFETY: an anonymous private mapping at an address the kernel chooses.
    let base = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            total,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        return std::ptr::null_mut();
    }
    let base = base.cast::<u8>();
    if extra == 0 {
        return base;
    }
    let start = (base as usize + layout.align() - 1) & !(layout.align() - 1);
    let head = start - base as usize;
    let tail = extra - head;
    // SAFETY: both ranges are whole pages inside the mapping just made (`head` and `extra` are
    // multiples of the page size, as `align` is a power of two above it), and nothing uses them.
    unsafe {
        if head > 0 {
            libc::munmap(base.cast(), head);
        }
        if tail > 0 {
            libc::munmap(base.add(head + len).cast(), tail);
        }
    }
    start as *mut u8
}

/// Unmaps a block [`map`] made for `size` bytes.
///
/// # Safety
/// `ptr` came from [`map`] with a layout of `size` bytes and is not used again.
unsafe fn unmap(ptr: *mut u8, size: usize) {
    let len = mapped_len(size).expect("a mapped block's length fit when it was mapped");
    // SAFETY: the caller's contract: the whole mapping, made by `map`.
    unsafe { libc::munmap(ptr.cast(), len) };
}

/// Resizes the mapped block at `ptr` from `old` to `new` bytes where it is: the same pages, the tail
/// pages unmapped (a shrink), or pages mapped right after it (a growth, when the address range
/// after the block is free). `false`, with nothing changed, when a growth cannot be placed there.
///
/// # Safety
/// `ptr` is a block [`map`] made for `old` bytes, owned by the caller; `new` is at least [`LARGE`].
unsafe fn resize_in_place(ptr: *mut u8, old: usize, new: usize) -> bool {
    let (Some(old_len), Some(new_len)) = (mapped_len(old), mapped_len(new)) else {
        return false;
    };
    if new_len == old_len {
        return true;
    }
    if new_len < old_len {
        // SAFETY: whole pages at the end of the caller's mapping, which it gives up.
        unsafe { libc::munmap(ptr.add(new_len).cast(), old_len - new_len) };
        return true;
    }
    // Ask for the pages right after the block. Without `MAP_FIXED` the kernel never replaces an
    // existing mapping: it answers that address only when the range is free, and another one
    // otherwise, which is then given back.
    // SAFETY: `ptr + old_len` is the end of the caller's mapping; this is a hint, not a fixed
    // placement.
    let want = unsafe { ptr.add(old_len) };
    // SAFETY: an anonymous private mapping, at the hinted address or one the kernel chooses.
    let got = unsafe {
        libc::mmap(
            want.cast(),
            new_len - old_len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if got == libc::MAP_FAILED {
        return false;
    }
    if got.cast::<u8>() == want {
        return true;
    }
    // SAFETY: the mapping just made, elsewhere, which nothing uses.
    unsafe { libc::munmap(got, new_len - old_len) };
    false
}

/// The binary's allocator on macOS: `System`, except that a block of [`LARGE`] bytes or more is
/// mapped (see the module comment).
pub struct LargeAlloc;

// SAFETY: a block is mapped exactly when its layout's size is at least `LARGE` and `maps_large` (a
// per-process constant once decided) is on, and the layout `dealloc`/`realloc` get is the one the
// block was allocated or last reallocated with, so every block returns to the allocator that made
// it. A mapped block is zero-filled pages, page-aligned or aligned to `layout.align()` above a page.
// `realloc` copies the smaller of the two sizes between two live, distinct blocks and frees the old
// one only once the new one exists.
unsafe impl GlobalAlloc for LargeAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_mapped(layout.size()) {
            return map(layout);
        }
        // SAFETY: the caller's contract for `alloc`, passed on unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if is_mapped(layout.size()) {
            // Anonymous pages are zero-filled.
            return map(layout);
        }
        // SAFETY: as `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if is_mapped(layout.size()) {
            // SAFETY: a block of this size was mapped (see the impl's comment).
            return unsafe { unmap(ptr, layout.size()) };
        }
        // SAFETY: a block of this size came from `System`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let (old_mapped, new_mapped) = (is_mapped(layout.size()), is_mapped(new_size));
        if !old_mapped && !new_mapped {
            // SAFETY: the caller's contract for `realloc`, passed on unchanged.
            return unsafe { System.realloc(ptr, layout, new_size) };
        }
        if old_mapped && new_mapped {
            // SAFETY: `ptr` is a mapped block of `layout.size()` bytes, which the caller owns.
            if unsafe { resize_in_place(ptr, layout.size(), new_size) } {
                return ptr;
            }
        }
        // SAFETY: `realloc`'s contract says `new_size`, rounded up to `layout.align()`, does not
        // overflow `isize`, so this is a valid layout, and `new_size` is not zero.
        let new_layout = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        // SAFETY: a valid, non-zero layout.
        let new = unsafe { self.alloc(new_layout) };
        if !new.is_null() {
            // SAFETY: both blocks are live and distinct, each holds at least the smaller size, and
            // the old block is freed with the layout it was allocated with.
            unsafe {
                std::ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
        }
        new
    }
}

#[cfg(test)]
mod tests {
    use super::{is_mapped, mapped_len, page, plain_requested, LargeAlloc, LARGE};
    use std::alloc::{GlobalAlloc, Layout};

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
        // SAFETY: the block now has `to` bytes.
        unsafe { new.add(to - 1).write(1) };
        // SAFETY: freed with the layout of its new size.
        unsafe { LargeAlloc.dealloc(new, Layout::from_size_align(to, align).unwrap()) };
    }

    #[test]
    fn a_block_keeps_its_contents_and_alignment_whatever_it_is_resized_to_8061() {
        let page = page();
        for align in [1, 8, 16, 64, 4096, page, page * 4, 1 << 20] {
            // Both sides below the threshold: `System`'s.
            resize(1_000, 4_000, align);
            resize(4_000, 1_000, align);
            // Growing into a mapped block, growing a mapped block, exactly to the threshold.
            resize(LARGE / 2, LARGE * 2, align);
            resize(LARGE * 2, LARGE * 4, align);
            resize(LARGE - 1, LARGE, align);
            // Shrinking a mapped block, and shrinking one back below the threshold.
            resize(LARGE * 4, LARGE * 2, align);
            resize(LARGE * 2, LARGE / 2, align);
            resize(LARGE, LARGE - 1, align);
            // Within the same pages: the block stays where it is.
            resize(LARGE + 1, LARGE + 2, align);
        }
    }

    #[test]
    fn a_resize_within_the_same_pages_keeps_the_block_8061() {
        let (ptr, layout) = filled(LARGE + 10, 8, 1);
        // SAFETY: as in `resize`.
        let new = unsafe { LargeAlloc.realloc(ptr, layout, LARGE + 20) };
        assert_eq!(new, ptr);
        assert_eq!(mapped_len(LARGE + 10), mapped_len(LARGE + 20));
        // SAFETY: freed with its new layout.
        unsafe { LargeAlloc.dealloc(new, Layout::from_size_align(LARGE + 20, 8).unwrap()) };
    }

    #[test]
    fn a_mapped_block_shrinks_where_it_is_8061() {
        let (ptr, layout) = filled(LARGE * 4, 8, 5);
        // SAFETY: as in `resize`.
        let new = unsafe { LargeAlloc.realloc(ptr, layout, LARGE * 2) };
        assert_eq!(new, ptr, "a mapped shrink unmaps the tail in place");
        assert!(holds(new, LARGE * 2, 5));
        // SAFETY: freed with its new layout.
        unsafe { LargeAlloc.dealloc(new, Layout::from_size_align(LARGE * 2, 8).unwrap()) };
    }

    #[test]
    fn a_mapped_block_is_zeroed_and_page_aligned_8061() {
        assert!(is_mapped(LARGE), "the test binary maps large blocks");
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
            // An allocation that large fails the same way.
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
