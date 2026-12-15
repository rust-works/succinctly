//! Invalidation property of ADR-0030's container source handle (#7243).
//!
//! A sourced `ArrayOf`/`ObjectMapOf` claims to be the unmodified value of a
//! source-document node. Random sequences of the public `&mut` operations
//! check the contract that claim rests on:
//!
//! - every operation that changes the value leaves `source()` `None`;
//! - the operations whitelisted as value-preserving keep it: `share_key`,
//!   `promote_keys`, `own_keys`, `collapse` on a map with no shadowed
//!   occurrence, and a whole-window `slice`/`cut`;
//! - every other `&mut` operation clears it even when it happens to leave the
//!   value as it was (a lookup of an absent key, an empty `extend`, a
//!   `make_vec` loan that writes nothing). That is pinned as the current
//!   conservative behaviour, so loosening it is a deliberate change here;
//! - an operation on one handle never changes a sibling handle's value or
//!   source, whether or not the two share storage.
//!
//! The operations were enumerated from the `&mut self` methods and the `&mut`
//! trait impls (`DerefMut`, `Extend`, `IntoIterator for &mut`) of `ArrayOf`
//! and `ObjectMapOf`, plus `OwnedValue::as_array_mut`/`as_object_mut`.

use std::rc::Rc;

use proptest::prelude::*;
use succinctly::jq::{ArrayVec, NodeSource, ObjectMap, ObjectMapEntry, OwnedValue};

fn fresh_src(n: u32) -> Rc<NodeSource> {
    Rc::new(NodeSource::origin(n, n % 3))
}

fn int(n: i64) -> OwnedValue {
    OwnedValue::Int(n)
}

// ---------------------------------------------------------------------------
// Arrays
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum ArrOp {
    /// `slice` of the window (a `&self` op, checked on its result).
    Slice(usize, usize),
    /// `slice_of_slice(outer, inner)` (a `&self` op, checked on its result).
    SliceOfSlice(usize, usize, usize, usize),
    Cut(usize, usize),
    Push(i64),
    Extend(Vec<i64>),
    /// `make_vec` loan; `None` writes nothing.
    MakeVecPush(Option<i64>),
    MakeVecTruncate(usize),
    MakeVecRetainEven,
    /// `DerefMut`, writing `Some` into the element at the index.
    DerefMutWrite(usize, Option<i64>),
    /// `IntoIterator for &mut`, adding `n` to every element.
    IterMutAdd(i64),
    /// `OwnedValue::as_array_mut` on the array wrapped in an `OwnedValue`.
    AsArrayMutPush(Option<i64>),
}

fn arr_op() -> impl Strategy<Value = ArrOp> {
    prop_oneof![
        (0usize..12, 0usize..12).prop_map(|(a, b)| ArrOp::Slice(a, b)),
        (0usize..12, 0usize..12, 0usize..12, 0usize..12)
            .prop_map(|(a, b, c, d)| ArrOp::SliceOfSlice(a, b, c, d)),
        (0usize..12, 0usize..12).prop_map(|(a, b)| ArrOp::Cut(a, b)),
        (-5i64..5).prop_map(ArrOp::Push),
        prop::collection::vec(-5i64..5, 0..3).prop_map(ArrOp::Extend),
        prop::option::of(-5i64..5).prop_map(ArrOp::MakeVecPush),
        (0usize..12).prop_map(ArrOp::MakeVecTruncate),
        Just(ArrOp::MakeVecRetainEven),
        (0usize..12, prop::option::of(-5i64..5)).prop_map(|(i, v)| ArrOp::DerefMutWrite(i, v)),
        (0i64..2).prop_map(ArrOp::IterMutAdd),
        prop::option::of(-5i64..5).prop_map(ArrOp::AsArrayMutPush),
    ]
}

