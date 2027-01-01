//! #10170: yq's CSV and TSV decoder reads no document from a text with no record, so a file of
//! nothing but line breaks is read as an empty one. succinctly printed `null` for it, and `-i`
//! wrote that into the file. Every expected output was captured from yq v4.53.3.

use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_stdin;

const D: (&str, &str) = ("d.csv", "a,b\n1,2\n");
const E: (&str, &str) = ("e.csv", "");

/// Runs `succinctly yq ARGS NAMES` over `files` in a directory of their own, with an empty stdin,
/// and returns stdout, stderr, the exit code and what each file holds afterwards.
fn run(
    files: &[(&str, &str)],
    args: &[&str],
) -> Result<(String, String, Option<i32>, Vec<String>)> {
    let dir = TempDir::new()?;
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .args(files.iter().map(|(name, _)| name))
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()?;
    let after = files
        .iter()
        .map(|(name, _)| std::fs::read_to_string(dir.path().join(name)))
        .collect::<std::io::Result<_>>()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code(),
        after,
    ))
}

#[test]
fn a_file_with_no_record_is_the_empty_document_10170() -> Result<()> {
    for text in ["", "\n\n", "\r\n\n", "\n\r", "\u{feff}", "\u{feff}\n"] {
        let (out, _, code, _) = run(&[("e.csv", text)], &["."])?;
        assert_eq!((out.as_str(), code), ("\n", Some(0)), "{text:?}");
        let (out, _, code, _) = run(&[("e.csv", text), D], &["filename"])?;
        assert_eq!((out.as_str(), code), ("d.csv\n", Some(0)), "{text:?}");
    }
    let rows: &[(&[&str], &str)] = &[
        (&["."], "\n"),
        (&["-o=yaml", "."], "\n"),
        (&["-o=json", "."], "null\n"),
        (&["-o=xml", "."], ""),
        (&["-o=json", "to_yaml"], "\"\\n\"\n"),
        (&["-o=yaml", "[.]"], "-\n"),
        (&["-o=yaml", ".a = 1"], "a: 1\n"),
        (&["-o=yaml", "tag"], "!!null\n"),
        (&["filename"], "\n"),
        (&["line"], "0\n"),
        (&["column"], "0\n"),
        (&["file_index"], "0\n"),
        (&["ea", "."], "\n"),
    ];
    for &(args, want) in rows {
        let (out, err, code, _) = run(&[E], args)?;
        assert_eq!((out.as_str(), code), (want, Some(0)), "{args:?} {err}");
    }
    let (out, _, code, _) = run(&[("e.tsv", "")], &["."])?;
    assert_eq!((out.as_str(), code), ("\n", Some(0)));
    Ok(())
}

#[test]
#[allow(clippy::type_complexity)]
fn a_file_with_no_record_is_skipped_among_others_10170() -> Result<()> {
    let e2 = ("e2.csv", "");
    let h = ("h.csv", "a,b\n");
    let rows: &[(&[(&str, &str)], &[&str], &str)] = &[
        (&[E, D], &["."], "a,b\n1,2\n"),
        (&[D, E], &["."], "a,b\n1,2\n"),
        (
            &[D, E, ("f.csv", "a,b\n1,2\n")],
            &["-o=yaml", "."],
            "- a: 1\n  b: 2\n---\n- a: 1\n  b: 2\n",
        ),
        (&[E, D], &["file_index"], "1\n"),
        (&[E, e2], &["."], "\n"),
        (&[E, e2], &["-o=json", "."], "null\n"),
        (&[E, h], &["-o=json", "-I=0", "."], "[]\n"),
        // A line of `\r` alone is a record, so this file is a header, not an empty one.
        (
            &[("e.csv", "\r\r\n"), D],
            &["-o=json", "-I=0", "."],
            "[]\n[{\"a\":1,\"b\":2}]\n",
        ),
    ];
    for &(files, args, want) in rows {
        let (out, err, code, _) = run(files, args)?;
        assert_eq!((out.as_str(), code), (want, Some(0)), "{args:?} {err}");
    }
    Ok(())
}

#[test]
fn errors_and_exit_status_over_a_file_with_no_record_10170() -> Result<()> {
    let (out, err, code, _) = run(&[E], &["-e", "."])?;
    assert_eq!((out.as_str(), code), ("\n", Some(1)));
    assert_eq!(err, "Error: no matches found\n");
    let (out, err, code, _) = run(&[E], &["sort_by(.)"])?;
    assert_eq!((out.as_str(), code), ("", Some(1)));
    assert!(
        err.contains("node at path [] is not an array or map (it's a !!null)"),
        "{err}"
    );
    Ok(())
}

#[test]
#[allow(clippy::type_complexity)]
fn inplace_writes_a_blank_line_for_a_file_with_no_record_10170() -> Result<()> {
    let e2 = ("e2.csv", "");
    let rows: &[(&[(&str, &str)], &[&str])] = &[
        (&[E], &["\n"]),
        (&[E, D], &["a,b\n1,2\n", "a,b\n1,2\n"]),
        (&[D, E], &["a,b\n1,2\n", ""]),
        (&[E, e2], &["\n", ""]),
    ];
    for &(files, want) in rows {
        let (out, err, code, after) = run(files, &["-i", "."])?;
        assert_eq!((out.as_str(), code), ("", Some(0)), "{files:?} {err}");
        assert_eq!(after, want, "{files:?}");
    }
    Ok(())
}

#[test]
fn stdin_with_no_record_is_the_empty_document_10170() -> Result<()> {
    for format in ["-p=csv", "-p=tsv"] {
        let (out, code) = run_yq_stdin(".", "", &[format])?;
        assert_eq!((out.as_str(), code), ("\n", 0), "{format}");
        let (out, code) = run_yq_stdin(".", "\n", &[format, "-o=json"])?;
        assert_eq!((out.as_str(), code), ("null\n", 0), "{format}");
    }
    Ok(())
}
