use super::*;
use alloc::rc::Rc;
use alloc::vec;
use core::cell::Cell;

fn ints(range: core::ops::Range<i64>) -> ArrayVec {
    range.map(OwnedValue::Int).collect()
}

fn values(items: &[OwnedValue]) -> Vec<i64> {
    items
        .iter()
        .map(|v| v.as_i64().expect("an integer"))
        .collect()
}

#[test]
fn a_slice_is_a_view_and_its_identity_is_jqs() {
    let a = ints(0..5);
    let s = a.slice(1..3);
    assert_eq!(values(&s), [1, 2]);
    assert!(
        a.is_shared(),
        "a view shares the storage, it does not copy it"
    );
    // `jv_identical`: the same range of the same storage is one node, any other is not.
    assert!(s.ptr_eq(&a.slice(1..3)));
    assert!(!s.ptr_eq(&a.slice(1..4)));
    assert!(!s.ptr_eq(&a.slice(0..2)));
    assert!(!s.ptr_eq(&a));
    // The whole window is the array itself; an empty range is a fresh `[]`.
    assert!(a.slice(0..5).ptr_eq(&a));
    assert!(s.slice(0..2).ptr_eq(&s));
    let empty = a.slice(2..2);
    assert!(empty.is_empty());
    assert!(!empty.ptr_eq(&a.slice(2..2)));
    // A slice of a slice is the view of the combined range.
    assert!(s.slice(1..2).ptr_eq(&a.slice(2..3)));
    assert_eq!(values(&s.slice(1..2)), [2]);
}

#[test]
fn a_range_starting_past_jqs_16_bit_offset_is_a_fresh_copy() {
    let len = JQ_SLICE_OFFSET_LIMIT as i64 + 10;
    let a = ints(0..len);
    let below = JQ_SLICE_OFFSET_LIMIT - 1;
    let view = a.slice(below..a.len());
    assert!(
        view.ptr_eq(&a.slice(below..a.len())),
        "offset 65,535 is still a view"
    );
    let at = a.slice(JQ_SLICE_OFFSET_LIMIT..a.len());
    assert_eq!(values(&at), (len - 10..len).collect::<Vec<_>>());
    assert!(
        !at.ptr_eq(&a.slice(JQ_SLICE_OFFSET_LIMIT..a.len())),
        "jq copies a range at offset 65,536, so each is its own node"
    );
    // The offset accumulates over a slice of a slice, as `jv.offset` does.
    let stepped = a.slice(1..a.len()).slice(below..a.len() - 1);
    assert!(!stepped.ptr_eq(&a.slice(JQ_SLICE_OFFSET_LIMIT..a.len())));
    assert_eq!(values(&stepped), values(&at));
    // The copy starts its own storage: a view of it is a view again.
    assert!(at.slice(1..3).ptr_eq(&at.slice(1..3)));
}

/// #8425: `slice_of_slice` answers as two `slice` calls do, but where the first range is one
/// jq copies, the answer holds the second range's elements alone (or the copy up to its end,
/// where it starts past 0 and ends past 65,536): the tail copy is not kept alive behind a
/// two-element window (a loop of `.[$i:][:2]` held one tail per iteration).
#[test]
fn a_slice_of_a_copied_slice_holds_only_its_own_elements_8425() {
    let limit = JQ_SLICE_OFFSET_LIMIT;
    let len = limit + 1000;
    let a = ints(0..len as i64);
    let at = limit as i64;
    // The first range is a copy in jq: a fresh array of the second range alone.
    let two = a.slice_of_slice(limit..len, 0..2);
    assert_eq!(values(&two), [at, at + 1]);
    assert_eq!(
        two.inner.len(),
        2,
        "the copied tail is not kept behind the window"
    );
    assert!(!two.ptr_eq(&a.slice_of_slice(limit..len, 0..2)));
    let whole = a.slice_of_slice(limit..len, 0..1000);
    assert_eq!(whole.inner.len(), 1000);
    assert!(a.slice_of_slice(limit..len, 5..5).is_empty());
    // The first range is a view: a view at the composed offset, as two `slice` calls make.
    let below = limit - 1;
    let view = a.slice_of_slice(below..len, 0..2);
    assert!(view.ptr_eq(&a.slice(below..below + 2)));
    assert!(view.ptr_eq(&a.slice(below..len).slice(0..2)));
    assert!(a.slice_of_slice(0..len, 0..len).ptr_eq(&a));
    // The composed offset reaches the limit only through the second range: that one copies.
    let stepped = a.slice_of_slice(below..len, 1..3);
    assert_eq!(values(&stepped), [at, at + 1]);
    assert_eq!(stepped.inner.len(), 2);
    assert!(!stepped.ptr_eq(&a.slice(limit..limit + 2)));
}

