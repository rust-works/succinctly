//! #8618: where yq's `line` and `column` put an empty document, and how `--eval-all` numbers lines.
//!
//! go-yaml marks an empty document's scalar at the start of the token after it: the next `---`, a
//! `...`, a directive, or the end of the stream, on the line after the last one. A document no token
//! marks is `[0,0]`: one yq makes up for a stream with none, and one whose text is all header that
//! yq's preprocessing sets aside. `--eval-all` slurps the header of its first file only.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin};

const POSITIONS: &str = "[..|[line,column]]";
const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
fn an_empty_document_is_at_the_token_after_it_8618() -> Result<()> {
    for (input, expected) in [
        ("a: 1\n---\n", "[[1,1],[1,4]]\n[[3,1]]\n"),
        // The end of a text with no final line break is on the line after it too.
        ("k: 1\n---", "[[1,1],[1,4]]\n[[3,1]]\n"),
        ("k: 1\n---\n...\n", "[[1,1],[1,4]]\n[[3,1]]\n"),
        ("k: 1\n---\n\n\n", "[[1,1],[1,4]]\n[[5,1]]\n"),
        ("k: 1\n---\n  \n", "[[1,1],[1,4]]\n[[4,1]]\n"),
        ("k: 1\n--- # c\n# d\n", "[[1,1],[1,4]]\n[[4,1]]\n"),
        ("k: 1\n---\n#c\n---\n", "[[1,1],[1,4]]\n[[4,1]]\n[[5,1]]\n"),
        (
            "k: 1\n---\n---\nj: 2\n",
            "[[1,1],[1,4]]\n[[3,1]]\n[[4,1],[4,4]]\n",
        ),
        ("k: 1\r\n---\r\n", "[[1,1],[1,4]]\n[[3,1]]\n"),
        (
            "- 1\n---\n%TAG ! t:\n--- 5\n",
            "[[1,1],[1,3]]\n[[3,1]]\n[[4,5]]\n",
        ),
        // Counted from the first content line, as every other position is (#4363).
        (
            "# c\n\nk: 1\n---\n---\n",
            "[[1,1],[1,4]]\n[[3,1]]\n[[4,1]]\n",
        ),
        // A property makes a node of its own, at the property.
        ("k: 1\n--- !!null\n", "[[1,1],[1,4]]\n[[2,5]]\n"),
        ("k: 1\n--- &a\n", "[[1,1],[1,4]]\n[[2,5]]\n"),
    ] {
        let (out, code) = run_yq_stdin(POSITIONS, input, JSON)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn a_text_of_header_alone_is_at_0_0_8618() -> Result<()> {
    for input in [
        "---\n",
        "---\n# c\n",
        "--- # c\n",
        "%YAML 1.2\n---\n",
        "# c\n",
        "\n",
        // The comment takes the next line with it (#6276), which leaves no content.
        "--- # c\n&b [1]\n",
        "--- # c\nk: 1\n",
    ] {
        let (out, code) = run_yq_stdin(POSITIONS, input, JSON)?;
        assert_eq!((out.as_str(), code), ("[[0,0]]\n", 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn with_no_header_set_aside_every_line_counts_8618() -> Result<()> {
    let off: &[&str] = &["--header-preprocess=false", "-o=json", "-I=0"];
    for (input, args, expected) in [
        ("---\n", off, "[[2,1]]\n"),
        ("---\n# c\n", off, "[[3,1]]\n"),
        ("--- # c\n", off, "[[2,1]]\n"),
        ("\u{feff}---\n", JSON, "[[2,1]]\n"),
        // A stream with no document at all is the one yq makes up, with or without a header.
        ("# c\n", off, "[[0,0]]\n"),
        ("\n", off, "[[0,0]]\n"),
        ("\u{feff}# c\n", JSON, "[[0,0]]\n"),
    ] {
        let (out, code) = run_yq_stdin(POSITIONS, input, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?} {args:?}");
    }
    Ok(())
}

fn yaml_file(text: &str) -> Result<NamedTempFile> {
    let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
    file.write_all(text.as_bytes())?;
    Ok(file)
}

#[test]
fn eval_all_sets_aside_the_first_files_header_only_8618() -> Result<()> {
    let ea: &[&str] = &["ea", "-o=json", "-I=0"];
    for (first, second, expected) in [
        ("# h\nk: 1\n", "# h\nk: 1\n", "[[1,1],[1,4],[2,1],[2,4]]\n"),
        ("k: 1\n", "# h\nk: 1\n", "[[1,1],[1,4],[2,1],[2,4]]\n"),
        ("# h\nk: 1\n", "k: 1\n", "[[1,1],[1,4],[1,1],[1,4]]\n"),
        ("k: 1\n", "---\n# c\n", "[[1,1],[1,4],[3,1]]\n"),
        ("k: 1\n", "---\n", "[[1,1],[1,4],[2,1]]\n"),
        ("k: 1\n", "\u{feff}---\n", "[[1,1],[1,4],[2,1]]\n"),
        (
            "k: 1\n",
            "---\n---\nx: 1\n",
            "[[1,1],[1,4],[2,1],[3,1],[3,4]]\n",
        ),
        ("---\n# c\n", "---\n# c\n", "[[0,0],[3,1]]\n"),
        ("---\n# c\n", "k: 1\n", "[[0,0],[1,1],[1,4]]\n"),
    ] {
        let (a, b) = (yaml_file(first)?, yaml_file(second)?);
        let (out, err, code) = run_yq_files(POSITIONS, &[a.path(), b.path()], ea)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "{first:?} {second:?}"
        );
    }
    Ok(())
}

#[test]
fn every_file_sets_its_header_aside_without_eval_all_8618() -> Result<()> {
    for (first, second, expected) in [
        ("k: 1\n", "---\n# c\n", "[[1,1],[1,4]]\n[[0,0]]\n"),
        (
            "# h\nk: 1\n",
            "# h\nk: 1\n",
            "[[1,1],[1,4]]\n[[1,1],[1,4]]\n",
        ),
        ("k: 1\n", "\u{feff}---\n", "[[1,1],[1,4]]\n[[2,1]]\n"),
    ] {
        let (a, b) = (yaml_file(first)?, yaml_file(second)?);
        let (out, err, code) = run_yq_files(POSITIONS, &[a.path(), b.path()], JSON)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "{first:?} {second:?}"
        );
    }
    Ok(())
}

#[test]
fn a_front_matter_of_header_alone_is_at_0_0_8618() -> Result<()> {
    let extract: &[&str] = &["--front-matter=extract", "-o=json", "-I=0"];
    for input in [
        "---\n# c\n---\nb\n",
        "--- # c\n---\nb\n",
        "--- # c\nz: 0\n---\nb\n",
    ] {
        let file = tempfile::Builder::new().suffix(".md").tempfile()?;
        std::fs::write(file.path(), input)?;
        let (out, err, code) = run_yq_files(POSITIONS, &[file.path()], extract)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("[[0,0]]\n", "", 0),
            "{input:?}"
        );
    }
    Ok(())
}
