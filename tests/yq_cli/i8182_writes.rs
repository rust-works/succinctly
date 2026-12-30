//! #8182: a `~` (or `Null`) object key keeps its text in a filter that writes. It was `null` in any
//! filter holding a write or an operator (`.x = {(~): 1}` wrote `null: 1`), and beside a key read at
//! run time. It still is in a filter with anything else (`+`, `has`, `contains`), since the key held
//! here is a string and yq's is a null. Every yq answer was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I0"];

const DOC: &str = "k: 1\nt: ~\nn: {null: c}\nb: 2 # two\nc: {p: q} # cc\n";

/// `(args, filter, input, yq's output)`.
type Row = (
    &'static [&'static str],
    &'static str,
    &'static str,
    &'static str,
);

const WRITTEN: &[Row] = &[
    (&[], ".x = {(~): 1}", DOC, "k: 1\nt: ~\nn: {null: c}\nb: 2 # two\nc: {p: q} # cc\nx:\n  ~: 1\n"),
    (&[], ".n |= {~: 1}", DOC, "k: 1\nt: ~\nn: {~: 1}\nb: 2 # two\nc: {p: q} # cc\n"),
    (&[], ".x = {(Null): 1, (null): 2}", DOC, "k: 1\nt: ~\nn: {null: c}\nb: 2 # two\nc: {p: q} # cc\nx:\n  Null: 1\n  null: 2\n"),
    (&[], ".x = {(NULL): 1}", DOC, "k: 1\nt: ~\nn: {null: c}\nb: 2 # two\nc: {p: q} # cc\nx:\n  NULL: 1\n"),
    (&[], ".w = [{(~): 1}] | .v = {\"q\": {~: 2}}", DOC, "k: 1\nt: ~\nn: {null: c}\nb: 2 # two\nc: {p: q} # cc\nw:\n  - ~: 1\nv:\n  q:\n    ~: 2\n"),
    (&[], "del(.b) | .x = {(~): 1}", DOC, "k: 1\nt: ~\nn: {null: c}\nc: {p: q} # cc\nx:\n  ~: 1\n"),
    (&[], "select(.k == 1) | .x = {~: 1}", DOC, "k: 1\nt: ~\nn: {null: c}\nb: 2 # two\nc: {p: q} # cc\nx:\n  ~: 1\n"),
    (&[], ".x = (.nope // {(~): 1})", DOC, "k: 1\nt: ~\nn: {null: c}\nb: 2 # two\nc: {p: q} # cc\nx:\n  ~: 1\n"),
    (&[], ".n *= {(~): 1}", DOC, "k: 1\nt: ~\nn: {null: c, ~: 1}\nb: 2 # two\nc: {p: q} # cc\n"),
    (&[], ".x = {(~): 1} | .y = .x", DOC, "k: 1\nt: ~\nn: {null: c}\nb: 2 # two\nc: {p: q} # cc\nx:\n  ~: 1\ny:\n  ~: 1\n"),
    (&[], ".x = {(.t): 1, (~): 2}", DOC, "k: 1\nt: ~\nn: {null: c}\nb: 2 # two\nc: {p: q} # cc\nx:\n  ~: 2\n"),
    (&[], "(.b, .c) = {(~): 1}", DOC, "k: 1\nt: ~\nn: {null: c}\nb:\n  ~: 1\nc: {~: 1} # cc\n"),
    (JSON, ".n * {(~): 1}", DOC, "{\"null\":\"c\",\"~\":1}\n"),
    (JSON, ".x = {(~): 1} | .x.null", DOC, "null\n"),
    (JSON, ".x = {(~): 1} | .x[\"~\"]", DOC, "1\n"),
    (JSON, "{(~): 1} | .null", DOC, "null\n"),
    (JSON, "{(~): 1, (.t): 2}", DOC, "{\"~\":2}\n"),
    (JSON, "{(.t): 1, (~): 2}", DOC, "{\"~\":2}\n"),
    (JSON, "{(~): 1, (.nope): 2}", DOC, "{\"~\":1,\"null\":2}\n"),
    (JSON, "{(~): 1} * {(null): 2}", DOC, "{\"~\":1,\"null\":2}\n"),
    (JSON, ".n = {(~): 1} | .n", DOC, "{\"~\":1}\n"),
    (JSON, "del(.b) | {(~): 1}", DOC, "{\"~\":1}\n"),
    (JSON, ".x = {(~): .c}", DOC, "{\"k\":1,\"t\":null,\"n\":{\"null\":\"c\"},\"b\":2,\"c\":{\"p\":\"q\"},\"x\":{\"~\":{\"p\":\"q\"}}}\n"),
    (JSON, ".m = {(~): 1}", "m: {\"~\": c}\n", "{\"m\":{\"~\":1}}\n"),
    (&["ea", "-o=json", "-I0"], ".x = {(~): 1}", "a: 1\n---\nb: 2\n", "{\"a\":1,\"x\":{\"~\":1}}\n{\"b\":2,\"x\":{\"~\":1}}\n"),
    (&["-p=json", "-o=json", "-I0"], ".x = {(~): 1}", "{\"a\": 1}\n", "{\"a\":1,\"x\":{\"~\":1}}\n"),
    (&["-n"], ".x = {(~): 1}", "", "x:\n  ~: 1\n"),
];

/// Rows that a key held as the text `~` would break: yq's `+` and `contains` take it for the
/// document's key `null`, and `has(~)` looks for a null.
const FOUND_AS_A_NULL: &[Row] = &[
    (
        &[],
        ".n += {(~): 5}",
        DOC,
        "k: 1\nt: ~\nn: {null: 5}\nb: 2 # two\nc: {p: q} # cc\n",
    ),
    (JSON, ".n + {(~): 5}", DOC, "{\"null\":5}\n"),
    (JSON, "{(~): 1} | has(~)", DOC, "true\n"),
    (JSON, "[.n] | contains([{(~): \"c\"}])", DOC, "true\n"),
];

/// Recorded in limitations.md: a filter with a `+`, or with a computed bracket key, which a string
/// in brackets is inside `del`, keeps `null`.
const RECORDED: &[Row] = &[
    // yq: "{\"a\":1,\"y\":2,\"x\":{\"~\":1}}\n"
    (
        JSON,
        ".y = .a + 1 | .x = {(~): 1}",
        "a: 1\n",
        "{\"a\":1,\"y\":2,\"x\":{\"null\":1}}\n",
    ),
    // yq: "a: 1\nx: {}\n"
    (
        &[],
        ".x = {~: 1} | del(.x[\"~\"])",
        "a: 1\n",
        "a: 1\nx:\n  null: 1\n",
    ),
];

fn assert_prints(rows: &[Row]) -> Result<()> {
    for &(args, filter, input, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{args:?} {filter} on {input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_tilde_key_keeps_its_text_in_a_filter_that_writes_8182() -> Result<()> {
    assert_prints(WRITTEN)
}

#[test]
fn a_tilde_key_is_still_found_as_a_null_8182() -> Result<()> {
    assert_prints(FOUND_AS_A_NULL)
}

#[test]
fn recorded_differences_of_a_written_tilde_key_8182() -> Result<()> {
    assert_prints(RECORDED)
}
