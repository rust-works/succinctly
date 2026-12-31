//! #10082: a `select`ed write through two `[]` raised `Cannot iterate over null` when some items
//! lack the inner list and others match. yq writes the ones that match and leaves `e: []` on the
//! others. Every expected output is captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const LACKS: &str = "c:\n  - n: b\n  - n: a\n    e:\n      - n: X\n        v: 1\n";
const NULL: &str = "c:\n  - n: b\n    e: null\n  - n: a\n    e:\n      - n: X\n        v: 1\n      - n: Z\n        v: 3\n  - n: d\n";
const COMMENTS: &str =
    "c:\n  - n: b # k1\n  - n: a # k2\n    e:\n      - n: X # k3\n        v: 1 # k4\n  - {n: f}\n";
const MAPPING: &str = "c:\n  p:\n    n: b\n  q:\n    e:\n      k: {n: X, v: 1}\n";
const ALIAS: &str =
    "x: &a\n  n: b\nc:\n  - *a\n  - n: a\n    e:\n      - n: X\n        v: 1\n  - *a\n";
const SHARED: &str = "c:\n  - n: b\n  - n: a\n    e:\n      - &q {n: X, v: 1}\nz: *q\n";
const NESTED: &str =
    "c:\n  - n: b\n  - n: a\n    e:\n      - n: X\n        f:\n          - v: 1\n      - n: Y\n";
const DOCS: &str =
    "c:\n  - n: a\n    e:\n      - n: X\n---\nc:\n  - n: b\n  - e:\n      - n: X\n---\nk: 1\n";
const NULL_ITEM: &str = "c:\n  - ~\n  - n: a\n    e:\n      - n: X\n        v: 1\n";

/// Runs each filter on its document and expects yq's output.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}

