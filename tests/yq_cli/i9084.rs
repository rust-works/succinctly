//! #9084: yq's lexer takes an exponent only after one non-zero digit; its float token is
//! `-?[1-9](\.[0-9]+)?[Ee][-+]?[0-9]+`. After any other mantissa (`12`, `0`, `0.5`, `012`) the
//! number ends before the `e`, and the text from there is no token: `lexer: invalid input text`,
//! cut to 16 characters and `...` and quoted as Go's `%q`. `succinctly yq` read those spellings as
//! numbers. Every row is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

#[test]
fn test_exponent_after_other_mantissa_is_a_lexer_error_9084() -> Result<()> {
    for (filter, text) in [
        ("12e5", r#""e5""#),
        ("10e5", r#""e5""#),
        ("0e5", r#""e5""#),
        ("0.5e5", r#""e5""#),
        ("10.5e999", r#""e999""#),
        ("012e5", r#""e5""#),
        ("12E5", r#""E5""#),
        ("[-12e5]", r#""e5]""#),
        ("[-0e5]", r#""e5]""#),
        ("12e5 | 1", r#""e5 | 1""#),
        ("[1, 12e5]", r#""e5]""#),
        (".a = 12e5", r#""e5""#),
        (".[12e5]", r#""e5]""#),
        ("to_json(12e5)", r#""e5)""#),
        // After a value, `-12e5` is the number `-12` and then the same text (#7998's path).
        ("1 -12e5", r#""e5""#),
        ("1-12e999", r#""e999""#),
        (".a -0.5e5", r#""e5""#),
        // The text is cut after 16 characters.
        ("12e5abcdefghijklmn", r#""e5abcdefghijklmn""#),
        ("12e5abcdefghijklmno", r#""e5abcdefghijklmn...""#),
        (
            "1 + 12e5 + 3 + 4 + 5 + 6",
            r#""e5 + 3 + 4 + 5 +...""#,
        ),
        ("12e5 # \u{e9}\u{2202}\u{192}\u{a9}\u{2d9}\u{2206}\u{2da}\u{ac}\u{2026}\u{e6}\u{f8}\u{3c0}", "\"e5 # \u{e9}\u{2202}\u{192}\u{a9}\u{2d9}\u{2206}\u{2da}\u{ac}\u{2026}\u{e6}\u{f8}...\""),
        // Quoted as Go's `%q`: its short escapes, and `\u` for a character Go does not print.
        ("12e5 ==\x0c1", r#""e5 ==\f1""#),
        ("12e5 #\x07", r#""e5 #\a""#),
        ("12e5 #\x08\x0b", r#""e5 #\b\v""#),
        ("12e5 #\x01\x7f", r#""e5 #\x01\x7f""#),
        ("12e5 # a\u{a0}b", r#""e5 # a\u00a0b""#),
        ("12e5 | \"\u{3000}\"", r#""e5 | \"\u3000\"""#),
        ("12e5 #\u{2028}", r#""e5 #\u2028""#),
        // An interpolation slot is lexed on its own.
        (r#""\(12e5)""#, r#""e5""#),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "", &["-n"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        let want = format!("lexer: invalid input text {text}");
        assert!(err.contains(&want), "{filter}: {err}");
    }
    // A mantissa out of range is refused for its range first, as yq converts the token it has
    // taken before it lexes on.
    for (filter, token) in [
        ("99999999999999999999e5", "99999999999999999999"),
        ("[-99999999999999999999e5]", "-99999999999999999999"),
        ("1 -99999999999999999999e5", "-99999999999999999999"),
        ("to_json(99999999999999999999e5)", "99999999999999999999"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "", &["-n"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        let want = format!("strconv.ParseInt: parsing \"{token}\": value out of range");
        assert!(err.contains(&want), "{filter}: {err}");
    }
    Ok(())
}

#[test]
fn test_exponent_after_one_nonzero_digit_is_read_9084() -> Result<()> {
    let filter = "[1e5, 9e5, 1.5e5, 1.0e5, 1E5, 1e+5, 1e-5, 1e05, -1e5, 1.50e2, 12.5]";
    let (out, code) = run_yq_stdin(filter, "", &["-n", "-o=json", "-I=0"])?;
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        out.trim_end(),
        "[1e5,9e5,1.5e5,1.0e5,1E5,1e+5,1e-5,1e05,-1e5,1.50e2,12.5]"
    );
    // `.a.12e5` is a path: the key `12e5`.
    let (out, code) = run_yq_stdin(".a.12e5", "", &["-n"])?;
    assert_eq!((out.trim_end(), code), ("null", 0));
    // A document number is not a filter literal.
    let (out, code) = run_yq_stdin(".a", "a: 12e5\n", &[])?;
    assert_eq!((out.trim_end(), code), ("12e5", 0));
    Ok(())
}

/// `--jq-extensions` reads the jq spelling, as it reads `1.` (#5452); jq 1.7.1 reads `12e5` as
/// `1.2E+6`, and jq mode is unchanged.
#[test]
fn test_jq_spelling_under_jq_extensions_and_jq_mode_9084() -> Result<()> {
    let (out, code) = run_yq_stdin("[12e5, 0.5e5] | length", "", &["-n", "--jq-extensions"])?;
    assert_eq!((out.trim_end(), code), ("2", 0));
    let (out, code) = run_jq_stdin("[12e5, 0.5e5, 012e5] | add", "null", &[])?;
    assert_eq!((out.trim_end(), code), ("2450000", 0));
    Ok(())
}
