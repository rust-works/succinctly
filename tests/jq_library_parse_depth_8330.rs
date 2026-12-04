//! #8330: the library's jq-mode document entries refuse a document jq 1.7.1's parser refuses for
//! its nesting, before the program runs, with jq's message, as `succinctly jq` has since #5497.
//!
//! jq refuses a `[` or `{` met with 256 entries already on its parse stack, an array holding one
//! entry and an object two: 256 nested arrays parse and 257 do not, 128 nested objects parse and
//! 129 do not. Every answer pinned here was captured live from `/usr/bin/jq` 1.7.1, over the same
//! text, with the same program:
//!
//! ```console
//! $ python3 -c "print('['*257 + '1' + ']'*257)" | jq length
//! jq: parse error: Exceeds depth limit for parsing at line 1, column 257
//! ```
//!
//! The verdict is the document's: a cursor into a refused document is refused wherever it
//! stands, as jq refuses `.[0]` over `[1, <256 levels>]`. It is computed once per index and cached
//! there; `src/jq/parse_message.rs`'s `document_depth_fault_is_computed_once_per_index_8330`
//! counts the computations. yq mode is not held to jq's limit, and `eval_generic::eval`, handed a
//! value rather than a document, has no text to check.
//!
//! Each case runs on a thread with a 64 MiB stack, so the 256-level answers measure the bound
//! under test rather than the test thread's stack.

use succinctly::jq::eval_generic::{
    eval_each_with_cursor, eval_each_with_cursor_using, eval_using, eval_with_cursor,
    eval_with_cursor_using, GenericResult,
};
use succinctly::jq::{
    eval, eval_full, eval_lenient, parse, Control, JqSemantics, OwnedValue, QueryResult,
    YqSemantics,
};
use succinctly::json::JsonIndex;

/// `levels` copies of `open`, then `inner`, then `levels` copies of `close`.
fn nest(open: &str, inner: &str, close: &str, levels: usize) -> String {
    format!("{}{inner}{}", open.repeat(levels), close.repeat(levels))
}

/// `"[" * n + "1" + "]" * n`, the issue's document.
fn arrays(levels: usize) -> String {
    nest("[", "1", "]", levels)
}

/// jq's message for an array nest past 256 levels.
const ARRAYS_REFUSED: &str = "Exceeds depth limit for parsing at line 1, column 257";

/// Run `f` on a thread with a 64 MiB stack.
fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(f)
        .expect("spawns")
        .join()
        .expect("no panic")
}

/// What an entry answered: the error's message and whether it is decode-failure-tagged, or the
/// outputs, each as JSON.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Refused(String, bool),
    Values(Vec<String>),
}

fn values(owned: Vec<OwnedValue>) -> Answer {
    Answer::Values(owned.iter().map(OwnedValue::to_json).collect())
}

fn of_query(result: QueryResult<'_>) -> Answer {
    match result {
        QueryResult::Error(e) => Answer::Refused(e.message.clone(), e.is_decode_failure()),
        other => values(
            other
                .collect_owned_checked::<JqSemantics>()
                .expect("decodes"),
        ),
    }
}

fn of_generic<V: succinctly::jq::document::DocumentValue>(result: GenericResult<V>) -> Answer {
    match result {
        GenericResult::Error(e) => Answer::Refused(e.message.clone(), e.is_decode_failure()),
        other => values(other.collect_owned::<JqSemantics>().expect("decodes")),
    }
}

fn of_each(control: Option<Control>, outputs: Vec<OwnedValue>) -> Answer {
    match control {
        Some(Control::Error(e)) => Answer::Refused(e.message.clone(), e.is_decode_failure()),
        Some(other) => panic!("unexpected control {other:?}"),
        None => values(outputs),
    }
}

/// The jq-mode document entries, each answering `program` over the node `at` (a path of child
/// indexes from the root) of the document `json`.
const ENTRIES: [&str; 6] = [
    "eval",
    "eval_full",
    "eval_with_cursor",
    "eval_with_cursor_using",
    "eval_each_with_cursor",
    "eval_each_with_cursor_using",
];

fn answer(entry: &'static str, program: &str, json: &str, at: &'static [usize]) -> Answer {
    answer_in(entry, program, json, 0, at)
}

