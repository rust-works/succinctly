//! A tail-recursive `def` holds no memory per round (#5379).
//!
//! jq runs `def f: if . < 300000 then . + 1 | f else . end; 0 | f` in constant
//! space (it compiles the call to a jump), and so must the evaluators here once
//! they loop in place: a loop that kept what a round bound -- the body it
//! installed, the retention scope of the call, a frame -- would hold it for as
//! many rounds as the recursion is long.
//!
//! The assertion is on that proportion: the live-heap high-water mark of the
//! same program at ten times the depth, in the same process, against a bound
//! that no per-round allocation of even a few words could meet (a round retained
//! 16 bytes would add 3 MB at the deep end). Counting is gated to the calling
//! thread, so the harness's other threads and the other tests in this file
//! cannot add to the window.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use succinctly::jq::eval_generic::{eval_each_with_cursor_using, GenericResult};
use succinctly::jq::{eval_full, parse, JqSemantics, OwnedValue, QueryResult};
use succinctly::json::JsonIndex;

thread_local! {
    // `(live, peak)` in bytes while this thread is counting, `None` otherwise.
    // Const-initialized with no destructor, so reading it from inside the
    // allocator never allocates.
    static LIVE: Cell<Option<(i64, i64)>> = const { Cell::new(None) };
}

struct Peak;

fn note(delta: i64) {
    // `try_with` so the allocator itself can never panic.
    let _ = LIVE.try_with(|cell| {
        if let Some((live, peak)) = cell.get() {
            let live = live + delta;
            cell.set(Some((live, peak.max(live))));
        }
    });
}

// A counting global allocator is the whole point of this test, and
// `GlobalAlloc` is an unsafe trait, so the unsafe code is opted back in here
// and only here.
#[allow(unsafe_code)] // STYLE-0004: a test-only counting allocator, forwarding to `System` unchanged.
                      // SAFETY: every method forwards its arguments unchanged to `System`, which upholds
                      // `GlobalAlloc`'s contract; the only addition is a counter update that neither
                      // allocates nor touches the pointer.
unsafe impl GlobalAlloc for Peak {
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

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size as i64 - layout.size() as i64);
        // SAFETY: `ptr`, `layout` and `new_size` are the caller's, passed straight to
        // `System`, and `ptr` came from `System` through this allocator's `alloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note(-(layout.size() as i64));
        // SAFETY: `ptr` and `layout` are the caller's, passed straight to `System`, and
        // `ptr` came from `System` through this allocator's `alloc`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Peak = Peak;

/// Closes the window when dropped, so a `run` that panics cannot leave the
/// thread counting through the unwind.
struct Window;

impl Drop for Window {
    fn drop(&mut self) {
        let _ = LIVE.try_with(|cell| cell.set(None));
    }
}

/// Every test here measures the shipped evaluators' tail loop (#5379), so each turns the call
/// machine off first: it is on by default in the library since #8315, and the switch is
/// process-wide, so the tests of this binary must agree on it, which they do. The machine has its
/// own tail jump (ADR-0032), but a body that declares a `def` (`def f: def g: f; ...`) keeps a
/// frame per round on it, as it does in jq 1.7.1 (peak RSS 13 MB at 100,000 levels, 78 MB at
/// 1,000,000, 153 MB at 3,000,000), where the shipped loop holds none.
fn shipped_route() {
    succinctly::jq::set_call_machine(false);
}

/// The most bytes `run` held live at once on this thread, and what it returned.
/// Memory the window frees that it did not allocate only lowers the figure.
fn peak_live<R>(run: impl FnOnce() -> R) -> (i64, R) {
    let window = Window;
    LIVE.with(|cell| cell.set(Some((0, 0))));
    let result = run();
    let (_, peak) = LIVE
        .with(|cell| cell.replace(None))
        .expect("the window was opened above");
    drop(window);
    (peak, result)
}

/// How far past the shallow run's peak the deep run's may go: what a handful of
/// allocator size classes and a grown `Vec` of the sink's can account for, and
/// a small fraction of one retained word per round.
const SLACK: i64 = 256 * 1024;

/// A program of a given depth.
type Program = fn(u64) -> String;

