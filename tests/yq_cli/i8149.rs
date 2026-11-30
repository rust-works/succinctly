//! #8149: under `--eval-all` yq evaluates an assignment's right side only for a document whose left
//! side names a target, so a right side that raises is not raised when no document has one. An
//! assignment whose left side selects nothing used to raise that error here (`select(.b == 9).r =
//! error("x")` over `b: 2` / `---` / `b: 3`), as did one whose right side reads path context
//! (`.zz[] = (.b | key | error(.))`). Every row is captured from yq v4.53.3. The inputs carry no
//! comment or flow style, which `--eval-all` drops here (#4380).

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const TWO_BS: &str = "b: 2\n---\nb: 3\n";

/// `(input, filter, output)`: no document has a target, so yq exits 0 with every document as the
/// left side leaves it (`.zz[]` creates `zz: []`).
const WRITES: &[(&str, &str, &str)] = &[
    // A left side that selects nothing.
    (TWO_BS, "select(.b == 9).r = error(\"x\")", TWO_BS),
    (
        "5\n---\n6\n",
        "select(.b == 9).r = error(\"x\")",
        "5\n---\n6\n",
    ),
    (TWO_BS, "select(.b == 9).r += error(\"x\")", TWO_BS),
    (TWO_BS, "(.. | select(. == 9)) = error(\"x\")", TWO_BS),
    (
        "- 1\n- 2\n---\n{}\n",
        "(.[] | select(. == 9)) = error(\"x\")",
        "- 1\n- 2\n---\n{}\n",
    ),
    (
        "a: []\n---\na: {}\n",
        "select(.b == 2).r = error(\"x\")",
        "a: []\n---\na: {}\n",
    ),
    (TWO_BS, "select(.b == 9).r = (.b | key | error(.))", TWO_BS),
    // A later stage runs on the documents.
    (
        TWO_BS,
        "select(.b == 9).r = error(\"x\") | .q = 1",
        "b: 2\nq: 1\n---\nb: 3\nq: 1\n",
    ),
    // A right side that reads path context, over an empty iteration and over scalars.
    (
        TWO_BS,
        ".zz[] = (.b | key | error(.))",
        "b: 2\nzz: []\n---\nb: 3\nzz: []\n",
    ),
    (
        TWO_BS,
        ".zz[] *= (.b | key | error(.))",
        "b: 2\nzz: []\n---\nb: 3\nzz: []\n",
    ),
    (
        "5\n---\n6\n",
        ".r = ([.] | error(.[-1]) | key)",
        "5\n---\n6\n",
    ),
    // A left side that creates a key and then selects nothing still creates it.
    (
        TWO_BS,
        "(.c | select(.)) = (.b | key | error(.))",
        "b: 2\nc: null\n---\nb: 3\nc: null\n",
    ),
    (
        TWO_BS,
        "(.c | select(.)) += ([.] | error(.[-1]) | key)",
        "b: 2\nc: null\n---\nb: 3\nc: null\n",
    ),
    // A key rename without a target.
    (TWO_BS, "(select(.b == 9).r | key) = error(\"x\")", TWO_BS),
    (
        "a: 1\n---\nb: 2\n",
        "(select(.z) | .b | key) = error(\"x\")",
        "a: 1\n---\nb: 2\n",
    ),
];

