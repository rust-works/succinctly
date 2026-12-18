//! #9100: `from_yaml` reads the first document alone, as yq does, so an error in a later one is
//! not raised, unless go-yaml's scanner fails on the first token it reads past the first document
//! (an unclosed quote, a tab, `@`, `%`, a backtick, a block collection on a `---` line). The rows
//! are yq v4.53.3's answers to `strenv(V) | from_yaml` with `-n -o=json -I0`.

use std::process::Command;

use anyhow::Result;

/// (text, yq's output): later documents that yq never reads.
#[rustfmt::skip]
const READ: &[(&str, &str)] = &[
    ("a\n--- !t [", "\"a\"\n"),
    ("a\n--- !t [\n---\n[", "\"a\"\n"),
    ("a\n--- !t \"ok\"", "\"a\"\n"),
    ("a\n--- !t \"ok\"\n---\n[", "\"a\"\n"),
    ("a\n--- !t \"x: y\"", "\"a\"\n"),
    ("a\n--- !t \"x: y\"\n---\n[", "\"a\"\n"),
    ("a\n--- !t 'x: y'", "\"a\"\n"),
    ("a\n--- !t 'x: y'\n---\n[", "\"a\"\n"),
    ("a\n--- !t b #c: d", "\"a\"\n"),
    ("a\n--- !t b #c: d\n---\n[", "\"a\"\n"),
    ("a\n--- !t \"a\" #: b", "\"a\"\n"),
    ("a\n--- !t \"a\" #: b\n---\n[", "\"a\"\n"),
    ("a\n--- !t b", "\"a\"\n"),
    ("a\n--- !t b\n---\n[", "\"a\"\n"),
    ("a\n--- !t {a: 1}", "\"a\"\n"),
    ("a\n--- !t |", "\"a\"\n"),
    ("a\n--- !t |\n---\n[", "\"a\"\n"),
    ("a\n--- !t -x", "\"a\"\n"),
    ("a\n--- !t -x\n---\n[", "\"a\"\n"),
    ("a\n--- !t ?x", "\"a\"\n"),
    ("a\n--- !t ?x\n---\n[", "\"a\"\n"),
    ("a\n---\n&a : x", "\"a\"\n"),
    ("a\n...\n&a : x", "\"a\"\n"),
    ("a\n---\n!t [", "\"a\"\n"),
    ("a\n...\n!t [", "\"a\"\n"),
    ("a\n---\n&a |9", "\"a\"\n"),
    ("a\n...\n&a |9", "\"a\"\n"),
    ("a\n---\n!t \"ok\"", "\"a\"\n"),
    ("a\n...\n!t \"ok\"", "\"a\"\n"),
    ("a\n---\n!t b: [", "\"a\"\n"),
    ("a\n...\n!t b: [", "\"a\"\n"),
    ("a\n---\n!t -x", "\"a\"\n"),
    ("a\n...\n!t -x", "\"a\"\n"),
    ("a\n---\n!t &a - x", "\"a\"\n"),
    ("a\n...\n!t &a - x", "\"a\"\n"),
    ("a\n---\n!t", "\"a\"\n"),
    ("a\n...\n!t", "\"a\"\n"),
    ("a\n---\n&a #c", "\"a\"\n"),
    ("a\n...\n&a #c", "\"a\"\n"),
    ("a\n---\n!t ?x", "\"a\"\n"),
    ("a\n...\n!t ?x", "\"a\"\n"),
    ("a\n---\n!t 'ok'", "\"a\"\n"),
    ("a\n...\n!t 'ok'", "\"a\"\n"),
    ("a\n---\nb: [", "\"a\"\n"),
    ("a\n---\nb: {c: 1,\n d: 2}, ,x", "\"a\"\n"),
    ("a\n---\n\"ok\"", "\"a\"\n"),
    ("a\n---\n[", "\"a\"\n"),
    ("a\n---\n{", "\"a\"\n"),
    ("a\n---\n]", "\"a\"\n"),
    ("a\n---\n,x", "\"a\"\n"),
    ("a\n---\nb: 1\n c: 2", "\"a\"\n"),
    ("a\n---\n*nope", "\"a\"\n"),
    ("a\n---\nb: *nope", "\"a\"\n"),
    ("a\n---\na: b: c", "\"a\"\n"),
    ("a\n---\n- x\ny", "\"a\"\n"),
    ("a\n---\n|\n  y\nz", "\"a\"\n"),
    ("a\n---\n[1] x", "\"a\"\n"),
    ("a\n---\n\"a\" b", "\"a\"\n"),
    ("a\n---\nx\n@", "\"a\"\n"),
    ("a\n---\nk: v\n@", "\"a\"\n"),
    ("a\n---\nb: \"\n", "\"a\"\n"),
    ("a\n---\n{a: 1}}", "\"a\"\n"),
    ("a\n---\n?", "\"a\"\n"),
    ("a\n---\n: x", "\"a\"\n"),
    ("a\n---\n- [", "\"a\"\n"),
    ("a\n---\nkey:\n - [", "\"a\"\n"),
    ("a\n---\nok\n---\n[", "\"a\"\n"),
    ("a\n---\nb: 1", "\"a\"\n"),
    ("a\n---\nb", "\"a\"\n"),
    ("a\n---\n!!int x", "\"a\"\n"),
    ("a\n---\n&a\n- *a", "\"a\"\n"),
    ("a\n---\n#only", "\"a\"\n"),
    ("a\n---\n   [", "\"a\"\n"),
    ("a\n---\n  b: [", "\"a\"\n"),
    ("a\n---\n>+1\n x", "\"a\"\n"),
    ("a\n...\nb: [", "\"a\"\n"),
    ("a\n...\nb: {c: 1,\n d: 2}, ,x", "\"a\"\n"),
    ("a\n...\n\"ok\"", "\"a\"\n"),
    ("a\n...\n[", "\"a\"\n"),
    ("a\n...\n{", "\"a\"\n"),
    ("a\n...\n]", "\"a\"\n"),
    ("a\n...\n,x", "\"a\"\n"),
    ("a\n...\nb: 1\n c: 2", "\"a\"\n"),
    ("a\n...\n*nope", "\"a\"\n"),
    ("a\n...\nb: *nope", "\"a\"\n"),
    ("a\n...\na: b: c", "\"a\"\n"),
    ("a\n...\n- x\ny", "\"a\"\n"),
    ("a\n...\n|\n  y\nz", "\"a\"\n"),
    ("a\n...\n[1] x", "\"a\"\n"),
    ("a\n...\n\"a\" b", "\"a\"\n"),
    ("a\n...\nx\n@", "\"a\"\n"),
    ("a\n...\nk: v\n@", "\"a\"\n"),
    ("a\n...\nb: \"\n", "\"a\"\n"),
    ("a\n...\n{a: 1}}", "\"a\"\n"),
    ("a\n...\n?", "\"a\"\n"),
    ("a\n...\n: x", "\"a\"\n"),
    ("a\n...\n- [", "\"a\"\n"),
    ("a\n...\nkey:\n - [", "\"a\"\n"),
    ("a\n...\nok\n---\n[", "\"a\"\n"),
    ("a\n...\nb: 1", "\"a\"\n"),
    ("a\n...\nb", "\"a\"\n"),
    ("a\n...\n!!int x", "\"a\"\n"),
    ("a\n...\n&a\n- *a", "\"a\"\n"),
    ("a\n...\n#only", "\"a\"\n"),
    ("a\n...\n   [", "\"a\"\n"),
    ("a\n...\n  b: [", "\"a\"\n"),
    ("a\n...\n>+1\n x", "\"a\"\n"),
];

