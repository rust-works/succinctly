//! #8136: under `--eval-all` yq runs an update `L |= R` over every document's target before the
//! rest of the pipe, from the last target to the first, so the last failing target's error wins
//! and a later stage never runs. succinctly ran the pipe per document and raised the first
//! failure it met. yq resolves `L` over every document first, a stage at a time, so an error of
//! `L` wins over any error of `R`. Every row is captured from yq v4.53.3.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const THREE_BS: &str = "r: {b: 3}\n---\nr: {b: 4}\n---\nr: {b: 5}\n";

/// `(input, filter, message)` under `--eval-all`.
const RAISES: &[(&str, &str, &str)] = &[
    (
        "r: {}\n---\nr: true\n",
        ".r |= (. + 1)",
        "!!bool cannot be added to !!int",
    ),
    (THREE_BS, ".r |= (.b | error(.))", "5"),
    (
        "r: {b: 3}\n---\nr: {c: 1}\n",
        ".r |= (.b | error(.))",
        "null",
    ),
    // A document whose target is created raises too.
    ("r: 1\n---\nr: 2\n---\nq: 1\n", ".r |= error(.)", "null"),
    // A later stage never runs.
    (
        "r: {b: 3}\n---\nr: {b: 4}\n",
        ".r |= (.b | error(.)) | error(\"later\")",
        "4",
    ),
    (
        "r: 1\n---\nr: 2\n",
        ".r |= error(.) | .s |= error(\"s\")",
        "2",
    ),
    // Over the documents a stage before it keeps, and with a left side that selects.
    (
        "a: 1\nr: 1\n---\nr: 2\n---\na: 1\nr: 3\n",
        "select(.a) | .r |= error(.)",
        "3",
    ),
    ("r: 1\n---\nr: 2\n", "(.r | select(. > 0)) |= error(.)", "2"),
    // An error of the left side wins, the first stage of it to raise over any document first
    // (yq words these `cannot index array with 'x' (strconv.ParseInt: parsing "x": invalid
    // syntax)`).
    (
        "r: {x: 1}\n---\nr: [1]\n---\nr: {x: 2}\n",
        ".r.x |= error(\"rhs\")",
        "Cannot index array with string \"x\"",
    ),
    (
        "r: {x: [1]}\n---\nr: [1]\n---\nr: {x: {y: 1}}\n",
        ".r.x.y |= error(.)",
        "Cannot index array with string \"x\"",
    ),
    (
        "r: [1]\n---\n[1]\n",
        ".r.x |= error(.)",
        "Cannot index array with string \"r\"",
    ),
    // One document has no other order.
    ("r: 1\n", ".r |= error(.)", "1"),
    // `=` and `+=` evaluate their right side once over the list, and are unchanged (#8116).
    ("r: 1\nb: 3\n---\nr: 2\nb: 4\n", ".r = (.b | error(.))", "3"),
    (
        "r: 1\nb: 3\n---\nr: 2\nb: 4\n",
        ".r += (.b | error(.))",
        "3",
    ),
];

#[test]
fn an_eval_all_update_raises_the_last_failing_target_8136() -> Result<()> {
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

/// Without `--eval-all` each document is its own run, and the first one raises.
#[test]
fn without_eval_all_the_first_document_raises_8136() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".r |= (.b | error(.))", THREE_BS, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: 3", 1)
    );
    Ok(())
}

/// `(input, filter, output)`: an update that raises nowhere answers as before.
const WRITES: &[(&str, &str, &str)] = &[
    ("r: 1\n---\nr: 2\n", ".r |= (. + 1)", "r: 2\n---\nr: 3\n"),
    (
        "r: 1\n---\nr: 2\n",
        ".r |= (. + 1) | [.]",
        "- r: 2\n- r: 3\n",
    ),
    (
        "r: 1\n---\nr: 2\nq: 3\n",
        ".r |= (. + 1) | .q",
        "null\n---\n3\n",
    ),
];

#[test]
fn an_eval_all_update_that_answers_is_unchanged_8136() -> Result<()> {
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

fn files(texts: &[&str]) -> Result<Vec<NamedTempFile>> {
    texts
        .iter()
        .map(|text| {
            let mut file = NamedTempFile::new()?;
            write!(file, "{text}")?;
            Ok(file)
        })
        .collect()
}

/// The documents of several files are one list, the last file's raising.
#[test]
fn an_eval_all_update_over_files_raises_the_last_file_8136() -> Result<()> {
    let inputs = files(&["r: {b: 3}\n", "r: {b: 4}\n", "r: {b: 5}\n"])?;
    let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
    let (stdout, stderr, code) = run_yq_files(".r |= (.b | error(.))", &paths, &["--eval-all"])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: 5", 1)
    );
    Ok(())
}

/// In place, an error writes no file, and an answer writes every document to the first file, as
/// yq does.
#[test]
fn an_in_place_eval_all_update_8136() -> Result<()> {
    let inputs = files(&["r: {b: 3}\n", "r: {b: 4}\n"])?;
    let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
    let (stdout, stderr, code) =
        run_yq_files(".r |= (.b | error(.))", &paths, &["--eval-all", "-i"])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: 4", 1)
    );
    assert_eq!(std::fs::read_to_string(paths[0])?, "r: {b: 3}\n");
    assert_eq!(std::fs::read_to_string(paths[1])?, "r: {b: 4}\n");

    let inputs = files(&["r: 1\n", "r: 2\n"])?;
    let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
    let (stdout, _stderr, code) = run_yq_files(".r |= (. + 1)", &paths, &["--eval-all", "-i"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(paths[0])?, "r: 2\n---\nr: 3\n");
    assert_eq!(std::fs::read_to_string(paths[1])?, "r: 2\n");
    Ok(())
}

/// Where succinctly differs from yq v4.53.3: a left side with several targets in a document keeps
/// the per-document route, whose targets run first to last, so the first document's first target
/// raises here; yq raises the last document's last target, `Error: 4`.
#[test]
fn an_eval_all_update_with_several_targets_a_document_still_raises_the_first_8136() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(.a, .b) |= error(.)",
        "a: 1\nb: 2\n---\na: 3\nb: 4\n",
        &["--eval-all"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: 1", 1)
    );
    Ok(())
}

/// Where succinctly differs from yq v4.53.3: a missing key in an `error` message answers `null`
/// here and nothing in yq (#8097), which the last document now reaches first. yq raises `Error:
/// aborted` for both rows (its last document's `r: null` reads no `.b`), as main did by stopping at
/// the first document.
#[test]
fn an_eval_all_update_whose_message_reads_a_missing_key_raises_null_here_8136() -> Result<()> {
    for filter in [".r |= error(.b)", ".r.b |= error(.b)"] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(
            filter,
            "r: str\n---\nr: {b: 4}\n---\nr: null\n",
            &["--eval-all"],
        )?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: null", 1),
            "{filter}"
        );
    }
    Ok(())
}

/// A pipe with an effect keeps the per-document route, so a `halt` after the update ends the run
/// at the first document as before, exiting 0 (an extension yq does not have; main's answer).
#[test]
fn an_eval_all_update_before_halt_keeps_the_document_order_8136() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".r |= (.b | if . == 4 then error(\"x\") else . end) | halt",
        THREE_BS,
        &["--eval-all", "--jq-extensions"],
    )?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    Ok(())
}
