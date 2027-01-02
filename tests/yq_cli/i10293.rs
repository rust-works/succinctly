//! #10293: yq's `envsubst` substitutes a variable whose name starts with `_`; a lone `$_` is text.
//! Every row was captured from yq v4.53.3 with `_a=ua`, `_1=u1`, `__=uu`, `A=av`, `_E=` (set, empty),
//! and `ZZ` and `_zz` unset.

use std::process::{Command, Stdio};

use anyhow::Result;

fn check(text: &str, operator: &str, want: Result<&str, &str>) -> Result<()> {
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-n", "-r"])
        .arg(format!("strenv(SUCCINCTLY_TEXT) | {operator}"))
        .env("SUCCINCTLY_TEXT", text)
        .envs([("_a", "ua"), ("_1", "u1"), ("__", "uu"), ("A", "av")])
        .env("_E", "")
        .env_remove("ZZ")
        .env_remove("_zz")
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
#[allow(clippy::literal_string_with_formatting_args)] // the rows are `${X}` text, not format strings
fn a_name_starting_with_an_underscore_is_substituted_10293() -> Result<()> {
    for (text, want) in [
        ("$_a $_1 $__ $_E", "ua u1 uu "),
        ("$_a/x", "ua/x"),
        ("$_a.b", "ua.b"),
        ("[$_zz]", "[]"),
        (
            "x$_ $_- $_.a $_ x $_$A $_{A} $$_a",
            "x$_ $_- $_.a $_ x $_av $_{A} $_a",
        ),
        ("${ZZ:-$_a}|${ZZ-$_1}|${A:+$__}", "ua|u1|uu"),
    ] {
        check(text, "envsubst", Ok(want))?;
    }
    Ok(())
}

#[test]
#[allow(clippy::literal_string_with_formatting_args)]
fn the_flags_check_a_name_starting_with_an_underscore_10293() -> Result<()> {
    check("$_zz", "envsubst(nu)", Err("variable ${_zz} not set"))?;
    check("$_E", "envsubst(ne)", Err("variable ${_E} set but empty"))?;
    check(
        "$_zz$_E",
        "envsubst(nu, ne)",
        Err("variable ${_zz} not set\nvariable ${_E} set but empty"),
    )?;
    check(
        "$_zz$_E",
        "envsubst(nu, ne, ff)",
        Err("variable ${_zz} not set"),
    )
}
