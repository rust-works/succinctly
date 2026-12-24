//! #9202: with `--front-matter` and several files, a later file that does not parse (a bad
//! document or a byte-order mark before `--- a: 1`; read as plain YAML since #9209) fails the run
//! after the files before it are evaluated, as a later file that cannot be read does (#9173). `succinctly yq` used to fail
//! before evaluating any file. Every expected output was captured from yq v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

/// Runs `succinctly yq --front-matter=MODE FILTER fm.md SECOND` in a directory holding `fm.md`
/// (front matter plus a body), `bom.md` (a byte-order mark before the header) and `bad.md` (a
/// header that does not parse).
fn run(mode: &str, filter: &str, second: &str) -> Result<(String, i32)> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("fm.md"), "---\na: 1\n---\nbody\n")?;
    std::fs::write(dir.path().join("bom.md"), b"\xEF\xBB\xBF--- a: 1\n")?;
    std::fs::write(dir.path().join("bad.md"), "---\na: [1\n---\nb\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .current_dir(dir.path())
        .arg("yq")
        .arg(format!("--front-matter={mode}"))
        .arg(filter)
        .arg("fm.md")
        .arg(second)
        .stdin(std::process::Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
    ))
}

#[test]
fn a_later_file_that_cannot_be_parsed_leaves_the_earlier_result_9202() -> Result<()> {
    for (mode, filter, want) in [
        ("extract", ".", "---\na: 1\n"),
        ("extract", ".a = 9", "---\na: 9\n"),
        ("process", ".", "---\na: 1\n---\nbody\n"),
        ("process", ".a = 9", "---\na: 9\n---\nbody\n"),
    ] {
        for second in ["bom.md", "bad.md"] {
            let (stdout, code) = run(mode, filter, second)?;
            assert_eq!(stdout, want, "{mode} {filter} {second}");
            assert_eq!(code, 1, "{mode} {filter} {second}");
        }
    }
    Ok(())
}
