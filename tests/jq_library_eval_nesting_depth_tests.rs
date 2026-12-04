//! #2627: a library embedder calling `succinctly::jq::eval` directly (no
//! CLI, no `catch_unwind`) must never see a raw panic on a >256-deep
//! document, even for a filter whose own operand doesn't need path context.
//!
//! `eval::eval`'s own top-level gate (`needs_path_context`) routes a whole
//! expression through `eval_generic` only when *some* part of it needs path
//! context (`key`/`parent`/`path`/...). A bare `. and true`/`. + 1` on its
//! own therefore never reaches `eval_generic`'s internal materialization
//! through the public API -- but a pipe that combines a path-context need
//! with an otherwise-ungated sub-expression does, and once inside
//! `eval_generic`, that sub-expression's own `needs_path_context` gate can
//! independently be `false`, sending it to the same wildcard/ambient bridge
//! `tests/jq_cli_tests.rs`'s `test_boolean_wildcard_bridge_over_depth_
//! document_reports_cleanly_not_panic_2627` pins at the CLI layer (protected
//! there by `catch_unwind`, #1793).
//!
//! #2627's fix made this a clean `Err` rather than a panic; #2692 then
//! removed the ambient-validation walk `and`/`or` routed through entirely
//! (see `src/jq/eval_generic.rs`'s `eval_boolean_generic` and
//! `docs/adrs/adr-0018.md`), so `. and true` now reads only `.`'s
//! truthiness -- `is_falsy`, which never descends into a container's
//! children -- and answers `true` regardless of nesting depth. This file
//! confirms that corollary through the *public* library entry point (no
//! `catch_unwind` net, unlike the CLI layer), mirroring
//! `test_boolean_and_reads_truthiness_without_tripping_depth_guard_2692`
//! (`src/jq/eval_generic.rs`) and the CLI-level
//! `test_truthiness_probes_do_not_trip_the_depth_guard_2692`
//! (`tests/jq_cli_tests.rs`).
//!
//! `(. and true)`, not `(true and true)`: a fully closed sub-expression (no
//! operand reads `.` at all) no longer reaches `eval_boolean_generic`'s
//! document argument in the first place -- #2173's
//! `walk::reads_ambient_value` gate (landed the same day as #2627's fix)
//! substitutes `null` for a closed term instead of the real document. `.`
//! keeps the sub-expression's own `needs_path_context` false (still no
//! `key`/`parent`/`path` operand) while making it read the ambient value,
//! which is what keeps the real (over-deep) document in the loop and lets
//! this test exercise the depth guard's *absence* rather than a
//! substituted `Null`.
//!
//! Confirmed live before #2627's fix that this exact shape panicked with no
//! `catch_unwind` to save it (the underlying `assert_nesting_depth` `panic!`
//! in `src/jq/eval_generic.rs`).
//!
//! Since #8330 the public `eval` refuses every document here deeper than jq 1.7.1 parses (257
//! arrays, 129 objects) before the program runs, with jq's own parse refusal, as `succinctly jq`
//! does (`tests/jq_library_parse_depth_8330.rs`). The tests that pin how the evaluator walks such a
//! document (its ceilings, its stack use) therefore evaluate through
//! `eval_generic::eval_with_cursor_prechecked`, the same evaluator past that check: the entry the
//! CLI evaluates through once it has applied the limit itself, and the walk a value a program
//! built past 256 levels still takes. Each one also pins that the public `eval` refuses it.

use succinctly::jq::eval_generic::{eval_with_cursor_prechecked, GenericResult};
use succinctly::jq::{eval, parse, JqSemantics, OwnedValue, QueryResult};
use succinctly::json::JsonIndex;

/// jq's parse refusal of an array nest past 256 levels, and of an object nest past 128, which the
/// public `eval` answers for each before the program runs (#8330).
const ARRAYS_REFUSED: &str = "Exceeds depth limit for parsing at line 1, column 257";
const OBJECTS_REFUSED: &str = "Exceeds depth limit for parsing at line 1, column 641";

/// `[[[...1...]]]`, `depth` levels of array nesting wrapping a single `1` --
/// mirrors `jq_recurse_depth_tests.rs`'s own `linear_nest` and `jq_cli_tests
/// .rs`'s `nested_arrays`.
fn nested_arrays(depth: usize) -> String {
    format!("{}1{}", "[".repeat(depth), "]".repeat(depth))
}

