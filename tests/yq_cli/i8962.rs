//! #8962: `yq` `del()` over variable-rooted `parent` / `parent(n)` targets (bound inside or
//! outside `del(...)`, with or without intervening stages and `//` fallbacks) deletes the bound
//! node's ancestor in the in-place `del()` walker — matching pinned `yq` v4.53.3 — and refuses
//! loudly whenever `parent` / `parent(n)` is reached through a detached variable binding whose
//! parent chain was discarded or through an unadmitted fallback stage (`with_dtf`, `eval`, `def`,
//! `try`, `if`, `first`, `select(key == ...)`), never silently deleting `//`'s fallback target.
//!
//! Expected outputs and exit codes for passing rows below were captured live from pinned `yq`
//! v4.53.3 (`-o=json -I=0`, default YAML, `-i`, and `ea`) and `/usr/bin/jq` 1.7.1 for jq mode.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const DOC: &str = "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n";
const DOC_JSON: &str = "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]}}\n";
const DOC_NO_A: &str = "{\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]}}\n";
const DOC_NO_C: &str = "{\"a\":1}\n";
const DOC_NO_CB: &str = "{\"a\":1,\"c\":{\"d\":[1,{\"e\":3}]}}\n";
const JSON: &[&str] = &["-o=json", "-I=0"];
const EA_JSON: &[&str] = &["ea", "-o=json", "-I=0"];
const JQ_EXT: &[&str] = &["-o=json", "-I=0", "--jq-extensions"];

fn run(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, JSON)
}

