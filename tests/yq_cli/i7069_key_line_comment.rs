//! #7069: `(PATH | key) line_comment = "x"` over a mapping or sequence written on the lines below
//! its key. Every expected output was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const SET: &str = r#"(.a | key) line_comment = "single""#;

#[rustfmt::skip]
const CASES: &[(&str, &str, &str)] = &[
    (SET, "a:\n  b: thing\n", "a: # single\n  b: thing\n"),
    (SET, "a:\n- x\nc: 1\n", "a: # single\n  - x\nc: 1\n"),
    (SET, "a: # old\n  b: thing\n", "a: # single\n  b: thing\n"),
    (SET, "a:\n  # head\n  b: thing\n", "a: # single\n  # head\n  b: thing\n"),
    (SET, "a:\n  b: thing # v\nc: 1\n", "a: # single\n  b: thing # v\nc: 1\n"),
    (SET, "z: 1\na:\n  b:\n    c: 1\n", "z: 1\na: # single\n  b:\n    c: 1\n"),
    (SET, "a: # old\n", "a: # single\n"),
    (r#"(.a | key) comments = "x""#, "a: # old\n", "# x\na: # x\n# x\n"),
    (r#"(.o.a | key) line_comment = "single""#, "o:\n  a:\n    b: thing\n", "o:\n  a: # single\n    b: thing\n"),
    (r#"(.[0].a | key) line_comment = "single""#, "- a:\n    b: thing\n", "- a: # single\n    b: thing\n"),
    (r#"(.a | key) line_comment |= ."#, "a:\n  b: thing\n", "a: # a\n  b: thing\n"),
    (r#".a = {"b": 1} | (.a | key) line_comment = "s""#, "z: 1\n", "z: 1\na: # s\n  b: 1\n"),
    (
        r#"((.a | key), (.c | key)) line_comment = "s""#,
        "a:\n  b: thing\nc:\n  d: 1\n",
        "a: # s\n  b: thing\nc: # s\n  d: 1\n",
    ),
];

#[test]
fn a_key_line_comment_is_written_over_a_block_collection_7069() -> Result<()> {
    for &(filter, doc, want) in CASES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (want, 0),
            "{filter} over {doc:?}: {stderr}"
        );
    }
    Ok(())
}

/// Shapes where yq drops the text, holds it for a later line, or writes YAML it cannot read back.
#[test]
fn a_key_line_comment_stays_refused_elsewhere_7069() -> Result<()> {
    for (filter, doc) in [
        (SET, "a: {b: thing}\n"),
        (SET, "a: [1, 2]\n"),
        (SET, "a: {}\n"),
        (SET, "a: []\n"),
        (SET, "a: &x\n  b: thing\n"),
        (SET, "a: !foo\n  b: thing\n"),
        (SET, "x: &x\n  b: 1\na: *x\n"),
        (
            r#"(.a | key) line_comment = "one\rtwo""#,
            "a:\n  b: thing\n",
        ),
        (
            r#"(.a | key) line_comment = "one\ntwo""#,
            "a:\n  b: thing\n",
        ),
        (r#"(.a | key) comments = "s""#, "a:\n  b: thing\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter} over {doc:?}");
        assert!(
            stderr.contains("not yet supported"),
            "{filter} over {doc:?}: {stderr}"
        );
    }
    Ok(())
}