/// `key?` forces `eval::eval`'s own gate to route the whole pipe through
/// `eval_generic` (confirmed by `needs_path_context`'s `Expr::Builtin(Builtin
/// ::Key) => true` arm); `(. and true)` has no path-context operand of its
/// own, so once inside `eval_generic` it independently falls to
/// `eval_boolean_generic`, while still reading the ambient value (see the
/// module doc comment above). `key` on a root array (not an object) errors,
/// so `?` swallows that branch's output entirely, leaving `(. and true)`'s
/// `true` as the comma expression's only result.
const FILTER: &str = "key?, (. and true)";

///
/// Past the parse-depth check (#8330): the public `eval` refuses this document before the program
/// runs, which the second half pins.
#[test]
fn test_public_eval_over_depth_document_reads_truthiness_without_tripping_depth_guard_2692() {
    let json = nested_arrays(300);
    let bytes = json.as_bytes();
    let index = JsonIndex::build(bytes);
    let cursor = index.root(bytes);
    let expr = parse(FILTER).expect("parse failed");

    match eval_with_cursor_prechecked::<JqSemantics, _>(&expr, cursor) {
        GenericResult::Owned(OwnedValue::Bool(true)) => {}
        other => panic!("expected Owned(true), got: {other:?}"),
    }
    match eval::<Vec<u64>, JqSemantics>(&expr, cursor) {
        QueryResult::Error(e) => {
            assert!(e.is_decode_failure(), "{e:?}");
            assert_eq!(e.message, ARRAYS_REFUSED);
        }
        other => panic!("expected jq's parse refusal, got: {other:?}"),
    }
}

/// Companion: the same filter on a document well under the limit must still
/// evaluate normally through the public API.
#[test]
fn test_public_eval_accepts_depth_under_limit_2627() {
    let json = nested_arrays(100);
    let bytes = json.as_bytes();
    let index = JsonIndex::build(bytes);
    let cursor = index.root(bytes);
    let expr = parse(FILTER).expect("parse failed");

    let result: QueryResult<Vec<u64>> = eval::<Vec<u64>, JqSemantics>(&expr, cursor);
    assert!(!result.is_error(), "unexpected error: {result:?}");
}

/// The outputs of `filter` over `json`, through the evaluator past its parse-depth check
/// (`eval_with_cursor_prechecked`, #8330), on a thread of an explicit stack size. A document deeper
/// than jq parses is first pinned refused by the public `eval`, with `refused`'s message.
///
/// The native path walkers need ~1.4 MiB at 383 levels on a debug build
/// (`MAX_PATH_WALK_DEPTH`'s doc comment has the table), so a default 2 MiB
/// test thread leaves them only a ~1.4x margin. 8 MiB keeps these tests off
/// that edge on any platform's frame sizes: they pin the ceiling, not the
/// margin.
fn run_on_big_stack(json: String, filter: String) -> Result<Vec<String>, (bool, String)> {
    run_on_stack(8 * 1024 * 1024, json, filter)
}

/// What the public `eval` answers for `filter` over `json`: `Some` of its error message, or
/// `None` for an answer that is no error.
fn public_eval_error(json: &str, filter: &str) -> Option<String> {
    let bytes = json.as_bytes();
    let index = JsonIndex::build(bytes);
    let expr = parse(filter).expect("parse failed");
    match eval::<Vec<u64>, JqSemantics>(&expr, index.root(bytes)) {
        QueryResult::Error(e) => Some(e.message),
        _ => None,
    }
}

/// [`run_on_big_stack`] with the thread's stack size chosen by the caller.
fn run_on_stack(
    stack_size: usize,
    json: String,
    filter: String,
) -> Result<Vec<String>, (bool, String)> {
    std::thread::Builder::new()
        .stack_size(stack_size)
        .spawn(move || {
            let bytes = json.as_bytes();
            let index = JsonIndex::build(bytes);
            let expr = parse(&filter).expect("parse failed");
            match eval_with_cursor_prechecked::<JqSemantics, _>(&expr, index.root(bytes)) {
                GenericResult::Error(e) => Err((e.is_decode_failure(), e.to_string())),
                other => Ok(other
                    .collect_owned::<JqSemantics>()
                    .expect("collects")
                    .iter()
                    .map(OwnedValue::to_json)
                    .collect()),
            }
        })
        .expect("spawns")
        .join()
        .expect("must not overflow the stack")
}

