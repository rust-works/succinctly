//! String builtins of an alias node in a write keep the anchor's value (#8519).
//!
//! yq v4.53.3 applies them to the alias node's own text, the anchor's name, and writes what that gives
//! over the data: `.t |= trim` over `w: &w " ab"` / `t: *w` writes `w`. That is refused under ADR-0018 rule
//! 4(b) and recorded in `limitations.md`. Each row's comment is yq's answer.

use crate::{run_yq_file, run_yq_stdin_with_stderr};
use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

const DOC: &str = "w: &w \" ab\"\nt: *w\na: &x [1, 2]\nb: *x\nc: z\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
fn a_write_keeps_the_anchors_value_8519() -> Result<()> {
    for (filter, want) in [
        (r#".t |= sub("a"; "q") | .t"#, r#"" qb""#),  // "w"
        (".t |= trim | .t", r#""ab""#),               // "w"
        (".t |= upcase | .t", r#"" AB""#),            // "W"
        (".t |= downcase | .t", r#"" ab""#),          // "w"
        (r#".t |= split("a") | .t"#, r#"[" ","b"]"#), // ["w"]
        (r#".t |= test("ab") | .t"#, "true"),         // false
        ("with(.t; . |= trim) | .t", r#""ab""#),      // "w"
        (
            r#".t |= match("ab") | .t"#,
            r#"{"string":"ab","offset":1,"length":2,"captures":[]}"#,
        ), // " ab"
        (r#".t |= match("w") | .t"#, r#"" ab""#),     // the match object for "w"
        (".c = (.t | trim) | .c", r#""ab""#),         // "w"
        (r#".c = (.t | sub("a"; "q")) | .c"#, r#"" qb""#), // "w"
        (r#".c = (.t | test("ab")) | .c"#, "true"),   // false
        (r#".c = (.t | split("a")) | .c"#, r#"[" ","b"]"#), // ["w"]
        (r#".c = (.t | capture("(?P<k>ab)")) | .c"#, r#"{"k":"ab"}"#), // "z"
        (".c += (.t | trim) | .c", r#""zab""#),       // "zw"
        (".t as $v | .c = ($v | trim) | .c", r#""ab""#), // "w"
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let got = (out.trim_end(), err.as_str(), code);
        assert_eq!(got, (want, "", 0), "{filter}");
    }
    Ok(())
}

/// The anchor holds a sequence, so the builtin refuses it and `-i` leaves the file alone. yq writes
/// `X` over `b`, and `X`, `x` and `y` to `c`.
#[test]
fn an_alias_of_a_collection_is_refused_8519() -> Result<()> {
    for filter in [
        ".b |= upcase",
        ".c = (.b | upcase)",
        ".c = (.b | trim)",
        r#".c = (.b | sub("x"; "y"))"#,
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(DOC.as_bytes())?;
        let (out, code) = run_yq_file(filter, file.path().to_str().unwrap(), &["-i"])?;
        let after = std::fs::read_to_string(file.path())?;
        assert_eq!(
            (out.as_str(), code, after.as_str()),
            ("", 1, DOC),
            "{filter}"
        );
    }
    Ok(())
}