/// Admitted variable-rooted `parent` / `parent(n)` inside `del(...)` resolves to the real
/// ancestor slot (matching pinned `yq` v4.53.3) rather than falling through `//` to delete `.a`.
#[test]
fn var_rooted_parent_in_del_matches_yq_8962() -> Result<()> {
    let cases: &[(&str, &str)] = &[
        // Issue #8962 headline and direct/outer-`as` variants.
        (
            "del((.c.b as $v | ($v | select(true) | parent)) // .a)",
            DOC_NO_C,
        ),
        ("del((.c.b as $v | ($v | parent)) // .a)", DOC_NO_C),
        ("del((.c as $v | ($v.b | parent)) // .a)", DOC_NO_C),
        ("del((.c as $v | ($v.b | parent(2))) // .a)", ""),
        ("del((.c as $v | ($v.missing | parent)) // .a)", DOC_NO_A),
        ("del(.c.b as $v | ($v | select(true) | parent))", DOC_NO_C),
        (".c.b as $v | del($v | select(true) | parent)", DOC_NO_C),
        (
            ".c.b as $v | del(($v | select(true) | parent) // .a)",
            DOC_NO_C,
        ),
        (
            ".c.b as $v | del(($v | select(false) | parent) // .a)",
            DOC_NO_A,
        ),
        (
            "del((.c.b as $v | ($v | select(false) | parent)) // .a)",
            DOC_NO_A,
        ),
        ("del(.c.b as $v | ($v | select(false) | parent))", DOC_JSON),
        (".c.b as $v | del($v | parent)", DOC_NO_C),
        (".c.b as $v | del($v | select(false) | parent)", DOC_JSON),
        // Downstream navigation, commas, and `CreateReplacement` stages around `parent`.
        (
            "del((.c.b as $v | ($v | select(true) | parent) | .b) // .a)",
            DOC_NO_CB,
        ),
        (
            "del((.c.b as $v | ($v | parent | .d)) // .a)",
            "{\"a\":1,\"c\":{\"b\":2}}\n",
        ),
        ("del((.c as $v | ($v.b | parent | .d)) // .a)", DOC_JSON),
        (
            "del((.c.b as $v | (($v | select(true) | parent), .d)) // .a)",
            DOC_NO_C,
        ),
        (
            "del(.a, (.c.b as $v | ($v | select(true) | parent)))",
            "{}\n",
        ),
        (
            "del((.c.b as $v | ($v | select(true) | . + 1 | parent)) // .a)",
            DOC_NO_C,
        ),
        ("del((.c.b as $v | ($v | (., .) | parent)) // .a)", DOC_NO_C),
        (
            "del((.c.b as $v | ($v | (parent // select(false)))) // .a)",
            DOC_NO_C,
        ),
        (
            "del((.c.b as $v | (select(false) | $v | parent)) // .a)",
            DOC_NO_C,
        ),
        (
            "del((.c.b as $v | (select(false) | $v | select(false) | parent)) // .a)",
            DOC_NO_A,
        ),
        ("del((.c.b as $v | (1 | $v | parent)) // .a)", DOC_NO_C),
        (".c.b as $v | del(([1, 2] | $v | parent) // .a)", DOC_NO_C),
        // `parent(n)` positive, zero, out-of-range, and negative wraparound.
        ("del((.c.b as $v | ($v | parent(0))) // .a)", DOC_NO_CB),
        ("del((.c.b as $v | ($v | parent(1))) // .a)", DOC_NO_C),
        ("del((.c.b as $v | ($v | parent(2))) // .a)", ""),
        ("del((.c.b as $v | ($v | parent(99))) // .a)", DOC_NO_A),
        (
            "del((.c.b as $v | ($v | select(true) | parent(-1))) // .a)",
            "",
        ),
        (
            "del((.c.b as $v | ($v | select(true) | parent(-2))) // .a)",
            DOC_NO_C,
        ),
        (
            "del((.c.b as $v | ($v | select(true) | parent(-3))) // .a)",
            DOC_NO_CB,
        ),
        // Root-bound `$v`, nested live `as`, deeper array element, and `select(parent ...)`.
        (
            "del((. as $v | ($v | select(true) | parent)) // .a)",
            DOC_NO_A,
        ),
        (
            "del((. as $v | ($v.c.b | select(true) | parent)) // .a)",
            DOC_JSON,
        ),
        (
            "del((. as $v | ($v.c.b | select(true) | parent(2))) // .a)",
            DOC_JSON,
        ),
        (
            "del((. as $v | ($v.c.b | select(true) | parent(3))) // .a)",
            DOC_NO_A,
        ),
        (
            "del((.c as $v | .c.b as $w | ($w | select(true) | parent)) // .a)",
            DOC_NO_C,
        ),
        (
            "del((.c.d[1] as $v | ($v | select(true) | parent)) // .a)",
            "{\"a\":1,\"c\":{\"b\":2}}\n",
        ),
        (
            "del((.c.d[1] as $v | ($v | select(true) | parent(2))) // .a)",
            DOC_NO_C,
        ),
        (
            "del((.c.d[1] as $v | ($v.e | select(true) | parent)) // .a)",
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1]}}\n",
        ),
        ("del((.c.b as $v | ($v | select(parent))) // .a)", DOC_NO_CB),
        (
            "del((.c.b as $v | ($v | select(parent | .b == 2))) // .a)",
            DOC_NO_CB,
        ),
        (
            "del((.c.b as $v | ($v | select(parent | .b == 9))) // .a)",
            DOC_NO_A,
        ),
        // Non-parent variable controls and detached/constructed array holding `$v`.
        ("del((.c as $v | $v.b) // .a)", DOC_JSON),
        ("del((.c as $v | $v.missing) // .a)", DOC_NO_A),
        ("del((.c.b as $v | [$v] | .[0] | parent) // .a)", DOC_JSON),
        (
            "del((.c.b as $v | [$v] | .[0] | parent(2)) // .a)",
            DOC_NO_A,
        ),
        // `with(...)` and fallback `select(false)` dropping before `with_dtf` / `key | parent`.
        (
            "with(.c; del((.b as $v | ($v | select(true) | parent)) // .d))",
            DOC_NO_C,
        ),
        (
            "del((.c.b as $v | ($v | select(false) | with_dtf(\"2006\"; parent))) // .a)",
            DOC_NO_A,
        ),
        ("del((.c.b | select(false) | key | parent) // .a)", DOC_NO_A),
    ];
    for (filter, expected) in cases {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    // Aliases and merge keys with inner-`as` variable-rooted `parent`.
    for (doc, filter, expected) in [
        (
            "x: &x {b: 2}\nc: *x\na: 1\n",
            "del((.c.b as $v | ($v | select(true) | parent)) // .a)",
            "{\"c\":{\"b\":2},\"a\":1}\n",
        ),
        (
            "x: &x {b: 2}\nc: *x\na: 1\n",
            "del((.c as $v | ($v | select(true) | parent)) // .a)",
            "",
        ),
        (
            "x: &x {b: 2}\nc: {<<: *x, d: 3}\na: 1\n",
            "del((.c.b as $v | ($v | select(true) | parent)) // .a)",
            "{\"c\":{\"b\":2,\"d\":3},\"a\":1}\n",
        ),
        (
            "x: &x {b: 2}\nc: {<<: *x, d: 3}\na: 1\n",
            "del((.c.d as $v | ($v | select(true) | parent)) // .a)",
            "{\"x\":{\"b\":2},\"a\":1}\n",
        ),
    ] {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter} on {doc:?}"
        );
    }

    // Default YAML output, multi-document `e`/`ea`, and `-i` in-place editing.
    let headline = "del((.c.b as $v | ($v | select(true) | parent)) // .a)";
    let (out, err, code) = run_yq_stdin_with_stderr(headline, DOC, &[])?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "a: 1\n", ""));

    let multi = "a: 1\nc: {b: 2}\n---\na: 10\nc: {b: 20}\n";
    for flags in [JSON, EA_JSON] {
        let (out, err, code) = run_yq_stdin_with_stderr(headline, multi, flags)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, "{\"a\":1}\n{\"a\":10}\n", ""),
            "flags={flags:?}"
        );
    }

    let dir = TempDir::new()?;
    let file = dir.path().join("doc.yaml");
    std::fs::write(&file, DOC)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", headline])
        .arg(&file)
        .output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert_eq!(std::fs::read_to_string(&file)?, "a: 1\n");
    Ok(())
}

