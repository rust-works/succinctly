//! #10287: yq's `envsubst` refuses a `${` that its line does not close, whatever follows it.
//! Every row was captured from yq v4.53.3 with `SUCCINCTLY_T1=bar`, `SUCCINCTLY_T2=` (set, empty)
//! and `SUCCINCTLY_T0` unset.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result};

/// (text, `envsubst`, `envsubst(nu, ne)`): the output, or the error.
type Row = (
    &'static str,
    Result<&'static str, &'static str>,
    Result<&'static str, &'static str>,
);

#[allow(clippy::literal_string_with_formatting_args)] // the rows are `${X}` text, not format strings
const ROWS: &[Row] = &[
    ("a${", Err("closing brace expected"), Err("closing brace expected")),
    ("${-", Err("closing brace expected"), Err("closing brace expected")),
    ("http://${.host", Err("closing brace expected"), Err("closing brace expected")),
    ("${", Err("closing brace expected"), Err("closing brace expected")),
    ("${-}x", Ok("${-}x"), Ok("${-}x")),
    ("${}", Ok("${}"), Ok("${}")),
    ("${@}", Ok("${@}"), Ok("${@}")),
    ("${-\n}", Err("closing brace expected"), Err("closing brace expected")),
    ("x ${.a\r}", Err("closing brace expected"), Err("closing brace expected")),
    ("$${", Ok("${"), Ok("${")),
    ("$${-", Ok("${-"), Ok("${-")),
    ("$$${", Err("closing brace expected"), Err("closing brace expected")),
    ("${:", Err("closing brace expected"), Err("closing brace expected")),
    ("${:}", Err("closing brace expected"), Err("closing brace expected")),
    ("${:a}", Ok("${:a}"), Ok("${:a}")),
    ("${:-x}", Ok("${:-x}"), Ok("${:-x}")),
    ("${:}}", Ok("${:}}"), Ok("${:}}")),
    ("${ -", Err("closing brace expected"), Err("closing brace expected")),
    ("${#", Err("closing brace expected"), Err("closing brace expected")),
    ("${{", Err("closing brace expected"), Err("closing brace expected")),
    ("${-x", Err("closing brace expected"), Err("closing brace expected")),
    ("${_", Ok("${_"), Ok("${_")),
    ("a${_ b", Ok("a${_ b"), Ok("a${_ b")),
    ("${_\n}", Ok("${_\n}"), Ok("${_\n}")),
    ("${_x", Err("closing brace expected"), Err("closing brace expected")),
    ("${__", Err("closing brace expected"), Err("closing brace expected")),
    ("${_ $SUCCINCTLY_T1", Err("closing brace expected"), Err("closing brace expected")),
    ("${-$_", Ok("${-$_"), Ok("${-$_")),
    ("${-$_ x", Ok("${-$_ x"), Ok("${-$_ x")),
    ("${$_", Ok("${$_"), Ok("${$_")),
    ("${-$SUCCINCTLY_T1}", Ok("${-bar}"), Ok("${-bar}")),
    ("${-$SUCCINCTLY_T1", Err("closing brace expected"), Err("closing brace expected")),
    ("${.a", Err("closing brace expected"), Err("closing brace expected")),
    ("${SUCCINCTLY_T1$_ ${b}", Ok("bar"), Ok("bar")),
    ("${-}\n${", Err("closing brace expected"), Err("closing brace expected")),
    ("$SUCCINCTLY_T0 ${-$SUCCINCTLY_T0", Err("closing brace expected"), Err("closing brace expected\nvariable ${SUCCINCTLY_T0} not set\nvariable ${SUCCINCTLY_T0} not set")),
    ("$SUCCINCTLY_T0 ${SUCCINCTLY_T1 $SUCCINCTLY_T0", Err("closing brace expected"), Err("closing brace expected\nvariable ${SUCCINCTLY_T0} not set")),
    ("$SUCCINCTLY_T0 ${-\n$SUCCINCTLY_T0", Err("closing brace expected"), Err("closing brace expected\nvariable ${SUCCINCTLY_T0} not set")),
];

fn check(text: &str, operator: &str, want: Result<&str, &str>) -> Result<()> {
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-n", "-r"])
        .arg(format!("strenv(SUCCINCTLY_TEXT) | {operator}"))
        .env("SUCCINCTLY_TEXT", text)
        .env("SUCCINCTLY_T1", "bar")
        .env("SUCCINCTLY_T2", "")
        .env_remove("SUCCINCTLY_T0")
        .stdin(Stdio::null())
        .output()?;
    let (stdout, stderr, code) = match want {
        Ok(out) => (format!("{out}\n"), String::new(), 0),
        Err(message) => (String::new(), format!("Error: {message}\n"), 1),
    };
    assert_eq!(
        (
            String::from_utf8(output.stdout)?,
            String::from_utf8(output.stderr)?,
            output.status.code(),
        ),
        (stdout, stderr, Some(code)),
        "{text:?} | {operator}"
    );
    Ok(())
}

#[test]
fn an_unclosed_brace_is_refused_10287() -> Result<()> {
    for (text, plain, strict) in ROWS {
        check(text, "envsubst", *plain)?;
        check(text, "envsubst(nu, ne)", *strict)?;
    }
    Ok(())
}

/// `ff` answers the syntax error alone.
#[test]
fn fail_fast_reports_only_the_unclosed_brace_10287() -> Result<()> {
    check(
        "$SUCCINCTLY_T0 ${-$SUCCINCTLY_T0",
        "envsubst(nu, ff)",
        Err("closing brace expected"),
    )
}

/// yq v4.53.3 never returns on this: a `${name` still open after a lone `$_`.
#[test]
#[allow(clippy::literal_string_with_formatting_args)]
fn a_name_left_open_after_a_lone_underscore_is_refused_10287() -> Result<()> {
    check(
        "${SUCCINCTLY_T1-$_",
        "envsubst",
        Err("closing brace expected"),
    )
}

/// Every `${_` is text to yq. Each must not rescan the rest of the line: at this size that took
/// billions of steps. The text is too long for an environment variable on some platforms.
#[test]
#[allow(clippy::literal_string_with_formatting_args)]
fn many_unclosed_lone_underscores_on_one_line_are_scanned_once_10287() -> Result<()> {
    for (tail, want_code) in [("", 0), ("\\n}", 0), ("$a:}", 1)] {
        let text = "${_".repeat(40_000);
        let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-r", ".a | envsubst"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("no stdin")?
            .write_all(format!("{{\"a\": \"{text}{tail}\"}}\n").as_bytes())?;
        let output = child.wait_with_output()?;
        assert_eq!(output.status.code(), Some(want_code), "{tail:?}");
        let (stdout, stderr) = if want_code == 0 {
            let tail = tail.replace("\\n", "\n");
            (format!("{text}{tail}\n"), "")
        } else {
            (String::new(), "Error: closing brace expected\n")
        };
        assert!(String::from_utf8(output.stdout)? == stdout, "{tail:?}");
        assert_eq!(String::from_utf8(output.stderr)?, stderr, "{tail:?}");
    }
    Ok(())
}