/// #3457/#3429: the path family reports a document nested past the walkers'
/// ceiling as an ordinary `QueryResult::Error`, through the public entry
/// with no `catch_unwind` net and not as a panic. The error is
/// decode-failure-tagged, so a `try` in the running filter cannot swallow it
/// (a plain error would let `try ... catch` turn a stack-safety guard into an
/// ordinary answer).
///
/// The native walkers (`paths`, `leaf_paths`, `.. | path`, and `path(..)` since #3850) stop at
/// `MAX_PATH_WALK_DEPTH` (384); `paths(f)` materializes the document first and stops at
/// `MAX_NESTING_DEPTH` (256) containers (#6631: a scalar the 256th holds is not a 257th).
#[test]
fn test_public_eval_path_family_over_depth_is_a_clean_error_3457() {
    for (filter, depths, limit) in [
        ("[paths] | length", &[384, 1000][..], 384),
        ("[leaf_paths] | length", &[384, 1000][..], 384),
        ("[.. | path] | length", &[384, 1000][..], 384),
        (
            r#"try ([paths] | length) catch "swallowed""#,
            &[384, 1000][..],
            384,
        ),
        ("[path(..)] | length", &[384, 1000][..], 384),
        ("[path(recurse)] | length", &[384, 1000][..], 384),
        (
            r#"[paths(type == "number")] | length"#,
            &[257, 300, 384, 1000][..],
            256,
        ),
    ] {
        for &depth in depths {
            assert_eq!(
                public_eval_error(&nested_arrays(depth), filter).as_deref(),
                Some(ARRAYS_REFUSED),
                "{filter} @ {depth}"
            );
            let outcome = run_on_big_stack(nested_arrays(depth), filter.to_string());
            let (decode_failure, message) =
                outcome.expect_err(&format!("{filter} @ {depth}: expected an error"));
            assert!(decode_failure, "{filter} @ {depth}: {message}");
            assert_eq!(
                message,
                format!("nesting depth exceeds limit of {limit}"),
                "{filter} @ {depth}"
            );
        }
    }
}

/// Companion to the test above: just under the ceiling the same queries
/// answer -- for the native walkers that includes the 256-383 band the
/// materializers' ceiling used to refuse (#3429).
#[test]
fn test_public_eval_path_family_under_depth_answers_3457() {
    for depth in [200, 255, 256, 300, 383] {
        for (filter, expected) in [
            ("[paths] | length", depth),
            ("[leaf_paths] | length", 1),
            ("[.. | path] | length", depth + 1),
            ("[path(..)] | length", depth + 1),
            ("[path(recurse)] | length", depth + 1),
        ] {
            assert_eq!(
                run_on_big_stack(nested_arrays(depth), filter.to_string()),
                Ok(vec![expected.to_string()]),
                "{filter} @ {depth}"
            );
            // The public entry answers alike up to jq's limit, and refuses past it (#8330).
            let public = public_eval_error(&nested_arrays(depth), filter);
            if depth <= 256 {
                assert_eq!(public, None, "{filter} @ {depth}");
            } else {
                assert_eq!(
                    public.as_deref(),
                    Some(ARRAYS_REFUSED),
                    "{filter} @ {depth}"
                );
            }
        }
    }
    // The materializing form is still bounded by the lower ceiling: 256 containers, scalar included.
    for depth in [255, 256] {
        assert_eq!(
            run_on_big_stack(
                nested_arrays(depth),
                r#"[paths(type == "number")] | length"#.to_string()
            ),
            Ok(vec!["1".to_string()]),
            "depth {depth}"
        );
    }
}

/// #3429: a static chain (`path(.k.k...k)`) is bounded by the same ceiling:
/// the guard runs before each stage's step, so 384 components are the most it
/// takes and the 385th refuses as a decode failure -- not a native stack
/// overflow.
#[test]
fn test_public_eval_static_path_chain_ceiling_3429() {
    let doc = format!("{}{{}}{}", "{\"k\":".repeat(400), "}".repeat(400));
    let chain = |n: usize| format!("path({}) | length", ".k".repeat(n));
    assert_eq!(
        public_eval_error(&doc, &chain(384)).as_deref(),
        Some(OBJECTS_REFUSED)
    );
    assert_eq!(
        run_on_big_stack(doc.clone(), chain(384)),
        Ok(vec!["384".to_string()])
    );
    let (decode_failure, message) = run_on_big_stack(doc, chain(385)).expect_err("refuses");
    assert!(decode_failure, "{message}");
    assert_eq!(message, "nesting depth exceeds limit of 384");
}