/// Detached variable bindings whose parent chain was discarded at bind time (`$v.b as $w`) and
/// unadmitted `del()` fallback stages (`with_dtf`, `eval`, `def`, `try`, `if`, `first`,
/// `select(key == ...)`) refuse loudly instead of silently deleting `//`'s fallback target.
#[test]
fn detached_var_and_fallback_parent_in_del_refuse_loudly_8962() -> Result<()> {
    let refuse_cases: &[&str] = &[
        // Detached variable bindings with unknown parent chain (inner and outer `as`).
        "del((.c as $v | $v.b as $w | ($w | select(true) | parent)) // .a)",
        "del((.c as $v | $v.b as $w | ($w | parent)) // .a)",
        "del((.c as $v | $v.b as $w | ($w | parent(2))) // .a)",
        "del((.c as $v | $v.b as $w | ($w | parent(-1))) // .a)",
        "del((.c as $v | $v.b as $w | ($w | select(parent))) // .a)",
        ".c as $v | $v.b as $w | del(($w | parent) // .a)",
        ".c as $v | $v.b as $w | del(($w | select(true) | parent) // .a)",
        "del(((.c | [1] | .[0]) as $w | ($w | parent)) // .a)",
        "(.c | [1] | .[0]) as $w | del(($w | parent) // .a)",
        // Unadmitted `del()` fallback stages reaching `parent` / `parent(n)` / `key | parent` /
        // `select(key ...)` / `select(eval(...))`.
        "del((.c.b as $v | ($v | with_dtf(\"2006\"; parent))) // .a)",
        "del((.c.b as $v | ($v | with_dtf(\"2006\"; key))) // .a)",
        "del((.c.b as $v | ($v | eval(\"parent\"))) // .a)",
        "del((.c.b as $v | ($v | select(eval(\"parent\")))) // .a)",
        "del((.c.b as $v | ($v | select(key == \"b\") | parent)) // .a)",
        "del((.c.b as $v | ($v | key | parent)) // .a)",
        "del((.c.b as $v | ($v | select(true) | key | parent)) // .a)",
        "del((.c.b | key | parent) // .a)",
        "del((.c.b | key | eval(\"parent\")) // .a)",
        "del((.c.b | key | with_dtf(\"2006\"; parent)) // .a)",
        "((.c.b as $v | ($v | key | parent)) // .a) = 9",
        "((.c.b as $v | ($v | select(true) | key | parent)) // .a) = 9",
        "del((.c.b as $v | ($v | with_dtf(\"2006\"; select(parent)))) // .a)",
        "del((.c.b as $v | (select(false) | $v | with_dtf(\"2006\"; parent))) // .a)",
        ".c.b as $v | del(($v | with_dtf(\"2006\"; parent)) // .a)",
        ".c.b as $v | del(($v | eval(\"parent\")) // .a)",
        ".c as $v | del($v.b | eval(\"parent\"))",
        ".c as $v | del($v.b | with_dtf(\"2006\"; parent))",
        ".c as $v | del(($v.b | eval(\"parent\")) // .a)",
        "del((.c.b | with_dtf(\"2006\"; parent)) // .a)",
        "del((.c.b | eval(\"parent\")) // .a)",
        "del((.c.b | with_dtf(\"2006\"; select(parent))) // .a)",
        "del((.c.b | select(eval(\"parent\"))) // .a)",
        "del((.c.b | with_dtf(\"2006\"; select(eval(\"parent\")))) // .a)",
    ];
    for filter in refuse_cases {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(code, 1, "{filter}: out={out:?} err={err:?}");
        assert_eq!(out, "", "{filter}");
        assert!(
            err.contains("Invalid path expression"),
            "{filter}: expected runtime path refusal, got err={err:?}"
        );
    }

    // Bare `first` (via a `def` since `$v | first` is a parse error in yq) on an empty-array
    // variable target before `parent` also refuses at runtime.
    let (out, err, code) = run_yq_stdin_with_stderr(
        "def f: first; del((.c as $v | ($v | f | parent)) // .a)",
        "a: 1\nc: []\n",
        JQ_EXT,
    )?;
    assert_eq!(code, 1, "empty-array bare first: out={out:?} err={err:?}");
    assert_eq!(out, "");
    assert!(
        err.contains("Invalid path expression"),
        "empty-array bare first: err={err:?}"
    );

    // `ObjectIntKey` bound inside `del(...)` followed by `parent` refuses loudly rather than
    // falling through `// .a` to delete `.a`.
    let (out, err, code) = run(
        "del((.[1].b as $v | ($v | select(true) | parent)) // .a)",
        "a: 1\n1: {b: 2}\n",
    )?;
    assert_eq!(code, 1, "ObjectIntKey var parent: out={out:?} err={err:?}");
    assert_eq!(out, "");
    assert!(
        err.contains("Invalid path expression"),
        "ObjectIntKey var parent: err={err:?}"
    );

    // `--jq-extensions` fallback shapes (`def`, `if`, `try`, postfix `?`, `first(...)`, `limit`,
    // `label`) also refuse loudly at runtime.
    for filter in [
        "del((.c as $v | $v.b as $w | ($w | parent?)) // .a)",
        "del((.c as $v | $v.b as $w | ($w | select(parent)?)) // .a)",
        "del((.c.b as $v | ($v | with_dtf(\"2006\"; parent?))) // .a)",
        "def p: parent; del((.c.b as $v | ($v | select(true) | p)) // .a)",
        "def p: parent; .c.b as $v | del(($v | p) // .a)",
        "def p: parent; .c as $v | del($v.b | p)",
        "def p: parent; del((.c.b | p) // .a)",
        "def p: parent; del((.c.b | select(p)) // .a)",
        "def p: parent; del((.c.b | if p then . else empty end) // .a)",
        "def p: parent; del((.c.b | key | p) // .a)",
        "def k: key; del((.c.b | k | parent) // .a)",
        "del((.c.b | if eval(\"parent\") then . else empty end) // .a)",
        "del((.c.b as $v | ($v | first(parent))) // .a)",
        "del((.c.b as $v | ($v | first(.) | parent)) // .a)",
        "del((.c.b as $v | ($v | last(parent))) // .a)",
        "def f: first; del((.c.b as $v | ($v | f | parent)) // .a)",
        "def f: first; del((.c.d as $v | ($v | f | parent)) // .a)",
        ".c as $v | del($v.b | first(parent))",
        ".c as $v | del($v.d | first(parent))",
        ".c as $v | del($v.b | last(parent))",
        ".c as $v | del($v.b | limit(1; parent))",
        ".c as $v | del($v.b | label $x | parent)",
        ".c as $v | del($v.b | if parent(2) then . else empty end)",
        "del((.c.b as $v | ($v | try parent)) // .a)",
        "del((.c.b as $v | ($v | if true then parent else empty end)) // .a)",
        "del((.c.b as $v | ($v | if parent then . else empty end)) // .a)",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JQ_EXT)?;
        assert_eq!(code, 1, "{filter}: out={out:?} err={err:?}");
        assert_eq!(out, "", "{filter}");
        assert!(
            err.contains("Invalid path expression"),
            "{filter}: expected runtime path refusal, got err={err:?}"
        );
    }

    // jq mode stays untouched: `parent` keeps its compile-time refusal.
    for filter in [
        "del((.c.b as $v | ($v | select(true) | parent)) // .a)",
        "del(.c.b as $v | ($v | select(true) | parent))",
        ".c.b as $v | del(($v | select(true) | parent) // .a)",
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, DOC_JSON, &["-c"])?;
        assert_eq!(code, 3, "{filter}: {err}");
        assert_eq!(out, "", "{filter}");
        assert!(err.contains("parent is not supported"), "{filter}: {err}");
    }
    Ok(())
}
