//! #8172: `--doc N -i` over several files rewrote every file, so a file holding no document `N`
//! (counted across the files, as `--doc` counts them on stdout) was left empty. A file with no
//! selected document keeps its bytes. Over several files the results go to the first file, with
//! and without `--eval-all` (#9042), which is written only when it holds the selected document. `--doc` is succinctly's own flag (yq has
//! none), so these rows pin that rule rather than captured yq output.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const M: (&str, &str) = ("m.yml", "a: 1\n---\nb: 2\n");
const N: (&str, &str) = ("n.yml", "c: 3\n");
const O: (&str, &str) = ("o.yml", "d: 4\n");

/// Writes `files` to a directory of their own, runs `succinctly yq ARGS NAMES` there, and returns
/// the exit code, stdout and each file's contents afterwards.
fn run(args: &[&str], files: &[(&str, &str)]) -> Result<(Option<i32>, String, Vec<String>)> {
    let dir = TempDir::new()?;
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .args(files.iter().map(|(name, _)| name))
        .current_dir(dir.path())
        .output()?;
    let after = files
        .iter()
        .map(|(name, _)| std::fs::read_to_string(dir.path().join(name)))
        .collect::<std::io::Result<_>>()?;
    Ok((
        output.status.code(),
        String::from_utf8(output.stdout)?,
        after,
    ))
}

#[test]
fn a_file_with_no_selected_document_keeps_its_bytes_8172() -> Result<()> {
    // The issue's row: `a.xml` holds document 0 only.
    let (code, _, after) = run(
        &["--doc", "1", "-i", ".x=1"],
        &[("a.xml", "<a>1</a>\n"), ("e.xml", "")],
    )?;
    assert_eq!((code, after[0].as_str()), (Some(0), "<a>1</a>\n"));

    // `m.yml` holds documents 0 and 1, `n.yml` 2 and `o.yml` 3.
    let rows: &[(&str, [&str; 3])] = &[
        ("0", ["a: 1\nx: 1\n", N.1, O.1]),
        ("1", ["b: 2\nx: 1\n", N.1, O.1]),
        ("2", [M.1, N.1, O.1]),
        ("3", [M.1, N.1, O.1]),
        ("9", [M.1, N.1, O.1]),
    ];
    for (doc, want) in rows {
        let (code, stdout, after) = run(&["--doc", doc, "-i", ".x = 1"], &[M, N, O])?;
        assert_eq!((code, stdout.as_str()), (Some(0), ""), "--doc {doc}");
        assert_eq!(after, want, "--doc {doc}");
    }
    Ok(())
}

#[test]
fn the_streamed_route_keeps_a_file_with_no_selected_document_8172() -> Result<()> {
    // `-o yaml` with a path read takes the streamed `-i` route.
    let (code, _, after) = run(&["--doc", "2", "-i", "-o", "yaml", ".c"], &[M, N, O])?;
    assert_eq!(code, Some(0));
    assert_eq!(after, [M.1, N.1, O.1]);
    let (_, _, after) = run(&["--doc", "1", "-i", "-o", "yaml", ".b"], &[M, N, O])?;
    assert_eq!(after, ["2\n", N.1, O.1]);
    Ok(())
}

#[test]
fn a_json_file_with_no_selected_document_keeps_its_bytes_8172() -> Result<()> {
    let m = ("m.json", "{\"a\":1}\n{\"b\":2}\n");
    let n = ("n.json", "{\"c\":3}\n");
    let (code, _, after) = run(&["--doc", "2", "-i", ".x = 1"], &[m, n])?;
    assert_eq!(code, Some(0));
    assert_eq!(after, [m.1, n.1]);
    let (code, _, after) = run(&["--doc", "1", "-i", ".x = 1"], &[m, n])?;
    assert_eq!(code, Some(0));
    assert_eq!(after, ["{\n  \"b\": 2,\n  \"x\": 1\n}\n", n.1]);
    Ok(())
}

#[test]
fn eval_all_writes_the_first_file_only_when_it_holds_the_selected_document_8172() -> Result<()> {
    let (code, _, after) = run(&["--doc", "1", "-i", "ea", ".x = 1"], &[M, N, O])?;
    assert_eq!(code, Some(0));
    assert_eq!(after, ["b: 2\nx: 1\n", N.1, O.1]);
    for doc in ["2", "3", "9"] {
        let (code, _, after) = run(&["--doc", doc, "-i", "ea", ".x = 1"], &[M, N, O])?;
        assert_eq!(code, Some(0), "--doc {doc}");
        assert_eq!(after, [M.1, N.1, O.1], "--doc {doc}");
    }
    // An empty JSON first file holds no document under `--eval-all`: `n.json` holds document 0.
    let n = ("n.json", "{\"c\":3}\n");
    let (code, _, after) = run(&["--doc", "0", "-i", "ea", ".x = 1"], &[("e.json", ""), n])?;
    assert_eq!(code, Some(0));
    assert_eq!(after, ["", n.1]);
    Ok(())
}

#[test]
fn exit_status_follows_the_selected_document_8172() -> Result<()> {
    // The match is in the second file, so the first keeps its bytes.
    let (code, _, after) = run(&["--doc", "2", "-i", "-e", ".c"], &[M, N, O])?;
    assert_eq!(code, Some(0));
    assert_eq!(after, [M.1, N.1, O.1]);
    let (code, _, after) = run(&["--doc", "1", "-i", "-e", ".b"], &[M, N, O])?;
    assert_eq!(code, Some(0));
    assert_eq!(after, ["2\n", N.1, O.1]);
    // No match: the run fails and nothing is written (#8171).
    let (code, _, after) = run(&["--doc", "2", "-i", "-e", ".x"], &[M, N, O])?;
    assert_eq!(code, Some(1));
    assert_eq!(after, [M.1, N.1, O.1]);
    Ok(())
}

#[test]
fn stdout_numbers_documents_across_files_as_before_8172() -> Result<()> {
    for (flags, doc, want) in [
        (&[][..], "1", "m.yml\n"),
        (&[][..], "2", "n.yml\n"),
        (&[][..], "3", "o.yml\n"),
        (&["ea"][..], "2", "n.yml\n"),
    ] {
        let mut args = flags.to_vec();
        args.extend(["--doc", doc, "filename"]);
        let (code, stdout, after) = run(&args, &[M, N, O])?;
        assert_eq!((code, stdout.as_str()), (Some(0), want), "{args:?}");
        assert_eq!(after, [M.1, N.1, O.1]);
    }
    Ok(())
}
