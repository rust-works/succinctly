//! #8717: a write through an alias reaches the anchor's node, and every later stage, comma branch,
//! wrapper (`as`, `def`, extra parentheses), construction, write-after-read, or recursive descent
//! (`..`, `...`, `path(..)`) of the same program reads what it left.
//! Every row is a live yq v4.53.3 capture (`-o=json -I=0` or default YAML), except jq-extension
//! `def` and `setpath`/`delpaths` rows which extend the same alias-identity rules.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const SEQ: &str = "x: &a [1, 2, 3]\ny: *a\n";
const MAP: &str = "x: &a {p: 1, q: [2]}\ny: *a\n";
const SHARED: &str = "a: &x {p: 1}\nb: *x\n";
const NESTED: &str = "x: &a {p: &b [1, 2], q: *b}\ny: *a\n";
const MERGE: &str = "base: &b {k: 1}\nm: {<<: *b, z: 3}\n";

/// (document, filter, what both print under `-o=json -I=0`).
const ROWS: &[(&str, &str, &str)] = &[
    // Plain trailing navigation (PR #8723).
    (SEQ, r".y[0] = 9 | .x", r"[9,2,3]"),
    (SEQ, r"del(.y[0]) | .x", r"[2,3]"),
    (SEQ, r".y[0] |= . + 1 | .x", r"[2,2,3]"),
    (SEQ, r".y[0] = 9 | .x[0]", r"9"),
    (SEQ, r".y[0] = 9 | .y[1] = 8 | .x", r"[9,8,3]"),
    (MAP, r".y.p = 9 | .x.p", r"9"),
    (MAP, r"del(.y.p) | .x", r#"{"q":[2]}"#),
    (MAP, r".y.q[0] += 1 | .x.q", r"[3]"),
    (SEQ, r".y = 5 | .x", r"[1,2,3]"),
    (SEQ, r"del(.y) | .x", r"[1,2,3]"),
    // 1. Commas and constructions.
    (
        SEQ,
        r".y[0] = 9, .x",
        "{\"x\":[9,2,3],\"y\":[9,2,3]}\n[9,2,3]",
    ),
    (
        SEQ,
        r"(.y[0] = 9, .x)",
        "{\"x\":[9,2,3],\"y\":[9,2,3]}\n[9,2,3]",
    ),
    (
        SEQ,
        r".x, .y[0] = 9",
        "[9,2,3]\n{\"x\":[9,2,3],\"y\":[9,2,3]}",
    ),
    (SEQ, r"del(.y[0]), .x", "{\"x\":[2,3],\"y\":[2,3]}\n[2,3]"),
    (
        SEQ,
        r".y[0] |= . + 1, .x",
        "{\"x\":[2,2,3],\"y\":[2,2,3]}\n[2,2,3]",
    ),
    (
        SEQ,
        r".y[0] = 9, .x, .y",
        "{\"x\":[9,2,3],\"y\":[9,2,3]}\n[9,2,3]\n[9,2,3]",
    ),
    (SEQ, r".y[0] = 9 | .x, .y", "[9,2,3]\n[9,2,3]"),
    (SEQ, r"(.y[0] = 9 | .x), .y", "[9,2,3]\n[9,2,3]"),
    (
        SEQ,
        r"(.y[0] = 9 | .x), .y[1] = 8",
        "[9,8,3]\n{\"x\":[9,8,3],\"y\":[9,8,3]}",
    ),
    (SEQ, r".y[0] = 9, .x[0]", "{\"x\":[9,2,3],\"y\":[9,2,3]}\n9"),
    (SEQ, r".x[0], .y[0] = 9", "9\n{\"x\":[9,2,3],\"y\":[9,2,3]}"),
    (
        SEQ,
        r".y[0] = 9, .x | .[0]",
        "{\"x\":[9,2,3],\"y\":[9,2,3]}\n9",
    ),
    (SEQ, r"(.y[0] = 9, .x) | length", "2\n3"),
    (SEQ, r"(.y[0] = 9, .x) | .[0]", "null\n9"),
    (SEQ, r".x, del(.y[0])", "[2,3]\n{\"x\":[2,3],\"y\":[2,3]}"),
    (SEQ, r".x[0], del(.y[0])", "1\n{\"x\":[2,3],\"y\":[2,3]}"),
    (SEQ, r".x[1], del(.y[0])", "2\n{\"x\":[2,3],\"y\":[2,3]}"),
    (SEQ, r".x, del(.x)", "[1,2,3]\n{\"y\":[1,2,3]}"),
    (SEQ, r".y = 5, .x", "{\"x\":[1,2,3],\"y\":5}\n[1,2,3]"),
    (SEQ, r"del(.y), .x", "{\"x\":[1,2,3]}\n[1,2,3]"),
    (SEQ, r"(select(false) | .y[0] = 9), .x", "[1,2,3]"),
    (
        SEQ,
        r"[.y[0] = 9, .x]",
        r#"[{"x":[9,2,3],"y":[9,2,3]},[9,2,3]]"#,
    ),
    (
        SEQ,
        r"[.x, .y[0] = 9]",
        r#"[[9,2,3],{"x":[9,2,3],"y":[9,2,3]}]"#,
    ),
    (SEQ, r"[del(.y[0]), .x]", r#"[{"x":[2,3],"y":[2,3]},[2,3]]"#),
    (SEQ, r"[.y[0] = 9 | .x]", r"[[9,2,3]]"),
    (SHARED, r"[.a.p = 2 | .b]", r#"[{"p":2}]"#),
    (SEQ, r#"{"v": (.y[0] = 9 | .x)}"#, r#"{"v":[9,2,3]}"#),
    (
        SEQ,
        r#"{"v": (.y[0] = 9 | .x), "w": .x}"#,
        r#"{"v":[9,2,3],"w":[9,2,3]}"#,
    ),
    (
        SEQ,
        r#"{"w": .x, "v": (.y[0] = 9 | .x)}"#,
        r#"{"w":[1,2,3],"v":[9,2,3]}"#,
    ),
    (
        SEQ,
        r#"{"v": (.y[0] = 9 | .x[]), "w": .x[0]}"#,
        "{\"v\":9,\"w\":9}\n{\"v\":2,\"w\":9}\n{\"v\":3,\"w\":9}",
    ),
    (
        MAP,
        r".y.p = 9, .x",
        "{\"x\":{\"p\":9,\"q\":[2]},\"y\":{\"p\":9,\"q\":[2]}}\n{\"p\":9,\"q\":[2]}",
    ),
    (
        MAP,
        r"del(.y.p), .x",
        "{\"x\":{\"q\":[2]},\"y\":{\"q\":[2]}}\n{\"q\":[2]}",
    ),
    (
        SHARED,
        r".a.p = 2, .b",
        "{\"a\":{\"p\":2},\"b\":{\"p\":2}}\n{\"p\":2}",
    ),
    // 2. `as` bindings and extra parentheses.
    (SEQ, r". as $r | .y[0] = 9 | .x", r"[9,2,3]"),
    (SEQ, r". as $r | .y[0] = 9 | $r.x", r"[1,2,3]"),
    (SEQ, r"1 as $v | .y[0] = 9 | .x", r"[9,2,3]"),
    (SEQ, r"1 as $v | .y[0] = $v | .x", r"[1,2,3]"),
    (SEQ, r"1 as $v | .y[0] = 9 | .x | .[1] = $v", r"[9,1,3]"),
    (
        SEQ,
        r".x as $v | .y[0] = 9 | [.x, $v]",
        r"[[9,2,3],[1,2,3]]",
    ),
    (SEQ, r".y[0] = 9 | . as $r | .y[1] = 8 | .x", r"[9,8,3]"),
    (SEQ, r".y[0] = 9 | . as $r | .y[1] = 8 | $r.x", r"[9,2,3]"),
    (SEQ, r"((.y[0] = 9) | .x)", r"[9,2,3]"),
    (SEQ, r"(.y[0] = 9 | .x)", r"[9,2,3]"),
    (SEQ, r"((.y[0] = 9 | .x))", r"[9,2,3]"),
    (SEQ, r"(.y[0] = 9) | (.x)", r"[9,2,3]"),
    (SEQ, r"(.y[0] = 9 | .y[1] = 8) | .x", r"[9,8,3]"),
    (SEQ, r".y[0] = 9 | (.y[1] = 8 | .x)", r"[9,8,3]"),
    // 3. A write after a read (and `del` / `sort_keys` before read).
    (SEQ, r".y[0] = 9 | .x | .[1] = 7", r"[9,7,3]"),
    (SEQ, r"del(.y[0]) | .x | .[0] = 7", r"[7,3]"),
    (SEQ, r".y[0] = 9 | .x | del(.[1])", r"[9,3]"),
    (SEQ, r".y[0] = 9 | .x[1] = 7 | .y", r"[9,7,3]"),
    (SEQ, r".y[0] = 9 | .x | .[1] = 7 | .[0]", r"9"),
    (MAP, r".y.p = 9 | .x | .q[0] = 7", r#"{"p":9,"q":[7]}"#),
    (MAP, r".y.p = 9 | .x | del(.p)", r#"{"q":[2]}"#),
    (
        NESTED,
        r".y.p[0] = 9 | .x | .q[1] = 7",
        r#"{"p":[9,7],"q":[9,7]}"#,
    ),
    (MERGE, r".base.k = 2 | .m | .z = 9", r#"{"k":2,"z":9}"#),
    (SEQ, r"del(.y[0]) | [.x]", r"[[2,3]]"),
    (SHARED, r".a.p = 2 | sort_keys(.) | [.b]", r#"[{"p":2}]"#),
    // 4. `..`, `...`, and `path(..)` after a write.
    (
        SEQ,
        r".y[0] = 9 | ..",
        "{\"x\":[9,2,3],\"y\":[9,2,3]}\n[9,2,3]\n9\n2\n3\n[9,2,3]",
    ),
    (
        SEQ,
        r".y[0] = 9 | ...",
        "{\"x\":[9,2,3],\"y\":[9,2,3]}\n\"x\"\n[9,2,3]\n9\n2\n3\n\"y\"\n[9,2,3]",
    ),
    (
        SEQ,
        r".y[0] = 9 | [.. | path]",
        r#"[[],["x"],["x",0],["x",1],["x",2],["y"]]"#,
    ),
    (
        SEQ,
        r".y[0] = 9 | [... | path]",
        r#"[[],["x"],["x"],["x",0],["x",1],["x",2],["y"],["y"]]"#,
    ),
    (
        SEQ,
        r#".y[0] = 9 | [.. | select(tag == "!!int")]"#,
        r"[9,2,3]",
    ),
    (
        SEQ,
        r#".y[0] = 9 | [.. | select(tag == "!!seq")]"#,
        r"[[9,2,3]]",
    ),
    (SEQ, r#".y[0] = 9 | [.. | select(tag == "")]"#, r"[[9,2,3]]"),
    (
        SEQ,
        r".y[0] = 9 | [.. | tag]",
        r#"["!!map","!!seq","!!int","!!int","!!int",""]"#,
    ),
    (
        SEQ,
        r".y[0] = 9 | [.. | kind]",
        r#"["map","seq","scalar","scalar","scalar","alias"]"#,
    ),
    (SEQ, r".y[0] = 9 | .. | select(. == 9)", r"9"),
    (
        SEQ,
        r".y[0] = 9 | [.. | select(. == 9) | path]",
        r#"[["x",0]]"#,
    ),
    (
        SEQ,
        r"del(.y[0]) | ..",
        "{\"x\":[2,3],\"y\":[2,3]}\n[2,3]\n2\n3\n[2,3]",
    ),
    (
        SEQ,
        r"del(.y[0]) | [.. | path]",
        r#"[[],["x"],["x",0],["x",1],["y"]]"#,
    ),
    (
        SEQ,
        r".y = [8, 9] | [.. | path]",
        r#"[[],["x"],["x",0],["x",1],["x",2],["y"],["y",0],["y",1]]"#,
    ),
    (
        SHARED,
        r".a.p = 2 | ..",
        "{\"a\":{\"p\":2},\"b\":{\"p\":2}}\n{\"p\":2}\n2\n{\"p\":2}",
    ),
    (
        SHARED,
        r".a.p = 2 | [.. | path]",
        r#"[[],["a"],["a","p"],["b"]]"#,
    ),
    (SHARED, r".a.p = 2 | .. | select(. == 2)", r"2"),
    (
        SHARED,
        r".b.p = 2 | ..",
        "{\"a\":{\"p\":2},\"b\":{\"p\":2}}\n{\"p\":2}\n2\n{\"p\":2}",
    ),
    (
        SHARED,
        r".b.p = 2 | [.. | path]",
        r#"[[],["a"],["a","p"],["b"]]"#,
    ),
    (SHARED, r".b.p = 2 | .. | select(. == 2)", r"2"),
    (
        MAP,
        r".y.p = 9 | [.. | path]",
        r#"[[],["x"],["x","p"],["x","q"],["x","q",0],["y"]]"#,
    ),
    // 5. `setpath` / `delpaths` before a later stage or comma branch.
    (SEQ, r#"setpath(["y", 0]; 9) | .x"#, r"[9,2,3]"),
    (SEQ, r#"setpath(["y", 0]; 9) | [.x]"#, r"[[9,2,3]]"),
    (
        SEQ,
        r#"setpath(["y", 0]; 9), .x"#,
        "{\"x\":[9,2,3],\"y\":[9,2,3]}\n[9,2,3]",
    ),
    (SEQ, r#"delpaths([["y", 0]]) | .x"#, r"[2,3]"),
    (SEQ, r#"delpaths([["y", 0]]) | [.x]"#, r"[[2,3]]"),
    (
        SEQ,
        r#"delpaths([["y", 0]]), .x"#,
        "{\"x\":[2,3],\"y\":[2,3]}\n[2,3]",
    ),
];

/// `(document, filter, default YAML output matching yq v4.53.3)`.
const YAML_ROWS: &[(&str, &str, &str)] = &[
    (SEQ, r".y[0] = 9 | .x", "&a [9, 2, 3]\n"),
    (
        SEQ,
        r".y[0] = 9, .x",
        "x: &a [9, 2, 3]\ny: *a\n&a [9, 2, 3]\n",
    ),
    (
        SEQ,
        r".x, .y[0] = 9",
        "&a [9, 2, 3]\nx: &a [9, 2, 3]\ny: *a\n",
    ),
    (SEQ, r"del(.y[0]), .x", "x: &a [2, 3]\ny: *a\n&a [2, 3]\n"),
    (
        SEQ,
        r".y[0] |= . + 1, .x",
        "x: &a [2, 2, 3]\ny: *a\n&a [2, 2, 3]\n",
    ),
    (SEQ, r". as $r | .y[0] = 9 | .x", "&a [9, 2, 3]\n"),
    (SEQ, r"1 as $v | .y[0] = 9 | .x", "&a [9, 2, 3]\n"),
    (SEQ, r"((.y[0] = 9) | .x)", "&a [9, 2, 3]\n"),
    (SEQ, r"((.y[0] = 9 | .x))", "&a [9, 2, 3]\n"),
    (SEQ, r".y[0] = 9 | .x | .[1] = 7", "&a [9, 7, 3]\n"),
    (SEQ, r"del(.y[0]) | .x | .[0] = 7", "&a [7, 3]\n"),
    (SEQ, r".y[0] = 9 | .x | del(.[1])", "&a [9, 3]\n"),
    (MAP, r".y.p = 9 | .x | .q[0] = 7", "&a {p: 9, q: [7]}\n"),
    (
        NESTED,
        r".y.p[0] = 9 | .x | .q[1] = 7",
        "&a {p: &b [9, 7], q: *b}\n",
    ),
    (
        SEQ,
        r".y[0] = 9 | [.. | path]",
        "- []\n- - x\n- - x\n  - 0\n- - x\n  - 1\n- - x\n  - 2\n- - y\n",
    ),
    (
        SEQ,
        r#".y[0] = 9 | [.. | select(tag == "!!int")]"#,
        "- 9\n- 2\n- 3\n",
    ),
];

#[test]
fn a_later_stage_reads_what_a_write_through_an_alias_left_8717() -> Result<()> {
    for (document, filter, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, document, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (*expected, 0),
            "{filter} over {document:?}"
        );
    }
    Ok(())
}

#[test]
fn yaml_presentation_preserved_across_alias_write_remainder_8717() -> Result<()> {
    for (document, filter, expected) in YAML_ROWS {
        let (out, code) = run_yq_stdin(filter, document, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (*expected, 0),
            "YAML {filter} over {document:?}"
        );
    }
    Ok(())
}

#[test]
fn def_wrapped_alias_writes_reach_later_stages_8717() -> Result<()> {
    for (filter, expected) in [
        ("def f: .y[0] = 9; f | .x", "[9,2,3]"),
        ("def f: .x; .y[0] = 9 | f", "[9,2,3]"),
        ("def f: .y[0] = 9; def g: .x; f | g", "[9,2,3]"),
        ("def f: .y[0] = 9 | .x; f", "[9,2,3]"),
        (
            "def f: .y[0] = 9; f, .x",
            "{\"x\":[9,2,3],\"y\":[9,2,3]}\n[9,2,3]",
        ),
        ("def f: .y[0] = 9; f | .x | .[1] = 7", "[9,7,3]"),
        ("1 as $v | def f: .y[0] = $v; f | .x", "[1,2,3]"),
        ("def f: .y[0] = 9; 1 as $v | f | .x | .[1] = $v", "[9,1,3]"),
    ] {
        let (out, code) = run_yq_stdin(filter, SEQ, &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter}");
    }
    let (out, code) = run_yq_stdin("def f: .y[0] = 9; f | .x", SEQ, &["--jq-extensions"])?;
    assert_eq!((out.as_str(), code), ("&a [9, 2, 3]\n", 0));
    Ok(())
}

#[test]
fn alias_write_remainder_errors_and_empty_abort_cleanly_8717() -> Result<()> {
    for filter in [
        r#"error("boom") as $v | .y[0] = 9 | .x"#,
        r#".y[0] = 9, error("boom")"#,
        r#".y[0] = 9 | error("boom")"#,
        r#"[.y[0] = 9, error("boom")]"#,
        r#"{"v": (.y[0] = 9 | error("boom"))}"#,
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, SEQ, &["-o=json", "-I=0"])?;
        assert_ne!(code, 0, "{filter} should fail");
        assert_eq!(out, "", "{filter} should print nothing on error");
        assert!(err.contains("boom"), "{filter} stderr: {err:?}");
    }
    for filter in [
        "select(false) as $v | .y[0] = 9 | .x",
        r#"{"v": (.y[0] = 9 | select(false))}"#,
    ] {
        let (out, code) = run_yq_stdin(filter, SEQ, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), ("", 0), "{filter}");
    }
    for filter in [
        "empty as $v | .y[0] = 9 | .x",
        r#"{"v": (.y[0] = 9 | empty)}"#,
    ] {
        let (out, code) = run_yq_stdin(filter, SEQ, &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), ("", 0), "{filter}");
    }
    Ok(())
}
