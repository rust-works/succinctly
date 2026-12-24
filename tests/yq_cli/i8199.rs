//! #8199: under `--eval-all` an assignment whose left side selects nothing reads no right side in
//! yq. A `select` after an iteration over a missing key, under a right side that reads path context,
//! still raised here after #8149: `(.zz[] | select(. == 1)) = (.b | key | error(.))` over `b: 2` /
//! `---` / `b: 3` raised `b`, where yq prints both documents with `zz: []`. Every row is captured
//! from yq v4.53.3. The inputs carry no comment or flow style, which `--eval-all` drops here (#4380).

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

const TWO_BS: &str = "b: 2\n---\nb: 3\n";
const ZZ_EMPTY: &str = "b: 2\nzz: []\n---\nb: 3\nzz: []\n";
const ZZ_MIXED: &str = "zz:\n  - 1\nb: 2\n---\nb: 3\n";
const RAISES_B: &str = "(.zz[] | select(. == 1)) = (.b | key | error(.))";

/// `(input, filter, output)` under `--eval-all`: no document has a target, so yq prints each as its
/// left side leaves it.
const WRITES: &[(&str, &str, &str)] = &[
    (TWO_BS, RAISES_B, ZZ_EMPTY),
    (
        TWO_BS,
        "(.zz[] | select(true)) = (.b | key | error(.))",
        ZZ_EMPTY,
    ),
    (
        TWO_BS,
        "(.zz[] | select(. == 1)) += (.b | key | error(.))",
        ZZ_EMPTY,
    ),
    (
        TWO_BS,
        "(.zz | .[] | select(. == 1)) = (.b | key | error(.))",
        ZZ_EMPTY,
    ),
    ("b: 2\n", RAISES_B, "b: 2\nzz: []\n"),
];

#[test]
fn an_eval_all_assignment_whose_left_side_selects_nothing_keeps_the_documents_8199() -> Result<()> {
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

/// A document with a target still raises the list's error, as in yq.
#[test]
fn an_eval_all_assignment_with_a_target_still_raises_8199() -> Result<()> {
    for input in [ZZ_MIXED, "b: 2\n---\nzz:\n  a: 1\n"] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(RAISES_B, input, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", "Error: b", 1),
            "{input:?}"
        );
    }
    Ok(())
}

/// Under `--eval-all -i` the documents are written as yq writes them: over one file, and over two,
/// where every document goes to the first file and the second is left.
#[test]
fn an_in_place_eval_all_assignment_whose_left_side_selects_nothing_writes_the_documents_8199(
) -> Result<()> {
    let mut file = NamedTempFile::new()?;
    writeln!(file, "b: 2")?;
    let (stdout, _stderr, code) = run_yq_files(RAISES_B, &[file.path()], &["--eval-all", "-i"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(file.path())?, "b: 2\nzz: []\n");

    let mut first = NamedTempFile::new()?;
    writeln!(first, "b: 2")?;
    let mut second = NamedTempFile::new()?;
    writeln!(second, "b: 3")?;
    let (stdout, _stderr, code) = run_yq_files(
        RAISES_B,
        &[first.path(), second.path()],
        &["--eval-all", "-i"],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(first.path())?, ZZ_EMPTY);
    assert_eq!(std::fs::read_to_string(second.path())?, "b: 3\n");
    Ok(())
}

/// `(input, filter, args, message)`: where succinctly still differs from yq v4.53.3 and raises as
/// before #8199, recorded in `docs/compliance/yq/limitations.md`.
/// - Without `--eval-all` the skip is not taken: a later document's right side can answer here
///   where yq raises (`aborted` for `zz: {a: 1}`), so yq prints `zz: []` for these and succinctly
///   raises.
/// - Inside a collect, yq under `--eval-all` creates nothing (`b: 2`).
/// - A `select` that reads a node's metadata or position keeps the old route.
const STILL_RAISES: &[(&str, &str, &[&str], &str)] = &[
    (TWO_BS, RAISES_B, &[], "b"),
    ("b: 2\n---\nzz:\n  a: 1\n", RAISES_B, &[], "b"),
    (
        "b: 2\n",
        "[(.zz[] | select(. == 1)) = (.b | key | error(.))] | .[0]",
        &["--eval-all"],
        "b",
    ),
    (
        TWO_BS,
        "(.zz[] | select(tag == \"!!int\")) = (.b | key | error(.))",
        &["--eval-all"],
        "b",
    ),
];

#[test]
fn what_still_raises_here_8199() -> Result<()> {
    for (input, filter, args, message) in STILL_RAISES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter} {input:?} {args:?}"
        );
    }
    // And `-i` without `--eval-all` leaves the file, as before.
    let mut file = NamedTempFile::new()?;
    writeln!(file, "b: 2")?;
    let (_stdout, stderr, code) = run_yq_files(RAISES_B, &[file.path()], &["-i"])?;
    assert_eq!((stderr.trim_end(), code), ("Error: b", 1));
    assert_eq!(std::fs::read_to_string(file.path())?, "b: 2\n");
    Ok(())
}

