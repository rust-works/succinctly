//! #9073: under `--eval-all` real yq's `setPathOperator` (`operator_path.go`, v4.53.3) evaluates
//! its path **once**, read-only, against the whole list of documents, then evaluates the value
//! and writes it once per document. A collect in the path therefore holds one copy per document:
//! `yq ea 'setpath(["q"]; 1)'` over two documents is `setpath(["q", "q"]; 1)` in each, which
//! writes `q: {q: 1}`, and a document where the longer path meets a scalar (`setpath(["b"]; 5)`
//! over `b: 2`) is left as it was. One document, and `yq e` over several files, read the path
//! as written. `succinctly yq` read the path once per document.
//!
//! Every row was captured from yq v4.53.3, as (files, filter, stdout), with the files written
//! as `f1.yaml`, `f2.yaml`, ... from [`files`].
//! An integer step (`setpath([0]; 5)`) is left out: the key it creates prints bare here, where yq
//! quotes it (`"0":`), a gap `limitations.md` records apart from this one.

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_files;

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    ("pair", "setpath([\"q\"]; 1)", "a: 1\nb: 2\nq:\n  q: 1\n---\na: 1\nb: 2\nq:\n  q: 1\n"),
    ("three", "setpath([\"q\"]; 1)", "a: 1\nb: 2\nq:\n  q:\n    q: 1\n---\nx: 9\nq:\n  q:\n    q: 1\n---\nc: 3\nq:\n  q:\n    q: 1\n"),
    ("multi", "setpath([\"q\"]; 1)", "a: 1\nq:\n  q: 1\n---\nb: 2\nq:\n  q: 1\n"),
    ("single", "setpath([\"q\"]; 1)", "a: 1\nb: 2\nq: 1\n"),
    ("three", "setpath([\"q\"]; \"v\")", "a: 1\nb: 2\nq:\n  q:\n    q: v\n---\nx: 9\nq:\n  q:\n    q: v\n---\nc: 3\nq:\n  q:\n    q: v\n"),
    ("three", "setpath([\"q\"]; {\"k\": 1})", "a: 1\nb: 2\nq:\n  q:\n    q:\n      k: 1\n---\nx: 9\nq:\n  q:\n    q:\n      k: 1\n---\nc: 3\nq:\n  q:\n    q:\n      k: 1\n"),
    ("three", "setpath([\"q\", \"r\"]; 1)", "a: 1\nb: 2\nq:\n  r:\n    q:\n      r:\n        q:\n          r: 1\n---\nx: 9\nq:\n  r:\n    q:\n      r:\n        q:\n          r: 1\n---\nc: 3\nq:\n  r:\n    q:\n      r:\n        q:\n          r: 1\n"),
    ("three", "setpath([\"b\"]; 5)", "a: 1\nb: 2\n---\nx: 9\nb:\n  b:\n    b: 5\n---\nc: 3\nb:\n  b:\n    b: 5\n"),
    ("three", "setpath([\"a\", \"z\"]; 5)", "a: 1\nb: 2\n---\nx: 9\na:\n  z:\n    a:\n      z:\n        a:\n          z: 5\n---\nc: 3\na:\n  z:\n    a:\n      z:\n        a:\n          z: 5\n"),
    ("mapped", "setpath([\"b\"]; 5)", "b:\n  k: 1\n  b: 5\n---\nx: 9\nb:\n  b: 5\n"),
    ("mapped", "setpath([\"b\", \"k\"]; 5)", "b:\n  k: 1\n---\nx: 9\nb:\n  k:\n    b:\n      k: 5\n"),
    ("pair", "setpath([\"q\"]; .a)", "a: 1\nb: 2\nq:\n  q: 1\n---\na: 1\nb: 2\nq:\n  q: 1\n"),
    ("pair", "setpath([]; 1)", "1\n---\n1\n"),
    ("pair", "[\"q\"] as $p | setpath($p; 1)", "a: 1\nb: 2\nq:\n  q: 1\n---\na: 1\nb: 2\nq:\n  q: 1\n"),
    ("pair", "setpath([\"q\"] + []; 1)", "a: 1\nb: 2\nq:\n  q: 1\n---\na: 1\nb: 2\nq:\n  q: 1\n"),
    ("three", "[setpath([\"q\"]; 1)] | length", "3\n"),
    ("pair", "setpath([\"q\"]; 1) | .q.q", "1\n---\n1\n"),
];

