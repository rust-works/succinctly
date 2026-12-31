//! #10056: text holding a Unicode line break or a control character reads back as itself.
//!
//! Values are written as yq v4.53.3 writes them. A flow mapping's key is the same key as yq's,
//! which it writes in `? ` syntax.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;

/// Runs `succinctly yq` over `input` with the environment variable `V` set to `text`.
fn yq(args: &[&str], input: &str, text: &str) -> Result<String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .env("V", text)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input.as_bytes())?;
    let out = child.wait_with_output()?;
    assert!(out.status.success(), "{args:?} {input:?} {text:?}");
    Ok(String::from_utf8(out.stdout)?)
}

/// Writes `text` with `filter`, checks the output, and checks that `read` finds `text` in it.
fn check(filter: &str, input: &str, text: &str, want: &str, read: &str) -> Result<()> {
    let written = yq(&[filter], input, text)?;
    assert_eq!(written, want, "{filter} {input:?} {text:?}");
    let same = format!("{read} == strenv(V)");
    assert_eq!(yq(&[&same], &written, text)?, "true\n", "{written:?}");
    Ok(())
}

#[test]
fn a_nel_in_a_single_quoted_value_is_escaped_10056() -> Result<()> {
    for (text, quoted) in [
        ("x\u{85}y", r#""x\Ny""#),
        ("\u{85}y", r#""\Ny""#),
        ("x\u{85}", r#""x\N""#),
        ("x \u{85}y", r#""x \Ny""#),
    ] {
        for (filter, input, before, after, read) in [
            (".a = strenv(V)", "a: 'q'\n", "a: ", "\n", ".a"),
            (".a = strenv(V)", "{a: 'q'}\n", "{a: ", "}\n", ".a"),
            (".[0] = strenv(V)", "- 'q'\n", "- ", "\n", ".[0]"),
            (".[0] = strenv(V)", "['q']\n", "[", "]\n", ".[0]"),
            (".a = strenv(V)", "a: !!str 'q'\n", "a: !!str ", "\n", ".a"),
            (
                ".a style=\"single\" | .a = strenv(V)",
                "a: 1\n",
                "a: ",
                "\n",
                ".a",
            ),
        ] {
            let want = format!("{before}{quoted}{after}");
            check(filter, input, text, &want, read)?;
        }
    }
    Ok(())
}

#[test]
fn a_flow_key_with_a_line_break_reads_back_10056() -> Result<()> {
    for (text, quoted) in [
        ("x\u{85}y", r#""x\Ny""#),
        ("\u{85}y", r#""\Ny""#),
        ("\u{2028}y", r#""\Ly""#),
        ("x\u{2028}", r#""x\L""#),
        ("x \u{2029}y", r#""x \Py""#),
        ("x\ny", r#""x\ny""#),
        ("\u{7}\n\u{2028}b", r#""\a\n\Lb""#),
    ] {
        let want = format!("{{a: 1, {quoted}: 1}}\n");
        check(".[strenv(V)] = 1", "{a: 1}\n", text, &want, "(keys | .[1])")?;
        let want = format!("{{b: {{a: 1, {quoted}: 1}}}}\n");
        check(
            ".b[strenv(V)] = 1",
            "{b: {a: 1}}\n",
            text,
            &want,
            "(.b | keys | .[1])",
        )?;
    }
    // A single-quoted key of the source, which spans lines there behind its `? `.
    check(
        ".b = 3",
        "{? 'x\u{2028}y' : 1, b: 2}\n",
        "x\u{2028}y",
        "{\"x\\Ly\": 1, b: 3}\n",
        "(keys | .[0])",
    )
}

/// What already read back is written as before.
#[test]
fn other_text_keeps_its_spelling_10056() -> Result<()> {
    for (text, value, key) in [
        ("x\u{2028}y", "'x\u{2028}  y'", "\"x\\Ly\""),
        ("x y", "'x y'", "x y"),
        ("it's", "'it''s'", "it's"),
        ("x\ty", "\"x\\ty\"", "\"x\\ty\""),
        ("caf\u{e9}", "'caf\u{e9}'", "caf\u{e9}"),
        ("a: b", "'a: b'", "'a: b'"),
    ] {
        check(
            ".a = strenv(V)",
            "a: 'q'\n",
            text,
            &format!("a: {value}\n"),
            ".a",
        )?;
        let want = format!("{{a: 1, {key}: 1}}\n");
        check(".[strenv(V)] = 1", "{a: 1}\n", text, &want, "(keys | .[1])")?;
    }
    Ok(())
}