/// #8425 review: where the second range of a copied first one ends past 65,536, the answer
/// keeps jq's offset `inner.start` on the copy, so a later slice reaching 65,536 into the copy
/// is a copy (a fresh node per evaluation), as in jq, not a view.
#[test]
fn a_slice_of_a_copied_slice_keeps_jqs_offset_past_the_limit_8425() {
    let limit = JQ_SLICE_OFFSET_LIMIT;
    let a = ints(0..(2 * limit + 10) as i64);
    let outer = limit..2 * limit + 10;
    let later = |a: &ArrayVec| {
        a.slice_of_slice(outer.clone(), 1..limit + 5)
            .slice(limit - 1..limit)
    };
    assert!(
        !later(&a).ptr_eq(&later(&a)),
        "offset 1 + 65,535 copies in jq"
    );
    assert_eq!(values(&later(&a)), [(2 * limit) as i64]);
    // Below the limit a later slice is a view in both, whatever the copy's offset.
    let x = a.slice_of_slice(outer.clone(), 1..limit);
    assert!(x
        .slice(limit - 2..limit - 1)
        .ptr_eq(&x.slice(limit - 2..limit - 1)));
    // From offset 0 the inner range alone is kept, and a later slice past the limit copies.
    let y = a.slice_of_slice(outer.clone(), 0..limit + 5);
    assert_eq!(y.inner.len(), limit + 5);
    assert!(!y.slice(limit..limit + 1).ptr_eq(&y.slice(limit..limit + 1)));
    // Past the limit the copy holds `inner.end` elements, not the whole first range.
    assert_eq!(
        a.slice_of_slice(outer.clone(), 1..limit + 5).inner.len(),
        limit + 5
    );
    // The edge of the exact copy: `inner.end` = 65,536 copies the inner range alone, at
    // offset 0, so 65,535 further on is a view; 65,537 keeps offset 1, and the same slice
    // reaches 65,536 and copies.
    let at_limit = a.slice_of_slice(outer.clone(), 1..limit);
    assert_eq!(at_limit.inner.len(), limit - 1);
    let just_past = a.slice_of_slice(outer.clone(), 1..limit + 1);
    assert!(
        !just_past
            .slice(limit - 1..limit)
            .ptr_eq(&just_past.slice(limit - 1..limit)),
        "offset 1 + 65,535 copies in jq: two slices of one copy are two arrays"
    );
    assert_eq!(
        values(&just_past.slice(limit - 1..limit)),
        [(2 * limit) as i64]
    );
    // A second range starting 65,536 into the copy copies again, at offset 0: its own
    // slices are views.
    let far = a.slice_of_slice(outer, limit..limit + 5);
    assert_eq!(values(&far.slice(0..1)), [(2 * limit) as i64]);
    assert!(far.slice(0..1).ptr_eq(&far.slice(0..1)));
    assert!(far.slice(1..2).ptr_eq(&far.slice(1..2)));
}

#[test]
fn a_write_through_a_shared_window_copies_only_the_window() {
    let a = ints(0..1000);
    let mut s = a.slice(10..12);
    s[0] = OwnedValue::Int(-1);
    assert_eq!(values(&s), [-1, 11]);
    assert_eq!(
        values(&a[10..12]),
        [10, 11],
        "the shared storage is untouched"
    );
    assert!(!a.is_shared() && !s.is_shared());
    assert!(
        s.make_vec().capacity() < 1000,
        "the copy holds the window, not the storage"
    );
}

#[test]
fn a_write_through_a_unique_window_stays_in_place() {
    let mut a = ints(0..5);
    a.cut(1..4);
    let storage = a.inner.as_ptr();
    a[0] = OwnedValue::Int(-1);
    assert_eq!(values(&a), [-1, 2, 3]);
    assert_eq!(a.inner.as_ptr(), storage);
    assert_eq!((a.start, a.len), (1, 3));
}

