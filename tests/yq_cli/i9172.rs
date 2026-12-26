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

const ALIASED_ELEM: &str =
    "k: 1\na:\n  - 0\n  - &one {p: 1} # line of one\n  - !!str 7\n  - \"dq\"\n  - *one # line of alias\nc: x\n";

const MULTI: &str =
    "k: 1\na:\n  - 0\n  - &one {p: 1} # first\n  - \"a\"\n---\nk: 2\na:\n  - 0\n  - &two {p: 2} # second\n  - \"b\"\n";

fn check_args(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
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

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    check_args(doc, &["-o=json", "-I=0"], rows)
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
            // Guards: writes to an aliased anchor and reads touching the written doc stay off the pre-write route.
            (".a as $s | .x = 9 | $s[3]", "9"),
            (".a as $s | .c = 5 | [$s[0], .c]", "[0,5]"),
        ],
    )?;
    check(
        "a: &m {p: 1}\nd:\n  <<: *m\nc: 1\n",
        &[(".d as $s | .a.p = 9 | $s.p", "9")],
    )?;
    check(
        "a:\n  - 0\n  - &one {p: 1}\nb: *one\n",
        &[(
            ".a as $s | .b.p = 99 | $s[1].p | [., line, path]",
            r#"[1,3,["a",1,"p"]]"#,
        )],
    )
}

