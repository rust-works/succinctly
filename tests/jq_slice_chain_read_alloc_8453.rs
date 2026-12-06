//! A slice followed by an index read with navigation after it (`.a[1:] | .[0].id`) converts the
//! one element the read names, not the whole slice (#8453).
//!
//! The fused slice read (#4195, #4406, #8438 for yq's computed bound) answers `.a[1:] | .[0]` from
//! the slice's range, so `.a[1:] | .[0] | .id` never built the slice; `.a[1:] | .[0].id`, whose
//! read is the one nested stage `.[0].id`, did, and on a 20 MB document of 600,000 `{id, name}`
//! items peaked at 324 MB where its unchained twin peaks at 75 MB (yq mode; 318 MB against 36 MB in
//! jq mode, 7950X).
//!
//! The assertion is on allocator calls, which a peak RSS only shadows: each chained spelling over
//! a document of `N` objects makes no more calls than its unchained twin, plus a few for a step of
//! its own, where building the slice is at least two calls per element. Each row is measured
//! through the generic evaluator's streaming entry in both modes and, in jq mode, through
//! `eval_full`, `eval.rs`'s value route. Counting is gated to the calling thread
//! (`tests/common/counting_alloc.rs`), so the harness's other threads, and other tests in this
//! file, cannot add to the window.

#[path = "common/counting_alloc.rs"]
mod counting_alloc;
use counting_alloc::{allocations_value_route, measure, Counting};

use succinctly::jq::eval_generic::{eval_each_with_cursor_using, GenericResult};
use succinctly::jq::{parse_with_mode, EvalSemantics, JqSemantics, ParserMode, YqSemantics};
use succinctly::json::JsonIndex;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const N: usize = 4_000;

/// Allocator calls the chained spelling may make beyond its twin's, whatever `N` is: its steps run
/// as stages of their own over the converted element (yq's `.[0].b.c[1]` measures 67 calls against
/// its twin's 22), where a built slice is at least two calls per element past it (52,031 against 15
/// for `.a[1:] | .[0].id` before #8453).
const SLACK: usize = 64;

/// `{"a": [{"id": 0, "name": "item0", "b": {"c": [0, 1]}}, ...]}` with `N` elements.
fn document() -> String {
    let items: Vec<String> = (0..N)
        .map(|i| format!(r#"{{"id":{i},"name":"item{i}","b":{{"c":[{i},1]}}}}"#))
        .collect();
    format!(r#"{{"a":[{}],"k":1}}"#, items.join(","))
}

/// Allocator calls one evaluation of `query` makes over `json` through the streaming entry, in the
/// mode `S` and `mode` name, after one warm-up run outside the window. The query must answer one
/// value.
fn streaming<S: EvalSemantics>(query: &str, mode: ParserMode, json: &str) -> usize {
    let bytes = json.as_bytes();
    let index = JsonIndex::build(bytes);
    let root = index.root(bytes);
    let expr = parse_with_mode(query, mode).expect("parse");
    let (calls, outputs) = measure(
        || {
            let mut outputs = 0usize;
            let escaped = eval_each_with_cursor_using::<S, _>(&expr, root, &mut |result| {
                match result {
                    GenericResult::None => {}
                    GenericResult::Error(e) => panic!("`{query}` failed: {e:?}"), // patchcov: coverage tolerate-line reason="unreachable: every row answers one value; the test's own failure message (#8453)"
                    _ => outputs += 1,
                }
                true
            });
            assert!(escaped.is_none(), "`{query}` ended early: {escaped:?}");
            outputs
        },
        |outputs| outputs,
    );
    assert_eq!(outputs, 1, "{query}");
    calls
}

/// `(chained, unchained twin)`: the same read, the twin already fused before #8453.
const PAIRS: &[(&str, &str)] = &[
    (".a[1:] | .[0].id", ".a[1:] | .[0] | .id"),
    (".a[1:] | .[-1].name", ".a[1:] | .[-1] | .name"),
    (".a[2:] | .[0].b.c[1]", ".a[2:] | .[0] | .b.c[1]"),
    (".a[:-1] | .[5][\"id\"]", ".a[:-1] | .[5] | .[\"id\"]"),
    (".a[1:]? | .[0]?.id", ".a[1:]? | .[0]? | .id"),
];

#[test]
fn a_chained_read_after_a_slice_converts_one_element_8453() {
    let json = document();
    for mode in [ParserMode::Jq, ParserMode::Yq] {
        // yq's computed bound reads the array (#8438), jq's the input.
        let computed = match mode {
            ParserMode::Jq => (".a[.k:] | .[0].id", ".a[.k:] | .[0] | .id"),
            _ => (
                ".a[(length - 3999):] | .[0].id",
                ".a[(length - 3999):] | .[0] | .id",
            ),
        };
        for &(chained, twin) in PAIRS.iter().chain([&computed]) {
            let (got, bound) = match mode {
                ParserMode::Jq => (
                    streaming::<JqSemantics>(chained, mode, &json),
                    streaming::<JqSemantics>(twin, mode, &json),
                ),
                _ => (
                    streaming::<YqSemantics>(chained, mode, &json),
                    streaming::<YqSemantics>(twin, mode, &json),
                ),
            };
            assert!(
                got <= bound + SLACK && got < N,
                "{chained} ({mode:?}): {got} allocator calls against {bound} for {twin}"
            );
        }
    }
}

/// Numeric reads of the same shapes through `eval.rs`'s value route (`eval_full`), which answers a
/// number only when it is owned, hence the `+ 0` after each read.
#[test]
fn a_chained_read_after_a_slice_converts_one_element_on_the_value_route_8453() {
    let json = document();
    for (chained, twin) in [
        (".a[1:] | .[0].id", ".a[1:] | .[0] | .id"),
        (".a[1:] | .[-1].id", ".a[1:] | .[-1] | .id"),
        (".a[2:] | .[0].b.c[1]", ".a[2:] | .[0] | .b.c[1]"),
        (".a[:-1] | .[5][\"id\"]", ".a[:-1] | .[5] | .[\"id\"]"),
        (".a[1:]? | .[0]?.id", ".a[1:]? | .[0]? | .id"),
        (".a[.k:] | .[0].id", ".a[.k:] | .[0] | .id"),
    ] {
        let (got, answer) = allocations_value_route(&format!("{chained} | . + 0"), &json);
        let (bound, twin_answer) = allocations_value_route(&format!("{twin} | . + 0"), &json);
        assert_eq!(answer, twin_answer, "{chained}");
        assert!(
            got <= bound + SLACK && got < N,
            "{chained}: {got} allocator calls against {bound} for {twin}"
        );
    }
}
