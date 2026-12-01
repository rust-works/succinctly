//! #8253: yq reads the front matter it splits off as a file of its own, so the line break after its
//! opening `--- text` line is lost as at the top of any input (#6276), and its split stops at a last
//! line that starts with fewer than three bytes left. With both reproduced under `--front-matter`,
//! column-0 text below the first document's `--- |` is refused as below a later one's (#8239).
//! Every expected output was captured from yq v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_stdin;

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

const EXTRACT: &[&str] = &["--front-matter=extract", "-o=json", "-I0", "."];

/// `(input, yq --front-matter=extract -o=json -I0 .)`.
const EXTRACT_ROWS: &[(&str, &str)] = &[
    // The break after the opening line's text is lost, in LF and CRLF.
    ("--- x\nyyy\n---\nbody\n", "\"xyyy\"\n"),
    ("--- x\r\nyyy\r\n---\r\nbody\r\n", "\"xyyy\"\n"),
    ("--- a: 1\nb\n", "{\"a\":1}\n"),
    // A comment the join makes of a header comment and the next line.
    ("--- | # hc\n!!str x\n---\nbody\n", "\"\"\n"),
    ("--- |\n#c\n  yyy\n---\nbody\n", "\"yyy\\n\"\n"),
    // A short last line is the body, not the front matter.
    ("--- x\ny\n", "\"x\"\n"),
    ("--- |\n\nf\n", "\"\"\n"),
    ("a\n", "null\n"),
    // A byte-order mark is kept in yq's front matter, which then has no header to slurp, and it
    // counts toward the three bytes.
    ("\u{feff}--- x\nyyy\n", "\"x yyy\"\n"),
    ("\u{feff}a\n", "\"a\"\n"),
    // A front matter that ends before the `--- |`.
    ("# c\n--- |\n\nfoo\n", "null\n"),
];

#[test]
fn front_matter_joins_the_line_after_its_opening_text_8253() -> Result<()> {
    for (doc, json) in EXTRACT_ROWS {
        let (out, code, _) = run_file(EXTRACT, doc)?;
        assert_eq!((code, out.as_str()), (0, *json), "{doc:?}");
    }
    // stdin reads the same way.
    let (out, code) = run_yq_stdin(".", "--- x\nyyy\n---\nbody\n", &EXTRACT[..3])?;
    assert_eq!((code, out.as_str()), (0, "\"xyyy\"\n"));
    // Not under `--header-preprocess=false`, which slurps no header.
    let mut args = vec!["--header-preprocess=false"];
    args.extend_from_slice(EXTRACT);
    let (out, code, _) = run_file(&args, "--- x\nyyy\n")?;
    assert_eq!((code, out.as_str()), (0, "\"x yyy\"\n"));
    Ok(())
}

/// `process` writes the short last line back as the body.
#[test]
fn process_writes_a_short_last_line_as_the_body_8253() -> Result<()> {
    let (out, code, _) = run_file(&["--front-matter=process", "."], "a\n")?;
    assert_eq!((code, out.as_str()), (0, "\na\n"));
    Ok(())
}

