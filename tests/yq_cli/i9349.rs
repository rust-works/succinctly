//! #9349: `path` or `key` after a parenthesised pipe whose `select` let nothing through lost the
//! run yq makes of the later stages over the empty list, so `(.x.* | select(. == "zz") |
//! error("e")) | path` printed nothing and succeeded. Every expected output was captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: {a: s, b: \"q\", c: t}\n";

/// (filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("(.x.* | select(. == \"zz\") | [.]) | path", "[]\n"),
    ("(.x.* | select(. == \"zz\") | 1) | path", "[]\n"),
    ("(.x.* | select(. == \"zz\") | 1) | . | path", "[]\n"),
    ("(.x[] | select(. == \"zz\") | [.]) | path", "[]\n"),
    ("((.x.* | select(. == \"zz\")) | [.]) | path", "[]\n"),
    ("(.x.* | select(. == \"zz\") | [path]) | path", "[]\n"),
    ("[(.x.* | select(. == \"zz\") | [.]) | path]", "[[]]\n"),
    ("(.x.* | select(. == \"zz\") | [.]) | key", ""),
    ("(.x.* | select(. == \"s\") | [.]) | path", "[\"x\",\"a\"]\n"),
    ("(.x.* | select(. == \"s\")) | path", "[\"x\",\"a\"]\n"),
];

#[test]
fn path_after_a_parenthesised_empty_select_runs_the_later_stages_9349() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

#[test]
fn an_error_behind_a_parenthesised_empty_select_is_raised_under_path_9349() -> Result<()> {
    for filter in [
        "(.x.* | select(. == \"zz\") | error(\"e\")) | path",
        "(.x.* | select(. == \"zz\") | error(\"e\")) | key",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains("Error: e"), "{filter}: {stderr}");
    }
    Ok(())
}
