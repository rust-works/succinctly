//! #9414: a metadata write that goes through an alias (`.a.n line_comment = "c"` over `a: *x`) lands on
//! the anchor's node, and a `style` or `tag` that changes the value changes it at every alias.
//! The write was lost, or gave the alias a copy of its own. Every answer was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const X: &str = "x: &x {k: 1, n: 2}\na: *x\nb: *x\n";
const B: &str = "x: &x\n  k: 1\n  n: 2\n  d:\n    e: 5\na: *x\nb: *x\nz: 1\n";
const S: &str = "x: &x 1\na: *x\nl: [*x, 2]\n";
const L: &str = "x: &x\n  - 1\n  - 2\na: *x\n";
const T: &str = "x: &x\n  k: 1\ny: &y\n  in: *x\n  o: 3\na: *y\n";
const R: &str = "p: &x {n: 1}\na: *x\nq: &x {n: 5}\nb: *x\n";

#[rustfmt::skip]
const YAML: &[(&str, &str, &str)] = &[
    (X, ".a.k anchor = \"k\"", "x: &x {k: &k 1, n: 2}\na: *x\nb: *x\n"),
    (X, ".a.n line_comment = \"c\"", "x: &x {k: 1, n: 2, # c\n}\na: *x\nb: *x\n"),
    (X, ".a.* line_comment = \"c\"", "x: &x {k: 1, # c\n  n: 2, # c\n}\na: *x\nb: *x\n"),
    (X, ".[].n line_comment |= key", "x: &x {k: 1, n: 2, # n\n}\na: *x\nb: *x\n"),
    (X, "(.a.n, .b.k) line_comment = \"c\"", "x: &x {k: 1, # c\n  n: 2, # c\n}\na: *x\nb: *x\n"),
    (X, ".a line_comment = \"c\"", "x: &x {k: 1, n: 2}\na: *x # c\nb: *x\n"),
    (X, ".a.n style = \"double\"", "x: &x {k: 1, n: \"2\"}\na: *x\nb: *x\n"),
    (X, ".a[] style = \"double\"", "x: &x {k: \"1\", n: \"2\"}\na: *x\nb: *x\n"),
    (X, ".x.n tag = \"!!str\"", "x: &x {k: 1, n: \"2\"}\na: *x\nb: *x\n"),
    (X, ".a.n tag = \"!!str\"", "x: &x {k: 1, n: \"2\"}\na: *x\nb: *x\n"),
    (X, ".a.n tag = \"!!str\" | .a.n line_comment = \"c\"", "x: &x {k: 1, n: \"2\", # c\n}\na: *x\nb: *x\n"),
    (X, ".a.n |= (. tag = \"!!str\")", "x: &x {k: 1, n: \"2\"}\na: *x\nb: *x\n"),
    (X, "with(.a.n; . style = \"double\")", "x: &x {k: 1, n: \"2\"}\na: *x\nb: *x\n"),
    (X, "with(.a; .n = 9 | .n line_comment = key)", "x: &x {k: 1, n: 9, # a\n}\na: *x\nb: *x\n"),
    (X, ".a.n = 9 | .a.n line_comment = \"c\"", "x: &x {k: 1, n: 9, # c\n}\na: *x\nb: *x\n"),
    (X, ".a = {\"n\": 1} | .a.n line_comment = \"c\"", "x: &x {k: 1, n: 2}\na:\n  n: 1 # c\nb: *x\n"),
    (X, "del(.b) | .a.n tag = \"!!str\"", "x: &x {k: 1, n: \"2\"}\na: *x\n"),
    (B, "explode(.a) | .a.n line_comment = \"c\"", "x: &x\n  k: 1\n  n: 2\n  d:\n    e: 5\na:\n  k: 1\n  n: 2 # c\n  d:\n    e: 5\nb: *x\nz: 1\n"),
    (X, "select(.a) | .a.n line_comment = \"c\"", "x: &x {k: 1, n: 2, # c\n}\na: *x\nb: *x\n"),
    (B, ".a.n head_comment = \"h\"", "x: &x\n  k: 1\n  n: 2\n  # h\n  d:\n    e: 5\na: *x\nb: *x\nz: 1\n"),
    (B, "explode(.a) | .a.n tag = \"!!str\"", "x: &x\n  k: 1\n  n: 2\n  d:\n    e: 5\na:\n  k: 1\n  n: \"2\"\n  d:\n    e: 5\nb: *x\nz: 1\n"),
    (B, "explode(.a) | .x.n tag = \"!!str\"", "x: &x\n  k: 1\n  n: \"2\"\n  d:\n    e: 5\na:\n  k: 1\n  n: 2\n  d:\n    e: 5\nb: *x\nz: 1\n"),
    (B, ".x.n tag = \"!!str\" | explode(.a)", "x: &x\n  k: 1\n  n: \"2\"\n  d:\n    e: 5\na:\n  k: 1\n  n: \"2\"\n  d:\n    e: 5\nb: *x\nz: 1\n"),
    (B, "del(.x.k) | .b.n tag = \"!!str\"", "x: &x\n  n: \"2\"\n  d:\n    e: 5\na: *x\nb: *x\nz: 1\n"),
    (B, ".a.d.e line_comment = \"c\"", "x: &x\n  k: 1\n  n: 2\n  d:\n    e: 5 # c\na: *x\nb: *x\nz: 1\n"),
    (B, ".b.d.e tag = \"!!str\"", "x: &x\n  k: 1\n  n: 2\n  d:\n    e: \"5\"\na: *x\nb: *x\nz: 1\n"),
    (S, ".x tag = \"!!str\"", "x: &x \"1\"\na: *x\nl: [*x, 2]\n"),
    (S, ".l[0] line_comment = \"c\"", "x: &x 1\na: *x\nl: [*x, # c\n  2]\n"),
    (L, ".a[] line_comment |= key", "x: &x\n  - 1 # 0\n  - 2 # 1\na: *x\n"),
    (L, ".a[1] tag = \"!!str\"", "x: &x\n  - 1\n  - \"2\"\na: *x\n"),
    (L, ".a[-1] tag = \"!foo\"", "x: &x\n  - 1\n  - !foo 2\na: *x\n"),
    (T, ".a.in.k line_comment |= .", "x: &x\n  k: 1 # 1\ny: &y\n  in: *x\n  o: 3\na: *y\n"),
    (T, ".a.o line_comment |= key", "x: &x\n  k: 1\ny: &y\n  in: *x\n  o: 3 # o\na: *y\n"),
    (T, ".a.in[] style = \"double\"", "x: &x\n  k: \"1\"\ny: &y\n  in: *x\n  o: 3\na: *y\n"),
    (T, ".y.in.k tag = \"!foo\"", "x: &x\n  k: !foo 1\ny: &y\n  in: *x\n  o: 3\na: *y\n"),
    (T, ".a.in line_comment = \"c\"", "x: &x\n  k: 1\ny: &y\n  in: *x # c\n  o: 3\na: *y\n"),
    (R, ".a.n anchor = \"k\"", "p: &x {n: &k 1}\na: *x\nq: &x {n: 5}\nb: *x\n"),
    (R, ".b.n tag = \"!foo\"", "p: &x {n: 1}\na: *x\nq: &x {n: !foo 5}\nb: *x\n"),
    (R, ".q.n style = \"double\"", "p: &x {n: 1}\na: *x\nq: &x {n: \"5\"}\nb: *x\n"),
    (R, ".a.n tag = \"!!str\" | .a.n line_comment = \"c\"", "p: &x {n: \"1\", # c\n}\na: *x\nq: &x {n: 5}\nb: *x\n"),
];

#[rustfmt::skip]
const JSON: &[(&str, &str, &str)] = &[
    (X, ".a.n tag = \"!!str\"", "{\"x\":{\"k\":1,\"n\":\"2\"},\"a\":{\"k\":1,\"n\":\"2\"},\"b\":{\"k\":1,\"n\":\"2\"}}\n"),
    (T, ".a.in[] style = \"double\"", "{\"x\":{\"k\":1},\"y\":{\"in\":{\"k\":1},\"o\":3},\"a\":{\"in\":{\"k\":1},\"o\":3}}\n"),
    (R, ".b.n style = \"double\"", "{\"p\":{\"n\":1},\"a\":{\"n\":1},\"q\":{\"n\":5},\"b\":{\"n\":5}}\n"),
];

fn check(flags: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}

#[test]
fn a_metadata_write_through_an_alias_lands_on_the_anchor_9414() -> Result<()> {
    check(&[], YAML)
}

#[test]
fn a_retype_through_an_alias_reaches_every_alias_9414() -> Result<()> {
    check(&["-o=json", "-I=0"], JSON)
}