/// [`answer`] at the node `at` of the `top`-th top-level value of `json` (counted from 0), for a
/// text that holds several.
fn answer_in(
    entry: &'static str,
    program: &str,
    json: &str,
    top: usize,
    at: &'static [usize],
) -> Answer {
    let (program, json) = (program.to_string(), json.to_string());
    on_big_stack(move || {
        let bytes = json.as_bytes();
        let index = JsonIndex::build(bytes);
        let mut cursor = index.root(bytes);
        for _ in 0..top {
            cursor = cursor.next_sibling().expect("a next top-level value");
        }
        for &child in at {
            cursor = cursor.children().nth(child).expect("a child");
        }
        let expr = parse(&program).expect("parses");
        let mut outputs = Vec::new();
        let mut collect = |result: GenericResult<_>| {
            outputs.extend(result.collect_owned::<JqSemantics>().expect("decodes"));
            true
        };
        match entry {
            "eval" => of_query(eval::<Vec<u64>, JqSemantics>(&expr, cursor)),
            "eval_full" => of_query(eval_full::<Vec<u64>, JqSemantics>(&expr, cursor)),
            "eval_with_cursor" => of_generic(eval_with_cursor(&expr, cursor)),
            "eval_with_cursor_using" => {
                of_generic(eval_with_cursor_using::<JqSemantics, _>(&expr, cursor))
            }
            "eval_each_with_cursor" => {
                let control = eval_each_with_cursor(&expr, cursor, &mut collect);
                of_each(control, outputs)
            }
            "eval_each_with_cursor_using" => {
                let control =
                    eval_each_with_cursor_using::<JqSemantics, _>(&expr, cursor, &mut collect);
                of_each(control, outputs)
            }
            other => panic!("no entry {other}"),
        }
    })
}

fn refused(message: &str) -> Answer {
    Answer::Refused(message.to_string(), true)
}

fn answers(values: &[&str]) -> Answer {
    Answer::Values(values.iter().map(|v| (*v).to_string()).collect())
}

