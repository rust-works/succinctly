//! #8623: `select(cond)` ahead of a path-reading stage keeps the position it was given, so
//! `select(true) | .hit | path` is `["hit"]` (it answered `[]` while the stage cut the walk).
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "z: 0\nm:\n  q: 1\n";

fn assert_rows(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (*expected, 0), "`{filter}`");
    }
    Ok(())
}

#[test]
fn path_after_a_select_is_the_path_below_the_node_8623() -> Result<()> {
    assert_rows(&[
        ("select(true) | .hit | path", "[\"hit\"]\n"),
        ("select(true) | .hit | key", "\"hit\"\n"),
        ("select(true) | .m.q | path", "[\"m\",\"q\"]\n"),
        ("select(true) | .m.q | parent", "{\"q\":1}\n"),
        ("[select(.z == 0) | .m | path]", "[[\"m\"]]\n"),
        ("[.m | select(has(\"q\")) | .x | path]", "[[\"m\",\"x\"]]\n"),
    ])
}

#[test]
fn a_select_that_passes_nothing_leaves_no_path_8623() -> Result<()> {
    assert_rows(&[
        ("[select(false) | .hit | path]", "[]\n"),
        ("[select(.z == 1) | .m | path]", "[]\n"),
    ])
}

/// yq emits the node once however many outputs of the condition are truthy.
#[test]
fn a_select_of_several_truthy_outputs_passes_the_node_once_8623() -> Result<()> {
    assert_rows(&[
        ("[select((true, true)) | .hit | path]", "[[\"hit\"]]\n"),
        ("[select((false, true)) | .m | path]", "[[\"m\"]]\n"),
    ])
}
