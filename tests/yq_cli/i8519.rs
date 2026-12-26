//! The right side of `=` and `op=`, and update bodies over an alias target (`|=`, `with`), read a
//! slice, `length`, `tag`, `type`, `kind`, and `has` of an alias node as yq does (#8519): the node
//! itself, which has no members, and not its anchor's value.
//!
//! Every answer is yq v4.53.3's, except in [`what_is_not_read_as_yq_yet_8519`].

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a: &x [1, 2, 3]\nb: *x\ns: &s hello\nt: *s\nn: &n\nu: *n\no: &o {p: 1}\nq: *o\nm: {k: *x, l: [*x, 3]}\nc: z\ni: 5\n";

const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_answers(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let got = (out.trim_end(), err.as_str(), code);
        assert_eq!(got, (*want, "", 0), "{filter}");
    }
    Ok(())
}

/// The issue's own rows, over its document.
#[test]
fn the_rows_of_the_issue_8519() -> Result<()> {
    let head = "k: 1\nn: 2\na: &s\n  - x # c0\n  - 'x' # c1\n  - \"x\" # c2\n  - x # c3\nb: *s\n";
    let doc = format!("{head}c: z\n");
    for (filter, c) in [
        (".c = (.b[1:] | .[0])", "null"),
        (".c = (.b[1:][1])", "null"),
        (".c = (.b[-2:] | .[0])", "null"),
        (".c = (.b | .[1:] | .[0])", "null"),
        (".c = (.b[1:])", "[]"),
        (".c = (.b[1:] | length)", "0"),
    ] {
        let (out, code) = run_yq_stdin(filter, &doc, &[])?;
        assert_eq!((out, code), (format!("{head}c: {c}\n"), 0), "{filter}");
    }
    let (out, err, code) = run_yq_stdin_with_stderr(".c = (.b[1:] | .[-1])", &doc, &[])?;
    let want = "Error: index [-1] out of range, array size is 0";
    assert_eq!(
        (out.as_str(), err.lines().next(), code),
        ("", Some(want), 1)
    );
    Ok(())
}

#[test]
fn a_right_side_reads_the_alias_node_8519() -> Result<()> {
    assert_answers(&[
        (".c = .b[1:] | .c", "[]"),
        (".c = .t[1:] | .c", "[]"),
        (".c = .u[1:] | .c", "[]"),
        (".c = (.t | length) | .c", "0"),
        (".c = .m.k[1:] | .c", "[]"),
        (".c = .m.l[-2][1:] | .c", "[]"),
        (".zz = (.b | length) | .zz", "0"),
        // Inside a construction or an operator, and below another stage.
        (".c = [.b[1:], .t[1:], (.u | length)] | .c", "[[],[],0]"),
        (".c = [.m.k, .b[1:]] | .c", "[[1,2,3],[]]"),
        (".c = [.b[1:] | .[]] | .c", "[]"),
        (".c = {\"v\": .b[1:]} | .c", "{\"v\":[]}"),
        (".c = (.b[1:] + [\"z\"]) | .c", "[\"z\"]"),
        (".c = (.b | length | . + 2) | .c", "2"),
        (".c = (.a[1:], .b[1:]) | .c", "[]"),
        (
            ".c = ((.b | length) == 0 and (.a | length) == 3) | .c",
            "true",
        ),
        (".c = (.b | [length, .[1]]) | .c", "[0,2]"),
        (
            ".c = (.m | {\"k\": (.k | length), \"s\": .k[1:]}) | .c",
            "{\"k\":0,\"s\":[]}",
        ),
        (".c = ((.m | .k) | (.[1:] | .[0])) | .c", "null"),
        // The alias itself as the target, and below a stage that steps into the document.
        (".b = .b[1:] | [.a, .b]", "[[1,2,3],[]]"),
        (
            ".m | .l[1] = (.k | length)",
            "{\"k\":[1,2,3],\"l\":[[1,2,3],0]}",
        ),
    ])
}

