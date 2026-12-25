//! #9172: a slice, sequence or node bound to a variable lost its `line`, `column`, `style`, `anchor`
//! and comments when it was read after a stage that is no value write: a metadata write, `sort_keys`,
//! a merge of the root, a construction. Every expected value was captured from yq v4.53.3. A read
//! after a value write is in `i9008.rs`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// An anchor, comments, a tag and a quoted scalar, but no alias.
const RICH: &str = "k: 1\na:\n  - 0\n  # head of one\n  - &one {p: 1} # line of one\n  # foot of one\n\n  - !!str 7 # tagged\n  - \"dq\" # quoted\nc: x\n";

const ALIAS: &str =
    "x: &v 1\na:\n  - 0\n  - &one {p: 1} # line of one\n  - \"dq\"\n  - *v\nb: *v\nc: 1\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (format!("{expected}\n").as_str(), "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// The slice of group 1, after a metadata write, `sort_keys`, a merge and stages that hand on another value.
#[test]
fn a_bound_slice_keeps_its_metadata_after_any_stage_9172() -> Result<()> {
    check(
        RICH,
        &[
            (
                r#".a[1:] as $s | .a[1] line_comment = "n" | $s | .[0] | [line, style, anchor, line_comment]"#,
                r#"[5,"flow","one","line of one"]"#,
            ),
            (
                ".a[1:] as $s | sort_keys(.) | $s | .[0] | [line, style, anchor, line_comment]",
                r#"[5,"flow","one","line of one"]"#,
            ),
            (
                r#".a[1:] as $s | . * {"q": 1} | $s | .[0] | [line, style, anchor, line_comment]"#,
                r#"[5,"flow","one","line of one"]"#,
            ),
            (
                r#".a[1:] as $s | .a[1] style = "double" | $s[0] | [line, style, anchor, line_comment]"#,
                r#"[5,"flow","one","line of one"]"#,
            ),
            (
                r#".a[1:] as $s | ... comments = "" | $s[0] | [line, line_comment]"#,
                r#"[5,"line of one"]"#,
            ),
            (
                r#".a[1:] as $s | .a style = "flow" | $s | map(line)"#,
                "[5,8,9]",
            ),
            (
                ".a[1:] as $s | sort_keys(.) | .c = 1 | $s[1] | [line, column]",
                "[8,5]",
            ),
            (
                r#".a[1:] as $s | {"q": 1} | $s[2] | [line, style]"#,
                r#"[9,"double"]"#,
            ),
            (".a[1:] as $s | 5 | $s[0] | line", "5"),
            (
                ".a[1:] as $s | .a | length | ($s | .[1]) | line_comment",
                r#""tagged""#,
            ),
            (".a[1:] as $s | .a[] | $s[] | line", "5\n8\n9"),
        ],
    )
}

/// A whole sequence (group 2), one element and the root, and an index that is a variable.
#[test]
fn a_bound_sequence_or_node_keeps_its_metadata_after_any_stage_9172() -> Result<()> {
    check(
        RICH,
        &[
            (
                ".a as $s | sort_keys(.) | $s[1] | [line, style, anchor, line_comment]",
                r#"[5,"flow","one","line of one"]"#,
            ),
            (".a as $s | .a[1] = 99 | $s[1] | line", "5"),
            (".a as $s | .b = 1 | $s[1] | line", "5"),
            (".a as $s | sort_keys(.) | $s | .[1] | line", "5"),
            (".a as $s | sort_keys(.) | $s[1]? | line", "5"),
            (
                r#".a as $s | .c line_comment = "n" | $s[1] | [line, style, anchor, line_comment]"#,
                r#"[5,"flow","one","line of one"]"#,
            ),
            (
                r#".a as $s | 1 as $i | .c line_comment = "n" | $s[$i] | line"#,
                "5",
            ),
            (".a as $s | 1 as $i | sort_keys(.) | $s[$i] | line", "5"),
            (
                r#".a[1] as $s | . * {"q": 1} | $s | [line, anchor]"#,
                r#"[5,"one"]"#,
            ),
            (".a[1] as $s | sort_keys(.) | $s.p | line", "5"),
            (". as $s | sort_keys(.) | $s.c | line", "10"),
            (
                ".a as $s | sort_keys(.) | $s[] | select(line > 5) | line",
                "8\n9",
            ),
            (".a as $s | .a[] | select(. == 99) | $s | .[1] | line", "5"),
        ],
    )
}

/// The same stages on a document with an alias, where a write still loses them (limitations.md).
#[test]
fn a_document_with_an_alias_keeps_them_too_9172() -> Result<()> {
    check(
        ALIAS,
        &[
            (
                ".a[1:] as $s | sort_keys(.) | $s | .[0] | [line, anchor, line_comment, style]",
                r#"[4,"one","line of one","flow"]"#,
            ),
            (
                r#".a as $s | . * {"q": 1} | $s[1] | [line, anchor]"#,
                r#"[4,"one"]"#,
            ),
        ],
    )
}
