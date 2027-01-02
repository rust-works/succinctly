//! A sequence or map given to `test`/`match`/`capture`/`sub` is read as yq reads it (#10271):
//! the empty pattern (or no flags), except a map written `{}`, which is the text `{}`.
//!
//! Every answer is yq v4.53.3's.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn check(input: &str, cases: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in cases {
        let (out, code) = run_yq_stdin(filter, input, JSON)?;
        assert_eq!((out.trim_end(), code), (*want, 0), "filter={filter}");
    }
    Ok(())
}

#[test]
fn a_container_pattern_is_the_empty_pattern_10271() -> Result<()> {
    let none = r#"{"string":"","offset":0,"length":0,"captures":[]}"#;
    check(
        "abc",
        &[
            ("test([])", "true"),
            (r#"test(["^z"])"#, "true"),
            (r#"test(["z","i"])"#, "true"),
            ("test([1])", "true"),
            (r#"test({"a":1})"#, "true"),
            (r#"match(["^z"])"#, none),
            (r#"match({"a":1})"#, none),
            (r#"capture(["^z"])"#, "{}"),
            (r#"sub(["^z"];"X")"#, r#""XaXbXcX""#),
            (r#"sub({"a":1};"X")"#, r#""XaXbXcX""#),
            (r#"sub([1];"X";"g")"#, r#""abc""#),
        ],
    )
}

#[test]
fn a_map_written_empty_is_its_text_10271() -> Result<()> {
    check(
        "abc",
        &[
            ("test({})", "false"),
            ("test(({}))", "false"),
            ("match({})", ""),
            ("capture({})", ""),
            (r#"sub({};"X")"#, r#""abc""#),
        ],
    )?;
    check(
        "a{}c",
        &[
            ("test({})", "true"),
            (r#"sub({};"X")"#, r#""aXc""#),
            (r#"sub({};"X";"g")"#, r#""ac""#),
        ],
    )
}

#[test]
fn a_container_read_from_the_document_is_the_empty_pattern_10271() -> Result<()> {
    for p in ["[]", "[^z]", "{}", "{a: 1}"] {
        check(
            &format!("{{s: abc, p: {p}}}"),
            &[
                (".p as $p | .s | test($p)", "true"),
                (".s | test(parent | .p)", "true"),
                (r#".s | sub(parent | .p; "X")"#, r#""XaXbXcX""#),
                (r#".s | test("b"; parent | .p)"#, "true"),
            ],
        )?;
    }
    Ok(())
}

#[test]
fn a_container_flags_argument_is_no_flags_10271() -> Result<()> {
    let b = r#"{"string":"b","offset":1,"length":1,"captures":[]}"#;
    check(
        "abcb",
        &[
            (r#"test("b";[])"#, "true"),
            (r#"test("b";["g"])"#, "true"),
            (r#"test("b";{"a":1})"#, "true"),
            (r#"match("b";["g"])"#, b),
            (r#"match("b";["x"])"#, b),
            (r#"capture("(?P<n>b)";["g"])"#, r#"{"n":"b"}"#),
            (r#"test(["a"];[])"#, "true"),
        ],
    )?;
    for filter in [r#"test("b";{})"#, r#"match("b";{})"#] {
        let (_, err, code) = run_yq_stdin_with_stderr(filter, "abcb", JSON)?;
        assert_ne!(code, 0, "filter={filter}");
        assert!(err.contains("unrecognised match params '{}'"), "err={err}");
    }
    Ok(())
}
