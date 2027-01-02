//! #10251: yq's `from_unix` hands the number node's own text to Go's `ParseFloat`, so a spelling
//! it cannot read fails instead of converting. Every row was captured from yq v4.53.3 under
//! `TZ=UTC`.

use std::process::{Command, Stdio};

use anyhow::Result;

/// `succinctly yq FILTER` over `input` under `TZ=UTC`: stdout, stderr and success.
fn run(filter: &str, input: &str) -> Result<(String, String, bool)> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", filter])
        .env("TZ", "UTC")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    std::io::Write::write_all(&mut child.stdin.take().expect("piped"), input.as_bytes())?;
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.success(),
    ))
}

#[test]
fn from_unix_refuses_spellings_go_cannot_parse() -> Result<()> {
    for spelling in [
        "0x10", "0X10", "0o17", ".nan", ".NaN", ".NAN", ".inf", ".Inf", ".INF", "+.inf", "-.inf",
        "0x_2A", "0x2_A", "1__000", "1_",
    ] {
        let input = format!("a: {spelling}\n");
        for filter in [".a | from_unix", ".a |= from_unix"] {
            let (stdout, stderr, ok) = run(filter, &input)?;
            let expected = format!("strconv.ParseFloat: parsing \"{spelling}\": invalid syntax");
            assert!(!ok, "{filter} {spelling}: {stdout}");
            assert!(stderr.contains(&expected), "{filter} {spelling}: {stderr}");
            assert_eq!(stdout, "", "{filter} {spelling}");
        }
    }
    Ok(())
}

#[test]
fn from_unix_refuses_a_computed_hex_integer() -> Result<()> {
    let (_, stderr, ok) = run("(.a + 1) | from_unix", "a: 0x10\n")?;
    assert!(!ok);
    assert!(
        stderr.contains("strconv.ParseFloat: parsing \"0x11\": invalid syntax"),
        "{stderr}"
    );
    Ok(())
}

#[test]
fn from_unix_keeps_decimal_spellings_and_computed_numbers() -> Result<()> {
    for (filter, spelling, expected) in [
        (".a | from_unix", "1e3", "1970-01-01T00:16:40Z\n"),
        (".a | from_unix", "+5", "1970-01-01T00:00:05Z\n"),
        (".a | from_unix", "-5", "1969-12-31T23:59:55Z\n"),
        (".a | from_unix", "010", "1970-01-01T00:00:10Z\n"),
        (".a | from_unix", "09", "1970-01-01T00:00:09Z\n"),
        (".a | from_unix", "1_000", "1970-01-01T00:16:40Z\n"),
        (".a | from_unix", "1_0.5", "1970-01-01T00:00:10Z\n"),
        (".a | from_unix", "!!int \"16\"", "1970-01-01T00:00:16Z\n"),
        ("(.a + 0x10) | from_unix", "1", "1970-01-01T00:00:17Z\n"),
    ] {
        let (stdout, stderr, ok) = run(filter, &format!("a: {spelling}\n"))?;
        assert!(ok, "{filter} {spelling}: {stderr}");
        assert_eq!(stdout, expected, "{filter} {spelling}");
    }
    Ok(())
}