#[test]
fn make_vec_compacts_the_window_and_writes_the_new_length_back() {
    let mut a = ints(0..6);
    a.cut(2..5);
    {
        let mut vec = a.make_vec();
        assert_eq!(values(&vec), [2, 3, 4]);
        vec.push(OwnedValue::Int(9));
        vec.remove(0);
    }
    assert_eq!(values(&a), [3, 4, 9]);
    assert_eq!((a.start, a.len), (0, 3));
    // A shared window is copied out, and the other handle keeps its own.
    let b = a.slice(1..3);
    let mut c = b.clone();
    c.make_vec().push(OwnedValue::Int(10));
    assert_eq!(values(&c), [4, 9, 10]);
    assert_eq!(values(&b), [4, 9]);
    // A guard leaked mid-write leaves an empty window, never a dangling one.
    let mut d = ints(0..3);
    core::mem::forget(d.make_vec());
    assert!(d.is_empty());
}

#[test]
fn a_fold_of_unique_cuts_moves_its_offset_as_jq_does() {
    let len = JQ_SLICE_OFFSET_LIMIT as i64 + 4_464;
    let mut a = ints(0..len);
    let mut compactions = 0;
    // The storage is never copied out (a forced copy is recorded); a
    // compaction moves elements within it, and may give back the
    // allocation's tail (#7260: the block itself can move then).
    let ((), copies) = crate::jq::share_stats::measure(|| {
        while a.len() > 10 {
            a.cut(1..a.len());
            // Never more than jq's 16-bit offset of cut-off elements kept alive, and the tail
            // past the window is dropped at once.
            assert!((a.start as usize) < JQ_SLICE_OFFSET_LIMIT);
            assert_eq!(a.inner.len(), a.start as usize + a.len());
            if a.start == 0 {
                compactions += 1;
            }
        }
    });
    assert!(
        copies.is_empty(),
        "compacted in place, not copied: {copies:?}"
    );
    assert_eq!(values(&a), (len - 10..len).collect::<Vec<_>>());
    // One compaction, where jq's offset reached 65,536 and `jvp_array_slice` copied; after
    // it the offset counts from 0 again, as the copy's does.
    assert_eq!(compactions, 1);
    assert_eq!(a.start as usize, len as usize - 10 - JQ_SLICE_OFFSET_LIMIT);
    // Cutting to nothing gives a fresh `[]`.
    a.cut(3..3);
    assert!(a.is_empty() && a.inner.is_empty());
}

#[test]
fn an_append_to_a_unique_window_keeps_its_offset() {
    let mut a = ints(0..6);
    a.cut(2..3);
    // Within the block's capacity, so the block does not move either.
    let storage = a.inner.as_ptr();
    a.push(OwnedValue::Int(9));
    a.extend([OwnedValue::Int(10), OwnedValue::Int(11)]);
    assert_eq!(values(&a), [2, 9, 10, 11]);
    assert_eq!(
        (a.start, a.len),
        (2, 4),
        "`jvp_array_write` appends to the view in place"
    );
    assert_eq!(a.inner.as_ptr(), storage);
    // A queue (peel the front, push the back) never compacts before jq's offset limit,
    // and never copies the storage out (growing it may move the block).
    let ((), copies) = crate::jq::share_stats::measure(|| {
        for i in 0..1_000 {
            a.cut(1..a.len());
            a.push(OwnedValue::Int(100 + i));
        }
    });
    assert!(copies.is_empty(), "{copies:?}");
    assert_eq!(a.len(), 4);
    assert_eq!(a.start, 1_002);
    // An append to a shared window copies the window out and leaves the other handle alone.
    let b = a.clone();
    a.push(OwnedValue::Int(-1));
    assert_eq!(a.len(), 5);
    assert_eq!(b.len(), 4);
    assert!(!a.ptr_eq(&b));
}

#[test]
#[should_panic(expected = "out of bounds")]
fn a_slice_past_the_window_panics_in_every_build() {
    let _ = ints(0..3).slice(1..4);
}

#[test]
#[should_panic(expected = "out of bounds")]
fn a_cut_past_the_window_panics_in_every_build() {
    ints(0..3).cut(2..4);
}

