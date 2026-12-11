//! #8748: `yq ea -i` over one file wrote it back through the owned-value route, which keeps no
//! comment, anchor, alias or style, so `ea -i '.a = 2'` stripped them all from the file. It now
//! takes the per-document route `ea` takes without `-i`. Every expected file was captured from yq
//! v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const MARKED: &str = "# top\na: &x 1 # c\nb: *x\n";

/// Runs `succinctly yq ea -i ARGS FILTER f.yaml` over `text`, and answers whether it succeeded and
/// what the file holds afterwards.
fn run(args: &[&str], filter: &str, text: &str) -> Result<(bool, String)> {
    let dir = TempDir::new()?;
    let file = dir.path().join("f.yaml");
    std::fs::write(&file, text)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "ea", "-i"])
        .args(args)
        .arg(filter)
        .arg(&file)
        .output()?;
    Ok((output.status.success(), std::fs::read_to_string(&file)?))
}

#[test]
fn navigation_and_literal_writes_keep_the_files_presentation_8748() -> Result<()> {
    for (filter, text, want) in [
        (".", MARKED, MARKED),
        (".a = 2", MARKED, "# top\na: &x 2 # c\nb: *x\n"),
        (".z = \"n\"", MARKED, "# top\na: &x 1 # c\nb: *x\nz: n\n"),
        ("del(.b)", MARKED, "# top\na: &x 1 # c\n"),
        (".a.p = 9", MARKED, MARKED),
        (
            ".a = 2",
            "a: 1\n---\n# two\nb: 2\n",
            "a: 2\n---\n# two\nb: 2\na: 2\n",
        ),
        (
            "select(di == 1) | .b = 7",
            "a: 1 # one\n---\nb: 2 # two\n",
            "b: 7 # two\n",
        ),
        (".a.p = 9", "a: {p: 1} # f\n", "a: {p: 9} # f\n"),
        (".b.p = 9", "a: &x {p: 1}\nb: *x\n", "a: &x {p: 9}\nb: *x\n"),
    ] {
        let (ok, got) = run(&[], filter, text)?;
        assert!(ok, "{filter} {text:?}");
        assert_eq!(got, want, "{filter} {text:?}");
    }
    Ok(())
}

/// A run that fails leaves the file as it was.
/// `-e` reads the printed node as `-i` does without `ea` (#8181): `False` is a match.
#[test]
fn exit_status_reads_the_node_8748() -> Result<()> {
    let got = run(&["-e"], ".a", "a: False\n---\na: false\n")?;
    assert_eq!(got, (true, "False\n---\nfalse\n".to_string()));
    Ok(())
}

#[test]
fn a_failing_run_leaves_the_file_8748() -> Result<()> {
    for (args, filter, text) in [
        (&["-e"][..], ".nothing", "a: 1 # c\n"),
        (&[][..], ".a.b = 1", "a: [1] # c\n"),
        (&[][..], ".a.b = 1", "a: {} # one\n---\na: [1] # two\n"),
    ] {
        let (ok, got) = run(args, filter, text)?;
        assert!(!ok, "{filter} {text:?}");
        assert_eq!(got, text, "{filter} {text:?}");
    }
    Ok(())
}
