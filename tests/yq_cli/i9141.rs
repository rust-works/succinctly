//! #9141: `path`, `parent` and the other node getters read through a slice bound before a write, on
//! a document with aliases. Every expected value was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
const YAML: &[&str] = &[];

/// The slice `.a[1:]` holds an alias of its own first element.
const ALIASED_ELEMENT: &str = "k: 1\na:\n  - 0\n  - &one {p: 1} # line of one\n  - !!str 7\n  - \"dq\"\n  - *one # line of alias\nc: x\n";

/// The document's alias is outside `.a`.
const ALIAS_OUTSIDE: &str =
    "x: &v 1\na:\n  - 0\n  - &one {p: 1} # line of one\n  - \"dq\"\nb: *v\n";

/// Two documents with an alias and one without.
const STREAM: &str = "x: &v 1\na: [0, {p: 1}, 2]\nb: *v\n---\nx: &v 2\na:\n  - 5\n  - {p: 2}\nb: *v\n---\na: [7, {p: 3}]\n";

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

/// The filters of the issue, then the other slice forms, writes and spellings of the read.
#[test]
fn the_issue_rows_read_the_place_in_the_document_9141() -> Result<()> {
    check(
        ALIASED_ELEMENT,
        JSON,
        &[
            (".a[1:] as $s | .b = 1 | $s[3].p | path", r#"["a",1,"p"]"#),
            (
                ".a[1:] as $s | .b = 1 | $s | .[0].p | path",
                r#"["a",0,"p"]"#,
            ),
            (".a[1:] as $s | .b = 1 | $s[3].p | [parent | line]", "[4]"),
            (".a[1:] as $s | del(.c) | $s[3].p | path", r#"["a",1,"p"]"#),
            (
                ".a[1:] as $s | del(.c) | $s[] | path",
                "[\"a\",0]\n[\"a\",1]\n[\"a\",2]\n[\"a\",3]",
            ),
            (
                ".a[1:] as $s | .k += 1 | (.c = $s[0]) | $s[0] | parent | path",
                r#"["a"]"#,
            ),
            (
                ".a[1:] as $s | .b = 1 | $s | .[1:] | .[0] | [path, line]",
                r#"[["a",0],5]"#,
            ),
            (".a[1:] as $s | .b = 1 | $s | path", r#"["a"]"#),
            (
                ".a[1:][1:] as $s | .b = 1 | $s[0] | [path, line]",
                r#"[["a",0],5]"#,
            ),
            (
                "(.a[:-1]) as $s | .b = 1 | ($s[-1] | [path, line])",
                r#"[["a",3],6]"#,
            ),
        ],
    )
}

/// The alias is outside the slice, so a write to the sliced elements or to the anchor is no matter.
#[test]
fn a_slice_with_no_alias_reads_its_nodes_after_any_write_9141() -> Result<()> {
    check(
        ALIAS_OUTSIDE,
        JSON,
        &[
            (".a[1:] as $s | .a[1] = 99 | $s | .[0] | path", r#"["a",0]"#),
            (
                ".a[1:] as $s | .a[1] = 99 | $s | .[0] | [line, column, anchor, style]",
                r#"[4,5,"one","flow"]"#,
            ),
            (
                ".a[1:] as $s | .a[1] = 99 | $s | .[0] | line_comment",
                r#""line of one""#,
            ),
            (
                ".a[1:] as $s | .c = 1 | $s | .[1] | [line, style]",
                r#"[5,"double"]"#,
            ),
            (
                r#".a[1:] as $s | .c = 1 | {"l": ($s[0] | line), "m": ($s | map(line))}"#,
                r#"{"l":4,"m":[4,5]}"#,
            ),
            (
                r#".a[1:] as $s | .x = 5 | $s[] | select(tag == "!!map") | [path, line]"#,
                r#"[["a",0],4]"#,
            ),
            (".a[1:] as $s | del(.a) | $s[0] | [.p + 1, line]", "[2,4]"),
            (
                ".a[1:] as $s | .c = 1 | [$s[0] | .. | path]",
                r#"[["a",0],["a",0,"p"]]"#,
            ),
        ],
    )
}

/// Shapes that the document as it was bound cannot answer, or that are not followed.
///
/// A write that an alias in the slice shows, a read of the written document, a stage outside the
/// list, a source that is not a slice, and a `select` that leaves a document out, over which yq
/// answers `$s[0]` with every element.
#[test]
fn filters_left_to_the_other_routes_9141() -> Result<()> {
    check(
        ALIASED_ELEMENT,
        JSON,
        &[
            (".a[1:] as $s | .a[1] = 99 | $s | length", "4"),
            (".a[1:] as $s | .a[4].zz = 1 | $s | length", "4"),
            (".a[1:] as $s | .a = 5 | $s | length", "4"),
            (".a[1:] as $s | del(.a[0]) | $s[1]", r#""7""#),
            (".a[1:] as $s | .c = (.k = 5) | $s | length", "4"),
            (".a[1:] as $s | .c = 5 | .c", "5"),
            (".a[1:] as $s | .c = 5 | [$s[0].p, .c]", "[1,5]"),
            (".a[1:] as $s | .b = 1 | $s | sort_by(line) | length", "4"),
            (".a[1:] as $s | .b = 1 | $s[0] | (.zz // 3)", "3"),
            (".a as $s | .b = 1 | $s | length", "5"),
            ("(.a[1:] | .[0]) as $s | .b = 1 | $s.p", "1"),
        ],
    )?;
    check(
        "x: &v 1\na: [0, {p: 1}, 2]\nb: *v\n---\nx: &v 2\na: [5, {p: 2}, 6]\nb: *v\n",
        JSON,
        &[(
            ".a[1:] as $s | select(.x == 1) | .c = 9 | $s[0]",
            "{\"p\":1}\n{\"p\":2}\n6",
        )],
    )
}

/// The element as it is written in the document, as without the write.
#[test]
fn yaml_output_of_an_element_9141() -> Result<()> {
    check(
        ALIAS_OUTSIDE,
        YAML,
        &[
            (".a[1:] as $s | .c = 1 | $s[0]", "&one {p: 1} # line of one"),
            (".a[1:] as $s | .c = 1 | $s[1]", "dq"),
        ],
    )
}

/// One result per document, with the separators yq prints.
#[test]
fn each_document_reads_its_own_slice_9141() -> Result<()> {
    check(
        STREAM,
        YAML,
        &[
            (
                ".a[1:] as $s | .c = 9 | $s[0]",
                "{p: 1}\n---\n{p: 2}\n---\n{p: 3}",
            ),
            (
                ".a[1:] as $s | .c = 9 | $s[0].p | path | .[0]",
                "a\n---\na\n---\na",
            ),
        ],
    )
}

/// A write that fails is reported once, and nothing is read.
#[test]
fn a_failing_write_is_reported_once_9141() -> Result<()> {
    let filter = ".a[1:] as $s | .c = (.k | keys) | $s[0] | path";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, ALIASED_ELEMENT, JSON)?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    assert_eq!(stderr.matches("has no keys").count(), 1, "{stderr}");
    Ok(())
}
