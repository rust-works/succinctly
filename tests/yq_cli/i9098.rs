//! #9098: text after a number, or in a name with a digit, that none of yq's lexer rules takes is
//! reported ahead of a parse error earlier in the program. Every expected message was captured
//! from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

fn refused_with(filter: &str, args: &[&str], message: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\n", args)?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    assert!(stderr.contains(message), "{filter}: {stderr}");
    Ok(())
}

#[test]
fn a_number_suffix_no_rule_takes_is_the_lexer_error_9098() -> Result<()> {
    for (filter, text) in [
        ("1 -1 | 1_000", "_000"),
        (".a ] | x1e999", "x1e999"),
        ("1 -1 | 12abc", "abc"),
        ("12abc", "abc"),
        ("1_000", "_000"),
        ("{1_000: 1}", "_000: 1}"),
        (".a ] | .[1_000]", "_000]"),
        ("1 -1 | 0x_1", "x_1"),
        ("1 -1 | 0x1g", "g"),
        ("1 -1 | 1e5abc", "abc"),
        ("1 -1 | 1.5_0", "_0"),
        // `and` is a token of its own, and what follows it is judged next.
        ("1 -1 | 1andx", "x"),
        ("1 -1 | and1andx", "x"),
        // The `c` of `!=c..`, `>=c..` and the like is part of no operator.
        ("1 -1 | .b >=col2", "col2"),
        ("1 -1 | .b -=col2", "col2"),
        // `...` and `..`, then a name.
        ("1 -1 | .....x1", "x1"),
        ("1 -0x1", "x1"),
        ("1 -1 | 1and2_", "_"),
        ("1 -1 | 1env", "env"),
        ("1 -1 | 1env()", "env()"),
        (".a ] | a1b", "a1b"),
        ("1 -1 | 12abcdefghijklmnopqrstuvwxyz", "abcdefghijklmnop..."),
        // A jq-only name with a digit is where yq stops too.
        ("1 -1 | log10 | 1_0", "log10 | 1_0"),
    ] {
        let message = format!("lexer: invalid input text \"{text}\"");
        refused_with(filter, &[], &message)?;
    }
    Ok(())
}

/// Tokens yq takes, and digits that are in a string, a comment, a key, a variable or a format
/// name, leave the earlier parse error.
#[test]
fn text_yq_lexes_leaves_the_parse_error_9098() -> Result<()> {
    for filter in [
        "1 -1 | 1and2",
        "1 -1 | 12or true",
        "1 -1 | 1TRUE",
        "1 -1 | 1env(x1e)",
        "1 -1 | 1strenv(x1e)",
        "1 -1 | 12to_entries",
        "1 -1 | 1splitDoc",
        "1 -1 | {\"x1e999\": \"1_000\"}",
        "1 -1 | .x1e999 | .12abc | .\"1_000\"",
        "1 -1 # 1_000",
        "1 -1 | $x1y",
        "1 -1 | @base64 | @base64d | load_base64(\"a1\")",
        "1 -1 | loadbase64(\"x\") | to_yaml(2) | to_json(0)",
        "1 -1 | .a *=nd .b",
        "1 -1 | .a =c 1",
        "1 -1 | .a == 1",
        "1 -1 | .a !=column-1",
        "1 -1 | 1env(()",
        "1 -1 | ....x1",
        "1 -1 | notenv(a1)",
        "1 -1 | env(x1e999) | strenv(a1b)",
    ] {
        refused_with(
            filter,
            &[],
            "bad expression, please check expression syntax",
        )?;
    }
    Ok(())
}

#[test]
fn valid_filters_with_digits_in_names_still_run_9098() -> Result<()> {
    for (filter, expected) in [
        (".a1_000", "null\n"),
        (".[\"12abc\"]", "null\n"),
        ("{\"x1e999\": \"1_000\"}", "x1e999: \"1_000\"\n"),
        ("\"a\" | @base64 # 12abc", "YQ==\n"),
        ("1 as $x1y | $x1y", "1\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\n", &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    }
    Ok(())
}

/// The refusal of a jq-only name keeps its hint, and `--jq-extensions` judges no name.
#[test]
fn a_jq_only_name_and_jq_extensions_keep_their_errors_9098() -> Result<()> {
    refused_with("log10 | 1_0", &[], "is not part of yq's syntax")?;
    refused_with(
        ".a ] | 12abc",
        &["--jq-extensions"],
        "unexpected character ']'",
    )
}
