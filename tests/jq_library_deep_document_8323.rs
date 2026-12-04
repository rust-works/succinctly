//! #8323: a library caller that registered no `with_stack_budget` and evaluates a program over a
//! document nested past `MAX_VALUE_TREE_DEPTH` (384) levels gets an error result from every entry,
//! never a panic.
//!
//! `assert_value_tree_depth` holds only on a thread with a registered stack floor, so on an
//! ordinary caller's thread `to_owned_at_depth` and the walkers beside it used to panic where they
//! should refuse. `eval` was the one entry that contained the panic (`contain_depth_panic`);
//! `eval_full`, the generic evaluator's entries and `eval_lenient` let it through.
//!
//! Since #8330 the jq-mode document entries refuse this document before the program runs, with
//! jq's parse refusal, so they never reach the guards below for it. The entries that do are
//! `eval_generic::eval`, which is handed a value and has no text to check, the yq-mode entries,
//! which yq's limit does not refuse, and the `_prechecked` entries `succinctly jq` calls after its
//! own check: those keep the containment of #8323 tested.
//!
//! Every case runs on a fresh thread, so no stack budget and no value-depth floor is registered
//! on it, with a stack large enough that the refusal is the bound under test rather than the
//! thread's own overflow. The machine switch is process-wide, so every test takes [`SWITCH`].
//!
//! Needs `std`: threads and `catch_unwind` are the harness.

#![cfg(feature = "std")]

use std::sync::Mutex;

use succinctly::jq::eval_generic::{
    eval_with_cursor_prechecked, eval_with_cursor_using, GenericResult,
};
use succinctly::jq::{
    eval, eval_full, eval_full_prechecked, eval_lenient, parse, set_call_machine, JqSemantics,
    QueryResult, YqSemantics,
};
use succinctly::json::JsonIndex;

/// Held by every test: the call machine switch is process-wide.
static SWITCH: Mutex<()> = Mutex::new(());

fn switch() -> std::sync::MutexGuard<'static, ()> {
    SWITCH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A document nested well past the value-tree bound (384) and the parse bound (256).
fn deep_document() -> String {
    format!("{}1{}", "[".repeat(500), "]".repeat(500))
}

/// The programs of #8323 that materialize the document or a deep part of it. None holds a `def`,
/// so the call machine never runs them.
const PROGRAMS: [&str; 4] = [
    "[paths] | length",
    "[..] | length",
    "tojson | length",
    ". as $d | .[0] | $d | length",
];

/// The entries of the library that evaluate a program over a document, in the order of
/// [`answer`].
const ENTRIES: [&str; 10] = [
    "eval",
    "eval_with_cursor",
    "eval_full",
    "eval_lenient",
    "eval_generic::eval",
    "eval_full_prechecked",
    "eval_with_cursor_prechecked",
    "eval yq",
    "eval_full yq",
    "eval_with_cursor_using yq",
];

/// What one entry answered: the error's message, or `None` for an answer that is no error.
/// A panic is the `Err` of the thread's join.
type Outcome = Option<String>;

fn error_of(result: &QueryResult<'_>) -> Outcome {
    match result {
        QueryResult::Error(e) => Some(e.message.clone()),
        QueryResult::Partial(_, control) => Some(format!("{control:?}")),
        _ => None,
    }
}

fn generic_error_of<V: succinctly::jq::document::DocumentValue>(
    result: &GenericResult<V>,
) -> Outcome {
    match result {
        GenericResult::Error(e) => Some(e.message.clone()),
        GenericResult::Partial(_, control) => Some(format!("{control:?}")),
        _ => None,
    }
}

/// `program` over `json` through `entry`, on a thread of its own that registers nothing.
fn answer(entry: &str, program: &str, json: &str) -> Result<Outcome, String> {
    let (entry, program, json) = (entry.to_string(), program.to_string(), json.to_string());
    let handle = std::thread::Builder::new()
        .name("no-stack-budget".into())
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            let expr = parse(&program).expect("parses");
            let bytes = json.as_bytes();
            let index = JsonIndex::build(bytes);
            match entry.as_str() {
                "eval" => error_of(&eval::<Vec<u64>, JqSemantics>(&expr, index.root(bytes))),
                "eval_full" => error_of(&eval_full::<Vec<u64>, JqSemantics>(
                    &expr,
                    index.root(bytes),
                )),
                "eval_lenient" => {
                    // Its answer is the values only: an error is an empty list.
                    let values = eval_lenient::<Vec<u64>, JqSemantics>(&expr, index.root(bytes));
                    values.is_empty().then(|| "empty".to_string())
                }
                "eval_with_cursor" => generic_error_of(&eval_with_cursor_using::<JqSemantics, _>(
                    &expr,
                    index.root(bytes),
                )),
                "eval_full_prechecked" => error_of(&eval_full_prechecked::<Vec<u64>, JqSemantics>(
                    &expr,
                    index.root(bytes),
                )),
                "eval_with_cursor_prechecked" => {
                    generic_error_of(&eval_with_cursor_prechecked::<JqSemantics, _>(
                        &expr,
                        index.root(bytes),
                    ))
                }
                "eval yq" => error_of(&eval::<Vec<u64>, YqSemantics>(&expr, index.root(bytes))),
                "eval_full yq" => error_of(&eval_full::<Vec<u64>, YqSemantics>(
                    &expr,
                    index.root(bytes),
                )),
                "eval_with_cursor_using yq" => {
                    generic_error_of(&eval_with_cursor_using::<YqSemantics, _>(
                        &expr,
                        index.root(bytes),
                    ))
                }
                "eval_generic::eval" => {
                    generic_error_of(&succinctly::jq::eval_generic::eval_using::<JqSemantics, _>(
                        &expr,
                        index.root(bytes).value(),
                    ))
                }
                other => panic!("no entry {other}"),
            }
        })
        .expect("spawns");
    handle.join().map_err(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
            .unwrap_or_else(|| "panic".to_string())
    })
}

