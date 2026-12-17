//! #8906: `-N` writes several documents with no `---` between them, and the read-back check for
//! top-level strings under `-i` (#8520) was skipped for such a run, so it wrote files yq cannot
//! read (ADR-0018 rule 4(a)). yq v4.53.3 writes `*e0` / `*e0` for the first case and `a: 1` / `t`
//! for the second, and reads neither back.

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_files;

/// Runs `yq FLAGS FILTER` over a file holding `input`, and returns its status, stderr and what the
/// file holds afterwards.
fn run(flags: &[&str], filter: &str, input: &str) -> Result<(i32, String, String)> {
    let dir = TempDir::new()?;
    let path = dir.path().join("in.yaml");
    std::fs::write(&path, input)?;
    let (stdout, stderr, code) = run_yq_files(filter, &[&path], flags)?;
    assert_eq!(stdout, "", "{flags:?} {filter}");
    Ok((code, stderr, std::fs::read_to_string(&path)?))
}

#[test]
fn documents_that_do_not_read_back_together_are_not_written_8906() -> Result<()> {
    for (flags, filter, input) in [
        (&["-N", "-i"][..], "\"*e0\"", "a: 1\n---\nb: 2\n"),
        (&["-N", "-i"][..], ".", "a: 1\n---\nt\n"),
        (&["ea", "-N", "-i"][..], "\"*e0\", \"*e0\"", "a: 1\n"),
    ] {
        let (code, stderr, after) = run(flags, filter, input)?;
        assert_ne!(code, 0, "{flags:?} {filter}: {after}");
        assert!(
            stderr.contains("--unwrapScalar=false"),
            "{flags:?} {filter}: {stderr}"
        );
        assert_eq!(after, input, "{flags:?} {filter}");
    }
    Ok(())
}

/// The check asks only that the file reads back: strings that do are written as yq writes them,
/// quoting is enough where one result is left, and a run with no string result is not checked.
#[test]
fn documents_that_read_back_are_written_8906() -> Result<()> {
    for (filter, input, expected) in [
        (".a", "a: x\n---\na: y\n", "x\ny\n"),
        (
            "select(has(\"s\")) | .s",
            "s: \"*e0\"\n---\nb: 2\n",
            "\"*e0\"\n",
        ),
        (".", "a: 1\n---\nb: 2\n", "a: 1\nb: 2\n"),
    ] {
        let (code, stderr, after) = run(&["-N", "-i"], filter, input)?;
        assert_eq!((code, stderr.as_str()), (0, ""), "{filter}");
        assert_eq!(after, expected, "{filter}");
    }
    Ok(())
}
