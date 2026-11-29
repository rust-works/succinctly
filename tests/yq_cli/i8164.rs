//! #8164: a metadata write's `=` (`PATH line_comment = E`, `style`, `anchor`, ...) whose context
//! list is empty still evaluates `E` over that list in yq and raises its error, on the per-value
//! routes #8160 did not reach: without `--eval-all` (`select(.z) | .b line_comment = error("x")`
//! over each document), and under it when the empty list is not one of documents
//! (`.z[] | .b line_comment = error("x")`). succinctly answered nothing, so it exited 0 and `-i`
//! emptied the file, where yq raises and leaves it.
//! A right side that answers over the empty list writes nothing, and `=`, `|=`, a key rename and a
//! metadata `|=` answer nothing there in yq too: those are unchanged.
//! Every row is captured from yq v4.53.3 (which writes `Error: <message>` to stderr and exits 1).

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const TWO_BS: &str = "b: 2\n---\nb: 3\n";

/// `(filter, message)`: raises over the empty list, with and without `--eval-all`.
const RAISES: &[(&str, &str)] = &[
    // The issue's row without `--eval-all`.
    ("select(.z) | .b line_comment = error(\"x\")", "x"),
    ("select(.z) | .b head_comment = error(\"x\")", "x"),
    ("select(.z) | .b foot_comment = error(\"x\")", "x"),
    ("select(.z) | .b comments = error(\"x\")", "x"),
    ("select(.z) | .b style = error(\"x\")", "x"),
    ("select(.z) | .b anchor = error(\"x\")", "x"),
    ("select(.z) | .b alias = error(\"x\")", "x"),
    ("select(.z) | .b line_comment = error(.)", "aborted"),
    ("select(.z) | .b line_comment = (\"y\", error(\"x\"))", "x"),
    (
        "select(.z) | .b line_comment = (select(false) | error(\"x\"))",
        "x",
    ),
    ("select(.z) | (.b line_comment = error(\"x\"))", "x"),
    // A second write after one whose right side answers nothing, and a union branch.
    (
        "select(.z) | .b line_comment = .c | .d line_comment = error(\"x\")",
        "x",
    ),
    ("select(false) | (.b line_comment = error(\"x\"), 1)", "x"),
];

#[test]
fn a_metadata_write_over_an_empty_list_raises_its_right_side_error_8164() -> Result<()> {
    for (filter, message) in RAISES {
        for args in [&[][..], &["--eval-all"][..]] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO_BS, args)?;
            assert_eq!(
                (stdout.as_str(), stderr.trim_end(), code),
                ("", format!("Error: {message}").as_str(), 1),
                "{filter} {args:?}"
            );
        }
    }
    Ok(())
}

/// `tag =` without `--eval-all` (it is refused under it, #2796), and a write behind an iteration
/// under `--eval-all` only (without it a write behind `.z[]` is refused, #2679).
#[test]
fn a_metadata_write_over_an_empty_list_raises_on_the_other_shapes_8164() -> Result<()> {
    for (filter, args) in [
        ("select(.z) | .b tag = error(\"x\")", &[][..]),
        // The issue's `--eval-all` row.
        (".z[] | .b line_comment = error(\"x\")", &["--eval-all"][..]),
        (".z[] | .b style = error(\"x\")", &["--eval-all"][..]),
        (
            ".[] | select(.z) | .b line_comment = error(\"x\")",
            &["--eval-all"][..],
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO_BS, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: x", 1),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

/// `(filter, stdout without --eval-all, stdout with it)`: answers over the empty list, as in yq.
const ANSWERS: &[(&str, &str, &str)] = &[
    ("select(.z) | .b line_comment = \"y\"", "", ""),
    ("select(.z) | .b line_comment = \"y\" | 1", "1\n1\n", "1\n"),
    ("select(.z) | .b line_comment = .c | 1", "1\n1\n", "1\n"),
    ("select(.z) | .b = error(\"x\")", "", ""),
    ("select(.z) | .b |= error(\"x\")", "", ""),
    ("select(.z) | (.b | key) = error(\"x\")", "", ""),
    ("select(.z) | .b line_comment |= error(\"x\")", "", ""),
];

#[test]
fn a_write_over_an_empty_list_that_does_not_raise_is_unchanged_8164() -> Result<()> {
    for (filter, each, together) in ANSWERS {
        for (args, expected) in [(&[][..], each), (&["--eval-all"][..], together)] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO_BS, args)?;
            assert_eq!(
                (stdout.as_str(), stderr.as_str(), code),
                (*expected, "", 0),
                "{filter} {args:?}"
            );
        }
    }
    Ok(())
}

fn file(text: &str) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new()?;
    file.write_all(text.as_bytes())?;
    Ok(file)
}

