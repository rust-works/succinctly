//! #10127: a literal written through a `.[]`, a `,` or a `select` beside a merge onto the document
//! (`.l[] = 3 | . * {"z": 1}`) kept no comment and no style of the document, and printed a quoted
//! date as a timestamp. So did `omit` behind a write. Every row was captured from yq v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

/// Each row is an input, a filter and yq's output.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        if (code, out.as_str(), err.as_str()) != (0, *want, "") {
            wrong.push(format!("{filter}: {out:?}, expected {want:?} {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

const DOC: &str = "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 1 # i\n  - \"x\" # j\nm:\n  p: \"q\" # mp\n  r: 2\n";
const RECS: &str =
    "l:\n  - a: 1 # x\n    \"b\": \"2\"\n  - a: 2 # y\n    b: '3'\nd: \"2020-01-02\" # d\n";
const FLOW: &str = "l: [1, \"x\", 3] # fl\nm: {\"p\": 1, r: 's'} # fm\n";
const TAGS: &str =
    "l:\n  - !t 1 # i\n  - !!int \"3\"\n  - &k True # tt\n  - 0x1F\nd: \"2020-01-02\"\n";
const FOOT: &str = "# h\n\na: 1 # one\nd: \"2020-01-02\"\n\n# foot\n";
const AL: &str = "a: &x {p: 1}\nb: *x\nd: \"1\" # d\n";

/// The nodes a `.[]` or a `,` names.
#[test]
#[rustfmt::skip]
fn a_write_through_each_or_a_comma_10127() -> Result<()> {
    check(&[
        (DOC, ".l[] = 3 | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 3 # i\n  - 3 # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, ".l[] |= \"s\" | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - s # i\n  - \"s\" # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, ".m[] = 3 | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 1 # i\n  - \"x\" # j\nm:\n  p: 3 # mp\n  r: 3\nz: 1\n"),
        (DOC, ".l[] = {\"k\": \"v\"} | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - k: v\n  - # i\n    k: v\nm: # j\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, "(.a, .d) = 3 | . * {\"z\": 1}", "# h\na: 3 # one\nd: 3\nl:\n  - 1 # i\n  - \"x\" # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, "(.l[], .m[]) = null | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - null # i\n  - null # j\nm:\n  p: null # mp\n  r: null\nz: 1\n"),
        (FLOW, ".l[] = 3 | . * {\"z\": 1}", "l: [3, 3, 3] # fl\nm: {\"p\": 1, r: 's'} # fm\nz: 1\n"),
        (FLOW, ".m[] |= \"s\" | . * {\"z\": 1}", "l: [1, \"x\", 3] # fl\nm: {\"p\": s, r: 's'} # fm\nz: 1\n"),
        (TAGS, ".l[] = 3 | . * {\"z\": 1}", "l:\n  - !t 3 # i\n  - !!int \"3\"\n  - &k 3 # tt\n  - 3\nd: \"2020-01-02\"\nz: 1\n"),
        (RECS, ".l[].b = \"q\" | . * {\"z\": 1}", "l:\n  - a: 1 # x\n    \"b\": \"q\"\n  - a: 2 # y\n    b: 'q'\nd: \"2020-01-02\" # d\nz: 1\n"),
    ])
}

/// Each merge, before and after the write.
#[test]
#[rustfmt::skip]
fn each_kind_of_merge_10127() -> Result<()> {
    check(&[
        (DOC, ".l[] = 3 | . *+ {\"l\": [9]}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 3 # i\n  - 3 # j\n  - 9\nm:\n  p: \"q\" # mp\n  r: 2\n"),
        (DOC, ".l[] = 3 | . + {\"a\": \"b\"}", "# h\na: b\nd: \"2020-01-02\"\nl:\n  - 3 # i\n  - 3 # j\nm:\n  p: \"q\" # mp\n  r: 2\n"),
        (DOC, ".l[] = 3 | . *= {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 3 # i\n  - 3 # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, ". * {\"z\": 1} | .l[] = 3", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 3 # i\n  - 3 # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, ".a = 2 | .l[] = 3 | . * {\"z\": 1}", "# h\na: 2 # one\nd: \"2020-01-02\"\nl:\n  - 3 # i\n  - 3 # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, "5 as $x | .l[] = 3 | . * {\"z\": $x}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 3 # i\n  - 3 # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 5\n"),
    ])
}

/// The nodes a `select` leaves.
#[test]
#[rustfmt::skip]
fn a_write_through_a_select_10127() -> Result<()> {
    check(&[
        (DOC, "(.l[] | select(. == 1)) = 3 | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 3 # i\n  - \"x\" # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, "(.l[] | select(. == \"x\")) |= \"y\" | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 1 # i\n  - \"y\" # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, "(.m[] | select(. == 2)) = 3 | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 1 # i\n  - \"x\" # j\nm:\n  p: \"q\" # mp\n  r: 3\nz: 1\n"),
        (DOC, "(.l[] | select(. == 99)) = 1 | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 1 # i\n  - \"x\" # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, "(.a | select(. == 1)) = 2 | . * {\"z\": 1}", "# h\na: 2 # one\nd: \"2020-01-02\"\nl:\n  - 1 # i\n  - \"x\" # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, "(select(.a == 1) | .l[]) = 2 | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - 2 # i\n  - 2 # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (RECS, "(.l[] | select(.a == 1)) = {\"k\": \"v\"} | . * {\"z\": 1}", "l:\n  - k: v\n  - a: 2 # y\n    b: '3'\nd: \"2020-01-02\" # d\nz: 1\n"),
        (RECS, "(.l[] | select(.a == 2)).b = \"q\" | . * {\"z\": 1}", "l:\n  - a: 1 # x\n    \"b\": \"2\"\n  - a: 2 # y\n    b: 'q'\nd: \"2020-01-02\" # d\nz: 1\n"),
        (RECS, "(.l[] | select(.a == 2) | .n) = [1, \"2\"] | . * {\"z\": 1}", "l:\n  - a: 1 # x\n    \"b\": \"2\"\n  - a: 2 # y\n    b: '3'\n    n:\n      - 1\n      - \"2\"\nd: \"2020-01-02\" # d\nz: 1\n"),
    ])
}

/// A string key the literal spells stays quoted.
#[test]
#[rustfmt::skip]
fn string_keys_of_the_literal_10127() -> Result<()> {
    check(&[
        (DOC, ".l[] = {\"1\": {\"true\": 5}} | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - \"1\":\n      \"true\": 5\n  - # i\n    \"1\":\n      \"true\": 5\nm: # j\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, "(.l[] | select(. == 1)) = {\"1\": 5} | . * {\"z\": 1}", "# h\na: 1 # one\nd: \"2020-01-02\"\nl:\n  - \"1\": 5\n  - \"x\" # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
        (DOC, "(.a, .d) = {\"1\": 5} | . * {\"z\": 1}", "# h\na:\n  \"1\": 5\nd: # one\n  \"1\": 5\nl:\n  - 1 # i\n  - \"x\" # j\nm:\n  p: \"q\" # mp\n  r: 2\nz: 1\n"),
    ])
}

/// `omit` behind writes below the root.
#[test]
#[rustfmt::skip]
fn omit_behind_a_write_10127() -> Result<()> {
    check(&[
        (DOC, ".a = 2 | omit([\"a\"])", "# h\nd: \"2020-01-02\"\nl:\n  - 1 # i\n  - \"x\" # j\nm:\n  p: \"q\" # mp\n  r: 2\n"),
        (DOC, ".a = 2 | .m.p = \"z\" | omit([\"l\"])", "# h\na: 2 # one\nd: \"2020-01-02\"\nm:\n  p: \"z\" # mp\n  r: 2\n"),
        (DOC, ".l |= null | omit([\"zz\"])", "# h\na: 1 # one\nd: \"2020-01-02\"\nl: null\nm:\n  p: \"q\" # mp\n  r: 2\n"),
        (FOOT, ".a = 2 | omit([\"a\"])", "# h\n\nd: \"2020-01-02\"\n# foot\n"),
        (FOOT, ".n = 1 | omit([\"d\"])", "# h\n\na: 1 # one\nn: 1\n# foot\n"),
        (FOOT, "omit([\"a\"])", "# h\n\nd: \"2020-01-02\"\n# foot\n"),
    ])
}

/// A document with an alias prints as it did.
#[test]
#[rustfmt::skip]
fn a_document_with_an_alias_10127() -> Result<()> {
    check(&[
        (AL, ".b[] = 2 | . * {\"z\": 1}", "a: &x {p: 2}\nb: *x\nd: \"1\" # d\nz: 1\n"),
        (AL, ".d = 2 | . * {\"z\": 1}", "a: &x {p: 1}\nb: *x\nd: 2 # d\nz: 1\n"),
    ])
}
