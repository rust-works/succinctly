//! #8204: `succinctly yq -i` over several documents or files printed an error the program raised
//! once per document it was raised in, where yq v4.53.3 stops at the first and prints that one.
//! `-i` still carries on past a failed file (#1615), so the exit status and every file's bytes
//! are as before; only the reports after the first are no longer printed.
//! `--on-error=continue` (#5507) still prints every error.
//!
//! Rows marked yq are captured from yq v4.53.3, which writes `Error: <message>` to stderr, exits 1
//! and leaves every file untouched; the others record what succinctly does where yq has no rule.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_jq_stdin_with_stderr, run_yq_files};

/// Run `succinctly yq <flags> <filter>` over files holding `texts`; return the stderr, the exit
/// status and each file's text after the run.
fn run_inplace(flags: &[&str], filter: &str, texts: &[&str]) -> Result<(String, i32, Vec<String>)> {
    let dir = TempDir::new()?;
    let paths: Vec<std::path::PathBuf> = (0..texts.len())
        .map(|i| dir.path().join(format!("f{i}.yml")))
        .collect();
    for (path, text) in paths.iter().zip(texts) {
        std::fs::write(path, text)?;
    }
    let refs: Vec<&std::path::Path> = paths.iter().map(|p| p.as_path()).collect();
    let (stdout, stderr, code) = run_yq_files(filter, &refs, flags)?;
    assert_eq!(stdout, "", "{filter}");
    let after = paths
        .iter()
        .map(std::fs::read_to_string)
        .collect::<std::io::Result<_>>()?;
    Ok((stderr, code, after))
}

/// yq: one error, exit 1, every file untouched.
fn assert_once(filter: &str, texts: &[&str], message: &str) -> Result<()> {
    let (stderr, code, after) = run_inplace(&["-i"], filter, texts)?;
    assert_eq!(
        (stderr.as_str(), code, after.as_slice()),
        (format!("Error: {message}\n").as_str(), 1, texts),
        "{filter} over {texts:?}"
    );
    Ok(())
}

const TWO_DOCS: &str = "a: 1\n---\na: 2\n";

#[test]
fn the_issue_rows_8204() -> Result<()> {
    let filter = ".a line_comment = error(\"q\")";
    assert_once(filter, &[TWO_DOCS], "q")?;
    assert_once(filter, &["a: 1\n", "a: 2\n"], "q")?;
    // The no-target raises #8198 added.
    assert_once(
        ".r.x line_comment = error(\"q\")",
        &["a: 1\n", "a: 2\n"],
        "q",
    )?;
    assert_once(
        ".r.x style = \"bogus\"",
        &["a: 1\n", "a: 2\n"],
        "unknown style bogus",
    )?;
    assert_once(".a style = \"bogus\"", &[TWO_DOCS], "unknown style bogus")
}

/// yq: only the first error is printed, when later documents or files raise another.
#[test]
fn the_first_of_several_different_errors_8204() -> Result<()> {
    assert_once("error(.a|tostring)", &[TWO_DOCS], "1")?;
    assert_once("error(.a|tostring)", &["a: 1\n", "a: 2\n"], "1")?;
    assert_once("error(.a)", &["a: 1\n---\na: x\n---\na: y\n"], "1")?;
    assert_once(
        "error(.a)",
        &["a: x\n", "a: 1\n---\na: x\n---\na: y\n"],
        "x",
    )
}

/// Not yq's bytes: `-i` still edits the files that do not fail (#1615), yq none. The errors of
/// the files after the first failed one go unprinted all the same. (yq words this error
/// `cannot convert node value [x] at path a of tag !!str to number`; the wording is a separate
/// difference, unchanged here.)
#[test]
fn later_files_are_still_edited_8204() -> Result<()> {
    let (stderr, code, after) = run_inplace(
        &["-i"],
        ".a |= (tonumber + 1)",
        &["a: 1\n", "a: x\n", "a: 2\n", "a: y\n"],
    )?;
    assert_eq!(
        (stderr.as_str(), code),
        ("Error: string (\"x\") cannot be parsed as a number\n", 1)
    );
    assert_eq!(after, ["a: 2\n", "a: x\n", "a: 3\n", "a: y\n"]);
    Ok(())
}

/// `--on-error=continue` still prints every error; `--on-error=stop` prints the first.
#[test]
fn on_error_modes_8204() -> Result<()> {
    let texts = ["a: 1\n---\na: 2\n", "a: 3\n"];
    let (stderr, code, after) =
        run_inplace(&["-i", "--on-error=continue"], "error(.a|tostring)", &texts)?;
    assert_eq!(
        (stderr.as_str(), code, after.as_slice()),
        ("Error: 1\nError: 2\nError: 3\n", 1, texts.as_slice())
    );
    let (stderr, code, after) =
        run_inplace(&["-i", "--on-error=stop"], "error(.a|tostring)", &texts)?;
    assert_eq!(
        (stderr.as_str(), code, after.as_slice()),
        ("Error: 1\n", 1, texts.as_slice())
    );
    Ok(())
}

/// `succinctly jq` keeps reporting the error of every input.
#[test]
fn jq_reports_every_input_8204() -> Result<()> {
    let (stdout, stderr, code) =
        run_jq_stdin_with_stderr("error(.a|tostring)", "{\"a\": 1}\n{\"a\": 2}\n", &[])?;
    assert_eq!(stdout, "");
    assert_eq!(code, 5);
    assert_eq!(stderr.lines().count(), 2, "{stderr}");
    Ok(())
}