/// Group 4: YAML presentation (and `to_yaml`) of a bound slice, sequence or node after a write,
/// including anchor soundness on aliased documents and multi-document streams (#9172).
#[test]
fn yaml_presentation_of_bound_slice_or_node_after_write_9172() -> Result<()> {
    let rich_slice = "# head of one\n- &one {p: 1,} # line of one\n# foot of one\n\n- !!str 7 # tagged\n- \"dq\" # quoted";
    let rich_one = "# head of one\n&one {p: 1} # line of one\n# foot of one";
    for filter in [
        ".a[1:] as $s | .c = 1 | $s",
        ".a[1:] as $s | .a[1] = 99 | $s",
        ".a[1:] as $s | .a[1].p = 99 | $s",
        ".a[1:] as $s | del(.c) | $s",
        ".a[1:] as $s | del(.a) | $s",
        ".a[1:] as $s | .a |= reverse | $s",
        ".a[1:] as $s | with(.a; .[1] = 99) | $s",
        r#".a[1:] as $s | .a[1] line_comment = "n" | $s"#,
        r#".a[1:] as $s | .a[1] head_comment = "n" | $s"#,
        r#".a[1:] as $s | . * {"q": 1} | .a[1] head_comment = "n" | $s"#,
        r#".a[1:] as $s | .a | .[1] line_comment = "n" | $s"#,
        r#".a[1:] as $s | ... comments = "" | $s"#,
        ".a[1:] as $s | sort_keys(.) | $s",
        r#".a[1:] as $s | . * {"q": 1} | $s"#,
        "1 as $i | .a[$i:] as $s | .c = 1 | $s",
        ".k as $i | .a[$i:] as $s | .k = 9 | $s",
    ] {
        check_args(RICH, &[], &[(filter, rich_slice)])?;
    }
    check_args(
        RICH,
        &[],
        &[
            (".a[1:] as $s | .c = 1 | $s | .[0]", rich_one),
            (".a[1:] as $s | .a[1] = 99 | $s[0]", rich_one),
            (
                ".a[1:] as $s | .c = 1 | $s | .[1:]",
                "- !!str 7 # tagged\n- \"dq\" # quoted",
            ),
            (
                ".a as $s | .a[1] = 99 | $s",
                &format!("- 0\n{rich_slice}"),
            ),
            (".a[1] as $s | .a[1] = 99 | $s", rich_one),
            (
                ". as $r | .c = 1 | $r",
                "k: 1\na:\n  - 0\n  # head of one\n  - &one {p: 1,} # line of one\n  # foot of one\n\n  - !!str 7 # tagged\n  - \"dq\" # quoted\nc: x",
            ),
        ],
    )?;
    check(
        RICH,
        &[(
            ".a[1:] as $s | .c = 1 | $s | to_yaml",
            r##""# head of one\n- &one {p: 1,} # line of one\n# foot of one\n\n- !!str 7 # tagged\n- \"dq\" # quoted\n""##,
        )],
    )?;
    // Invalid metadata write still errors once before `$s` is read.
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(r#".a[1:] as $s | .a[1] style = "bogus" | $s"#, RICH, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    assert!(stderr.contains("unknown style bogus"), "{stderr}");
    // Anchor declared inside slice keeps `*one`; dangling `*v` expands soundly under rule 4(a).
    check_args(
        ALIASED_ELEM,
        &[],
        &[(
            ".a[1:] as $s | .c = 1 | $s",
            "- &one {p: 1} # line of one\n- !!str 7\n- \"dq\"\n- *one # line of alias",
        )],
    )?;
    let (alias_yaml, stderr, code) =
        run_yq_stdin_with_stderr(".a[1:] as $s | .c = 1 | $s", ALIAS, &[])?;
    assert_eq!(
        (alias_yaml.as_str(), stderr.as_str(), code),
        ("- &one {p: 1} # line of one\n- \"dq\"\n- 1\n", "", 0)
    );
    check(&alias_yaml, &[(".", r#"[{"p":1},"dq",1]"#)])?;
    // Writing an aliased anchor stays off the pre-write route so `$s` shows the updated value.
    let (mut_yaml, stderr, code) = run_yq_stdin_with_stderr(".a as $s | .x = 99 | $s", ALIAS, &[])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    check(&mut_yaml, &[(".", r#"[0,{"p":1},"dq",99]"#)])?;
    check_args(
        MULTI,
        &[],
        &[(
            ".a[1:] as $s | .c = 1 | $s",
            "- &one {p: 1} # first\n- \"a\"\n---\n- &two {p: 2} # second\n- \"b\"",
        )],
    )
}

/// Group 3 residuals on aliased documents: `with(...)`, `select(...)` beside a write, computed
/// slice bounds (`.a[$i:]`), and soundness guards (#9172).
#[test]
fn alias_doc_with_select_and_computed_bounds_9172() -> Result<()> {
    let one = r#"[{"p":1},["a",0],4,"one"]"#;
    for filter in [
        ".a[1:] as $s | with(.c; . = 2) | $s[0] | [., path, line, anchor]",
        ".a[1:] as $s | with(.a; .[1] = 99) | $s[0] | [., path, line, anchor]",
        ".a[1:] as $s | with(.a; . | .[1] = 99) | $s[0] | [., path, line, anchor]",
        ".a[1:] as $s | with(.a; del(.[0])) | $s[0] | [., path, line, anchor]",
        ".a[1:] as $s | select(.c == 1) | .a[1] = 99 | $s[0] | [., path, line, anchor]",
        ".a[1:] as $s | .c = 2 | select(.c == 2) | $s[0] | [., path, line, anchor]",
        "1 as $i | .a[$i:] as $s | .c = 2 | $s[0] | [., path, line, anchor]",
        ".c as $i | .a[$i:] as $s | .a[1] = 99 | $s[0] | [., path, line, anchor]",
        ".c as $i | .a[$i:3] as $s | .c = 9 | $s[0] | [., path, line, anchor]",
    ] {
        check(ALIAS, &[(filter, one)])?;
    }
    check(
        ALIAS,
        &[
            (
                ".a[1:] as $s | select(.c == 9) | .a[1] = 99 | $s[0]",
                "{\"p\":1}\n\"dq\"\n1",
            ),
            (
                "1 as $i | .a[$i:] as $s | .c = 2 | $s[$i] | [., path, line, style]",
                r#"["dq",["a",1],5,"double"]"#,
            ),
            (
                "1 as $i | .a[$i:][1:] as $s | .c = 2 | $s[0] | [., path, line, style]",
                r#"["dq",["a",0],5,"double"]"#,
            ),
            (
                "1 as $i | .a[$i:] as $s | .c = 2 | $s[$i:] | .[0] | [., path, line]",
                r#"["dq",["a",0],5]"#,
            ),
            (
                "1 as $i | . as $r | .c = 2 | $r.a[$i:] | .[0] | [., path, line]",
                r#"[{"p":1},["a",0],4]"#,
            ),
            (".c as $i | .a[$i:] as $s | .c = 2 | $s[$i]", r#""dq""#),
            // Guards: `$s | parent`, shadowed outer vars, `eval`, multi-output outer binds,
            // alias-mutating `with`, and dynamic writes stay off the pre-write route.
            (".a[1:] as $s | .c = 2 | $s | parent | .c", "2"),
            ("1 as $i | .a as $i | .c as $s | .x = 99 | $i[3]", "99"),
            (r#".a as $s | eval(".x = 99") | $s[3]"#, "99"),
            (
                "(0, 1) as $i | .a[$i:] as $s | select($i == 1) | .c = 1 | $s[0]",
                "0\n{\"p\":1}\n\"dq\"\n1\n{\"p\":1}",
            ),
            (".a as $s | with(.x; . = 9) | $s[3]", "9"),
            (".a[1:] as $s | .a[] = 1 | $s | length", "3"),
            (".a[1:] as $s | .a[] |= . | $s | length", "3"),
            (".a[1:] as $s | del(.a[]) | $s | length", "3"),
            ("(.c = 1) as $i | .a[1:] as $s | .c = 2 | $s | length", "3"),
        ],
    )?;
    check(
        "x: &v {p: 1}\na:\n  - 0\n  - *v\nc: 1\n",
        &[
            (".a as $s | with(.a; .[1].p = 9) | $s[1]", r#"{"p":9}"#),
            (".a as $s | with(.a[1]; .p = 9) | $s[1]", r#"{"p":9}"#),
        ],
    )?;
    check(
        ALIASED_ELEM,
        &[
            (
                ".a[1:] as $s | with(.a; .[2] = 99) | $s[0] | [., path, line, anchor]",
                r#"[{"p":1},["a",0],4,"one"]"#,
            ),
            (".a as $s | with(.a; .[1] = 99) | $s[4]", "99"),
        ],
    )?;
    // Side effect inside the write prefix declines the split so `debug` runs once.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".a[1:] as $s | (.c = 1 | debug) | $s | length",
        ALIAS,
        &["-o=json", "-I=0", "--jq-extensions"],
    )?;
    assert_eq!((stdout.as_str(), code), ("3\n", 0), "{stderr}");
    assert_eq!(stderr.matches("DEBUG").count(), 1, "{stderr}");
    Ok(())
}
