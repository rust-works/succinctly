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
    ] {
        refused_with(filter, "bad expression, please check expression syntax")?;
    }
    Ok(())
}
