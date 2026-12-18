//! #9048: the right side of a write and `eval-all` report the earliest pipe stage's error, as a
//! read pipe does (#8294). Every message here is `yq v4.53.3`'s.

use anyhow::Result;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const MULTIPLY: &str = "Error: cannot multiply !!map with !!int";

#[test]
fn a_pipe_on_the_right_of_a_write_reports_the_earlier_stages_error() -> Result<()> {
    for filter in [
        ".b = (.a[] | . * 2 | error(\"late\"))",
        ".a |= (.[] | . * 2 | error(\"late\"))",
        ".b += (.a[] | . * 2 | error(\"late\"))",
        ".b = [.a[] | . * 2 | error(\"late\")]",
        ".a |= map(. * 2 | error(\"late\"))",
        "{\"b\": (.a[] | . * 2 | error(\"late\"))}",
        ".b = (.a[] | . * 2 | error(\"late\")) // 1",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: [1, {}]\n", &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", MULTIPLY, 1),
            "{filter}"
        );
    }
    let (_, stderr, code) = run_yq_stdin_with_stderr(
        ".b = (.a[] | select(. != 1 or error(\"first\")) | . * 2)",
        "a: [1, {}]\n",
        &[],
    )?;
    assert_eq!((stderr.trim_end(), code), ("Error: first", 1));
    Ok(())
}

/// A union's branches are all asked before the next stage starts.
#[test]
fn a_pipe_that_starts_with_a_union_reports_the_earlier_stages_error() -> Result<()> {
    for filter in [
        "(.a, .c) | . * 2 | error(\"late\")",
        ".b = ((.a, .c) | . * 2 | error(\"late\"))",
        ".b = [(.a, .c) | . * 2 | error(\"late\")]",
    ] {
        let (_, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\nc: {}\n", &[])?;
        assert_eq!((stderr.trim_end(), code), (MULTIPLY, 1), "{filter}");
    }
    Ok(())
}

/// Under `eval-all` a stage runs over every document before the next one starts.
#[test]
fn eval_all_reports_the_earlier_stages_error_of_any_document() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("two.yaml");
    std::fs::write(&path, "a: [1]\n---\na: [{}]\n")?;
    let (_, stderr, code) =
        run_yq_files(".a[] | . * 2 | error(\"late\")", &[path.as_path()], &["ea"])?;
    assert_eq!((stderr.trim_end(), code), (MULTIPLY, 1));
    Ok(())
}