const ZZ_NULL: &str = "b: 2\nzz: null\n---\nb: 3\nzz: null\n";

/// `(input, filter, args, output)`: a `..` before a `select` that nothing passes still creates
/// what comes before it.
const DESCENT: &[(&str, &str, &[&str], &str)] = &[
    (TWO_BS, "(.zz | .. | select(. == 1)) = 5", &[], ZZ_NULL),
    (
        TWO_BS,
        "(.zz | .. | select(. == 1)) = 5",
        &["--eval-all"],
        ZZ_NULL,
    ),
    (
        TWO_BS,
        "(.zz | .. | select(. == 1)) = error(\"x\")",
        &["--eval-all"],
        ZZ_NULL,
    ),
    (
        TWO_BS,
        "(.zz | .. | select(. == 1)) += 5",
        &["--eval-all"],
        ZZ_NULL,
    ),
    (TWO_BS, "(.zz | ... | select(. == 1)) |= 5", &[], ZZ_NULL),
    (
        TWO_BS,
        "(.zz.a | .. | select(. == 1)) = 5",
        &[],
        "b: 2\nzz:\n  a: null\n---\nb: 3\nzz:\n  a: null\n",
    ),
    // Under a scalar nothing is created.
    (
        "zz: 3\n",
        "(.zz.a | .. | select(. == 1)) = 5",
        &[],
        "zz: 3\n",
    ),
    // A document with a target writes it; one without still creates.
    (
        "zz: 1\n---\nb: 3\n",
        "(.zz | .. | select(. == 1)) = 5",
        &[],
        "zz: 5\n---\nb: 3\nzz: null\n",
    ),
];

#[test]
fn a_descent_that_selects_nothing_creates_what_it_walked_8199() -> Result<()> {
    for (input, filter, args, output) in DESCENT {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*output, "", 0),
            "{filter} {input:?} {args:?}"
        );
    }
    Ok(())
}

/// Where the creation is not taken. Inside a collect under `--eval-all` yq creates nothing.
/// Without `--eval-all` a right side that raises still raises, where yq creates `zz`.
#[test]
fn where_a_descent_still_creates_nothing_8199() -> Result<()> {
    let filter = "[(.zz | .. | select(. == 1)) = 5] | .[0]";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO_BS, &["--eval-all"])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("b: 2\n", "", 0));
    let filter = "(.zz | .. | select(. == 1)) = error(\"x\")";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO_BS, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: x", 1)
    );
    Ok(())
}

/// `succinctly jq` keeps jq's rule: the right side of `=` is evaluated first, so its error is raised
/// whatever the left side selects.
#[test]
fn jq_still_raises_the_right_side_8199() -> Result<()> {
    let (stdout, stderr, code) = run_jq_stdin_with_stderr(
        "(.zz[]? | select(. == 1)) = error(\"x\")",
        "{\"b\":2}\n",
        &["-c"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "jq: error (at <stdin>:1): x", 5)
    );
    Ok(())
}

/// A `<<` step is not created: the merge key stays.
#[test]
fn a_descent_below_a_merge_key_keeps_the_merge_8199() -> Result<()> {
    let input = "x: &x {a: 2}\n<<: *x\nb: 1\n";
    let (stdout, _, code) =
        run_yq_stdin_with_stderr("(.\"<<\" | .. | select(. == 99)) = 5", input, &[])?;
    assert_eq!(code, 0);
    assert!(stdout.contains("<<: *x"), "{stdout}");
    Ok(())
}
