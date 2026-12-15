//! #8963: yq `EXPR as $v | BODY` with an absent or empty source keeps an enclosing `$v` instead of
//! shadowing it to empty. Every expected output was captured live from pinned `yq` v4.53.3
//! (`~/.local/bin/yq`) and `/usr/bin/jq` 1.7.1 for jq controls.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "q: 1\nc: 2\nn: null\narr: [10, 20]\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_json_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, JSON)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "filter={filter:?} input={input:?}"
        );
    }
    Ok(())
}

/// Absent/empty inner `as $v` keeps outer `$v`; present null, literal null, and non-empty sources
/// still shadow; outer `$v` stays scoped and never leaks past its `as` body.
#[test]
fn yq_absent_as_keeps_outer_binding_8963() -> Result<()> {
    assert_json_rows(&[
        // Basic absent field / nested absent field / bracket / pipe / optional keep outer $v.
        (DOC, ".q as $v | .nope as $v | $v", "1\n"),
        (
            DOC,
            ".q as $v | .nope as $v | .c = $v",
            "{\"q\":1,\"c\":1,\"n\":null,\"arr\":[10,20]}\n",
        ),
        (DOC, ".q as $v | .nope.sub as $v | $v", "1\n"),
        (
            DOC,
            ".q as $v | .nope.sub as $v | .c = $v",
            "{\"q\":1,\"c\":1,\"n\":null,\"arr\":[10,20]}\n",
        ),
        (DOC, r#".q as $v | .["nope"] as $v | $v"#, "1\n"),
        (DOC, ".q as $v | (. | .nope) as $v | $v", "1\n"),
        (DOC, ".q as $v | .nope? as $v | $v", "1\n"),
        // Array OOB binds null in yq, so it shadows outer $v.
        (DOC, ".q as $v | .arr[5] as $v | $v", "null\n"),
        // Without an outer $v, an absent binding leaves $v unset.
        (DOC, ".nope as $v | $v", ""),
        (
            DOC,
            ".nope as $v | .c = $v",
            "{\"q\":1,\"c\":2,\"n\":null,\"arr\":[10,20]}\n",
        ),
        (DOC, ".nope as $v | [$v]", "[]\n"),
        (
            DOC,
            ".nope.sub as $v | .c = $v",
            "{\"q\":1,\"c\":2,\"n\":null,\"arr\":[10,20]}\n",
        ),
        // Present null field and literal null MUST shadow outer $v.
        (DOC, ".q as $v | .n as $v | $v", "null\n"),
        (
            DOC,
            ".q as $v | .n as $v | .c = $v",
            "{\"q\":1,\"c\":null,\"n\":null,\"arr\":[10,20]}\n",
        ),
        (DOC, ".q as $v | null as $v | $v", "null\n"),
        (
            DOC,
            ".q as $v | null as $v | .c = $v",
            "{\"q\":1,\"c\":null,\"n\":null,\"arr\":[10,20]}\n",
        ),
        // select(false) on LHS of `as` yields nothing -> keeps outer $v (or leaves unset).
        (DOC, ".q as $v | (.q | select(false)) as $v | $v", "1\n"),
        (
            DOC,
            ".q as $v | (.q | select(false)) as $v | .c = $v",
            "{\"q\":1,\"c\":1,\"n\":null,\"arr\":[10,20]}\n",
        ),
        (DOC, "(.q | select(false)) as $v | $v", ""),
        (DOC, "(.q | select(false)) as $v | 42", "42\n"),
        // Comma on LHS of `as`.
        (DOC, ".q as $v | (.nope, .c) as $v | $v", "2\n"),
        (DOC, ".q as $v | (.c, .nope) as $v | $v", "2\n"),
        (DOC, ".q as $v | (.nope, .missing) as $v | $v", "1\n"),
        (DOC, "(.nope, .c) as $v | $v", "2\n"),
        // Multi-level chains and subsequent bindings.
        (
            DOC,
            ".q as $v | .nope as $v | .c as $w | [$v, $w]",
            "[1,2]\n",
        ),
        (DOC, ".q as $v | ((.nope as $v | $v), $v)", "1\n1\n"),
        (DOC, ".q as $v | (.c as $v | .nope as $v | $v)", "2\n"),
        (DOC, ".q as $v | .nope as $v | .nope2 as $v | $v", "1\n"),
        (DOC, ".q as $v | .nope as $v | .c as $v | $v", "2\n"),
        (DOC, ".nope1 as $v | .nope2 as $v | $v", ""),
        (DOC, "(.q, .c) as $v | .nope as $v | $v", "1\n2\n"),
        (
            DOC,
            ".q as $v | (.nope as $v | $v) as $w | [$v, $w]",
            "[1,1]\n",
        ),
        (DOC, ".q as $v | (.nope as $v | $v) as $v | $v", "1\n"),
        // Alternative operator `//`.
        (DOC, ".q as $v | (.nope // 9) as $v | $v", "9\n"),
        (DOC, ".q as $v | (.nope // .missing) as $v | $v", "1\n"),
        (DOC, ".q as $v | (.n // 9) as $v | $v", "9\n"),
        // Empty-context reemit on LHS.
        (
            "q: 7\nc: 2\n",
            r#".q as $v | (.nope | "hi") as $v | $v"#,
            "\"hi\"\n",
        ),
        (
            "q: 7\nc: 2\n",
            ".q as $v | (.nope | length) as $v | $v",
            "7\n",
        ),
        (
            "q: 7\nc: 2\n",
            r#"(.nope | "hi") as $v | .nope2 as $v | $v"#,
            "\"hi\"\n",
        ),
        // Inner LHS reading outer $v.
        ("k: c\nc: 2\n", ".k as $v | .[$v] as $v | $v", "2\n"),
        (
            "k: nope\nc: 2\n",
            ".k as $v | .[$v] as $v | $v",
            "\"nope\"\n",
        ),
        // Scope isolation across pipe / parens / commas: inner $v must not leak out.
        ("q: 7\nc: 2\n", "(.q as $v | .) | .nope as $v | $v", ""),
        ("q: 7\nc: 2\n", "(.q as $v | $v) | .nope as $v | $v", ""),
        (
            "q: 7\nc: 2\n",
            "1 as $v | (.q as $v | .) | .nope as $v | $v",
            "1\n",
        ),
        (
            "q: 7\nc: 2\n",
            "1 as $v | (.q as $v | $v) | .nope as $v | $v",
            "1\n",
        ),
        (
            "q: 7\nc: 2\n",
            ".q as $v | ((.c as $v | .nope as $v | $v), (.nope as $v | $v))",
            "2\n7\n",
        ),
        // Falsy/empty outer values still survive an absent inner bind.
        ("q: false\n", ".q as $v | .nope as $v | $v", "false\n"),
        ("q: null\n", ".q as $v | .nope as $v | $v", "null\n"),
        ("q: []\n", ".q as $v | .nope as $v | $v", "[]\n"),
    ])
}

/// Absent inner `as $v` inside `map`, `|=`, `+=`, `del`, `with`, `ireduce`, path-position, empty
/// stage reemit, and node metadata/position reads.
#[test]
fn yq_absent_as_across_constructs_and_routes_8963() -> Result<()> {
    assert_json_rows(&[
        (
            "[{q: 1, c: 2}, {q: 3, nope: 4, c: 5}]\n",
            "map(.q as $v | .nope as $v | $v)",
            "[1,4]\n",
        ),
        (
            "[{q: 1, c: 2}, {q: 3, nope: 4, c: 5}]\n",
            "map(.q as $v | .nope as $v | .c = $v)",
            "[{\"q\":1,\"c\":1},{\"q\":3,\"nope\":4,\"c\":4}]\n",
        ),
        (
            "q: 7\narr: [{a: 1}, {nope: 99}]\n",
            ".q as $v | .arr | map(.nope as $v | $v)",
            "[7,99]\n",
        ),
        (
            "q: 7\narr: [{a: 1}, {nope: 99}]\n",
            ".q as $v | (.arr | map(.nope as $v | $v)) as $m | 999 as $v | $m",
            "[7,99]\n",
        ),
        (
            "q: 7\narr: [{a: 1}, {nope: 99}]\n",
            ".q as $v | .arr | map(.nope as $v | $v) | map(. + 1)",
            "[8,100]\n",
        ),
        (
            "q: 7\narr: [{a: 1}, {nope: 99}]\n",
            ".q as $v | .arr | map(.nope as $v | .nope2 as $v | $v)",
            "[7,99]\n",
        ),
        (
            DOC,
            ". |= (.q as $v | .nope as $v | .c = $v)",
            "{\"q\":1,\"c\":1,\"n\":null,\"arr\":[10,20]}\n",
        ),
        (
            DOC,
            ".c += (.q as $v | .nope as $v | $v)",
            "{\"q\":1,\"c\":3,\"n\":null,\"arr\":[10,20]}\n",
        ),
        (
            "a: 1\nb: 2\n",
            r#""a" as $k | .nope as $k | del(.[$k])"#,
            "{\"b\":2}\n",
        ),
        (
            "sub:\n  q: 1\n  c: 2\n",
            "with(.sub; .q as $v | .nope as $v | .c = $v)",
            "{\"sub\":{\"q\":1,\"c\":1}}\n",
        ),
        (
            "q: 7\nsub:\n  c: 2\n",
            ".q as $v | with(.sub; .nope as $v | .c = $v)",
            "{\"q\":7,\"sub\":{\"c\":7}}\n",
        ),
        // `ireduce` loop variable survives an absent inner `as` of the same name.
        (
            "arr: [10, 20]\n",
            ".arr[] as $v ireduce (0; .nope as $v | . + $v)",
            "30\n",
        ),
        (
            "q: 7\narr: [10, 20]\n",
            ".q as $v | .nope as $v | .arr[] as $w ireduce ($v; . + $w)",
            "37\n",
        ),
        (
            "q: 7\narr: [10, 20]\n",
            ".q as $v | .arr[] as $w ireduce (0; .nope as $v | . + $v + $w)",
            "44\n",
        ),
        (
            "q: 7\narr: [10, 20]\n",
            ".q as $v | (.arr[] as $v ireduce (0; . + $v)) | .nope as $v | $v",
            "7\n",
        ),
        // Empty-stage reemit (#8044) with enclosing `$y` and inner same-name `as $y`.
        ("q: 7\n", "1 as $y | select(false) | (. as $y | $y)", "1\n"),
        ("q: 7\n", ".q as $y | select(false) | (. as $y | $y)", "7\n"),
        (
            "q: 7\n",
            ".q as $y | select(false) | ((1 | select(false)) as $y | $y)",
            "7\n",
        ),
        // Position / metadata / `del($v)` on outer `$v` preserved across absent inner `as`.
        (
            "q: 7\nc: 2\n",
            ".q as $v | .nope as $v | ($v | key)",
            "\"q\"\n",
        ),
        (
            "q: 7\nc: 2\n",
            ".q as $v | .nope as $v | ($v | path)",
            "[\"q\"]\n",
        ),
        (
            "q: 7\nc: 2\n",
            ".q as $v | .nope as $v | ($v | line)",
            "1\n",
        ),
        (
            "q: 7\nc: 2\n",
            ".q as $v | .nope as $v | del($v)",
            "{\"c\":2}\n",
        ),
        // Container binding stays eager when shadowed by same-name inner `as` (#3856/#8743).
        (
            "obj:\n  a: 1\n  b: 2\nc: 9\n",
            ".obj as $v | .nope as $v | $v.a",
            "1\n",
        ),
        (
            "obj:\n  a: 1\n  b: 2\nc: 9\n",
            ".obj as $v | .nope as $v | .c = $v",
            "{\"obj\":{\"a\":1,\"b\":2},\"c\":{\"a\":1,\"b\":2}}\n",
        ),
        // Path-position `as` on LHS of `=`, `|=`, `del(...)`, and RHS of `=`.
        (
            "q: 7\nc: 2\n",
            ".q as $v | (.nope as $v | .c) = $v",
            "{\"q\":7,\"c\":7}\n",
        ),
        (
            "q: c\nc: 2\n",
            ".q as $v | (.nope as $v | .[$v]) = 9",
            "{\"q\":\"c\",\"c\":9}\n",
        ),
        (
            "q: c\nc: 2\n",
            ".q as $v | (.nope as $v | .[$v]) |= . + 10",
            "{\"q\":\"c\",\"c\":12}\n",
        ),
        (
            "q: c\nc: 2\n",
            ".q as $v | del(.nope as $v | .[$v])",
            "{\"q\":\"c\"}\n",
        ),
        (
            "q: 7\nc: 2\n",
            ".c = (.q as $v | .nope as $v | $v)",
            "{\"q\":7,\"c\":7}\n",
        ),
        (
            "q: 7\nc: 2\n",
            ".q as $v | .c = (.nope as $v | $v)",
            "{\"q\":7,\"c\":7}\n",
        ),
        (
            "q: 7\nc: 2\n",
            ".q as $v | (.nope as $v | $v) as $w | .c = $w",
            "{\"q\":7,\"c\":7}\n",
        ),
        // `ireduce` loop variable preserved when shadowed by an absent inner `as` (#8963).
        (
            "arr: [10, 20]\n",
            ".arr[] as $v ireduce (0; .nope as $v | . + $v)",
            "30\n",
        ),
        // `.` inside an empty context yields 0 outputs, so `. as $y` keeps outer `$y` (#8963).
        ("q: 7\n", ".q as $y | select(false) | (. as $y | $y)", "7\n"),
    ])
}

/// YAML presentation preservation (comments, quoting, aliases, metadata writes, alias writes)
/// through an absent inner `as $v`.
#[test]
fn yq_absent_as_preserves_yaml_presentation_and_writes_8963() -> Result<()> {
    for &(input, filter, expected) in &[
        (
            "q: \"s\" # qc\nc: 3\n",
            ".q as $v | .nope as $v | .c = $v",
            "q: \"s\" # qc\nc: \"s\" # qc\n",
        ),
        (
            "q: \"s\" # qc\nc: 3\n",
            ".q as $v | .nope as $v | $v as $w | .c = $w",
            "q: \"s\" # qc\nc: \"s\" # qc\n",
        ),
        (
            "q: \"s\" # qc\nc: 3\n",
            ".q as $v | $v as $w | .nope as $w | .c = $w",
            "q: \"s\" # qc\nc: \"s\" # qc\n",
        ),
        // `UnbindState::bind_var` (#8742) absent-source branches and lexical-scope truncation.
        (
            "q: \"1\" # q-comment\nc: 2 # c-comment\nd: 3 # d-comment\n",
            ".q as $v | .nope as $w | $w as $v | .c = $v",
            "q: \"1\" # q-comment\nc: \"1\" # q-comment\nd: 3 # d-comment\n",
        ),
        (
            "q: \"1\" # q-comment\nc: 2 # c-comment\nd: 3 # d-comment\n",
            ".q as $v | . as $d | $d.nope as $v | .c = $v",
            "q: \"1\" # q-comment\nc: \"1\" # q-comment\nd: 3 # d-comment\n",
        ),
        (
            "q: \"1\" # q-comment\nc: 2 # c-comment\nd: 3 # d-comment\n",
            ".q as $v | (.nope as $v | .c = $v) | .d = $v",
            "q: \"1\" # q-comment\nc: \"1\" # q-comment\nd: \"1\" # q-comment\n",
        ),
        (
            "q: \"1\" # q-comment\nc: 2 # c-comment\nd: 3 # d-comment\n",
            ".q as $v | .c = $v | .nope as $v | .d = $v",
            "q: \"1\" # q-comment\nc: \"1\" # q-comment\nd: \"1\" # q-comment\n",
        ),
        (
            "q: \"1\" # q-comment\nc: 2 # c-comment\nd: 3 # d-comment\n",
            ".q as $v | select(false) as $v | .c = $v",
            "q: \"1\" # q-comment\nc: \"1\" # q-comment\nd: 3 # d-comment\n",
        ),
        (
            "q: \"1\" # q-comment\nc: 2 # c-comment\nd: 3 # d-comment\n",
            ".nope as $v | .nope2 as $v | .c = $v",
            "q: \"1\" # q-comment\nc: 2 # c-comment\nd: 3 # d-comment\n",
        ),
        (
            "q: \"1\" # q-comment\nc: 2 # c-comment\nd: 3 # d-comment\n",
            ".nope as $v | .q as $v | .c = $v",
            "q: \"1\" # q-comment\nc: \"1\" # q-comment\nd: 3 # d-comment\n",
        ),
        (
            "q: \"s\" # qc\nn: null\nc: 3\n",
            ".q as $v | .n as $v | .c = $v",
            "q: \"s\" # qc\nn: null\nc: null\n",
        ),
        (
            "q: \"s\" # qc\nc: 3\n",
            ".q as $v | null as $v | .c = $v",
            "q: \"s\" # qc\nc: null\n",
        ),
        (
            "x: &mya [1]\nb: *mya\nc: 2\n",
            ".b as $v | .nope as $v | .c = $v",
            "x: &mya [1]\nb: *mya\nc: *mya\n",
        ),
        (
            "q: hi\nc: 2\n",
            ".q as $v | .nope as $v | .c line_comment = $v",
            "q: hi\nc: 2 # hi\n",
        ),
        (
            "q: hi\nc: 2\n",
            ".q as $v | .c line_comment = (.nope as $v | $v)",
            "q: hi\nc: 2 # hi\n",
        ),
        (
            "q: hi\nc: 2\n",
            ".nope as $v | .c line_comment = $v",
            "q: hi\nc: 2\n",
        ),
        (
            "q: 9\nx: &a [1]\nb: *a\n",
            ".q as $v | .nope as $v | .b[0] = $v",
            "q: 9\nx: &a [9]\nb: *a\n",
        ),
        (
            "q: 9\nx: &a [1]\nb: *a\n",
            ".q as $v | .b[0] = (.nope as $v | $v)",
            "q: 9\nx: &a [9]\nb: *a\n",
        ),
        (
            "q: 9\nx: &a [1]\nb: *a\n",
            ".nope as $v | .b[0] = $v",
            "q: 9\nx: &a [1]\nb: *a\n",
        ),
        // Leading slice/sequence fast path (#8484) with peeled `as` bindings and inner empty `as`.
        (
            "q: 99\na:\n  - 1 # c1\n  - 2 # c2\n",
            ".q as $v | .a[0:] | select(false) as $v | .[0] = $v | .[0]",
            "99\n",
        ),
        (
            "q: 99\na:\n  - 1 # c1\n  - 2 # c2\n",
            ".q as $v | .a[0:] | .[0] = (select(false) as $v | $v) | .[0]",
            "99\n",
        ),
        (
            "q: 99\na:\n  - 1 # c1\n  - 2 # c2\n",
            ".q as $v | ((.nope as $v | $v) // 0) as $w | .a[0:] | .[0] = $w | .[0]",
            "99\n",
        ),
        (
            "q: hi\na:\n  - 1\n  - 2\n",
            ".q as $v | .a[0:] | select(false) as $v | .[0] line_comment = $v",
            "- 1 # hi\n- 2\n",
        ),
        (
            "q: 99\na:\n  - 1 # c1\n  - 2 # c2\n",
            ".q as $v | .a[0:] | select(false) as $v | .[0] = $v",
            "- 99 # c1\n- 2 # c2\n",
        ),
        (
            "q: \"qq\" # qc\nc: 2\nd: 3\ne: 4\n",
            ".q as $v | .nope as $v | .d = $v",
            "q: \"qq\" # qc\nc: 2\nd: \"qq\" # qc\ne: 4\n",
        ),
        (
            "q: \"qq\" # qc\nc: 2\nd: 3\ne: 4\n",
            ".q as $v | .d = $v | .nope as $v | .e = $v",
            "q: \"qq\" # qc\nc: 2\nd: \"qq\" # qc\ne: \"qq\" # qc\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "filter={filter:?}");
    }
    Ok(())
}

/// Multi-document streams under both `e` and `ea` (`--eval-all`).
#[test]
fn yq_absent_as_multidoc_eval_and_eval_all_8963() -> Result<()> {
    let docs_no_nope = "q: 1\nc: 2\n---\nq: 10\nc: 20\n";
    let docs_one_nope = "q: 1\nc: 2\n---\nq: 10\nc: 20\nnope: 99\n";
    let ea_json: &[&str] = &["ea", "-o=json", "-I=0"];
    for &(args, input, filter, expected) in &[
        (JSON, docs_no_nope, ".q as $v | .nope as $v | $v", "1\n10\n"),
        (
            JSON,
            docs_no_nope,
            ".q as $v | .nope as $v | .c = $v",
            "{\"q\":1,\"c\":1}\n{\"q\":10,\"c\":10}\n",
        ),
        (ea_json, docs_no_nope, ".q as $v | .nope as $v | $v", "1\n10\n"),
        (
            ea_json,
            docs_no_nope,
            "(.q | select(di == 0)) as $v | .nope as $v | .c = $v",
            "{\"q\":1,\"c\":1}\n{\"q\":10,\"c\":1}\n",
        ),
        (JSON, docs_one_nope, ".q as $v | .nope as $v | $v", "1\n99\n"),
        (
            JSON,
            docs_one_nope,
            ".q as $v | .nope as $v | .c = $v",
            "{\"q\":1,\"c\":1}\n{\"q\":10,\"c\":99,\"nope\":99}\n",
        ),
        (
            ea_json,
            docs_one_nope,
            ".q as $v | .nope as $v | $v",
            "99\n99\n",
        ),
        (
            ea_json,
            docs_one_nope,
            ".q as $v | .nope as $v | .c = $v",
            "{\"q\":1,\"c\":99}\n{\"q\":10,\"c\":99,\"nope\":99}\n{\"q\":1,\"c\":99}\n{\"q\":10,\"c\":99,\"nope\":99}\n",
        ),
        // Single-document `del($v)` under `ea` must only delete on the bound item's own document.
        (
            ea_json,
            docs_no_nope,
            "(.q | select(di == 0)) as $v | .nope as $v | del($v)",
            "{\"c\":2}\n{\"q\":10,\"c\":20}\n",
        ),
        (
            ea_json,
            docs_no_nope,
            "(.q | select(di == 1)) as $v | .nope as $v | del($v)",
            "{\"q\":1,\"c\":2}\n{\"c\":20}\n",
        ),
        (
            ea_json,
            docs_no_nope,
            "(.q | select(di == 0)) as $v | .nope as $v | .nope2 as $v | del($v)",
            "{\"c\":2}\n{\"q\":10,\"c\":20}\n",
        ),
        (
            ea_json,
            docs_no_nope,
            "(.q | select(di == 0)) as $v | .nope as $v | del($v) | .c = 9",
            "{\"c\":9}\n{\"q\":10,\"c\":9}\n",
        ),
        (
            ea_json,
            docs_one_nope,
            "(.q | select(di == 0)) as $v | .nope as $v | del($v)",
            "{\"q\":1,\"c\":2}\n{\"q\":10,\"c\":20}\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "args={args:?} filter={filter:?}"
        );
    }
    Ok(())
}

/// `--jq-extensions`: lexical outer-binding fallback (`Expr::YqAsWithOuter`) preserves enclosing
/// lexical bindings across nested `def`, caller-arg closures, `$v` value params, `foreach`,
/// destructuring `as`, and `--arg`, without ever leaking dynamically into outer `def` bodies or
/// from a callee into a caller's argument.
#[test]
fn yq_absent_as_respects_def_and_shared_lexical_barriers_8963() -> Result<()> {
    let ext_json: &[&str] = &["--jq-extensions", "-o=json", "-I=0"];
    for &(input, filter, expected) in &[
        (
            "q: 1\nc: 2\n",
            "def f: .nope as $v | $v; .q as $v | ($v, f)",
            "1\n",
        ),
        (
            "q: 1\nc: 2\n",
            "def f(x): .q as $v | x; f(.nope as $v | $v)",
            "",
        ),
        (
            "q: 1\nc: 2\n",
            "def f: .; .q as $v | f | .nope as $v | $v",
            "1\n",
        ),
        (
            "q: 1\nc: 2\n",
            "def id(x): x; .q as $v | id(.) | .nope as $v | $v",
            "1\n",
        ),
        (
            "q: 1\nc: 2\n",
            "def f: .nope as $v | $v; .q as $v | (f | key)",
            "",
        ),
        (
            "q: 1\nc: 2\n",
            "def f(x): .q as $v | x; f(.nope as $v | ($v | key))",
            "",
        ),
        // Lexical capture into nested `def`, caller-arg closure, `$v` param, `foreach`, and
        // destructuring `as` patterns.
        (
            "q: 7\nc: 2\n",
            ".q as $v | def f: .nope as $v | $v; f",
            "7\n",
        ),
        (
            "q: 7\nc: 2\n",
            ".q as $v | def g(x): x; g(.nope as $v | $v)",
            "7\n",
        ),
        (
            "q: 7\nc: 2\n",
            ".q as $v | def h(x): 99 as $v | x; h(.nope as $v | $v)",
            "7\n",
        ),
        ("q: 7\nc: 2\n", "def f($v): .nope as $v | $v; f(7)", "7\n"),
        (
            "q: 7\nc: 2\n",
            "def f($v; $w): .nope as $v | [$v, $w]; f(7; 8)",
            "[7,8]\n",
        ),
        (
            "q: 7\nc: 2\n",
            "def f($v): def g: .nope as $v | $v; g; f(7)",
            "7\n",
        ),
        (
            "arr: [10, 20]\n",
            "[foreach .arr[] as $v (0; . + (.nope as $v | $v))]",
            "[10,30]\n",
        ),
        (
            "q: 1\n",
            "[10, 20] as [$v, $w] | .nope as $v | [$v, $w]",
            "[10,20]\n",
        ),
        ("q: 7\n", "{q: 7} as {$q} | .nope as $q | $q", "7\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, ext_json)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "filter={filter:?}"
        );
    }
    let (out, stderr, code) = run_yq_stdin_with_stderr(
        ".nope as $v | $v",
        "q: 1\n",
        &["--arg", "v", "hello", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (out.as_str(), stderr.as_str(), code),
        ("\"hello\"\n", "", 0)
    );
    let (out, stderr, code) = run_yq_stdin_with_stderr(
        "def f: .nope as $v | $v; .q as $v | .b[0] = f",
        "q: 9\nx: &a [1]\nb: *a\n",
        &["--jq-extensions"],
    )?;
    assert_eq!(
        (out.as_str(), stderr.as_str(), code),
        ("q: 9\nx: &a [1]\nb: *a\n", "", 0)
    );
    Ok(())
}

/// Control: `succinctly jq` keeps jq 1.7.1 semantics (`.nope` binds `null`, `select(false)`
/// yields 0 outputs).
#[test]
fn jq_mode_is_unchanged_8963() -> Result<()> {
    let input = r#"{"q":1,"c":2,"n":null}"#;
    for &(filter, expected) in &[
        (".q as $v | .nope as $v | $v", "null\n"),
        (
            ".q as $v | .nope as $v | .c = $v",
            "{\"q\":1,\"c\":null,\"n\":null}\n",
        ),
        (".q as $v | (.q | select(false)) as $v | $v", ""),
        (".nope as $v | $v", "null\n"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, input, &["-c"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "filter={filter:?}");
    }
    Ok(())
}
