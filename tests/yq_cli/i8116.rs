//! #8116: under `--eval-all` yq resolves an assignment's left side over the whole document list,
//! then evaluates the right side once over the list and raises its error when any document has a
//! target. A right side that raised over the list while each document's own run answered used to
//! write per-document values here (`r: null` for `.r = ([.b] | .[1] | to_entries)` over
//! `b: 2` / `b: 3`), and a later document's left-side error lost to the right side's.
//! Every row is captured from yq v4.53.3 (which writes `Error: <message>` to stderr and exits 1);
//! where succinctly words an error differently, the row pins succinctly's wording.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

const TWO_BS: &str = "b: 2\n---\nb: 3\n";

/// `(input, filter, message)`: the right side raises over the whole list and a document has a
/// target, so nothing is written.
const RAISES: &[(&str, &str, &str)] = &[
    // The issue's table (yq: `!!int has no keys`).
    (
        TWO_BS,
        ".r = ([.b] | .[1] | to_entries)",
        "number (3) has no keys",
    ),
    (
        TWO_BS,
        ".r = ([.b] | .[1] | . - \"x\")",
        "!!int cannot be added to !!str",
    ),
    // The compound operators read their right side the same way.
    (
        TWO_BS,
        ".r += ([.b] | .[1] | to_entries)",
        "number (3) has no keys",
    ),
    (
        TWO_BS,
        ".b += ([.b] | .[1] | to_entries)",
        "number (3) has no keys",
    ),
    (
        TWO_BS,
        ".r -= ([.b] | .[1] | to_entries)",
        "number (3) has no keys",
    ),
    (
        TWO_BS,
        ".r *= ([.b] | .[1] | to_entries)",
        "number (3) has no keys",
    ),
    // One document with a target is enough.
    (
        TWO_BS,
        "select(.b == 3).r = ([.b] | .[1] | to_entries)",
        "number (3) has no keys",
    ),
    // A stage after the assignment never runs.
    (
        TWO_BS,
        ".r = ([.b] | .[1] | to_entries) | .q = 1",
        "number (3) has no keys",
    ),
    // A scalar document has no target and is skipped, as in yq.
    ("5\n---\nb: 2\n", ".r = (.b | error(.))", "2"),
    // A left side that cannot be taken raises before the right side, wherever its document stands
    // (yq: `cannot index array with 'x'`).
    (
        "b: 2\n---\nr: [1]\n",
        ".r.x = (.b | error(.))",
        "Cannot index array with string \"x\"",
    ),
    (
        "r: [1]\n---\nb: 2\n",
        ".r.x = (.b | error(.))",
        "Cannot index array with string \"x\"",
    ),
    (
        "b: 2\n---\nr: [1]\n",
        ".r.x += (.b | error(.))",
        "Cannot index array with string \"x\"",
    ),
    // The list's error is raised, not the one a document raises on its own run. The right side
    // reads path context, so succinctly evaluates it for the `5` before the write: that run fails
    // on its own empty list (`index [-1] out of range`).
    (
        "5\n---\nb: 2\n---\nb: 3\n",
        ".r = ([.b] | error(.[-1]) | key)",
        "3",
    ),
    // The document `select` skips raises `2` when succinctly runs it again by itself.
    (TWO_BS, "select(.b == 3).r = ([.b] | error(.[-1]))", "3"),
];

#[test]
fn an_eval_all_assignment_raises_its_lists_right_side_error_8116() -> Result<()> {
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

/// `(input, filter, output)`: no document has a target, so the right side is never raised, as in
/// yq; and a right side that answers over the list is written as before.
const WRITES: &[(&str, &str, &str)] = &[
    ("5\n---\n6\n", ".r = error(\"x\")", "5\n---\n6\n"),
    (
        "5\n---\n6\n",
        ".r = ([.] | .[1] | to_entries)",
        "5\n---\n6\n",
    ),
    (
        "5\n---\n6\n",
        ".[0] = ([.] | .[1] | to_entries)",
        "5\n---\n6\n",
    ),
    (
        TWO_BS,
        "select(.b == 9).r = ([.b] | .[1] | to_entries)",
        "b: 2\n---\nb: 3\n",
    ),
    (
        TWO_BS,
        ".zz[] = ([.b] | .[1] | to_entries)",
        "b: 2\nzz: []\n---\nb: 3\nzz: []\n",
    ),
    (
        TWO_BS,
        ".r = ([.b] | .[1])",
        "b: 2\nr: 3\n---\nb: 3\nr: 3\n",
    ),
];

#[test]
fn an_eval_all_assignment_without_a_target_raises_nothing_8116() -> Result<()> {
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

/// `(input, filter, message)`: a known gap, recorded in `docs/compliance/yq/limitations.md` and
/// tracked by #8149. No document has a target, so yq v4.53.3 exits 0 with every document unchanged
/// (but for a `zz: []` the left side `.zz[]` creates); succinctly raises the right side's error, as
/// it did before #8116. A fix for #8149 moves these rows to `WRITES`.
const RAISES_WITHOUT_A_TARGET_8149: &[(&str, &str, &str)] = &[
    // A left side that selects nothing.
    (TWO_BS, "select(.b == 9).r = error(\"x\")", "x"),
    (TWO_BS, "(.. | select(. == 9)) = error(\"x\")", "x"),
    // A right side that reads path context (`key`), over an empty iteration and over scalars.
    (TWO_BS, ".zz[] = (.b | key | error(.))", "b"),
    ("5\n---\n6\n", ".r = ([.] | error(.[-1]) | key)", "6"),
];

#[test]
fn an_eval_all_assignment_without_a_target_can_still_raise_8149() -> Result<()> {
    for (input, filter, message) in RAISES_WITHOUT_A_TARGET_8149 {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter} {input:?}"
        );
    }
    Ok(())
}

/// Under `-i` the error leaves every file as it was, as in yq.
#[test]
fn an_in_place_eval_all_assignment_that_raises_writes_no_file_8116() -> Result<()> {
    let mut first = NamedTempFile::new()?;
    writeln!(first, "b: 2")?;
    let mut second = NamedTempFile::new()?;
    writeln!(second, "b: 3")?;
    let (stdout, stderr, code) = run_yq_files(
        ".r = ([.b] | .[1] | to_entries)",
        &[first.path(), second.path()],
        &["--eval-all", "-i"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: number (3) has no keys", 1)
    );
    assert_eq!(std::fs::read_to_string(first.path())?, "b: 2\n");
    assert_eq!(std::fs::read_to_string(second.path())?, "b: 3\n");
    Ok(())
}

/// jq mode, which shares the right-side prologue, is unchanged (jq 1.7.1).
#[test]
fn jq_assignment_right_side_errors_are_unchanged_8116() -> Result<()> {
    let (stdout, stderr, code) = run_jq_stdin_with_stderr(".r = (.b | keys)", "{\"b\":2}", &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "jq: error (at <stdin>:0): number (2) has no keys", 5)
    );
    Ok(())
}
