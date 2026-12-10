//! #8570: when `map(f) | .[0]` and `map(f) | first` drain every element in jq mode, they keep
//! only the first result and discard the rest, so peak live heap memory stays O(1) in the array
//! length `N` (whereas materializing the array grows linearly with `N`).
//!
//! `scripts/perf-guard.py` counts instructions, not RSS, so this test pins the O(1)-memory
//! property directly with a thread-gated peak-live-bytes allocator (`tests/common/counting_alloc.rs`).

#[path = "common/counting_alloc.rs"]
mod counting_alloc;

use counting_alloc::{count_peak_live_bytes, Counting};
use succinctly::jq::eval_generic::{eval_with_cursor_using, GenericResult};
use succinctly::jq::{parse, JqSemantics, OwnedValue};
use succinctly::json::JsonIndex;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn number_array(n: usize) -> String {
    let items: Vec<String> = (0..n).map(|i| i.to_string()).collect();
    format!("[{}]", items.join(","))
}

fn peak_bytes_of(query: &str, json: &str) -> (usize, OwnedValue) {
    let bytes = json.as_bytes();
    let index = JsonIndex::build(bytes);
    let root = index.root(bytes);
    let expr = parse(query).expect("parse");

    // Warm up once outside the counting window so lazy statics don't skew the small-N baseline.
    let warmup = eval_with_cursor_using::<JqSemantics, _>(&expr, root)
        .into_owned::<JqSemantics>()
        .expect("warmup ok")
        .expect("warmup value");

    let (peak, value) = count_peak_live_bytes(|| {
        let result = eval_with_cursor_using::<JqSemantics, _>(&expr, root);
        match result {
            GenericResult::LazySeq(seq) => seq.materialize_atomic::<JqSemantics>().expect("ok"),
            other => other
                .into_owned::<JqSemantics>()
                .expect("ok")
                .expect("value"),
        }
    });
    assert_eq!(value, warmup, "{query}: repeat evaluation must agree");
    (peak, value)
}

#[test]
fn map_first_drains_in_o1_memory_8570() {
    let small = number_array(200);
    let large = number_array(20_000);

    // Positive control: materializing `map({a: .})` grows linearly with N (100x more elements ->
    // well over 20x peak live bytes).
    let (eager_small, _) = peak_bytes_of("map({a: .})", &small);
    let (eager_large, _) = peak_bytes_of("map({a: .})", &large);
    assert!(
        eager_large > eager_small * 20,
        "positive control did not grow linearly: small={eager_small}, large={eager_large}"
    );

    // Non-inert `map(f) | .[0]` and `map(f) | first` run every element (each `{a: .}` allocates an
    // object, and `. + 1` produces owned ints) while keeping peak live bytes bounded independent
    // of N (well under 2x small + 4 KiB slack, and far below the materialized array).
    for (query, want_int) in [
        ("map(. + 1) | .[0]", Some(1)),
        ("map(. + 1) | first", Some(1)),
        ("map({a: .}) | .[0]", None),
        ("map({a: .}) | first", None),
    ] {
        let (peak_small, val_small) = peak_bytes_of(query, &small);
        let (peak_large, val_large) = peak_bytes_of(query, &large);
        assert_eq!(val_small, val_large, "{query}");
        if let Some(n) = want_int {
            assert_eq!(val_large, OwnedValue::Int(n), "{query}");
        }
        assert!(
            peak_large <= peak_small.saturating_mul(2) + 4096,
            "{query} peak live bytes grew with N: small={peak_small}, large={peak_large} (eager_large={eager_large})"
        );
        assert!(
            peak_large * 20 < eager_large,
            "{query} peak live bytes ({peak_large}) not O(1) vs eager ({eager_large})"
        );
    }
}
