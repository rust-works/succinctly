//! #9235: `load` of a file with nothing in it answered `empty input`, where yq reads an empty
//! document. Every row was captured from yq v4.53.3.

use std::process::{Command, Stdio};

use anyhow::Result;

/// `succinctly yq args... expr` over `t.yaml` (`a: 1`, `x: 2 # k`), with `f.yaml` holding `contents`.
fn run(contents: &[u8], args: &[&str], expr: &str) -> Result<(String, i32)> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("f.yaml"), contents)?;
    std::fs::write(dir.path().join("t.yaml"), "a: 1\nx: 2 # k\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .arg(expr)
        .arg("t.yaml")
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
    ))
}

#[test]
fn an_empty_loaded_file_is_an_empty_document_9235() -> Result<()> {
    for contents in [&b""[..], b"\xef\xbb\xbf"] {
        for (expr, expected) in [
            ("load(\"f.yaml\") | tag", "!!null\n"),
            ("load(\"f.yaml\") | kind", "scalar\n"),
            ("load(\"f.yaml\") | length", "0\n"),
            ("load(\"f.yaml\") // 1", "1\n"),
            ("load(\"f.yaml\") | .a", "null\n"),
            (". * load(\"f.yaml\")", "a: 1\nx: 2 # k\n"),
        ] {
            assert_eq!(
                run(contents, &[], expr)?,
                (expected.to_string(), 0),
                "{contents:?} {expr}"
            );
        }
        assert_eq!(
            run(contents, &["-o=json", "-I0"], ".x = load(\"f.yaml\")")?,
            ("{\"a\":1,\"x\":null}\n".to_string(), 0),
            "{contents:?}"
        );
    }
    Ok(())
}

/// Printed alone it is an empty line, not `null`. (For a file holding only the mark, yq prints
/// the mark back as a comment instead.)
#[test]
fn an_empty_loaded_file_prints_an_empty_line_9235() -> Result<()> {
    assert_eq!(run(b"", &[], "load(\"f.yaml\")")?, ("\n".to_string(), 0));
    assert_eq!(
        run(b"", &[], ".x = load(\"f.yaml\")")?,
        ("a: 1\nx: # k\n".to_string(), 0)
    );
    Ok(())
}
