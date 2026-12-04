//! Correctness-at-depth pinning for `..`/`recurse` path resolution (#661).
//!
//! De-risk step for #626 (threading a `Cow<'a, OwnedValue>` lifetime through
//! `PathBranch`/`resolve_node` in `src/jq/eval.rs` to kill the O(subtree)
//! clone-per-node cost in `resolve_recursive_descent_sink`/`resolve_recurse_sink`).
//! Every existing recurse/`..` golden fixture nests three levels deep at
//! most, so nothing today would catch a lifetime bug that only corrupts or
//! truncates output once recursion goes deeper than a handful of frames.
//! This drives both code paths #626 touches to depth 300 and asserts their
//! exact, independently-derived output.
//!
//! Depth 300 is chosen deliberately beyond what real jq's own JSON parser
//! accepts (jq-1.7.1 raises "Exceeds depth limit for parsing" around depth
//! ~128 on this document shape), so this is a pure internal correctness pin
//! against a programmatically-derived expected value, not an oracle
//! comparison — there is no jq to compare against at this depth.
//!
//! No timing assertion: correctness only. See `benches/jq_recurse_depth_bench.rs`
//! for the depth-scaling *timing* benchmark this issue also adds.
//!
//! These call `eval_full`, not `eval`: since #3457 the public `eval` is the generic
//! evaluator, where `path(..)`/`path(recurse)` materialize the document and stop at
//! nesting depth 256 (#3429), so it would not reach the code #626 touches. The public entry's own depth behaviour is pinned in
//! `tests/jq_library_eval_nesting_depth_tests.rs`.
//!
//! Since #8330 `eval_full` refuses in jq mode a document jq's parser refuses (this one, 300
//! objects deep), before the program runs. The two tests that reach #626's code therefore walk
//! the document twice: in jq mode through `eval_full_prechecked`, the entry `succinctly jq` calls
//! after its own check, and under yq's semantics through `eval_full`, as the third test already
//! did (yq mode is not held to jq's parse limit). The jq-mode refusal of `eval_full` is pinned at
//! the end.
//!
//! Run with: cargo test --test jq_recurse_depth_tests

use succinctly::jq::{
    eval_full, eval_full_prechecked, parse, parse_with_mode_and_extensions, JqSemantics,
    OwnedValue, ParserMode, QueryResult, YqSemantics,
};
use succinctly::json::JsonIndex;

/// jq's parse refusal of `linear_nest(DEPTH)`: objects hold two entries of jq's parse stack, so
/// the 129th is refused (#8330).
const REFUSED: &str = "Exceeds depth limit for parsing at line 1, column 641";

/// Deep enough to exercise many recursion frames; see module doc for why this
/// exceeds jq's own parser depth limit.
const DEPTH: usize = 300;

/// `{"k":{"k":...{}...}}`, `depth` levels of `"k"` nesting, terminating in `{}`.
fn linear_nest(depth: usize) -> String {
    format!("{}{{}}{}", "{\"k\":".repeat(depth), "}".repeat(depth))
}

/// The paths `path(..)`/`path(recurse(...))` visit on `linear_nest(depth)`,
/// derived independently of any evaluator: the root (`[]`), then one more
/// `"k"` per level down to the innermost `{}`.
fn expected_paths(depth: usize) -> Vec<String> {
    (0..=depth)
        .map(|i| format!("[{}]", vec!["\"k\""; i].join(",")))
        .collect()
}

/// Run `filter` against `json` through eval.rs's own evaluator (`eval_full`, under yq's
/// semantics: see the module doc) and render each output path with `OwnedValue::to_json`,
/// matching the `expected_paths` string shape above.
fn run_paths(json: &str, filter: &str) -> Vec<String> {
    let bytes = json.as_bytes();
    let index = JsonIndex::build(bytes);
    let cursor = index.root(bytes);
    let expr = parse(filter).expect("parse failed");
    let result: QueryResult<Vec<u64>> = eval_full::<Vec<u64>, YqSemantics>(&expr, cursor);
    assert!(
        !result.is_error(),
        "`{filter}` errored on the depth-{DEPTH} document: {result:?}"
    );
    result
        .collect_owned::<YqSemantics>()
        .iter()
        .map(OwnedValue::to_json)
        .collect()
}

