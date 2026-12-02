//! #8225: a string interpolation with two `inputs` slots answered nothing on the shipped
//! evaluators. jq runs the last slot as the outermost loop and reads from the shared input queue as
//! each slot's generator is pulled, so `"\(inputs)-\(inputs)"` over `"a" "b" "c"` reads `"a"` for
//! the right slot, then `"b"` and `"c"` for the left one, and answers `"b-a"` and `"c-a"`. The
//! shipped route collected the right slot's outputs first, which drained the queue before the left
//! slot read any.
//!
//! Every expected output was captured from `/usr/bin/jq` (1.7.1, macOS arm64).

use crate::{run_jq_full, run_jq_shipped};

const ABC: &str = "\"a\" \"b\" \"c\"";

/// `(program, jq 1.7.1's `-c` output)` over the inputs `"a" "b" "c"`, run with `-n`.
const ROWS: &[(&str, &str)] = &[
    // The issue's program, a third slot, and a format prefix.
    (r#"["\(inputs)-\(inputs)"]"#, "[\"b-a\",\"c-a\"]\n"),
    (r#"["\(inputs)\(inputs)\(inputs)"]"#, "[\"cba\"]\n"),
    (
        r#"[@json "\(inputs)\(inputs)"]"#,
        "[\"\\\"b\\\"\\\"a\\\"\",\"\\\"c\\\"\\\"a\\\"\"]\n",
    ),
    (
        r#"[@base64 "\(inputs)-\(inputs)"]"#,
        "[\"Yg==-YQ==\",\"Yw==-YQ==\"]\n",
    ),
    // The same interpolation under a consumer, a pipe and a binding.
    (r#""\(inputs)-\(inputs)""#, "\"b-a\"\n\"c-a\"\n"),
    (r#"[first("\(inputs)-\(inputs)")]"#, "[\"b-a\"]\n"),
    (
        r#"[limit(5; "\(inputs)-\(inputs)")]"#,
        "[\"b-a\",\"c-a\"]\n",
    ),
    (r#"[.. | "\(inputs)-\(inputs)"]"#, "[\"b-a\",\"c-a\"]\n"),
    (
        r#"[range(2) | "\(inputs)-\(inputs)"]"#,
        "[\"b-a\",\"c-a\"]\n",
    ),
    (
        r#"{a: "\(inputs)-\(inputs)"}"#,
        "{\"a\":\"b-a\"}\n{\"a\":\"c-a\"}\n",
    ),
    // Neighbours that answered as jq does before the fix.
    (r#"["\(input)-\(input)"]"#, "[\"b-a\"]\n"),
    (r#"["\(inputs)-\(1,2)"]"#, "[\"a-1\",\"b-1\",\"c-1\"]\n"),
    (
        r#"["\(1,2)-\(inputs)"]"#,
        "[\"1-a\",\"2-a\",\"1-b\",\"2-b\",\"1-c\",\"2-c\"]\n",
    ),
    (
        r"[(inputs | tostring) + (inputs | tostring)]",
        "[\"ba\",\"ca\"]\n",
    ),
    (r#"[try "\(inputs)-\(error("x"))" catch .]"#, "[\"x\"]\n"),
    (
        r#"["\(1,2)-\(3,4)"]"#,
        "[\"1-3\",\"2-3\",\"1-4\",\"2-4\"]\n",
    ),
];

fn wrapped(program: &str) -> String {
    format!("def f($n): if $n == 0 then ({program}) else f($n - 1) end; f(2)")
}

#[test]
fn test_two_inputs_slots_in_one_interpolation_answer_as_jq_8225() {
    for (program, expected) in ROWS {
        // The shipped evaluators, with the call machine off.
        let (out, err, code) = run_jq_shipped(&["-nc", program], Some(ABC)).unwrap();
        assert_eq!(
            (out.as_str(), code),
            (*expected, 0),
            "off: {program}: {err}"
        );
        // The default route, the call machine on for the recursive wrapper.
        let (out, err, code) = run_jq_full(&["-nc", program], Some(ABC)).unwrap();
        assert_eq!((out.as_str(), code), (*expected, 0), "{program}: {err}");
        let wrapper = wrapped(program);
        let (out, err, code) = run_jq_full(&["-nc", &wrapper], Some(ABC)).unwrap();
        assert_eq!(
            (out.as_str(), code),
            (*expected, 0),
            "machine: {wrapper}: {err}"
        );
        let (out, err, code) = run_jq_shipped(&["-nc", &wrapper], Some(ABC)).unwrap();
        assert_eq!(
            (out.as_str(), code),
            (*expected, 0),
            "off: {wrapper}: {err}"
        );
    }
}

/// Without `-n` the first document is `.`, and the rest are `inputs`: over a document the slots
/// that read it are read at its cursor (`.a?`).
#[test]
fn test_two_inputs_slots_over_a_document_answer_as_jq_8225() {
    let input = "{\"a\":\"x\"} \"p\" \"q\" \"r\" \"s\"";
    for (program, expected) in [
        (r#"["\(inputs)-\(inputs)"]"#, "[\"q-p\",\"r-p\",\"s-p\"]\n"),
        (
            r#"["\(inputs)-\(inputs)-\(.a?)"]"#,
            "[\"q-p-x\",\"r-p-x\",\"s-p-x\"]\n",
        ),
        (
            r#"[.. | "\(inputs)-\(.a?)"]"#,
            "[\"p-x\",\"q-x\",\"r-x\",\"s-x\"]\n",
        ),
    ] {
        for wrapper in [program.to_string(), wrapped(program)] {
            let (out, err, code) = run_jq_shipped(&["-c", &wrapper], Some(input)).unwrap();
            assert_eq!((out.as_str(), code), (expected, 0), "off: {wrapper}: {err}");
            let (out, err, code) = run_jq_full(&["-c", &wrapper], Some(input)).unwrap();
            assert_eq!((out.as_str(), code), (expected, 0), "{wrapper}: {err}");
        }
    }
}