#[test]
fn an_eval_all_assignment_without_a_target_keeps_the_documents_8149() -> Result<()> {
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

/// `(input, filter, message)`: a document with a target still raises the list's error, and a
/// metadata write raises it whatever the targets (#8148, #8160), as in yq.
const RAISES: &[(&str, &str, &str)] = &[
    (TWO_BS, "select(.b == 2).r = error(\"x\")", "x"),
    (TWO_BS, ".nope? = error(\"x\")", "x"),
    (TWO_BS, "select(.b == 9).r line_comment = error(\"x\")", "x"),
    (TWO_BS, ".zz[] line_comment = error(\"x\")", "x"),
    ("5\n---\n6\n", "select(.b == 9).r style = error(\"x\")", "x"),
    // A left side that answers a node without a path has a target in yq, which raises, as main
    // did.
    (TWO_BS, "(.a | parent) = error(\"x\")", "x"),
    (TWO_BS, "(.a | parent | .z) = error(\"x\")", "x"),
    (TWO_BS, "(.a | parents) = error(\"x\")", "x"),
    (TWO_BS, "(.a | parent(1)) = error(\"x\")", "x"),
    (TWO_BS, "(.b | tag) = error(\"x\")", "x"),
    (TWO_BS, "(.b | style) += error(\"x\")", "x"),
    (TWO_BS, "(.b | line) = error(\"x\")", "x"),
    (TWO_BS, "(.b | anchor) = error(\"x\")", "x"),
    (TWO_BS, "(.b | alias) = error(\"x\")", "x"),
    (TWO_BS, "(.b | to_string) = error(\"x\")", "x"),
    (TWO_BS, "(.b | key | parent) = error(\"x\")", "x"),
    (TWO_BS, "(splitDoc) = error(\"x\")", "x"),
    (
        "zz: [1]\n---\nzz: [2]\n",
        "(.zz[] | parent) = error(\"x\")",
        "x",
    ),
    // A right side that reads path context, over documents with a target: the list's error.
    (TWO_BS, ".r = (.b | key | error(.))", "b"),
    (TWO_BS, ".r += (.b | key | error(.))", "b"),
    (TWO_BS, "select(.b == 3).r = (.b | key | error(.))", "b"),
    // One document has a target and the other's left side selects nothing; the right side reads
    // path context, which the second document's write evaluates itself and raises.
    (
        "a:\n  - 1\nb: 2\n---\nb: 3\n",
        "(.a[] | select(. == 1)) = (.b | key | error(.))",
        "b",
    ),
    // A left side that answers a node without a path, whose right side selects nothing for one
    // document: that document's own run answers, and the other's raises the list's error.
    (TWO_BS, "(.b | tag) = (.b | select(. == 3) | error(.))", "3"),
    (TWO_BS, "(.b | tag) = (.b | select(. == 2) | error(.))", "2"),
    (
        TWO_BS,
        "(.b | to_string) += (.b | select(. == 3) | error(.))",
        "3",
    ),
];

#[test]
fn an_eval_all_assignment_with_a_target_still_raises_8149() -> Result<()> {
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

/// `(filter, first file, second file, first file after, exit code)` under `--eval-all -i`: yq
/// writes every document to the first file and leaves the second, and an error writes no file.
const IN_PLACE: &[(&str, &str, &str, &str, i32)] = &[
    (
        "select(.b == 9).r = error(\"x\")",
        "b: 2\n",
        "b: 3\n",
        "b: 2\n---\nb: 3\n",
        0,
    ),
    (
        ".zz[] = (.b | key | error(.))",
        "b: 2\n",
        "b: 3\n",
        "b: 2\nzz: []\n---\nb: 3\nzz: []\n",
        0,
    ),
    (
        "(select(.z) | .b | key) = error(\"x\")",
        "a: 1\n",
        "b: 2\n",
        "a: 1\n---\nb: 2\n",
        0,
    ),
    (
        "select(.b == 2).r = error(\"x\")",
        "b: 2\n",
        "b: 3\n",
        "b: 2\n",
        1,
    ),
    (
        "(.b | tag) = error(\"x\")",
        "b: 2 # c\n",
        "b: 3\n",
        "b: 2 # c\n",
        1,
    ),
    (
        "(.a | parent) = error(\"x\")",
        "b: 2 # c\n",
        "b: 3\n",
        "b: 2 # c\n",
        1,
    ),
    (
        ".r = (.b | key | error(.))",
        "b: 2\n",
        "b: 3\n",
        "b: 2\n",
        1,
    ),
    (
        "(.a[] | select(. == 1)) = (.b | key | error(.))",
        "a:\n  - 1\nb: 2\n",
        "b: 3\n",
        "a:\n  - 1\nb: 2\n",
        1,
    ),
    (
        "(.b | tag) = (.b | select(. == 3) | error(.))",
        "b: 2\n",
        "b: 3\n",
        "b: 2\n",
        1,
    ),
];

#[test]
fn an_in_place_eval_all_assignment_without_a_target_writes_the_documents_8149() -> Result<()> {
    for (filter, first_text, second_text, after, exit) in IN_PLACE {
        let mut first = NamedTempFile::new()?;
        write!(first, "{first_text}")?;
        let mut second = NamedTempFile::new()?;
        write!(second, "{second_text}")?;
        let (stdout, _stderr, code) = run_yq_files(
            filter,
            &[first.path(), second.path()],
            &["--eval-all", "-i"],
        )?;
        assert_eq!((stdout.as_str(), code), ("", *exit), "{filter}");
        assert_eq!(std::fs::read_to_string(first.path())?, *after, "{filter}");
        assert_eq!(
            std::fs::read_to_string(second.path())?,
            *second_text,
            "{filter}"
        );
    }
    Ok(())
}

/// Where succinctly differs from yq v4.53.3: a left side that iterates an absent key and then
/// selects nothing, under a right side that reads path context, raises the right side's error here.
/// yq exits 0 and prints `b: 2` / `zz: []` / `---` / `b: 3` / `zz: []`, as it does for `.zz[]`
/// alone (a row of `WRITES`).
#[test]
fn an_eval_all_iterating_left_side_that_selects_nothing_still_raises_here_8149() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(.zz[] | select(. == 1)) = (.b | key | error(.))",
        TWO_BS,
        &["--eval-all"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: b", 1)
    );
    Ok(())
}