#[test]
fn every_way_out_of_a_window_yields_exactly_its_elements() {
    let shared = ints(0..8);
    let window = shared.slice(2..6);
    assert_eq!(values(&window.clone().into_vec()), [2, 3, 4, 5]);
    assert_eq!(
        values(&window.clone().into_iter().collect::<Vec<_>>()),
        [2, 3, 4, 5]
    );
    assert_eq!(
        values(&window.clone().into_iter().rev().collect::<Vec<_>>()),
        [5, 4, 3, 2]
    );
    assert_eq!(window.clone().into_iter().len(), 4);
    assert_eq!(
        values(&(&window).into_iter().cloned().collect::<Vec<_>>()),
        [2, 3, 4, 5]
    );
    drop(shared);
    // Now unique: by move, still exactly the window.
    let mut unique = window;
    unique.cut(1..4);
    assert_eq!(values(&unique.clone().into_vec()), [3, 4, 5]);
    assert_eq!(values(&unique.into_iter().collect::<Vec<_>>()), [3, 4, 5]);
    // Equality, `Debug` and `Vec` comparison read the window only.
    let a = ints(0..4);
    assert_eq!(
        a.slice(1..3),
        ArrayVec::from(vec![OwnedValue::Int(1), OwnedValue::Int(2)])
    );
    assert_eq!(a.slice(1..3), vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
    assert_eq!(alloc::format!("{:?}", a.slice(3..4)), "[Int(3)]");
}

#[test]
fn a_cut_of_a_shared_window_is_its_slice() {
    let a = ints(0..5);
    let mut b = a.clone();
    b.cut(1..3);
    assert_eq!(values(&b), [1, 2]);
    assert!(
        b.ptr_eq(&a.slice(1..3)),
        "a view on the shared storage, as `slice` makes it"
    );
    assert_eq!(
        values(&a),
        [0, 1, 2, 3, 4],
        "the other handle keeps its window"
    );
}

#[test]
fn the_vec_guard_prints_as_its_elements() {
    let mut a = ints(1..3);
    assert_eq!(alloc::format!("{:?}", a.make_vec()), "[Int(1), Int(2)]");
}

/// An element that counts its drops, so a window's teardown is seen to release every element
/// of its storage, in or out of the window, exactly once.
#[derive(Clone)]
struct Counted(Rc<Cell<usize>>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

impl Teardown for Counted {}

#[test]
fn dropping_a_window_releases_every_element_of_its_storage_once() {
    let dropped = Rc::new(Cell::new(0));
    let make = || -> ArrayOf<Counted> { (0..10).map(|_| Counted(dropped.clone())).collect() };

    let mut unique = make();
    unique.cut(3..7);
    assert_eq!(
        dropped.get(),
        3,
        "a unique cut drops the tail it cuts off at once"
    );
    drop(unique);
    assert_eq!(dropped.get(), 10);

    dropped.set(0);
    let storage = make();
    let view = storage.slice(2..4);
    drop(storage);
    assert_eq!(dropped.get(), 0, "the view keeps the storage alive");
    let kept: Vec<Counted> = view.into_iter().collect();
    assert_eq!(
        dropped.get(),
        8,
        "consuming the last handle releases the rest"
    );
    drop(kept);
    assert_eq!(dropped.get(), 10);
}

/// An element whose destructor panics: a window being cut, compacted or lent out must not be
/// left pointing past its `Vec` when that panic is caught.
#[derive(Clone)]
struct Bomb(bool);

impl Drop for Bomb {
    fn drop(&mut self) {
        if self.0 && !std::thread::panicking() {
            panic!("bomb");
        }
    }
}

impl Teardown for Bomb {}

#[test]
fn a_destructor_that_panics_mid_cut_leaves_a_readable_window() {
    let build = || -> ArrayOf<Bomb> { (0..10).map(|i| Bomb(i == 8)).collect() };
    let mut cut = build();
    let caught = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| cut.cut(1..4)));
    assert!(caught.is_err());
    assert!(
        cut.len() <= cut.inner.len(),
        "the window stays inside its storage"
    );
    let _ = cut.iter().count();

    let mut lent = build();
    lent.cut(0..9);
    let caught = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| {
        lent.make_vec().truncate(2);
    }));
    assert!(caught.is_err());
    assert!(lent.start as usize + lent.len() <= lent.inner.len());
    // Defuse what is left before it drops. `cut`'s bomb went off in its own `truncate`, and
    // what is left of its storage (elements 0..4) holds none.
    for bomb in lent.make_vec().iter_mut() {
        bomb.0 = false;
    }
}

