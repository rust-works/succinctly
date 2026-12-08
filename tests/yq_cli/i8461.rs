//! #8461: yq's `del()` of a slice removes the node the slice was taken from, so
//! `del(.s[0][0:])` drops `.s`'s element 0 as `del(.s[0])` does. The values were right, but the
//! write reconciliation did not know a slot had gone, so every later element took the comments
//! and anchors of the slot it moved into.
//!
//! Every expected value is captured from yq v4.53.3 (Homebrew).

use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_stdin;

const MAPS: &str = "s:\n  - {a: 1} # c0\n  - {a: 2} # c1\n  - {a: 3} # c2\n";
const HEADS: &str = "s:\n  # h0\n  - [1] # c0\n  # h1\n  - [2] # c1\n  # h2\n  - [3] # c2\n";

fn assert_rows(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (*expected, 0), "`{filter}`");
    }
    Ok(())
}

/// Each way of spelling the slice keeps every survivor's own line comment.
#[test]
fn a_del_of_a_slice_keeps_each_survivors_comment_8461() -> Result<()> {
    let without_first = "s:\n  - {a: 2} # c1\n  - {a: 3} # c2\n";
    assert_rows(
        MAPS,
        &[
            ("del(.s[0][0:])", without_first),
            ("del(.s[0][1:])", without_first),
            // yq removes the element even where the slice selects nothing.
            ("del(.s[0][0:0])", without_first),
            ("del(.s[0][5:])", without_first),
            ("del(.s[0][0:][0:])", without_first),
            ("del(.s[0] | .[0:])", without_first),
            // Computed bounds.
            ("del(.s[0][(length - 1):])", without_first),
            ("del(.s[0][0:(1)])", without_first),
            ("del(.s[1][0:])", "s:\n  - {a: 1} # c0\n  - {a: 3} # c2\n"),
            ("del(.s[0][0:], .s[1][0:])", "s:\n  - {a: 3} # c2\n"),
            ("del(.s[1][0:], .s[0][0:])", "s:\n  - {a: 3} # c2\n"),
            ("del(.s[0][0:], .s[2])", "s:\n  - {a: 2} # c1\n"),
            (
                "del(.s[0][0:]) | .s[0].a = 9",
                "s:\n  - {a: 9} # c1\n  - {a: 3} # c2\n",
            ),
        ],
    )
}

/// A chain that writes one node twice is reconciled a stage at a time, which reads the slice
/// delete the same way.
#[test]
fn a_del_of_a_slice_in_a_chain_of_writes_keeps_the_copied_comment_8461() -> Result<()> {
    assert_rows(
        MAPS,
        &[
            (
                "del(.s[1][0:]) | .s[1] = .s[0]",
                "s:\n  - {a: 1} # c0\n  - {a: 1} # c0\n",
            ),
            (
                ".s[0] = .s[1] | del(.s[1][0:])",
                "s:\n  - {a: 2} # c1\n  - {a: 3} # c2\n",
            ),
        ],
    )
}

/// Head comments follow their element too.
#[test]
fn a_del_of_a_slice_keeps_each_survivors_head_comment_8461() -> Result<()> {
    assert_rows(
        HEADS,
        &[
            (
                "del(.s[0][0:])",
                "s:\n  # h1\n  - [2] # c1\n  # h2\n  - [3] # c2\n",
            ),
            (
                "del(.s[1][0:])",
                "s:\n  # h0\n  - [1] # c0\n  # h2\n  - [3] # c2\n",
            ),
        ],
    )
}

/// Anchors and aliases stay on the elements that had them.
#[test]
fn a_del_of_a_slice_keeps_anchors_and_aliases_8461() -> Result<()> {
    assert_rows(
        "x: &x {a: 1}\ns: [*x, &y {a: 1}]\nt: *y\n",
        &[("del(.s[0][0:])", "x: &x {a: 1}\ns: [&y {a: 1}]\nt: *y\n")],
    )?;
    assert_rows(
        "x: &s [1, 2, 3]\nl: [*s, 5, *s]\n",
        &[
            ("del(.l[0][1:])", "x: &s [1, 2, 3]\nl: [5, *s]\n"),
            ("del(.l[1][0:])", "x: &s [1, 2, 3]\nl: [*s, *s]\n"),
        ],
    )
}

/// `-i` writes the same bytes: this is where the misplaced comments reached the file.
#[test]
fn an_inplace_del_of_a_slice_writes_each_survivors_comment_8461() -> Result<()> {
    let file = NamedTempFile::new()?;
    std::fs::write(file.path(), MAPS)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", "del(.s[0][0:])"])
        .arg(file.path())
        .stdin(Stdio::null())
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "s:\n  - {a: 2} # c1\n  - {a: 3} # c2\n"
    );
    Ok(())
}