const SHALLOW: u64 = 10_000;
const DEEP: u64 = 200_000;

/// `query` through the streaming entry (what `succinctly jq` drives): its one
/// integer output, and the peak live heap of one run after a warm-up run.
fn streaming(query: &str) -> (i64, i64) {
    let json = b"null";
    let index = JsonIndex::build(json);
    let expr = parse(query).expect("parse");
    let run = || {
        let mut answered = None;
        let escaped =
            eval_each_with_cursor_using::<JqSemantics, _>(&expr, index.root(json), &mut |result| {
                match result {
                    GenericResult::Owned(OwnedValue::Int(n)) => answered = Some(n),
                    GenericResult::Error(e) => panic!("`{query}` failed: {e:?}"),
                    _ => panic!("`{query}` did not settle to one integer"),
                }
                true
            });
        assert!(escaped.is_none(), "`{query}` ended early: {escaped:?}");
        answered.expect("one output")
    };
    run();
    let (peak, answered) = peak_live(run);
    (answered, peak)
}

/// `query` over the document `0`, through the streaming entry: the loop starts at a node of
/// the document, not at a literal the owned bridge hands on.
fn streaming_over_a_node(query: &str) -> (i64, i64) {
    let json = b"0";
    let index = JsonIndex::build(json);
    let expr = parse(query).expect("parse");
    let run = || {
        let mut answered = None;
        let escaped =
            eval_each_with_cursor_using::<JqSemantics, _>(&expr, index.root(json), &mut |result| {
                match result {
                    GenericResult::Owned(OwnedValue::Int(n)) => answered = Some(n),
                    GenericResult::Error(e) => panic!("`{query}` failed: {e:?}"),
                    _ => panic!("`{query}` did not settle to one integer"),
                }
                true
            });
        assert!(escaped.is_none(), "`{query}` ended early: {escaped:?}");
        answered.expect("one output")
    };
    run();
    let (peak, answered) = peak_live(run);
    (answered, peak)
}

/// `query` through `eval_full`, the value evaluator.
fn value_route(query: &str) -> (i64, i64) {
    let json = b"null";
    let index = JsonIndex::build(json);
    let expr = parse(query).expect("parse");
    let run = || match eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(json)) {
        QueryResult::Owned(OwnedValue::Int(n)) => n,
        _ => panic!("`{query}` did not settle to one integer"),
    };
    run();
    let (peak, answered) = peak_live(run);
    (answered, peak)
}

fn assert_flat(route: &str, program: Program, measure: fn(&str) -> (i64, i64)) {
    let (shallow_answer, shallow) = measure(&program(SHALLOW));
    let (deep_answer, deep) = measure(&program(DEEP));
    assert_eq!(shallow_answer as u64, SHALLOW, "{route}: shallow answer");
    assert_eq!(deep_answer as u64, DEEP, "{route}: deep answer");
    // Verify the counting allocator itself is active (a zero-allocation tail loop
    // legitimately reports `shallow == 0` and `deep == 0`).
    let (probe, _) = peak_live(|| std::hint::black_box(vec![0u8; 64]));
    assert!(
        probe >= 64,
        "{route}: the counter is not counting (probe saw {probe} bytes)"
    );
    assert!(
        deep <= shallow + SLACK,
        "{route}: peak live heap grew with depth: {shallow} bytes at {SHALLOW} levels, \
         {deep} at {DEEP}"
    );
}

#[test]
fn a_tail_loop_holds_no_memory_per_round_5379() {
    shipped_route();
    let shapes: [(&str, Program); 5] = [
        ("if/pipe", |n| {
            format!("def f: if . < {n} then . + 1 | f else . end; 0 | f")
        }),
        ("through a nested def", |n| {
            format!("def f: def g: f; if . < {n} then . + 1 | g else . end; 0 | f")
        }),
        ("with an as binding", |n| {
            format!("def f: if . < {n} then . as $x | $x + 1 | f else . end; 0 | f")
        }),
        // The call is the document's own node on the first round, and the loop keeps the
        // `as` bindings of a def declared in the body, which is a fresh definition each round.
        ("a def declared under an as", |n| {
            format!("def f: . as $x | def g: if $x < {n} then $x + 1 | f else $x end; g; 0 | f")
        }),
        ("through a wrapper", |n| {
            format!("def f: if . < {n} then . + 1 | f else . end; def g: f; 0 | g")
        }),
    ];
    for (shape, program) in shapes {
        assert_flat(&format!("streaming, {shape}"), program, streaming);
        assert_flat(&format!("value route, {shape}"), program, value_route);
    }
}

