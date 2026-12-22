//! #9272: the remaining later-document `from_yaml` cases from #9243:
//! 1. a tab after spaces at the start of a block-context line (including after U+0085/U+2028/U+2029)
//!    is refused by go-yaml rather than treated as separation;
//! 2. a `DocumentStartBelowBlockScalar` refusal past the first document asks
//!    `next_document_token_scans` instead of checking only the first line at `offset`;
//! 3. inside a flow opener (`[` or `{`), go-yaml still scans `%` at column 0 as a directive and
//!    refuses `|`/`>`.
//!
//! Every row is verified live against yq v4.53.3 (`strenv(V) | from_yaml` with `-n -o=json -I0`).

use std::process::Command;

use anyhow::Result;

/// Texts whose first document yq answers with (`"a"`).
#[rustfmt::skip]
const READ: &[&str] = &[
    // Two markers before `--- |`: go-yaml stops before `@x` past the block scalar.
    "a\n---\n--- |\n x\n@x",
    "a\n...\n--- |\n x\n@x",
    "a\n---\n--- |\n\n@x",
    "a\n---\n\u{2028}--- |\n x\n@x\n",
    // A multi-line quoted scalar below a later document's `--- |` scans as the second token.
    "a\n--- |\n x\n# c\n\"q\nr\"",
    "a\n--- |\n x\n# c\n'q\nr'",
    "a\n--- |\n x\n\"q\nr\"",
    "a\n--- |\n x\n# c\n\"q\nr\": 1",
    "a\n--- |\n\n\"q\nr\"",
    // A column-0 directive inside a flow collection scans as a directive token.
    "a\n--- [\n%TAG ! x\n",
    "a\n--- [\n%TAG ! x\n]",
    "a\n--- [\n%YAML 1.2\n",
    "a\n--- {\n%TAG ! x\n",
    "a\n--- [\n# c\n%TAG ! x\n",
    "a\n--- [\u{2028}%TAG ! x\n",
    "a\n--- [\n\u{85}%TAG ! x\n",
    "a\n--- [\n\u{2029}%TAG ! x\n",
    "a\n--- [\r\n%TAG ! x\r\n",
    "a\n--- [\u{2028}\tx\n",
    // Past Unicode breaks: directives and three markers before a tab.
    "a\n---\n\u{2028}%TAG ! x\n",
    "a\n--- \"a\"\n\u{2028}%TAG ! x\n",
    "a\n---\n---\n---\n\u{2028} \tx",
    "a\n---\n---\n---\n \tx",
];

/// Texts yq refuses.
#[rustfmt::skip]
const REFUSED: &[&str] = &[
    // A tab at the start of a block-context line, behind spaces or Unicode line breaks too.
    "a\n---\n\u{2028} \tx",
    "a\n---\n\u{85} \tx",
    "a\n---\n\u{2029} \tx",
    "a\n---\n \tx",
    "a\n---\n\u{2028}\n \tx",
    "a\n---\n\u{2028} \t\n",
    "a\n---\n \t\n",
    "a\n---\n\t[",
    "a\n---\n\t{",
    "a\n---\n \t[",
    "a\n---\n---\n\u{2028} \tx",
    "a\n---\n---\n \tx",
    "a\n---\n\u{2028}# c\n@x\n",
    "a\n--- \"a\"\n# c\n\u{2028} \t# c\nx\n",
    // Below a later document's `--- |`, an invalid second token or block-scalar tab is refused.
    "a\n--- |\n x\n# c\n@x",
    "a\n--- |\n x\n# c\n\"q",
    "a\n--- |\n x\n# c\n\"q\\zr\"",
    "a\n--- |\n x\n# c\n\"q\n---\nr\"",
    "a\n---\n--- |\n x\n\tc",
    // First-document `--- |` refusals whose tail fails to scan or parse.
    "--- |\n\n@x\n",
    "--- |\n\n\"q\nr\": 1\n",
    "\u{feff}---\n--- |\n x\n@x\n",
    // Inside a flow collection, non-column-0 `%`, bad directives, and `|`/`>` fail to scan.
    "a\n--- [\n%foo\n",
    "a\n--- [\n%TAG ! %C3\n",
    "a\n--- [\n %TAG ! x\n",
    "a\n--- [\n\t%TAG ! x\n",
    "a\n--- [%TAG ! x\n",
    "a\n--- {\n %TAG ! x\n",
    "a\n--- [\u{2028} %TAG ! x\n",
    "a\n--- [\n|\n x\n",
    "a\n--- [|\n",
    "a\n--- [>\n",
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
fn later_document_texts_that_yq_reads_9272() -> Result<()> {
    for &text in READ {
        assert_eq!(
            yq(&["strenv(V) | from_yaml"], text)?,
            ("\"a\"\n".to_string(), Some(0)),
            "{text:?}"
        );
    }
    // First-document `--- |` (and BOM-prefixed empty first doc) with a multi-line quoted tail.
    assert_eq!(
        yq(&["strenv(V) | from_yaml"], "--- |\n\n\"q\nr\"\n")?,
        ("\"\"\n".to_string(), Some(0))
    );
    assert_eq!(
        yq(
            &["strenv(V) | from_yaml"],
            "\u{feff}---\n--- |\n x\n\"q\nr\"\n"
        )?,
        ("null\n".to_string(), Some(0))
    );
    Ok(())
}

#[test]
fn later_document_texts_that_yq_refuses_9272() -> Result<()> {
    for &text in REFUSED {
        assert_eq!(
            yq(&["strenv(V) | from_yaml"], text)?,
            (String::new(), Some(1)),
            "{text:?}"
        );
    }
    Ok(())
}
