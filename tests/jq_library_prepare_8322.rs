//! #8322: a run-scoped handle ([`succinctly::jq::prepare`] / [`succinctly::jq::Prepared`]) so a
//! library caller that evaluates one program many times decides its route and compiles any
//! call-machine bytecode once, while preserving every #8315 and #8320 library invariant.
//!
//! Tests that flip the process-wide `set_call_machine` switch or install the process-wide
//! call-machine observer take [`SWITCH`] for their whole body, and so does every other test here.

#[cfg(feature = "std")]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use succinctly::jq::eval_generic::{
    eval_each_with_cursor_using, eval_with_cursor_prechecked, eval_with_cursor_using, GenericResult,
};
use succinctly::jq::{
    eval, eval_owned_with_file_index, parse, parse_plain, prepare, set_call_machine,
    substitute_named_args, Control, JqSemantics, OwnedValue, QueryResult,
};
#[cfg(feature = "std")]
use succinctly::jq::{
    eval_full, eval_full_prechecked, eval_lenient, parse_with_mode, ParserMode, YqSemantics,
};
use succinctly::json::{JsonIndex, StandardJson};

static SWITCH: Mutex<()> = Mutex::new(());

fn switch() -> MutexGuard<'static, ()> {
    SWITCH.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Restores `set_call_machine(true)` even if a test panics.
struct MachineGuard;

impl Drop for MachineGuard {
    fn drop(&mut self) {
        set_call_machine(true);
    }
}

#[cfg(feature = "std")]
static COMPILED_COUNT: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "std")]
static SWITCHED_COUNT: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "std")]
static GIVEN_BACK_COUNT: AtomicUsize = AtomicUsize::new(0);