/// Texts yq refuses, because the first token after the first document does not scan.
#[rustfmt::skip]
const REFUSED: &[&str] = &[
    "a\n---\n\"unterm",
    "a\n---\n'unterm",
    "a\n---\n@x",
    "a\n---\n%x",
    "a\n---\n`x",
    "a\n---\n\tb: 1",
    "a\n---\n&",
    "a\n---\n!<x",
    "a\n---\n| x\n  y",
    "a\n---\n\"\\z\"",
    "a\n...\n\"p\n---\nq\"",
    "a\n...\n\"unterm",
    "a\n...\n'unterm",
    "a\n...\n@x",
    "a\n...\n%x",
    "a\n...\n`x",
    "a\n...\n\tb: 1",
    "a\n...\n&",
    "a\n...\n!<x",
    "a\n...\n| x\n  y",
    "a\n...\n\"\\z\"",
    "a\n--- b: [",
    "a\n--- b: {c: 1,\n d: 2}, ,x",
    "a\n--- b: 1\n c: 2",
    "a\n--- b: *nope",
    "a\n--- a: b: c",
    "a\n--- - x\ny",
    "a\n--- k: v\n@",
    "a\n--- b: \"\n",
    "a\n--- ?",
    "a\n--- : x",
    "a\n--- - [",
    "a\n--- key:\n - [",
    "a\n--- b: 1",
    "a\n---   b: [",
    "a\n...\n# c\n\"p\n---\nq\"",
    "a: 1\n--- b: [",
    "a: 1\n--- b: {c: 1,\n d: 2}, ,x",
    "a: 1\n--- b: 1\n c: 2",
    "a: 1\n--- b: *nope",
    "a: 1\n--- a: b: c",
    "a: 1\n--- - x\ny",
    "a: 1\n--- k: v\n@",
    "a: 1\n--- b: \"\n",
    "a: 1\n--- ?",
    "a: 1\n--- : x",
    "a: 1\n--- - [",
    "a: 1\n--- key:\n - [",
    "a: 1\n--- b: 1",
    "a: 1\n---   b: [",
    "a\n--- &a : x",
    "a\n--- &a : x\n---\n[",
    "a\n--- !t - x",
    "a\n--- !t - x\n---\n[",
    "a\n--- &a ? [",
    "a\n--- &a ? [\n---\n[",
    "a\n--- &a \"q",
    "a\n--- &a \"q\n---\n[",
    "a\n--- !t `x",
    "a\n--- !t `x\n---\n[",
    "a\n---\n!t - x",
    "a\n...\n!t - x",
    "a\n---\n&a - x",
    "a\n...\n&a - x",
    "a\n---\n*a - x",
    "a\n...\n*a - x",
    "a\n---\n!t -",
    "a\n...\n!t -",
    "a\n---\n!t ? x",
    "a\n...\n!t ? x",
    "a\n---\n&a ? [",
    "a\n...\n&a ? [",
    "a\n---\n&a \"q",
    "a\n...\n&a \"q",
    "a\n---\n!t `x",
    "a\n...\n!t `x",
    "a\n---\n!t @x",
    "a\n...\n!t @x",
    "a\n---\n&a 'q",
    "a\n...\n&a 'q",
];

