//! #8177: `-e` under an `-o=<format>` encoder reads an empty, blank or comment-only XML file among
//! several as yq does, a `null` document in its place (#8162), and counts that `null` as no match.
//! It read no document from such a file, so a filter that answers something over the `null`
//! (`tag`, `length`, `. // "d"`) printed nothing and exited 1. Every expected output was captured
//! from yq v4.53.3; `-i` and `--split-exp` still read such a file as before (#8162's tests pin
//! them).

use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::TempDir;

const A: &str = "<a>1</a>\n";
const COMMENT: &str = "<!-- c -->\n";

/// Runs `succinctly yq FLAGS FILTER f0.xml f1.xml ...` over `files` in a directory of their own.
fn run(flags: &[&str], filter: &str, files: &[&str]) -> Result<(String, String, Option<i32>)> {
    let dir = TempDir::new()?;
    let mut names = Vec::new();
    for (i, text) in files.iter().enumerate() {
        let name = format!("f{i}.xml");
        std::fs::write(dir.path().join(&name), text)?;
        names.push(name);
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(flags)
        .arg(filter)
        .args(&names)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code(),
    ))
}

/// Flags, filter, file texts, expected stdout and exit status.
type Row<'a> = (&'a [&'a str], &'a str, &'a [&'a str], &'a str, i32);

#[test]
fn exit_status_under_an_encoder_reads_the_null_document_8177() -> Result<()> {
    let rows: &[Row] = &[
        // A value made from the `null` is a match.
        (
            &["-p=xml", "-e", "-o=xml"],
            ". // \"d\"",
            &["", ""],
            "dd",
            0,
        ),
        (
            &["-p=xml", "-e", "-o=xml"],
            "tag",
            &["", COMMENT],
            "!!null!!null",
            0,
        ),
        (
            &["-p=xml", "-e", "-o=xml"],
            "length",
            &[COMMENT, ""],
            "00",
            0,
        ),
        // `-o auto` over `.xml` files is the XML encoder.
        (&["-e"], "length", &["", ""], "00", 0),
        (&["-e"], ".", &["", A], A, 0),
        (&["-e"], ".", &["", ""], "", 1),
        (&["-e"], "select(fi == 0)", &["", A], "", 1),
        // The `null` itself is not.
        (
            &["-p=xml", "-e", "-o=json"],
            ".",
            &["", ""],
            "null\nnull\n",
            1,
        ),
        (
            &["-p=xml", "-e", "-o=yaml"],
            "select(.a)",
            &["", COMMENT],
            "",
            1,
        ),
        (&["-p=xml", "-e", "-o=props"], ".", &["", A], "\na = 1\n", 0),
        // Under `ea`, `del(.)` removes the `null` at the end alone.
        (&["ea", "-p=xml", "-e", "-o=xml"], "del(.)", &[A, ""], A, 0),
        (
            &["ea", "-p=xml", "-e", "-o=json"],
            "select(.a)",
            &["", A],
            "{\n  \"a\": \"1\"\n}\n",
            0,
        ),
    ];
    for &(flags, filter, files, want, code) in rows {
        let (out, err, got) = run(flags, filter, files)?;
        assert_eq!(
            (out.as_str(), got),
            (want, Some(code)),
            "{flags:?} {filter} {files:?}: {err}"
        );
    }
    Ok(())
}