/// Column-0 text below the first document's `--- |` is refused (exit 1), in every mode, as below a
/// later document's (#8239).
#[test]
fn column0_text_below_the_first_documents_block_scalar_is_refused_8253() -> Result<()> {
    for doc in [
        "--- |\n\nfoo\n",
        "--- |\nfoo\n",
        "--- |\n#c\n\nfoo\n",
        "%YAML 1.2\n--- |\n\nfoo\n",
        "--- |\r\n\r\nfoo\r\n",
        "\u{feff}--- |\n\nfoo\n",
        "# c\n--- >-\n\nfoo\n",
    ] {
        let (_, code, _) = run_file(&["-o=json", "-I0", "."], doc)?;
        assert_eq!(code, 1, "{doc:?}");
        let (_, code) = run_yq_stdin(".", doc, &["-o=json", "-I0"])?;
        assert_eq!(code, 1, "{doc:?} on stdin");
    }
    for doc in ["--- |\n\nfoo\n---\nbody\n", "--- >\nfoo\n"] {
        for mode in ["--front-matter=extract", "--front-matter=process"] {
            let (_, code, _) = run_file(&[mode, "."], doc)?;
            assert_eq!(code, 1, "{mode} {doc:?}");
        }
    }
    let (_, code, _) = run_file(&["ea", "-o=json", "-I0", "."], "--- |\n\nfoo\n")?;
    assert_eq!(code, 1);
    // Without the slurp the header comment does not take the next line.
    let (_, code, _) = run_file(
        &["--header-preprocess=false", "-o=json", "-I0", "."],
        "--- | # hc\nfoo\n",
    )?;
    assert_eq!(code, 1);
    // With it, it does.
    let (out, code, _) = run_file(&["-o=json", "-I0", "."], "--- | # hc\nfoo\n")?;
    assert_eq!((code, out.as_str()), (0, "\"\"\n"));
    // `-i` leaves the file as it was.
    for (args, doc) in [
        (&["-i", "."][..], "--- |\n\nfoo\n"),
        (
            &["--front-matter=process", "-i", "."][..],
            "--- |\n\nfoo\n---\nbody\n",
        ),
    ] {
        let (_, code, after) = run_file(args, doc)?;
        assert_eq!((code, after.as_str()), (1, doc), "{args:?}");
    }
    Ok(())
}

/// `from_yaml` reads the first document in front of the refused text, as yq's decoder does.
#[test]
fn from_yaml_reads_the_first_document_before_the_refused_text_8253() -> Result<()> {
    let json = serde_json::to_string("--- |\n\nfoo\n")?;
    let (out, code) = run_yq_stdin("from_yaml", &json, &["-p=json", "-o=json", "-I0"])?;
    assert_eq!((code, out.as_str()), (0, "\"\"\n"));
    Ok(())
}

/// A `|` or `>` after node properties starts a block scalar, never a mapping key, so the text the
/// join puts after it (`--- &a |` / `a: 1` is `--- &a |a: 1`) is refused at the header.
#[test]
fn a_block_scalar_header_after_properties_is_not_a_key_8253() -> Result<()> {
    for doc in [
        "--- &a |\na: 1\n",
        "&a |a: 1\n",
        "!!str |a: 1\n",
        "&a |: 1\n",
        "--- !!str >-x: 1\n",
    ] {
        let (_, code) = run_yq_stdin(".", doc, &["-o=json", "-I0"])?;
        assert_eq!(code, 1, "{doc:?}");
    }
    let (_, code, _) = run_file(EXTRACT, "--- !!str |\na: 1\n")?;
    assert_eq!(code, 1);
    let (out, code) = run_yq_stdin(".", "&a k: v\n", &["-o=json", "-I0"])?;
    assert_eq!((code, out.as_str()), (0, "{\"k\":\"v\"}\n"));
    Ok(())
}