#[test]
fn a_matched_item_is_written_and_the_others_gain_the_list() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v = 2"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 2\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v |= 7"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 7\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v |= . + 2"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 3\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v += 1"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 2\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v -= 1"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 0\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v *= 3"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 3\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X") | .v) = 2"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 2\n"),
        (LACKS, r#"(.c[] | .e[] | select(.n == "X")).v = 2"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 2\n"),
        (LACKS, r#"with(.c[].e[] | select(.n == "X"); .v = 2)"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 2\n"),
        (LACKS, r#"with(.c[].e[] | select(.n == "X"); .v = 2 | .n = "Y")"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: Y\n        v: 2\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).w.z = 2"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 1\n        w:\n          z: 2\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")) |= . + {"v": 5}"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 5\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")) |= .n"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - X\n"),
        (LACKS, "(.c[].e[] | select(.v == 1)).v = 2", "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 2\n"),
        (LACKS, "(.c[].e[] | select(.w == null)).w = 2", "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 1\n        w: 2\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v |= ."#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 1\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v |= select(. == 5)"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 1\n"),
        (DOCS, r#"(.c[].e[] | select(.n == "X")).v = 2"#, "c:\n  - n: a\n    e:\n      - n: X\n        v: 2\n---\nc:\n  - n: b\n    e: []\n  - e:\n      - n: X\n        v: 2\n---\nk: 1\nc: []\n"),
        (DOCS, r#"(.c[].e[] | select(.n == "X")).v |= 2"#, "c:\n  - n: a\n    e:\n      - n: X\n        v: 2\n---\nc:\n  - n: b\n    e: []\n  - e:\n      - n: X\n        v: 2\n---\nk: 1\nc: []\n"),
        (NULL, r#"(.c[].e[] | select(.n == "X")).v = 2"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 2\n      - n: Z\n        v: 3\n  - n: d\n    e: []\n"),
        (NULL, r#"(.c[].e[] | select(.n == "X")).v |= 7"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 7\n      - n: Z\n        v: 3\n  - n: d\n    e: []\n"),
        (NULL, r#"(.c[].e[] | select(.n != "X")).v = 2"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 1\n      - n: Z\n        v: 2\n  - n: d\n    e: []\n"),
        (NULL_ITEM, r#"(.c[].e[] | select(.n == "X")).v = 2"#, "c:\n  - e: []\n  - n: a\n    e:\n      - n: X\n        v: 2\n"),
        (NULL_ITEM, r#"(.c[].e[] | select(.n == "X")).v |= . + 2"#, "c:\n  - e: []\n  - n: a\n    e:\n      - n: X\n        v: 3\n"),
        (COMMENTS, r#"(.c[].e[] | select(.n == "X")).v = 2"#, "c:\n  - n: b # k1\n    e: []\n  - n: a # k2\n    e:\n      - n: X # k3\n        v: 2 # k4\n  - {n: f, e: []}\n"),
        (COMMENTS, r#"(.c[].e[] | select(.n == "X")).v |= . + 2"#, "c:\n  - n: b # k1\n    e: []\n  - n: a # k2\n    e:\n      - n: X # k3\n        v: 3 # k4\n  - {n: f, e: []}\n"),
        (MAPPING, r#"(.c[].e[] | select(.n == "X")).v = 2"#, "c:\n  p:\n    n: b\n    e: []\n  q:\n    e:\n      k: {n: X, v: 2}\n"),
        (MAPPING, r#"(.c[].e[] | select(.n == "X")).v += 1"#, "c:\n  p:\n    n: b\n    e: []\n  q:\n    e:\n      k: {n: X, v: 2}\n"),
        (NESTED, "(.c[].e[].f[] | select(.v == 1)).v = 2", "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        f:\n          - v: 2\n      - n: Y\n        f: []\n"),
        (NESTED, "(.c[].e[0].f[] | select(.v == 1)).v = 2", "c:\n  - n: b\n    e:\n      - f: []\n  - n: a\n    e:\n      - n: X\n        f:\n          - v: 2\n      - n: Y\n"),
        (NESTED, "(.c[].e[].g | select(. == null)) = 2", "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        f:\n          - v: 1\n        g: 2\n      - n: Y\n        g: 2\n"),
    ];
    check(rows)
}

#[test]
fn the_right_side_reads_the_lists_yq_created() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v = (.c[0].e | length)"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 0\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v = (.c[0] | has("e"))"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: true\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v = (.c[0] | keys | length)"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 2\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v += (.c[0] | keys | length)"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 3\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v = (.c[1].n | key)"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: n\n"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")) = .c[1].n"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - a\n"),
    ];
    check(rows)
}

#[test]
fn an_alias_gains_the_list_in_its_anchor() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (ALIAS, r#"(.c[].e[] | select(.n == "X")).v = 2"#, "x: &a\n  n: b\n  e: []\nc:\n  - *a\n  - n: a\n    e:\n      - n: X\n        v: 2\n  - *a\n"),
        (ALIAS, r#"(.c[].e[] | select(.n == "X")).v |= 7"#, "x: &a\n  n: b\n  e: []\nc:\n  - *a\n  - n: a\n    e:\n      - n: X\n        v: 7\n  - *a\n"),
        (SHARED, r#"(.c[].e[] | select(.n == "X")).v = 2"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - &q {n: X, v: 2}\nz: *q\n"),
        (SHARED, r#"(.c[].e[] | select(.n == "X")).v += 2"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - &q {n: X, v: 3}\nz: *q\n"),
    ];
    check(rows)
}

#[test]
fn a_write_with_nothing_to_create_or_match_is_as_it_was() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (LACKS, r#"(.c[].e[] | select(.n == "Q")).v = 2"#, "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 1\n"),
        (LACKS, ".c[].e[].v = 2", "c:\n  - n: b\n    e: []\n  - n: a\n    e:\n      - n: X\n        v: 2\n"),
        (LACKS, r#"(.c[] | select(.n == "a") | .e[]).v = 2"#, "c:\n  - n: b\n  - n: a\n    e:\n      - n: X\n        v: 2\n"),
    ];
    check(rows)
}

/// What still raises rather than drop a write, pinned so that a change to it is a decision
/// (`docs/compliance/yq/limitations.md`). An error of the right side is the one reported.
#[test]
fn what_cannot_be_placed_still_raises() -> Result<()> {
    let scalar = "c:\n  - n: b\n  - e: 5\n  - e:\n      - n: X\n";
    #[rustfmt::skip]
    let rows = &[
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v style = "double""#, "Cannot iterate over null"),
        (LACKS, r#"((.c[].e[] | select(.n == "X")).v, .z) = 2"#, "Cannot iterate over null"),
        // A stage after the write could lose what it writes, so only a whole filter is placed.
        (SHARED, r#"(.c[].e[] | select(.n == "X")).v = 2 | .z line_comment = "hi""#, "Cannot iterate over null"),
        (COMMENTS, r#"(.c[].e[] | select(.n == "X")).v = 2 | .c |= reverse"#, "Cannot iterate over null"),
        (COMMENTS, r#".c |= ((.[].e[] | select(.n == "X")).v = 2 | reverse)"#, "Cannot iterate over null"),
        (scalar, r#"(.c[].e[] | select(.n == "X")).v = 2"#, "Cannot iterate over null"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v = error("no")"#, "Error: no"),
        (LACKS, r#"(.c[].e[] | select(.n == "X")).v |= error("no")"#, "Error: no"),
    ];
    for &(doc, filter, want) in rows {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains(want), "{filter}: {stderr}");
    }
    Ok(())
}
