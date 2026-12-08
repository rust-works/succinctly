//! #8481: every path of one `del` names the document as it was, so `del(.s[0], .s[2][0])` removes
//! `.s`'s element 0 and edits the element that was third. Where a path went through a sequence
//! another path removed a slot from, or counted from its end, the write reconciliation gave up
//! and matched elements by position: later elements took the comments, anchors and style of the
//! slot they moved into.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew). Where yq prints an alias whose anchor
//! the `del` removed, which it cannot read back, `succinctly yq` prints the value instead.

use anyhow::Result;

use crate::run_yq_stdin;

const NESTED: &str = "a:\n  - [1, 2] # c0\n  - [3, 4] # c1\n  - &z {k: v, j: w} # c2\nb: 3\n";

fn assert_rows(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (*expected, 0), "`{filter}`");
    }
    Ok(())
}

#[test]
fn each_survivor_of_one_del_keeps_its_own_marks_8481() -> Result<()> {
    let second_edited = "a:\n  - [4] # c1\n  - &z {k: v, j: w} # c2\nb: 3\n";
    let last_edited = "a:\n  - [3, 4] # c1\n  - &z {j: w} # c2\nb: 3\n";
    assert_rows(
        NESTED,
        &[
            // The order the paths are written in does not matter.
            ("del(.a[0], .a[1][0])", second_edited),
            ("del(.a[1][0], .a[0])", second_edited),
            // Counted from the end.
            ("del(.a[0], .a[-1].k)", last_edited),
            ("del(.a[-3], .a[2].k)", last_edited),
            // A path through a node the same `del` removes.
            (
                "del(.a[1], .a[1][0])",
                "a:\n  - [1, 2] # c0\n  - &z {k: v, j: w} # c2\nb: 3\n",
            ),
            // A later write reads the sequence the `del` left.
            (
                "del(.a[0], .a[2].k) | .a[0][0] = 9",
                "a:\n  - [9, 4] # c1\n  - &z {j: w} # c2\nb: 3\n",
            ),
        ],
    )
}

/// The issue's rows: the removed item's `&a` does not move onto the item now at its index. yq
/// prints `*a` where these print the alias's value.
#[test]
fn a_removed_items_anchor_does_not_move_onto_another_item_8481() -> Result<()> {
    assert_rows(
        "s: [&a [1, 2], 5, *a, 6]\n",
        &[
            ("del(.s[0], .s[2][0])", "s: [5, [2], 6]\n"),
            ("del(.s[0], .s[2][0], .s[3])", "s: [5, [2]]\n"),
            ("del(.s[0], .s[-2][0])", "s: [5, [2], 6]\n"),
            // The same as yq: no alias is left.
            ("del(.s[2], .s[0][0], .s[0])", "s: [5, 6]\n"),
            ("del(.s[0], .s[2][0], .s[1])", "s: [[2], 6]\n"),
            (
                "del(.s[0], .s[2][3].q[1:], .s[1])",
                "s: [[1, 2, null, null], 6]\n",
            ),
        ],
    )
}

/// A negative index is only turned into a slot where every one in the program can be: left as
/// written in a later stage, it has to keep matching the same spelling in an earlier one.
#[test]
fn a_negative_index_in_a_later_stage_matches_the_one_before_it_8481() -> Result<()> {
    assert_rows(
        "s:\n  - [&a a, &b b, &c c] # c0\n  - [&d d, &e e, &f f] # c1\n",
        &[
            (
                "del(.s[-1][0]) | del(.s[-1][1])",
                "s:\n  - [&a a, &b b, &c c] # c0\n  - [&e e] # c1\n",
            ),
            (
                "del(.s[-2][0], .s[1][0]) | del(.s[-2][1], .s[1][0])",
                "s:\n  - [&b b] # c0\n  - [&f f] # c1\n",
            ),
            (
                "del(.s[-2][0]) | del(.s[0][-1])",
                "s:\n  - [&b b] # c0\n  - [&d d, &e e, &f f] # c1\n",
            ),
        ],
    )?;
    assert_rows(
        "s:\n  - - [&a a, &b b] # m0\n    - [&c c, &d d] # m1\n    - [&e e, &f f] # m2\n",
        &[(
            "del(.s[0][2]) | del(.s[-1][-2][0])",
            "s:\n  - - [&b b] # m0\n    - [&c c, &d d] # m1\n",
        )],
    )
}
