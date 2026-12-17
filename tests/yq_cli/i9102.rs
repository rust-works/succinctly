//! #9102: yq writes in place, so `parent` in a stage after a write shows every write. `succinctly
//! yq` read the ancestors from before it, so `-i` saved the document without the write. Every
//! expected output was captured from yq v4.53.3.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin};

const SEQ: &str = "a:\n  - x: 1 # one\n  - x: 2\nb: 3\n";
const MAP: &str = "a:\n  x:\n    y: 1\nb: 2\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9102_parent_after_a_write_shows_every_write() -> Result<()> {
    check(
        SEQ,
        &[
            (
                ".a[] | .x = 9 | parent",
                "- x: 9 # one\n- x: 9\n- x: 9 # one\n- x: 9\n",
            ),
            (
                ".a[] | .x += 10 | parent | parent",
                "a:\n  - x: 11 # one\n  - x: 12\nb: 3\na:\n  - x: 11 # one\n  - x: 12\nb: 3\n",
            ),
            (".a[] | del(.x) | parent", "- {}\n- {}\n- {}\n- {}\n"),
            (
                ".a[0] | .x = 9 | .y = 8 | parent",
                "- x: 9 # one\n  y: 8\n- x: 2\n",
            ),
            (
                ".a[] | with(.x; . = 9) | parent",
                "- x: 9 # one\n- x: 9\n- x: 9 # one\n- x: 9\n",
            ),
            (
                ".a[0] | setpath([\"q\"]; 1) | parent",
                "- x: 1 # one\n  q: 1\n- x: 2\n",
            ),
            (".a[0] | . = 5 | parent(2)", "a:\n  - 5\n  - x: 2\nb: 3\n"),
            (".a[] | .x = 9 | parent | key", "a\na\n"),
            (".a[] | .x = 9 | key", "0\n1\n"),
        ],
    )?;
    check(
        MAP,
        &[
            (".a | .x = 9 | parent", "a:\n  x: 9\nb: 2\n"),
            (
                ".a.x | .y = 7 | parent | parent",
                "a:\n  x:\n    y: 7\nb: 2\n",
            ),
        ],
    )
}

#[test]
fn test_9102_a_keep_chomped_block_scalar_keeps_its_blank_lines() -> Result<()> {
    for doc in [
        "a:\n  x: 1\nc: |+\n  k\n\n",
        "a:\n  x: 1\nc: >+\n  k\n\n",
        "a:\n  x: 1\nc:\n  - |+\n    k\n\n",
    ] {
        let (out, code) = run_yq_stdin(".a | .x = 9 | parent | .c", doc, &["-o=json", "-I0"])?;
        assert_eq!(code, 0, "{doc:?}");
        let (want, _) = run_yq_stdin(".c", doc, &["-o=json", "-I0"])?;
        assert_eq!(out, want, "{doc:?}");
    }
    Ok(())
}

#[test]
fn test_9102_optional_and_negative_steps_show_the_write() -> Result<()> {
    check(
        "a:\n  - x: 1\n  - x: 2\n",
        &[
            (
                ".a[]? | .x = 9 | parent",
                "- x: 9\n- x: 9\n- x: 9\n- x: 9\n",
            ),
            (".a.[-1] | .x = 9 | parent", "- x: 1\n- x: 9\n"),
        ],
    )
}

#[test]
fn test_9102_inplace_keeps_the_write() -> Result<()> {
    let dir = TempDir::new()?;
    let path = dir.path().join("d.yaml");
    std::fs::write(&path, "a: [{x: 1}]\nb: 2\n")?;
    let (_, err, code) = run_yq_files(".a[] | .x = 9 | parent", &[&path], &["-i"])?;
    assert_eq!(code, 0, "{err}");
    assert_eq!(std::fs::read_to_string(&path)?, "[{x: 9}]\n");
    Ok(())
}
