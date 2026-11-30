//! #8199: an assignment whose left side selects nothing reads no right side in yq, with or without
//! `--eval-all`, and creates the steps it walked. Two shapes still raised or differed here after
//! #8149: a `select` after an iteration over a missing key, under a right side that reads path
//! context (`(.zz[] | select(. == 1)) = (.b | key | error(.))` raised `b`), and a `..` before the
//! `select` (`(.zz | .. | select(. == 1)) = 5` left out the `zz: null` yq creates, and `= error("x")`
//! raised `x` without `--eval-all`). Every row is captured from yq v4.53.3. The inputs carry no
//! comment or flow style, which `--eval-all` drops here (#4380).

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

const TWO_BS: &str = "b: 2\n---\nb: 3\n";
const ZZ_EMPTY: &str = "b: 2\nzz: []\n---\nb: 3\nzz: []\n";
const ZZ_NULL: &str = "b: 2\nzz: null\n---\nb: 3\nzz: null\n";
const ZZ_MIXED: &str = "zz:\n  - 1\nb: 2\n---\nb: 3\n";
const A_MIXED: &str = "a:\n  - 1\n  - 2\n---\nb: 3\n";

/// `(input, filter, output)`, the same with and without `--eval-all`: no document has a target, so
/// yq prints each as its left side leaves it.
const WRITES: &[(&str, &str, &str)] = &[
    // A `select` after an iteration over a missing key, under a right side that reads path context.
    (
        TWO_BS,
        "(.zz[] | select(. == 1)) = (.b | key | error(.))",
        ZZ_EMPTY,
    ),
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
    (
        "b: 2\n",
        "(.zz[] | select(. == 1)) = (.b | key | error(.))",
        "b: 2\nzz: []\n",
    ),
    // A `..` before the `select`: the key it reads through is created as `null`.
    (TWO_BS, "(.zz | .. | select(. == 1)) = 5", ZZ_NULL),
    (
        TWO_BS,
        "(.zz | .. | select(. == 1)) = error(\"x\")",
        ZZ_NULL,
    ),
    (
        TWO_BS,
        "(.zz | .. | select(. == 1)) += error(\"x\")",
        ZZ_NULL,
    ),
    (
        TWO_BS,
        "(.zz | .. | select(. == 1)) = (.b | key | error(.))",
        ZZ_NULL,
    ),
    (
        TWO_BS,
        "(.zz.y | .. | select(. == 1)) = 5",
        "b: 2\nzz:\n  y: null\n---\nb: 3\nzz:\n  y: null\n",
    ),
    // One document with a target and one without.
    (
        ZZ_MIXED,
        "(.zz | .. | select(. == 1)) = 5",
        "zz:\n  - 5\nb: 2\n---\nb: 3\nzz: null\n",
    ),
    (
        A_MIXED,
        "(.a | .. | select(. == 2)) = 5",
        "a:\n  - 1\n  - 5\n---\nb: 3\na: null\n",
    ),
    (
        A_MIXED,
        "(.a | .. | select(. == 9)) = error(\"x\")",
        "a:\n  - 1\n  - 2\n---\nb: 3\na: null\n",
    ),
];

#[test]
fn an_assignment_whose_left_side_selects_nothing_keeps_the_documents_8199() -> Result<()> {
    for args in [&[][..], &["--eval-all"][..]] {
        for (input, filter, output) in WRITES {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
            assert_eq!(
                (stdout.as_str(), stderr.as_str(), code),
                (*output, "", 0),
                "{filter} {input:?} {args:?}"
            );
        }
    }
    Ok(())
}

/// `(input, filter, message)`, the same with and without `--eval-all`: a document with a target
/// still raises the right side's error, as in yq.
const RAISES: &[(&str, &str, &str)] = &[
    (
        ZZ_MIXED,
        "(.zz[] | select(. == 1)) = (.b | key | error(.))",
        "b",
    ),
    (ZZ_MIXED, "(.zz | .. | select(. == 1)) = error(\"x\")", "x"),
];

#[test]
fn an_assignment_with_a_target_still_raises_8199() -> Result<()> {
    for args in [&[][..], &["--eval-all"][..]] {
        for (input, filter, message) in RAISES {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
            assert_eq!(
                (stdout.as_str(), stderr.trim_end(), code),
                ("", format!("Error: {message}").as_str(), 1),
                "{filter} {input:?} {args:?}"
            );
        }
    }
    Ok(())
}

