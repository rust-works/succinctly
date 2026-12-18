//! #9008: a slice bound to a variable and read after a write to the document
//! (`.a[1:] as $s | .a[1] = 99 | $s | .[0] | line`) lost its elements' line metadata; #8986
//! fixed it and these tests pin it. Every expected value was captured from yq v4.53.3 and from
//! `succinctly yq`, which agree on each row. What still differs (a metadata write, `sort_keys`
//! or a root merge before the read, YAML output of the slice, a bound whole sequence, and
//! documents with aliases) is in `docs/compliance/yq/limitations.md`, not here.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
const YAML: &[&str] = &[];

const BASIC: &str = "a:\n  - 10\n  - 20\n  - 30\nb: 5\n";

/// An anchor, comments, a tag and a quoted scalar, but no alias.
const RICH: &str = "k: 1\na:\n  - 0\n  # head of one\n  - &one {p: 1} # line of one\n  # foot of one\n\n  - !!str 7 # tagged\n  - \"dq\" # quoted\nc: x\n";

const NESTED: &str = "a:\n  - {k: 10}\n  - {k: 20}\n  - {k: 30}\nb: 0\n";

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (format!("{expected}\n").as_str(), "", 0),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

/// The issue's filter, then the other slice forms with the same write and read.
#[test]
fn the_issue_repro_and_other_slice_forms_read_the_original_lines_9008() -> Result<()> {
    check(
        BASIC,
        JSON,
        &[
            (".a[1:] as $s | .a[1] = 99 | $s | .[0] | line", "3"),
            (".a[1:3] as $s | .a[1] = 99 | $s | .[0] | line", "3"),
            (".a[1:][1:] as $s | .a[1] = 99 | $s | .[0] | line", "4"),
            (".a[:-1] as $s | .a[1] = 99 | $s | .[1] | line", "3"),
            (".a[1:] as $s | .a[1] = 99 | $s | .[-1] | line", "4"),
            (".a[1:] as $s | .a[1] = 99 | $s", "[20,30]"),
        ],
    )?;
    check(
        RICH,
        JSON,
        &[(
            ".a[1:3] as $s | .a[1] = 99 | $s | .[1] | [tag, kind, style]",
            r#"["!!str","scalar","tagged"]"#,
        )],
    )
}

/// `=`, `|=`, `+=`, replacing `.a`, `del` of an element, of `.a` and of a sibling, `with`,
/// `.a |= reverse`, two writes in a row and a parenthesised write.
#[test]
fn each_kind_of_write_before_the_read_keeps_the_slice_9008() -> Result<()> {
    check(
        BASIC,
        JSON,
        &[
            (
                ".a[1:] as $s | .a[1] |= 99 | $s | .[0] | [., line]",
                "[20,3]",
            ),
            (".a[1:] as $s | .a[1] += 1 | $s[0] | line", "3"),
            (".a[1:] as $s | .a = [1] | $s | map(line)", "[3,4]"),
            (".a[1:] as $s | del(.a[0]) | [$s[] | line]", "[3,4]"),
            (
                ".a[1:] as $s | del(.a) | $s | .[1] | [line, column]",
                "[4,5]",
            ),
            (
                ".a[1:] as $s | del(.b) | $s | .[0] | [key, path]",
                r#"[0,["a",0]]"#,
            ),
            (".a[1:] as $s | with(.a; .[0] = 1) | $s | .[0] | line", "3"),
            (
                ".a[1:] as $s | .a |= reverse | $s | .[0] | [., line, key]",
                "[20,3,0]",
            ),
            (".a[1:] as $s | .a[1] = 99 | .b = 2 | $s | .[0] | line", "3"),
            (".a[1:] as $s | (.a[1] = 99) | $s | .[0] | line", "3"),
            (".a[1:] as $s | .zz = 1 | $s[] | line", "3\n4"),
            (
                ".a[1:3] as $s | del(.a[0]) | $s | .[1] | [key, path, line]",
                r#"[1,["a",1],4]"#,
            ),
            (".a[:-1] as $s | .a |= reverse | $s | map(line)", "[2,3]"),
        ],
    )
}

