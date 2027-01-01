//! #10184: a plain date (or `0b11`) read from the document was quoted inside encoded YAML, which
//! made a `!!timestamp` a `!!str`. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "t: 2024-01-02\nb: 0b11\ni: -0x1F\nz: 2024-01-02T10:00:00Z\ns: x\nn:\n  k: 2024-01-02\n  j: 5\nw:\n  - 2024-01-02\n  - abc\nd:\n  - a: 2024-01-02\n    b: 1\n  - a: 2024-01-03\n    b: 2\n";

/// (filter over `DOC`, yq's stdout).
#[rustfmt::skip]
const COPIED: &[(&str, &str)] = &[
    ("{\"a\": .t} | to_yaml", "a: 2024-01-02\n\n"),
    ("[.t] | to_yaml", "- 2024-01-02\n\n"),
    ("[.t] | tostring", "- 2024-01-02\n"),
    ("{\"a\": .t} | @yaml", "a: 2024-01-02\n\n"),
    ("{\"a\": .t} | to_yaml | @base64", "YTogMjAyNC0wMS0wMgo=\n"),
    ("{\"a\": .t} | tostring | @base64", "YTogMjAyNC0wMS0wMg==\n"),
    ("\"\\([.t])\"", "- 2024-01-02\n"),
    ("[.b, .i, .z] | to_yaml", "- 0b11\n- -0x1F\n- 2024-01-02T10:00:00Z\n\n"),
    ("{\"a\": .n} | to_yaml", "a:\n  k: 2024-01-02\n  j: 5\n\n"),
    ("[.n.k] | to_yaml", "- 2024-01-02\n\n"),
    ("{\"a\": .w} | tostring", "a:\n  - 2024-01-02\n  - abc\n"),
    ("[.w[]] | to_yaml", "- 2024-01-02\n- abc\n\n"),
    ("[.[]] | to_yaml", "- 2024-01-02\n- 0b11\n- -0x1F\n- 2024-01-02T10:00:00Z\n- x\n- k: 2024-01-02\n  j: 5\n- - 2024-01-02\n  - abc\n- - a: 2024-01-02\n    b: 1\n  - a: 2024-01-03\n    b: 2\n\n"),
    ("{\"a\": {\"b\": .t}} | to_yaml", "a:\n  b: 2024-01-02\n\n"),
    ("{\"a\": [.t, .b]} | to_yaml", "a:\n  - 2024-01-02\n  - 0b11\n\n"),
    (".t as $x | [$x] | to_yaml", "- 2024-01-02\n\n"),
    (". as $d | {\"a\": $d.t} | to_yaml", "a: 2024-01-02\n\n"),
    ("{\"a\": .t // \"x\"} | to_yaml", "a: 2024-01-02\n\n"),
    (".w | reverse | to_yaml", "- abc\n- 2024-01-02\n\n"),
    (".w | unique | to_yaml", "- 2024-01-02\n- abc\n\n"),
    (".w | .[0:1] | to_yaml", "- 2024-01-02\n\n"),
    (".w | filter(. != \"abc\") | to_yaml", "- 2024-01-02\n\n"),
    ("[.w[] | select(. == \"2*\")] | to_yaml", "- 2024-01-02\n\n"),
    (".d | map({\"x\": .a}) | to_yaml", "- x: 2024-01-02\n- x: 2024-01-03\n\n"),
    (".d[] | {\"x\": .} | tostring", "x:\n  a: 2024-01-02\n  b: 1\nx:\n  a: 2024-01-03\n  b: 2\n"),
    ("([.t] | to_yaml), {\"a\": .t}", "- 2024-01-02\n\na: 2024-01-02\n"),
];

