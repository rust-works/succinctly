//! #8239: a block scalar on a `--- |` line read the lines at column 0 below it as its text. go-yaml
//! never gives a block scalar an indent of 0, so a column-0 line ends it: a `#` line is a comment and
//! the scalar is `""`, and other text below a later document's marker is refused (`did not find
//! expected <document start>`). Every expected output was captured from yq v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_stdin;

/// `(document, yq -o=json -I0 .)`: a column-0 comment ends the scalar, with blank lines before and
/// after it, under every header, with properties and a header comment, with CRLF, in one to three
/// documents.
const COMMENT_ROWS: &[(&str, &str)] = &[
    ("a\n--- |\n#c\n---\n", "\"a\"\n\"\"\nnull\n"),
    ("a\n--- |\n#c\n", "\"a\"\n\"\"\n"),
    ("a\n--- |\n\n#c\n\n", "\"a\"\n\"\"\n"),
    ("a\n--- |\n#c\n\n", "\"a\"\n\"\"\n"),
    ("--- |\n\n#c\n", "\"\"\n"),
    ("--- |\n#c\n#d\n---\nb\n", "\"\"\n\"b\"\n"),
    ("%YAML 1.1\n--- |\n\n#c\n", "\"\"\n"),
    ("a\n--- |\n#c\n--- |\n#d\n", "\"a\"\n\"\"\n\"\"\n"),
    ("a\r\n--- |\r\n#c\r\n---\r\nb\r\n", "\"a\"\n\"\"\n\"b\"\n"),
    ("a\n--- &a !!str | # h\n#c\n", "\"a\"\n\"\"\n"),
    ("a\n--- >-\n#c\n...\n", "\"a\"\n\"\"\n"),
    ("a\n--- |-\n\n#c\n", "\"a\"\n\"\"\n"),
    ("a\n--- |2\n#c\n---\nb\n", "\"a\"\n\"\"\n\"b\"\n"),
    // Keep chomping keeps the blank lines above the comment and none below it.
    ("a\n--- |+\n\n#c\n\n---\nx\n", "\"a\"\n\"\\n\"\n\"x\"\n"),
    ("a\n--- |+\n#c\n\n---\nx\n", "\"a\"\n\"\"\n\"x\"\n"),
    ("a\n--- |+\n\n\n#c\n", "\"a\"\n\"\\n\\n\"\n"),
    ("a\n--- >+\n\n#c\n\n\n", "\"a\"\n\"\\n\"\n"),
    // An indented `#` line after the comment is a comment too.
    (
        "a\n---\nb\n--- >+\n#c\n #c\n--- y\n",
        "\"a\"\n\"b\"\n\"\"\n\"y\"\n",
    ),
    ("a\n--- |\n#c\n  #d\n", "\"a\"\n\"\"\n"),
];

#[test]
fn a_column0_comment_ends_a_block_scalar_on_a_marker_line_8239() -> Result<()> {
    for (doc, json) in COMMENT_ROWS {
        let (out, code) = run_yq_stdin(".", doc, &["-o=json", "-I0"])?;
        assert_eq!((code, out.as_str()), (0, *json), "{doc:?}");
    }
    for (doc, yaml) in [
        ("a\n--- |\n#c\n---\n", "a\n---\n\n---\n\n"),
        ("a\n--- |\n\n#c\n\n", "a\n---\n\n"),
        ("a\r\n--- |\r\n#c\r\n---\r\nb\r\n", "a\n---\n\n---\nb\n"),
        ("a\n--- |+\n#c\n\n---\nx\n", "a\n---\n\n---\nx\n"),
    ] {
        let (out, code) = run_yq_stdin(".", doc, &[])?;
        assert_eq!((code, out.as_str()), (0, yaml), "{doc:?} as YAML");
    }
    Ok(())
}

/// The comment stays where yq puts it: the second document's foot, and a header comment the
/// scalar's line comment.
#[test]
fn the_comments_and_documents_around_the_empty_scalar_8239() -> Result<()> {
    for (filter, doc, want) in [
        (
            "[..|foot_comment]",
            "a\n--- |\n#c\n---\nb\n",
            "[\"\"]\n[\"#c\"]\n[\"\"]\n",
        ),
        (
            "[..|line_comment]",
            "a\n--- | # h\n#c\n",
            "[\"\"]\n[\"h\"]\n",
        ),
        (
            "[..|head_comment]",
            "a\n--- |\n\n#c\n---\n#e\nb\n",
            "[\"\"]\n[\"\"]\n[\"#e\"]\n",
        ),
        ("[..|style]", "a\n--- >\n\n#c\n", "[\"\"]\n[\"folded\"]\n"),
        ("di", "a\n--- |\n#c\n#d\n---\nb\n", "0\n1\n2\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I0"])?;
        assert_eq!((code, out.as_str()), (0, want), "{filter} {doc:?}");
    }
    Ok(())
}

