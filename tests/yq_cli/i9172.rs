//! #9172: a slice, sequence or node bound to a variable lost its `line`, `column`, `style`, `anchor`
//! and comments when it was read after a stage that is no value write: a metadata write, `sort_keys`,
//! a merge of the root, a construction. Every expected value was captured from yq v4.53.3. A read
//! after a value write is in `i9008.rs`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const BASIC: &str = "a:\n  - 10\n  - 20\n  - 30\nb: 5\n";

const MAP: &str = "k: 1\nm:\n  p: 10\n  q: 20\nc: x\n";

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

/// A whole sequence (group 2), a mapping, one element and the root, and an index that is a variable.
#[test]
fn a_bound_sequence_or_node_keeps_its_metadata_after_any_stage_9172() -> Result<()> {
    check(
        BASIC,
        &[
            (".a as $s | .a[1] = 99 | $s[1] | line", "3"),
            (".a as $s | .b = 1 | $s[1] | line", "3"),
            (".a as $s | .a[1] = 99 | $s[1:3] | .[0] | line", "3"),
        ],
    )?;
    check(
        MAP,
        &[
            (
                r#".m as $m | .c = "y" | $m.p | [., line, path, key, (parent | line)]"#,
                r#"[10,3,["m","p"],"p",3]"#,
            ),
            (".m as $m | .m.p = 99 | $m.p | [., line]", "[10,3]"),
            (
                ".m as $m | del(.m) | $m.p | [., line, path]",
                r#"[10,3,["m","p"]]"#,
            ),
        ],
    )?;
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
            (
                ".a as $s | del(.a) | $s[1] | [line, anchor, path]",
                r#"[5,"one",["a",1]]"#,
            ),
            (
                ".a as $s | .a = 99 | $s[1] | [line, anchor, path]",
                r#"[5,"one",["a",1]]"#,
            ),
            (
                r#".a as $s | with(.c; . = "y") | $s[1] | [line, anchor, path]"#,
                r#"[5,"one",["a",1]]"#,
            ),
            (
                ".a as $s | .a |= reverse | $s[1] | [line, anchor, path]",
                r#"[5,"one",["a",1]]"#,
            ),
            (".a as $s | .c = 1 | $s[] | line", "3\n5\n8\n9"),
            (".a as $s | .c = 1 | $s[1:] | .[0] | line", "5"),
            (
                ".a as $s | .c = 1 | $s[1].p | [line, path, key, (parent | line)]",
                r#"[5,["a",1,"p"],"p",5]"#,
            ),
            (
                ". as $r | .c = 2 | $r.a[1] | [line, anchor, path]",
                r#"[5,"one",["a",1]]"#,
            ),
            (".a as $s | 5 | $s[1:3] | .[0] | line", "5"),
            (r#".a as $s | {"q": 1} | [$s[1] | line]"#, "[5]"),
            (
                r#".a as $s | {"q": 1} | {"l": ($s[1] | line)}"#,
                r#"{"l":5}"#,
            ),
            (
                r#".a as $s | {"q": 1} | ($s[1] | line, $s[2] | line)"#,
                "5\n8",
            ),
            (
                r#".a as $s | {"q": 1} | [$s, line]"#,
                r#"[[0,{"p":1},"7","dq"],0]"#,
            ),
        ],
    )
}

/// The same stages and writes on a document with an alias (#9141, #9172).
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
            (
                ".a as $s | .c = 2 | $s[1] | [line, anchor, path]",
                r#"[4,"one",["a",1]]"#,
            ),
            (
                ".a as $s | .a[1] = 99 | $s[1] | [., line, anchor, path]",
                r#"[{"p":1},4,"one",["a",1]]"#,
            ),
            (
                ".a as $s | .a[1] = 99 | $s[3] | [., line, alias, path]",
                r#"[1,6,"v",["a",3]]"#,
            ),
            (
                ".a as $s | .a[1] = 99 | $s[1].p | [., line, path]",
                r#"[1,4,["a",1,"p"]]"#,
            ),
            (
                ".a as $s | del(.a) | $s[1] | [., line, anchor, path]",
                r#"[{"p":1},4,"one",["a",1]]"#,
            ),
            (
                ".a as $s | .a[1] = 99 | $s[1:3] | .[0] | [., line, anchor, path]",
                r#"[{"p":1},4,"one",["a",0]]"#,
            ),
            (".a as $s | .a[1] = 99 | $s[1] | parent | length", "4"),
            (
                ".a as $s | .b = 99 | $s[3] | [., alias, line, path]",
                r#"[1,"v",6,["a",3]]"#,
            ),
            (
                ". as $r | .c = 2 | $r.a[1] | [line, anchor, path]",
                r#"[4,"one",["a",1]]"#,
            ),
            (
                ".b as $s | .c = 9 | $s | [., alias, line, path]",
                r#"[1,"v",7,["b"]]"#,
            ),
            // Guards: writes to an aliased anchor and `parent` on `$s` / `$s[1:3]` stay off the pre-write doc.
            (".a as $s | .x = 9 | $s[3] | [., alias]", r#"[9,"v"]"#),
            (
                ".a as $s | del(.a) | $s | parent | keys",
                r#"["x","b","c"]"#,
            ),
            (
                ".a as $s | .a[1] = 99 | $s[1:3] | parent",
                r#"{"x":1,"a":[0,99,"dq",1],"b":1,"c":1}"#,
            ),
        ],
    )?;
    check(
        "a:\n  - 0\n  - &one {p: 1}\nb: *one\n",
        &[(
            ".a as $s | .b.p = 99 | $s[1].p | [., line, path]",
            r#"[1,3,["a",1,"p"]]"#,
        )],
    )
}