/// A string the filter wrote keeps its quotes beside a copied date, and no comparison, sort or
/// JSON output sees the difference.
#[rustfmt::skip]
const WRITTEN: &[(&str, &str)] = &[
    ("{\"a\": .t, \"b\": \"2024-01-02\", \"c\": \"0b11\"} | to_yaml", "a: 2024-01-02\nb: \"2024-01-02\"\nc: \"0b11\"\n\n"),
    ("[\"2024-01-02\", .t] | to_yaml", "- \"2024-01-02\"\n- 2024-01-02\n\n"),
    ("[.t, [\"2024-01-03\", {\"c\": \"2024-01-04\"}]] | tostring", "- 2024-01-02\n- - \"2024-01-03\"\n  - c: \"2024-01-04\"\n"),
    ("{\"2025-01-01\": .t, \"true\": 1, \"0x1F\": 2, \"\": 3} | to_yaml", "\"2025-01-01\": 2024-01-02\n\"true\": 1\n\"0x1F\": 2\n\"\": 3\n\n"),
    ("{\"a\": .t, \"b\": {\"2025-01-01\": .t}} | to_yaml", "a: 2024-01-02\nb:\n  \"2025-01-01\": 2024-01-02\n\n"),
    ("[.t, (.t | tostring)] | to_yaml", "- 2024-01-02\n- \"2024-01-02\"\n\n"),
    ("{\"b\": (.t | tostring), \"a\": .t} | to_yaml", "b: \"2024-01-02\"\na: 2024-01-02\n\n"),
    ("[.t, \"2024-01-02\"] | unique | to_yaml", "- 2024-01-02\n\n"),
    ("[\"2024-01-02\", .t] | group_by(.) | to_yaml", "- - \"2024-01-02\"\n  - 2024-01-02\n\n"),
    ("[{\"a\": \"2024-01-02\"}, {\"a\": .t}] | sort_by(.a) | to_yaml", "- a: \"2024-01-02\"\n- a: 2024-01-02\n\n"),
    ("([.t] == [\"2024-01-02\"]) | to_yaml", "false\n\n"),
    ("{\"a\": \"2024-01-02\", \"b\": .s} | to_yaml", "a: \"2024-01-02\"\nb: x\n\n"),
    ("{\"a\": .t, \"b\": \"2024-01-02\"} | to_json(0)", "{\"a\":\"2024-01-02\",\"b\":\"2024-01-02\"}\n"),
    ("{\"y\": (.w + [\"2024-01-03\"])} | to_yaml", "y:\n  - 2024-01-02\n  - abc\n  - \"2024-01-03\"\n\n"),
    ("{\"m\": .s, \"n\": .n} | {\"n\": .n, \"d\": \"2024-01-03\"} | to_yaml", "n:\n  k: 2024-01-02\n  j: 5\nd: \"2024-01-03\"\n\n"),
    (".n as $n | {\"z\":1,\"a\":$n} | [.a, \"0b11\"] | to_yaml", "- k: 2024-01-02\n  j: 5\n- \"0b11\"\n\n"),
    ("{\"k\": ({\"a\": .t} * {\"a\": \"2025-01-01\"}), \"j\": .t} | tostring", "k:\n  a: \"2025-01-01\"\nj: 2024-01-02\n"),
];

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((code, out.as_str()), (0, *want), "{filter}: {err}");
    }
    Ok(())
}

#[test]
fn a_copied_date_is_encoded_plain_10184() -> Result<()> {
    check(COPIED)
}

#[test]
fn a_written_date_string_keeps_its_quotes_10184() -> Result<()> {
    check(WRITTEN)
}

/// Past the 64 elements an array's nodes are asked one by one.
#[test]
fn many_copied_dates_are_encoded_plain_10184() -> Result<()> {
    let doc = format!("w:\n{}", "  - 2024-01-02\n".repeat(100));
    for (filter, line) in [
        ("[.w[]] | tostring", "- 2024-01-02\n"),
        (".w | map({\"d\": .}) | tostring", "- d: 2024-01-02\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, &doc, &[])?;
        assert_eq!((code, out), (0, line.repeat(100)), "{filter}: {err}");
    }
    Ok(())
}
