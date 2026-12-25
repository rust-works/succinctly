//! #9135: an alias copied through a variable after a write keeps its comment and its link when the
//! chain's last write sets a scalar through the anchor or an alias, or when the copy also makes a
//! new position. Every expected output was captured from yq v4.53.3, except those of the last test,
//! which pin recorded limitations.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";
const DOC_X: &str = "x: 5 # xc\nb: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";
const DOC_X_OBJ: &str =
    "x:\n  # kh\n  k: 5 # kc\n  # kf\nb: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";
const INDEX: &str = "b: &b\n  i: 0\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 7\n  - 7\nw: 3 # wc\n";
const NULL_ANCHOR: &str = "b: &b\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 7\nw: 3 # wc\n";
const NESTED: &str = "k: &k\n  d: 7 # kd\nb: &b\n  d: *k # in\n  e: 2\nc: *b # cc\nc2: *k\n";
const TWO_ANCHORS: &str = "a: &a 1\nb: &b 2\nc: *b # cc\nc2: *a\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9135_a_copied_alias_keeps_its_comment_past_a_last_write_through_the_group() -> Result<()> {
    check(
        DOC,
        &[
            (
                ".c as $v | .c2 = $v | .c2.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | .c2.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | .b.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .y = $v | .b.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx: 5\ny: *b # cc\n",
            ),
            (
                ".c = 5 | .c2 as $x | .c = $x | .c2.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | .c2.d = 9 | .x = 6",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 6\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | .c2.d = 9 | .x += 1",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 6\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | .c2.d = .x",
                "b: &b\n  d: 5 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | .b.d += 1",
                "b: &b\n  d: 2 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | .b.d -= 1",
                "b: &b\n  d: 0 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | .c2.d += 1",
                "b: &b\n  d: 2 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | (.b.d, .c2.e) = 9",
                "b: &b\n  d: 9 # dc\n  e: 9\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | (.b.d, .c2.e) += 1",
                "b: &b\n  d: 2 # dc\n  e: 3\nc: *b # cc\nc2: *b # cc\nx: 5\n",
            ),
        ],
    )?;
    check(
        DOC_X,
        &[
            (
                ".y = 1 | .c as $v | .c2 = $v | .c2.d = .x",
                "x: 5 # xc\nb: &b\n  d: 5 # xc\n  e: 2\nc: *b # cc\nc2: *b # cc\ny: 1\n",
            ),
            (
                ".c as $v | .c2 = $v | .c2.d = .x | .x = 9",
                "x: 9 # xc\nb: &b\n  d: 5 # xc\n  e: 2\nc: *b # cc\nc2: *b # cc\n",
            ),
        ],
    )?;
    check(
        DOC_X_OBJ,
        &[(
            ".y = 1 | .c as $v | .c2 = $v | .c2.d = .x",
            "x:\n  # kh\n  k: 5 # kc\n  # kf\nb: &b\n  d:\n    # kh\n    k: 5 # kc\n    # kf\n  e: 2 # dc\nc: *b # cc\nc2: *b # cc\ny: 1\n",
        )],
    )
}

#[test]
fn test_9135_a_second_untouched_group_is_left_as_it_is() -> Result<()> {
    check(
        "a: &a {d: 1}\nb: &b {d: 2}\nc: *b # cc\nc2: *b\ne: *a\n",
        &[(
            ".x = 5 | .c as $v | .c2 = $v | .a.d = 9",
            "a: &a {d: 9}\nb: &b {d: 2}\nc: *b # cc\nc2: *b # cc\ne: *a\nx: 5\n",
        )],
    )
}

#[test]
fn test_9135_an_alias_copied_to_an_old_and_a_new_position_links_both() -> Result<()> {
    check(
        DOC,
        &[
            (
                ".x = 5 | .c as $v | (.c2, .y) = $v",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\ny: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | (.c2, .y) = $v | .x = 6",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 6\ny: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | (.c2, .y) = $v | .y.d = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\ny: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | (.c2, .y) = $v | .x += 1",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 6\ny: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | (.c2, .y) = $v | .q = .b.d",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\ny: *b # cc\nq: 1 # dc\n",
            ),
        ],
    )?;
    check(
        NULL_ANCHOR,
        &[
            (
                ".x = 5 | .c as $v | (.c2, .y) = $v",
                "b: &b\nc: *b # cc\nc2: *b # cc\ns:\n  - 3\n  - 7\nw: 3 # wc\nx: 5\ny: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | (.c2, .y) = $v | .y.i = 1",
                "b: &b\n  i: 1\nc: *b # cc\nc2: *b # cc\ns:\n  - 3\n  - 7\nw: 3 # wc\nx: 5\ny: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | (.c2, .y) = $v | .y.i = .w",
                "b: &b\n  i: 3 # wc\nc: *b # cc\nc2: *b # cc\ns:\n  - 3\n  - 7\nw: 3 # wc\nx: 5\ny: *b # cc\n",
            ),
        ],
    )
}

