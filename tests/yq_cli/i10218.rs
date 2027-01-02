//! #10218: yq's `capture` keeps each unnamed group under the key `""`, repeats included. Every
//! expected value is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

#[test]
fn test_capture_keys_unnamed_groups_with_the_empty_string_10218() -> Result<()> {
    for (filter, want) in [
        (r#""abc" | capture("(?P<x>a)(b)")"#, r#"{"x":"a","":"b"}"#),
        (
            r#""abc" | capture("(a)(?P<x>b)(c)")"#,
            r#"{"":"a","x":"b","":"c"}"#,
        ),
        (
            r#""abc" | capture("(a)(z)?(?P<y>q)?")"#,
            r#"{"":"a","":null,"y":null}"#,
        ),
        (r#""abc" | capture("((a)b)")"#, r#"{"":"ab","":"a"}"#),
        (r#""abc" | capture("(?:a)(b)")"#, r#"{"":"b"}"#),
        (r#""abc" | capture("(?i)(A)")"#, r#"{"":"a"}"#),
        (
            r#""abab" | capture("(a)(b)"; "g")"#,
            "{\"\":\"a\",\"\":\"b\"}\n{\"\":\"a\",\"\":\"b\"}",
        ),
        (r#""abc" | capture("(a)(b)") | length"#, "2"),
        (r#""abc" | capture("(a)(b)") | .[""]"#, r#""b""#),
    ] {
        let (stdout, code) = run_yq_stdin(filter, "", &["-n", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (format!("{want}\n").as_str(), 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn test_capture_unnamed_groups_through_writes_and_yaml_output_10218() -> Result<()> {
    for (filter, args, want) in [
        (
            r#".a |= capture("(a)(b)")"#,
            &["-o=json", "-I=0"][..],
            "{\"a\":{\"\":\"a\",\"\":\"b\"}}\n",
        ),
        (
            r#".a | capture("(a)(b)") | to_entries"#,
            &[][..],
            "- key: \"\"\n  value: a\n- key: \"\"\n  value: b\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: abc\n", args)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}: {stderr}");
    }
    Ok(())
}