/// The issue's table: at 256 levels every program answers as jq answers; from 257 on, through
/// 300, 384 and 500, every entry refuses every program, `.` and a `try` included, with jq's
/// message, tagged as a decode failure.
#[test]
fn arrays_past_256_levels_are_refused_by_every_entry_8330() {
    let programs: [(&str, &str); 7] = [
        ("length", "1"),
        ("[..] | length", "257"),
        ("tojson | length", "513"),
        ("[paths] | length", "256"),
        (". == .", "true"),
        (r#"try length catch "caught""#, "1"),
        (".", ""),
    ];
    for entry in ENTRIES {
        for (program, at_256) in programs {
            let want = if program == "." {
                Answer::Values(vec![arrays(256)])
            } else {
                answers(&[at_256])
            };
            assert_eq!(
                answer(entry, program, &arrays(256), &[]),
                want,
                "{entry}: `{program}` @ 256"
            );
            for levels in [257, 300, 384, 500] {
                assert_eq!(
                    answer(entry, program, &arrays(levels), &[]),
                    refused(ARRAYS_REFUSED),
                    "{entry}: `{program}` @ {levels}"
                );
            }
        }
    }
}

/// Objects take two of jq's entries each, so 128 nest and 129 are refused, at the 129th `{`;
/// an array of an object takes three, so 85 of them nest and 86 are refused.
#[test]
fn objects_and_mixed_nests_are_refused_where_jq_refuses_them_8330() {
    for (json, accepted) in [
        (nest(r#"{"a":"#, "1", "}", 128), Some("128")),
        (nest(r#"{"a":"#, "1", "}", 129), None),
        (nest(r#"[{"a":"#, "1", "}]", 85), Some("170")),
        (nest(r#"[{"a":"#, "1", "}]", 86), None),
    ] {
        let want = match accepted {
            Some(count) => answers(&[count]),
            None if json.starts_with('{') => {
                refused("Exceeds depth limit for parsing at line 1, column 641")
            }
            None => refused("Exceeds depth limit for parsing at line 1, column 512"),
        };
        for entry in ENTRIES {
            assert_eq!(
                answer(entry, "[paths] | length", &json, &[]),
                want,
                "{entry}: {}...",
                &json[..12]
            );
        }
    }
}

/// The position counts from the start of the text, as jq counts it: lines and the bytes before
/// the document on its line move it.
#[test]
fn the_message_names_jq_s_position_in_the_text_8330() {
    let json = format!("\n\n  {}", arrays(300));
    for entry in ENTRIES {
        assert_eq!(
            answer(entry, "length", &json, &[]),
            refused("Exceeds depth limit for parsing at line 3, column 259"),
            "{entry}"
        );
    }
}

/// A cursor into a refused document is refused wherever it stands, the shallow first member of
/// `[1, <256 levels>]` included: jq refuses `.[0]` over that text, so no value of it ever reaches
/// a program. Under jq's limit the same member answers, at 255 levels.
#[test]
fn a_cursor_into_a_refused_document_is_refused_8330() {
    let with_deep_sibling = |levels: usize| format!("[1,{}]", nest("[", "", "]", levels));
    for entry in ENTRIES {
        assert_eq!(
            answer(entry, ". + 1", &with_deep_sibling(255), &[0]),
            answers(&["2"]),
            "{entry} @ 255"
        );
        assert_eq!(
            answer(entry, ". + 1", &with_deep_sibling(256), &[0]),
            refused("Exceeds depth limit for parsing at line 1, column 259"),
            "{entry} @ 256"
        );
        // A node deep inside the refused document, whose own subtree is shallower than the limit.
        assert_eq!(
            answer(entry, "length", &arrays(300), &[0; 200]),
            refused(ARRAYS_REFUSED),
            "{entry} inner"
        );
    }
}

/// A text holding several top-level values is refused as jq reads it, a value at a time: the
/// values before the one holding the refused bracket answer (jq prints their results before it
/// refuses), and that value and every one after it are refused, with the position jq names in the
/// whole text. Each row was captured live from jq 1.7.1:
///
/// ```console
/// $ printf '1 2 %s' "$(python3 -c "print('['*300+']'*300,end='')")" | jq -c length
/// 1
/// 2
/// jq: parse error: Exceeds depth limit for parsing at line 1, column 261
/// ```
#[test]
fn several_top_level_values_are_refused_from_the_deep_one_on_8330() {
    let deep = nest("[", "", "]", 300);
    let one_deep = format!("1 {deep}");
    let object_deep = format!("{{\"a\":1}}\n{deep}");
    let two_deep = format!("1 2 {deep}");
    let deep_one = format!("{deep} 1");
    for entry in ENTRIES {
        // `1 <300>`: jq prints `1` for `.`, then refuses at column 259.
        assert_eq!(
            answer_in(entry, ".", &one_deep, 0, &[]),
            answers(&["1"]),
            "{entry}"
        );
        assert_eq!(
            answer_in(entry, ".", &one_deep, 1, &[]),
            refused("Exceeds depth limit for parsing at line 1, column 259"),
            "{entry}"
        );
        // `{"a":1}` and a newline, then the deep value: `.a` is `1`, then line 2, column 257.
        assert_eq!(
            answer_in(entry, ".a", &object_deep, 0, &[]),
            answers(&["1"]),
            "{entry}"
        );
        assert_eq!(
            answer_in(entry, "length", &object_deep, 1, &[]),
            refused("Exceeds depth limit for parsing at line 2, column 257"),
            "{entry}"
        );
        // `1 2 <300>`: `length` is `1` and `2`, then column 261.
        assert_eq!(
            answer_in(entry, "length", &two_deep, 0, &[]),
            answers(&["1"]),
            "{entry}"
        );
        assert_eq!(
            answer_in(entry, "length", &two_deep, 1, &[]),
            answers(&["2"]),
            "{entry}"
        );
        assert_eq!(
            answer_in(entry, "length", &two_deep, 2, &[]),
            refused("Exceeds depth limit for parsing at line 1, column 261"),
            "{entry}"
        );
        // `<300> 1`: jq stops at the deep value and never reads the `1`.
        for top in [0, 1] {
            assert_eq!(
                answer_in(entry, ".", &deep_one, top, &[]),
                refused(ARRAYS_REFUSED),
                "{entry} @ {top}"
            );
        }
    }
}

/// `eval_lenient` answers a refused document with an empty list, as every error.
#[test]
fn eval_lenient_answers_nothing_for_a_refused_document_8330() {
    let count = |levels: usize| {
        on_big_stack(move || {
            let json = arrays(levels);
            let bytes = json.as_bytes();
            let index = JsonIndex::build(bytes);
            let expr = parse(". == .").expect("parses");
            eval_lenient::<Vec<u64>, JqSemantics>(&expr, index.root(bytes)).len()
        })
    };
    assert_eq!(count(256), 1);
    assert_eq!(count(257), 0);
}

/// One index, many programs: the verdict is the index's, so every call after the first answers
/// alike, refused or not.
#[test]
fn every_call_over_one_index_answers_alike_8330() {
    on_big_stack(|| {
        for (levels, refuses) in [(256, false), (257, true)] {
            let json = arrays(levels);
            let bytes = json.as_bytes();
            let index = JsonIndex::build(bytes);
            for _ in 0..3 {
                for program in ["length", ".", "[paths] | length"] {
                    let expr = parse(program).expect("parses");
                    let result = eval::<Vec<u64>, JqSemantics>(&expr, index.root(bytes));
                    assert_eq!(result.is_error(), refuses, "`{program}` @ {levels}");
                }
            }
        }
    });
}

/// yq mode follows yq, not jq: its entries are not held to jq's parse limit.
#[test]
fn yq_mode_is_not_refused_8330() {
    on_big_stack(|| {
        let json = arrays(300);
        let bytes = json.as_bytes();
        let index = JsonIndex::build(bytes);
        let expr = parse("length").expect("parses");
        match eval::<Vec<u64>, YqSemantics>(&expr, index.root(bytes)) {
            QueryResult::Owned(OwnedValue::Int(1)) => {}
            other => panic!("{other:?}"),
        }
        match eval_with_cursor_using::<YqSemantics, _>(&expr, index.root(bytes)) {
            GenericResult::Owned(OwnedValue::Int(1)) => {}
            other => panic!("{other:?}"),
        }
    });
}

/// `eval_generic::eval` is handed a value, not a document, so it has no text to refuse: it
/// answers what its evaluator answers over the value (#8330 leaves it unchecked).
#[test]
fn eval_generic_eval_over_a_value_is_not_refused_8330() {
    on_big_stack(|| {
        let json = arrays(300);
        let bytes = json.as_bytes();
        let index = JsonIndex::build(bytes);
        let expr = parse("length").expect("parses");
        assert_eq!(
            of_generic(eval_using::<JqSemantics, _>(
                &expr,
                index.root(bytes).value()
            )),
            answers(&["1"])
        );
    });
}
