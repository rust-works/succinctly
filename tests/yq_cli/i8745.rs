//! A write left a folded scalar reading back as another string: an extra newline before a
//! more-indented line (#8745). yq v4.53.3 does the same, which is not followed (ADR-0018); where
//! yq's own output reads back unchanged these are its bytes. A kept (`>+`) run still gains go-yaml's
//! line (#8749).

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

/// Runs `filter` over `doc` and reads `.a` back from what it wrote.
fn read_back(doc: &str, filter: &str) -> Result<(String, String)> {
    let (written, code) = run_yq_stdin(filter, doc, &[])?;
    assert_eq!(code, 0, "{filter} over {doc:?}");
    let (value, code) = run_yq_stdin(".a", &written, JSON)?;
    assert_eq!(code, 0, "reading back {written:?}");
    Ok((written, value))
}

#[test]
fn a_write_keeps_the_value_of_a_folded_scalar_8745() -> Result<()> {
    for doc in [
        "a: >\n  x\n    more\n",
        "a: >-\n  x\n    more\n  y\n",
        "a: >\n  x\n\n    more\n\n  y\n",
        "a: >2-\n    x\n  y\n  z\n",
        "a: >\n\n  x\n    more\n",
        "a: >\n  x\n  \tmore\n  y\n",
    ] {
        let (value, _) = run_yq_stdin(".a", doc, JSON)?;
        for filter in [".z = 1", ".a |= .", "sort_keys(.)"] {
            let (written, back) = read_back(doc, filter)?;
            assert_eq!(back, value, "{filter} over {doc:?} wrote {written:?}");
            // And a second write leaves it alone.
            let (_, again) = read_back(&written, ".y = 2")?;
            assert_eq!(again, value, "{filter} then a second write over {doc:?}");
        }
    }
    Ok(())
}

#[test]
fn a_computed_folded_string_reads_back_8745() -> Result<()> {
    for value in [
        "\"x\\n  more\"",
        "\"x\\n  more\\n\"",
        "\" x\\ny\\nz\"",
        "\"\\n x\"",
        "\"\\tx\\ny\\nz\"",
        "\"\\t\"",
    ] {
        let doc = format!("a: {value}\n");
        let (want, _) = run_yq_stdin(".a", &doc, JSON)?;
        let (written, back) = read_back(&doc, ".a style=\"folded\"")?;
        assert!(written.starts_with("a: >"), "{written:?}");
        assert_eq!(back, want, "{value} wrote {written:?}");
    }
    Ok(())
}

/// The line after a kept run stays: a trailing comment and `-0` take its place, so without it
/// they would cost the value a newline (#8749).
#[test]
fn a_kept_run_keeps_its_last_line_for_a_comment_and_nul_8745() -> Result<()> {
    for (doc, filter, args, want) in [
        (
            "a: # kc\n  >+\n    y\n\nb: 1\n",
            ".",
            &[][..],
            "a: >+\n  y\n\n # kc\nb: 1\n",
        ),
        (
            "a: !foo >+ # c\n  y\n\nb: 1\n",
            ".z = 1",
            &[],
            "a: !foo >+\n  y\n\n # c\nb: 1\nz: 1\n",
        ),
        ("a: >+\n  y\n\n", ".", &["-0"], "a: >+\n  y\n\n\0"),
    ] {
        let got = run_yq_stdin(filter, doc, args)?;
        assert_eq!(got, (want.to_string(), 0), "{filter} {args:?} over {doc:?}");
    }
    Ok(())
}

/// A string that starts with a tab gets the indentation indicator yq leaves out, without which
/// yq cannot read the block.
#[test]
fn a_block_that_starts_with_a_tab_has_an_indicator_8745() -> Result<()> {
    for (style, want) in [
        ("literal", "a: |2-\n  \tx\n"),
        ("folded", "a: >2-\n  \tx\n"),
    ] {
        let filter = format!(".a style=\"{style}\"");
        let got = run_yq_stdin(&filter, "a: \"\\tx\"\n", &[])?;
        assert_eq!(got, (want.to_string(), 0), "{style}");
    }
    Ok(())
}

/// Captured from yq v4.53.3, whose output reads back unchanged for these.
#[test]
fn folded_scalars_yq_writes_correctly_are_unchanged_8745() -> Result<()> {
    for (doc, want) in [
        ("a: >\n  x\n  y\n", "a: >\n  x y\n\nz: 1\n"),
        ("a: >-\n  x\n\n  y\n", "a: >-\n  x\n\n  y\nz: 1\n"),
    ] {
        let got = run_yq_stdin(".z = 1", doc, &[])?;
        assert_eq!(got, (want.to_string(), 0), "{doc:?}");
    }
    Ok(())
}
