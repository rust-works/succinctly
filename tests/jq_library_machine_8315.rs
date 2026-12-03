//! #8315: the call machine is on by default in the library. These pin what an in-process caller
//! gets from it that the CLI's pinned route does not exercise: each call compiles its own program
//! (no answer from another program's code, nothing kept between calls), and a thread on which the
//! caller registered a stack budget bounds the machine's state by it.
//!
//! The answers to the `$d` programs were captured from `/usr/bin/jq` (1.7.1, macOS arm64) with
//! `--argjson d`. Memory is counted by a global allocator gated to the calling thread, so the
//! harness's other threads and the other tests in this file cannot add to the window.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use succinctly::jq::{
    eval, parse, parse_plain, substitute_named_args, JqSemantics, OwnedValue, QueryResult,
};
use succinctly::json::JsonIndex;

thread_local! {
    // `(live, peak)` in bytes while this thread is counting, `None` otherwise. Const-initialized
    // with no destructor, so reading it from inside the allocator never allocates.
    static LIVE: Cell<Option<(i64, i64)>> = const { Cell::new(None) };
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