/// Under `-i` the documents are written as yq writes them: over one file, and under `--eval-all`
/// over two, where every document goes to the first file and the second is left.
#[test]
fn an_in_place_assignment_whose_left_side_selects_nothing_writes_the_documents_8199() -> Result<()>
{
    const ONE_FILE: &[(&str, &str)] = &[
        (
            "(.zz[] | select(. == 1)) = (.b | key | error(.))",
            "b: 2\nzz: []\n",
        ),
        (
            "(.zz | .. | select(. == 1)) = error(\"x\")",
            "b: 2\nzz: null\n",
        ),
    ];
    for (filter, after) in ONE_FILE {
        let mut file = NamedTempFile::new()?;
        writeln!(file, "b: 2")?;
        let (stdout, _stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!((stdout.as_str(), code), ("", 0), "{filter}");
        assert_eq!(std::fs::read_to_string(file.path())?, *after, "{filter}");
    }
    const TWO_FILES: &[(&str, &str)] = &[
        ("(.zz[] | select(. == 1)) = (.b | key | error(.))", ZZ_EMPTY),
        ("(.zz | .. | select(. == 1)) = error(\"x\")", ZZ_NULL),
    ];
    for (filter, after) in TWO_FILES {
        let mut first = NamedTempFile::new()?;
        writeln!(first, "b: 2")?;
        let mut second = NamedTempFile::new()?;
        writeln!(second, "b: 3")?;
        let (stdout, _stderr, code) = run_yq_files(
            filter,
            &[first.path(), second.path()],
            &["--eval-all", "-i"],
        )?;
        assert_eq!((stdout.as_str(), code), ("", 0), "{filter}");
        assert_eq!(std::fs::read_to_string(first.path())?, *after, "{filter}");
        assert_eq!(
            std::fs::read_to_string(second.path())?,
            "b: 3\n",
            "{filter}"
        );
    }
    Ok(())
}

/// Where succinctly still differs from yq v4.53.3, recorded in `docs/compliance/yq/limitations.md`.
#[test]
fn what_still_differs_from_yq_8199() -> Result<()> {
    // A left side that answers a node without a path does not create the key it reads through, so
    // the right side reads no `c`: yq creates `c: null` and raises `null`.
    // `|=` with a `..` before the `select` does not create the key either: yq prints `zz: null`.
    for (filter, output) in [
        ("(.c | tag) = (.c | error(.))", TWO_BS),
        ("(.zz | .. | select(. == 1)) |= error(\"x\")", TWO_BS),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, TWO_BS, &["--eval-all"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (output, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `(filter, first file, second file, message)`: without `--eval-all`, `-i` over several files
/// keeps main's route, as each file is written back on its own even after another file raised,
/// where yq writes no file. These raise as main did and leave both files as main left them (yq
/// raises the last and leaves both; it writes both documents of the first two into the first file).
const SEVERAL_FILES_IN_PLACE: &[(&str, &str, &str, &str)] = &[
    (
        "(.zz[] | select(. == 1)) = (.b | key | error(.))",
        "b: 2\n",
        "b: 3\n",
        "b",
    ),
    (
        "(.zz | .. | select(. == 1)) = error(\"x\")",
        "b: 2\n",
        "b: 3\n",
        "x",
    ),
    (
        "(.zz | .. | select(. == 1) | select(true)) = (.b | parent | error(.))",
        "zz:\n  y: 1\n",
        "b: 2\n",
        "{\"b\":2}",
    ),
];

#[test]
fn several_files_in_place_without_eval_all_are_unchanged_from_main_8199() -> Result<()> {
    for (filter, first_text, second_text, message) in SEVERAL_FILES_IN_PLACE {
        let mut first = NamedTempFile::new()?;
        write!(first, "{first_text}")?;
        let mut second = NamedTempFile::new()?;
        write!(second, "{second_text}")?;
        let (stdout, stderr, code) = run_yq_files(filter, &[first.path(), second.path()], &["-i"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter}"
        );
        assert_eq!(
            std::fs::read_to_string(first.path())?,
            *first_text,
            "{filter}"
        );
        assert_eq!(
            std::fs::read_to_string(second.path())?,
            *second_text,
            "{filter}"
        );
    }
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