/// A block mapping or sequence on the first `---` line of a stream yq reads with no header slurp
/// is refused, as go-yaml refuses one on any marker line; the slurp takes the marker out of what
/// go-yaml reads, so the same line at the top of an input is read.
#[test]
fn a_block_collection_on_an_unslurped_first_marker_line_is_refused_8253() -> Result<()> {
    for doc in [
        "\u{feff}--- a: 1\n",
        "\u{feff}--- - x\n",
        "\u{feff}--- ? a\n",
        "\u{feff}--- &a b: 1\n",
        "\u{feff}--- \"q\": 1\n",
        "\u{feff}--- : x\n",
        "\u{feff}# c\n--- a: 1\n",
    ] {
        let (_, code) = run_yq_stdin(".", doc, &["-o=json", "-I0"])?;
        assert_eq!(code, 1, "{doc:?}");
    }
    for (doc, json) in [
        ("\u{feff}--- a:1\n", "\"a:1\"\n"),
        ("\u{feff}--- -x\n", "\"-x\"\n"),
        ("\u{feff}--- a # b: c\n", "\"a\"\n"),
        ("\u{feff}--- {a: 1}\n", "{\"a\":1}\n"),
        ("--- a: 1\n", "{\"a\":1}\n"),
    ] {
        let (out, code) = run_yq_stdin(".", doc, &["-o=json", "-I0"])?;
        assert_eq!((code, out.as_str()), (0, json), "{doc:?}");
    }
    let (_, code) = run_yq_stdin(
        ".",
        "--- a: 1\n",
        &["--header-preprocess=false", "-o=json", "-I0"],
    )?;
    assert_eq!(code, 1);
    // A front matter after a byte-order mark, or under `--header-preprocess=false`, is read so too.
    let (_, code, _) = run_file(EXTRACT, "\u{feff}--- a: 1\n  \n|\n")?;
    assert_eq!(code, 1);
    let mut args = vec!["--header-preprocess=false"];
    args.extend_from_slice(EXTRACT);
    for doc in ["--- a: 1\n\nf\n", "--- - x\n|\n"] {
        let (_, code, _) = run_file(&args, doc)?;
        assert_eq!(code, 1, "{doc:?}");
    }
    // An indented `---` there is text to yq, which reads it, so it is not refused (it is still read
    // as a marker here, as before).
    for doc in [
        "  --- >\n\nfoo\n",
        "  --- >-\nyyy\n---\nbody\n",
        "  --- &a |a: 1\n",
        "  --- !!str >-: 1\n---\nbody\n",
    ] {
        let (_, code, _) = run_file(&args, doc)?;
        assert_eq!(code, 0, "{doc:?}");
        let (_, code, _) = run_file(EXTRACT, &format!("\u{feff}{doc}"))?;
        assert_eq!(code, 0, "{doc:?} after a mark");
    }
    Ok(())
}

/// A later file of `--eval-all` is read with no header slurp, so a block collection on its first
/// `---` line is refused there, and a scalar is read.
#[test]
fn a_later_eval_all_files_marker_line_collection_is_refused_8253() -> Result<()> {
    let dir = TempDir::new()?;
    let first = dir.path().join("f1.yml");
    std::fs::write(&first, "x: 1\n")?;
    for (text, want) in [
        ("--- a: 1\n", None),
        ("--- - x\n", None),
        ("# c\n--- a: 1\n", None),
        ("--- |\n\nfoo\n", None),
        ("--- a\n", Some("{\"x\":1}\n\"a\"\n")),
        ("--- x\nyyy\n", Some("{\"x\":1}\n\"x yyy\"\n")),
    ] {
        let second = dir.path().join("f2.yml");
        std::fs::write(&second, text)?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "ea", "-o=json", "-I0", "."])
            .arg(&first)
            .arg(&second)
            .output()?;
        let code = output.status.code().unwrap_or(-1);
        match want {
            None => assert_eq!(code, 1, "{text:?}"),
            Some(json) => assert_eq!(
                (code, String::from_utf8(output.stdout)?.as_str()),
                (0, json),
                "{text:?}"
            ),
        }
    }
    Ok(())
}