/// Under `-i` the error leaves the file as it was, as in yq; a write that answers nothing still
/// empties it, in yq as here.
#[test]
fn an_in_place_metadata_write_over_an_empty_list_keeps_the_file_8164() -> Result<()> {
    for (filter, kept) in [
        ("select(.z) | .b line_comment = error(\"x\")", true),
        ("select(.z) | .b style = error(\"x\")", true),
        ("select(false) | (.b line_comment = error(\"x\"), 1)", true),
        ("select(.z) | .b line_comment = \"y\"", false),
    ] {
        let first = file("b: 2\n")?;
        let (stdout, stderr, code) = run_yq_files(filter, &[first.path()], &["-i"])?;
        let expected = if kept {
            ("", "Error: x", 1, "b: 2\n")
        } else {
            ("", "", 0, "")
        };
        assert_eq!(
            (
                stdout.as_str(),
                stderr.trim_end(),
                code,
                std::fs::read_to_string(first.path())?.as_str()
            ),
            expected,
            "{filter}"
        );
    }
    // The issue's `--eval-all` row: both files are left as they were.
    let first = file("b: 2\n")?;
    let second = file("b: 3\n")?;
    let (stdout, stderr, code) = run_yq_files(
        ".z[] | .b line_comment = error(\"x\")",
        &[first.path(), second.path()],
        &["--eval-all", "-i"],
    )?;
    assert_eq!(
        (
            stdout.as_str(),
            stderr.trim_end(),
            code,
            std::fs::read_to_string(first.path())?.as_str(),
            std::fs::read_to_string(second.path())?.as_str()
        ),
        ("", "Error: x", 1, "b: 2\n", "b: 3\n")
    );
    Ok(())
}

/// `(filter, stdout without --eval-all, stdout with it)`: still answered here where yq raises `x`,
/// as before #8164 (recorded in `docs/compliance/yq/limitations.md`): a write inside a collect, a
/// stage after the write without `--eval-all` (that route keeps no comments, so its writes are not
/// resolved), and a right side the empty-list rule does not build (`error("x") + .b`).
const STILL_ANSWERS: &[(&str, &str, &str)] = &[
    (
        "[select(.z) | .b line_comment = error(\"x\")]",
        "[]\n[]\n",
        "[]\n",
    ),
    (
        "select(.z) | .b line_comment = error(\"x\") | 1",
        "1\n1\n",
        "Error: x",
    ),
    ("select(.z) | .b line_comment = error(\"x\") + .b", "", ""),
];

#[test]
fn the_shapes_8164_leaves_answer_as_before_8164() -> Result<()> {
    for (filter, each, together) in STILL_ANSWERS {
        for (args, expected) in [(&[][..], each), (&["--eval-all"][..], together)] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO_BS, args)?;
            let got = if code == 0 {
                (stdout.as_str(), stderr.as_str(), code)
            } else {
                ("", stderr.trim_end(), code)
            };
            let want = match expected.strip_prefix("Error: ") {
                Some(_) => ("", *expected, 1),
                None => (*expected, "", 0),
            };
            assert_eq!(got, want, "{filter} {args:?}");
        }
    }
    Ok(())
}

/// A pipe with a metadata write and a parenthesised stage before a `key`, which the #8169 review
/// found aborting with a stack overflow in an earlier version of this change: it answers nothing,
/// as yq and main do, and `-i` empties the file as they do.
#[test]
fn a_metadata_write_before_a_parenthesised_stage_and_key_answers_nothing_8164() -> Result<()> {
    let filter = "1 | map(.) | (.) | .c style = \"\" | key";
    for args in [&[][..], &["--eval-all"][..]] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "b: 2\n", args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "", 0),
            "{args:?}"
        );
    }
    let first = file("b: 2\n")?;
    let (stdout, stderr, code) = run_yq_files(filter, &[first.path()], &["-i"])?;
    assert_eq!(
        (
            stdout.as_str(),
            stderr.as_str(),
            code,
            std::fs::read_to_string(first.path())?.as_str()
        ),
        ("", "", 0, "")
    );
    Ok(())
}

/// Thirty metadata writes over an empty list, each with a right side that answers: each is asked
/// once (an earlier version of this change asked each one again per later write, 2^n), and an
/// `error` in a write after them is still raised, as yq raises it.
#[test]
fn a_chain_of_metadata_writes_over_an_empty_list_is_asked_once_each_8164() -> Result<()> {
    let chain: String = (0..30)
        .map(|_| " | .b line_comment = (1 // error(\"x\"))")
        .collect();
    for (head, args) in [
        (".z[]", &["--eval-all"][..]),
        ("select(false)", &["--eval-all"][..]),
        ("select(false)", &[][..]),
    ] {
        let answers = format!("{head}{chain}");
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(&answers, TWO_BS, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "", 0),
            "{head} {args:?}"
        );
        let raises = format!("{answers} | .d line_comment = error(\"x\")");
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(&raises, TWO_BS, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: x", 1),
            "{head} {args:?}"
        );
    }
    Ok(())
}