/// The documents of each set, one file each.
fn files(dir: &TempDir, which: &str) -> Result<Vec<std::path::PathBuf>> {
    let contents: &[&str] = match which {
        "pair" => &["a: 1\nb: 2\n", "a: 1\nb: 2\n"],
        "three" => &["a: 1\nb: 2\n", "x: 9\n", "c: 3\n"],
        // Block style: a flow mapping written into under `ea` turns block here (#4380).
        "mapped" => &["b:\n  k: 1\n", "x: 9\n"],
        "multi" => &["a: 1\n---\nb: 2\n"],
        "single" => &["a: 1\nb: 2\n"],
        other => unreachable!("no file set {other}"),
    };
    let mut paths = Vec::new();
    for (i, content) in contents.iter().enumerate() {
        let path = dir.path().join(format!("f{}.yaml", i + 1));
        std::fs::write(&path, content)?;
        paths.push(path);
    }
    Ok(paths)
}

#[test]
fn eval_all_setpath_reads_its_path_over_the_list_9073() -> Result<()> {
    for &(which, filter, expected) in ROWS {
        let dir = TempDir::new()?;
        let paths = files(&dir, which)?;
        let refs: Vec<&std::path::Path> = paths.iter().map(std::path::PathBuf::as_path).collect();
        let (stdout, stderr, status) = run_yq_files(filter, &refs, &["ea"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter} over {which}"
        );
    }
    Ok(())
}

/// Without `--eval-all` each file is its own evaluation, so the path is read as written.
#[test]
fn plain_multi_file_setpath_stays_per_file_9073() -> Result<()> {
    let dir = TempDir::new()?;
    let paths = files(&dir, "three")?;
    let refs: Vec<&std::path::Path> = paths.iter().map(std::path::PathBuf::as_path).collect();
    let (stdout, stderr, status) = run_yq_files("setpath([\"q\"]; 1)", &refs, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), status),
        (
            "a: 1\nb: 2\nq: 1\n---\nx: 9\nq: 1\n---\nc: 3\nq: 1\n",
            "",
            0
        )
    );
    Ok(())
}

/// The path is read over the list before any value: no path, several, or one that is no array
/// raises yq's own error, whatever the value would do. Captured from yq v4.53.3 over `three`.
#[test]
fn eval_all_setpath_path_errors_over_the_list_9073() -> Result<()> {
    for (filter, expected) in [
        (
            "setpath(.p; 1)",
            "SETPATH: expected single path but found 0 results instead",
        ),
        (
            "setpath(.p; error(\"v\"))",
            "SETPATH: expected single path but found 0 results instead",
        ),
        (
            "setpath(\"q\"; 1)",
            "SETPATH: expected single path but found 3 results instead",
        ),
        (
            "setpath(([\"a\"], [\"b\"]); 1)",
            "SETPATH: expected single path but found 2 results instead",
        ),
        (
            "setpath(.a; 1)",
            "SETPATH: expected path array, but got !!int instead",
        ),
        ("setpath(error(\"x\"); 1)", "x"),
        ("setpath([\"q\"]; error(\"v\"))", "v"),
    ] {
        let dir = TempDir::new()?;
        let paths = files(&dir, "three")?;
        let refs: Vec<&std::path::Path> = paths.iter().map(std::path::PathBuf::as_path).collect();
        let (stdout, stderr, status) = run_yq_files(filter, &refs, &["ea"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            ("", format!("Error: {expected}\n").as_str(), 1),
            "{filter}"
        );
    }
    Ok(())
}
