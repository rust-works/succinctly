//! #9153: yq's YAML decoder drops a byte-order mark at the start of the text it reads, so
//! `"\u{feff}a" | from_yaml` is `"a"`, a lone mark is the empty string's `EOF`, and a mark
//! anywhere else is part of the text. A mark first also keeps yq's header step (the `--- text` line
//! glue) off the text. Every row was captured from yq v4.53.3.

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
fn test_from_yaml_drops_a_leading_byte_order_mark_9153() -> Result<()> {
    check(&[
        ("\u{feff}a", r#""a""#),
        ("\u{feff}a: 1", r#"{"a":1}"#),
        ("\u{feff}- 1", "[1]"),
        ("\u{feff}a\\n---\\nb", r#""a""#),
    ])
}

#[test]
fn test_from_yaml_keeps_a_byte_order_mark_that_is_not_first_9153() -> Result<()> {
    check(&[("x\u{feff}a", "\"x\u{feff}a\"")])
}

#[test]
fn test_from_yaml_of_a_lone_byte_order_mark_is_eof_9153() -> Result<()> {
    let (stdout, code) = run_yq_stdin("\"\u{feff}\" | from_yaml", "x\n", JSON)?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    Ok(())
}

#[test]
fn test_from_yaml_skips_the_header_step_after_a_byte_order_mark_9153() -> Result<()> {
    // Without the mark `--- a` / `b` glues to `"ab"` and `---` / `---` / `x` reads as `"x"`.
    check(&[
        ("\u{feff}--- a\nb", r#""a b""#),
        ("\u{feff}--- a", r#""a""#),
        ("\u{feff}---\n---\nx", "null"),
        ("\u{feff}---\na: 1", r#"{"a":1}"#),
        ("--- a\nb", r#""ab""#),
    ])
}

#[test]
fn test_from_yaml_refuses_a_header_line_collection_after_a_byte_order_mark_9153() -> Result<()> {
    let (stdout, code) = run_yq_stdin("\"\u{feff}--- a\\nb: 1\" | from_yaml", "x\n", JSON)?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    Ok(())
}
