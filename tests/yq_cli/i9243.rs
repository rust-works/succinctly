//! #9243: behind a scalar, property or alias, go-yaml's scanner reads one token past the first
//! one of a later document, and a `%TAG` prefix's escapes have to spell UTF-8. The rows are yq
//! v4.53.3's answers to `strenv(V) | from_yaml` with `-n -o=json -I0`.

use std::process::Command;

use anyhow::Result;

/// Texts whose first document yq answers with.
#[rustfmt::skip]
const READ: &[&str] = &[
    // A tab in front of a marker's successor, inside a block scalar, or on a comment under one.
    "a\n--- \"b\"\n...\n\tc",
    "a\n--- |\n x\n \tc",
    "a\n--- b\n# c\n\t# c\nc",
    // A quoted scalar with no `:` behind it opens no mapping, and may run over lines in a `[`.
    "a\n--- \"b\" x: 1",
    "a\n---\n[\n \"q\n r\"",
    // A tab in front of the comment that ends a plain scalar, a tag's `%XX`, and a block scalar
    // whose leading blank line is wider than its content, which ends it early.
    "a\n--- b\n\t# c\n]",
    "a\n...\n!t%41 x",
    "a\n---\n|\n   \n  x\n@x",
    // A `:` that starts its own line is no key, and a comment ends a plain scalar.
    "a\n--- b\n: 1",
    "a\n--- b\n # c\n: 1",
    "a\n...\nb\n: 1",
    "a\n--- b\n c # x\n d: 1",
    // Nothing past the second token, past a marker, or past two markers' first.
    "a\n--- b\n---\n@x",
    "a\n...\nb: @x",
    "a\n--- !t b\n c: 1",
    "a\n--- !t b\n@x",
    "a\n--- [b]\n@x",
    "a\n...\n---\nb\n c: 1",
    // A quoted scalar over two lines.
    "a\n--- 'b\n c' x",
    "a\n--- \"b\"\n c: 1",
    // The escapes go-yaml reads as UTF-8.
    "a\n...\n%TAG ! %ED%A0%80\n---\n",
];

/// Texts yq refuses.
#[rustfmt::skip]
const REFUSED: &[&str] = &[
    // A plain scalar over two lines is no key.
    "a\n--- b\n  z: 1",
    "a\n--- \u{e9}\n  z: 1",
    "a\n...\nb\nb: x",
    "a\n--- b\n\n c: 1",
    "a\n--- b\n\tc: 1",
    "a\n--- b\n- x: 1",
    // The token behind a scalar, over comment lines too.
    "a\n--- b\n# c\n@x",
    "a\n--- b # c\n@x",
    "a\n--- \"b\" @x",
    "a\n--- \"b\"\n@x",
    "a\n--- \"b\nc\": 1",
    "a\n--- |\n x\n@y",
    // The token behind a property or alias that stands alone on its line.
    "a\n--- &a\n@x",
    "a\n--- !t\n@x",
    "a\n--- *a\n@x",
    // A tab in front of the line behind a finished scalar or property.
    "a\n--- \"b\"\n\tc",
    "a\n--- &a\n\t\nc",
    "a\n--- b #c\n \tc",
    "a\n--- |\n x\n\tc",
    // A tab in a block scalar's indentation, past two markers too.
    "a\n...\n---\n|\n x\n\tc",
    // Behind one of go-yaml's own line breaks: a tab, and the token after a property.
    "a\n---\n\u{2028}\tx",
    "a\n---\n\u{85}&a - x",
    // With the indentation written out, the wide blank line is not it.
    "a\n---\n|2\n   \n  x\n@x",
    // Escapes that spell no UTF-8.
    "a\n...\n%TAG ! %C3\n---\n",
    "a\n...\n%TAG ! %E9\n---\n",
    "%TAG ! %C3\n---\na",
];

fn yq(args: &[&str], text: &str) -> Result<(String, Option<i32>)> {
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-n", "-o=json", "-I0"])
        .args(args)
        .env("V", text)
        .output()?;
    Ok((
        String::from_utf8_lossy(&output.stdout).into_owned(),
        output.status.code(),
    ))
}

#[test]
fn what_the_scanner_never_reaches_is_not_an_error_9243() -> Result<()> {
    for &text in READ {
        assert_eq!(
            yq(&["strenv(V) | from_yaml"], text)?,
            ("\"a\"\n".to_string(), Some(0)),
            "{text:?}"
        );
    }
    Ok(())
}

#[test]
fn the_second_token_of_a_later_document_is_read_9243() -> Result<()> {
    for &text in REFUSED {
        assert_eq!(
            yq(&["strenv(V) | from_yaml"], text)?,
            (String::new(), Some(1)),
            "{text:?}"
        );
    }
    Ok(())
}