/// Rows that matched before: a write below the new position reaches the anchor, and what follows it
/// reads the document.
#[test]
fn test_9135_writes_below_a_new_link_still_match() -> Result<()> {
    check(
        INDEX,
        &[
            (
                ".x = 5 | .c as $v | .z = $v | .z.i = .s[2]",
                "b: &b\n  i: 7\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 7\n  - 7\nw: 3 # wc\nx: 5\nz: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | .z = $v | .z.i = .s[2] | .q = .w",
                "b: &b\n  i: 7\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 7\n  - 7\nw: 3 # wc\nx: 5\nz: *b # cc\nq: 3 # wc\n",
            ),
            (
                ".x = 5 | .c as $v | .z = $v | .z.i += .x",
                "b: &b\n  i: 5\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 7\n  - 7\nw: 3 # wc\nx: 5\nz: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | .z = $v | .z.j = .p",
                "b: &b\n  i: 0\n  j: null\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 7\n  - 7\nw: 3 # wc\nx: 5\nz: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | .z = $v | del(.z.i)",
                "b: &b {}\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 7\n  - 7\nw: 3 # wc\nx: 5\nz: *b # cc\n",
            ),
            (
                ".x = 5 | .c as $v | .z = $v | .p2 = .p",
                "b: &b\n  i: 0\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 7\n  - 7\nw: 3 # wc\nx: 5\nz: *b # cc\np2: null\n",
            ),
            (
                ".x = 5 | .c as $v | .z = $v | .s2 = .s",
                "b: &b\n  i: 0\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 7\n  - 7\nw: 3 # wc\nx: 5\nz: *b # cc\ns2:\n  - 3\n  - 7\n  - 7\n",
            ),
            (
                ".x = 5 | .c as $v | .z = $v | .z.i = 1 | .z.i as $i | .s[$i] = .w",
                "b: &b\n  i: 1\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 3 # wc\n  - 7\nw: 3 # wc\nx: 5\nz: *b # cc\n",
            ),
        ],
    )
}

/// Where the links or the document are not known the chain is given up, as before: the comment is
/// dropped or the alias printed in full, and no other node takes it
/// (docs/compliance/yq/limitations.md).
#[test]
fn test_9135_a_chain_that_is_not_followed_copies_no_comment() -> Result<()> {
    check(
        DOC,
        &[
            (
                ".x = 5 | .c as $v | .c2 = $v | .c = 7",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: 7 # cc\nc2: *b\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | (.b.d, .c) = 9",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: 9 # cc\nc2: *b\nx: 5\n",
            ),
            (
                ".x = 5 | .c as $v | .c2 = $v | .c2.d = 9 | .y = .b.d",
                "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx: 5\ny: 9\n",
            ),
            (
                ".x = 5 | .c as $v | (.c2, .y) = $v | del(.x)",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\ny:\n  d: 1\n  e: 2\n",
            ),
            (
                ".x = 5 | .c as $v | (.c2, .y) = $v | .q = .nope",
                "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx: 5\ny:\n  d: 1\n  e: 2\nq: null\n",
            ),
        ],
    )?;
    check(
        INDEX,
        &[
            (
                ".x = 5 | .c as $v | .z = $v | .b.i = 1 | .z.i as $i | .s[$i] = .w",
                "b: &b\n  i: 1\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 3\n  - 7\nw: 3 # wc\nx: 5\nz:\n  i: 1\n",
            ),
        ],
    )?;
    check(
        NULL_ANCHOR,
        &[(
            ".x = 5 | .c as $v | .z = $v | .z.i = 1 | .c2.i as $i | .s[$i] = .w",
            "b: &b\n  i: 1\nc: *b # cc\nc2: *b\ns:\n  - 3\n  - 3\nw: 3 # wc\nx: 5\nz:\n  i: 1\n",
        )],
    )?;
    check(
        NESTED,
        &[(
            ".x = 5 | .b.d as $v | .c2 = $v | .c.d = 9",
            "k: &k\n  d: 7 # kd\nb: &b\n  d: 9 # in\n  e: 2\nc: *b # cc\nc2: *k\nx: 5\n",
        )],
    )?;
    check(
        TWO_ANCHORS,
        &[(
            ".x = 5 | .c as $v | (.c2, .z) = $v",
            "a: &a 1\nb: &b 2\nc: *b # cc\nc2: 2\nx: 5\nz: 2\n",
        )],
    )
}
