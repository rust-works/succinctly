//! On macOS, a large block grows by a fresh allocation, a copy and a free, not by `realloc` (#8061).
//!
//! `range(100) | [range(1e6)] | length` peaked at 1,968 MB on an M5 Max, where jq 1.7.1 stays at
//! 52 MB, and the peak grew by about one array per output up to a plateau near 2 GB. Nothing held
//! the arrays: mid-run, `heap` counted 34 MB of live allocations while `vmmap` showed 1.9 GB
//! resident in 64 `MALLOC_LARGE (empty)` regions of about 32 MB, freed blocks the allocator kept and
//! never handed out again. A `Vec` grows by `realloc`, and macOS's allocator leaves the regions a
//! large `realloc` moved out of in that state. A libc-only probe shows it without succinctly:
//! growing a buffer to 32 MiB by `realloc` doubling, 40 times over, peaks at 1,294 MB; growing it by
//! `malloc` of the new size, a copy and a `free` of the old one (how jq's `jvp_array_write` grows an
//! array) peaks at 77 MB, and one `malloc` of the final size at 43 MB. `malloc_zone_pressure_relief`
//! after each round leaves it at 1,294 MB. On Linux the same probe and the same program stay flat
//! (43.6 MB and 40.4 MB), so the wrapper is compiled for macOS only.
//!
//! [`FreshLargeRealloc`] is the binary's global allocator there (`src/main.rs`; the library, which
//! holds the CLI since #7384, installs none, so a program linking it keeps its own). `alloc`, `alloc_zeroed` and
//! `dealloc` are `System`'s; so is a `realloc` that shrinks a block, or grows it to less than
//! [`LARGE`]. A `realloc` that grows a block to [`LARGE`] or more allocates the new size with the
//! block's alignment, copies the old contents and frees the old block. If that allocation fails it
//! answers null and leaves the old block as it was, as `realloc` does.
//!
//! The cost: while a large block grows, the old and the new block are both live, so one 32 MiB
//! array peaks at about 71 MB instead of 41 MB, and each growth copies the block where `realloc`
//! could sometimes extend it in place. Growth doubles, so the copies add up to about the final size.
//!
//! `SUCCINCTLY_DEBUG_PLAIN_REALLOC` set to any non-empty value but `0` turns the wrapper off for the
//! run, so one binary can be measured both ways (an A/B and debugging switch, not a feature). It is
//! read once, at the start of `main`; allocations before that take the wrapper.

#![allow(unsafe_code)] // a `GlobalAlloc` passing to `System`, and the copy between two live blocks

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, Ordering};

/// The size from which a growing `realloc` takes a fresh block: 1 MiB.
///
/// Well inside the range where macOS's allocator keeps a moved-out region (the probe's blocks are
/// 32 MiB), and above the sizes that grow often in an ordinary run.
pub const LARGE: usize = 1 << 20;

/// Set when `SUCCINCTLY_DEBUG_PLAIN_REALLOC` asks for `System`'s own `realloc`.
static PLAIN: AtomicBool = AtomicBool::new(false);

/// Whether a `SUCCINCTLY_DEBUG_PLAIN_REALLOC` value turns the wrapper off: any non-empty value but
/// `0`.
pub fn plain_requested(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != "0")
}

/// Reads `SUCCINCTLY_DEBUG_PLAIN_REALLOC` once; see [`plain_requested`].
pub fn configure_from_env() {
    let plain = plain_requested(std::env::var_os("SUCCINCTLY_DEBUG_PLAIN_REALLOC").as_deref());
    PLAIN.store(plain, Ordering::Relaxed);
}

/// The binary's allocator on macOS: `System`, except for a `realloc` that grows a block to [`LARGE`]
/// or more (see the module comment).
pub struct FreshLargeRealloc;

impl FreshLargeRealloc {
    /// Whether a `realloc` from `old` bytes to `new_size` takes a fresh block.
    fn takes_fresh(old: usize, new_size: usize) -> bool {
        new_size > old && new_size >= LARGE && !PLAIN.load(Ordering::Relaxed)
    }
}

// SAFETY: every method passes to `System` with the caller's own arguments, except the fresh-block
// `realloc`, which allocates `new_size` bytes at `layout.align()` from `System`, copies the
// `layout.size()` bytes of the old block (which `realloc`'s contract says are readable, and fit, as
// `new_size` is larger) and only then frees the old block with its own layout.
unsafe impl GlobalAlloc for FreshLargeRealloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract for `alloc`, passed on unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from this allocator, which is `System` for every block it hands out.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if !Self::takes_fresh(layout.size(), new_size) {
            // SAFETY: the caller's contract for `realloc`, passed on unchanged.
            return unsafe { System.realloc(ptr, layout, new_size) };
        }
        // SAFETY: `realloc`'s contract says `new_size`, rounded up to `layout.align()`, does not
        // overflow `isize`, so this is a valid layout; `new_size` is not zero (it exceeds the old
        // size).
        let new_layout = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        // SAFETY: a non-zero size and a valid layout.
        let new = unsafe { System.alloc(new_layout) };
        if !new.is_null() {
            // SAFETY: `ptr` holds `layout.size()` initialised-or-not bytes the caller owns, `new`
            // has room for more, and two live blocks do not overlap. The old block is freed with
            // the layout it was allocated with.
            unsafe {
                std::ptr::copy_nonoverlapping(ptr, new, layout.size());
                System.dealloc(ptr, layout);
            }
        }
        new
    }
}

