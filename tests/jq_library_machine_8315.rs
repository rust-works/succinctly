//! #8315: the call machine is on by default in the library. These pin what an in-process caller
//! gets from it that the CLI's pinned route does not exercise: each call compiles its own program
//! (no answer from another program's code, nothing kept between calls), and a thread on which the
//! caller registered a stack budget bounds the machine's state by it; a node a recursive program
//! answers comes back borrowed through every entry, as on the shipped route; and nothing is held
//! after a call that fails before its run.
//!
//! Tests that switch the machine off take [`SWITCH`] for their whole body, and so does every other
//! test here: the switch is process-wide.
//!
//! The answers to the `$d` programs were captured from `/usr/bin/jq` (1.7.1, macOS arm64) with
//! `--argjson d`. Memory is counted by a global allocator gated to the calling thread, so the
//! harness's other threads and the other tests in this file cannot add to the window.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Mutex;

use succinctly::jq::eval_generic::{
    eval_with_cursor_prechecked, eval_with_cursor_using, GenericResult,
};
use succinctly::jq::{
    eval, eval_full, eval_full_prechecked, eval_lenient, parse, parse_plain, set_call_machine,
    substitute_named_args, JqSemantics, OwnedValue, QueryResult,
};
use succinctly::json::JsonIndex;

thread_local! {
    // `(live, peak)` in bytes while this thread is counting, `None` otherwise. Const-initialized
    // with no destructor, so reading it from inside the allocator never allocates.
    static LIVE: Cell<Option<(i64, i64)>> = const { Cell::new(None) };
}

/// Held by every test in this file: one of them switches the machine off for a while.
static SWITCH: Mutex<()> = Mutex::new(());

/// [`SWITCH`], whatever an earlier test's panic left it as.
fn switch() -> std::sync::MutexGuard<'static, ()> {
    SWITCH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Counting;

fn note(delta: i64) {
    // `try_with` so the allocator itself can never panic.
    let _ = LIVE.try_with(|cell| {
        if let Some((live, peak)) = cell.get() {
            let live = live + delta;
            cell.set(Some((live, peak.max(live))));
        }
    });
}

#[allow(unsafe_code)] // STYLE-0004: a test-only counting allocator, forwarding to `System` unchanged.
                      // SAFETY: every method forwards its arguments unchanged to `System`, which upholds
                      // `GlobalAlloc`'s contract; the only addition is a counter update that neither
                      // allocates nor touches the pointer.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size() as i64);
        // SAFETY: `layout` is the caller's, passed straight to `System`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size() as i64);
        // SAFETY: `layout` is the caller's, passed straight to `System`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note(-(layout.size() as i64));
        // SAFETY: `ptr` and `layout` are the caller's, from an earlier `alloc` here.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size as i64 - layout.size() as i64);
        // SAFETY: the caller's arguments, passed straight to `System`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// `run`'s result, with the bytes still live when it returned and the most that were live while it
/// ran, both relative to its start, counted on this thread.
fn counted<R>(run: impl FnOnce() -> R) -> (R, i64, i64) {
    LIVE.with(|cell| cell.set(Some((0, 0))));
    let result = run();
    let (live, peak) = LIVE.with(|cell| cell.replace(None)).expect("counting");
    (result, live, peak)
}

/// `program` over `null`, every output as compact JSON on one line each, or the error's message.
fn answer(program: &succinctly::jq::Expr) -> String {
    let json = b"null";
    let index = JsonIndex::build(json);
    match eval::<Vec<u64>, JqSemantics>(program, index.root(json)) {
        QueryResult::Owned(v) => v.to_json(),
        QueryResult::ManyOwned(vs) => vs
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>()
            .join("\n"),
        QueryResult::Error(e) => format!("error: {}", e.message),
        other => format!("{other:?}"),
    }
}

/// `text` with `$d` bound to `d` as `--argjson d` binds it.
fn with_d(text: &str, d: &str) -> succinctly::jq::Expr {
    let program = parse(text).expect("parses");
    let value = parse_plain(d).expect("JSON");
    substitute_named_args(&program, [("d", &value)])
}

/// Two programs that differ only in the spelling of a value bound into them (key order, a
/// number's text), which jq's equality does not tell apart, each answer with their own value
/// when run one after the other on one thread: a call never runs another program's code.
#[test]
fn each_call_runs_its_own_program_8315() {
    let _switch = switch();
    let rows: &[(&str, &str, &str)] = &[
        (
            "$d as {a: $x, ($x): $v} ?// $z | [$x, $v, $z, $d]",
            r#"{"a":"k","k":2}"#,
            r#"["k",2,null,{"a":"k","k":2}]"#,
        ),
        (
            "$d as {a: $x, ($x): $v} ?// $z | [$x, $v, $z, $d]",
            r#"{"k":2,"a":"k"}"#,
            r#"["k",2,null,{"k":2,"a":"k"}]"#,
        ),
        (
            "$d as {a: $x, ($x): $v} ?// $z | [$x, $v, $z, $d]",
            r#"{"a":"k","k":1.0}"#,
            r#"["k",1.0,null,{"a":"k","k":1.0}]"#,
        ),
        (
            "$d as {a: $x, ($x): $v} ?// $z | [$x, $v, $z, $d]",
            r#"{"a":"k","k":1}"#,
            r#"["k",1,null,{"a":"k","k":1}]"#,
        ),
        (
            "def f($n): if $n == 0 then $d else f($n - 1) end; f(3)",
            "[1.0]",
            "[1.0]",
        ),
        (
            "def f($n): if $n == 0 then $d else f($n - 1) end; f(3)",
            "[1]",
            "[1]",
        ),
        (
            "def f($n): if $n == 0 then $d else f($n - 1) end; f(3)",
            r#"{"a":1,"b":2}"#,
            r#"{"a":1,"b":2}"#,
        ),
        (
            "def f($n): if $n == 0 then $d else f($n - 1) end; f(3)",
            r#"{"b":2,"a":1}"#,
            r#"{"b":2,"a":1}"#,
        ),
    ];
    // Twice through, so every program follows one that jq calls equal to it.
    for _ in 0..2 {
        for &(text, d, want) in rows {
            assert_eq!(answer(&with_d(text, d)), want, "{text} with $d = {d}");
        }
    }
}

/// Nothing of a call stays live after it: four calls of a recursive program, each over its own
/// bound value of 200,000 elements, leave the thread's heap where it was, give or take the
/// allocator's own words.
#[test]
fn a_call_keeps_nothing_after_it_returns_8315() {
    let _switch = switch();
    let values: Vec<_> = (0..5)
        .map(|k| {
            let d = format!("[{k},{}]", vec!["1"; 200_000].join(","));
            parse_plain(&d).expect("JSON")
        })
        .collect();
    let program =
        parse("def f($n): if $n == 0 then $d | length else f($n - 1) end; f(3)").expect("parses");
    // A first call outside the window, for whatever a thread sets up once (the prelude).
    assert_eq!(
        answer(&substitute_named_args(&program, [("d", &values[0])])),
        "200001"
    );
    let ((), live, _) = counted(|| {
        for value in &values[1..] {
            let bound = substitute_named_args(&program, [("d", value)]);
            assert_eq!(answer(&bound), "200001");
        }
    });
    assert!(
        live <= 64 * 1024,
        "{live} bytes still live after four calls"
    );
}