/// A whole-window `cut` keeps the source handle, but it still drops whatever lies past the
/// window in its storage. If one of those destructors panics, the window is left empty, so
/// the handle must not be left attached to it (#7243 follow-up): an empty array would
/// otherwise claim to be the unmodified source node.
#[test]
fn a_destructor_that_panics_mid_whole_window_cut_leaves_no_source() {
    let src = Rc::new(NodeSource::origin(4, 2));
    let storage: ArrayOf<Bomb> = (0..10).map(|i| Bomb(i == 8)).collect();
    let mut view = storage.slice(2..4);
    drop(storage);
    // `view` now owns its storage alone, with elements 4..10 (the bomb among them) past its
    // window.
    view.set_source(Rc::clone(&src));
    let caught = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| view.cut(0..2)));
    assert!(caught.is_err(), "the bomb past the window went off");
    assert!(view.start as usize + view.len() <= view.inner.len());
    assert!(
        view.source().is_none(),
        "an emptied window must not keep the source of the node it no longer holds"
    );
    assert_eq!(
        Rc::strong_count(&src),
        1,
        "the detached handle was released"
    );
    drop(view);

    // Without a panic the same cut keeps the handle.
    let storage: ArrayOf<Bomb> = (0..10).map(|_| Bomb(false)).collect();
    let mut view = storage.slice(2..4);
    drop(storage);
    view.set_source(Rc::clone(&src));
    view.cut(0..2);
    assert_eq!(view.len(), 2);
    assert_eq!(view.source(), Some(&*src));
}

/// The whole window wins over the empty-range rule: `slice(0..0)`/`cut(0..0)` of an empty
/// sourced array is still a fresh `[]` (jq's `jv_array()`), but it keeps the handle, while an
/// empty slice or cut of a non-empty array drops it.
#[test]
fn an_empty_whole_window_keeps_the_source() {
    let src = Rc::new(NodeSource::origin(1, 1));
    let empty = ArrayVec::new().with_source(Rc::clone(&src));
    let sliced = empty.slice(0..0);
    assert!(sliced.is_empty());
    assert_eq!(sliced.source(), Some(&*src));
    assert!(
        !sliced.ptr_eq(&empty),
        "still a fresh `[]`, as `jv_array()` is"
    );

    let mut shared_cut = empty.clone();
    shared_cut.cut(0..0);
    assert_eq!(shared_cut.source(), Some(&*src), "shared handle");
    let mut unique_cut = ArrayVec::new().with_source(Rc::clone(&src));
    unique_cut.cut(0..0);
    assert_eq!(unique_cut.source(), Some(&*src), "unique handle");

    let full = ArrayVec::from(vec![OwnedValue::Int(1)]).with_source(Rc::clone(&src));
    assert!(full.slice(1..1).source().is_none());
    let mut cut = full.clone();
    cut.cut(0..0);
    assert!(cut.source().is_none());
    drop((empty, sliced, shared_cut, unique_cut, cut, full));
    assert_eq!(Rc::strong_count(&src), 1);
}

/// The window is the width of `OwnedValue::String`'s payload, so `OwnedValue` stays 32 (pinned
/// in `owned_value_is_32_bytes_because_its_containers_are_one_pointer_3000`).
#[test]
#[cfg(target_pointer_width = "64")]
fn the_window_is_three_words() {
    assert_eq!(
        core::mem::size_of::<ArrayVec>(),
        3 * core::mem::size_of::<usize>()
    );
    assert_eq!(core::mem::size_of::<OwnedValue>(), 32);
}

/// `OwnedValue`'s identity reads the window: `shares_storage_with` and `jq_identical`.
#[test]
fn owned_value_identity_reads_the_window() {
    let items = ints(0..4);
    let a = OwnedValue::Array(items.clone());
    let one = OwnedValue::Array(items.slice(1..3));
    let two = OwnedValue::Array(items.slice(1..3));
    let other = OwnedValue::Array(items.slice(1..4));
    assert!(one.shares_storage_with(&two));
    assert!(!one.shares_storage_with(&other));
    assert!(!one.shares_storage_with(&a));
}