/// Text at column 0 below a later document's `--- |` is refused, as yq refuses it (exit 1), with
/// blank lines or comments before it too.
#[test]
fn column0_text_below_a_later_documents_block_scalar_is_refused_8239() -> Result<()> {
    for doc in [
        "a\n--- |\nfoo\n",
        "a\n--- |\n#c\n\nfoo\n",
        "a\n--- |\n\nfoo\n",
        "a\n--- |\n  \nfoo\n",
        "a\n--- |\n-\n",
        "a\n--- |\n#c\n-\n",
        "a\n--- |\n#c\n#d\n[x]\n",
        "--- |\n#c\n--- |\nfoo\n",
        "a\n--- >\n#c\nfoo\n",
        "a\n--- |2\nfoo\n",
        "a\r\n--- |\r\nfoo\r\n",
        "x: 1\n--- &a !!str |- # h\n#c\nb: 1\n",
    ] {
        let (_, code) = run_yq_stdin(".", doc, &["-o=json", "-I0"])?;
        assert_eq!(code, 1, "{doc:?}");
    }
    Ok(())
}

/// `from_yaml` reads the first document alone, as yq's decoder does, so the refused text below a
/// later document is never reached, except for its first token, which go-yaml's scanner still reads:
/// one that fails to scan, or may, is yq's error too.
#[test]
fn from_yaml_reads_the_first_document_before_the_refused_text_8239() -> Result<()> {
    let from_yaml = |text: &str| -> Result<(String, i32)> {
        let json = serde_json::to_string(text)?;
        run_yq_stdin("from_yaml", &json, &["-p=json", "-o=json", "-I0"])
    };
    for line in [
        "foo", "- a", "? x", "]", ",", "{a", "a: b: c", "!t x", "!<x>", "&b x", "*a", "'q' x",
        "\"q\"", "|-", "| # c", "|-  ", "> #c",
    ] {
        let text = format!("a\n--- |\n{line}\n");
        assert_eq!(from_yaml(&text)?, ("\"a\"\n".to_string(), 0), "{text:?}");
    }
    assert_eq!(
        from_yaml("a: |\n  x\n--- |\nfoo\n")?,
        ("{\"a\":\"x\\n\"}\n".to_string(), 0)
    );
    for line in [
        "@x", "`x", "'q", "& x", "* x", "!<x", "|x", ">9x", "|0", "|  x",
    ] {
        let text = format!("a\n--- |\n{line}\n");
        assert_eq!(from_yaml(&text)?.1, 1, "{text:?}");
    }
    Ok(())
}

/// Text indented below the comments keeps the reading it had: yq refuses it after a later
/// document's marker, and reads it under `--front-matter`, where the comment joins the header line.
#[test]
fn indented_text_below_the_comment_keeps_its_reading_8239() -> Result<()> {
    let (out, code) = run_yq_stdin(".", "a\n--- |\n#c\n  foo\n", &["-o=json", "-I0"])?;
    assert_eq!((code, out.as_str()), (0, "\"a\"\n\"#c\\n  foo\\n\"\n"));
    Ok(())
}

/// Runs `succinctly yq ARGS f0.yml` over `text` and returns stdout, the exit code and what the
/// file holds afterwards.
fn run_file(args: &[&str], text: &str) -> Result<(String, i32, String)> {
    let dir = TempDir::new()?;
    let path = dir.path().join("f0.yml");
    std::fs::write(&path, text)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .arg(&path)
        .output()?;
    let after = std::fs::read_to_string(&path)?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
        after,
    ))
}

#[test]
fn front_matter_and_in_place_read_the_comment_as_a_comment_8239() -> Result<()> {
    for doc in [
        "--- |\n#c\n---\nbody\n",
        "--- |\n\n#c\n---\nbody\n",
        "--- >\n#c\n---\nbody\n",
    ] {
        let (out, code, _) = run_file(&["--front-matter=extract", "-o=json", "-I0", "."], doc)?;
        assert_eq!((code, out.as_str()), (0, "\"\"\n"), "{doc:?}");
    }
    for (doc, written) in [
        ("a\n--- |\n#c\n---\nb\n", "a\n---\n\n---\nb\n"),
        ("x: 1\n--- >\n\n#c\n--- y\n", "x: 1\n---\n\n---\ny\n"),
    ] {
        let (_, code, after) = run_file(&["-i", "."], doc)?;
        assert_eq!((code, after.as_str()), (0, written), "{doc:?}");
    }
    Ok(())
}