#[cfg(test)]
mod tests {
    use super::{plain_requested, FreshLargeRealloc, LARGE};
    use std::alloc::{GlobalAlloc, Layout};
    use std::ffi::OsStr;

    /// A block of `size` bytes at `align`, filled with a pattern from `seed`.
    fn filled(size: usize, align: usize, seed: u8) -> (*mut u8, Layout) {
        let layout = Layout::from_size_align(size, align).unwrap();
        // SAFETY: a non-zero size.
        let ptr = unsafe { FreshLargeRealloc.alloc(layout) };
        assert!(!ptr.is_null());
        for i in 0..size {
            // SAFETY: inside the block just allocated.
            unsafe { ptr.add(i).write(seed.wrapping_add(i as u8)) };
        }
        (ptr, layout)
    }

    /// Whether the first `len` bytes at `ptr` still hold `seed`'s pattern.
    fn holds(ptr: *const u8, len: usize, seed: u8) -> bool {
        // SAFETY: the callers pass a live block of at least `len` bytes.
        (0..len).all(|i| unsafe { ptr.add(i).read() } == seed.wrapping_add(i as u8))
    }

    /// `realloc` from `from` to `to` bytes at `align`: the pattern survives, the block is aligned,
    /// and it can be written to its new end and freed.
    fn grows_or_shrinks(from: usize, to: usize, align: usize) {
        let (ptr, layout) = filled(from, align, 7);
        // SAFETY: `ptr` came from this allocator with `layout`; `to` is non-zero and small.
        let new = unsafe { FreshLargeRealloc.realloc(ptr, layout, to) };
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
        unsafe { FreshLargeRealloc.dealloc(new, Layout::from_size_align(to, align).unwrap()) };
    }

    #[test]
    fn a_block_keeps_its_contents_and_alignment_across_the_threshold_8061() {
        for align in [1, 8, 16, 64, 4096] {
            // Below the threshold, growing and shrinking: `System`'s own `realloc`.
            grows_or_shrinks(1_000, 4_000, align);
            grows_or_shrinks(4_000, 1_000, align);
            // Growing across it, and growing above it: a fresh block.
            grows_or_shrinks(LARGE / 2, LARGE * 2, align);
            grows_or_shrinks(LARGE * 2, LARGE * 4, align);
            // Exactly to the threshold.
            grows_or_shrinks(LARGE - 1, LARGE, align);
            // Shrinking across it and above it: `System`'s.
            grows_or_shrinks(LARGE * 2, LARGE / 2, align);
            grows_or_shrinks(LARGE * 4, LARGE * 2, align);
        }
    }

    #[test]
    fn growing_takes_a_fresh_block_only_from_the_threshold_up_8061() {
        assert!(!FreshLargeRealloc::takes_fresh(100, LARGE - 1));
        assert!(FreshLargeRealloc::takes_fresh(100, LARGE));
        assert!(FreshLargeRealloc::takes_fresh(LARGE, LARGE * 2));
        assert!(!FreshLargeRealloc::takes_fresh(LARGE * 2, LARGE));
        assert!(!FreshLargeRealloc::takes_fresh(LARGE * 2, LARGE * 2));
    }

    /// A growth the allocator cannot satisfy answers null and leaves the old block as it was, as
    /// `realloc` does: the contents are still there and it is still freed with its old layout.
    #[test]
    fn a_failed_growth_answers_null_and_keeps_the_old_block_8061() {
        for align in [8, 64] {
            let (ptr, layout) = filled(LARGE * 2, align, 3);
            // Far beyond any machine's memory, and still a valid layout (below `isize::MAX`).
            let huge = 1usize << 60;
            // SAFETY: `ptr` came from this allocator with `layout`; `huge` rounded to `align` does
            // not overflow `isize`.
            let new = unsafe { FreshLargeRealloc.realloc(ptr, layout, huge) };
            assert!(new.is_null(), "a {huge}-byte block was allocated");
            assert!(
                holds(ptr, layout.size(), 3),
                "the failed growth disturbed the old block"
            );
            // SAFETY: still the caller's, with its old layout.
            unsafe { FreshLargeRealloc.dealloc(ptr, layout) };
        }
    }

    #[test]
    fn the_debug_switch_reads_any_non_empty_value_but_zero_8061() {
        assert!(!plain_requested(None));
        assert!(!plain_requested(Some(OsStr::new(""))));
        assert!(!plain_requested(Some(OsStr::new("0"))));
        assert!(plain_requested(Some(OsStr::new("1"))));
        assert!(plain_requested(Some(OsStr::new("yes"))));
    }
}
