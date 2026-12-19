//! #9180: yq's header step drops one byte-order mark at the start of the first line after the
//! header it sets aside (blank lines, comments, `%YAML` and `---` lines), and go-yaml's scanner
//! then skips a second. #9158 handled only a text that starts with an exact `---` line. A mark
//! after a `--- text` line, after a `%TAG` directive or inside a plain scalar is text. Every row
//! was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

/// Each row is `(text, yq's output line)`: the filter reads `text` with `from_yaml`.
fn check(flags: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (text, want) in rows {
        let filter = format!("\"{text}\" | from_yaml");
        let (stdout, code) = run_yq_stdin(&filter, "x\n", flags)?;
        assert_eq!((stdout, code), (format!("{want}\n"), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_from_yaml_skips_a_mark_after_a_header_9180() -> Result<()> {
    check(
        JSON,
        &[
            ("\\n\u{feff}a: 1", r#"{"a":1}"#),
            ("# c\\n\u{feff}a: 1", r#"{"a":1}"#),
            ("---\\r\\n\u{feff}b", r#""b""#),
            ("--- \\n\u{feff}b", r#""b""#),
            ("---\\n---\\n\u{feff}b", r#""b""#),
            ("# c\\n---\\n\u{feff}b", r#""b""#),
            ("---\\n# c\\n\u{feff}b", r#""b""#),
            ("%YAML 1.1\\n---\\n\u{feff}b", r#""b""#),
            ("--- \u{feff}b", r#""b""#),
            ("---\\n\\n\u{feff}- b", r#"["b"]"#),
            ("\\n\u{feff}\u{feff}b", r#""b""#),
        ],
    )
}

#[test]
fn test_from_yaml_keeps_a_mark_that_is_not_after_a_header_9180() -> Result<()> {
    check(
        JSON,
        &[
            // The line after `--- a` continues its plain scalar, and `%TAG` ends no header.
            ("--- a\\n\u{feff}b", "\"a\u{feff}b\""),
            ("%TAG ! tag:x,2000:\\n---\\n\u{feff}b", "\"\u{feff}b\""),
            ("a: 1\\n\u{feff}b: 2", "{\"a\":1,\"\u{feff}b\":2}"),
        ],
    )
}

#[test]
fn test_from_yaml_keeps_a_mark_after_a_header_without_the_header_step_9180() -> Result<()> {
    check(
        &["-o=json", "-I=0", "--header-preprocess=false"],
        &[
            ("\\n\u{feff}a: 1", "{\"\u{feff}a\":1}"),
            ("# c\\n\u{feff}a: 1", "{\"\u{feff}a\":1}"),
            ("---\\r\\n\u{feff}b", "\"\u{feff}b\""),
        ],
    )
}

#[test]
fn test_from_yaml_reads_a_lone_cr_and_a_marker_comment_as_yq_does_9180() -> Result<()> {
    check(
        JSON,
        &[
            // A lone `\r` ends a `---` line, but runs on through a blank line or a comment.
            ("---\\r\u{feff}b", r#""b""#),
            ("\\r\u{feff}b", "\"\u{feff}b\""),
            ("# c\\r\u{feff}b", "null"),
            // `---#` is text, not a marker with a comment, so the mark after it is text too.
            ("---#\\n\u{feff}b", "\"---# \u{feff}b\""),
            ("--- #\\n\u{feff}b", "null"),
        ],
    )
}

#[test]
fn test_from_yaml_ends_a_marker_line_at_a_lone_cr_after_blanks_9180() -> Result<()> {
    // Trailing blanks after the `\r` once put the next line's start past the text.
    check(
        JSON,
        &[
            ("---\\r\\r\u{feff}   ", "null"),
            ("--- \\r\u{feff}b", r#""b""#),
        ],
    )
}
