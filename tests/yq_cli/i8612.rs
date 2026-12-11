//! #8612: a copy written in a pipe that also `del`s lost the copied node's quote style and comment.
//! The pipe is now reconciled one stage at a time, and a `del` of several items of a sequence
//! (`del(.a[0], .a[1])`, `del(.a[])`) is a stage like any other.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\n";

fn check(doc: &str, cases: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in cases {
        let (output, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((output.as_str(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_copy_onto_an_emptied_sequence_keeps_its_presentation_8612() -> Result<()> {
    let from_b = "a:\n  - 'w' # bee\nb: 'w' # bee\nc: \"d\" # cc\n";
    let from_c = "a:\n  - \"d\" # cc\nb: 'w' # bee\nc: \"d\" # cc\n";
    check(
        DOC,
        &[
            ("del(.a[0], .a[1]) | .a[0] = .b", from_b),
            ("del(.a[0], .a[1]) | .a[0] = .c", from_c),
            ("del(.a[]) | .a[0] = .b", from_b),
            ("del(.a[]) | .a[0] = .c", from_c),
            ("del(.a[-1], .a[0]) | .a[0] = .b", from_b),
        ],
    )
}

#[test]
fn a_copy_beside_a_del_keeps_its_presentation_8612() -> Result<()> {
    check(
        DOC,
        &[
            (
                "del(.a[0]) | .a[1] = .b",
                "a:\n  - \"y\" # why\n  - 'w' # bee\nb: 'w' # bee\nc: \"d\" # cc\n",
            ),
            (
                "del(.b) | .x = .c",
                "a:\n  - 'x'\n  - \"y\" # why\nc: \"d\" # cc\nx: \"d\" # cc\n",
            ),
            (
                ".x = .b | del(.c)",
                "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nx: 'w' # bee\n",
            ),
            (
                ".x = .c | del(.a[0], .a[1])",
                "a: []\nb: 'w' # bee\nc: \"d\" # cc\nx: \"d\" # cc\n",
            ),
            (
                "del(.a[0]) | .x = .b | .y = .c",
                "a:\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nx: 'w' # bee\ny: \"d\" # cc\n",
            ),
        ],
    )
}

#[test]
fn an_emptied_flow_sequence_takes_new_items_in_block_style_8612() -> Result<()> {
    check(
        "a: ['x', 'y']\nb: 'w' # bee\n",
        &[
            ("del(.a[]) | .a[0] = 9", "a:\n  - 9\nb: 'w' # bee\n"),
            (
                "del(.a[]) | .a[0] = .b",
                "a:\n  - 'w' # bee\nb: 'w' # bee\n",
            ),
            (
                "del(.a[0], .a[1]) | .a[0] = .b",
                "a:\n  - 'w' # bee\nb: 'w' # bee\n",
            ),
        ],
    )
}

/// A node copied onto itself is left as it was: replaying the pipe must not strip the anchors
/// below it.
#[test]
fn a_self_copy_keeps_the_anchors_below_it_8612() -> Result<()> {
    check(
        "d:\n  e: &deep f\nc: 1\n",
        &[
            (".d = .d", "d:\n  e: &deep f\nc: 1\n"),
            (".d = .d | del(.c)", "d:\n  e: &deep f\n"),
            ("del(.c) | .d = .d", "d:\n  e: &deep f\n"),
        ],
    )?;
    check(
        "a:\n  - &it x\n  - &it2 y\nc: 1\n",
        &[(".a = .a | del(.c)", "a:\n  - &it x\n  - &it2 y\n")],
    )
}

/// An index past the end beside a negative one is left to the whole-query reconcile.
#[test]
fn an_out_of_range_index_beside_a_negative_one_keeps_the_comments_8612() -> Result<()> {
    check(
        "- x # c0\n- x # c1\n- x # c2\n- x # c3\n",
        &[(
            "del(.[4], .[-2]) | .[0] = .[0]",
            "- x # c0\n- x # c1\n- x # c2\n",
        )],
    )
}
