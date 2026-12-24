//! #9135: `P |= $v`, with `$v` bound to a node, copies that node's presentation as `P = $v` does.
//! Every expected output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const ALIAS: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9135_an_update_by_a_bound_node_copies_its_comment() -> Result<()> {
    check(
        "s: 1 # sc\nt: 2\nu: 3 # u\n",
        &[
            (".s as $v | .t |= $v", "s: 1 # sc\nt: 1 # sc\nu: 3 # u\n"),
            (
                ".s as $v | .new |= $v",
                "s: 1 # sc\nt: 2\nu: 3 # u\nnew: 1 # sc\n",
            ),
            (
                ".s as $v | (.t, .u) |= $v",
                "s: 1 # sc\nt: 1 # sc\nu: 1 # sc\n",
            ),
            (
                ".s as $v | .t |= $v | .u = 4",
                "s: 1 # sc\nt: 1 # sc\nu: 4 # u\n",
            ),
            (".s as $v | .t |= ($v)", "s: 1 # sc\nt: 1 # sc\nu: 3 # u\n"),
        ],
    )?;
    check(
        "s: !foo \"x\" # sc\nt: 2 # tc\nm: {a: 1, b: \"2\"} # mc\n",
        &[
            (
                ".s as $v | .t |= $v",
                "s: !foo \"x\" # sc\nt: !foo \"x\" # sc\nm: {a: 1, b: \"2\"} # mc\n",
            ),
            (
                ".m as $v | .t |= $v",
                "s: !foo \"x\" # sc\nt: {a: 1, b: \"2\"} # mc\nm: {a: 1, b: \"2\"} # mc\n",
            ),
        ],
    )?;
    check(
        "s: 'x' # sc\nt:\n  - 7 # a\n  - 8\n",
        &[(
            ".s as $v | .t[0] |= $v",
            "s: 'x' # sc\nt:\n  - 'x' # sc\n  - 8\n",
        )],
    )
}

#[test]
fn test_9135_an_update_by_a_bound_alias_stays_an_alias() -> Result<()> {
    check(
        ALIAS,
        &[
            (
                ".c as $v | .y |= $v",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\ny: *b # cc\n",
            ),
            (
                ".c as $v | .c2 |= $v",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\n",
            ),
            (
                ".c as $v | .c2 |= $v | .c2.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 |= $v",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
            (
                ".c = 5 | .c2 as $x | .c |= $x",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
            ),
            (
                ".c = 5 | .c2 as $x | .c |= $x | .c.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
            ),
        ],
    )
}

/// A variable that names no node leaves the chain as it was.
#[test]
fn test_9135_an_update_by_a_variable_of_no_node_copies_nothing() -> Result<()> {
    check(
        "s: 1 # sc\nt: 2 # tc\n",
        &[
            ("\"x\" as $v | .t |= $v", "s: 1 # sc\nt: x # tc\n"),
            (".nope as $v | .t |= $v", "s: 1 # sc\nt: 2 # tc\n"),
        ],
    )
}

/// Flow style of the written node gives way to the copied block mapping.
#[test]
fn test_9135_an_update_by_a_bound_node_takes_its_block_style() -> Result<()> {
    check(
        "s:\n  a: 1\nt: !foo {a: 2}\n",
        &[(".s as $v | .t |= $v", "s:\n  a: 1\nt: !foo\n  a: 1\n")],
    )
}

/// A node written both before and after the binding keeps its comments and style.
#[test]
fn test_9135_an_update_of_a_rewritten_bound_node_keeps_its_comments() -> Result<()> {
    check(
        "s:\n  # c\n  p: 1 # l\n  q: \"x\"\n",
        &[(
            ".s.p = 5 | .s as $v | .s.p = 6 | .s |= $v",
            "s:\n  # c\n  p: 5 # l\n  q: \"x\"\n",
        )],
    )
}
