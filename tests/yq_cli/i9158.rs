//! #9158: after the first byte-order mark yq's decoder drops, go-yaml's scanner skips one more at
//! column 0 where a token may start, and counts it as a column. So a second leading mark, and one
//! on the line after a leading `---` line (where yq drops a mark itself first), are read past: the
//! text is the one without them, indented by the mark that was skipped. A mark that starts a later
//! line of a plain scalar is text. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

/// Each row is `(text, yq's output line)`: the filter reads `text` with `from_yaml`.
fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (text, want) in rows {
        let filter = format!("\"{text}\" | from_yaml");
        let (stdout, code) = run_yq_stdin(&filter, "x\n", JSON)?;
        assert_eq!((stdout, code), (format!("{want}\n"), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_from_yaml_skips_a_second_leading_byte_order_mark_9158() -> Result<()> {
    check(&[
        ("\u{feff}\u{feff}a", r#""a""#),
        ("\u{feff}\u{feff}a: 1", r#"{"a":1}"#),
        ("\u{feff}\u{feff}- a", r#"["a"]"#),
        // The skipped mark takes a column, so a marker after it is text, not a marker.
        ("\u{feff}\u{feff}---", r#""---""#),
        ("\u{feff}\u{feff}--- x", r#""--- x""#),
    ])
}

#[test]
fn test_from_yaml_skips_a_mark_after_a_leading_marker_line_9158() -> Result<()> {
    check(&[
        ("---\\n\u{feff}b", r#""b""#),
        ("---\\n\u{feff}a: 1", r#"{"a":1}"#),
        ("---\\n\u{feff}- a", r#"["a"]"#),
        ("---\\n\u{feff}---", "null"),
        ("---\\n\u{feff}\u{feff}a", r#""a""#),
    ])
}

#[test]
fn test_from_yaml_keeps_a_mark_that_continues_a_plain_scalar_9158() -> Result<()> {
    check(&[
        ("a\\n\u{feff}a", "\"a \u{feff}a\""),
        // A mark first keeps the header step off the text, so the one after `---` is text.
        ("\u{feff}---\\n\u{feff}a", "\"\u{feff}a\""),
    ])
}

#[test]
fn test_from_yaml_keeps_the_mark_after_a_marker_line_without_the_header_step_9158() -> Result<()> {
    // The header step is what drops that mark, so under `--header-preprocess=false` it is text.
    let flags = ["-o=json", "-I=0", "--header-preprocess=false"];
    for (text, want) in [
        ("---\\n\u{feff}a: 1", "{\"\u{feff}a\":1}"),
        ("---\\n\u{feff}b", "\"\u{feff}b\""),
        // A second leading mark is the scanner's, whatever the header step does.
        ("\u{feff}\u{feff}a: 1", r#"{"a":1}"#),
    ] {
        let filter = format!("\"{text}\" | from_yaml");
        let (stdout, code) = run_yq_stdin(&filter, "x\n", &flags)?;
        assert_eq!((stdout, code), (format!("{want}\n"), 0), "{filter}");
    }
    Ok(())
}