/// The read inside `[...]`, `(...)` and `{...}`, and `parent` of a bound element.
#[test]
fn a_wrapped_read_of_the_slice_keeps_its_lines_9008() -> Result<()> {
    check(
        BASIC,
        JSON,
        &[
            (
                r#".a[1:] as $s | .a[1] = 99 | {"l": ($s | .[0] | line)}"#,
                r#"{"l":3}"#,
            ),
            (".a[1:] as $s | .a[1] = 99 | ($s | .[1] | line)", "4"),
            (".a[1:] as $s | .a[1] = 99 | [$s | .[0] | line]", "[3]"),
            (".a[1:] as $s | .a[1] = 99 | $s | .[0] | parent", "[20,30]"),
            (
                ".a[1:] as $s | .a[1] = 99 | $s | .[1] | [key, (parent | .[0] | line)]",
                "[1,3]",
            ),
        ],
    )
}

/// An anchor, head, line and foot comments, a tag, flow style and a quoted scalar.
#[test]
fn a_slice_of_rich_nodes_keeps_their_metadata_after_a_write_9008() -> Result<()> {
    check(
        RICH,
        JSON,
        &[
            (
                ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [tag, kind, style, anchor, line_comment]",
                r#"["!!map","map","flow","one","line of one"]"#,
            ),
            (
                ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [line, column]",
                "[5,5]",
            ),
            (
                ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [head_comment, foot_comment]",
                r#"["head of one","foot of one"]"#,
            ),
            (
                ".a[1:] as $s | .a[2] = 1 | $s | .[1] | [tag, line, line_comment]",
                r#"["!!str",8,"tagged"]"#,
            ),
            (
                ".a[1:] as $s | .a[3] = 1 | $s | .[2] | [style, line, line_comment]",
                r#"["double",9,"quoted"]"#,
            ),
            (
                ".a[1:] as $s | del(.k) | $s | .[0] | [anchor, line_comment, line]",
                r#"["one","line of one",5]"#,
            ),
            (".a[1:] as $s | .c = 1 | $s | map(line)", "[5,8,9]"),
            (
                ".a[1:3] as $s | .a[1] |= 5 | $s | .[1] | [tag, line]",
                r#"["!!str",8]"#,
            ),
            (
                ".a[:-1] as $s | .a[0] = 9 | $s | .[1] | [anchor, line]",
                r#"["one",5]"#,
            ),
            (
                ".a[1:] as $s | .a[1] = 99 | $s | .[0] | parent | kind",
                r#""seq""#,
            ),
            (".a[1:] as $s | .a[1] = 99 | $s | .[0] | path", r#"["a",0]"#),
            (
                ".a[1:] as $s | .a[1] = 99 | $s[0] | .p | [line, path]",
                r#"[5,["a",0,"p"]]"#,
            ),
            (
                ".a[1:] as $s | del(.a) | $s[] | [kind, line]",
                "[\"map\",5]\n[\"scalar\",8]\n[\"scalar\",9]",
            ),
            (
                ".a[1:] as $s | .a = [1] | $s | .[2] | [style, line]",
                r#"["double",9]"#,
            ),
            (
                ".a[1:][1:] as $s | .a |= reverse | $s | .[0] | [tag, line, key]",
                r#"["!!str",8,0]"#,
            ),
            (
                ".a[1:] as $s | with(.a; .[1] = 2) | $s | .[0] | [anchor, line]",
                r#"["one",5]"#,
            ),
            (
                ".a[1:] as $s | .a[1] = 99 | .c = 2 | $s | .[0] | [anchor, line_comment, line]",
                r#"["one","line of one",5]"#,
            ),
            (
                "[.a[1:] as $s | .a[1] = 99 | $s | .[0] | anchor]",
                r#"["one"]"#,
            ),
        ],
    )
}

/// Writes into an element's mapping, and reads below the bound element.
#[test]
fn a_slice_of_mappings_keeps_its_children_lines_after_a_write_9008() -> Result<()> {
    check(
        NESTED,
        JSON,
        &[
            (
                ".a[1:] as $s | .a[1].k = 99 | $s | .[0] | [.k, (.k | line), line]",
                "[20,3,3]",
            ),
            (
                ".a[1:] as $s | .a[1] = 99 | $s | .[0].k | [line, path]",
                r#"[3,["a",0,"k"]]"#,
            ),
            (".a[1:] as $s | del(.a[0]) | $s | map(.k | line)", "[3,4]"),
            (
                ".a[1:][1:] as $s | .a |= reverse | $s | .[0] | [.k, line, key]",
                "[30,4,0]",
            ),
            (".a[1:] as $s | .b = 1 | .a[0].k = 1 | $s[] | line", "3\n4"),
            (
                ".a[1:] as $s | with(.a[1]; .k = 2) | $s | .[0] | [line, column]",
                "[3,5]",
            ),
            (
                ".a[1:] as $s | .a[1].k += 1 | $s | .[0] | parent | length",
                "2",
            ),
            (
                ".a[:-1] as $s | del(.a[1].k) | $s | .[1] | [kind, line, (.k | key)]",
                r#"["map",3,"k"]"#,
            ),
            (
                ".a[1:3] as $s | .a = [] | $s | map(.k | path)",
                r#"[["a",0,"k"],["a",1,"k"]]"#,
            ),
            (
                r#"{"r": (.a[1:] as $s | .a[1] = 99 | $s | .[1] | line)}"#,
                r#"{"r":4}"#,
            ),
        ],
    )
}

/// YAML output. The `line` rows and the metadata row guard the fix; the rows that print
/// values alone are parity checks that a binary without the fix passes too. A slice of
/// anchored, commented or flow nodes prints plain here (limitations.md), so it is not pinned.
#[test]
fn yaml_output_rows_that_match_yq_9008() -> Result<()> {
    check(
        BASIC,
        YAML,
        &[
            (".a[1:] as $s | .a[1] = 99 | $s", "- 20\n- 30"),
            (".a[1:] as $s | .a[1] = 99 | $s | .[0] | line", "3"),
            (".a[1:] as $s | del(.a) | $s", "- 20\n- 30"),
            (".a[1:3] as $s | .a |= reverse | $s | .[0]", "20"),
        ],
    )?;
    check(
        NESTED,
        YAML,
        &[(".a[1:] as $s | .a[1] = 99 | $s | .[0] | line", "3")],
    )?;
    check(
        RICH,
        YAML,
        &[
            (".a[1:] as $s | .a[1] = 99 | $s | .[0] | line", "5"),
            (
                ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [line, anchor, line_comment, style]",
                "- 5\n- one\n- line of one\n- flow",
            ),
        ],
    )
}

/// A variable bound to `.a` and then deleted from a different input keeps that input's `a`.
#[test]
fn deleting_a_bound_path_from_another_input_keeps_its_key_9008() -> Result<()> {
    let filter = r#".a as $v | (.zz // {"a": {"p": 9}, "c": {"z": 1, "y": 2}, "d": 5}) | path as $p | del($v)"#;
    check(
        BASIC,
        JSON,
        &[(filter, r#"{"a":{"p":9},"c":{"z":1,"y":2},"d":5}"#)],
    )?;
    check(
        BASIC,
        YAML,
        &[(filter, "a:\n  p: 9\nc:\n  z: 1\n  y: 2\nd: 5")],
    )
}

/// A slice of an anchored sequence written over `.c` takes none of `.c`'s old comments.
#[test]
fn a_bound_slice_written_over_a_sibling_takes_none_of_its_comments_9008() -> Result<()> {
    let doc = "a: &x [1, 2] # A\nb: *x\nc:\n  - 1 # c1\n  - 2 # c2\nd: 4\n";
    check(
        doc,
        YAML,
        &[(".a[1:] as $v | del(.d) | .c = $v | .c", "- 2")],
    )
}