/// #3457: `..`/`recurse` over a document deeper than a native recursion could
/// walk on a small (256 KiB) thread runs on one and answers, as it does in the
/// CLI. The thread size is what makes the test mean anything: 20,000 levels of
/// a recursion fit an 8 MiB main thread. The walker was a native recursion per
/// level, so the library entry -- which, unlike the CLI, has no large
/// evaluation thread -- aborted the process with a stack overflow at a few
/// thousand levels.
#[test]
fn test_public_eval_recurse_over_very_deep_document_does_not_overflow_the_stack_3457() {
    // A 256 KiB stack holds a few hundred recursive frames of the old walker,
    // and not 20,000 frames of any recursion: x86_64 and AArch64 keep the stack
    // 16-byte aligned at each call, so a frame is at least 16 bytes and 20,000
    // of them are 320,000. In a debug build the walker's own frames already
    // take 128-192 KiB of it, at any depth. The walk is quadratic in depth
    // (#5869), which made the 100,000 this used before 200-256 s of every
    // `cargo test` leg (#5844).
    const DEPTH: usize = 20_000;
    let outcome = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let json = nested_arrays(DEPTH);
            let bytes = json.as_bytes();
            let index = JsonIndex::build(bytes);
            [
                "[..] | length",
                "[recurse] | length",
                "last(..)",
                "first(..) | type",
            ]
            .map(|filter| {
                let expr = parse(filter).expect("parse failed");
                // Past the parse-depth check (#8330), which the public `eval` refuses this
                // document with before the walk.
                eval_with_cursor_prechecked::<JqSemantics, _>(&expr, index.root(bytes))
                    .collect_owned::<JqSemantics>()
                    .map(|vs| vs.iter().map(OwnedValue::to_json).collect::<Vec<_>>())
                    .map_err(|e| e.to_string())
            })
        })
        .expect("spawns")
        .join()
        .expect("must not overflow the stack");
    assert_eq!(outcome[0], Ok(vec![(DEPTH + 1).to_string()]));
    assert_eq!(outcome[1], Ok(vec![(DEPTH + 1).to_string()]));
    assert_eq!(outcome[2], Ok(vec!["1".to_string()]));
    assert_eq!(outcome[3], Ok(vec![r#""array""#.to_string()]));
    assert_eq!(
        public_eval_error(&nested_arrays(DEPTH), "[..] | length").as_deref(),
        Some(ARRAYS_REFUSED)
    );
}

/// #3457: which `QueryResult` variant carries an answer, as `eval`'s docs
/// state it -- bare `.` is the cursor, any other filter that yields a value
/// the document holds is `One` (even the input itself), and a computed value
/// is `Owned`.
#[test]
fn test_public_eval_result_variant_contract_3457() {
    let json = br#"{"a":1}"#;
    let index = JsonIndex::build(json);
    let run = |filter: &str| -> QueryResult<Vec<u64>> {
        eval::<Vec<u64>, JqSemantics>(&parse(filter).expect("parse failed"), index.root(json))
    };
    assert!(matches!(run("."), QueryResult::OneCursor(_)));
    assert!(matches!(run(". | ."), QueryResult::One(_)));
    assert!(matches!(run("first(.)"), QueryResult::One(_)));
    assert!(matches!(run(".a"), QueryResult::One(_)));
    assert!(matches!(run(".a + 1"), QueryResult::Owned(_)));
    assert!(matches!(
        run(".missing"),
        QueryResult::Owned(OwnedValue::Null)
    ));
    assert!(matches!(run(".[] | select(. > 5)"), QueryResult::None));
}

/// #3850: `path(..)` and `path(recurse)` walk with an explicit stack, so the deepest document
/// they accept (383 levels) fits the smallest stack a library caller or a `cargo test` thread
/// gives the evaluator (2 MiB) on a debug build -- the margin the materializing route
/// (`to_owned_cursor_at_depth`, ~360 levels on aarch64) did not have.
#[test]
fn test_public_eval_path_of_recursive_descent_fits_a_default_test_thread_3850() {
    for filter in ["[path(..)] | length", "[path(recurse)] | length"] {
        assert_eq!(
            run_on_stack(2 * 1024 * 1024, nested_arrays(383), filter.to_string()),
            Ok(vec!["384".to_string()]),
            "{filter}"
        );
    }
}

/// `{"a":{"a":...{"b":1}...}}`, `depth` levels of object nesting.
fn nested_objects_with_b(depth: usize) -> String {
    format!(
        "{}{{\"b\":1}}{}",
        "{\"a\":".repeat(depth),
        "}".repeat(depth)
    )
}

/// #3429/#3020: `[.. | key]` walks a document natively up to `MAX_PATH_WALK_DEPTH` (384) and
/// refuses past it. Pinned here since #5497, when the CLI began refusing a document past jq's
/// parse-depth limit before any filter runs, which no longer lets a CLI document reach it.
#[test]
fn test_public_eval_recurse_only_walk_3429_3020() {
    assert_eq!(
        public_eval_error(&nested_arrays(300), "[.. | key] | length").as_deref(),
        Some(ARRAYS_REFUSED)
    );
    assert_eq!(
        run_on_big_stack(nested_arrays(300), "[.. | key] | length".to_string()),
        Ok(vec!["300".to_string()])
    );
    let (decode_failure, message) =
        run_on_big_stack(nested_arrays(400), "[.. | key]".to_string()).expect_err("refuses");
    assert!(decode_failure, "{message}");
    assert_eq!(message, "nesting depth exceeds limit of 384");
}

/// #3020: `.b`'s field step past a deeply seeded `..` candidate does not count the seeded
/// ancestry as native recursion. Pinned here since #5497 (see the test above).
#[test]
fn test_public_eval_key_past_a_seeded_deep_position_3020() {
    assert_eq!(
        public_eval_error(&nested_objects_with_b(300), ".").as_deref(),
        Some(OBJECTS_REFUSED)
    );
    assert_eq!(
        run_on_big_stack(
            nested_objects_with_b(300),
            r#"[.. | select(type=="object" and has("b")) | [.b | key]]"#.to_string()
        ),
        Ok(vec![r#"[["b"]]"#.to_string()])
    );
}

/// #3179: nested reuse skips the walk of a shared subtree, so it must never skip the
/// nesting-depth check that walk would have failed: `.a` is `n` arrays deep and sits at depth 1
/// of the root `{k:.}` materializes, so the walk passes at 255 and raises at 256. A duplicate
/// key the walk descends into but the value drops still fails it. Pinned here since #5497 (see
/// `test_public_eval_recurse_only_walk_3429_3020`).
#[test]
#[allow(clippy::literal_string_with_formatting_args)] // jq's `{a:.}`, not a format argument
fn test_public_eval_embed_nested_reuse_keeps_the_depth_limit_3179() {
    let nested = |n: usize| format!(r#"{{"a":{}{}}}"#, "[".repeat(n), "]".repeat(n));
    for filter in [
        r".a as $y | {k:.} | .k.a | path($y)",
        r".a as $y | {k:., j:1} | .k.a | path($y)",
    ] {
        assert_eq!(
            run_on_big_stack(nested(255), filter.to_string()),
            Ok(vec!["[]".to_string()]),
            "{filter}"
        );
        let (_, message) = run_on_big_stack(nested(256), filter.to_string()).expect_err("refuses");
        assert!(message.contains("nesting depth"), "{filter}: {message}");
    }
    // #6631: the ceiling counts containers, so the dropped duplicate's arrays fail the walk from
    // 255 of them (the scalar they hold was the 256th level before), and 254 pass.
    let dup = |n: usize| {
        format!(
            r#"{{"a":{{"x":{}1{},"x":1}}}}"#,
            "[".repeat(n),
            "]".repeat(n)
        )
    };
    for filter in [r"{k:., j:1} | .k.a", r".a as $y | {k:., j:1} | .k.a"] {
        assert!(
            run_on_big_stack(dup(254), filter.to_string()).is_ok(),
            "dup `{filter}` @ 254"
        );
        let (_, message) = run_on_big_stack(dup(255), filter.to_string()).expect_err("refuses");
        assert!(
            message.contains("nesting depth"),
            "dup `{filter}`: {message}"
        );
    }
}