/// Clamp `(a, b)` to a valid window range of `len`: `start <= end <= len`.
fn clamp_range(a: usize, b: usize, len: usize) -> std::ops::Range<usize> {
    let (a, b) = (a.min(len), b.min(len));
    a.min(b)..a.max(b)
}

/// Apply `op` to `arr`; `true` when the op is whitelisted as preserving the
/// value (and so must keep the source).
fn apply_arr(arr: &mut ArrayVec, op: &ArrOp) -> bool {
    let len = arr.len();
    match op {
        ArrOp::Slice(..) | ArrOp::SliceOfSlice(..) => unreachable!("checked separately"),
        ArrOp::Cut(a, b) => {
            let r = clamp_range(*a, *b, len);
            let whole = r.start == 0 && r.end == len;
            arr.cut(r);
            whole
        }
        ArrOp::Push(v) => {
            arr.push(int(*v));
            false
        }
        ArrOp::Extend(vs) => {
            arr.extend(vs.iter().copied().map(int));
            false
        }
        ArrOp::MakeVecPush(v) => {
            let mut loan = arr.make_vec();
            if let Some(v) = v {
                loan.push(int(*v));
            }
            false
        }
        ArrOp::MakeVecTruncate(n) => {
            arr.make_vec().truncate(*n);
            false
        }
        ArrOp::MakeVecRetainEven => {
            arr.make_vec()
                .retain(|v| matches!(v, OwnedValue::Int(n) if n % 2 == 0));
            false
        }
        ArrOp::DerefMutWrite(i, v) => {
            let slice: &mut [OwnedValue] = arr;
            if let (Some(slot), Some(v)) = (slice.get_mut(*i), v) {
                *slot = int(*v);
            }
            false
        }
        ArrOp::IterMutAdd(n) => {
            for v in &mut *arr {
                if let OwnedValue::Int(x) = v {
                    *x += *n;
                }
            }
            false
        }
        ArrOp::AsArrayMutPush(v) => {
            let mut value = OwnedValue::Array(std::mem::take(arr));
            {
                let mut loan = value.as_array_mut().expect("an array");
                if let Some(v) = v {
                    loan.push(int(*v));
                }
            }
            let OwnedValue::Array(back) = value else {
                unreachable!()
            };
            *arr = back;
            false
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn array_ops_invalidate_or_keep_the_source(
        init in prop::collection::vec(-5i64..5, 0..8),
        steps in prop::collection::vec((arr_op(), any::<bool>(), any::<bool>()), 1..24),
    ) {
        let mut arr: ArrayVec = init.into_iter().map(int).collect();
        let mut srcs = Vec::new();
        for (n, (op, attach, keep_sibling)) in steps.into_iter().enumerate() {
            let src = fresh_src(n as u32);
            srcs.push(Rc::clone(&src));
            if attach {
                arr.set_source(Rc::clone(&src));
            }
            let had = arr.source().cloned();
            let before = arr.to_vec();
            let sibling = keep_sibling.then(|| arr.clone());

            if let ArrOp::Slice(a, b) = op {
                let r = clamp_range(a, b, arr.len());
                let whole = r.start == 0 && r.end == arr.len();
                let out = arr.slice(r.clone());
                prop_assert_eq!(&out[..], &before[r]);
                if whole {
                    prop_assert_eq!(out.source(), had.as_ref(), "whole-window slice keeps the source");
                } else {
                    prop_assert!(out.source().is_none(), "a proper sub-slice drops the source");
                }
                prop_assert_eq!(arr.source(), had.as_ref(), "slice leaves its receiver alone");
                continue;
            }
            if let ArrOp::SliceOfSlice(a, b, c, d) = op {
                let outer = clamp_range(a, b, arr.len());
                let inner = clamp_range(c, d, outer.len());
                let composed = outer.start + inner.start..outer.start + inner.end;
                let whole = composed.start == 0 && composed.end == arr.len();
                let out = arr.slice_of_slice(outer, inner);
                prop_assert_eq!(&out[..], &before[composed]);
                if whole {
                    prop_assert_eq!(out.source(), had.as_ref(), "a whole-window slice of a slice keeps the source");
                } else {
                    prop_assert!(out.source().is_none(), "a proper sub-slice of a slice drops the source");
                }
                prop_assert_eq!(arr.source(), had.as_ref(), "slice_of_slice leaves its receiver alone");
                continue;
            }

            let preserving = apply_arr(&mut arr, &op);
            let after = arr.to_vec();
            if preserving {
                prop_assert_eq!(&after, &before, "{:?} is whitelisted but changed the value", op);
                prop_assert_eq!(arr.source(), had.as_ref(), "{:?} must keep the source", op);
            } else {
                prop_assert!(
                    arr.source().is_none(),
                    "{:?} must clear the source (value changed: {})",
                    op,
                    after != before
                );
            }
            if let Some(sibling) = sibling {
                prop_assert_eq!(&sibling[..], &before[..], "a sibling's value is untouched");
                prop_assert_eq!(sibling.source(), had.as_ref(), "a sibling's source is untouched");
            }
        }
        drop(arr);
        for (n, src) in srcs.iter().enumerate() {
            prop_assert_eq!(Rc::strong_count(src), 1, "source {} leaked a handle", n);
        }
    }
}

// ---------------------------------------------------------------------------
// Objects
// ---------------------------------------------------------------------------

const KEYS: [&str; 4] = ["a", "b", "c", "d"];

#[derive(Debug, Clone)]
enum ObjOp {
    ShareKey(usize),
    PromoteKeys,
    OwnKeys,
    Collapse,
    PushOccurrence(usize, i64),
    /// `shadow_replaced(slot % len, old)` straight on the sourced map, so its
    /// own `clear_source` is the one under test (a no-op on an empty map).
    ShadowReplaced(usize, i64),
    FirstOccurrenceMut(usize, Option<i64>),
    GetMut(usize, Option<i64>),
    GetIndexMut(usize, Option<i64>),
    IterMut(Option<i64>),
    ValuesMut(Option<i64>),
    GetFullMut(usize, Option<i64>),
    GetKeyValueMut(usize, Option<i64>),
    FirstMut(Option<i64>),
    LastMut(Option<i64>),
    Insert(usize, i64),
    InsertShared(usize, i64),
    /// `entry(key)`, then write `Some` through it (occupied: `insert`,
    /// vacant: `insert`).
    Entry(usize, Option<i64>),
    ShiftRemove(usize),
    SwapRemove(usize),
    RetainNot(usize),
    Clear,
    /// `DerefMut` to the `FieldMap`, inserting `Some`.
    DerefMutInsert(usize, Option<i64>),
    Extend(Vec<(usize, i64)>),
    /// `IntoIterator for &mut`, writing `Some` into every value.
    IntoIterMut(Option<i64>),
    /// `OwnedValue::as_object_mut`, then `insert`.
    AsObjectMutInsert(usize, i64),
}

fn key() -> impl Strategy<Value = usize> {
    0usize..KEYS.len()
}

fn val() -> impl Strategy<Value = Option<i64>> {
    prop::option::of(-5i64..5)
}

fn obj_op() -> impl Strategy<Value = ObjOp> {
    prop_oneof![
        (0usize..5).prop_map(ObjOp::ShareKey),
        Just(ObjOp::PromoteKeys),
        Just(ObjOp::OwnKeys),
        Just(ObjOp::Collapse),
        (key(), -5i64..5).prop_map(|(k, v)| ObjOp::PushOccurrence(k, v)),
        (0usize..5, -5i64..5).prop_map(|(s, v)| ObjOp::ShadowReplaced(s, v)),
        (key(), val()).prop_map(|(k, v)| ObjOp::FirstOccurrenceMut(k, v)),
        (key(), val()).prop_map(|(k, v)| ObjOp::GetMut(k, v)),
        (0usize..5, val()).prop_map(|(i, v)| ObjOp::GetIndexMut(i, v)),
        val().prop_map(ObjOp::IterMut),
        val().prop_map(ObjOp::ValuesMut),
        (key(), val()).prop_map(|(k, v)| ObjOp::GetFullMut(k, v)),
        (key(), val()).prop_map(|(k, v)| ObjOp::GetKeyValueMut(k, v)),
        val().prop_map(ObjOp::FirstMut),
        val().prop_map(ObjOp::LastMut),
        (key(), -5i64..5).prop_map(|(k, v)| ObjOp::Insert(k, v)),
        (key(), -5i64..5).prop_map(|(k, v)| ObjOp::InsertShared(k, v)),
        (key(), val()).prop_map(|(k, v)| ObjOp::Entry(k, v)),
        key().prop_map(ObjOp::ShiftRemove),
        key().prop_map(ObjOp::SwapRemove),
        key().prop_map(ObjOp::RetainNot),
        Just(ObjOp::Clear),
        (key(), val()).prop_map(|(k, v)| ObjOp::DerefMutInsert(k, v)),
        prop::collection::vec((key(), -5i64..5), 0..3).prop_map(ObjOp::Extend),
        val().prop_map(ObjOp::IntoIterMut),
        (key(), -5i64..5).prop_map(|(k, v)| ObjOp::AsObjectMutInsert(k, v)),
    ]
}

/// Everything an object's value is in yq mode: its occurrences in order
/// (shadowed repeats included), not just the collapsed view.
fn snapshot(m: &ObjectMap) -> Vec<(String, OwnedValue)> {
    m.occurrences()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn write(slot: Option<&mut OwnedValue>, v: Option<i64>) {
    if let (Some(slot), Some(v)) = (slot, v) {
        *slot = int(v);
    }
}

/// Apply `op` to `map`; `true` when the op is whitelisted as preserving the
/// value (and so must keep the source).
fn apply_obj(map: &mut ObjectMap, op: &ObjOp) -> bool {
    let name = |i: &usize| KEYS[*i];
    match op {
        ObjOp::ShareKey(pos) => {
            let _ = map.share_key(*pos);
            true
        }
        ObjOp::PromoteKeys => {
            map.promote_keys();
            true
        }
        ObjOp::OwnKeys => {
            map.own_keys();
            true
        }
        ObjOp::Collapse => {
            let shadow_free = !map.has_shadows();
            map.collapse();
            shadow_free
        }
        ObjOp::PushOccurrence(i, v) => {
            map.push_occurrence(name(i).into(), int(*v));
            false
        }
        ObjOp::ShadowReplaced(slot, v) => {
            // Only `shadow_replaced` itself may clear here: the shadowed value
            // is a fresh one, not taken out through a `&mut` accessor that
            // would clear the source first.
            if map.is_empty() {
                return true;
            }
            let slot = slot % map.len();
            map.shadow_replaced(slot, int(*v));
            false
        }
        ObjOp::FirstOccurrenceMut(i, v) => {
            write(map.first_occurrence_mut(name(i)), *v);
            false
        }
        ObjOp::GetMut(i, v) => {
            write(map.get_mut(name(i)), *v);
            false
        }
        ObjOp::GetIndexMut(i, v) => {
            write(map.get_index_mut(*i).map(|(_, v)| v), *v);
            false
        }
        ObjOp::IterMut(v) => {
            for (_, slot) in map.iter_mut() {
                write(Some(slot), *v);
            }
            false
        }
        ObjOp::ValuesMut(v) => {
            for slot in map.values_mut() {
                write(Some(slot), *v);
            }
            false
        }
        ObjOp::GetFullMut(i, v) => {
            write(map.get_full_mut(name(i)).map(|(_, _, v)| v), *v);
            false
        }
        ObjOp::GetKeyValueMut(i, v) => {
            write(map.get_key_value_mut(name(i)).map(|(_, v)| v), *v);
            false
        }
        ObjOp::FirstMut(v) => {
            write(map.first_mut().map(|(_, v)| v), *v);
            false
        }
        ObjOp::LastMut(v) => {
            write(map.last_mut().map(|(_, v)| v), *v);
            false
        }
        ObjOp::Insert(i, v) => {
            map.insert(name(i).into(), int(*v));
            false
        }
        ObjOp::InsertShared(i, v) => {
            map.insert_shared(name(i).into(), int(*v));
            false
        }
        ObjOp::Entry(i, v) => {
            match (map.entry(name(i).into()), v) {
                (ObjectMapEntry::Occupied(mut e), Some(v)) => {
                    e.insert(int(*v));
                }
                (ObjectMapEntry::Vacant(e), Some(v)) => {
                    e.insert(int(*v));
                }
                _ => {}
            }
            false
        }
        ObjOp::ShiftRemove(i) => {
            map.shift_remove(name(i));
            false
        }
        ObjOp::SwapRemove(i) => {
            map.swap_remove(name(i));
            false
        }
        ObjOp::RetainNot(i) => {
            map.retain(|key, _| key != name(i));
            false
        }
        ObjOp::Clear => {
            map.clear();
            false
        }
        ObjOp::DerefMutInsert(i, v) => {
            let fields: &mut succinctly::jq::FieldMap<OwnedValue> = map;
            if let Some(v) = v {
                fields.insert(name(i).into(), int(*v));
            }
            false
        }
        ObjOp::Extend(kvs) => {
            map.extend(kvs.iter().map(|(i, v)| (name(i).to_string(), int(*v))));
            false
        }
        ObjOp::IntoIterMut(v) => {
            for (_, slot) in &mut *map {
                write(Some(slot), *v);
            }
            false
        }
        ObjOp::AsObjectMutInsert(i, v) => {
            let mut value = OwnedValue::Object(std::mem::take(map));
            value
                .as_object_mut()
                .expect("an object")
                .insert(name(i).into(), int(*v));
            let OwnedValue::Object(back) = value else {
                unreachable!()
            };
            *map = back;
            false
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn object_ops_invalidate_or_keep_the_source(
        init in prop::collection::vec((key(), -5i64..5), 0..6),
        steps in prop::collection::vec((obj_op(), any::<bool>(), any::<bool>()), 1..24),
    ) {
        // Built with `push_occurrence`, so a repeated key starts out shadowed.
        let mut m = ObjectMap::new();
        for (i, v) in init {
            m.push_occurrence(KEYS[i].into(), int(v));
        }
        let mut srcs = Vec::new();
        for (n, (op, attach, keep_sibling)) in steps.into_iter().enumerate() {
            let src = fresh_src(n as u32);
            srcs.push(Rc::clone(&src));
            if attach {
                m.set_source(Rc::clone(&src));
            }
            let had = m.source().cloned();
            let had_shadows = m.has_shadows();
            let before = snapshot(&m);
            let sibling = keep_sibling.then(|| m.clone());

            let preserving = apply_obj(&mut m, &op);
            let after = snapshot(&m);
            if preserving {
                prop_assert_eq!(&after, &before, "{:?} is whitelisted but changed the value", op);
                prop_assert_eq!(m.has_shadows(), had_shadows);
                prop_assert_eq!(m.source(), had.as_ref(), "{:?} must keep the source", op);
            } else {
                prop_assert!(
                    m.source().is_none(),
                    "{:?} must clear the source (value changed: {})",
                    op,
                    after != before
                );
            }
            if let Some(sibling) = sibling {
                prop_assert_eq!(snapshot(&sibling), before, "a sibling's value is untouched");
                prop_assert_eq!(sibling.source(), had.as_ref(), "a sibling's source is untouched");
            }
        }
        drop(m);
        for (n, src) in srcs.iter().enumerate() {
            prop_assert_eq!(Rc::strong_count(src), 1, "source {} leaked a handle", n);
        }
    }
}
