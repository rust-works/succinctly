//! #9155: the rest of #9100's later-document token scan. How far go-yaml's scanner looks past the
//! first document depends on how many marker lines and directives come before the content. The
//! rows are yq v4.53.3's answers to `strenv(V) | from_yaml` with `-n -o=json -I0`.

use std::process::Command;

use anyhow::Result;

/// Texts whose first document yq answers with.
#[rustfmt::skip]
const READ: &[&str] = &[
    // Two markers: the scanner does not look past a property, or past a `[`.
    "a\n...\n---\n&a - x",
    "a\n...\n---\n*a - x",
    "a\n...\n---\n&a ? [",
    "a\n...\n---\n!t `x",
    "a\n---\n---\n[@x",
    "a\n...\n%YAML 1.2\n&a - x",
    "a\n...\n%YAML 1.2\nb: x",
    "a\n...\n%YAML 1.2\n[@x",
    // Three: it looks at nothing.
    "a\n---\n---\n---\n@x",
    // A byte-order mark in front of the token.
    "a\n---\n\u{feff}[",
    "a\n---\n\u{feff}b: [",
    "a\n---\n--- \u{feff}b: [",
    // A `:` inside a flow collection that a property opens is not a key on the marker line.
    "a\n--- !t {a: 1}\n---\n[",
    "a\n---\n--- !t b: [",
    // Text outside ASCII.
    "a\n---\n--- \u{65e5}\u{672c}: x",
    "a\n---\n[\u{65e5}\u{672c}",
    "a\n...\n\u{65e5}\u{672c}: x",
    "a\n---\n\u{2028}x",
    "a\n---\n\u{2028}\u{2029} \u{85}x",
    "a\n---\n\u{2028}\u{2028}",
    "a\n---\n\u{a0}@x",
    // Directives with a comment, two digits or an escape.
    "a\n...\n%YAML 1.2#c\n---\n",
    "a\n...\n%YAML 2.0\n---\n",
    "a\n...\n%YAML 01.12 # c\n---\n",
    "a\n...\n%TAG !e-_1! tag:x.com,2000:\n---\n",
    "a\n...\n%TAG ! %C3%A9{} #c\n---\n",
    // Already read before #9155.
    "a\n...\nb",
    "\u{feff}a\n...\nb",
];

/// Texts yq refuses.
#[rustfmt::skip]
const REFUSED: &[&str] = &[
    // A quoted token that runs over a marker line.
    "a\n---\n\"q\n---\nz\"",
    // The first token after a `[` or `{`.
    "a\n---\n[@x",
    "a\n---\n[\"q",
    // A block collection on a marker line.
    "a\n---\n--- - x",
    "a\n--- \u{feff}b: [",
    // The first token after two markers.
    "a\n...\n---\n@x",
    "a\n...\n---\n\"q",
    // A line break of go-yaml's in front of the token.
    "a\n---\n\u{2028}@x",
    "a\n---\n\u{2028}\u{2029} \u{85}@x",
    "a\n---\n[\u{2028}@x",
    // Directives go-yaml does not read.
    "a\n...\n%YAML 1.2 x\n---\n",
    "a\n...\n%YAML 1.123\n---\n",
    "a\n...\n%YAML 1.12345678901\n---\n",
    "a\n...\n%TAG ! b c\n---\n",
    "a\n...\n%TAG ! b#c\n---\n",
    "a\n...\n%TAG !e b\n---\n",
    "a\n...\n%TAG ! %C3\n---\n[",
    // Content straight after a directive.
    "a\n...\n%YAML 1.2\n- x",
    "a\n...\n%YAML 1.2\n@x",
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
fn what_the_scanner_never_reaches_is_not_an_error_9155() -> Result<()> {
    for &text in READ {
        assert_eq!(
            from_yaml(text)?,
            ("\"a\"\n".to_string(), Some(0)),
            "{text:?}"
        );
    }
    Ok(())
}

#[test]
fn what_the_scanner_reaches_is_still_an_error_9155() -> Result<()> {
    for &text in REFUSED {
        assert_eq!(from_yaml(text)?, (String::new(), Some(1)), "{text:?}");
    }
    Ok(())
}
