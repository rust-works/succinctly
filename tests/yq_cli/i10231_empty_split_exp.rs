//! #10231: an empty `--split-exp` is no split at all, as in yq v4.53.3, which prints the results (or
//! writes them in place under `-i`) instead of naming a file after the empty string.
//! Expected output is what yq v4.53.3 wrote for `-s ''`.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const INPUT: &str = "a: 1\n---\na: 2\n";

/// Runs `succinctly yq` in a fresh directory holding `a.yml`, returning stdout, the exit code, the
/// names left in the directory and what `a.yml` then holds.
fn run(args: &[&str]) -> Result<(String, Option<i32>, Vec<String>, String)> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("a.yml"), INPUT)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .current_dir(dir.path())
        .output()?;
    let mut names = std::fs::read_dir(dir.path())?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<Result<Vec<_>>>()?;
    names.sort();
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code(),
        names,
        std::fs::read_to_string(dir.path().join("a.yml"))?,
    ))
}

#[test]
fn test_empty_split_exp_prints_every_document() -> Result<()> {
    for args in [
        &["--split-exp", "", ".", "a.yml"][..],
        &["--split-exp=", ".", "a.yml"],
        &["eval-all", "--split-exp", "", ".", "a.yml"],
    ] {
        let (stdout, code, names, kept) = run(args)?;
        assert_eq!((stdout.as_str(), code), (INPUT, Some(0)), "args: {args:?}");
        assert_eq!(names, ["a.yml"], "args: {args:?}");
        assert_eq!(kept, INPUT, "args: {args:?}");
    }
    Ok(())
}

#[test]
fn test_empty_split_exp_leaves_inplace_writing_the_file() -> Result<()> {
    let (stdout, code, names, kept) = run(&["-i", "--split-exp", "", ".a = 5", "a.yml"])?;
    assert_eq!((stdout.as_str(), code), ("", Some(0)));
    assert_eq!(names, ["a.yml"]);
    assert_eq!(kept, "a: 5\n---\na: 5\n");
    Ok(())
}
