//! #10035: `load("f.yaml") as $b | . * $b` keeps what the files say about their nodes, as
//! `. * load("f.yaml")` does, for `*`, `*+`, `*d`, `*?` and `+`. Every expected output was captured
//! from yq v4.53.3.

use anyhow::Result;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

const LOADED: &str = "x: !Foo \"2\" # two\nb: &a 'q' # bee\nn:\n  # head of one\n  - 1 # i\n";
const INPUT: &str = "# top\nx: 1 # one\n";
/// What every operator but `*?` prints without an input.
const MERGED: &str = "x: !Foo \"2\" # two\nb: &a 'q' # bee\nn:\n  # head of one\n  - 1 # i\n";

/// Run `filter` over `in.yaml`, or with `-n`, beside the loaded `f.yaml`.
fn run(filter: &str, null_input: bool) -> Result<Output> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("f.yaml"), LOADED)?;
    std::fs::write(dir.path().join("in.yaml"), INPUT)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    command
        .arg("yq")
        .current_dir(dir.path())
        .stdin(Stdio::null());
    if null_input {
        command.args(["-n", filter]);
    } else {
        command.args([filter, "in.yaml"]);
    }
    Ok(command.output()?)
}

#[test]
fn bound_load_merge_keeps_presentation_as_yq_does_10035() -> Result<()> {
    for op in ["*", "*+", "*d", "+"] {
        let filter = format!("load(\"f.yaml\") as $b | . {op} $b");
        let output = run(&filter, false)?;
        assert_eq!(
            String::from_utf8(output.stdout)?,
            format!("# top\n{MERGED}"),
            "{filter}"
        );
        let output = run(&filter, true)?;
        assert_eq!(String::from_utf8(output.stdout)?, MERGED, "-n {filter}");
    }
    let filter = "(load(\"f.yaml\")) as $b | (. *? ($b))";
    let output = run(filter, false)?;
    assert_eq!(
        String::from_utf8(output.stdout)?,
        "# top\nx: !Foo \"2\" # two\n"
    );
    let output = run(filter, true)?;
    assert_eq!(String::from_utf8(output.stdout)?, "{}\n");
    Ok(())
}

/// A file that does not load fails the run, whether or not the merge is lowered.
#[test]
fn bound_load_of_a_missing_file_still_fails_10035() -> Result<()> {
    for filter in [
        "load(\"nope.yaml\") as $b | . * $b",
        "load(\"nope.yaml\") as $b | .",
    ] {
        let output = run(filter, false)?;
        assert!(!output.status.success(), "{filter}");
        assert!(output.stdout.is_empty(), "{filter}");
        let stderr = String::from_utf8(output.stderr)?;
        assert!(
            stderr.contains("failed to load nope.yaml"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
