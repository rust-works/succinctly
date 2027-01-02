//! #10204: the operand of `${X:-operand}` in yq's `envsubst`. A `$Y` is substituted only when it is
//! the whole operand; from the first plain text on yq keeps everything up to the `}` as written.
//! Every row was captured from yq v4.53.3 with `SUCCINCTLY_T1=bar`, `SUCCINCTLY_T2=` (set, empty)
//! and `SUCCINCTLY_T0` unset.

use std::process::{Command, Stdio};

use anyhow::Result;

/// (text, `envsubst`, `envsubst(nu, ne)`): the output, or the error.
type Row = (
    &'static str,
    Result<&'static str, &'static str>,
    Result<&'static str, &'static str>,
);

#[allow(clippy::literal_string_with_formatting_args)] // the rows are `${X:-d}` text, not format strings
const ROWS: &[Row] = &[
    (
        "${SUCCINCTLY_T0:-/home/$SUCCINCTLY_T1} t",
        Ok("/home/$SUCCINCTLY_T1 t"),
        Ok("/home/$SUCCINCTLY_T1 t"),
    ),
    (
        "${SUCCINCTLY_T0-d$SUCCINCTLY_T1}",
        Ok("d$SUCCINCTLY_T1"),
        Ok("d$SUCCINCTLY_T1"),
    ),
    (
        "${SUCCINCTLY_T0:=d$SUCCINCTLY_T1}",
        Ok("d$SUCCINCTLY_T1"),
        Ok("d$SUCCINCTLY_T1"),
    ),
    (
        "${SUCCINCTLY_T0=d$SUCCINCTLY_T1}",
        Ok("d$SUCCINCTLY_T1"),
        Ok("d$SUCCINCTLY_T1"),
    ),
    (
        "${SUCCINCTLY_T1:+d$SUCCINCTLY_T1}",
        Ok("d$SUCCINCTLY_T1"),
        Ok("d$SUCCINCTLY_T1"),
    ),
    (
        "${SUCCINCTLY_T2+d$SUCCINCTLY_T1}",
        Ok("d$SUCCINCTLY_T1"),
        Ok("d$SUCCINCTLY_T1"),
    ),
    (
        "${SUCCINCTLY_T2:-d$SUCCINCTLY_T1}",
        Ok("d$SUCCINCTLY_T1"),
        Ok("d$SUCCINCTLY_T1"),
    ),
    (
        "${SUCCINCTLY_T2-d$SUCCINCTLY_T1}",
        Ok(""),
        Err("variable ${SUCCINCTLY_T2} set but empty"),
    ),
    (
        "${SUCCINCTLY_T0:-d$SUCCINCTLY_T0}",
        Ok("d$SUCCINCTLY_T0"),
        Ok("d$SUCCINCTLY_T0"),
    ),
    ("${SUCCINCTLY_T1:-d$SUCCINCTLY_T0}", Ok("bar"), Ok("bar")),
    ("${SUCCINCTLY_T0:+d$SUCCINCTLY_T0}", Ok(""), Ok("")),
    (
        "${SUCCINCTLY_T0:-d${SUCCINCTLY_T1}e}",
        Ok("d${SUCCINCTLY_T1e}"),
        Ok("d${SUCCINCTLY_T1e}"),
    ),
    ("${SUCCINCTLY_T0:-a$$b}", Ok("a$$b"), Ok("a$$b")),
    (
        "${SUCCINCTLY_T0:-.$SUCCINCTLY_T1}",
        Ok(".$SUCCINCTLY_T1"),
        Ok(".$SUCCINCTLY_T1"),
    ),
    ("${SUCCINCTLY_T0:-$SUCCINCTLY_T1}", Ok("bar"), Ok("bar")),
    (
        "${SUCCINCTLY_T0:-$SUCCINCTLY_T0}",
        Ok(""),
        Err("variable ${SUCCINCTLY_T0} not set"),
    ),
    (
        "${SUCCINCTLY_T0:-$SUCCINCTLY_T2}",
        Ok(""),
        Err("variable ${SUCCINCTLY_T2} set but empty"),
    ),
    (
        "${SUCCINCTLY_T0:-$SUCCINCTLY_T1$SUCCINCTLY_T1}",
        Ok("$SUCCINCTLY_T1"),
        Ok("$SUCCINCTLY_T1"),
    ),
    ("${SUCCINCTLY_T0:-$SUCCINCTLY_T1.x}", Ok(".x"), Ok(".x")),
    ("${SUCCINCTLY_T0:-$SUCCINCTLY_T0.x}", Ok(".x"), Ok(".x")),
    ("${SUCCINCTLY_T0:-$SUCCINCTLY_T1.}", Ok("bar"), Ok("bar")),
    (
        "${SUCCINCTLY_T0:-d$SUCCINCTLY_T1/}",
        Ok("d$SUCCINCTLY_T1"),
        Ok("d$SUCCINCTLY_T1"),
    ),
    ("${SUCCINCTLY_T0:-$SUCCINCTLY_T1-}", Ok("bar"), Ok("bar")),
    ("${SUCCINCTLY_T1:-$SUCCINCTLY_T0+x}", Ok("x"), Ok("x")),
    ("${SUCCINCTLY_T0:-$SUCCINCTLY_T1:}x}", Ok(":}x"), Ok(":}x")),
    (
        "${SUCCINCTLY_T0:-d$SUCCINCTLY_T1:}",
        Err("closing brace expected"),
        Err("closing brace expected"),
    ),
    ("${SUCCINCTLY_T0:-d$$}", Ok("d$"), Ok("d$")),
    ("${SUCCINCTLY_T0:-$$}", Ok(""), Err("variable ${} not set")),
    ("${SUCCINCTLY_T0:-$$a}", Ok("$a"), Ok("$a")),
    (
        "${SUCCINCTLY_T0:-${SUCCINCTLY_T1}}",
        Ok("}"),
        Err("variable ${{SUCCINCTLY_T1} not set"),
    ),
    ("${SUCCINCTLY_T0:-${SUCCINCTLY_T1:-x}}", Ok("x}"), Ok("x}")),
    (
        "${SUCCINCTLY_T0:-$SUCCINCTLY_T1 $SUCCINCTLY_T1}",
        Ok(""),
        Err("variable ${ $SUCCINCTLY_T1} not set"),
    ),
    (
        "${SUCCINCTLY_T0:-}",
        Ok(""),
        Err("variable ${SUCCINCTLY_T0} not set"),
    ),
    ("${SUCCINCTLY_T1:+}", Ok("bar"), Ok("bar")),
    ("${SUCCINCTLY_T1 x}", Ok("bar"), Ok("bar")),
    (
        "${SUCCINCTLY_T0 -x}",
        Ok(""),
        Err("variable ${SUCCINCTLY_T0} not set"),
    ),
    ("${SUCCINCTLY_T0^$SUCCINCTLY_T1-x}", Ok("x"), Ok("x")),
    (
        "${SUCCINCTLY_T0:-a\nb}",
        Err("closing brace expected"),
        Err("closing brace expected"),
    ),
    (
        "$SUCCINCTLY_T0 ${SUCCINCTLY_T1:-a\nb}",
        Err("closing brace expected"),
        Err("closing brace expected\nvariable ${SUCCINCTLY_T0} not set"),
    ),
];

#[test]
fn an_envsubst_operand_is_a_lone_variable_or_literal_text_10204() -> Result<()> {
    for (text, plain, strict) in ROWS {
        for (operator, want) in [("envsubst", plain), ("envsubst(nu, ne)", strict)] {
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
        }
    }
    Ok(())
}
