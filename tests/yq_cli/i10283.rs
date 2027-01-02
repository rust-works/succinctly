//! #10283: yq raises for a literal regex pattern or flags it refuses over an empty stream too.
//! Expected output is captured from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

const INPUT: &str = "items:\n  - name: a\nq: []\ns: abc\n";
const BRACKET: &str = "error parsing regexp: missing closing ]: `[`";
const PARAMS: &str = "unrecognised match params";

#[test]
fn test_bad_literal_regex_raises_over_an_empty_stream_10283() -> Result<()> {
    for (filter, message) in [
        (r#".q[] | test("[")"#, BRACKET),
        (r#".q[] | match("[")"#, BRACKET),
        (r#".q[] | capture("[")"#, BRACKET),
        (r#".q[] | sub("["; "x")"#, BRACKET),
        (r#".q[] | sub("["; .b)"#, BRACKET),
        (r#".q[] | sub("["; "x"; "zz")"#, BRACKET),
        (r#".q[] | test("["; "g")"#, BRACKET),
        (
            r#".q[] | test("a**")"#,
            "invalid nested repetition operator: `**`",
        ),
        // The flags are read before the pattern.
        (
            r#".q[] | test("["; "gxz")"#,
            "unrecognised match params 'xz'",
        ),
        (r#".q[] | match("a"; "x")"#, PARAMS),
        (
            r#".q[] | capture("a"; "i")"#,
            "'i' is not a valid option for match",
        ),
        (
            r#".items[] | select(.name == "zz") | .name | test("[")"#,
            BRACKET,
        ),
        (r#".q[] | .x | test("[") | not"#, BRACKET),
        (r#".q[] | match("[").string"#, BRACKET),
        (r#".q[] | (1, test("["))"#, BRACKET),
        (r#".q[] | (1 == test("["))"#, BRACKET),
        (r#".q[] | (test("[") + 1)"#, BRACKET),
        (r#".q[] | {"a": test("[")}"#, BRACKET),
        (r#".q[] | {(test("[")): 1}"#, BRACKET),
        (r#""[" as $p | .q[] | test($p)"#, BRACKET),
        (r#"1 + (.q[] | test("["))"#, BRACKET),
        (r#"[.q[] | test("[")]"#, BRACKET),
        (r#".s |= (select(. == "zz") | sub("["; "x"))"#, BRACKET),
        (r#".s = (.q[] | test("["))"#, BRACKET),
        (r#"del(.q[] | test("["))"#, BRACKET),
    ] {
        let (output, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &[])?;
        assert_eq!((output.as_str(), code), ("", 1), "{filter}");
        assert!(stderr.contains(message), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn test_regex_yq_does_not_read_over_an_empty_stream_10283() -> Result<()> {
    for (filter, expected) in [
        (r#".q[] | test("a+")"#, ""),
        (r#".q[] | test("a"; "g")"#, ""),
        (r#".q[] | sub("a"; "x"; "zz")"#, ""),
        (".q[] | test(.b)", ""),
        (".q[] | test(5)", ""),
        (r#".q[] | select(test("["))"#, ""),
        (r#".q[] | select(.x | test("["))"#, ""),
        (r#".q[] | [test("[")]"#, "[]\n"),
        (r#".q[] | (false and test("["))"#, "false\n"),
        (r#".q[] | (true or test("["))"#, "true\n"),
        (r#".q[] | (1 // test("["))"#, "1\n"),
        (r#".q[] | (. + test("["))"#, ""),
        (r#".q[] | {(.a): test("[")}"#, ""),
        (r#".q | map(test("["))"#, "[]\n"),
        // yq's lexer joins the bracket to the argument, whose text is then empty.
        (r#".q[] | test("[")[0]"#, ""),
        (r#".q[] | match("[")["string"] | 1"#, "1\n"),
        (r#""[" as $p | .q[] | test($p)[0]"#, ""),
        (r#".q[] | test("a"; "x")[0]"#, ""),
        (r#".q[] |= test("[")"#, INPUT),
        (r#"(.q[] | select(test("["))) = 3"#, INPUT),
        (r#"del(.q[] | select(test("[")))"#, INPUT),
    ] {
        let (output, code) = run_yq_stdin(filter, INPUT, &[])?;
        assert_eq!((output.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_in_place_keeps_the_file_10283() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    file.write_all(INPUT.as_bytes())?;
    let path = file.path().to_string_lossy().into_owned();
    let filter = r#".items[] | select(.name == "zz") | .name | test("[")"#;
    assert_eq!(run_yq_file(filter, &path, &["-i"])?.1, 1);
    assert_eq!(std::fs::read_to_string(&path)?, INPUT);
    Ok(())
}
