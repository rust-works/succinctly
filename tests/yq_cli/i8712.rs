//! #8712: `-p=json` panicked on one value plus a stray `,` or `:` (`{"a":1},`). yq skips at most
//! one of them before each value, and fails after printing the values when one has none behind it.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const ARGS: &[&str] = &["-p=json", "-o=json", "-I=0"];

#[test]
fn one_separator_before_a_value_is_skipped_8712() -> Result<()> {
    for (input, expected) in [
        (",1", "1\n"),
        (":1", "1\n"),
        (" ,1", "1\n"),
        (",\n{\"a\":1}", "{\"a\":1}\n"),
        (",\"s\"", "\"s\"\n"),
        (",true", "true\n"),
        (",null", "null\n"),
        (",{\"a\":1},{\"a\":2}", "{\"a\":1}\n{\"a\":2}\n"),
        ("1\n,\n2", "1\n2\n"),
        ("{\"a\":1} : 2", "{\"a\":1}\n2\n"),
    ] {
        for subcommand in [&[][..], &["--eval-all"][..]] {
            let args = [ARGS, subcommand].concat();
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", input, &args)?;
            assert_eq!(
                (stdout.as_str(), code),
                (expected, 0),
                "{input:?} {subcommand:?}: {stderr}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_repeated_or_trailing_separator_is_an_error_after_the_values_8712() -> Result<()> {
    for (input, printed) in [
        ("1,", "1\n"),
        ("1:", "1\n"),
        ("1,,", "1\n"),
        ("1, ", "1\n"),
        ("\"a\":", "\"a\"\n"),
        ("{},", "{}\n"),
        ("{\"a\":1}:", "{\"a\":1}\n"),
        ("[1],", "[1]\n"),
        ("true,", "true\n"),
        ("1 2,", "1\n2\n"),
        ("1,,2", "1\n"),
        ("1 , , 2", "1\n"),
        ("{\"a\":1}, , {}", "{\"a\":1}\n"),
        (",,1", ""),
        (":,1", ""),
        (",:1", ""),
        (",", ""),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", input, ARGS)?;
        assert_eq!((stdout.as_str(), code), (printed, 1), "{input:?}: {stderr}");
        assert!(!stderr.contains("panicked"), "{input:?}: {stderr}");

        // `--eval-all` reads every value before printing any.
        let args = [ARGS, &["--eval-all"][..]].concat();
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", input, &args)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("", 1),
            "{input:?} --eval-all: {stderr}"
        );
    }
    Ok(())
}