#[test]
fn a_compound_right_side_and_several_targets_8519() -> Result<()> {
    for (filter, line) in [
        (".i += (.b | length)", "i: 5"),
        (".i -= (.b[1:] | length)", "i: 5"),
        (".i += ((.b | length) + 4)", "i: 9"),
        ("(.c, .i) = (.b | length)", "c: 0"),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert!(
            code == 0 && out.lines().any(|l| l == line),
            "{filter}: {out}"
        );
    }
    // `length` answers a number, which an alias cannot be added to (#9511).
    let filter = ".c = ((.b | length) + .b)";
    let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
    let want = "Error:  () cannot be added to a !!int ()";
    assert_eq!(
        (out.as_str(), err.lines().next(), code),
        ("", Some(want), 1)
    );
    Ok(())
}

/// A node that is no alias is read as before, also where it holds one.
#[test]
fn a_node_that_is_no_alias_is_read_as_before_8519() -> Result<()> {
    assert_answers(&[
        (".c = .a[1:] | .c", "[2,3]"),
        (".c = (.a | length) | .c", "3"),
        (".c = .m.l[1:] | .c", "[3]"),
        (".c = .m.l[0:1] | .c", "[[1,2,3]]"),
        (".c = .b[0] | .c", "1"),
        (".c = [.b[]] | .c", "[1,2,3]"),
        ("(.a, .i) = (.a[1:] | length) | .a", "2"),
    ])
}

/// Where the alias table does not tell what yq reads, the anchor's value is still read: after
/// a scoped write and through `<<`. yq answers `[]` and `0`.
#[test]
fn what_is_not_read_as_yq_yet_8519() -> Result<()> {
    assert_answers(&[
        // Top-level multi-stage writes now match yq (#9511).
        (".i = 1 | .c = .b[1:] | .c", "[]"),
        (".i = 1 | .c = (.b | kind) | .c", "\"alias\""),
        // Scoped writes and nested multi-target update assignments still read the anchor's value.
        ("(.i = 1) as $q | .c = .b[1:] | .c", "[2,3]"),
        (".m |= ((.z, .k) = (.k | kind)) | .m.z", "\"seq\""),
    ])?;
    // An untouched `<<` elsewhere no longer suppresses `.b`, while stepping through `<<` or a
    // wildcard-spelled mapping key still reads the anchor's value (#9511, #8519).
    let merged = "a: &x [1, 2]\nb: *x\nm: &m {j: *x}\nn: {<<: *m}\n";
    let (out, _) = run_yq_stdin(".c = (.b | length) | .c", merged, JSON)?;
    assert_eq!(out, "0\n");
    let (out, _) = run_yq_stdin(".c = (.n.j | length) | .c", merged, JSON)?;
    assert_eq!(out, "2\n");
    let (out, _) = run_yq_stdin(".n |= (.j | length) | .n", merged, JSON)?;
    assert_eq!(out, "2\n");
    let glob = "a: &x [1, 2]\nm: {\"a*\": *x, b: 1}\n";
    let (out, _) = run_yq_stdin(".c = [.m[] | kind] | .c", glob, JSON)?;
    assert_eq!(out, "[\"seq\",\"scalar\"]\n");
    Ok(())
}

