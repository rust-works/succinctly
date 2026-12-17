//! #9083: yq lexes the whole program before it parses, so a number its lexer cannot read is
//! reported ahead of a parse error earlier in the program. Every expected message was captured
//! from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

fn refused_with(filter: &str, message: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    assert!(stderr.contains(message), "{filter}: {stderr}");
    Ok(())
}

#[test]
fn a_number_past_its_range_is_reported_ahead_of_a_parse_error_9083() -> Result<()> {
    for (filter, number, reader) in [
        ("1 -1 | 1e999", "1e999", "ParseFloat"),
        (".a ] 1.5e999", "1.5e999", "ParseFloat"),
        (
            ".a ] 99999999999999999999",
            "99999999999999999999",
            "ParseInt",
        ),
        (
            ".a ]-99999999999999999999",
            "-99999999999999999999",
            "ParseInt",
        ),
        (
            "1 -1 | 0xFFFFFFFFFFFFFFFFF",
            "FFFFFFFFFFFFFFFFF",
            "ParseInt",
        ),
        ("\"\\(1 -1)\" | 1e999", "1e999", "ParseFloat"),
        ("( | 1e999", "1e999", "ParseFloat"),
        (".a ] | .[1e999]", "1e999", "ParseFloat"),
    ] {
        let message = format!("strconv.{reader}: parsing \"{number}\": value out of range");
        refused_with(filter, &message)?;
    }
    Ok(())
}

/// Digits in a string, a comment, a key or a variable name are not a number.
#[test]
fn digits_that_are_not_a_number_leave_the_parse_error_9083() -> Result<()> {
    for filter in [
        "1 -1 | \"1e999\"",
        "1 -1 | \"\\\" 1e999\"",
        "1 -1 | .a1e999",
        "1 -1 | .\"1e999\"",
        "1 -1 # 1e999",
        "1 -1 | $x1e999",
        "1 -1 | .99999999999999999999",
        "1 -1 | env(1e999)",
        "1 -1 | strenv(a 99999999999999999999)",
        "1 -1 | ..# 1e999",
    ] {
        refused_with(filter, "bad expression, please check expression syntax")?;
    }
    Ok(())
}

/// A name yq's lexer does not have is where it stops, so a number after it is never reached.
#[test]
fn a_jq_only_name_before_the_number_is_still_the_error_9083() -> Result<()> {
    refused_with("paths | 1e999", "is not part of yq's syntax")?;
    refused_with(
        "1e999 | paths",
        "strconv.ParseFloat: parsing \"1e999\": value out of range",
    )?;
    refused_with(
        ".a ] | .env(1e999)",
        "strconv.ParseFloat: parsing \"1e999\": value out of range",
    )
}

/// An exponent after a mantissa yq takes none after is a lexer error too (#9084).
#[test]
fn an_exponent_yq_does_not_read_is_reported_ahead_too_9083() -> Result<()> {
    refused_with("1 -1 | 12e5", "lexer: invalid input text \"e5\"")?;
    refused_with(".a ] | 0.5e3", "lexer: invalid input text \"e3\"")
}

#[test]
fn jq_extensions_keeps_its_exponents_9083() -> Result<()> {
    let (_, stderr, code) =
        run_yq_stdin_with_stderr("12e5 | .a ]", "a: 1\n", &["--jq-extensions"])?;
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("unexpected character ']'"), "{stderr}");
    refused_with(
        "1 -1 | ..1e999",
        "strconv.ParseFloat: parsing \"1e999\": value out of range",
    )
}
