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

/// (filter, stdout): what yq answers where the flat spelling of the same pipe does not.
#[rustfmt::skip]
const NESTED_ROWS: &[(&str, &str)] = &[
    ("(.[10] | [.]) | path", "[10]\n"),
    ("(.[10].a | [.]) | path", "[10,\"a\"]\n"),
    (".k | [(.zz | [.]) | key]", "[]\n"),
    (".k | select((.zz | [.]) | key)", ""),
    (".k | (((.zz[] | [.]) | key) // \"n\")", "\"n\"\n"),
];

#[test]
fn a_parenthesised_pipe_keeps_its_own_key_and_path_9349() -> Result<()> {
    let input = "10: {a: 1}\nk: a\nx: {a: s}\n";
    for (filter, expected) in NESTED_ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

/// Below the root the pipe runs as written: the flat one would answer `parent` with the enclosing
/// list, and `.a` would raise on it.
#[test]
fn nothing_is_raised_for_the_position_of_an_empty_nested_pipe_9349() -> Result<()> {
    let input = "l: [1, {a: 1}]\n";
    for (filter, expected) in [
        (".l[1] | [(.zz[] | [.]) | parent | .a]", "[]\n"),
        (".l[1] | select((.zz[] | [.]) | parent | .a)", ""),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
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
