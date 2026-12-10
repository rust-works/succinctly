//! #8664: a directive other than `%YAML` ends yq's header, so after its `---` every further
//! marker starts a document of its own. Expected output is yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

const DOCS: &str = "[document_index, tag]";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_documents(input: &str, tags: &[&str]) -> Result<()> {
    let expected: String = tags
        .iter()
        .enumerate()
        .map(|(i, tag)| format!("[{i},\"{tag}\"]\n"))
        .collect();
    assert_eq!(run_yq_stdin(DOCS, input, JSON)?, (expected, 0), "{input:?}");
    Ok(())
}

#[test]
fn markers_after_a_tag_directive_are_documents() -> Result<()> {
    assert_documents("%TAG ! t:\n---\n---\n", &["!!null", "!!null"])?;
    assert_documents("%TAG ! t:\n---\n---\nx\n", &["!!null", "!!str"])?;
    assert_documents("%TAG ! t:\n---\n---\n---\n", &["!!null"; 3])?;
    assert_documents("%TAG ! t:\n---\n---\n...\n", &["!!null", "!!null"])?;
    assert_documents("%TAG ! t:\n--- # c\n--- &a\n", &["!!null", "!!null"])?;
    assert_documents("%YAML 1.1\n%TAG ! t:\n---\n---\nx\n", &["!!null", "!!str"])?;
    assert_documents("# c\n%TAG ! t:\n---\n# d\n---\nx\n", &["!!null", "!!str"])
}

#[test]
fn a_tag_directive_behind_a_leading_marker_takes_one_marker() -> Result<()> {
    assert_documents("---\n%TAG ! t:\n---\n", &["!!null"])?;
    assert_documents("---\n%TAG ! t:\n---\nx\n", &["!!str"])?;
    assert_documents("---\n%TAG ! t:\n---\n...\n", &["!!null"])?;
    assert_documents("---\n%TAG ! t:\n---\n---\n", &["!!null", "!!null"])?;
    assert_documents("---\n%TAG ! t:\n--- # c\n---\ny\n", &["!!null", "!!str"])?;
    assert_documents("---\n---\n%TAG ! t:\n---\n---\nx\n", &["!!null", "!!str"])
}

#[test]
fn a_directive_after_the_tag_directive_s_marker_starts_a_document() -> Result<()> {
    for head in ["", "---\n"] {
        for second in ["%TAG ! t:", "%YAML 1.1"] {
            let input = format!("{head}%TAG ! t:\n---\n{second}\n---\nx\n");
            assert_documents(&input, &["!!null", "!!str"])?;
        }
    }
    Ok(())
}

#[test]
fn the_documents_are_printed_apart() -> Result<()> {
    for (input, expected) in [
        ("%TAG ! t:\n---\n---\nx\n", "\n---\nx\n"),
        ("---\n%TAG ! t:\n---\n---\nx\n", "---\n---\nx\n"),
        ("%YAML 1.1\n%TAG ! t:\n---\n---\nx\n", "%YAML 1.1\n---\nx\n"),
    ] {
        let out = run_yq_stdin(".", input, &[])?;
        assert_eq!(out, (expected.to_string(), 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn a_null_first_document_with_no_header_ends_its_line() -> Result<()> {
    for (input, expected) in [
        ("%TAG ! t:\n---\n", "\n"),
        ("%TAG ! t:\n---\n---\n", "\n---\n\n"),
        ("%TAG ! t:\n--- &a\n", "\n"),
        ("&a\n", "\n"),
        ("!!null\n", "\n"),
        // With a header, the header's own line break is the only one.
        ("---\n", "---\n"),
        ("# c\n%TAG ! t:\n---\n", "# c\n"),
    ] {
        let out = run_yq_stdin(".", input, &[])?;
        assert_eq!(out, (expected.to_string(), 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn markers_with_no_other_directive_stay_one_document() -> Result<()> {
    assert_documents("---\n---\nx\n", &["!!str"])?;
    assert_documents("%YAML 1.1\n---\n---\nx\n", &["!!str"])
}