/// The loop starts at a node of the document: the document evaluator's own loop, which carries
/// a node and its cursor rather than a built value.
#[test]
fn a_tail_loop_over_a_document_node_holds_no_memory_per_round_5379() {
    shipped_route();
    let shapes: [(&str, Program); 2] = [
        ("if/pipe", |n| {
            format!("def f: if . < {n} then . + 1 | f else . end; f")
        }),
        ("with an as binding", |n| {
            format!("def f: if . < {n} then . as $x | $x + 1 | f else . end; f")
        }),
    ];
    for (shape, program) in shapes {
        assert_flat(
            &format!("streaming over a node, {shape}"),
            program,
            streaming_over_a_node,
        );
    }
}

/// A call in the loop's body that is not a tail call does not keep its call tree: the nodes of
/// a body reused round after round would turn hot on the second round (#3148) and keep it, where
/// a nested call's fresh nodes are freed as they return. `fib(18)` is about 8,000 calls, 14 MB
/// kept and under a megabyte not.
///
/// Also under `--no-default-features`, where there is no thread-local scope stack to free a
/// call's tree when it returns: a first reach is simply not kept (#5422, see `retention_scope`).
#[test]
fn a_non_tail_call_in_a_loop_body_is_not_kept_5379() {
    shipped_route();
    let program = "def fib(n): if n < 2 then n else fib(n - 1) + fib(n - 2) end; \
                   def f: if . < 5 then . + (fib(18) * 0) + 1 | f else . end; 0 | f";
    let (answer, peak) = streaming(program);
    assert_eq!(answer, 5);
    assert!(
        peak < 1024 * 1024,
        "the loop held {peak} bytes: a call tree kept across rounds"
    );
}

/// What `query` still holds when its first run returns, with the parsed expression alive (#5422).
///
/// The retention that matters is what the expression keeps for the next run, which a second-run
/// peak cannot see: it finds the bound bodies already there and allocates nothing.
fn retained_after_first_run(query: &str) -> (i64, i64) {
    let json = b"null";
    let index = JsonIndex::build(json);
    let expr = parse(query).expect("parse");
    let window = Window;
    LIVE.with(|cell| cell.set(Some((0, 0))));
    let mut answered = None;
    let escaped =
        eval_each_with_cursor_using::<JqSemantics, _>(&expr, index.root(json), &mut |result| {
            match result {
                GenericResult::Owned(OwnedValue::Int(n)) => answered = Some(n),
                GenericResult::Error(e) => panic!("`{query}` failed: {e:?}"),
                _ => panic!("`{query}` did not settle to one integer"),
            }
            true
        });
    let (live, _) = LIVE
        .with(|cell| cell.replace(None))
        .expect("the window was opened above");
    drop(window);
    assert!(escaped.is_none(), "`{query}` ended early: {escaped:?}");
    (answered.expect("one output"), live)
}

/// A call tree evaluated once is freed as it returns, in every build: `fib(14)` is about 1,200
/// calls and 2 MB kept. The `no_std` build has no scope stack to free it with, so it declines to
/// keep a node's body on the first reach instead (#5422).
///
/// `fib(14)`, not `fib(21)` (59 MB kept): a debug test thread's 2 MiB stack overflows on the
/// deeper call. Both builds hold about 2 KB; the bound leaves room for allocator size classes
/// and nothing near a kept level of the tree.
#[test]
fn a_call_tree_evaluated_once_is_not_retained_5422() {
    shipped_route();
    let program = "def fib(n): if n < 2 then n else fib(n - 1) + fib(n - 2) end; fib(14)";
    let (answer, retained) = retained_after_first_run(program);
    assert_eq!(answer, 377);
    assert!(
        retained < 16 * 1024,
        "the expression kept {retained} bytes of the call tree after one evaluation"
    );
}