/// On a thread whose caller registered a stack budget, a recursion that never ends is refused
/// within it, as the shipped evaluators refused it at their native-stack floor before the machine
/// was on in the library: the machine's state is bounded by the budget's reach, half of it, not by
/// the gigabyte a run with no budget may use. The thread holds no more than its stack's size.
/// `no_std` registers no budget (`with_stack_budget` is a no-op there), so it keeps the gigabyte.
#[cfg(feature = "std")]
#[test]
fn a_registered_stack_budget_bounds_the_machine_8315() {
    let _switch = switch();
    const STACK: usize = 64 * 1024 * 1024;
    let (message, peak) = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| {
            succinctly::jq::with_stack_budget(STACK, || {
                let program = parse("def f: 1 + f; f").expect("parses");
                let (message, _, peak) = counted(|| answer(&program));
                (message, peak)
            })
        })
        .expect("spawns")
        .join()
        .expect("answers");
    assert!(
        message.ends_with("exceeded maximum recursion depth"),
        "{message}"
    );
    // 27 MB in a debug build; 873 MB with the gigabyte budget a run has with no stack budget.
    assert!(
        peak <= STACK as i64,
        "{peak} bytes at the peak, past the thread's stack"
    );
}

/// A borrowed value as an owned one.
fn owned(v: &succinctly::json::StandardJson<'_, Vec<u64>>) -> OwnedValue {
    succinctly::jq::eval_generic::to_owned::<JqSemantics, _>(v).expect("decodes")
}

/// How an entry answered: each output as JSON, and whether every output came back borrowed (a
/// node of the document) rather than owned.
type Answer = (Vec<String>, bool);

fn from_query(result: QueryResult<'_, Vec<u64>>) -> Answer {
    match result {
        QueryResult::One(v) => (vec![owned(&v).to_json()], true),
        QueryResult::OneCursor(c) => {
            let v = c.value();
            (vec![owned(&v).to_json()], true)
        }
        QueryResult::Many(vs) => (vs.iter().map(|v| owned(v).to_json()).collect(), true),
        QueryResult::Owned(v) => (vec![v.to_json()], false),
        QueryResult::ManyOwned(vs) => (vs.iter().map(OwnedValue::to_json).collect(), false),
        QueryResult::None => (Vec::new(), true),
        QueryResult::Error(e) => (vec![format!("error: {}", e.message)], true),
        other => panic!("{other:?}"),
    }
}

fn from_generic(result: GenericResult<succinctly::json::StandardJson<'_, Vec<u64>>>) -> Answer {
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
        other => panic!("{other:?}"),
    }
}

/// The entries [`through_every_entry`] answers through, in its order.
const ENTRIES: [&str; 5] = [
    "eval",
    "eval_with_cursor",
    "eval_full",
    "eval_lenient",
    "eval_generic::eval",
];

/// `program` over `json` through every entry ([`ENTRIES`]).
fn through_every_entry(program: &str, json: &[u8]) -> [Answer; 5] {
    let expr = parse(program).expect("parses");
    let index = JsonIndex::build(json);
    let generic = from_generic(eval_with_cursor_using::<JqSemantics, _>(
        &expr,
        index.root(json),
    ));
    let value = from_generic(succinctly::jq::eval_generic::eval(
        &expr,
        index.root(json).value(),
    ));
    let lenient = eval_lenient::<Vec<u64>, JqSemantics>(&expr, index.root(json))
        .iter()
        .map(|v| owned(v).to_json())
        .collect();
    [
        from_query(eval::<Vec<u64>, JqSemantics>(&expr, index.root(json))),
        generic,
        from_query(eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(json))),
        (lenient, true),
        value,
    ]
}