#[cfg(feature = "std")]
fn observe_events(event: succinctly::jq::path_mode::CallMachineEvent) {
    use succinctly::jq::path_mode::CallMachineEvent;
    match event {
        CallMachineEvent::Compiled => {
            COMPILED_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        CallMachineEvent::Switched => {
            SWITCHED_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        CallMachineEvent::GivenBack => {
            GIVEN_BACK_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        _ => {}
    }
}

#[cfg(feature = "std")]
struct ObserverGuard;

#[cfg(feature = "std")]
impl ObserverGuard {
    fn install() -> Self {
        COMPILED_COUNT.store(0, Ordering::Relaxed);
        SWITCHED_COUNT.store(0, Ordering::Relaxed);
        GIVEN_BACK_COUNT.store(0, Ordering::Relaxed);
        succinctly::jq::path_mode::observe_call_machine(Some(observe_events));
        Self
    }
}

#[cfg(feature = "std")]
impl Drop for ObserverGuard {
    fn drop(&mut self) {
        succinctly::jq::path_mode::observe_call_machine(None);
    }
}

fn owned(v: &StandardJson<'_, Vec<u64>>) -> OwnedValue {
    succinctly::jq::eval_generic::to_owned::<JqSemantics, _>(v).expect("decodes")
}

/// Outputs as compact JSON, plus whether every output came back borrowed.
type Answer = (Vec<String>, bool);

fn from_query(result: QueryResult<'_, Vec<u64>>) -> Answer {
    match result {
        QueryResult::One(v) => (vec![owned(&v).to_json()], true),
        QueryResult::OneCursor(c) => (vec![owned(&c.value()).to_json()], true),
        QueryResult::Many(vs) => (vs.iter().map(|v| owned(v).to_json()).collect(), true),
        QueryResult::Owned(v) => (vec![v.to_json()], false),
        QueryResult::ManyOwned(vs) => (vs.iter().map(OwnedValue::to_json).collect(), false),
        QueryResult::None => (Vec::new(), true),
        QueryResult::Error(e) => (vec![format!("error: {}", e.message)], true),
        QueryResult::Partial(prefix, Control::Error(e)) => {
            let mut out: Vec<String> = prefix.iter().map(OwnedValue::to_json).collect();
            out.push(format!("error: {}", e.message));
            (out, false)
        }
        other => panic!("unexpected QueryResult: {other:?}"),
    }
}

fn from_generic(result: GenericResult<StandardJson<'_, Vec<u64>>>) -> Answer {
    match result {
        GenericResult::One(v) => (vec![owned(&v).to_json()], true),
        GenericResult::OneCursor(c) => (vec![owned(&c.value()).to_json()], true),
        GenericResult::Many(vs) => (vs.iter().map(|v| owned(v).to_json()).collect(), true),
        GenericResult::ManyCursor(cs) => (
            cs.iter().map(|c| owned(&c.value()).to_json()).collect(),
            true,
        ),
        GenericResult::Owned(v) => (vec![v.to_json()], false),
        GenericResult::ManyOwned(vs) => (vs.iter().map(OwnedValue::to_json).collect(), false),
        GenericResult::None => (Vec::new(), true),
        GenericResult::Error(e) => (vec![format!("error: {}", e.message)], true),
        GenericResult::Partial(prefix, Control::Error(e)) => {
            let mut out: Vec<String> = prefix.iter().map(OwnedValue::to_json).collect();
            out.push(format!("error: {}", e.message));
            (out, false)
        }
        other => panic!("unexpected GenericResult: {other:?}"),
    }
}

fn from_stream(
    run: impl FnOnce(
        &mut dyn FnMut(GenericResult<StandardJson<'_, Vec<u64>>>) -> bool,
    ) -> Option<Control>,
) -> Answer {
    let mut out = Vec::new();
    let mut all_borrowed = true;
    let control = run(&mut |item| {
        let (vals, borrowed) = from_generic(item);
        all_borrowed &= borrowed;
        out.extend(vals);
        true
    });
    if let Some(Control::Error(e)) = control {
        out.push(format!("error: {}", e.message));
    }
    (out, all_borrowed)
}

/// `prepare` compiles a recursive program once; subsequent evaluations across every entry never
/// compile it again.
#[cfg(feature = "std")]
#[test]
fn prepare_compiles_once_across_many_calls_8322() {
    let _switch = switch();
    let _guard = MachineGuard;
    set_call_machine(true);

    let expr = parse(r#"def f: if type == "object" then .a | f else . end; f"#).expect("parses");
    let json = br#"{"a":{"a":"x"}}"#;
    let index = JsonIndex::build(json);
    let owned_input = parse_plain(r#"{"a":{"a":"x"}}"#).expect("JSON");

    let _obs = ObserverGuard::install();
    let prepared = prepare(&expr);
    assert_eq!(
        COMPILED_COUNT.load(Ordering::Relaxed),
        1,
        "prepare compiles once"
    );

    for _ in 0..10 {
        assert_eq!(
            from_query(prepared.eval::<Vec<u64>, JqSemantics>(index.root(json))),
            (vec![r#""x""#.to_string()], true)
        );
        assert_eq!(
            from_query(prepared.eval_full::<Vec<u64>, JqSemantics>(index.root(json))),
            (vec![r#""x""#.to_string()], true)
        );
        assert_eq!(
            from_generic(prepared.eval_with_cursor(index.root(json))),
            (vec![r#""x""#.to_string()], true)
        );
        assert_eq!(
            from_stream(|sink| prepared.eval_each_with_cursor(index.root(json), sink)),
            (vec![r#""x""#.to_string()], true)
        );
        assert_eq!(
            from_query(
                prepared.eval_owned_with_file_index::<Vec<u64>, JqSemantics>(&owned_input, &[])
            ),
            (vec![r#""x""#.to_string()], false)
        );
    }
    assert_eq!(
        COMPILED_COUNT.load(Ordering::Relaxed),
        1,
        "repeated Prepared evaluations must not recompile"
    );
    assert_eq!(
        SWITCHED_COUNT.load(Ordering::Relaxed),
        0,
        "library Prepared runs never switch to materialized root"
    );
}

/// Exact parity of answers AND borrowed/owned result shapes between `Prepared` and the free
/// library functions across recursive, non-recursive, path-form, label, extension, refused, and
/// error programs.
#[test]
fn prepared_matches_free_entries_across_programs_and_shapes_8322() {
    let _switch = switch();
    let _guard = MachineGuard;
    set_call_machine(true);

    // The shipped route's debug frames outgrow a default test thread's stack on extension rows
    // (same as `tests/jq_library_machine_8315.rs`).
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(prepared_parity_rows)
        .expect("spawns")
        .join()
        .expect("joins");
}

fn prepared_parity_rows() {
    let doc_json = br#"{"a":{"a":"x","b":2},"pad":[1,[2,3]],"k":9}"#;
    let doc_index = JsonIndex::build(doc_json);
    let doc_owned = parse_plain(r#"{"a":{"a":"x","b":2},"pad":[1,[2,3]],"k":9}"#).expect("JSON");

    let programs = [
        // Identity shortcut
        ".",
        // Non-recursive navigation & builtins
        ".a.a",
        "[.pad[] | select(type == \"number\")] | length",
        "def inc: . + 1; .k | inc",
        // Variable in path position (`reads_var_in_path == true`)
        r#""a" as $k | path(.[$k])"#,
        // Recursive returning borrowed nodes
        r#"def f: if type == "object" then .a | f else . end; f"#,
        r#"def f: if type == "array" then .[] | f else . end; [.pad | f] | length"#,
        r#"def f: if type == "array" then .[] | f else . end; .pad | f"#,
        "def f($x): if $x > 0 then f($x - 1) | .a else . end; f(2)",
        // Recursive with `[paths]` (borrowed) and `[path(.a)]` (owned on machine)
        r#"def f: if type == "object" then .a | f else . end; [paths] as $p | f"#,
        r#"def f: if type == "object" then .a | f else . end; [path(.a)] as $p | f"#,
        // Dynamic path target without recursion (`Route::Interpreter` without call machine)
        r#"path(getpath(["a"]))"#,
        // Label-observing without recursion (`Route::Interpreter` without call machine)
        "[label $f | try break $f catch .]",
        // Refused: dynamic path target alongside a succinctly extension (`Route::Refused`)
        r#"path(getpath(["a"])) | key"#,
        // Error and partial stream (shipped, machine, and non-machine interpreter)
        r#"1, error("boom"), 2"#,
        r#"def f: 1, error("boom"); f"#,
        r#"path(getpath(["a"])), error("boom")"#,
        // Extensions on the call machine (including give-back)
        "def r($n): if $n <= 0 then . else r($n - 1) end; .a.b | r(1) | key",
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; .. | objects | select(has("b")) | r(1) | [key, path]"#,
        "def r($n): if $n <= 0 then . else r($n - 1) end; .a.b, ({x: {y: 1}} | .x | r(1) | .y | [key, path])",
    ];

    for program in programs {
        let expr = parse(program).expect("parses");
        let prepared = prepare(&expr);
        assert_eq!(prepared.expr(), &expr);

        // 1. eval
        assert_eq!(
            from_query(prepared.eval::<Vec<u64>, JqSemantics>(doc_index.root(doc_json))),
            from_query(eval::<Vec<u64>, JqSemantics>(
                &expr,
                doc_index.root(doc_json)
            )),
            "eval: {program}"
        );

        // 2. eval_with_cursor_using
        assert_eq!(
            from_generic(
                prepared.eval_with_cursor_using::<JqSemantics, _>(doc_index.root(doc_json))
            ),
            from_generic(eval_with_cursor_using::<JqSemantics, _>(
                &expr,
                doc_index.root(doc_json)
            )),
            "eval_with_cursor_using: {program}"
        );

        // 3. eval_each_with_cursor_using
        assert_eq!(
            from_stream(|sink| {
                prepared
                    .eval_each_with_cursor_using::<JqSemantics, _>(doc_index.root(doc_json), sink)
            }),
            from_stream(|sink| {
                eval_each_with_cursor_using::<JqSemantics, _>(&expr, doc_index.root(doc_json), sink)
            }),
            "eval_each_with_cursor_using: {program}"
        );

        // 4. eval_full
        // Under `no_std`, free `eval_full` lacks the `machine_handed` thread-local (ADR-0032
        // #8315 amendment) and materializes recursive programs, whereas `Prepared::eval_full`
        // keeps per-handle route state and still returns borrowed nodes.
        let prep_full =
            from_query(prepared.eval_full::<Vec<u64>, JqSemantics>(doc_index.root(doc_json)));
        #[cfg(feature = "std")]
        assert_eq!(
            prep_full,
            from_query(eval_full::<Vec<u64>, JqSemantics>(
                &expr,
                doc_index.root(doc_json)
            )),
            "eval_full: {program}"
        );
        #[cfg(not(feature = "std"))]
        assert_eq!(
            prep_full,
            from_query(prepared.eval::<Vec<u64>, JqSemantics>(doc_index.root(doc_json))),
            "eval_full (no_std): {program}"
        );

        // 5. eval_lenient
        // Under `no_std`, free `eval_lenient` lacks the `with_nodes_only` thread-local;
        // `Prepared::eval_lenient` declines the call machine via its per-handle fallback route.
        let prep_lenient: Vec<String> = prepared
            .eval_lenient::<Vec<u64>, JqSemantics>(doc_index.root(doc_json))
            .iter()
            .map(|v| owned(v).to_json())
            .collect();
        #[cfg(feature = "std")]
        {
            let free_lenient: Vec<String> =
                eval_lenient::<Vec<u64>, JqSemantics>(&expr, doc_index.root(doc_json))
                    .iter()
                    .map(|v| owned(v).to_json())
                    .collect();
            assert_eq!(prep_lenient, free_lenient, "eval_lenient: {program}");
        }
        #[cfg(not(feature = "std"))]
        {
            let _ = prep_lenient;
        }

        // 6. eval_owned_with_file_index
        assert_eq!(
            from_query(
                prepared.eval_owned_with_file_index::<Vec<u64>, JqSemantics>(&doc_owned, &[])
            ),
            from_query(eval_owned_with_file_index::<Vec<u64>, JqSemantics>(
                &expr,
                &doc_owned,
                &[]
            )),
            "eval_owned_with_file_index: {program}"
        );

        // 7. eval_value (eval_generic::eval)
        let prep_val = from_generic(prepared.eval_value(doc_index.root(doc_json).value()));
        #[cfg(feature = "std")]
        assert_eq!(
            prep_val,
            from_generic(succinctly::jq::eval_generic::eval(
                &expr,
                doc_index.root(doc_json).value()
            )),
            "eval_value: {program}"
        );
        #[cfg(not(feature = "std"))]
        {
            let _ = prep_val;
        }
    }
}

/// Two `Prepared` handles can be used interleaved side by side (and even nested inside a
/// streaming callback) without clobbering one another, including programs whose bound values
/// differ only in key order or number spelling (which jq considers equal).
#[test]
fn two_prepared_handles_interleaved_side_by_side_8322() {
    let _switch = switch();
    let _guard = MachineGuard;
    set_call_machine(true);

    let template = parse("def f($n): if $n == 0 then $d else f($n - 1) end; f(3)").expect("parses");
    let v_ab = parse_plain(r#"{"a":1,"b":2}"#).expect("JSON");
    let v_ba = parse_plain(r#"{"b":2,"a":1}"#).expect("JSON");
    let expr_ab = substitute_named_args(&template, [("d", &v_ab)]);
    let expr_ba = substitute_named_args(&template, [("d", &v_ba)]);

    let p_ab = prepare(&expr_ab);
    let p_ba = prepare(&expr_ba);

    let null_index = JsonIndex::build(b"null");
    for _ in 0..5 {
        assert_eq!(
            from_query(p_ab.eval::<Vec<u64>, JqSemantics>(null_index.root(b"null"))),
            (vec![r#"{"a":1,"b":2}"#.to_string()], false)
        );
        assert_eq!(
            from_query(p_ba.eval::<Vec<u64>, JqSemantics>(null_index.root(b"null"))),
            (vec![r#"{"b":2,"a":1}"#.to_string()], false)
        );
    }

    // Re-entrant nested use inside `eval_each_with_cursor` callback (both another handle and self).
    let stream_expr =
        parse(r#"def f: if type == "array" then .[] | f else . end; f"#).expect("parses");
    let p_stream = prepare(&stream_expr);
    let arr_json = b"[1, 2, 3]";
    let arr_index = JsonIndex::build(arr_json);
    let inner_json = b"[10]";
    let inner_index = JsonIndex::build(inner_json);

    let mut collected = Vec::new();
    let ctrl = p_stream.eval_each_with_cursor(arr_index.root(arr_json), &mut |v| {
        let (vals, borrowed) = from_generic(v);
        assert!(borrowed);
        collected.extend(vals);
        // Nested call to p_ab and re-entrant call to p_stream itself
        let nested_ab = from_query(p_ab.eval::<Vec<u64>, JqSemantics>(null_index.root(b"null")));
        assert_eq!(nested_ab.0, [r#"{"a":1,"b":2}"#]);
        let nested_self =
            from_query(p_stream.eval::<Vec<u64>, JqSemantics>(inner_index.root(inner_json)));
        assert_eq!(nested_self, (vec!["10".to_string()], true));
        // Stop early after two items to also exercise early-stop streaming.
        collected.len() < 2
    });
    assert!(ctrl.is_none());
    assert_eq!(collected, ["1", "2"]);
}

/// #8320: repeated evaluations on the same `Prepared` handle start label numbering at 0 every
/// time, across both the call machine and the path-mode interpreter, and even while an outer
/// `pin_route` is active.
#[test]
fn repeated_prepared_calls_reset_label_numbers_8322() {
    let _switch = switch();
    let _guard = MachineGuard;

    let plain = parse("[label $f | try break $f catch .]").expect("parses");
    let advancing = parse("first(1) as $x | [label $f | try break $f catch .]").expect("parses");
    let recursive = parse(
        "def f($n): if $n == 0 then [label $f | try break $f catch .] else f($n - 1) end; f(2)",
    )
    .expect("parses");
    let lenient_label =
        parse("[label $f | try break $f catch .] | tojson | length == 12").expect("parses");

    let null_index = JsonIndex::build(b"null");

    for machine in [true, false] {
        set_call_machine(machine);
        let p_plain = prepare(&plain);
        let p_adv = prepare(&advancing);
        let p_rec = prepare(&recursive);
        let p_lenient = prepare(&lenient_label);

        for round in 0..3 {
            assert_eq!(
                from_query(p_plain.eval::<Vec<u64>, JqSemantics>(null_index.root(b"null"))).0,
                [r#"[{"__jq":0}]"#],
                "plain eval, machine {machine}, round {round}"
            );
            assert_eq!(
                from_query(p_adv.eval_full::<Vec<u64>, JqSemantics>(null_index.root(b"null"))).0,
                [r#"[{"__jq":1}]"#],
                "adv eval_full, machine {machine}, round {round}"
            );
            assert_eq!(
                from_query(p_rec.eval::<Vec<u64>, JqSemantics>(null_index.root(b"null"))).0,
                [r#"[{"__jq":0}]"#],
                "rec eval, machine {machine}, round {round}"
            );
            assert_eq!(
                from_generic(p_rec.eval_with_cursor(null_index.root(b"null"))).0,
                [r#"[{"__jq":0}]"#],
                "rec eval_with_cursor, machine {machine}, round {round}"
            );
            assert_eq!(
                from_stream(|sink| p_rec.eval_each_with_cursor(null_index.root(b"null"), sink)).0,
                [r#"[{"__jq":0}]"#],
                "rec eval_each_with_cursor, machine {machine}, round {round}"
            );
            assert_eq!(
                from_query(
                    p_rec.eval_owned_with_file_index::<Vec<u64>, JqSemantics>(
                        &OwnedValue::Null,
                        &[]
                    )
                )
                .0,
                [r#"[{"__jq":0}]"#],
                "rec eval_owned_with_file_index, machine {machine}, round {round}"
            );
            assert_eq!(
                from_generic(p_rec.eval_value(null_index.root(b"null").value())).0,
                [r#"[{"__jq":0}]"#],
                "rec eval_value, machine {machine}, round {round}"
            );
        }
        for round in 0..12 {
            let out = p_lenient.eval_lenient::<Vec<u64>, JqSemantics>(null_index.root(b"null"));
            assert!(
                matches!(out.as_slice(), [StandardJson::Bool(true)]),
                "lenient round {round}, machine {machine}"
            );
        }
    }
    set_call_machine(true);

    // Even while an outer CLI `pin_route` is active on the same `Expr`, `Prepared` starts at 0
    // and leaves the pinned counter untouched.
    #[cfg(feature = "std")]
    {
        let p_plain = prepare(&plain);
        let _pin = succinctly::jq::path_mode::pin_route(&plain);
        assert_eq!(
            from_query(eval::<Vec<u64>, JqSemantics>(
                &plain,
                null_index.root(b"null")
            ))
            .0,
            [r#"[{"__jq":0}]"#]
        );
        assert_eq!(
            from_query(p_plain.eval::<Vec<u64>, JqSemantics>(null_index.root(b"null"))).0,
            [r#"[{"__jq":0}]"#]
        );
        assert_eq!(
            from_query(eval::<Vec<u64>, JqSemantics>(
                &plain,
                null_index.root(b"null")
            ))
            .0,
            [r#"[{"__jq":1}]"#]
        );
    }
}

/// #8315: a `Prepared` run reads documents of any size through their index and never switches to
/// a materialized root — small (<4,096 nodes), unread lone surrogates, heavy re-reads, and >64
/// materialized subtrees all stay lazy and hand back borrowed nodes.
#[cfg(feature = "std")]
#[test]
fn prepared_keeps_nodes_borrowed_and_never_switches_8322() {
    let _switch = switch();
    let _guard = MachineGuard;
    set_call_machine(true);
    let _obs = ObserverGuard::install();

    // 1. Small 12-node document: borrowed, never materialized.
    let small_json = br#"{"a":{"a":1},"pad":[1,2,3,4,5,6,7,8]}"#;
    let small_index = JsonIndex::build(small_json);
    let walk = parse(r#"def f: if type == "object" then .a | f else . end; f"#).expect("parses");
    let p_walk = prepare(&walk);
    assert_eq!(
        from_query(p_walk.eval::<Vec<u64>, JqSemantics>(small_index.root(small_json))),
        (vec!["1".to_string()], true)
    );

    // 2. Unread lone surrogate stays lazy.
    let bad_json = br#"{"a":1,"b":"\ud800"}"#;
    let bad_index = JsonIndex::build(bad_json);
    assert_eq!(
        from_query(p_walk.eval::<Vec<u64>, JqSemantics>(bad_index.root(bad_json))),
        (vec!["1".to_string()], true)
    );

    // 3. Heavy re-reads that would trigger `Switched` on a CLI pinned run stay borrowed.
    let reread = parse(
        "def d($n): if $n == 0 then . else d($n - 1) end; [range(200) as $_ | .a | d(0)] as $_ | .a | d(0)",
    )
    .expect("parses");
    let p_reread = prepare(&reread);
    assert_eq!(
        from_query(p_reread.eval::<Vec<u64>, JqSemantics>(small_index.root(small_json))),
        (vec![r#"{"a":1}"#.to_string()], true)
    );

    // 4. >64 materialized subtrees (`doc_memo` stays lazy, never switches).
    let records: Vec<String> = (0..100).map(|k| format!(r#"[{{"k":{k}}}]"#)).collect();
    let records = format!("[{}]", records.join(","));
    let rec_index = JsonIndex::build(records.as_bytes());
    let memo_expr = parse(
        r#"def f: if type == "array" then .[] | f else . end; [limit(70; .[]) | tojson] as $x | .[99] | f"#,
    )
    .expect("parses");
    let p_memo = prepare(&memo_expr);
    assert_eq!(
        from_query(p_memo.eval::<Vec<u64>, JqSemantics>(rec_index.root(records.as_bytes()))),
        (vec![r#"{"k":99}"#.to_string()], true)
    );

    assert_eq!(
        SWITCHED_COUNT.load(Ordering::Relaxed),
        0,
        "Prepared runs must never switch to materialized root"
    );
}

/// #8315 + #8330: parse-depth limit is enforced on public `Prepared` entries and bypassed on
/// `_prechecked` entries, matching `eval` / `eval_full_prechecked` / `eval_with_cursor_prechecked`.
#[test]
fn prepared_enforces_parse_depth_and_supports_prechecked_8322() {
    let _switch = switch();
    let _guard = MachineGuard;
    set_call_machine(true);

    let deep = format!("{}1{}", "[".repeat(300), "]".repeat(300));
    let json = deep.as_bytes();
    let index = JsonIndex::build(json);
    let expr = parse(r#"def f: if type == "array" then .[0] | f else . end; f"#).expect("parses");
    let prepared = prepare(&expr);
    let refusal = "error: Exceeds depth limit for parsing at line 1, column 257".to_string();

    assert_eq!(
        from_query(prepared.eval::<Vec<u64>, JqSemantics>(index.root(json))),
        (vec![refusal.clone()], true)
    );
    assert_eq!(
        from_query(prepared.eval_full::<Vec<u64>, JqSemantics>(index.root(json))),
        (vec![refusal.clone()], true)
    );
    assert_eq!(
        from_generic(prepared.eval_with_cursor(index.root(json))),
        (vec![refusal.clone()], true)
    );
    assert_eq!(
        from_stream(|sink| prepared.eval_each_with_cursor(index.root(json), sink)),
        (vec![refusal], true)
    );
    assert!(prepared
        .eval_lenient::<Vec<u64>, JqSemantics>(index.root(json))
        .is_empty());

    // Prechecked entries read lazily through the index and return borrowed `1`, even under
    // `no_std` (where free `eval_full_prechecked` lacks `machine_handed` and materializes).
    assert_eq!(
        from_query(prepared.eval_full_prechecked::<Vec<u64>, JqSemantics>(index.root(json))),
        (vec!["1".to_string()], true)
    );
    #[cfg(feature = "std")]
    assert_eq!(
        from_query(prepared.eval_full_prechecked::<Vec<u64>, JqSemantics>(index.root(json))),
        from_query(eval_full_prechecked::<Vec<u64>, JqSemantics>(
            &expr,
            index.root(json)
        ))
    );
    assert_eq!(
        from_generic(prepared.eval_with_cursor_prechecked::<JqSemantics, _>(index.root(json))),
        from_generic(eval_with_cursor_prechecked::<JqSemantics, _>(
            &expr,
            index.root(json)
        ))
    );
    assert_eq!(
        from_stream(|sink| {
            prepared.eval_each_with_cursor_prechecked::<JqSemantics, _>(index.root(json), sink)
        }),
        (vec!["1".to_string()], true)
    );
}

/// #8315: a `Prepared` handle respects the thread's registered stack budget (`with_stack_budget`),
/// and `Prepared::eval_lenient` declines the call machine even for dynamic-path programs.
#[cfg(feature = "std")]
#[test]
fn prepared_respects_stack_budget_and_eval_lenient_decline_8322() {
    let _switch = switch();
    let _guard = MachineGuard;
    set_call_machine(true);

    const STACK: usize = 64 * 1024 * 1024;
    let (message, lenient_count) = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| {
            succinctly::jq::with_stack_budget(STACK, || {
                let inf = parse("def f: 1 + f; f").expect("parses");
                let p_inf = prepare(&inf);
                let null_index = JsonIndex::build(b"null");
                let msg = match p_inf.eval::<Vec<u64>, JqSemantics>(null_index.root(b"null")) {
                    QueryResult::Error(e) => e.message,
                    other => panic!("expected recursion refusal, got {other:?}"),
                };

                let dyn_rec = parse(
                    r#"def f: if . > 0 then (. - 1 | f) and true else true end; path(getpath(["a"])) as $p | 100000 | f"#,
                )
                .expect("parses");
                let p_dyn = prepare(&dyn_rec);
                let n = p_dyn
                    .eval_lenient::<Vec<u64>, JqSemantics>(null_index.root(b"null"))
                    .len();
                (msg, n)
            })
        })
        .expect("spawns")
        .join()
        .expect("joins");

    assert!(
        message.ends_with("exceeded maximum recursion depth"),
        "{message}"
    );
    assert_eq!(lenient_count, 0);
}

/// `set_call_machine(false)` interaction:
/// - Preparing with the machine ON compiles once; turning the machine OFF afterwards makes the
///   handle fall back to the non-machine route; turning it back ON resumes using the compiled
///   code with zero recompilation.
/// - Preparing with the machine OFF never invokes or compiles the machine, and keeps the
///   non-machine route even if the machine is later turned ON.
#[cfg(feature = "std")]
#[test]
fn prepared_respects_set_call_machine_toggle_8322() {
    let _switch = switch();
    let _guard = MachineGuard;

    let ext_expr = parse("def r($n): if $n <= 0 then . else r($n - 1) end; [.[] | r(0) | line]")
        .expect("parses");
    let json = br#"{"a":1,"b":2}"#;
    let index = JsonIndex::build(json);

    let _obs = ObserverGuard::install();

    // Prepared with machine ON: compiles once.
    set_call_machine(true);
    let prepared_on = prepare(&ext_expr);
    assert_eq!(COMPILED_COUNT.load(Ordering::Relaxed), 1);

    // With machine ON, `eval_full` runs on the machine and answers `[1,1]`.
    assert_eq!(
        from_query(prepared_on.eval_full::<Vec<u64>, JqSemantics>(index.root(json))).0,
        ["[1,1]"]
    );

    // Turn machine OFF: same handle falls back to the non-machine route (`[0,0]` on `eval_full`).
    set_call_machine(false);
    assert_eq!(
        from_query(prepared_on.eval_full::<Vec<u64>, JqSemantics>(index.root(json))).0,
        ["[0,0]"]
    );

    // Turn machine back ON: resumes using already-compiled code without recompiling.
    set_call_machine(true);
    assert_eq!(
        from_query(prepared_on.eval_full::<Vec<u64>, JqSemantics>(index.root(json))).0,
        ["[1,1]"]
    );
    assert_eq!(COMPILED_COUNT.load(Ordering::Relaxed), 1);

    // Prepared with machine OFF: does not compile, and stays on the non-machine route.
    set_call_machine(false);
    let prepared_off = prepare(&ext_expr);
    assert_eq!(COMPILED_COUNT.load(Ordering::Relaxed), 1);
    assert_eq!(
        from_query(prepared_off.eval_full::<Vec<u64>, JqSemantics>(index.root(json))).0,
        ["[0,0]"]
    );
    set_call_machine(true);
    assert_eq!(
        from_query(prepared_off.eval_full::<Vec<u64>, JqSemantics>(index.root(json))).0,
        ["[0,0]"]
    );
    assert_eq!(COMPILED_COUNT.load(Ordering::Relaxed), 1);
}

/// Cover `Debug` formatting for every route variant, `YqSemantics` across all prepared entries,
/// `eval_full` decode errors on the interpreter route, and `eval_value_using` with the input queue.
#[cfg(feature = "std")]
#[test]
fn prepared_debug_yq_semantics_and_edge_branches_8322() {
    let _switch = switch();
    let _guard = MachineGuard;
    set_call_machine(true);

    let json = br#"{"a":1,"b":2}"#;
    let index = JsonIndex::build(json);

    // Debug format covers CallMachine, Interpreter, Shipped, and Refused.
    let e_machine = parse("def f: if . > 0 then . - 1 | f else 0 end; f").unwrap();
    let e_interp = parse("[label $f | try break $f catch .]").unwrap();
    let e_shipped = parse(".a").unwrap();
    let e_refused = parse(r#"path(getpath(["a"])) | key"#).unwrap();
    let p_machine = prepare(&e_machine);
    let p_interp = prepare(&e_interp);
    let p_shipped = prepare(&e_shipped);
    let p_refused = prepare(&e_refused);
    assert!(format!("{p_machine:?}").contains("CallMachine"));
    assert!(format!("{p_interp:?}").contains("Interpreter"));
    assert!(format!("{p_shipped:?}").contains("Shipped"));
    assert!(format!("{p_refused:?}").contains("Refused"));

    // Non-machine interpreter decode error through `eval_full` and `eval_value`.
    let bad = br#"["\ud800"]"#;
    let bad_index = JsonIndex::build(bad);
    assert!(matches!(
        p_interp.eval_full::<Vec<u64>, JqSemantics>(bad_index.root(bad)),
        QueryResult::Error(_)
    ));
    assert!(matches!(
        p_interp.eval_value(bad_index.root(bad).value()),
        GenericResult::Error(_)
    ));

    // `Declined::ShippedOnly` construct (`style` from yq mode) takes the early `Shipped` route.
    let e_shipped_only = parse_with_mode("style", ParserMode::Yq).expect("parses");
    let p_shipped_only = prepare(&e_shipped_only);
    assert!(format!("{p_shipped_only:?}").contains("Shipped"));
    assert_eq!(
        from_query(p_shipped_only.eval::<Vec<u64>, YqSemantics>(index.root(json))),
        from_query(eval::<Vec<u64>, YqSemantics>(
            &e_shipped_only,
            index.root(json)
        ))
    );

    // YqSemantics on prepared entries (including `eval_each_with_cursor_using`, `eval_value_using`,
    // `eval_full`, `eval_owned_with_file_index`).
    let owned_doc = parse_plain(r#"{"a":1,"b":2}"#).unwrap();
    assert_eq!(
        from_query(p_shipped.eval::<Vec<u64>, YqSemantics>(index.root(json))),
        (vec!["1".to_string()], true)
    );
    assert_eq!(
        from_query(p_shipped.eval_full::<Vec<u64>, YqSemantics>(index.root(json))),
        (vec!["1".to_string()], true)
    );
    assert_eq!(
        from_query(p_shipped.eval_owned_with_file_index::<Vec<u64>, YqSemantics>(&owned_doc, &[])),
        (vec!["1".to_string()], false)
    );
    assert_eq!(
        from_stream(
            |sink| p_shipped.eval_each_with_cursor_using::<YqSemantics, _>(index.root(json), sink)
        ),
        (vec!["1".to_string()], true)
    );
    assert_eq!(
        from_generic(p_shipped.eval_value_using::<YqSemantics, _>(index.root(json).value())),
        (vec!["1".to_string()], true)
    );

    // `eval_value` with an active input queue exercises `takes_input_queue_bridge`.
    let input_expr = parse("[., input]").unwrap();
    let p_input = prepare(&input_expr);
    succinctly::jq::seed_remaining_inputs(vec![(OwnedValue::Int(42), 1, 0)], None);
    let res = p_input.eval_value(index.root(json).value());
    succinctly::jq::clear_input_reads();
    assert_eq!(
        from_generic(res),
        (vec![r#"[{"a":1,"b":2},42]"#.to_string()], false)
    );

    // `eval_prepared_value_using` on a `ShippedOnly` construct (`_assign` / module / yq) and
    // on `eval_full` with `Expr::Identity`.
    let e_id = parse(".").unwrap();
    let p_id = prepare(&e_id);
    assert_eq!(
        from_query(p_id.eval_full::<Vec<u64>, JqSemantics>(index.root(json))),
        (vec![r#"{"a":1,"b":2}"#.to_string()], true)
    );
    // `eval_each_with_cursor` on a refused program and on an interpreter program.
    assert!(p_refused
        .eval_each_with_cursor(index.root(json), &mut |_| true)
        .is_some());
    assert_eq!(
        from_stream(|sink| p_interp.eval_each_with_cursor(index.root(json), sink)),
        (vec![r#"[{"__jq":0}]"#.to_string()], false)
    );
}
