//! #9029: `tostring` of a mapping or sequence is indented by the run's `-I`, as yq's is: `0` is four
//! spaces, `1` and anything past 9 are two. `to_yaml` takes its own argument and `@yaml` none, so
//! neither reads the flag.
//!
//! Every expectation was captured from pinned yq v4.53.3 (`-o=json`).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: {k: [b, c]}\nd:\n  k:\n    - x\n    - y: 1\n";

/// (indent flag, filter, stdout); an empty flag is the default.
const ROWS: &[(&str, &str, &str)] = &[
    (
        "",
        r#"{"k":["a"],"m":{"n":[{"o":1,"p":2}]}} | tostring"#,
        r#""k:\n  - a\nm:\n  n:\n    - o: 1\n      p: 2""#,
    ),
    ("", ".d | tostring", r#""k:\n  - x\n  - y: 1""#),
    ("", r#""x\(.d)""#, r#""xk:\n  - x\n  - y: 1""#),
    ("", ".d | to_string", r#""k:\n  - x\n  - y: 1""#),
    ("", ".a | tostring", r#""{k: [b, c]}""#),
    ("", ".d | keys | tostring", r#""- k""#),
    ("", ".d | @yaml", r#""k:\n  - x\n  - y: 1\n""#),
    ("", ".d | to_yaml", r#""k:\n  - x\n  - y: 1\n""#),
    ("", r#"[["a\nb"]] | tostring"#, r#""- - |-\n    a\n    b""#),
    (
        "-I=0",
        r#"{"k":["a"],"m":{"n":[{"o":1,"p":2}]}} | tostring"#,
        r#""k:\n    - a\nm:\n    n:\n        - o: 1\n          p: 2""#,
    ),
    ("-I=0", ".d | tostring", r#""k:\n    - x\n    - y: 1""#),
    ("-I=0", r#""x\(.d)""#, r#""xk:\n    - x\n    - y: 1""#),
    ("-I=0", ".d | to_string", r#""k:\n    - x\n    - y: 1""#),
    ("-I=0", ".a | tostring", r#""{k: [b, c]}""#),
    ("-I=0", ".d | keys | tostring", r#""- k""#),
    ("-I=0", ".d | @yaml", r#""k:\n  - x\n  - y: 1\n""#),
    ("-I=0", ".d | to_yaml", r#""k:\n  - x\n  - y: 1\n""#),
    (
        "-I=0",
        r#"[["a\nb"]] | tostring"#,
        r#""- - |-\n    a\n    b""#,
    ),
    (
        "-I=1",
        r#"{"k":["a"],"m":{"n":[{"o":1,"p":2}]}} | tostring"#,
        r#""k:\n  - a\nm:\n  n:\n    - o: 1\n      p: 2""#,
    ),
    ("-I=1", ".d | tostring", r#""k:\n  - x\n  - y: 1""#),
    ("-I=1", r#""x\(.d)""#, r#""xk:\n  - x\n  - y: 1""#),
    ("-I=1", ".d | to_string", r#""k:\n  - x\n  - y: 1""#),
    ("-I=1", ".a | tostring", r#""{k: [b, c]}""#),
    ("-I=1", ".d | keys | tostring", r#""- k""#),
    ("-I=1", ".d | @yaml", r#""k:\n  - x\n  - y: 1\n""#),
    ("-I=1", ".d | to_yaml", r#""k:\n  - x\n  - y: 1\n""#),
    (
        "-I=1",
        r#"[["a\nb"]] | tostring"#,
        r#""- - |-\n    a\n    b""#,
    ),
    (
        "-I=4",
        r#"{"k":["a"],"m":{"n":[{"o":1,"p":2}]}} | tostring"#,
        r#""k:\n    - a\nm:\n    n:\n        - o: 1\n          p: 2""#,
    ),
    ("-I=4", ".d | tostring", r#""k:\n    - x\n    - y: 1""#),
    ("-I=4", r#""x\(.d)""#, r#""xk:\n    - x\n    - y: 1""#),
    ("-I=4", ".d | to_string", r#""k:\n    - x\n    - y: 1""#),
    ("-I=4", ".a | tostring", r#""{k: [b, c]}""#),
    ("-I=4", ".d | keys | tostring", r#""- k""#),
    ("-I=4", ".d | @yaml", r#""k:\n  - x\n  - y: 1\n""#),
    ("-I=4", ".d | to_yaml", r#""k:\n  - x\n  - y: 1\n""#),
    (
        "-I=4",
        r#"[["a\nb"]] | tostring"#,
        r#""- - |-\n    a\n    b""#,
    ),
    (
        "-I=9",
        r#"{"k":["a"],"m":{"n":[{"o":1,"p":2}]}} | tostring"#,
        r#""k:\n         - a\nm:\n         n:\n                  - o: 1\n                    p: 2""#,
    ),
    (
        "-I=9",
        ".d | tostring",
        r#""k:\n         - x\n         - y: 1""#,
    ),
    (
        "-I=9",
        r#""x\(.d)""#,
        r#""xk:\n         - x\n         - y: 1""#,
    ),
    (
        "-I=9",
        ".d | to_string",
        r#""k:\n         - x\n         - y: 1""#,
    ),
    ("-I=9", ".a | tostring", r#""{k: [b, c]}""#),
    ("-I=9", ".d | keys | tostring", r#""- k""#),
    ("-I=9", ".d | @yaml", r#""k:\n  - x\n  - y: 1\n""#),
    ("-I=9", ".d | to_yaml", r#""k:\n  - x\n  - y: 1\n""#),
    (
        "-I=9",
        r#"[["a\nb"]] | tostring"#,
        r#""- - |-\n    a\n    b""#,
    ),
    (
        "-I=10",
        r#"{"k":["a"],"m":{"n":[{"o":1,"p":2}]}} | tostring"#,
        r#""k:\n  - a\nm:\n  n:\n    - o: 1\n      p: 2""#,
    ),
    ("-I=10", ".d | tostring", r#""k:\n  - x\n  - y: 1""#),
    ("-I=10", r#""x\(.d)""#, r#""xk:\n  - x\n  - y: 1""#),
    ("-I=10", ".d | to_string", r#""k:\n  - x\n  - y: 1""#),
    ("-I=10", ".a | tostring", r#""{k: [b, c]}""#),
    ("-I=10", ".d | keys | tostring", r#""- k""#),
    ("-I=10", ".d | @yaml", r#""k:\n  - x\n  - y: 1\n""#),
    ("-I=10", ".d | to_yaml", r#""k:\n  - x\n  - y: 1\n""#),
    (
        "-I=10",
        r#"[["a\nb"]] | tostring"#,
        r#""- - |-\n    a\n    b""#,
    ),
];

#[test]
fn tostring_of_a_collection_is_indented_by_the_runs_indent_9029() -> Result<()> {
    for (indent, filter, out) in ROWS {
        let mut args = vec!["-o=json"];
        args.extend((!indent.is_empty()).then_some(*indent));
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &args)?;
        assert_eq!(
            (stdout.trim_end_matches('\n'), stderr.as_str(), code),
            (*out, "", 0),
            "{indent} {filter}"
        );
    }
    Ok(())
}

/// `--debug-node-info` prints nodes four spaces deep, but the text `tostring` made of one keeps the
/// run's own `-I`.
#[test]
fn tostring_under_debug_node_info_keeps_the_runs_indent_9029() -> Result<()> {
    for (indent, value) in [(None, "k:\n      - x"), (Some("-I4"), "k:\n        - x")] {
        let mut args = vec!["--debug-node-info"];
        args.extend(indent);
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(".a | tostring", "a:\n  k:\n    - x\n", &args)?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{indent:?}");
        assert!(
            stdout.contains(&format!("value: |-\n    {value}\n")),
            "{indent:?}: {stdout:?}"
        );
    }
    Ok(())
}
