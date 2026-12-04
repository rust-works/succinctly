//! #8320: jq numbers a label instance from one counter per run (`{"__jq": n}`, #7719), and a
//! library call is a run of its own: it starts at 0 whatever ran before it, as `jq -nc` does for a
//! fresh process. Only a run that holds its program pinned (`path_mode::pin_route`, which is what
//! `succinctly jq` does for all of its inputs) goes on counting from one document to the next, as
//! jq does across the inputs and the files of one invocation.
//!
//! Every expected number was captured from `/usr/bin/jq` (1.7.1):
//! `jq -nc '[label $f | try break $f catch .]'` is `[{"__jq":0}]` on each fresh run, and
//! `echo '1 2 3' | jq -c '[label $f | try break $f catch .]'` is `0`, `1`, `2` over the three inputs.
//!
//! The pin and the count are per thread, and each test runs on its own, so the tests here cannot
//! see each other's runs. The call machine's switch is process-wide, though: the test that turns it
//! off, and every other test here, take [`SWITCH`].

use std::sync::{Mutex, MutexGuard, PoisonError};

use succinctly::jq::eval_generic::{eval_with_cursor_using, GenericResult};
#[cfg(feature = "std")]
use succinctly::jq::path_mode::pin_route;
use succinctly::jq::{
    eval, eval_full, eval_lenient, eval_owned_with_file_index, parse, set_call_machine, Expr,
    JqSemantics, OwnedValue, QueryResult,
};
use succinctly::json::{JsonIndex, StandardJson};

/// Held by every test in this file: one of them switches the call machine off for a while.
static SWITCH: Mutex<()> = Mutex::new(());

fn switch() -> MutexGuard<'static, ()> {
    SWITCH.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The program of the issue: one label, broken and caught, over each call's input.
const LABEL: &str = "[label $f | try break $f catch .]";
/// [`LABEL`] as a boolean a borrowed answer can carry: whether its JSON is `[{"__jq":0}]`'s
/// length, 12 characters while the number has one digit (a count carried across calls reaches
/// 10 at the 11th call and lengthens it).
const LABEL_LENGTH: &str = "[label $f | try break $f catch .] | tojson | length == 12";

fn json(value: QueryResult<'_, Vec<u64>>) -> String {
    match value {
        QueryResult::Owned(v) => v.to_json(),
        other => panic!("{other:?}"),
    }
}

