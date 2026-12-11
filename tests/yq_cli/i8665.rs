//! `line` and `column` in a front matter that yq reads with no header: after a byte-order mark or
//! under `--header-preprocess=false` it counts every line, and otherwise sets the header aside as
//! in any input (#8665). Expected values are from yq v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const BOM: &str = "\u{feff}";

/// `succinctly yq` over `text` as a file, extracting its front matter.
fn positions(text: &str, extra: &[&str]) -> Result<(String, i32)> {
    let dir = TempDir::new()?;
    let path = dir.path().join("f0.md");
    std::fs::write(&path, text)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "--front-matter=extract", "-o=json", "-I=0"])
        .args(extra)
        .arg("[..|[line,column]]")
        .arg(&path)
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?.trim_end().to_owned(),
        output.status.code().unwrap_or(-1),
    ))
}

#[test]
fn a_header_is_set_aside_from_a_front_matter_as_from_any_input_8665() -> Result<()> {
    for (text, want) in [
        ("--- # c\n# d\nz: 0\n---\nbody\n", "[[1,1],[1,4]]"),
        ("---\n# d\nz: 0\n---\nbody\n", "[[1,1],[1,4]]"),
        ("---\n---\nbody\n", "[[0,0]]"),
        ("---\n# c\n---\nbody\n", "[[0,0]]"),
    ] {
        let (out, code) = positions(text, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{text:?}");
    }
    Ok(())
}

#[test]
fn after_a_byte_order_mark_a_front_matter_counts_every_line_8665() -> Result<()> {
    for (text, want) in [
        ("---\nz: 0\n---\nbody\n", "[[2,1],[2,4]]"),
        ("---\n# c\n---\nb\n", "[[3,1]]"),
        ("---\n---\nbody\n", "[[2,1]]"),
        ("---\n\n---\nbody\n", "[[3,1]]"),
    ] {
        let text = format!("{BOM}{text}");
        let (out, code) = positions(&text, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{text:?}");
    }
    Ok(())
}

#[test]
fn with_no_header_preprocessing_a_front_matter_counts_every_line_8665() -> Result<()> {
    for (text, want) in [
        ("--- # c\n# d\nz: 0\n---\nbody\n", "[[3,1],[3,4]]"),
        ("---\n# d\nz: 0\n---\nbody\n", "[[3,1],[3,4]]"),
        ("---\n---\nbody\n", "[[2,1]]"),
        ("---\n# c\n---\nbody\n", "[[3,1]]"),
    ] {
        let (out, code) = positions(text, &["--header-preprocess=false"])?;
        assert_eq!((out.as_str(), code), (want, 0), "{text:?}");
    }
    Ok(())
}
