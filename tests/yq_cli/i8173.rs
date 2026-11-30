//! #8173: a pipe that reads `key`, `parent` or `path` over a value with no document node is handed
//! to the owned evaluator, and that hand-off sent a pipe with a stage that re-emits over an empty
//! list (a literal, `[]`, `[.]`, an object) back to the route that asked for it, which handed it
//! over again with a fresh copy, without end: `1 | map(.) | (. | .) | .c style = "" | 1 | key`
//! over `b: 2` overflowed the stack after using a lot of memory. The hand-off now declines that
//! re-emit, and the route that asked answers it.
//! Every row is captured from yq v4.53.3 (stdout, exit code, and the file `-i` leaves).
//! Each row runs in a child process, so a regression aborts that child, not the test runner.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

/// `(filter, input, stdout)`: exit 0 in yq, and `-i` leaves `stdout` as the file.
const ANSWERS: &[(&str, &str, &str)] = &[
    // The issue's row.
    (
        "1 | map(.) | (. | .) | .c style = \"\" | 1 | key",
        "b: 2\n",
        "",
    ),
    (
        "1 | map(.) | (. | .) | .c style = \"\" | 1 | key",
        "a: [x]\n",
        "",
    ),
    (
        "1 | map(.) | (. | .) | .c style = \"\" | [] | (key)",
        "b: 2\nc: 3\n",
        "",
    ),
    (
        "1 | (map(.) | .) | (.c style = \"\") | 1 | parent",
        "b: 2\n",
        "",
    ),
    (
        "{} | map(. + 1) | (.c style = \"\") | [] | parent | path",
        "- 1\n- 2\n",
        "",
    ),
    (
        "{} | (map(.) | .) | . style = \"double\" | \"s\" | key",
        "{}\n",
        "",
    ),
    (
        "1 | (map(.) | .) | (select(true) | .) | .c anchor = \"q\" | [.] | (key)",
        "b: 2\n",
        "",
    ),
    (
        "(1) | (map(.) | .) | .b style = \"flow\" | 1 | key | path",
        "b: 2\n",
        "",
    ),
    // The re-emitted value's own path.
    (
        "[.b] | (1 | .) | (map(.) | .) | .c anchor = \"q\" | {\"k\": 1} | path",
        "b: 2\n",
        "[]\n",
    ),
    (
        "{} | (select(true) | .) | map(.) | .c line_comment |= \"y\" | \"s\" | (path)",
        "c: {d: 1}\n",
        "[]\n",
    ),
    (
        "\"x\" | (map(.) | .) | (.c style = \"\") | \"s\" | path | length",
        "b: 2\n",
        "0\n",
    ),
    // The tail nested in parentheses.
    (
        "(1) | (map(.) | (.c style = \"\") | (. | .) | (1) | path)",
        "{}\n",
        "[]\n",
    ),
    (
        "null | (1 | .) | ((map(.) | .) | .b style = \"flow\" | (1 | .) | (key))",
        "b: 2\n",
        "",
    ),
];

fn in_place(filter: &str, input: &str) -> Result<(String, i32)> {
    let mut file = NamedTempFile::new()?;
    write!(file, "{input}")?;
    let (_stdout, _stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
    Ok((std::fs::read_to_string(file.path())?, code))
}

#[test]
fn a_cursorless_path_context_pipe_with_a_re_emitting_stage_answers_8173() -> Result<()> {
    for (filter, input, expected) in ANSWERS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter} over {input:?}"
        );
        assert_eq!(
            in_place(filter, input)?,
            ((*expected).to_string(), 0),
            "-i {filter} over {input:?}"
        );
    }
    Ok(())
}

/// A stage before the re-emit that fails still raises, and `-i` leaves the file (yq: `cannot
/// index array with 'c'`, exit 1).
#[test]
fn a_failing_stage_before_the_re_emit_still_raises_8173() -> Result<()> {
    let filter = "{} | (map(.) | .) | to_entries | .c anchor = \"q\" | map(. + 1) | null | (path)";
    for input in ["b: 2\n", "- c: 1\n"] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{input:?}");
        assert!(stderr.starts_with("Error: "), "{input:?}: {stderr}");
        assert!(!stderr.contains("overflowed"), "{input:?}: {stderr}");
        assert_eq!(
            in_place(filter, input)?,
            (input.to_string(), 1),
            "-i over {input:?}"
        );
    }
    Ok(())
}