/// Whether `entry` must refuse `program` over the deep document: every entry but `eval_lenient`,
/// which drops an error and an owned answer alike, so it can only be pinned not to panic, and
/// `[..] | length` through the entries that walk `..` over the document's own nodes without
/// building the value, which answer the 501 it has.
///
/// Before #8330 those were `eval` and `eval_with_cursor` as well. Both now refuse the document
/// before the program runs, as jq 1.7.1 does; the walk is still reached through the prechecked
/// entry and in yq mode.
fn must_refuse(entry: &str, program: &str) -> bool {
    let walks_the_nodes = matches!(
        entry,
        "eval_with_cursor_prechecked" | "eval yq" | "eval_with_cursor_using yq"
    );
    entry != "eval_lenient" && !(program == "[..] | length" && walks_the_nodes)
}

/// Every program through every entry, with the machine on and off: none panics, and each that
/// builds the deep value answers an error.
fn every_entry_refuses(machine: bool) {
    let _switch = switch();
    set_call_machine(machine);
    let json = deep_document();
    let mut failures = Vec::new();
    for program in PROGRAMS {
        for entry in ENTRIES {
            match answer(entry, program, &json) {
                Ok(Some(_)) => {}
                Ok(None) if !must_refuse(entry, program) => {}
                Ok(None) => failures.push(format!(
                    "{entry}, machine {machine}: `{program}` answered without an error"
                )),
                Err(panic) => failures.push(format!(
                    "{entry}, machine {machine}: `{program}` panicked: {panic}"
                )),
            }
        }
    }
    set_call_machine(true);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn deep_document_is_an_error_not_a_panic_machine_on_8323() {
    every_entry_refuses(true);
}

#[test]
fn deep_document_is_an_error_not_a_panic_machine_off_8323() {
    every_entry_refuses(false);
}

/// The program of #8323's table that walks the document with a `def` (the machine's): whatever it
/// answers, it does not panic.
#[test]
fn deep_document_with_a_def_does_not_panic_8323() {
    let _switch = switch();
    let json = deep_document();
    let program = r#"def f: if type == "array" then .[0] | f else . end; . as $d | f | $d"#;
    for machine in [true, false] {
        set_call_machine(machine);
        for entry in ENTRIES {
            if let Err(panic) = answer(entry, program, &json) {
                set_call_machine(true);
                panic!("{entry}, machine {machine}: panicked: {panic}");
            }
        }
    }
    set_call_machine(true);
}

/// The refusal is `succinctly jq`'s. Through the jq-mode document entries it is jq's parse
/// refusal since #8330, made before the program runs. `eval_generic::eval`, handed a value, has no
/// text to refuse, and answers the evaluator's own error naming a nesting bound.
#[test]
fn refusal_words_the_nesting_bound_8323() {
    let _switch = switch();
    set_call_machine(true);
    let json = deep_document();
    for program in PROGRAMS {
        for entry in ["eval", "eval_full", "eval_with_cursor"] {
            let message = answer(entry, program, &json)
                .expect("no panic")
                .expect("an error");
            assert_eq!(
                message, "Exceeds depth limit for parsing at line 1, column 257",
                "{entry}: `{program}`"
            );
        }
        let message = answer("eval_generic::eval", program, &json)
            .expect("no panic")
            .expect("an error");
        assert!(
            message.contains("nesting depth exceeds limit of"),
            "`{program}`: {message}"
        );
    }
}

/// A document under the bounds still answers: the refusal is for the deep one only.
#[test]
fn shallow_document_still_answers_8323() {
    let _switch = switch();
    set_call_machine(true);
    let json = format!("{}1{}", "[".repeat(100), "]".repeat(100));
    for entry in ENTRIES.into_iter().filter(|entry| *entry != "eval_lenient") {
        assert_eq!(
            answer(entry, "[..] | length", &json).expect("no panic"),
            None,
            "{entry}"
        );
    }
}