/// A recursive program that answers nodes of the document answers them as the shipped route does,
/// borrowed, through every entry, with the machine on and off: the machine reads a document of
/// any size through its index for a call that pins no route, and never switches to the
/// materialized document, so a node it answers stays a node. `eval_lenient`, whose result can only
/// borrow, lost every such output when the machine materialized the document; since #8332 it runs
/// the program again without the machine where the machine answers one owned, and answers as
/// before. A program that reaches a path form the machine runs itself still materializes the
/// document: there the other entries, the value entry included since #8332, answer owned values on
/// the machine (`eval`'s documented exception). Every answer is jq 1.7.1's.
/// `std` only: without thread-locals `eval_full` cannot tell the machine took the program, and
/// `eval_lenient` cannot decline it (ADR-0032's #8315 amendment).
#[cfg(feature = "std")]
#[test]
fn a_recursive_program_answers_the_documents_nodes_through_every_entry_8315() {
    let _switch = switch();
    let rows: &[(&str, &str, &[&str], bool)] = &[
        (
            r#"def f: if type == "object" then .a | f else . end; f"#,
            r#"{"a":{"a":"x"}}"#,
            &[r#""x""#],
            true,
        ),
        (
            r#"def f: if type == "array" then .[] | f else . end; f"#,
            r#"[[1,"s"],[[true]]]"#,
            &["1", r#""s""#, "true"],
            true,
        ),
        (
            "def f($x): if $x > 0 then f($x - 1) | .a else . end; f(2)",
            r#"{"a":{"a":7}}"#,
            &["7"],
            true,
        ),
        // #8363 / #8358: `[paths]` now runs over the document node (`over_node`) without
        // materializing the document, so `f` still hands back the borrowed node.
        (
            r#"def f: if type == "object" then .a | f else . end; [paths] as $p | f"#,
            r#"{"a":{"a":"x"}}"#,
            &[r#""x""#],
            true,
        ),
        (
            r#"def f: if type == "object" then .a | f else . end; [path(.a)] as $p | f"#,
            r#"{"a":{"a":"x"}}"#,
            &[r#""x""#],
            false,
        ),
    ];
    for &(program, json, want, borrowed_on) in rows {
        let want: Vec<String> = want.iter().map(|w| (*w).to_string()).collect();
        set_call_machine(false);
        let off = through_every_entry(program, json.as_bytes());
        set_call_machine(true);
        let on = through_every_entry(program, json.as_bytes());
        for (entry, ((out_off, borrowed_off), (out_on, borrowed_on_entry))) in
            ENTRIES.iter().zip(off.iter().zip(&on))
        {
            assert_eq!(out_off, &want, "{entry}, machine off: {program}");
            assert_eq!(out_on, &want, "{entry}, machine on: {program}");
            // On, an entry hands back borrowed whatever it handed back borrowed off (and may hand
            // back borrowed what the shipped route built anew: `eval_full`'s `f(2)`); but for the
            // path-form program, which the machine answers owned through all but `eval_lenient`
            // (the value entry runs on the machine too since #8332).
            if borrowed_on || *entry == "eval_lenient" {
                assert!(
                    !borrowed_off || *borrowed_on_entry,
                    "{entry}, borrowed off and owned on: {program}"
                );
            } else {
                assert!(
                    !borrowed_on_entry,
                    "{entry}, owned on the machine: {program}"
                );
            }
        }
    }
}

/// Nothing is held after a call that fails: a program the machine takes, which reads the whole
/// input (`tojson`) over a document that holds a lone surrogate, fails to decode it, and the code
/// the route compiled for the call goes with the call.
#[test]
fn a_call_that_fails_keeps_nothing_8315() {
    let _switch = switch();
    let d = format!("[{}]", vec!["1"; 200_000].join(","));
    let value = parse_plain(&d).expect("JSON");
    let program = parse(
        "def f($n): if $n == 0 then ($d | length) + (tojson | length) else f($n - 1) end; f(3)",
    )
    .expect("parses");
    let json = br#"["\ud800"]"#;
    let index = JsonIndex::build(json);
    // A call outside the window, for what a thread sets up once (the prelude), of a program that
    // routes and runs through the same entry and leaves nothing behind.
    let warm = parse("def g: if false then g else 0 end; g").expect("parses");
    let _ = eval_full::<Vec<u64>, JqSemantics>(&warm, JsonIndex::build(b"null").root(b"null"));
    let (failed, live, _) = counted(|| {
        let bound = substitute_named_args(&program, [("d", &value)]);
        matches!(
            eval_full::<Vec<u64>, JqSemantics>(&bound, index.root(json)),
            QueryResult::Error(_)
        )
    });
    assert!(failed, "the document fails to decode");
    assert!(live <= 64 * 1024, "{live} bytes still live after the call");
}

/// The machine answers as the shipped route does where the shipped route reads the document
/// lazily, through every entry: a document that holds a lone surrogate where the program does not
/// read, and a run whose memo would have materialized the document's root after it registered
/// more than 64 subtrees. The value entry reads through the node its value is since #8332.
/// Outputs and errors are the shipped route's, and a node it answers borrowed comes back
/// borrowed. A document nested past the materializer's 256 is
/// [`the_machine_reads_a_deep_document_lazily_through_the_prechecked_entries_8315`]'s.
#[cfg(feature = "std")]
#[test]
fn the_machine_reads_the_document_as_lazily_as_the_shipped_route_8315() {
    let _switch = switch();
    let records: Vec<String> = (0..100).map(|k| format!(r#"[{{"k":{k}}}]"#)).collect();
    let records = format!("[{}]", records.join(","));
    let rows: [(&str, &str); 2] = [
        (
            r#"def f: if type == "object" then .a | f else . end; f"#,
            r#"{"a":1,"b":"\ud800"}"#,
        ),
        (
            r#"def f: if type == "array" then .[] | f else . end; [limit(70; .[]) | tojson] as $x | .[99] | f"#,
            &records,
        ),
    ];
    for (program, json) in rows {
        set_call_machine(false);
        let off = through_every_entry(program, json.as_bytes());
        set_call_machine(true);
        let on = through_every_entry(program, json.as_bytes());
        for (entry, (off, on)) in ENTRIES.iter().zip(off.iter().zip(&on)) {
            assert_eq!(on.0, off.0, "{entry}: {program}");
            assert!(
                !off.1 || on.1,
                "{entry}, borrowed off and owned on: {program}"
            );
        }
    }
}

/// A document nested 300 deep, past the materializer's 256 (its innermost container of a 256-deep
/// text sits at depth 255), is read lazily by the machine as by the shipped route. The public
/// jq-mode entries refuse it before the program runs since #8330, as jq 1.7.1's parser does, so
/// the lazy read is reached through the `_prechecked` entries `succinctly jq` calls after its own
/// check (which refuses this document too): with the machine on and off they answer the innermost
/// `1`, borrowed, and the public entries answer jq's refusal either way.
#[cfg(feature = "std")]
#[test]
fn the_machine_reads_a_deep_document_lazily_through_the_prechecked_entries_8315() {
    let _switch = switch();
    let deep = format!("{}1{}", "[".repeat(300), "]".repeat(300));
    let json = deep.as_bytes();
    let expr = parse(r#"def f: if type == "array" then .[0] | f else . end; f"#).expect("parses");
    let index = JsonIndex::build(json);
    let refusal = "error: Exceeds depth limit for parsing at line 1, column 257".to_string();
    for machine in [false, true] {
        set_call_machine(machine);
        let prechecked = [
            from_query(eval_full_prechecked::<Vec<u64>, JqSemantics>(
                &expr,
                index.root(json),
            )),
            from_generic(eval_with_cursor_prechecked::<JqSemantics, _>(
                &expr,
                index.root(json),
            )),
        ];
        let public = [
            from_query(eval::<Vec<u64>, JqSemantics>(&expr, index.root(json))),
            from_query(eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(json))),
            from_generic(eval_with_cursor_using::<JqSemantics, _>(
                &expr,
                index.root(json),
            )),
        ];
        set_call_machine(true);
        for answer in prechecked {
            assert_eq!(answer, (vec!["1".to_string()], true), "machine {machine}");
        }
        for answer in public {
            assert_eq!(answer, (vec![refusal.clone()], true), "machine {machine}");
        }
    }
}

/// `eval_lenient` runs a program the machine takes on it since #8332, one the router sends to the
/// interpreter for a dynamic path included: on a thread with a stack budget, a recursion 100,000
/// deep that the shipped route refuses answers jq's `true` with the machine on, and nothing (the
/// refusal) with it off, as it answered with the machine on from #8315 to #8332.
#[cfg(feature = "std")]
#[test]
fn eval_lenient_runs_a_deep_recursion_on_the_machine_8332() {
    let _switch = switch();
    const STACK: usize = 64 * 1024 * 1024;
    let answers = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| {
            succinctly::jq::with_stack_budget(STACK, || {
                let expr = parse(
                    r#"def f: if . > 0 then (. - 1 | f) and true else true end; path(getpath(["a"])) as $p | 100000 | f"#,
                )
                .expect("parses");
                let json = b"null";
                let index = JsonIndex::build(json);
                [false, true].map(|on| {
                    set_call_machine(on);
                    let n = eval_lenient::<Vec<u64>, JqSemantics>(&expr, index.root(json)).len();
                    set_call_machine(true);
                    n
                })
            })
        })
        .expect("spawns")
        .join()
        .expect("answers");
    assert_eq!(answers, [0, 1]);
}

/// The machine's events while [`GIVEN_BACK`]'s test observes them: how many documents it gave back.
#[cfg(feature = "std")]
static GIVEN_BACK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(feature = "std")]
fn note_given_back(event: succinctly::jq::path_mode::CallMachineEvent) {
    if event == succinctly::jq::path_mode::CallMachineEvent::GivenBack {
        GIVEN_BACK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// #8314's extension programs (`key`, `path`, `parent`, `line`, `at_offset`) reach the machine in
/// the library too, since #8315 turned it on there: each answers through every entry as with the
/// machine off, the shipped route, which is the reference for succinctly's own builtins (ADR-0018
/// rule 5). The expected answers were captured from `succinctly jq` with `SUCCINCTLY_CALL_MACHINE=0`
/// (`tests/jq_cli/i8314.rs`). Two programs the machine gives back to the shipped route over an
/// unpinned run are given back (the observer counts them), `eval_lenient` among them since #8332,
/// and the value entry, which keeps the shipped route for an extension program, answers as with it
/// off.
#[cfg(feature = "std")]
#[test]
fn an_extension_program_answers_as_the_shipped_route_through_every_entry_8315() {
    let _switch = switch();
    // The shipped route's debug frames outgrow a test thread's stack on these programs.
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(extension_rows)
        .expect("spawns")
        .join()
        .expect("joins");
}

/// [`an_extension_program_answers_as_the_shipped_route_through_every_entry_8315`]'s body.
#[cfg(feature = "std")]
fn extension_rows() {
    let json = r#"{"a":{"b":{"b":{"c":3}}},"x":[1,[2,[3]]]}"#;
    let r = "def r(n): if n <= 0 then . else r(n - 1) end; ";
    let rd = "def r($n): if $n <= 0 then . else r($n - 1) end; ";
    // `(program, eval's answer, given back, eval_full's answer with the machine off where it is
    // another)`. With the machine off, `eval_full` runs a program that reads an extension on its
    // own shipped route (`eval_full_unrouted`), whose extension reads answer from stub positions
    // (line and column 0, no key or parent context, no `at_offset`): an error older than #8315.
    // With the machine on it answers as `eval` does; the stub answers are pinned so that a change
    // to either is deliberate.
    let rows: [(String, &str, bool, Option<&str>); 10] = [
        (format!("{r}.a.b | r(2) | key"), r#""b""#, false, None),
        (
            format!("{r}.a.b | r(2) | parent"),
            r#"{"b":{"b":{"c":3}}}"#,
            false,
            None,
        ),
        (
            format!("{r}.x | r(1) | at_offset(9) | [line, column]"),
            "[1,7]",
            false,
            Some("error: at_offset requires document cursor context"),
        ),
        (
            r#"def w: if type == "object" or type == "array" then .[] | w else [path, key] end; w"#
                .to_string(),
            "[[\"a\",\"b\",\"b\",\"c\"],\"c\"]\n[[\"x\",0],0]\n[[\"x\",1,0],0]\n[[\"x\",1,1,0],0]",
            false,
            None,
        ),
        (
            format!(r#"{r}.. | objects | select(has("c")) | r(1) | [key, path]"#),
            r#"["b",["a","b","b"]]"#,
            false,
            None,
        ),
        (
            format!("{r}{{a: {{b: 1}}}} | .a | r(1) | .b | [key, path]"),
            r#"["b",["a","b"]]"#,
            false,
            None,
        ),
        (
            format!("{r}.a as $v | r(1) | $v | [key, path, line]"),
            r#"["a",["a"],1]"#,
            false,
            Some("[[],0]"),
        ),
        (
            format!("{rd}[.[] | r(0) | line]"),
            "[1,1]",
            false,
            Some("[0,0]"),
        ),
        (
            format!("{rd}.a.b | r(0) | [line, column, document_index]"),
            "[1,11,0]",
            false,
            Some("[0,0,0]"),
        ),
        (
            "def w: (.[]? | w), [key, (parent | type)]; [w]".to_string(),
            r#"[["c","object"],["b","object"],["b","object"],["a","object"],[0,"array"],[0,"array"],[0,"array"],[1,"array"],[1,"array"],["x","object"],[]]"#,
            false,
            None,
        ),
    ];
    succinctly::jq::path_mode::observe_call_machine(Some(note_given_back));
    for (program, want, given_back, full_off) in &rows {
        set_call_machine(false);
        let off = through_every_entry(program, json.as_bytes());
        set_call_machine(true);
        GIVEN_BACK.store(0, std::sync::atomic::Ordering::Relaxed);
        let on = through_every_entry(program, json.as_bytes());
        let back = GIVEN_BACK.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(on[0].0.join("\n"), *want, "eval: {program}");
        for (entry, (off, on)) in ENTRIES.iter().zip(off.iter().zip(&on)) {
            match full_off {
                Some(stub) if *entry == "eval_full" => {
                    assert_eq!(off.0.join("\n"), *stub, "{entry} off: {program}");
                    assert_eq!(on.0.join("\n"), *want, "{entry} on: {program}");
                }
                // #8332: `eval_lenient` runs the machine first, which can answer borrowed an
                // extension's value the shipped route answers owned (`key`'s string), and so keep
                // what the shipped route's answer lost: then it is `eval`'s whole answer.
                _ if *entry == "eval_lenient" && on.0 != off.0 => {
                    assert!(off.0.is_empty(), "{entry} off: {program}");
                    assert_eq!(on.0.join("\n"), *want, "{entry} on: {program}");
                    LENIENT_KEPT.with(|kept| kept.borrow_mut().push(program.clone()));
                }
                _ => assert_eq!(on.0, off.0, "{entry}: {program}"),
            }
        }
        // `eval`, `eval_with_cursor`, `eval_full` and `eval_lenient` each give the document back
        // once (#8332: `eval_lenient`'s second run, on the route without the machine, gives back
        // nothing).
        assert_eq!(back, if *given_back { 4 } else { 0 }, "{program}");
    }
    succinctly::jq::path_mode::observe_call_machine(None);
    let kept = LENIENT_KEPT.with(std::cell::RefCell::take);
    assert_eq!(
        kept,
        KEPT_BY_LENIENT.map(|tail| format!("{r}{tail}")),
        "{kept:#?}"
    );
}

/// The rows of [`extension_rows`] whose answer `eval_lenient` keeps with the machine on and lost
/// with it off (#8332, #8611), after the `def r(n)` they start with: `parent` returns a borrowed
/// document node on the machine while the shipped route's owned-identity pipe returns an owned
/// copy through `r(2)`.
#[cfg(feature = "std")]
const KEPT_BY_LENIENT: [&str; 1] = [".a.b | r(2) | parent"];

#[cfg(feature = "std")]
std::thread_local! {
    static LENIENT_KEPT: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// An extension read at the base of a recursion 100,000 deep answers on the machine through the
/// library's document entries, where the shipped route meets its recursion ceiling
/// (`tests/jq_cli/i8314.rs`'s `[key, path]` row).
#[cfg(feature = "std")]
#[test]
fn an_extension_at_the_base_of_a_deep_recursion_answers_in_the_library_8315() {
    let _switch = switch();
    let answers = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            set_call_machine(true);
            let program = parse(
                "def f($n): if $n == 0 then [key, path] else f($n - 1) end; .a.b | f(100000)",
            )
            .expect("parses");
            let json = br#"{"a":{"b":1}}"#;
            let index = JsonIndex::build(json);
            [
                from_query(eval::<Vec<u64>, JqSemantics>(&program, index.root(json))).0,
                from_generic(eval_with_cursor_using::<JqSemantics, _>(
                    &program,
                    index.root(json),
                ))
                .0,
                from_query(eval_full::<Vec<u64>, JqSemantics>(
                    &program,
                    index.root(json),
                ))
                .0,
            ]
        })
        .expect("spawns")
        .join()
        .expect("joins");
    for answer in answers {
        assert_eq!(answer, [r#"["b",["a","b"]]"#]);
    }
}

/// #8611 Decision D2-b: differential fuzz + systematic matrix comparing the call machine (`on`)
/// against the shipped route (`off`) across jq-mode position extensions (`key`, `path`, `parent`,
/// `parent(n)`, `line`, `column`, `document_index`, `file_index`, `filename`, YAML metadata,
/// `at_offset`, `at_position`) over document nodes, built values, absent fields, slices,
/// variables, `def` calls, control flow, folds, loops, and updates.
#[cfg(feature = "std")]
#[test]
fn differential_fuzz_d2b_extensions_8611() {
    let _switch = switch();

    let docs: &[&str] = &[
        "{\n  \"a\": {\n    \"b\": {\"c\": 1},\n    \"d\": [10, 20, 30]\n  },\n  \"xs\": [1, 2, 3],\n  \"s\": \"hi\"\n}",
        r#"{"a":{"b":1,"e":2},"xs":[10,20],"n":0,"u":null}"#,
    ];

    let roots: &[&str] = &[
        ".",
        ".a",
        ".a.b",
        ".a.b.c",
        ".xs[0]",
        ".xs[-1]",
        ".xs[9]",
        ".missing",
        ".a.missing",
        ".xs[0:2]",
        ".xs[0:2][0]",
        ".xs[0:2][-1]",
        ".a[]",
        ".xs[]",
        "..",
        "getpath([\"a\",\"b\"])",
        "getpath([\"xs\",-1])",
        "getpath([\"a\",\"missing\"])",
        ".xs | first",
        ".xs | last",
        ".xs | nth(1)",
        "{\"p\":{\"q\":[10,20]}}",
        "{\"p\":{\"q\":[10,20]}} | .p.q[-1]",
        "{\"p\":{\"q\":[10,20]}} | .p.missing",
        "[1,2,3] | .[-1]",
        "[1,2,3] | .[1:3][0]",
        "keys",
        "keys_unsorted",
        "keys_unsorted | .[0]",
        "keys_unsorted | .[]",
        "to_entries | .[0]",
        ".a | tostring",
        ".a | tojson",
        ".xs | sort | .[0]",
        ".xs | min",
        ".xs | max",
        ".xs | min_by(.)",
        ".xs | max_by(.)",
        ".xs[0] | . + 1",
        ".xs[0] | (. == 1)",
        ".xs[1.0]",
        ".xs[-1.0]",
        ".xs[1.5]",
        ".a | map(.) | .[0]",
        ".a | map_values(.) | .b",
        ".a | with_entries(.key |= . + \"_\") | .b_",
        "try (at_offset(0) | .a.b) catch .",
        "try (at_position(2; 3)) catch .",
        ".a | (.b |= .)",
        ".a | (.b = 99)",
        ".a | delpaths([[\"e\"]]) | .b",
        ".a | setpath([\"z\"]; 7) | .z",
    ];

    let stages: &[&str] = &[
        ".",
        "select(. != null)",
        "objects",
        "arrays",
        "numbers",
        "values",
        "if . != null then . else empty end",
        "if key == \"b\" then parent else . end",
        "try . catch .",
        "try error(\"boom\") catch .",
        "try error({\"e\":[1,2]}) catch .e[-1]",
        "(.)?",
        "(.missing)?",
        "(., .)",
        "(., parent)",
        "(. // 99)",
        "first(.)",
        "last(.)",
        "limit(2; (., parent))",
        "nth(0; .)",
        "skip(0; .)",
        "label $x | .",
        "label $x | (., break $x)",
        ". as $v | $v",
        ". as $v | 0 | $v",
        ". as $v | {\"w\": $v} | .w",
        ". as $v | {\"k\": 1} | $v | parent",
        "[.] as [$x] | $x",
        "[., .] as [$a, $a] | [$a, ($a | key)]",
        "(. as [$x] ?// $x | $x)",
        "{\"k\": .} as {k: $x} | $x",
        "{\"k\": .} as {(\"k\"): $v} | $v",
        "{\"k\": (key // \"none\"), \"p\": path}",
        "def f: .; f",
        "def f(x): x; f(.)",
        "def f($x): $x; f(.)",
        "reduce (1, 2) as $i (.; .)",
        "foreach (1, 2) as $i (.; .; .)",
        "foreach {\"k\": .} as {(\"k\"): $v} (null; $v; $v)",
        "while(false; .)",
        "until(true; .)",
        "[.] | sort_by(-line) | .[0]",
        "[.] | min_by(-line)",
        "[.] | max_by(line)",
        "[.] | group_by(line) | .[0][0]",
        "[.] | unique_by(line) | .[0]",
        "walk(if line > 0 then . else . end)",
        "[paths(line > 0)]",
        "limit(2; repeat(.))",
        "recurse(.[]?)",
        "recurse(.[]?; . != null)",
        "key",
        "path",
        "parent",
        "parent(0)",
        "parent(1)",
        "parent(2)",
        "try parent(-1) catch .",
        "\"k=\\(key // \"none\")\"",
    ];

    let observers: &[&str] = &[
        "key",
        "path",
        "parent",
        "parent(0)",
        "parent(1)",
        "parent(2)",
        "parent(9)",
        "try parent(-1) catch .",
        "line",
        "column",
        "document_index",
        "file_index",
        "anchor",
        "style",
        "line_comment",
        "head_comment",
        "foot_comment",
        "[key, path, line, column, document_index]",
        "try (at_offset(0) | [key, path, line, column]) catch .",
        "try (at_offset(5) | [key, path, line, column]) catch .",
        "try (at_position(1; 1) | [key, path, line, column]) catch .",
        "try (at_position(2; 3) | [key, path, line, column]) catch .",
    ];

    let mut programs: Vec<String> = Vec::new();
    // 1. Systematic coverage: every root x key observers (through recursive `r(2)`).
    for root in roots {
        for obs in [
            "key",
            "path",
            "parent",
            "parent(1)",
            "parent(2)",
            "[line, column, document_index]",
            "try at_offset(0) catch .",
        ] {
            programs.push(format!(
                "def r($n): if $n == 0 then {obs} else r($n - 1) end; {root} | r(2)"
            ));
        }
    }
    // 2. Systematic coverage: every stage on doc node + built node x composite observer.
    for stage in stages {
        for root in [".a.b", "{\"a\":{\"b\":1}} | .a.b", ".a.missing"] {
            programs.push(format!(
                "def r($n): if $n == 0 then {stage} else r($n - 1) end; \
                 {root} | r(1) | [key, path, (parent | type?), line, column]"
            ));
            programs.push(format!(
                "def r($n): if $n == 0 then [key, path, (parent | type?), line, column] \
                 else r($n - 1) end; {root} | {stage} | r(1)"
            ));
        }
    }
    // 3. Deterministic pseudo-random multi-stage fuzz (1,200 programs).
    let mut seed: u64 = 0x8611_d2b0_2026_1212;
    let mut next = || -> usize {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    for _ in 0..1200 {
        let r = roots[next() % roots.len()];
        let s1 = stages[next() % stages.len()];
        let s2 = stages[next() % stages.len()];
        let obs = observers[next() % observers.len()];
        let shape = next() % 4;
        let prog = match shape {
            0 => format!("def r($n): if $n == 0 then {s1} else r($n - 1) end; {r} | r(2) | {obs}"),
            1 => format!("def r($n): if $n == 0 then {obs} else r($n - 1) end; {r} | {s1} | r(1)"),
            2 => format!(
                "def r($n): if $n == 0 then {s2} else r($n - 1) end; {r} | {s1} | r(1) | {obs}"
            ),
            _ => format!(
                "def g($n): if $n == 0 then . else g($n - 1) end; \
                 {r} | g(2) | [{s1} | {obs}]"
            ),
        };
        programs.push(prog);
    }

    static FUZZ_TAKEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static FUZZ_DECLINED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    fn note_fuzz(event: succinctly::jq::path_mode::CallMachineEvent) {
        use succinctly::jq::path_mode::CallMachineEvent;
        match event {
            CallMachineEvent::Taken => {
                FUZZ_TAKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            CallMachineEvent::Declined => {
                FUZZ_DECLINED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            CallMachineEvent::GivenBack => {
                GIVEN_BACK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            _ => {}
        }
    }
    FUZZ_TAKEN.store(0, std::sync::atomic::Ordering::Relaxed);
    FUZZ_DECLINED.store(0, std::sync::atomic::Ordering::Relaxed);
    succinctly::jq::path_mode::observe_call_machine(Some(note_fuzz));
    let mut diffs: Vec<String> = Vec::new();
    let mut total_runs = 0usize;
    for doc in docs {
        let bytes = doc.as_bytes();
        let index = JsonIndex::build(bytes);
        for prog in &programs {
            let expr = parse(prog).unwrap_or_else(|e| panic!("parse failed for `{prog}`: {e:?}"));
            let may_decline = prog.contains("|=")
                || prog.contains(" = 99")
                || prog.contains("map_values")
                || prog.contains("walk(")
                || prog.contains("paths(");
            set_call_machine(false);
            let off = from_query(eval::<Vec<u64>, JqSemantics>(&expr, index.root(bytes)));
            set_call_machine(true);
            GIVEN_BACK.store(0, std::sync::atomic::Ordering::Relaxed);
            let before_declined = FUZZ_DECLINED.load(std::sync::atomic::Ordering::Relaxed);
            let on = from_query(eval::<Vec<u64>, JqSemantics>(&expr, index.root(bytes)));
            let back = GIVEN_BACK.load(std::sync::atomic::Ordering::Relaxed);
            let did_decline =
                FUZZ_DECLINED.load(std::sync::atomic::Ordering::Relaxed) > before_declined;
            total_runs += 1;
            if on.0 != off.0 || back != 0 || (did_decline && !may_decline) {
                diffs.push(format!(
                    "DIFF (given_back={back}, declined={did_decline}) doc={doc:?}\n  prog: {prog}\n  on:  {:?}\n  off: {:?}",
                    on.0, off.0
                ));
                if diffs.len() >= 25 {
                    break;
                }
            }
        }
        if diffs.len() >= 25 {
            break;
        }
    }
    succinctly::jq::path_mode::observe_call_machine(None);
    set_call_machine(true);
    let taken = FUZZ_TAKEN.load(std::sync::atomic::Ordering::Relaxed);
    let declined = FUZZ_DECLINED.load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        diffs.is_empty(),
        "found {} diff(s) across {total_runs} runs (taken={taken}, declined={declined}):\n{}",
        diffs.len(),
        diffs.join("\n")
    );
    assert_eq!(
        taken + declined,
        total_runs,
        "every run must either be taken or accounted as a `code.extensions && code.paths` decline"
    );
    assert!(
        taken >= 3400,
        "expected >= 3400 runs taken by the call machine, got {taken} (declined={declined})"
    );
}

/// #8611 review regressions covering:
/// - `sort_by`/`group_by`/`unique_by`/`min_by`/`max_by`/`walk`/`paths(f)` reading `line`/`key`
///   without prefetch recursion abort and with exact machine/shipped parity on multiline JSON,
/// - duplicate pattern bindings (`[$a, $a]`, `{x:$a, y:$a}`, with and without `?//`),
/// - `?//` destructuring alternatives and computed object pattern keys (`{("k"): $v}`) in `as`
///   and `foreach`,
/// - owned-value entries (`eval_using`, `Prepared::eval_value`) with free-variable leaves on
///   `Vm<DocVal>` (`doc: None`) so `DocVal::view` never panics out-of-bounds.
#[test]
fn d2b_review_regressions_8611() {
    let _switch = switch();
    let multiline = "{\n  \"a\": [\n    {\"x\": 1},\n    {\"x\": 2}\n  ]\n}";
    let bytes = multiline.as_bytes();
    let index = JsonIndex::build(bytes);

    for (doc, filter, want) in [
        // *_by builtins reading `line` (both directly, via bound var, and across recursive `def`)
        (multiline, ".a | sort_by(-line)", r#"[{"x":2},{"x":1}]"#),
        (
            multiline,
            "(.a) as $x | $x | sort_by(-line)",
            r#"[{"x":2},{"x":1}]"#,
        ),
        (
            multiline,
            "def r($n): if $n == 0 then . else r($n - 1) end; .a | r(1) | sort_by(-line)",
            r#"[{"x":2},{"x":1}]"#,
        ),
        (multiline, "(.a) as $x | $x | min_by(-line)", r#"{"x":2}"#),
        (
            multiline,
            "def r($n): if $n == 0 then . else r($n - 1) end; .a | r(1) | min_by(-line)",
            r#"{"x":2}"#,
        ),
        (multiline, "(.a) as $x | $x | max_by(line)", r#"{"x":2}"#),
        (
            multiline,
            "(.a) as $x | $x | group_by(line)",
            r#"[[{"x":1}],[{"x":2}]]"#,
        ),
        (
            multiline,
            "(.a) as $x | $x | unique_by(line)",
            r#"[{"x":1},{"x":2}]"#,
        ),
        (
            r#"[[{"x":1},{"x":2}]]"#,
            ".[0] | sort_by(-line)",
            r#"[{"x":1},{"x":2}]"#,
        ),
        (
            multiline,
            "(.a) as $x | $x | walk(if line > 0 then . else . end)",
            r#"[{"x":1},{"x":2}]"#,
        ),
        (
            multiline,
            "(.a) as $x | $x | [paths(line > 0)]",
            r#"[[0],[0,"x"],[1],[1,"x"]]"#,
        ),
        // Duplicate pattern bindings (bare pattern vs ?// inversion)
        (
            "null",
            "[10, 20] as [$a, $a] | [$a, ($a | key), ($a | path)]",
            "[20,1,[1]]",
        ),
        (
            "null",
            r#"{"x":1,"y":2} as {x: $a, y: $a} | [$a, ($a | key), ($a | path)]"#,
            r#"[1,"x",["x"]]"#,
        ),
        (
            "null",
            "[10, 20] as [$a, $a] ?// $z | [$a, ($a | key), ($a | path)]",
            "[10,0,[0]]",
        ),
        (
            "null",
            r#"{"x":1,"y":2} as {x: $a, y: $a} ?// $z | [$a, ($a | key), ($a | path)]"#,
            r#"[2,"y",["y"]]"#,
        ),
        // ?// destructuring alternatives & computed object pattern keys
        (
            r#"{"a":[1,2]}"#,
            ".a as [$x] ?// $x | $x | [., key, path]",
            r#"[1,0,["a",0]]"#,
        ),
        (
            r#"{"a":9}"#,
            ".a as [$x] ?// $x | $x | [., key, path]",
            r#"[9,"a",["a"]]"#,
        ),
        (
            r#"{"a":{"k":1}}"#,
            r#".a as {("k"): $v} | $v | [., key, path]"#,
            r#"[1,"k",["a","k"]]"#,
        ),
        (
            r#"{"a":[{"k":1},{"k":2}]}"#,
            r#"[foreach .a[] as {("k"): $v} (null; $v; [., key, path])]"#,
            r#"[[1,"k",["a",0,"k"]],[2,"k",["a",1,"k"]]]"#,
        ),
        (
            r#"{"a":[{"k":1},{"k":2}]}"#,
            r#"def r($n): if $n == 0 then . else r($n - 1) end; r(1) | [foreach .a[] as {("k"): $v} (null; $v; [., key, path])]"#,
            r#"[[1,"k",["a",0,"k"]],[2,"k",["a",1,"k"]]]"#,
        ),
        (
            "null",
            "def r($n): if $n == 0 then . else r($n - 1) end; [10, 20] as [$a, $a] | r(1) | [$a, ($a | key), ($a | path)]",
            "[20,1,[1]]",
        ),
        (
            r#"{"a":[1,2]}"#,
            "def r($n): if $n == 0 then . else r($n - 1) end; .a as [$x] ?// $x | r(1) | $x | [., key, path]",
            r#"[1,0,["a",0]]"#,
        ),
        (
            r#"{"a":{"k":1}}"#,
            r#"def r($n): if $n == 0 then . else r($n - 1) end; .a as {("k"): $v} | r(1) | $v | [., key, path]"#,
            r#"[1,"k",["a","k"]]"#,
        ),
        // Dynamic numeric key in object pattern `{($k): $v}` over null or an array
        (
            "null",
            "1 as $k | null as {($k): $v} | ($v | path)",
            "[1]",
        ),
        (
            "null",
            "def r($n): if $n == 0 then . else r($n - 1) end; 1 as $k | null as {($k): $v} | r(1) | ($v | path)",
            "[1]",
        ),
        (
            "null",
            "1 as $k | [10, 20] as {($k): $v} | [$v, ($v | path)]",
            "[20,[1]]",
        ),
        (
            "null",
            "def r($n): if $n == 0 then . else r($n - 1) end; 1 as $k | [10, 20] as {($k): $v} | r(1) | [$v, ($v | path)]",
            "[20,[1]]",
        ),
        (
            "null",
            "def r($n): if $n == 0 then . else r($n - 1) end; (-1) as $k | [10, 20] as {($k): $v} | r(1) | [$v, ($v | key), ($v | path)]",
            "[20,1,[1]]",
        ),
    ] {
        let doc_bytes = doc.as_bytes();
        let doc_index = JsonIndex::build(doc_bytes);
        let expr = parse(filter).unwrap_or_else(|e| panic!("parse failed for `{filter}`: {e:?}"));
        set_call_machine(false);
        let off = from_query(eval::<Vec<u64>, JqSemantics>(
            &expr,
            doc_index.root(doc_bytes),
        ));
        set_call_machine(true);
        let on = from_query(eval::<Vec<u64>, JqSemantics>(
            &expr,
            doc_index.root(doc_bytes),
        ));
        assert_eq!(on.0, off.0, "machine vs shipped mismatch for `{filter}`");
        assert_eq!(
            on.0,
            vec![want.to_string()],
            "unexpected answer for `{filter}`"
        );
    }

    // Owned-value entry (`Prepared::eval_owned_with_file_index` and `Prepared::eval_value`) with
    // free-variable leaves on `Vm<DocVal>` (`doc: None`): must not panic OOB in `DocVal::view`
    // and must match shipped.
    let owned_doc = parse_plain(multiline).unwrap();
    for (filter, want) in [
        (
            r#"def r($n): if $n == 0 then . else r($n - 1) end; "el" as $x | r(1) | [("hello" | contains($x)), ({"a": 1} | .a | key)]"#,
            r#"[true,"a"]"#,
        ),
        (
            "def r($n): if $n == 0 then . else r($n - 1) end; .a as [$first, $second] | r(1) | [$first.x, ($first | key), ($second | path)]",
            r#"[1,0,["a",1]]"#,
        ),
        (
            r#"walk(if (key // null) == "a" then . else . end)"#,
            r#"{"a":[{"x":1},{"x":2}]}"#,
        ),
    ] {
        let expr = parse(filter).unwrap_or_else(|e| panic!("parse failed for `{filter}`: {e:?}"));
        set_call_machine(false);
        let off_prep = succinctly::jq::prepare(&expr);
        let off = from_query(
            off_prep.eval_owned_with_file_index::<Vec<u64>, JqSemantics>(&owned_doc, &[]),
        );
        let off_val = from_generic(off_prep.eval_value(index.root(bytes).value()));
        set_call_machine(true);
        let on_prep = succinctly::jq::prepare(&expr);
        let on = from_query(
            on_prep.eval_owned_with_file_index::<Vec<u64>, JqSemantics>(&owned_doc, &[]),
        );
        let on_val = from_generic(on_prep.eval_value(index.root(bytes).value()));
        assert_eq!(
            on.0, off.0,
            "Prepared::eval_owned_with_file_index machine vs shipped mismatch for `{filter}`"
        );
        assert_eq!(
            on.0,
            vec![want.to_string()],
            "unexpected Prepared::eval_owned_with_file_index answer for `{filter}`"
        );
        assert_eq!(
            on_val.0, off_val.0,
            "Prepared::eval_value machine vs shipped mismatch for `{filter}`"
        );
        assert_eq!(
            on_val.0,
            vec![want.to_string()],
            "unexpected Prepared::eval_value answer for `{filter}`"
        );
    }
    set_call_machine(true);
}

/// #8611 Decision D2-b edge-case & error-path parity between the call machine and the shipped
/// route across `at_offset`/`at_position`, `parent(n)`, `alias`/`filename`/`file_index`,
/// `delpaths`/`setpath`, `getpath`, slices, `sort_by` errors, `while`/`until`/`repeat`/`recurse`,
/// `walk`, `paths(f)`, `debug(msg)`, and destructuring error paths.
#[test]
fn d2b_edge_coverage_8611() {
    let _switch = switch();
    let multiline = "{\n  \"a\": {\n    \"b\": 1\n  },\n  \"x\": [10, 20, 30]\n}";
    let r = "def r($n): if $n == 0 then . else r($n - 1) end;";

    let cases: &[(&str, String, &[&str])] = &[
        // at_offset / at_position errors, optional suppression, break, and built-value refusal
        (
            multiline,
            format!("{r} r(1) | try at_offset(-1) catch ."),
            &[r#""at_offset requires a non-negative integer""#],
        ),
        (
            multiline,
            format!(r#"{r} r(1) | try at_offset("bad") catch ."#),
            &[r#""at_offset requires a non-negative integer""#],
        ),
        (
            multiline,
            format!("{r} r(1) | try at_offset(empty) catch ."),
            &[r#""at_offset requires a non-negative integer""#],
        ),
        (
            multiline,
            format!("{r} r(1) | try at_offset(1, 2) catch ."),
            &[r#""at_offset requires a non-negative integer""#],
        ),
        (multiline, format!("{r} r(1) | at_offset(-1)?"), &[]),
        (
            multiline,
            format!("{r} r(1) | try at_offset(99999) catch ."),
            &[r#""no node at offset 99999""#],
        ),
        (multiline, format!("{r} r(1) | at_offset(99999)?"), &[]),
        (
            multiline,
            format!(r#"{r} {{"a":1}} | r(1) | try at_offset(0) catch ."#),
            &[r#""at_offset requires document cursor context""#],
        ),
        (
            multiline,
            format!(r#"{r} {{"a":1}} | r(1) | at_offset(0)?"#),
            &[],
        ),
        (
            multiline,
            format!("{r} r(1) | label $x | try at_offset(break $x) catch ."),
            &[r#""at_offset requires a non-negative integer""#],
        ),
        (
            multiline,
            format!("{r} r(1) | try at_position(0; 1) catch ."),
            &[r#""at_position requires positive integers for line""#],
        ),
        (
            multiline,
            format!("{r} r(1) | try at_position(1; 0) catch ."),
            &[r#""at_position requires positive integers for column""#],
        ),
        (
            multiline,
            format!("{r} r(1) | try at_position(99; 99) catch ."),
            &[r#""no node at position line 99 column 99""#],
        ),
        (multiline, format!("{r} r(1) | at_position(99; 99)?"), &[]),
        (
            multiline,
            format!(r#"{r} {{"a":1}} | r(1) | try at_position(1; 1) catch ."#),
            &[r#""at_position requires document cursor context""#],
        ),
        (
            multiline,
            format!(r#"{r} {{"a":1}} | r(1) | at_position(1; 1)?"#),
            &[],
        ),
        // parent(n) climbing Pos -> Node -> root, parent(0), past root, and errors
        (
            multiline,
            format!(
                "{r} .a.missing | r(1) | [(parent(0) | path), (parent(1) | path), (parent(2) | path)]"
            ),
            &[r#"[["a","missing"],["a"],[]]"#],
        ),
        (
            multiline,
            format!(
                r#"{r} {{"p":{{"q":1}}}} | .p.q | r(1) | [(parent(0) | path), (parent(1) | path), (parent(2) | path), parent(3)]"#
            ),
            &[r#"[["p","q"],["p"],[]]"#],
        ),
        (
            multiline,
            format!(
                r#"{r} r(1) | [(parent(0) | path), parent(1), (try parent(-1) catch .), (try parent("x") catch .)]"#
            ),
            &[
                r#"[[],"parent(n) requires a non-negative integer argument","expected number, got string"]"#,
            ],
        ),
        // file_index / YAML metadata across scalar & container built values
        (
            multiline,
            format!(
                r#"{r} [((1, 1.5, true, false, null, "hi", [], {{}}) | r(1) | [file_index, anchor, style, line_comment, head_comment, foot_comment])]"#
            ),
            &[
                r#"[[0,"","","","",""],[0,"","","","",""],[0,"","","","",""],[0,"","","","",""],[0,"","","","",""],[0,"","","","",""],[0,"","","","",""],[0,"","","","",""]]"#,
            ],
        ),
        (
            multiline,
            format!(
                "{r} [(.a.b, .x[0], .a) | r(1) | [file_index, anchor, style, line_comment, head_comment, foot_comment]]"
            ),
            &[r#"[[0,"","","","",""],[0,"","","","",""],[0,"","","","",""]]"#],
        ),
        // delpaths & setpath with position extensions (cursor-backed and built-value)
        (
            r#"{"a":1,"b":2}"#,
            "delpaths([.a | path])".to_string(),
            &[r#"{"b":2}"#],
        ),
        (
            "null",
            r#"{"x":1,"y":2} | delpaths([.x | path])"#.to_string(),
            &[r#"{"y":2}"#],
        ),
        (
            r#"{"x":1}"#,
            "setpath([.x | key]; 9)".to_string(),
            &[r#"{"x":9}"#],
        ),
        // getpath errors, optional, and index_opt on built values
        (
            multiline,
            format!(r#"{r} r(1) | try getpath("bad") catch ."#),
            &[r#""Path must be specified as an array""#],
        ),
        (
            multiline,
            format!(r#"{r} 1 | r(1) | try getpath(["a"]) catch ."#),
            &[r#""Cannot index number with string \"a\"""#],
        ),
        (multiline, format!(r#"{r} 1 | r(1) | getpath(["a"])?"#), &[]),
        (
            multiline,
            format!(r#"{r} {{"a":1}} | r(1) | [(.a?, 1[0]?) | [., key]]"#),
            &[r#"[[1,"a"]]"#],
        ),
        // Computed slice bounds fan-out & optional on non-sliceable
        (
            multiline,
            format!("{r} [10, 20, 30] | r(1) | [.[0, 1 : 2] | [., path]]"),
            &[r#"[[[10,20],[{"start":0,"end":2}]],[[20],[{"start":1,"end":2}]]]"#],
        ),
        (multiline, format!("{r} 1 | r(1) | .[0:1]? | path"), &[]),
        // *_by errors & non-array
        (
            multiline,
            format!(r#"{r} [1, 2] | r(1) | try sort_by(error("e") | line) catch ."#),
            &[r#""e""#],
        ),
        (
            multiline,
            format!("{r} 1 | r(1) | try sort_by(line) catch ."),
            &[r#""Cannot iterate over number (1)""#],
        ),
        // while / until / repeat / recurse with positions
        (
            multiline,
            format!(
                r#"{r} {{"a":{{"b":1}}}} | r(1) | [while(. != null; .a? // .b? // null) | [., path]]"#
            ),
            &[r#"[[{"a":{"b":1}},[]],[{"b":1},["a"]],[1,["a","b"]]]"#],
        ),
        (
            multiline,
            format!(
                r#"{r} {{"a":{{"b":1}}}} | r(1) | until(type == "number"; .a? // .b?) | [., key, path]"#
            ),
            &[r#"[1,"b",["a","b"]]"#],
        ),
        (multiline, format!("{r} r(1) | repeat(empty | key)"), &[]),
        (
            multiline,
            format!("{r} r(1) | [limit(2; repeat(.a | key))]"),
            &[r#"["a","a"]"#],
        ),
        (
            multiline,
            format!(
                r#"{r} {{"a":{{"b":1}}}} | r(1) | [recurse(.[]?; type == "object" or key == "b") | [., path]]"#
            ),
            &[r#"[[{"a":{"b":1}},[]],[{"b":1},["a"]],[1,["a","b"]]]"#],
        ),
        // walk dropping scalar key (containers are rebuilt as fresh roots before `f` runs) + error
        (
            multiline,
            r#"walk(if (key // null) == "b" then empty else . end)"#.to_string(),
            &[r#"{"a":{},"x":[10,20,30]}"#],
        ),
        (
            multiline,
            r#"try walk(if (key // null) == "b" then error("w") else . end) catch ."#.to_string(),
            &[r#""w""#],
        ),
        (
            multiline,
            "first(paths(line > 0))".to_string(),
            &[r#"["a"]"#],
        ),
        (
            multiline,
            r#"try paths(if (key // null) == "b" then error("p") else true end) catch ."#
                .to_string(),
            &[r#"["a"]"#, r#""p""#],
        ),
        // debug(msg) error inside msg
        (
            multiline,
            format!(r#"{r} r(1) | try debug(error("d") | line) catch ."#),
            &[r#""d""#],
        ),
        // foreach with ?// fallback & extract, destructuring error paths
        (
            multiline,
            format!(
                r#"{r} r(1) | [foreach ({{"a":1}}, 2) as {{a: $v}} ?// $v (0; $v; [., key?, path])]"#
            ),
            &[r#"[[1,"a",["a"]],[2,[]]]"#],
        ),
        (
            multiline,
            format!("{r} r(1) | try (1 as [$x] | ($x | key)) catch ."),
            &[r#""Cannot index number with number""#],
        ),
        (
            multiline,
            format!(r#"{r} r(1) | try ({{"a":1}} as {{(error("k")): $v}} | ($v | key)) catch ."#),
            &[r#""k""#],
        ),
    ];

    for (doc, filter, want) in cases {
        let doc_bytes = doc.as_bytes();
        let doc_index = JsonIndex::build(doc_bytes);
        let expr = parse(filter).unwrap_or_else(|e| panic!("parse failed for `{filter}`: {e:?}"));
        set_call_machine(false);
        let off = from_query(eval::<Vec<u64>, JqSemantics>(
            &expr,
            doc_index.root(doc_bytes),
        ));
        set_call_machine(true);
        let on = from_query(eval::<Vec<u64>, JqSemantics>(
            &expr,
            doc_index.root(doc_bytes),
        ));
        assert_eq!(on.0, off.0, "machine vs shipped mismatch for `{filter}`");
        let want_vec: Vec<String> = want.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(on.0, want_vec, "unexpected answer for `{filter}`");
    }

    // `alias` and `filename` are parsed in yq mode only, but a library caller can pass a
    // yq-parsed AST into `JqSemantics`: verify machine/shipped parity on scalars, containers,
    // and document nodes.
    let yq_ast_doc = r#"{"s":"hi","n":42,"b":true,"z":null,"arr":[1]}"#;
    let yq_bytes = yq_ast_doc.as_bytes();
    let yq_index = JsonIndex::build(yq_bytes);
    for (filter, want) in [
        (
            format!(
                r#"{r} [((1, 1.5, true, false, null, "hi", [], {{}}) | r(1) | [alias, filename])]"#
            ),
            r#"[["1",""],["1.5",""],["true",""],["false",""],["null",""],["hi",""],["",""],["",""]]"#,
        ),
        (
            format!("{r} [(.s, .n, .b, .z, .arr) | r(1) | [alias, filename]]"),
            r#"[["hi",""],["42",""],["true",""],["null",""],["",""]]"#,
        ),
    ] {
        let expr = succinctly::jq::parse_with_mode_and_extensions(
            &filter,
            succinctly::jq::ParserMode::Yq,
            true,
        )
        .unwrap_or_else(|e| panic!("yq-mode parse failed for `{filter}`: {e:?}"));
        set_call_machine(false);
        let off = from_query(eval::<Vec<u64>, JqSemantics>(
            &expr,
            yq_index.root(yq_bytes),
        ));
        set_call_machine(true);
        let on = from_query(eval::<Vec<u64>, JqSemantics>(
            &expr,
            yq_index.root(yq_bytes),
        ));
        assert_eq!(on.0, off.0, "machine vs shipped mismatch for `{filter}`");
        assert_eq!(
            on.0,
            vec![want.to_string()],
            "unexpected answer for `{filter}`"
        );
    }
    set_call_machine(true);
}
