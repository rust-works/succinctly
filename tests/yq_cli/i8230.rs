//! #8230: an empty block scalar on a `---` marker line (`--- |`, `--- >`) read the `...` and `---`
//! lines below it as its text. Its content may not sit at column 0, and a `---` or `...` marker there
//! ends every scalar: yq reads `""` and then the next document. The parser already split the
//! documents there; the reader of the scalar's value did not stop. Every expected output was
//! captured from yq v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_stdin;

/// `(document, yq -o=json -I0 ., yq .)`.
const ROWS: &[(&str, &str, &str)] = &[
    ("a\n--- |\n...\n", "\"a\"\n\"\"\n", "a\n---\n\n"),
    (
        "a\n--- >\n---\n",
        "\"a\"\n\"\"\nnull\n",
        "a\n---\n\n---\n\n",
    ),
    (
        "a\n--- |-\n--- x\n",
        "\"a\"\n\"\"\n\"x\"\n",
        "a\n---\n\n---\nx\n",
    ),
    ("a\n--- |+\n...\n", "\"a\"\n\"\"\n", "a\n---\n\n"),
    ("a\n--- >-\n... # e\n", "\"a\"\n\"\"\n", "a\n---\n\n"),
    // Keep chomping keeps the empty lines above the marker, and nothing of the marker.
    (
        "a\n--- |+\n\n---\nx\n",
        "\"a\"\n\"\\n\"\n\"x\"\n",
        "a\n---\n\n\n---\nx\n",
    ),
    (
        "a\n--- >+\n\n\n...\n",
        "\"a\"\n\"\\n\\n\"\n",
        "a\n---\n\n\n\n",
    ),
    // A tab or a comment after the marker, CRLF breaks, and properties on the header.
    (
        "a\n--- |\n---\tx\n",
        "\"a\"\n\"\"\n\"x\"\n",
        "a\n---\n\n---\nx\n",
    ),
    (
        "a\n--- |\n---  # d\n",
        "\"a\"\n\"\"\nnull\n",
        "a\n---\n\n---\n\n",
    ),
    (
        "a\r\n--- |\r\n...\r\n---\r\nb\r\n",
        "\"a\"\n\"\"\n\"b\"\n",
        "a\n---\n\n---\nb\n",
    ),
    ("a\n--- &x |\n...\n", "\"a\"\n\"\"\n", "a\n---\n\n"),
    (
        "a\n--- !!str > # c\n---\nb: 1\n",
        "\"a\"\n\"\"\n{\"b\":1}\n",
        "a\n---\n\n---\nb: 1\n",
    ),
    (
        "x: 1\n--- >\n--- {b: 2} # c\n",
        "{\"x\":1}\n\"\"\n{\"b\":2}\n",
        "x: 1\n---\n\n---\n{b: 2} # c\n",
    ),
    // Unchanged: an explicit indent, content that is indented, and scalars on no marker line.
    ("a\n--- |2\n...\n", "\"a\"\n\"\"\n", "a\n---\n\n"),
    (
        "a\n--- |\n  foo\n...\n",
        "\"a\"\n\"foo\\n\"\n",
        "a\n---\nfoo\n\n",
    ),
    (
        "a\n--- >\n  foo\n---\nx\n",
        "\"a\"\n\"foo\\n\"\n\"x\"\n",
        "a\n---\nfoo\n\n---\nx\n",
    ),
    (
        "a: |\n---\nb\n",
        "{\"a\":\"\"}\n\"b\"\n",
        "a: \"\"\n---\nb\n",
    ),
    ("|\n---\nx\n", "\"\"\n\"x\"\n", "\n---\nx\n"),
];

#[test]
fn a_marker_ends_an_empty_block_scalar_on_a_marker_line_8230() -> Result<()> {
    for (doc, json, yaml) in ROWS {
        let (out, code) = run_yq_stdin(".", doc, &["-o=json", "-I0"])?;
        assert_eq!((code, out.as_str()), (0, *json), "{doc:?} as JSON");
        let (out, code) = run_yq_stdin(".", doc, &[])?;
        assert_eq!((code, out.as_str()), (0, *yaml), "{doc:?} as YAML");
    }
    Ok(())
}