fn from_yaml(text: &str) -> Result<(String, Option<i32>)> {
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-n", "-o=json", "-I0", "strenv(V) | from_yaml"])
        .env("V", text)
        .output()?;
    Ok((
        String::from_utf8_lossy(&output.stdout).into_owned(),
        output.status.code(),
    ))
}

#[test]
fn a_later_document_that_yq_never_reads_is_not_an_error_9100() -> Result<()> {
    for &(text, expected) in READ {
        assert_eq!(
            from_yaml(text)?,
            (expected.to_string(), Some(0)),
            "{text:?}"
        );
    }
    Ok(())
}

#[test]
fn a_first_token_that_does_not_scan_is_still_an_error_9100() -> Result<()> {
    for &text in REFUSED {
        assert_eq!(from_yaml(text)?, (String::new(), Some(1)), "{text:?}");
    }
    Ok(())
}

/// An error in the first document is the answer, however many documents follow.
#[test]
fn an_error_in_the_first_document_is_still_an_error_9100() -> Result<()> {
    for text in [
        "[1,\n---\nb",
        "a: [\n---\nb",
        "{a: 1\n---\nb",
        "a: b: c\n---\nb",
    ] {
        assert_eq!(from_yaml(text)?, (String::new(), Some(1)), "{text:?}");
    }
    Ok(())
}

/// A control character in a later document is yq's error while its reader has loaded it: go-yaml
/// checks them per 512-byte chunk, and its scanner loads only the chunk holding the first token after
/// the marker (everything, when only comments follow). Counted from the marker line, so a 3-byte first
/// document puts the boundary at byte 512 of the later text. Rows are yq v4.53.3's answers.
#[test]
fn a_control_character_in_the_chunk_the_scanner_loads_is_still_an_error_9100() -> Result<()> {
    let far = |n: usize| format!("aa\n---\nb: c\n# {}\u{1}", "x".repeat(n));
    let refused = [
        "a\n---\n# \u{1}".to_string(),
        "a\n...\n# c \u{7}".to_string(),
        "a\n---\nb: \u{1}".to_string(),
        "a\n---\nb: \"x\u{1}\"".to_string(),
        "a\n---\nb: [\u{1}".to_string(),
        format!("a\n---\n# {}\u{1}", "x".repeat(600)),
        far(498),
        far(500),
    ];
    for text in &refused {
        assert_eq!(from_yaml(text)?, (String::new(), Some(1)), "{text:?}");
    }
    assert_eq!(from_yaml(&far(501))?, ("\"aa\"\n".to_string(), Some(0)));
    assert_eq!(from_yaml(&far(600))?, ("\"aa\"\n".to_string(), Some(0)));
    Ok(())
}
