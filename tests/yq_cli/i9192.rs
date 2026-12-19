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

fn decoded(text: &str, flags: &[&str]) -> Result<(String, i32)> {
    run_yq_stdin(&format!("\"{text}\" | from_yaml"), "x\n", flags)
}

#[test]
fn test_from_yaml_header_step_drops_a_mark_after_a_crlf_first_line_9192() -> Result<()> {
    // yq's header step drops the mark that starts the second line when the first line is blank
    // or a `---` marker and ends in `\r\n`; every row was captured from yq v4.53.3.
    for (text, want) in [
        ("\u{feff}\\r\\n\u{feff}b", "\"b\"\n"),
        ("\u{feff}  \\r\\n\u{feff}b", "\"b\"\n"),
        ("\u{feff}---\\r\\n\u{feff}b", "\"b\"\n"),
        ("\u{feff}--- \\r\\n\u{feff}b", "\"b\"\n"),
        ("\u{feff}\u{2028}\\r\\n\u{feff}b", "\"b\"\n"),
        ("\u{feff}\\r\\n\u{feff}\u{feff}b", "\"\u{feff}b\"\n"),
        ("\u{feff}---\\r\\n\u{feff}", "null\n"),
    ] {
        assert_eq!(decoded(text, JSON)?, (want.to_owned(), 0), "{text}");
    }
    eof("\u{feff}\\r\\n\u{feff}")?;
    // A line break and a comment after that mark are read in ways of their own: the mark stays.
    eof("\u{feff}\\r\\n\u{feff}# c\\na: 1")?;
    eof("\u{feff}---\\r\\n\u{feff}\\n# c\\na: 1")?;
    eof("\u{feff}\\r\\n\u{feff}? a\\n: b")?;
    eof("\u{feff}\\r\\n\u{feff} # c\\nb")
}

#[test]
fn test_from_yaml_keeps_a_mark_that_the_header_step_does_not_drop_9192() -> Result<()> {
    // After a first line that ends in `\n` alone, a comment, a marker with a comment, a second
    // line, or with the header step off, the mark is text.
    let off = ["-o=json", "-I=0", "--header-preprocess=false"];
    for (text, flags) in [
        ("\u{feff}\\n\u{feff}b", JSON),
        ("\u{feff}# c\\r\\n\u{feff}b", JSON),
        ("\u{feff}--- # c\\r\\n\u{feff}b", JSON),
        ("\u{feff}\\r\\n\\r\\n\u{feff}b", JSON),
        ("\u{feff}\\r\\n\u{feff}b", &off),
        ("\u{feff}---\\r\\n\u{feff}b", &off),
    ] {
        assert_eq!(
            decoded(text, flags)?,
            ("\"\u{feff}b\"\n".to_owned(), 0),
            "{text}"
        );
    }
    Ok(())
}

#[test]
fn test_from_yaml_drops_the_mark_before_text_that_only_looks_like_an_indicator_9192() -> Result<()>
{
    // After a `\r\n` first line the header step drops the second mark, also before a plain scalar
    // that starts with `?`, `---` or `...` but is no indicator, because a character follows it
    // (`?x`, `---x`, `----`, `...x`, `---#c`). Every row was captured from yq v4.53.3.
    for head in ["---", "", "--- "] {
        for (tail, want) in [
            ("?x", "\"?x\"\n"),
            ("---x", "\"---x\"\n"),
            ("----", "\"----\"\n"),
            ("...x", "\"...x\"\n"),
            ("....", "\"....\"\n"),
            ("---#c", "\"---#c\"\n"),
            (" ?x", "\"?x\"\n"),
            (" ---x", "\"---x\"\n"),
            (" ....", "\"....\"\n"),
        ] {
            let text = format!("\u{feff}{head}\\r\\n\u{feff}{tail}");
            assert_eq!(decoded(&text, JSON)?, (want.to_owned(), 0), "{text:?}");
        }
    }
    Ok(())
}

#[test]
fn test_from_yaml_keeps_the_mark_before_a_real_indicator_after_a_crlf_line_9192() -> Result<()> {
    // Still different from yq, which drops the mark here and reads the indicator (`{"a":null}` for
    // `? a`, the text `---` for `---`): the mark stays as text. Pinned so a change to it is a
    // decision; the rows stay open on #9192.
    for (tail, ours) in [
        ("? a", "\u{feff}? a"),
        ("---", "\u{feff}---"),
        ("...", "\u{feff}..."),
    ] {
        let text = format!("\u{feff}---\\r\\n\u{feff}{tail}");
        let (stdout, code) = decoded(&text, JSON)?;
        assert_eq!(
            (stdout.as_str(), code),
            (format!("\"{ours}\"\n").as_str(), 0),
            "{text:?}"
        );
    }
    Ok(())
}

#[test]
fn test_from_yaml_keeps_the_mark_before_a_marker_ended_by_a_unicode_break_9192() -> Result<()> {
    // At the very start of the line after the `\r\n` header, `---` and `...` end at U+0085,
    // U+2028 and U+2029 too, so the mark stays there: treating the marker as plain text dropped the
    // mark and then lost everything after the break. Still different from yq v4.53.3, which drops
    // the mark and keeps the whole text (`---` U+2028 `b`), so this pins what succinctly prints.
    for head in ["---", ""] {
        for (tail, ours) in [
            ("---\u{2028}b", "\u{feff}---\\u2028b"),
            ("---\u{2029}b", "\u{feff}---\\u2029b"),
            ("---\u{85}b", "\u{feff}--- b"),
            ("...\u{2028}b", "\u{feff}...\\u2028b"),
            ("...\u{2029}", "\u{feff}..."),
            ("---\u{2028}", "\u{feff}---"),
        ] {
            let text = format!("\u{feff}{head}\\r\\n\u{feff}{tail}");
            let (stdout, code) = decoded(&text, JSON)?;
            assert_eq!(
                (stdout.as_str(), code),
                (format!("\"{ours}\"\n").as_str(), 0),
                "{text:?}"
            );
        }
        // After a blank the marker is text, and the mark goes, as in yq.
        let text = format!("\u{feff}{head}\\r\\n\u{feff} ---\u{2028}b");
        assert_eq!(
            decoded(&text, JSON)?,
            ("\"---\\u2028b\"\n".to_owned(), 0),
            "{text:?}"
        );
    }
    Ok(())
}
