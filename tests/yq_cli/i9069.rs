//! #9069: yq's lexer reads a decimal integer token with `strconv.ParseInt(text, 10, 64)` and any
//! other number token with `strconv.ParseFloat(text, 64)`, so a filter literal past `i64` or past
//! `f64` refuses the whole program. `succinctly yq` used to read `1e999` as infinity (`to_json`
//! then wrote `null`) and keep an integer past `i64` as a float. Every row is a live yq v4.53.3
//! capture. A number in a *document* is not a literal and is unaffected.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

#[test]
fn test_float_literal_past_f64_is_refused_9069() -> Result<()> {
    for (filter, token) in [
        ("1e999", "1e999"),
        ("[1e999] | to_json(0)", "1e999"),
        (".a = 1e999", "1e999"),
        ("1e999 | tostring", "1e999"),
        ("1.8e308", "1.8e308"),
        ("1.0e999", "1.0e999"),
        ("1e0999", "1e0999"),
        ("1E999", "1E999"),
        ("1e+999", "1e+999"),
        ("1e400 | 1", "1e400"),
        (". as $x | 1e999", "1e999"),
        ("with(.a; . = 1e999)", "1e999"),
        (".a |= 1e999 | .b", "1e999"),
        (".a | select(. == 1e999)", "1e999"),
        ("1e999 // 2", "1e999"),
        (".[1e999]", "1e999"),
        ("[1, 1e999]", "1e999"),
        ("{1e999: 1}", "1e999"),
        (r#"{"a": 1e999}"#, "1e999"),
        (".a[1e999:]", "1e999"),
        (r#""\(1e999)""#, "1e999"),
        ("select(1e999)", "1e999"),
        ("1e999 as $x | 2", "1e999"),
        // The token takes a `-` written right before it, whether or not it is a subtraction.
        (".a = -1e999", "-1e999"),
        ("[-1e999]", "-1e999"),
        ("1 -1e999", "-1e999"),
        ("1-1e999", "-1e999"),
        ("[.a]-1e999", "-1e999"),
        ("1 - 1e999", "1e999"),
        (".a -1e999", "-1e999"),
        ("to_json(1e999)", "1e999"),
        ("to_json(-1e999)", "-1e999"),
        ("to_json(1.5e999)", "1.5e999"),
        ("to_yaml(1e999)", "1e999"),
        ("1 as $x | $x -1e999", "-1e999"),
        (r#".a = {"b": -1e999}"#, "-1e999"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "", &["-n"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        let want = format!("strconv.ParseFloat: parsing \"{token}\": value out of range");
        assert!(err.contains(&want), "{filter}: {err}");
    }
    Ok(())
}

#[test]
fn test_integer_literal_past_i64_is_refused_9069() -> Result<()> {
    for (filter, token) in [
        ("9223372036854775808", "9223372036854775808"),
        ("99999999999999999999999", "99999999999999999999999"),
        ("18446744073709551615", "18446744073709551615"),
        ("00099999999999999999999", "00099999999999999999999"),
        (".a = -9223372036854775809", "-9223372036854775809"),
        ("[1,-99999999999999999999]", "-99999999999999999999"),
        ("1 -99999999999999999999", "-99999999999999999999"),
        ("1-99999999999999999999", "-99999999999999999999"),
        ("1 - 9223372036854775808", "9223372036854775808"),
        ("to_json(9223372036854775808)", "9223372036854775808"),
        ("to_yaml(18446744073709551615)", "18446744073709551615"),
        (".[99999999999999999999]", "99999999999999999999"),
        (".[-99999999999999999999]", "-99999999999999999999"),
        (".a[1:99999999999999999999]", "99999999999999999999"),
        (".a[:99999999999999999999]", "99999999999999999999"),
        (r#"{"a": 99999999999999999999}"#, "99999999999999999999"),
        (
            "to_json(99999999999999999999999)",
            "99999999999999999999999",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "", &["-n"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        let want = format!("strconv.ParseInt: parsing \"{token}\": value out of range");
        assert!(err.contains(&want), "{filter}: {err}");
    }
    // yq lexes `-9223372036854775808` as one token, in range, and then refuses a value followed by
    // a negative number as it refuses `1 -1` (#7998).
    for filter in ["1-9223372036854775808", ".a -9223372036854775808"] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "", &["-n"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(
            err.contains("bad expression, please check expression syntax"),
            "{filter}: {err}"
        );
    }
    Ok(())
}

#[test]
fn test_literals_in_range_are_still_read_9069() -> Result<()> {
    for (filter, want) in [
        ("[1e-999]", "[1e-999]"),
        ("[1e-400, 1e308]", "[1e-400,1e308]"),
        ("9223372036854775807", "9223372036854775807"),
        (".a = -9223372036854775808", r#"{"a":-9223372036854775808}"#),
    ] {
        let (out, code) = run_yq_stdin(filter, "", &["-n", "-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter}: {out}");
        assert_eq!(out.trim_end(), want, "{filter}");
    }
    // A document number is not a filter literal: yq reads `a: 1e999` too.
    let (out, code) = run_yq_stdin(".a", "a: 1e999\n", &[])?;
    assert_eq!((out.trim_end(), code), ("1e999", 0));
    Ok(())
}

/// jq 1.7.1 reads every one of these literals (`[1E+999,99999999999999999999,...]`); jq mode is
/// unchanged.
#[test]
fn test_jq_mode_still_reads_big_literals_9069() -> Result<()> {
    let (out, code) = run_jq_stdin("[1e999, 99999999999999999999] | length", "null", &[])?;
    assert_eq!((out.trim_end(), code), ("2", 0));
    Ok(())
}