/// [`run_paths`] in jq mode, through `eval_full_prechecked`: the walk `succinctly jq` runs once
/// its own check has passed a document, reached here on one that check would refuse.
fn run_paths_jq(json: &str, filter: &str) -> Vec<String> {
    let bytes = json.as_bytes();
    let index = JsonIndex::build(bytes);
    let expr = parse(filter).expect("parse failed");
    let result: QueryResult<Vec<u64>> =
        eval_full_prechecked::<Vec<u64>, JqSemantics>(&expr, index.root(bytes));
    assert!(
        !result.is_error(),
        "`{filter}` errored on the depth-{DEPTH} document in jq mode: {result:?}"
    );
    result
        .collect_owned::<JqSemantics>()
        .iter()
        .map(OwnedValue::to_json)
        .collect()
}

/// Bare `..` — the `resolve_recursive_descent_sink` path.
#[test]
fn recursive_descent_correct_at_depth() {
    let json = linear_nest(DEPTH);
    assert_eq!(run_paths(&json, "path(..)"), expected_paths(DEPTH));
    assert_eq!(run_paths_jq(&json, "path(..)"), expected_paths(DEPTH));
}

/// Bare `recurse` — shares `resolve_recursive_descent_sink` with `..` (per the
/// dispatch comment in `resolve_node_sink`), pinned separately in case a
/// future refactor splits the two.
#[test]
fn bare_recurse_correct_at_depth() {
    let json = linear_nest(DEPTH);
    assert_eq!(run_paths(&json, "path(recurse)"), expected_paths(DEPTH));
    assert_eq!(run_paths_jq(&json, "path(recurse)"), expected_paths(DEPTH));
}

/// `recurse(f; cond)` — the `resolve_recurse_sink` stack-based path. `cond` stops
/// exactly at the `{}` leaf (its `.k` is `null`, not a map), producing the
/// same path set as the bare form on this document.
///
/// Under yq's semantics, where `type` of a map is `!!map`: since #5233 a jq program with this path target runs
/// on the path-mode interpreter even through `eval_full`, and that interpreter
/// materializes the document, which stops at 256 levels (jq 1.7.1 rejects the
/// document outright). yq still resolves it here.
#[test]
fn parameterized_recurse_correct_at_depth() {
    let json = linear_nest(DEPTH);
    let bytes = json.as_bytes();
    let index = JsonIndex::build(bytes);
    let expr =
        parse_with_mode_and_extensions(r#"path(recurse(.k; type=="!!map"))"#, ParserMode::Yq, true)
            .expect("parse failed");
    let result: QueryResult<Vec<u64>> =
        eval_full::<Vec<u64>, YqSemantics>(&expr, index.root(bytes));
    assert!(
        !result.is_error(),
        "errored on the depth-{DEPTH} document: {result:?}"
    );
    let paths: Vec<String> = result
        .collect_owned::<YqSemantics>()
        .iter()
        .map(OwnedValue::to_json)
        .collect();
    assert_eq!(paths, expected_paths(DEPTH));
}

/// In jq mode `eval_full` refuses the document before the program runs, as jq 1.7.1 does
/// (#8330).
#[test]
fn jq_mode_refuses_the_document_8330() {
    let json = linear_nest(DEPTH);
    let bytes = json.as_bytes();
    let index = JsonIndex::build(bytes);
    for filter in ["path(..)", "path(recurse)", "."] {
        let expr = parse(filter).expect("parse failed");
        match eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(bytes)) {
            QueryResult::Error(e) => {
                assert!(e.is_decode_failure(), "{filter}: {e:?}");
                assert_eq!(e.message, REFUSED, "{filter}");
            }
            other => panic!("{filter}: expected jq's parse refusal, got {other:?}"),
        }
    }
}
