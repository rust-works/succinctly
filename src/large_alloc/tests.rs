use super::{cache_take, map_raw, owns_mapped, unmap_raw, GROWS_INTO, KEPT_BELOW, LENGTH_SLOTS};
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
