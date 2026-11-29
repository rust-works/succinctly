//! #8148: under `--eval-all` yq evaluates the right side of a key rename's `=` (`(PATH | key) = E`)
//! and of a metadata write's `=` (`PATH line_comment = E`, `style`, `anchor`, `tag`, ...) over the
//! whole document list, and raises its error. succinctly evaluated it per document, so a right side
//! that failed only over the list renamed the key in each document (and rewrote the files under
//! `-i`), and a metadata write printed every document.
//! A rename raises the list's error when a document has a target, as `=` does (#8116); a metadata
//! write raises it whatever the targets, a comment slot after the left side's own error and
//! `style`/`anchor`/`tag` before it, as yq does.
//! Every row is captured from yq v4.53.3 (which writes `Error: <message>` to stderr and exits 1);
//! where succinctly words an error differently, the row pins succinctly's wording.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const TWO_BS: &str = "b: 2\n---\nb: 3\n";
const A_THEN_B: &str = "a: 1\n---\nb: 2\n";
const R_THEN_B: &str = "r: [1]\n---\nb: 2\n";
const SCALARS: &str = "5\n---\n6\n";

/// `(input, filter, message)`: the right side raises over the whole list, so nothing is written.
const RAISES: &[(&str, &str, &str)] = &[
    // The issue's table.
    (
        TWO_BS,
        "(.b | key) = ([.b] | .[1] | . - \"x\")",
        "!!int cannot be added to !!str",
    ),
    (
        TWO_BS,
        ".b line_comment = ([.b] | .[1] | . - \"x\")",
        "!!int cannot be added to !!str",
    ),
    // yq: `!!int has no keys`.
    (
        TWO_BS,
        "(.b | key) = ([.b] | .[1] | to_entries)",
        "number (3) has no keys",
    ),
    (
        TWO_BS,
        ".b line_comment = ([.b] | .[1] | to_entries)",
        "number (3) has no keys",
    ),
    // A rename evaluates its right side after its targets are created: the first document's `b`
    // is a new `null`.
    (A_THEN_B, "(.b | key) = (.b | error(.))", "null"),
    (A_THEN_B, "(.[] | key) = error(\"x\")", "x"),
    (A_THEN_B, "(.b | key) = (\"x\", error(\"y\"))", "y"),
    // A comment slot is written after its targets are created too; `style`, `anchor` and `tag`
    // evaluate their right side over the documents as they are.
    (A_THEN_B, ".b line_comment = (.b | error(.))", "null"),
    (A_THEN_B, ".b head_comment = (.b | error(.))", "null"),
    (A_THEN_B, ".b style = (.b | error(.))", "2"),
    (A_THEN_B, ".b anchor = (.b | error(.))", "2"),
    (A_THEN_B, ".b tag = (.b | error(.))", "2"),
    (
        TWO_BS,
        ".b style = ([.b] | .[1] | . - \"x\")",
        "!!int cannot be added to !!str",
    ),
    // A metadata write raises whatever the targets.
    (SCALARS, ".b line_comment = error(\"x\")", "x"),
    (SCALARS, "select(. == 9) style = error(\"x\")", "x"),
    (TWO_BS, "select(.b == 9) line_comment = error(\"x\")", "x"),
    // A left side that cannot be taken raises first for a rename and a comment slot, and after
    // the right side for `style` (yq: `cannot index array with 'x'`).
    (
        R_THEN_B,
        "(.r.x | key) = (.b | error(.))",
        "Cannot index array with string \"x\"",
    ),
    (
        R_THEN_B,
        ".r.x line_comment = (.b | error(.))",
        "Cannot index array with string \"x\"",
    ),
    (R_THEN_B, ".r.x style = (.b | error(.))", "2"),
    // A stage after the write never runs.
    (
        TWO_BS,
        "(.b | key) = ([.b] | .[1] | . - \"x\") | .q = 1",
        "!!int cannot be added to !!str",
    ),
];

#[test]
fn an_eval_all_rename_or_metadata_write_raises_its_lists_right_side_error_8148() -> Result<()> {
    for (input, filter, message) in RAISES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter} {input:?}"
        );
    }
    Ok(())
}

/// `(input, filter, output)`: a rename without a target never raises, as in yq, and a right side
/// that answers over the list is written per document, as before.
const WRITES: &[(&str, &str, &str)] = &[
    (SCALARS, "(.b | key) = error(\"x\")", "5\n---\n6\n"),
    (SCALARS, "(.[] | key) = error(\"x\")", "5\n---\n6\n"),
    (
        A_THEN_B,
        "(.z[] | key) = error(\"x\")",
        "a: 1\nz: []\n---\nb: 2\nz: []\n",
    ),
    (
        A_THEN_B,
        "(.b | key) = ([.a] | .[1] | . - \"x\")",
        "a: 1\nx: null\n---\nx: 2\n",
    ),
    (TWO_BS, "(.b | key) = \"z\"", "z: 2\n---\nz: 3\n"),
];

#[test]
fn an_eval_all_rename_without_a_target_raises_nothing_8148() -> Result<()> {
    for (input, filter, output) in WRITES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*output, "", 0),
            "{filter} {input:?}"
        );
    }
    Ok(())
}

/// Under `-i` the error leaves every file as it was, as in yq.
#[test]
fn an_in_place_eval_all_rename_that_raises_writes_no_file_8148() -> Result<()> {
    for filter in [
        "(.b | key) = ([.b] | .[1] | . - \"x\")",
        ".b line_comment = ([.b] | .[1] | . - \"x\")",
    ] {
        let mut first = NamedTempFile::new()?;
        writeln!(first, "b: 2")?;
        let mut second = NamedTempFile::new()?;
        writeln!(second, "b: 3")?;
        let (stdout, stderr, code) = run_yq_files(
            filter,
            &[first.path(), second.path()],
            &["--eval-all", "-i"],
        )?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: !!int cannot be added to !!str", 1),
            "{filter}"
        );
        assert_eq!(std::fs::read_to_string(first.path())?, "b: 2\n", "{filter}");
        assert_eq!(
            std::fs::read_to_string(second.path())?,
            "b: 3\n",
            "{filter}"
        );
    }
    Ok(())
}

/// Without `--eval-all` each document is its own list, as before (yq v4.53.3 renames both).
#[test]
fn a_rename_per_document_is_unchanged_8148() -> Result<()> {
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr("(.b | key) = ([.b] | .[0] | tostring)", TWO_BS, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("\"2\": 2\n---\n\"3\": 3\n", "", 0)
    );
    Ok(())
}
