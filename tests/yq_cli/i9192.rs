//! #9192: a text that is a byte-order mark and then nothing but spaces, line breaks and `#`
//! comments is `EOF` to yq's decoder (the header step that would make a null document of it does
//! not run after a mark). With a header in front of the mark, or a marker after it, the text still
//! decodes. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn eof(text: &str) -> Result<()> {
    let filter = format!("\"{text}\" | from_yaml");
    let (stdout, code) = run_yq_stdin(&filter, "x\n", JSON)?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    Ok(())
}

#[test]
fn test_from_yaml_of_a_mark_and_no_content_is_eof_9192() -> Result<()> {
    for text in [
        "\u{feff}  ",
        "\u{feff}# c",
        "\u{feff}  # c",
        "\u{feff}\\n",
        "\u{feff}\\n\\n",
        "\u{feff}\\n# c",
        "\u{feff}# c\\n# d",
        "\u{feff} \\n # c\\n",
        "\u{feff}\\r\\n",
        "\u{feff}\u{feff}",
        "\u{feff}\u{feff}# c\\n",
    ] {
        eof(text)?;
    }
    Ok(())
}

#[test]
fn test_from_yaml_of_no_content_after_a_header_or_with_a_marker_is_null_9192() -> Result<()> {
    for text in [
        "---\\n\u{feff}",
        "\\n\u{feff}# c",
        "# c\\n\u{feff}\u{feff}\\n",
        "\u{feff}---",
        "\u{feff}\\n---",
    ] {
        let filter = format!("\"{text}\" | from_yaml");
        let (stdout, code) = run_yq_stdin(&filter, "x\n", JSON)?;
        assert_eq!((stdout.as_str(), code), ("null\n", 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_from_yaml_reads_content_after_a_paragraph_separator_9192() -> Result<()> {
    // U+2029 ends the comment, as U+2028 does, so `b` is a document.
    let (stdout, code) = run_yq_stdin("\"\u{feff}# c\u{2029}b\" | from_yaml", "x\n", JSON)?;
    assert_eq!((stdout.as_str(), code), ("\"b\"\n", 0));
    Ok(())
}

#[test]
fn test_from_yaml_of_a_mark_and_no_content_is_null_without_the_header_step_9192() -> Result<()> {
    // With no header step the text is a document with no content, as for a text with no mark.
    let flags = ["-o=json", "-I=0", "--header-preprocess=false"];
    for text in [
        "\u{feff}# c",
        "\u{feff}  # c",
        "\u{feff}\\n",
        "\u{feff}\u{feff}",
    ] {
        let filter = format!("\"{text}\" | from_yaml");
        let (stdout, code) = run_yq_stdin(&filter, "x\n", &flags)?;
        assert_eq!((stdout.as_str(), code), ("null\n", 0), "{filter}");
    }
    Ok(())
}
