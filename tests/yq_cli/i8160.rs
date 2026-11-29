//! #8160: under `--eval-all`, when a stage before a metadata write's `=` (`PATH line_comment = E`,
//! `style`, `anchor`, ...) leaves no document, yq still evaluates `E` over the empty list and raises
//! its error. succinctly answered the empty list with nothing first, so it exited 0 and `-i` emptied
//! the first file, where yq leaves both files.
//! `=`, `|=`, `+=` and a key rename over the empty list answer nothing in yq as well, and so does a
//! metadata write whose right side answers: those are unchanged (under `-i` yq empties the first
//! file for them too).
//! Every row is captured from yq v4.53.3 (which writes `Error: <message>` to stderr and exits 1).

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const TWO_BS: &str = "b: 2\n---\nb: 3\n";
const SCALARS: &str = "5\n---\n6\n";

/// `(input, filter, message)`: the right side raises over the empty list.
const RAISES: &[(&str, &str, &str)] = &[
    // The issue's row.
    (TWO_BS, "select(.z) | .b line_comment = error(\"x\")", "x"),
    (TWO_BS, "select(.z) | .b head_comment = error(\"x\")", "x"),
    (TWO_BS, "select(.z) | .b foot_comment = error(\"x\")", "x"),
    (TWO_BS, "select(.z) | .b comments = error(\"x\")", "x"),
    (TWO_BS, "select(.z) | .b style = error(\"x\")", "x"),
    (TWO_BS, "select(.z) | .b anchor = error(\"x\")", "x"),
    (TWO_BS, "select(.z) | .b alias = error(\"x\")", "x"),
    (
        SCALARS,
        "select(false) | . line_comment = error(\"x\")",
        "x",
    ),
    (
        TWO_BS,
        "select(false) | ... line_comment = error(\"x\")",
        "x",
    ),
    // A right side whose error follows a stage with no answer, or an answer.
    (
        TWO_BS,
        "select(.z) | .b line_comment = (.b | error(\"x\"))",
        "x",
    ),
    (
        TWO_BS,
        "select(.z) | .b line_comment = (\"y\", error(\"x\"))",
        "x",
    ),
    (TWO_BS, "select(.z) | .b style = error(.)", "aborted"),
    // A stage after the write never runs.
    (
        TWO_BS,
        "select(.z) | .b line_comment = error(\"x\") | [.]",
        "x",
    ),
];

#[test]
fn an_eval_all_metadata_write_over_an_empty_list_raises_its_right_side_error_8160() -> Result<()> {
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

/// Filters that answer nothing over the empty list, in yq as here.
const NOTHING: &[&str] = &[
    "select(.z) | .b line_comment = \"y\"",
    "select(.z) | .b style = \"double\"",
    "select(.z) | .b line_comment = (select(.z) | \"y\")",
    "select(.z) | .b = error(\"x\")",
    "select(.z) | .b |= error(\"x\")",
    "select(.z) | .b += error(\"x\")",
    "select(.z) | (.b | key) = error(\"x\")",
];

#[test]
fn an_eval_all_write_over_an_empty_list_that_does_not_raise_answers_nothing_8160() -> Result<()> {
    for filter in NOTHING {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO_BS, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "", 0),
            "{filter}"
        );
    }
    Ok(())
}

fn in_place(filter: &str) -> Result<(String, String, i32, String, String)> {
    let mut first = NamedTempFile::new()?;
    writeln!(first, "b: 2")?;
    let mut second = NamedTempFile::new()?;
    writeln!(second, "b: 3")?;
    let (stdout, stderr, code) = run_yq_files(
        filter,
        &[first.path(), second.path()],
        &["--eval-all", "-i"],
    )?;
    Ok((
        stdout,
        stderr,
        code,
        std::fs::read_to_string(first.path())?,
        std::fs::read_to_string(second.path())?,
    ))
}

/// Under `-i` the error leaves both files as they were, as in yq.
#[test]
fn an_in_place_eval_all_metadata_write_that_raises_over_an_empty_list_writes_no_file_8160(
) -> Result<()> {
    let (stdout, stderr, code, first, second) =
        in_place("select(.z) | .b line_comment = error(\"x\")")?;
    assert_eq!(
        (
            stdout.as_str(),
            stderr.trim_end(),
            code,
            first.as_str(),
            second.as_str()
        ),
        ("", "Error: x", 1, "b: 2\n", "b: 3\n")
    );
    Ok(())
}

/// yq empties the first file for a write that answers nothing over the empty list; so does this.
#[test]
fn an_in_place_eval_all_write_that_answers_nothing_still_empties_the_first_file_8160() -> Result<()>
{
    for filter in [
        "select(.z) | .b = error(\"x\")",
        "select(.z) | (.b | key) = error(\"x\")",
        "select(.z) | .b line_comment = \"y\"",
    ] {
        let (stdout, stderr, code, first, second) = in_place(filter)?;
        assert_eq!(
            (
                stdout.as_str(),
                stderr.as_str(),
                code,
                first.as_str(),
                second.as_str()
            ),
            ("", "", 0, "", "b: 3\n"),
            "{filter}"
        );
    }
    Ok(())
}
