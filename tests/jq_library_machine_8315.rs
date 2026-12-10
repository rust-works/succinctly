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
            true,
            None,
        ),
        (
            format!("{r}{{a: {{b: 1}}}} | .a | r(1) | .b | [key, path]"),
            r#"["b",["a","b"]]"#,
            true,
            None,
        ),
        (
            format!("{r}.a as $v | r(1) | $v | [key, path, line]"),
            r#"["a",["a"],1]"#,
            false,
            None,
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
            Some(
                r#"[["c","object"],["b","object"],["b","object"],["a","object"],[0,"array"],[0,"array"],[0,"array"],[1,"array"],[1,"array"],["x","object"],[null,"object"]]"#,
            ),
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
/// with it off (#8332), after the `def r(n)` they start with.
#[cfg(feature = "std")]
const KEPT_BY_LENIENT: [&str; 1] = [".a.b | r(2) | key"];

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