/// Every entry of the library that runs a label program, as `(name, call)`; each call evaluates
/// `expr` over `null` and answers the one output's JSON.
type Entry = (&'static str, fn(&Expr) -> String);

fn via_eval(expr: &Expr) -> String {
    let index = JsonIndex::build(b"null");
    json(eval::<Vec<u64>, JqSemantics>(expr, index.root(b"null")))
}

fn via_eval_full(expr: &Expr) -> String {
    let index = JsonIndex::build(b"null");
    json(eval_full::<Vec<u64>, JqSemantics>(
        expr,
        index.root(b"null"),
    ))
}

fn via_eval_with_cursor(expr: &Expr) -> String {
    let index = JsonIndex::build(b"null");
    match eval_with_cursor_using::<JqSemantics, _>(expr, index.root(b"null")) {
        GenericResult::Owned(v) => v.to_json(),
        other => panic!("{other:?}"),
    }
}

fn via_eval_owned(expr: &Expr) -> String {
    json(eval_owned_with_file_index::<Vec<u64>, JqSemantics>(
        expr,
        &OwnedValue::Null,
        &[],
    ))
}

const ENTRIES: [Entry; 4] = [
    ("eval", via_eval),
    ("eval_full", via_eval_full),
    ("eval_with_cursor_using", via_eval_with_cursor),
    ("eval_owned_with_file_index", via_eval_owned),
];

/// The same `Expr`, called three times: each call starts at 0 (main answered 0, 1, 2).
#[test]
fn one_expr_called_again_starts_at_zero_8320() {
    let _switch = switch();
    let expr = parse(LABEL).expect("parses");
    for (name, call) in ENTRIES {
        for round in 0..3 {
            assert_eq!(call(&expr), r#"[{"__jq":0}]"#, "{name}, call {round}");
        }
    }
}

/// A program parsed afresh for each call, which the allocator may put at the address of the one
/// before: it starts at 0 whatever stood there (main answered 0, 1, 2).
#[test]
fn a_fresh_parse_at_a_reused_address_starts_at_zero_8320() {
    let _switch = switch();
    for (name, call) in ENTRIES {
        for round in 0..3 {
            let expr = parse(LABEL).expect("parses");
            assert_eq!(call(&expr), r#"[{"__jq":0}]"#, "{name}, call {round}");
        }
    }
}

/// A program that advances the counter before it counts (`first(1)` is a label of jq's
/// `builtin.jq`) answers the same number on every call, jq's `[{"__jq":1}]`.
#[test]
fn a_program_that_advances_the_count_answers_alike_each_call_8320() {
    let _switch = switch();
    let expr = parse("first(1) as $x | [label $f | try break $f catch .]").expect("parses");
    for (name, call) in ENTRIES {
        for round in 0..3 {
            assert_eq!(call(&expr), r#"[{"__jq":1}]"#, "{name}, call {round}");
        }
    }
}

/// Two programs called in turn do not see each other's count.
#[test]
fn two_programs_in_turn_do_not_share_a_count_8320() {
    let _switch = switch();
    let plain = parse(LABEL).expect("parses");
    let advancing = parse("first(1) as $x | first(1) as $y | [label $f | try break $f catch .]")
        .expect("parses");
    for _ in 0..3 {
        assert_eq!(via_eval(&plain), r#"[{"__jq":0}]"#);
        assert_eq!(via_eval(&advancing), r#"[{"__jq":2}]"#);
    }
}

/// `eval_lenient`, which answers borrowed values only, over [`LABEL_LENGTH`], called 12 times.
#[test]
fn eval_lenient_starts_at_zero_8320() {
    let _switch = switch();
    let index = JsonIndex::build(b"null");
    let expr = parse(LABEL_LENGTH).expect("parses");
    for round in 0..12 {
        let out = eval_lenient::<Vec<u64>, JqSemantics>(&expr, index.root(b"null"));
        assert!(
            matches!(out.as_slice(), [StandardJson::Bool(true)]),
            "call {round}"
        );
    }
}

/// A run whose program is pinned, which is what `succinctly jq` does, counts across its calls as
/// jq counts across its inputs (`echo '1 2 3' | jq -c ...` is 0, 1, 2), and a call made after
/// the pin is dropped starts again at 0.
#[cfg(feature = "std")]
#[test]
fn a_pinned_run_counts_across_its_documents_and_ends_with_its_pin_8320() {
    let _switch = switch();
    let expr = parse(LABEL).expect("parses");
    assert_eq!(via_eval(&expr), r#"[{"__jq":0}]"#);
    {
        let _pin = pin_route(&expr);
        for number in 0..3 {
            assert_eq!(
                via_eval(&expr),
                format!(r#"[{{"__jq":{number}}}]"#),
                "pinned"
            );
        }
        // A run of another program, unpinned, neither resumes this count nor disturbs it.
        let other = parse(LABEL).expect("parses");
        assert_eq!(via_eval_full(&other), r#"[{"__jq":0}]"#);
        assert_eq!(via_eval(&expr), r#"[{"__jq":3}]"#);
    }
    assert_eq!(via_eval(&expr), r#"[{"__jq":0}]"#);
    // A new pin starts a new run, even at the address the last one was pinned at.
    let _pin = pin_route(&expr);
    assert_eq!(via_eval(&expr), r#"[{"__jq":0}]"#);
    assert_eq!(via_eval(&expr), r#"[{"__jq":1}]"#);
}

/// A label under a recursive `def` runs on the call machine, which numbers its labels from the
/// same counter, and with the machine off on the interpreter: both start each call at 0, and
/// both advance by the one label the program enters (`f(2)` is jq's `[{"__jq":0}]`).
#[test]
fn the_call_machine_and_the_interpreter_start_each_call_at_zero_8320() {
    let _switch = switch();
    let expr = parse(
        "def f($n): if $n == 0 then [label $f | try break $f catch .] else f($n - 1) end; f(2)",
    )
    .expect("parses");
    for machine in [true, false] {
        set_call_machine(machine);
        for (name, call) in ENTRIES {
            for round in 0..3 {
                let answer = call(&expr);
                assert_eq!(
                    answer, r#"[{"__jq":0}]"#,
                    "{name}, call {round}, machine {machine}"
                );
            }
        }
    }
    set_call_machine(true);
}