/// The issue's input: a header comment, then `... # e` and a `---` line with a node. Its YAML output
/// is left out: yq prints a first document's empty `--- |` scalar without the empty line that
/// `succinctly yq` prints, with or without a marker below it, a separate gap.
#[test]
fn the_issue_input_and_the_documents_after_the_marker_8230() -> Result<()> {
    let issue = "--- | # c\n... # e\n--- {b: 2} # c\n";
    let (out, code) = run_yq_stdin(".", issue, &["-o=json", "-I0"])?;
    assert_eq!((code, out.as_str()), (0, "\"\"\n{\"b\":2}\n"));
    for (doc, want) in [
        (issue, "0\n1\n"),
        ("a\n--- >\n---\n", "0\n1\n2\n"),
        ("a\n--- |-\n--- x\n", "0\n1\n2\n"),
    ] {
        let (out, code) = run_yq_stdin("di", doc, &[])?;
        assert_eq!((code, out.as_str()), (0, want), "{doc:?}");
    }
    // The header's comment runs on into the `...` line's, as in yq.
    let (out, code) = run_yq_stdin("line_comment", issue, &["-o=json", "-I0"])?;
    assert_eq!((code, out.as_str()), (0, "\"c... # e\"\n\"c\"\n"));
    Ok(())
}

/// Runs `succinctly yq ARGS f0.yml f1.yml ...` over `files` and returns stdout, the exit code and
/// what the first file holds afterwards.
fn run_files(args: &[&str], files: &[&str]) -> Result<(String, i32, String)> {
    let dir = TempDir::new()?;
    let mut paths = Vec::new();
    for (i, text) in files.iter().enumerate() {
        let path = dir.path().join(format!("f{i}.yml"));
        std::fs::write(&path, text)?;
        paths.push(path);
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .args(&paths)
        .output()?;
    let first = std::fs::read_to_string(&paths[0])?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
        first,
    ))
}

#[test]
fn eval_all_and_in_place_read_the_marker_as_a_marker_8230() -> Result<()> {
    let second = "--- >\n...\n--- {b: 2}\n";
    for (first, count, all) in [
        (
            "--- | # c\n... # e\n--- {b: 2} # c\n",
            "4\n",
            "\"\"\n{\"b\":2}\n\"\"\n{\"b\":2}\n",
        ),
        ("a\n--- |\n...\n", "4\n", "\"a\"\n\"\"\n\"\"\n{\"b\":2}\n"),
        (
            "a\n--- >\n---\n",
            "5\n",
            "\"a\"\n\"\"\nnull\n\"\"\n{\"b\":2}\n",
        ),
    ] {
        let (out, code, _) =
            run_files(&["ea", "-o=json", "-I0", "[.] | length"], &[first, second])?;
        assert_eq!((code, out.as_str()), (0, count), "{first:?}");
        let (out, code, _) = run_files(&["ea", "-o=json", "-I0", "."], &[first, second])?;
        assert_eq!((code, out.as_str()), (0, all), "{first:?}");
    }
    // `-i` writes the documents back with the scalar empty and the next document kept.
    for (doc, written) in [
        ("a\n--- |-\n--- x\n", "a\n---\n\n---\nx\n"),
        ("a\r\n--- |\r\n...\r\n---\r\nb\r\n", "a\n---\n\n---\nb\n"),
        (
            "x: 1\n--- >\n--- {b: 2} # c\n",
            "x: 1\n---\n\n---\n{b: 2} # c\n",
        ),
    ] {
        let (_, code, after) = run_files(&["-i", "."], &[doc])?;
        assert_eq!((code, after.as_str()), (0, written), "{doc:?}");
    }
    Ok(())
}
