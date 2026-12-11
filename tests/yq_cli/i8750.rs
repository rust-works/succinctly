//! A block scalar whose first line starts with a blank needs an indentation indicator, and it has
//! to count from the node the block hangs from (#8750). `.` dropped it for a tab, and in a
//! sequence item at `-I` 3 to 9 the digit was `-I` while the content sits two columns in from its
//! `- `, so yq v4.53.3 refuses or misreads what it wrote; this writes the digit its reader counts.

use crate::run_yq_stdin;
use anyhow::Result;

fn run(filter: &str, doc: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, doc, args)?;
    assert_eq!(code, 0, "{args:?} {filter} over {doc:?}: {out}");
    Ok(out)
}

#[test]
fn a_tab_first_block_keeps_its_indicator_on_dot_8750() -> Result<()> {
    for (doc, want) in [
        ("a: >2-\n  \tx\n", "a: >2-\n  \tx\n"),
        ("a: |2-\n  \tx\n", "a: |2-\n  \tx\n"),
        ("- |2-\n  \tx\n", "- |2-\n  \tx\n"),
    ] {
        assert_eq!(run(".", doc, &[])?, want, "{doc:?}");
    }
    Ok(())
}

#[test]
fn the_digit_counts_from_the_node_the_block_hangs_from_8750() -> Result<()> {
    for (doc, args, want) in [
        // Two under a `- `, whatever `-I` is.
        ("- |2-\n   x\n", &["-I4"][..], "- |2-\n   x\n"),
        ("- |2-\n   x\n", &["-I9"], "- |2-\n   x\n"),
        ("- |2-\n  \tx\n", &["-I3"], "- |2-\n  \tx\n"),
        // One step under a mapping key.
        ("a: |2-\n   x\n", &["-I4"], "a: |4-\n     x\n"),
        // A key in a sequence item sits at the dash's column and two, and its block snaps to the
        // next multiple of the step from there.
        ("- a: |2-\n     x\n", &["-I3"], "- a: |1-\n    x\n"),
    ] {
        assert_eq!(run(".", doc, args)?, want, "{args:?} over {doc:?}");
    }
    Ok(())
}

/// Every nesting of a mapping key and a sequence item, at every `-I`, on both routes: what is
/// written reads back as the value that went in.
#[test]
fn a_blank_first_block_reads_back_at_every_indent_8750() -> Result<()> {
    let json = ["-o=json", "-I=0"];
    for lines in [vec!["\tx"], vec![" x"], vec!["\t x"], vec![" x", "y"]] {
        let body = |parent: usize| -> String {
            lines
                .iter()
                .map(|line| format!("{}{line}\n", " ".repeat(parent + 2)))
                .collect()
        };
        for doc in [
            format!("k: |2-\n{}", body(0)),
            format!("- |2-\n{}", body(0)),
            format!("k:\n  - |2-\n{}", body(2)),
            format!("- k: |2-\n{}", body(2)),
            format!("- - |2-\n{}", body(2)),
            format!("a:\n  b: |2-\n{}", body(2)),
            format!("- k:\n    - |2-\n{}", body(4)),
            format!("m:\n  - k: |2-\n{}", body(4)),
        ] {
            let value = run(".", &doc, &json)?;
            for step in 2..=9 {
                let indent = format!("-I{step}");
                for filter_args in [vec![indent.as_str()], vec!["-P", indent.as_str()]] {
                    let written = run(".", &doc, &filter_args)?;
                    assert_eq!(
                        run(".", &written, &json)?,
                        value,
                        "{filter_args:?} over {doc:?} wrote {written:?}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn a_tagged_or_styled_blank_first_block_reads_back_8750() -> Result<()> {
    let json = ["-o=json", "-I=0"];
    let doc = "s:\n  - a: !!str \" x\"\n  - - \"\\tx\"\n  - \" x\"\nm:\n  n: \"\\t x\"\n";
    let value = run(".", doc, &json)?;
    for filter in [
        ".s[0].a style=\"literal\"",
        ".s[1][0] style=\"folded\"",
        ".s[2] style=\"literal\"",
        ".m.n style=\"literal\"",
    ] {
        for step in 2..=9 {
            let written = run(filter, doc, &[&format!("-I{step}")])?;
            assert_eq!(
                run(".", &written, &json)?,
                value,
                "-I{step} {filter} wrote {written:?}"
            );
        }
    }
    Ok(())
}

/// A string read from JSON is written as a block by the encoder's rules (#3587), and its digit
/// counts from its owner too.
#[test]
fn a_json_sourced_blank_first_block_reads_back_at_every_indent_8750() -> Result<()> {
    let json = ["-o=json", "-I=0"];
    for doc in [
        r#"[{"k":" x\ny"}]"#,
        r#"[" x\ny"]"#,
        r#"[[" x\ny"]]"#,
        r#"{"a":[{"k":"\tx\ny"}]}"#,
        r#"{"a":{"b":" x\ny"}}"#,
    ] {
        let value = run(".", doc, &["-p", "json", "-o=json", "-I=0"])?;
        for step in 2..=9 {
            let written = run(".", doc, &["-p", "json", &format!("-I{step}")])?;
            assert_eq!(
                run(".", &written, &json)?,
                value,
                "-I{step} over {doc} wrote {written:?}"
            );
        }
    }
    Ok(())
}
