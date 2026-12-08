//! Tearing down a deeply nested [`OwnedValue`] allocates nothing on the heap (#8129).
//!
//! Iterative teardown previously pushed every unique container child onto a `Vec<OwnedValue>`
//! worklist and popped LIFO, so right-leaning spines such as `[[$x], .]` and `{a: [$x], b: .}`
//! piled every sibling container onto the worklist before freeing any of them and spiked peak
//! memory past the call machine's limit. Intrusive parent links store the parent in the slot just
//! vacated by each popped child, so dropping any deep or wide shape makes zero allocator calls.

#[path = "common/counting_alloc.rs"]
mod counting_alloc;

use counting_alloc::{count_allocations, Counting};
use succinctly::jq::{ArrayVec, ObjectMap, OwnedValue};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Deeper than `drop_depth::LIMIT` (256) so every shape runs the iterative teardown.
const DEPTH: usize = 50_000;

fn leaf(sentinel: &OwnedValue) -> OwnedValue {
    OwnedValue::array_from(vec![sentinel.clone()])
}

fn make_balanced(depth: usize, sentinel: &OwnedValue) -> OwnedValue {
    if depth == 0 {
        leaf(sentinel)
    } else {
        OwnedValue::array_from(vec![
            make_balanced(depth - 1, sentinel),
            make_balanced(depth - 1, sentinel),
        ])
    }
}

fn assert_zero_alloc_drop(
    label: &str,
    value: OwnedValue,
    sentinel: &ArrayVec,
    base_handles: usize,
) {
    let (allocs, ()) = count_allocations(|| drop(value));
    assert_eq!(allocs, 0, "{label}: teardown allocated {allocs} time(s)");
    assert_eq!(
        sentinel.handles(),
        base_handles,
        "{label}: every leaf handle was released"
    );
}

#[test]
fn tearing_down_deep_values_makes_zero_heap_allocations_8129() {
    let sentinel_arr = ArrayVec::from_array([OwnedValue::Int(0)]);
    let sentinel = OwnedValue::Array(sentinel_arr.clone());
    let base_handles = sentinel_arr.handles();

    // Warm up the thread-local `drop_depth` cell once outside any counting window.
    drop(OwnedValue::array_from(vec![OwnedValue::Int(1)]));

    // 1. Right-leaning array spine `[[$x], .]` (the #8129 repro shape).
    let mut right = OwnedValue::Null;
    for _ in 0..DEPTH {
        right = OwnedValue::array_from(vec![leaf(&sentinel), right]);
    }
    assert_zero_alloc_drop(
        "right-leaning array spine [[$x], .]",
        right,
        &sentinel_arr,
        base_handles,
    );

    // 2. Left-leaning array spine `[., [$x]]`.
    let mut left = OwnedValue::Null;
    for _ in 0..DEPTH {
        left = OwnedValue::array_from(vec![left, leaf(&sentinel)]);
    }
    assert_zero_alloc_drop(
        "left-leaning array spine [., [$x]]",
        left,
        &sentinel_arr,
        base_handles,
    );

    // 3. Middle-leaning array spine `[[$x], ., [$x]]`.
    let mut middle = OwnedValue::Null;
    for _ in 0..DEPTH {
        middle = OwnedValue::array_from(vec![leaf(&sentinel), middle, leaf(&sentinel)]);
    }
    assert_zero_alloc_drop(
        "middle-leaning array spine [[$x], ., [$x]]",
        middle,
        &sentinel_arr,
        base_handles,
    );

    // 4. Right-leaning object spine `{a: [$x], b: .}`.
    let mut obj_right = OwnedValue::Null;
    for _ in 0..DEPTH {
        obj_right = OwnedValue::object_from([
            ("a".to_string(), leaf(&sentinel)),
            ("b".to_string(), obj_right),
        ]);
    }
    assert_zero_alloc_drop(
        "right-leaning object spine {a: [$x], b: .}",
        obj_right,
        &sentinel_arr,
        base_handles,
    );

    // 5. Deep large-object spine (>16 fields, exercising FieldMap::Repr::Large).
    let mut large_obj = OwnedValue::Null;
    for _ in 0..2_000 {
        let mut map = ObjectMap::new();
        for i in 0..20 {
            map.insert(format!("k{i}"), OwnedValue::Int(i));
        }
        map.insert("leaf".to_string(), leaf(&sentinel));
        map.insert("next".to_string(), large_obj);
        large_obj = OwnedValue::Object(map);
    }
    assert_zero_alloc_drop("large-object spine", large_obj, &sentinel_arr, base_handles);

    // 6. Deep shadowed-object spine (multiple shadows + container map entry).
    let mut shadowed = OwnedValue::Null;
    for _ in 0..10_000 {
        let mut map = ObjectMap::new();
        map.insert("k".to_string(), leaf(&sentinel));
        map.push_occurrence("k".to_string(), shadowed);
        map.push_occurrence("k".to_string(), leaf(&sentinel));
        shadowed = OwnedValue::Object(map);
    }
    assert_zero_alloc_drop(
        "shadowed-object spine",
        shadowed,
        &sentinel_arr,
        base_handles,
    );

    // 7. Wide array of containers nested past `drop_depth::LIMIT`.
    let mut wide = OwnedValue::array_from((0..50_000).map(|_| leaf(&sentinel)).collect::<Vec<_>>());
    for _ in 0..300 {
        wide = OwnedValue::array_from(vec![wide]);
    }
    assert_zero_alloc_drop(
        "wide array past drop_depth::LIMIT",
        wide,
        &sentinel_arr,
        base_handles,
    );

    // 8. Balanced binary tree nested past `drop_depth::LIMIT`.
    let mut balanced = make_balanced(12, &sentinel);
    for _ in 0..300 {
        balanced = OwnedValue::array_from(vec![balanced]);
    }
    assert_zero_alloc_drop(
        "balanced binary tree past drop_depth::LIMIT",
        balanced,
        &sentinel_arr,
        base_handles,
    );

    // 9. Sliced windows hiding deep unique chains outside the visible window.
    let mut windowed = OwnedValue::Null;
    for _ in 0..4_000 {
        let arr = ArrayVec::from(vec![leaf(&sentinel), windowed, leaf(&sentinel)]).slice(1..2);
        windowed = OwnedValue::Array(arr);
    }
    assert_zero_alloc_drop("windowed spine", windowed, &sentinel_arr, base_handles);

    // 10. Deep chain where each outer object shares its `shadows` side list
    // with the previous object stored inside its own `map`.
    let mut prev = ObjectMap::new();
    prev.insert("s".to_string(), leaf(&sentinel));
    prev.push_occurrence("s".to_string(), OwnedValue::Int(0));
    for _ in 0..10_000 {
        let mut next = ObjectMap::new();
        next.insert("s".to_string(), OwnedValue::Object(prev));
        next.push_occurrence("s".to_string(), leaf(&sentinel));
        let mut outer = next.clone();
        outer.insert("k".to_string(), OwnedValue::Object(next));
        prev = outer;
    }
    assert_zero_alloc_drop(
        "nested shared-shadows-in-map chain",
        OwnedValue::Object(prev),
        &sentinel_arr,
        base_handles,
    );
}