#[test]
fn a_right_side_reads_alias_builtins_8519() -> Result<()> {
    assert_answers(&[
        // Across alias targets (seq, str, null, map, nested, indexed).
        (".c = (.b | tag) | .c", "\"\""),
        (".c = (.b | type) | .c", "\"\""),
        (".c = (.b | kind) | .c", "\"alias\""),
        (".c = (.b | has(0)) | .c", "false"),
        (".c = (.b | has(\"0\")) | .c", "false"),
        (".c = (.t | tag) | .c", "\"\""),
        (".c = (.t | type) | .c", "\"\""),
        (".c = (.t | kind) | .c", "\"alias\""),
        (".c = (.t | has(0)) | .c", "false"),
        (".c = (.u | tag) | .c", "\"\""),
        (".c = (.u | type) | .c", "\"\""),
        (".c = (.u | kind) | .c", "\"alias\""),
        (".c = (.u | has(0)) | .c", "false"),
        (".c = (.q | tag) | .c", "\"\""),
        (".c = (.q | type) | .c", "\"\""),
        (".c = (.q | kind) | .c", "\"alias\""),
        (".c = (.q | has(\"p\")) | .c", "false"),
        (".c = (.q | has((\"p\"))) | .c", "false"),
        (".c = (.q | has(null)) | .c", "false"),
        (".c = (.b | has(true)) | .c", "false"),
        (".c = (.b | has(1.5)) | .c", "false"),
        (".c = (.m.k | tag) | .c", "\"\""),
        (".c = (.m.k | type) | .c", "\"\""),
        (".c = (.m.k | kind) | .c", "\"alias\""),
        (".c = (.m.k | has(0)) | .c", "false"),
        (".c = (.m.l[-2] | tag) | .c", "\"\""),
        (".c = (.m.l[-2] | kind) | .c", "\"alias\""),
        (".c = (.m.l[-2] | has(0)) | .c", "false"),
        // Piped, chained, inside containers, arithmetic, comparisons, and boolean ops.
        (".c = (.b | tag | length) | .c", "0"),
        (".c = (.b | kind | .[1:]) | .c", "\"lias\""),
        (".c = (.q | has(\"p\") | not) | .c", "true"),
        (".c = ((.q | has(\"p\")) | not) | .c", "true"),
        (
            ".c = (.b | [tag, type, kind, length, has(0)]) | .c",
            "[\"\",\"\",\"alias\",0,false]",
        ),
        (".c = (.b | [tag, .[0]]) | .c", "[\"\",1]"),
        (
            ".c = (.m | {\"t\": (.k | tag), \"y\": (.k | type), \"k\": (.k | kind), \"h\": (.k | has(0))}) | .c",
            "{\"t\":\"\",\"y\":\"\",\"k\":\"alias\",\"h\":false}",
        ),
        (".c = ((.b | tag) + \"x\") | .c", "\"x\""),
        (".c = ((.b | kind) + \"!\") | .c", "\"alias!\""),
        (".c = ((.q | has(\"p\")) and true) | .c", "false"),
        (".c = (.b | tag | . == \"\") | .c", "true"),
        (".c = (.b | {(kind): 1}) | .c", "{\"alias\":1}"),
        (".c = (.b | has(0) and true) | .c", "false"),
        // Non-alias controls.
        (
            ".c = (.a | [tag, type, kind, length, has(0), has(3)]) | .c",
            "[\"!!seq\",\"!!seq\",\"seq\",3,true,false]",
        ),
        (
            ".c = (.o | [tag, type, kind, has(\"p\"), has(\"q\")]) | .c",
            "[\"!!map\",\"!!map\",\"map\",true,false]",
        ),
        (
            ".c = (.s | [tag, type, kind]) | .c",
            "[\"!!str\",\"!!str\",\"scalar\"]",
        ),
        (
            ".c = (.n | [tag, type, kind]) | .c",
            "[\"!!null\",\"!!null\",\"scalar\"]",
        ),
        (".c = (.m | has(\"k\")) | .c", "true"),
        // Alias target itself and below a stage.
        (".b = (.b | kind) | [.a, .b]", "[[1,2,3],\"alias\"]"),
        (
            ".m | .l[1] = (.k | kind)",
            "{\"k\":[1,2,3],\"l\":[[1,2,3],\"alias\"]}",
        ),
        // Compound and multi-target writes.
        (".i += (.b | tag) | .i", "\"5\""),
        (".c += (.b | kind) | .c", "\"zalias\""),
        ("(.c, .i) = (.b | kind) | [.c, .i]", "[\"alias\",\"alias\"]"),
    ])?;
    // `has` argument errors are not swallowed by the alias rewrite.
    for filter in [
        ".c = (.b | has(error(\"boom\")))",
        ".c = [(.b | tag), (.b | has(error(\"boom\")))]",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(
            (out.as_str(), err.lines().next(), code),
            ("", Some("Error: boom"), 1),
            "{filter}"
        );
    }
    // Rewritten `tag`/`kind`/`has` values combined with an alias still trigger #9511.
    for (filter, want) in [
        (
            ".c = ((.b | tag) + .b)",
            "Error:  () cannot be added to a !!str ()",
        ),
        (
            ".c = ((.b | kind) + .b)",
            "Error:  () cannot be added to a !!str ()",
        ),
        (
            ".c = ((.q | has(\"p\")) + .q)",
            "Error:  () cannot be added to a !!bool ()",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(
            (out.as_str(), err.lines().next(), code),
            ("", Some(want), 1),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn update_body_reads_alias_node_8519() -> Result<()> {
    let check = |doc: &str, rows: &[(&str, &str)]| -> Result<()> {
        for (filter, want) in rows {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, JSON)?;
            assert_eq!(
                (out.trim_end(), err.as_str(), code),
                (*want, "", 0),
                "{filter}"
            );
        }
        Ok(())
    };
    let seq = "a: &x [1, 2, 3]\nb: *x\nc: 0\n";
    let map = "a: &x {p: 1, q: 2}\nb: *x\nc: 0\n";
    check(
        seq,
        &[
            (".b |= .[1:]", r#"{"a":[1,2,3],"b":[],"c":0}"#),
            (".b |= length", r#"{"a":[1,2,3],"b":0,"c":0}"#),
            (".b |= tag", r#"{"a":[1,2,3],"b":"","c":0}"#),
            (".b |= type", r#"{"a":[1,2,3],"b":"","c":0}"#),
            (".b |= kind", r#"{"a":[1,2,3],"b":"alias","c":0}"#),
            (r#".b |= has("p")"#, r#"{"a":[1,2,3],"b":false,"c":0}"#),
            (".b |= has(0)", r#"{"a":[1,2,3],"b":false,"c":0}"#),
            (
                r#".b |= {"n": length, "k": kind}"#,
                r#"{"a":[1,2,3],"b":{"n":0,"k":"alias"},"c":0}"#,
            ),
            (".b |= (.[1:] | .[0])", r#"{"a":[1,2,3],"b":null,"c":0}"#),
            (
                ".b |= ((.[0] | . + 1) as $n | .[1:])",
                r#"{"a":[1,2,3],"b":[],"c":0}"#,
            ),
            (".b |= (length + 1)", r#"{"a":[1,2,3],"b":1,"c":0}"#),
            (".b |= (tag | length)", r#"{"a":[1,2,3],"b":0,"c":0}"#),
            (".b |= (kind | .[1:])", r#"{"a":[1,2,3],"b":"lias","c":0}"#),
            (".b |= (.[0] | kind)", r#"{"a":[1,2,3],"b":"scalar","c":0}"#),
            (
                ".b |= [.[], length]",
                r#"{"a":[1,2,3],"b":[1,2,3,0],"c":0}"#,
            ),
            (".b |= (. | length)", r#"{"a":[1,2,3],"b":0,"c":0}"#),
            (".b |= (. as $v | length)", r#"{"a":[1,2,3],"b":0,"c":0}"#),
            (".b |= .", r#"{"a":[1,2,3],"b":[1,2,3],"c":0}"#),
            (".a |= length", r#"{"a":3,"b":3,"c":0}"#),
            (".a |= kind", r#"{"a":"seq","b":"seq","c":0}"#),
            ("with(.b; . |= length)", r#"{"a":[1,2,3],"b":0,"c":0}"#),
            ("with(.b; . |= kind)", r#"{"a":[1,2,3],"b":"alias","c":0}"#),
            ("with(.b; . = length)", r#"{"a":[1,2,3],"b":0,"c":0}"#),
            ("with(.b; . = .[1:])", r#"{"a":[1,2,3],"b":[],"c":0}"#),
            (
                "with(.b; select(length == 0) | . = 42)",
                r#"{"a":[1,2,3],"b":42,"c":0}"#,
            ),
            ("(.b, .c) |= length", r#"{"a":[1,2,3],"b":0,"c":1}"#),
            ("(.a, .b) |= length", r#"{"a":3,"b":0,"c":0}"#),
            ("(.a, .b) |= kind", r#"{"a":"seq","b":"alias","c":0}"#),
            (".[] |= length", r#"{"a":3,"b":0,"c":1}"#),
            (".[] |= kind", r#"{"a":"seq","b":"alias","c":"scalar"}"#),
            ("(.b | .[]) |= length", r#"{"a":[1,1,1],"b":[1,1,1],"c":0}"#),
            (
                ".d = 1 | .b |= length",
                r#"{"a":[1,2,3],"b":0,"c":0,"d":1}"#,
            ),
            (
                ".b = [1, 2, 3] | .b |= kind",
                r#"{"a":[1,2,3],"b":"seq","c":0}"#,
            ),
            (
                ".b |= length | .b |= kind",
                r#"{"a":[1,2,3],"b":"scalar","c":0}"#,
            ),
            (".b |= map(length)", r#"{"a":[1,2,3],"b":[1,1,1],"c":0}"#),
            (
                ".b |= map(kind)",
                r#"{"a":[1,2,3],"b":["scalar","scalar","scalar"],"c":0}"#,
            ),
            (
                ".b |= map_values(length)",
                r#"{"a":[1,1,1],"b":[1,1,1],"c":0}"#,
            ),
            (
                ".b |= map_values(kind)",
                r#"{"a":["scalar","scalar","scalar"],"b":["scalar","scalar","scalar"],"c":0}"#,
            ),
            (
                r#".b |= (([1] | type) == "!!seq")"#,
                r#"{"a":[1,2,3],"b":true,"c":0}"#,
            ),
            (
                r#".b |= ((1 | type) == "!!int")"#,
                r#"{"a":[1,2,3],"b":true,"c":0}"#,
            ),
            (".b |= (path | length)", r#"{"a":[1,2,3],"b":1,"c":0}"#),
            (
                ".b |= (.[0] | parent | length)",
                r#"{"a":[1,2,3],"b":3,"c":0}"#,
            ),
            (
                ".b |= (.[0] | (length, kind))",
                r#"{"a":[1,2,3],"b":1,"c":0}"#,
            ),
            (
                ".b |= [.[0] | (length, kind)]",
                r#"{"a":[1,2,3],"b":[1,"scalar"],"c":0}"#,
            ),
        ],
    )?;
    check(
        "a: &x [\"aa\", \"bb\"]\nb: *x\nc: 0\n",
        &[(".b |= map(length)", r#"{"a":["aa","bb"],"b":[2,2],"c":0}"#)],
    )?;
    check(
        map,
        &[
            (
                r#".b |= has("p")"#,
                r#"{"a":{"p":1,"q":2},"b":false,"c":0}"#,
            ),
            (".b |= has(0 + 0)", r#"{"a":{"p":1,"q":2},"b":false,"c":0}"#),
            (".b |= length", r#"{"a":{"p":1,"q":2},"b":0,"c":0}"#),
            (".b |= kind", r#"{"a":{"p":1,"q":2},"b":"alias","c":0}"#),
            (".b |= tag", r#"{"a":{"p":1,"q":2},"b":"","c":0}"#),
            (".b |= type", r#"{"a":{"p":1,"q":2},"b":"","c":0}"#),
            (".b |= .[1:]", r#"{"a":{"p":1,"q":2},"b":[],"c":0}"#),
            (
                r#".b |= {"n": length, "k": kind, "h": has("p")}"#,
                r#"{"a":{"p":1,"q":2},"b":{"n":0,"k":"alias","h":false},"c":0}"#,
            ),
            (
                ".b |= (.p = length)",
                r#"{"a":{"p":0,"q":2},"b":{"p":0,"q":2},"c":0}"#,
            ),
            (
                r#".b |= ((.p | type) == "!!int")"#,
                r#"{"a":{"p":1,"q":2},"b":true,"c":0}"#,
            ),
            (
                r#".b |= (select((.p | type) == "!!int") | 9)"#,
                r#"{"a":{"p":1,"q":2},"b":9,"c":0}"#,
            ),
            (
                ".b |= map_values(length)",
                r#"{"a":{"p":1,"q":1},"b":{"p":1,"q":1},"c":0}"#,
            ),
            (
                ".b |= map_values(kind)",
                r#"{"a":{"p":"scalar","q":"scalar"},"b":{"p":"scalar","q":"scalar"},"c":0}"#,
            ),
            (r#".a |= has("p")"#, r#"{"a":true,"b":true,"c":0}"#),
        ],
    )?;
    check(
        "a: &x hello\nb: *x\nc: 0\n",
        &[
            (".b |= length", r#"{"a":"hello","b":0,"c":0}"#),
            (".b |= kind", r#"{"a":"hello","b":"alias","c":0}"#),
            (".b |= .[1:]", r#"{"a":"hello","b":[],"c":0}"#),
        ],
    )?;
    check(
        "a: &x\nb: *x\nc: 0\n",
        &[
            (".b |= length", r#"{"a":null,"b":0,"c":0}"#),
            (".b |= kind", r#"{"a":null,"b":"alias","c":0}"#),
            (".b |= .[1:]", r#"{"a":null,"b":[],"c":0}"#),
        ],
    )?;
    for (filter, want) in [
        (r#".b |= has(error("boom"))"#, "Error: boom"),
        (
            ".b |= (.[1:] | .[-1])",
            "Error: index [-1] out of range, array size is 0",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, seq, &[])?;
        assert_eq!(
            (out.as_str(), err.lines().next(), code),
            ("", Some(want), 1),
            "{filter}"
        );
    }
    for (filter, want) in [
        (".b |= length", "a: &x [1, 2, 3]\nb: 0\nc: 0\n"),
        (".b |= kind", "a: &x [1, 2, 3]\nb: alias\nc: 0\n"),
        (".b |= .[1:]", "a: &x [1, 2, 3]\nb: []\nc: 0\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, seq, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// Nested alias reads in non-alias update targets, `.[]`/`select` and computed `has` on write
/// RHS, and multi-target `=`/`op=` over alias or container targets (#8519).
#[test]
fn nested_updates_iterate_computed_has_and_multi_target_8519() -> Result<()> {
    let run_rows = |doc: &str, rows: &str| -> Result<()> {
        for line in rows.trim().lines() {
            let (f, want) = line.split_once(" => ").expect("row");
            let (out, err, code) = run_yq_stdin_with_stderr(f, doc, JSON)?;
            if want.starts_with("Error:") {
                assert_eq!(
                    (out.as_str(), err.lines().next(), code),
                    ("", Some(want), 1),
                    "{f}"
                );
            } else {
                assert_eq!((out.trim_end(), err.as_str(), code), (want, "", 0), "{f}");
            }
        }
        Ok(())
    };
    run_rows(
        DOC,
        r#"
.c = (. | .b | kind) | .c => "alias"
.c = (.b | has(0 + 0)) | .c => false
.c = (.b | has(select(false))) | .c => false
.c = [.m.l[] | kind] | .c => ["alias","scalar"]
.c = [.m.l[] | [length, .[1:], tag, has(0)]] | .c => [[0,[],"",false],[1,[],"!!int",false]]
.c = [.m[] | kind] | .c => ["alias","seq"]
.c = [.i[] | length] | .c => []
.c = [(.a[]), (.b | length)] | .c => [1,2,3,0]
.c = [.m.l[] | select(kind == "alias")] | .c => [[1,2,3]]
.c = [.m.l[] | select(kind == "alias") | [length, .[0]]] | .c => [[0,1]]
.c = (.b | select(true) | length) | .c => 0
.c = (.b | select(kind == "seq") | length) | .c => "z"
.c = [.a[] | select(kind == "alias")] | .c => []
(.b, .c) = .b[1:] | [.a, .b, .c] => [[1,2,3],[],[]]
(.b, .c) = (.b | length) | [.b, .c] => [0,1]
(.b, .c) = (.b | kind) | [.b, .c] => ["alias","scalar"]
(.c, .b) = (.b | kind) | [.b, .c] => ["alias","alias"]
(.a, .c) = (.b | kind) | [.a, .b, .c] => ["alias","alias","alias"]
(.m, .c) = (.m.k | kind) | [.m, .c] => ["alias","z"]
(.a, .i) += (.b | length) | [.a, .i] => [[1,2,3,0],5]
.m |= (.k | [length, .[1:], tag, type, kind, has(0 + 0)]) | .m => [0,[],"","","alias",false]
.m |= (.l[0] = (.k | kind)) | .m.l[0] => "alias"
with(.m; . |= (.k | kind)) | .m => "alias"
with(.m; .z = (.k | length)) | .m.z => 0
. |= (.b | kind) => "alias"
. |= (.b = 1, .c = (.b | kind)) | [.b, .c] => [1,"scalar"]
.b |= (select(false) | length) | .b |= kind | .b => "alias"
(.a, .b) |= (select(false) | length) | .b |= kind | .b => "alias"
.c = (.b | has(.[1:] | .[-1])) => Error: index [-1] out of range, array size is 0
.c = (.b | has(.[-99])) => Error: index [-99] out of range, array size is 3
.c = (.b | has(0, error("boom"))) => Error: boom
.c = ((.q | has(0 + 0)) + .q) => Error:  () cannot be added to a !!bool ()
.c = ((.q | has(error("boom"))) + .q) => Error: boom
"#,
    )?;
    let d = "a: &x [1, 2, 3]\nb: *x\no: &o {p: 1, k: *x}\nq: *o\nm: {k: *x, alias: 9, n: 2, l: [1, *x], sub: {r: *o}}\nm2: {k: [9, 8], n: 3}\nc: z\n";
    run_rows(
        d,
        r#"
.c = (.m | has(.k | kind)) | .c => true
.q |= (.p = (.k | kind)) | .o.p => "alias"
.m |= (.sub.r |= kind) | .m.sub.r => "alias"
.m |= (.n += (.k | length)) | .m.n => 2
.m |= (.k = 1, .n = (.k | length)) | .m.n => 1
(.m, .m2) |= (.n = (.k | kind)) | [.m.n, .m2.n] => ["alias","seq"]
(.m.k, .m) |= (select(kind == "map") | .k | kind) | .m => "alias"
explode(.) | .m |= (.k | kind) | .m => "seq"
.m.k = [9, 8] | .m |= (.k | kind) | .m => "seq"
explode(.) | .c = [.m.l[] | kind] | .c => ["scalar","seq"]
.m.l[1] = [9, 8] | .c = [.m.l[] | kind] | .c => ["scalar","seq"]
"#,
    )?;
    run_rows(
        "a: &x 0\nb: *x\nd: &y 2\ne: *y\nc: z\n",
        r#"
(.b, .c) = (.b | length) | [.b, .c] => [0,1]
(.b, .c) |= length | .b |= kind | [.b, .c] => ["scalar",1]
(.e, .c) = (.e | length | . + 1 | . + 1) | [.e, .c] => [2,3]
(.e, .c) = (.e | length | . + 1 + 1) | [.e, .c] => [2,3]
"#,
    )
}