/// Both of two byte-order marks are dropped under `--front-matter`, as yq and main drop them, and
/// a front matter after them is read with no header but printed as before.
#[test]
fn front_matter_after_two_marks_reads_as_before_8253() -> Result<()> {
    for (args, doc, want) in [
        (EXTRACT, "\u{feff}\u{feff}# c\na: 1\n", "{\"a\":1}\n"),
        (EXTRACT, "\u{feff}\u{feff}- a\n", "[\"a\"]\n"),
        (EXTRACT, "\u{feff}\u{feff}", "null\n"),
        (
            &["--front-matter=process", "."][..],
            "\u{feff}\u{feff}a: 1\n",
            "a: 1\n",
        ),
        (
            &["--front-matter=process", "."][..],
            "\u{feff}\u{feff}---\n",
            "---\n",
        ),
    ] {
        let (out, code, _) = run_file(args, doc)?;
        assert_eq!((code, out.as_str()), (0, want), "{args:?} {doc:?}");
    }
    // A second mark makes the marker line text to yq, which reads it; it is not refused.
    for doc in [
        "\u{feff}\u{feff}--- - a\n---\nb\n",
        "\u{feff}\u{feff}--- ? a\n---\n",
        "\u{feff}\u{feff}--- |\nfoo\n",
        "\u{feff}\u{feff}--- | # c\r\nx\r\n",
        "\u{feff}\u{feff}--- >+\n  x\n   y\nfoo # x\n---\nbody\n",
    ] {
        let (_, code, _) = run_file(EXTRACT, doc)?;
        assert_eq!(code, 0, "{doc:?}");
        let (_, code, _) = run_file(
            &[
                "--header-preprocess=false",
                "-i",
                "--front-matter=process",
                ".",
            ],
            doc,
        )?;
        assert_eq!(code, 0, "{doc:?} in place");
    }
    let (_, code, after) = run_file(
        &["--front-matter=process", "-i", "."],
        "\u{feff}\u{feff}- a\n",
    )?;
    assert_eq!((code, after.as_str()), (0, "- a\n"));
    let doc = "\u{feff}\u{feff}- a\n";
    let (_, code, after) = run_file(&["--front-matter=process", "-i", ".x = 1"], doc)?;
    assert_eq!((code, after.as_str()), (1, doc));
    Ok(())
}

/// A later file that starts with a byte-order mark keeps the `---` before its front matter under
/// `--front-matter=process`.
#[test]
fn a_later_marked_files_separator_is_kept_8253() -> Result<()> {
    let dir = TempDir::new()?;
    let first = dir.path().join("f1.yml");
    let second = dir.path().join("f2.yml");
    std::fs::write(&first, "---\na: 1\n---\nbody\n")?;
    std::fs::write(&second, "\u{feff}---\na: 1\n---\nbody\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "--front-matter=process", "."])
        .arg(&first)
        .arg(&second)
        .output()?;
    assert_eq!(
        String::from_utf8(output.stdout)?,
        "---\na: 1\n---\nbody\n---\na: 1\n---\nbody\n"
    );
    Ok(())
}

/// Column-0 text after the text of a `--- |` scalar is refused as after an empty one, and
/// `from_yaml` reads a first document's refused text on as it did, so its error stands.
#[test]
fn column0_text_after_a_marker_scalars_text_is_refused_8253() -> Result<()> {
    for doc in [
        "a\n--- |\n  x\nfoo\n",
        "a\n--- |\n  x\n#c\nfoo\n",
        "a\n--- >-\n  x\n\nfoo: 1\n",
        "a\n--- |\n  x\n...x\n",
        "a\n--- |\n  x\n  y\n- foo\n",
    ] {
        let (_, code) = run_yq_stdin(".", doc, &["-o=json", "-I0"])?;
        assert_eq!(code, 1, "{doc:?}");
    }
    let (out, code) = run_yq_stdin(".", "a\n--- |\n  x\n---\nfoo\n", &["-o=json", "-I0"])?;
    assert_eq!((code, out.as_str()), (0, "\"a\"\n\"x\\n\"\n\"foo\"\n"));
    let (_, code) = run_yq_stdin(
        ".",
        "--- |\n  x\nfoo\n",
        &["--header-preprocess=false", "-o=json", "-I0"],
    )?;
    assert_eq!(code, 1);
    let doc = "--- | #\n- a\n  x\n...x\n";
    let (_, code, after) = run_file(&["-i", "--front-matter=process", "."], doc)?;
    assert_eq!((code, after.as_str()), (1, doc));
    let (_, code, _) = run_file(EXTRACT, doc)?;
    assert_eq!(code, 1);
    let json = serde_json::to_string("--- | #\n#c\n---x\nx: 1\n")?;
    let (_, code) = run_yq_stdin("from_yaml", &json, &["-p=json", "-o=json", "-I0"])?;
    assert_eq!(code, 1);
    Ok(())
}
