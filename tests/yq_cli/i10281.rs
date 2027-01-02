//! #10281: `-I`/`--indent` is read with Go's integer syntax (`strconv.ParseInt`, base 0), as yq
//! reads it: `010` is 8, `08` is an error, and `0b`, `0o`, `0x` and `_` are accepted. Every
//! accepted row and every syntax or range refusal was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

#[test]
fn test_indent_reads_go_integer_syntax_10281() -> Result<()> {
    // `(value, spaces)`, in JSON output, which indents by exactly that many.
    let rows: &[(&str, usize)] = &[
        ("3", 3),
        ("+4", 4),
        ("010", 8),
        ("+010", 8),
        ("0_1", 1),
        ("0b11", 3),
        ("0B11", 3),
        ("0o3", 3),
        ("0O3", 3),
        ("0x2", 2),
        ("0X2", 2),
        ("0x_2", 2),
        ("1_0", 10),
        ("0xff", 255),
    ];
    for &(value, spaces) in rows {
        let flag = format!("-I={value}");
        let (out, err, code) = run_yq_stdin_with_stderr(".", "a: 1\n", &["-o=json", &flag])?;
        let pad = " ".repeat(spaces);
        assert_eq!(
            (out, code),
            (format!("{{\n{pad}\"a\": 1\n}}\n"), 0),
            "{value}: {err}"
        );
    }
    Ok(())
}

#[test]
fn test_indent_zero_spellings_10281() -> Result<()> {
    for value in ["0", "00", "-0"] {
        let flag = format!("--indent={value}");
        let (out, err, code) = run_yq_stdin_with_stderr(".", "a: 1\n", &["-o=json", &flag])?;
        assert_eq!((out.as_str(), code), ("{\"a\":1}\n", 0), "{value}: {err}");
    }
    Ok(())
}

#[test]
fn test_indent_leading_zero_is_octal_in_yaml_10281() -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(".", "a:\n  b: 1\n", &["-I010"])?;
    assert_eq!((out.as_str(), code), ("a:\n        b: 1\n", 0), "{err}");
    Ok(())
}

#[test]
fn test_indent_refusals_10281() -> Result<()> {
    let syntax = [
        "", "+", "08", "09", "-08", "0x", "0b2", "_1", "1_", "1__0", "0__1", "0x_", "abc", "2.0",
        "1e1", " 4", "4 ",
    ];
    let mut rows: Vec<(&str, &str)> = syntax.iter().map(|&v| (v, "invalid syntax")).collect();
    rows.extend([
        ("9223372036854775808", "value out of range"),
        ("-9223372036854775809", "value out of range"),
        ("99999999999999999999", "value out of range"),
        // yq takes these; see docs/compliance/yq/limitations.md.
        ("-1", "a negative indent is not supported"),
        ("-9223372036854775808", "a negative indent is not supported"),
        ("256", "an indent above 255 is not supported"),
        (
            "9223372036854775807",
            "an indent above 255 is not supported",
        ),
    ]);
    for (value, why) in rows {
        let flag = format!("--indent={value}");
        let (out, err, code) = run_yq_stdin_with_stderr(".", "a: 1\n", &[&flag])?;
        assert_eq!(out, "", "{value:?}");
        assert_ne!(code, 0, "{value:?}");
        assert!(err.contains(why), "{value:?}: {err}");
    }
    Ok(())
}
