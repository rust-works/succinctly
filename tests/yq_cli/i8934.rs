//! #8934: assignments and key renames through `parent` / `parent(n)` write the ancestor node in
//! yq mode (`(.c.b | parent) = 5`, `(.b | parent) = 5`, `|=`, `+=`, `-=`, `*=`, `//`, commas,
//! arrays, slices, aliases, merges, `select`, `..`, `| key =`, `--eval-all`, YAML comments),
//! while keeping jq mode untouched.
//!
//! Expected outputs and exit codes below were captured live from pinned yq v4.53.3
//! (`-o=json -I=0` and default YAML), except succinctly-only extensions noted inline.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const MAP: &str = "a: {b: 1}\nc: {b: 1}\n";
const MAP_JSON: &str = "{\"a\":{\"b\":1},\"c\":{\"b\":1}}\n";
const DEEP: &str = "a: {b: {c: {d: 1}, e: 2}, f: 3}\ng: 4\n";
const DEEP_JSON: &str = "{\"a\":{\"b\":{\"c\":{\"d\":1},\"e\":2},\"f\":3},\"g\":4}\n";
const SINGLE: &str = "b: 1\n";
const ARR: &str = "a: [1, 2, 3]\nc: {b: 1}\n";
const NEST_ARR: &str = "a: [[1, 2], [3, 4]]\nc: 9\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, JSON)
}

/// [`run`] with `--jq-extensions`, which `parent(f)` needs (#10289).
fn run_ext(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, &[JSON, &["--jq-extensions"]].concat())
}

/// Core `parent` / `parent(n)` assignments, root replacement, at-root no-ops, chained `parent`,
/// and downstream navigation (`parent | .other`).
#[test]
fn assign_through_parent_core_and_parent_n_8934() -> Result<()> {
    let map_cases: &[(&str, &str)] = &[
        ("(.c.b | parent) = 5", "{\"a\":{\"b\":1},\"c\":5}\n"),
        ("((.c.b | parent), .a.b) = 5", "{\"a\":{\"b\":5},\"c\":5}\n"),
        ("(.a.b, (.c.b | parent)) = 5", "{\"a\":{\"b\":5},\"c\":5}\n"),
        ("(.c | parent) = 5", "5\n"),
        ("parent = 5", MAP_JSON),
        ("(. | parent) = 5", MAP_JSON),
        ("parent |= 5", MAP_JSON),
        ("(. | parent) |= 5", MAP_JSON),
        ("parent += 5", MAP_JSON),
        (
            "((. | parent), .a.b) = 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1}}\n",
        ),
        (
            "(.a.b, (. | parent)) = 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1}}\n",
        ),
        (
            "(.c.b | parent | .x) = 99",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1,\"x\":99}}\n",
        ),
        ("parent(0) = 5", "5\n"),
        ("parent(1) = 5", MAP_JSON),
        ("parent(-1) = 5", "5\n"),
        // Operators: |=, +=, *=, RHS reading document, multi-RHS, empty RHS.
        ("(.c.b | parent) |= 5", "{\"a\":{\"b\":1},\"c\":5}\n"),
        (
            "(.c.b | parent) |= . + {\"x\": 2}",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1,\"x\":2}}\n",
        ),
        (
            "(.c.b | parent(0)) |= . + 10",
            "{\"a\":{\"b\":1},\"c\":{\"b\":11}}\n",
        ),
        (
            "(.c.b | parent) += {\"x\": 2}",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1,\"x\":2}}\n",
        ),
        (
            "(.c.b | parent(0)) += 10",
            "{\"a\":{\"b\":1},\"c\":{\"b\":11}}\n",
        ),
        (
            "(.c.b | parent) *= {\"x\": 2}",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1,\"x\":2}}\n",
        ),
        ("(.c.b | parent) = .a", MAP_JSON),
        ("(.c.b | parent) = .c.b", "{\"a\":{\"b\":1},\"c\":1}\n"),
        (
            "(.c.b | parent) = (.a.b + 10)",
            "{\"a\":{\"b\":1},\"c\":11}\n",
        ),
        ("(.c.b | parent) |= .b", "{\"a\":{\"b\":1},\"c\":1}\n"),
        (
            "(.c.b | parent) |= (. | keys)",
            "{\"a\":{\"b\":1},\"c\":[\"b\"]}\n",
        ),
        ("(.c.b | parent) |= key", "{\"a\":{\"b\":1},\"c\":\"c\"}\n"),
        (
            "(.c.b | parent) |= path",
            "{\"a\":{\"b\":1},\"c\":[\"c\"]}\n",
        ),
        ("(.c.b | parent) = (1, 2)", "{\"a\":{\"b\":1},\"c\":2}\n"),
        ("(.c.b | parent) = select(false)", MAP_JSON),
        ("(.c.b | parent) |= select(false)", MAP_JSON),
        // Alternative `//`, nested commas, nested pipes, ancestor/descendant overlap.
        (
            "((.c.b | parent) // .a.b) = 5",
            "{\"a\":{\"b\":1},\"c\":5}\n",
        ),
        (
            "((. | parent) // .a.b) = 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1}}\n",
        ),
        (
            "((. | parent) // .a.b) |= 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1}}\n",
        ),
        (
            "((.c.b | parent(99)) // .a.b) = 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1}}\n",
        ),
        ("(.c | (parent, .b)) = 5", "5\n"),
        ("(.c | (.b, parent)) = 5", "5\n"),
        ("(.a | (parent | .c)) = 5", "{\"a\":{\"b\":1},\"c\":5}\n"),
        ("(.c | (parent // .b)) = 5", "5\n"),
        (
            "(. | (parent // .a.b)) = 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1}}\n",
        ),
        (
            "(.c | (parent | .a.b)) = 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1}}\n",
        ),
        ("(.c, (.c.b | parent)) = 5", "{\"a\":{\"b\":1},\"c\":5}\n"),
        ("((.c.b | parent), .c.b) = 5", "{\"a\":{\"b\":1},\"c\":5}\n"),
        ("(.c.b, (.c.b | parent)) = 5", "{\"a\":{\"b\":1},\"c\":5}\n"),
        // Absent keys, scalar no-ops, `with`, nested `|=`, key rename.
        ("(.c.missing | parent) = 5", "{\"a\":{\"b\":1},\"c\":5}\n"),
        ("(.c.missing | parent) |= 5", "{\"a\":{\"b\":1},\"c\":5}\n"),
        ("(.missing | parent) = 5", "5\n"),
        ("(.missing | parent) |= 5", "5\n"),
        (
            "(.m1.m2 | parent) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":5}\n",
        ),
        (
            "(.m1.m2 | parent) |= 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"m1\":5}\n",
        ),
        ("(.m1.m2 | parent | parent) = 5", "5\n"),
        ("(.a.b.x | parent) = 5", MAP_JSON),
        ("(.a.b.x | parent) |= 5", MAP_JSON),
        ("(.a.b[0] | parent) = 5", MAP_JSON),
        (
            "(.missing[] | parent) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":[]}\n",
        ),
        (
            "(.missing[] | parent) |= 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":[]}\n",
        ),
        (
            "(.missing[] | parent | .x) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":[]}\n",
        ),
        (
            "((.missing[] | parent), .a.b) = 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1},\"missing\":[]}\n",
        ),
        ("with(.c; (.b | parent) = 5)", "{\"a\":{\"b\":1},\"c\":5}\n"),
        (".c |= ((.b | parent) = 5)", "{\"a\":{\"b\":1},\"c\":5}\n"),
        (
            "(.c.b | parent | key) = \"z\"",
            "{\"a\":{\"b\":1},\"z\":{\"b\":1}}\n",
        ),
        (
            "(.c.b | parent | key) |= . + \"_new\"",
            "{\"a\":{\"b\":1},\"c_new\":{\"b\":1}}\n",
        ),
        ("(.c | parent | key) = \"z\"", MAP_JSON),
        ("(. | parent | key) = \"z\"", MAP_JSON),
        ("(.c.b? | parent) = 5", "{\"a\":{\"b\":1},\"c\":5}\n"),
        (
            "(.c.b | parent | .x?) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1,\"x\":5}}\n",
        ),
        (
            "(.missing.deep? | parent) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":5}\n",
        ),
        // Constructed / parentless targets stay no-ops.
        ("(([1, 2] | .[0] | parent)) = 5", MAP_JSON),
        ("(.c | [1, 2] | .[0] | parent) = 5", MAP_JSON),
        ("(.c | {\"x\": 1} | .x | parent) = 5", MAP_JSON),
        // Zero-target RHS skipping.
        ("(. | parent) = error(\"boom\")", MAP_JSON),
        ("(. | parent) |= error(\"boom\")", MAP_JSON),
        ("(. | parent) += error(\"boom\")", MAP_JSON),
        ("(.c.b | parent(99)) = error(\"boom\")", MAP_JSON),
        ("(.c.b | parent(99)) |= error(\"boom\")", MAP_JSON),
        ("(.a.b.x | parent) = error(\"boom\")", MAP_JSON),
        ("(.a.b.x | parent) |= error(\"boom\")", MAP_JSON),
        (
            "(.missing[] | parent) = error(\"boom\")",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":[]}\n",
        ),
        ("(.c | select(false) | parent) = error(\"boom\")", MAP_JSON),
        (
            "(.missing | select(false) | parent) = error(\"boom\")",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":null}\n",
        ),
    ];
    for (filter, expected) in map_cases {
        let (out, err, code) = run(filter, MAP)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    // Root parent on a single-key document.
    for (filter, expected) in [
        ("(.b | parent) = 5", "5\n"),
        ("(.b | parent) |= . + {\"x\": 2}", "{\"b\":1,\"x\":2}\n"),
    ] {
        let (out, err, code) = run(filter, SINGLE)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }

    // Deep nesting, chained `parent`, and `parent(n)` including negative wraparound.
    let deep_cases: &[(&str, &str)] = &[
        (
            "(.a.b.c.d | parent) = 5",
            "{\"a\":{\"b\":{\"c\":5,\"e\":2},\"f\":3},\"g\":4}\n",
        ),
        (
            "(.a.b.c.d | parent | parent) = 5",
            "{\"a\":{\"b\":5,\"f\":3},\"g\":4}\n",
        ),
        (
            "(.a.b.c.d | parent | parent | parent) = 5",
            "{\"a\":5,\"g\":4}\n",
        ),
        ("(.a.b.c.d | parent | parent | parent | parent) = 5", "5\n"),
        (
            "(.a.b.c.d | parent | parent | parent | parent | parent) = 5",
            DEEP_JSON,
        ),
        (
            "(.a.b.c | parent | .e) = 99",
            "{\"a\":{\"b\":{\"c\":{\"d\":1},\"e\":99},\"f\":3},\"g\":4}\n",
        ),
        (
            "(.a.b.c | parent | .new) = 99",
            "{\"a\":{\"b\":{\"c\":{\"d\":1},\"e\":2,\"new\":99},\"f\":3},\"g\":4}\n",
        ),
        (
            "(.a.b.c | parent(2) | .f) = 99",
            "{\"a\":{\"b\":{\"c\":{\"d\":1},\"e\":2},\"f\":99},\"g\":4}\n",
        ),
        (
            "(.a.b.c.d | parent(0)) = 5",
            "{\"a\":{\"b\":{\"c\":{\"d\":5},\"e\":2},\"f\":3},\"g\":4}\n",
        ),
        (
            "(.a.b.c.d | parent(1)) = 5",
            "{\"a\":{\"b\":{\"c\":5,\"e\":2},\"f\":3},\"g\":4}\n",
        ),
        (
            "(.a.b.c.d | parent(2)) = 5",
            "{\"a\":{\"b\":5,\"f\":3},\"g\":4}\n",
        ),
        ("(.a.b.c.d | parent(3)) = 5", "{\"a\":5,\"g\":4}\n"),
        ("(.a.b.c.d | parent(4)) = 5", "5\n"),
        ("(.a.b.c.d | parent(5)) = 5", DEEP_JSON),
        ("(.a.b.c.d | parent(99)) = 5", DEEP_JSON),
        ("(.a.b.c.d | parent(-1)) = 5", "5\n"),
        ("(.a.b.c.d | parent(-2)) = 5", "{\"a\":5,\"g\":4}\n"),
        (
            "(.a.b.c.d | parent(-3)) = 5",
            "{\"a\":{\"b\":5,\"f\":3},\"g\":4}\n",
        ),
        (
            "(.a.b.c.d | parent(-4)) = 5",
            "{\"a\":{\"b\":{\"c\":5,\"e\":2},\"f\":3},\"g\":4}\n",
        ),
        (
            "(.a.b.c.d | parent(-5)) = 5",
            "{\"a\":{\"b\":{\"c\":{\"d\":5},\"e\":2},\"f\":3},\"g\":4}\n",
        ),
        ("(.a | parent(-1)) = 5", "5\n"),
        ("(.a | parent(-2)) = 5", "{\"a\":5,\"g\":4}\n"),
    ];
    for (filter, expected) in deep_cases {
        let (out, err, code) = run(filter, DEEP)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    // Succinctly extension: empty `parent(select(false))` yields 0 targets.
    let (out, err, code) = run_ext("(.a.b.c.d | parent(select(false))) = 5", DEEP)?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, DEEP_JSON, ""));

    // Succinctly extension: dynamic `parent(.k)` evaluates `.k` against the current node.
    let (out, err, code) = run_ext("(.a.b | parent(.k)) = 5", "a: {b: {k: 1}}\n")?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "{\"a\":5}\n", ""));

    // `//=` requires `--jq-extensions` (#6981).
    let (out, err, code) = run_yq_stdin_with_stderr(
        "(.a.b | parent) //= 5",
        "a: {b: 1}\n",
        &["-o=json", "-I=0", "--jq-extensions"],
    )?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "{\"a\":{\"b\":1}}\n", "")
    );
    Ok(())
}

/// Arrays, slices, `select`, `..`, dynamic indices, scalars/null roots, `sort_keys`, and `--eval-all`.
#[test]
fn assign_through_parent_arrays_slices_select_and_roots_8934() -> Result<()> {
    let arr_cases: &[(&str, &str)] = &[
        ("(.a[0] | parent) = 5", "{\"a\":5,\"c\":{\"b\":1}}\n"),
        ("(.a[] | parent) = 5", "{\"a\":5,\"c\":{\"b\":1}}\n"),
        ("(.a[] | parent) |= length", "{\"a\":1,\"c\":{\"b\":1}}\n"),
        (
            "(.a[] | parent) += [9]",
            "{\"a\":[1,2,3,9,9,9],\"c\":{\"b\":1}}\n",
        ),
        (
            "(.a[0] | parent | .[1]) = 99",
            "{\"a\":[1,99,3],\"c\":{\"b\":1}}\n",
        ),
        ("(.a[-1] | parent) = 5", "{\"a\":5,\"c\":{\"b\":1}}\n"),
        ("(.a[5] | parent) = 5", "{\"a\":5,\"c\":{\"b\":1}}\n"),
        ("(.a[5] | parent) |= 5", "{\"a\":5,\"c\":{\"b\":1}}\n"),
        (
            "(.a[1:][0] | parent) = 5",
            "{\"a\":[1,2,3],\"c\":{\"b\":1}}\n",
        ),
        ("(.a[1:] | parent) = 5", "5\n"),
    ];
    for (filter, expected) in arr_cases {
        let (out, err, code) = run(filter, ARR)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    for (filter, expected) in [
        ("(.a[0][0] | parent) = 5", "{\"a\":[5,[3,4]],\"c\":9}\n"),
        ("(.a[][0] | parent) = 5", "{\"a\":[5,5],\"c\":9}\n"),
    ] {
        let (out, err, code) = run(filter, NEST_ARR)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }

    let misc_cases: &[(&str, &str, &str)] = &[
        // Slices at root, nested, chained, and scalar/string/null/map slices.
        ("[1, 2, 3]\n", "(.[1:] | parent) = 5", "[1,2,3]\n"),
        ("[1, 2, 3]\n", "(.[1:][0] | parent) = 5", "[1,2,3]\n"),
        (
            "a: {b: [1, 2, 3]}\n",
            "(.a.b[1:] | parent) = 5",
            "{\"a\":5}\n",
        ),
        (
            "a: {b: [1, 2, 3]}\n",
            "(.a.b[1:][0:] | parent) = 5",
            "{\"a\":5}\n",
        ),
        (
            "a: {b: [1, 2, 3]}\n",
            "(.a.b[1:][0] | parent) = 5",
            "{\"a\":{\"b\":[1,2,3]}}\n",
        ),
        (
            "a: {b: [1, 2, 3]}\n",
            "(.a.b[1:][0] | parent | parent) = 5",
            "{\"a\":5}\n",
        ),
        (
            "a: {b: [1, 2, 3]}\n",
            "(.a.b[1:] | parent(0)) = 5",
            "{\"a\":{\"b\":[1,2,3]}}\n",
        ),
        ("a: {b: [1, 2, 3]}\n", "(.a.b[1:] | parent(2)) = 5", "5\n"),
        ("a: {b: [1, 2, 3]}\n", "(.a.b[1:] | parent(-1)) = 5", "5\n"),
        ("a: {b: 5}\n", "(.a.b[1:] | parent) = 9", "{\"a\":9}\n"),
        (
            "a: {b: \"hello\"}\n",
            "(.a.b[1:] | parent) = 9",
            "{\"a\":9}\n",
        ),
        ("a: {b: null}\n", "(.a.b[1:] | parent) = 9", "{\"a\":9}\n"),
        // Dynamic index on parent and scalar dynamic-index no-op before parent.
        (
            "c: {b: 1}\nk: x\n",
            "(.c.b | parent)[.k] = 5",
            "{\"c\":{\"b\":1,\"x\":5},\"k\":\"x\"}\n",
        ),
        (
            "c: {b: 1, k: x}\n",
            "(.c.b | parent | .[.k]) = 5",
            "{\"c\":{\"b\":1,\"k\":\"x\",\"x\":5}}\n",
        ),
        (
            "a: {b: 1}\nk: x\n",
            "(.a.b[.k] | parent) = 5",
            "{\"a\":{\"b\":1},\"k\":\"x\"}\n",
        ),
        (
            "a: {b: 1}\nk: x\n",
            "(.a.b[.k] | parent) |= 5",
            "{\"a\":{\"b\":1},\"k\":\"x\"}\n",
        ),
        // `select`, `..`, `key` select, `style` select, iterate after parent, `sort_keys`.
        (
            "a: {b: 1}\nc: {b: 2}\n",
            "(.[] | select(.b == 2) | .b | parent) = 5",
            "{\"a\":{\"b\":1},\"c\":5}\n",
        ),
        (
            "a: {b: 1, tag: \"no\"}\nc: {b: 2, tag: \"yes\"}\n",
            "(.. | select(. == \"yes\") | parent) = 5",
            "{\"a\":{\"b\":1,\"tag\":\"no\"},\"c\":5}\n",
        ),
        (
            "a: {b: 1, tag: \"no\"}\nc: {b: 2, tag: \"yes\"}\n",
            "(.. | select(. == \"yes\") | parent | .b) = 99",
            "{\"a\":{\"b\":1,\"tag\":\"no\"},\"c\":{\"b\":99,\"tag\":\"yes\"}}\n",
        ),
        (
            "a: {b: 1, c: 2}\n",
            "(.a[] | select(key == \"b\") | parent) = 5",
            "{\"a\":5}\n",
        ),
        (
            "a: {b: 1}\nc: {b: 2}\n",
            "(.[] | .b | parent | select(key == \"a\")) = 5",
            "{\"a\":5,\"c\":{\"b\":2}}\n",
        ),
        (
            "a: {b: 1}\nc: {d: 2}\n",
            "(.. | select(key == \"b\") | parent) = 5",
            "{\"a\":5,\"c\":{\"d\":2}}\n",
        ),
        (
            "a: {b: \"hi\"}\nc: {b: hi}\n",
            "(.[] | .b | select(style == \"double\") | parent) = 5",
            "{\"a\":5,\"c\":{\"b\":\"hi\"}}\n",
        ),
        (
            "a: {b: \"hi\"}\nc: {b: hi}\n",
            "(.[] | .b | select(style == \"double\") | parent | key) = \"renamed\"",
            "{\"renamed\":{\"b\":\"hi\"},\"c\":{\"b\":\"hi\"}}\n",
        ),
        (
            "a: 1\nc: {b: 1, d: 2}\n",
            "(.c.b | parent | .[]) = 5",
            "{\"a\":1,\"c\":{\"b\":5,\"d\":5}}\n",
        ),
        (
            "a: 1\nc: {b: 2, d: {e: 3}}\n",
            "(.c.b | parent | .. | select(tag == \"!!int\")) = 5",
            "{\"a\":1,\"c\":{\"b\":5,\"d\":{\"e\":5}}}\n",
        ),
        (
            "c: {z: 1, b: 2, a: 3}\n",
            "sort_keys(.c.b | parent)",
            "{\"c\":{\"a\":3,\"b\":2,\"z\":1}}\n",
        ),
        // Numeric key on map, string-int key on array, empty containers, scalar/null roots.
        ("a: {\"1\": 2}\n", "(.a[1] | parent) = 5", "{\"a\":5}\n"),
        ("a: [10, 20]\n", "(.a[\"0\"] | parent) = 5", "{\"a\":5}\n"),
        (
            "a: []\nb: 1\n",
            "(.a[] | parent) = 5",
            "{\"a\":[],\"b\":1}\n",
        ),
        (
            "a: {}\nb: 1\n",
            "(.a[] | parent) = 5",
            "{\"a\":{},\"b\":1}\n",
        ),
        ("a: []\n", "(.a[0] | parent) = 5", "{\"a\":5}\n"),
        (
            "a: []\n",
            "(.a[] | parent) = error(\"boom\")",
            "{\"a\":[]}\n",
        ),
        ("5\n", "(. | parent) = 9", "5\n"),
        ("5\n", "(.a | parent) = 9", "5\n"),
        ("5\n", "(.[0] | parent) = 9", "5\n"),
        ("null\n", "(.a | parent) = 5", "5\n"),
        ("null\n", "(.a.b | parent) = 5", "{\"a\":5}\n"),
    ];
    for (doc, filter, expected) in misc_cases {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter} on {doc:?}"
        );
    }

    // Multi-document `--eval-all`.
    let (out, err, code) = run_yq_stdin_with_stderr(
        "(.c.b | parent) = 5",
        "a: 1\nc: {b: 1}\n---\na: 2\nc: {b: 2}\n",
        &["ea", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "{\"a\":1,\"c\":5}\n{\"a\":2,\"c\":5}\n", "")
    );
    Ok(())
}

/// Aliases, merge keys, and ADR-0018 rule 4(a) YAML round-trip soundness.
#[test]
fn assign_through_parent_aliases_and_merges_8934() -> Result<()> {
    let cases: &[(&str, &str, &str)] = &[
        (
            "a: &x {b: 1}\nc: *x\nd: {b: 2}\n",
            "(.c.b | parent) = 5",
            "{\"a\":5,\"c\":5,\"d\":{\"b\":2}}\n",
        ),
        (
            "a: &x {b: 1}\nc: *x\nd: {b: 2}\n",
            "(.a.b | parent) = 5",
            "{\"a\":5,\"c\":5,\"d\":{\"b\":2}}\n",
        ),
        (
            "a: &x {b: 1}\nc: *x\nd: {b: 2}\n",
            "(.c | parent) = 5",
            "5\n",
        ),
        (
            "a: &x {b: 1}\nc: *x\n",
            "(.c.b | parent | .k) = 9",
            "{\"a\":{\"b\":1,\"k\":9},\"c\":{\"b\":1,\"k\":9}}\n",
        ),
        (
            "a: &x [1, 2]\nc: *x\n",
            "(.c[0] | parent) = 5",
            "{\"a\":5,\"c\":5}\n",
        ),
        ("a: &x [1, 2]\nc: *x\n", "(.c | parent) = 5", "5\n"),
        (
            "a: {p: &x {b: 1}}\nc: *x\n",
            "(.c.b | parent) = 5",
            "{\"a\":{\"p\":5},\"c\":5}\n",
        ),
        (
            "a: {p: &x {b: 1}}\nc: *x\n",
            "(.c.b | parent | parent) = 5",
            "{\"a\":5,\"c\":{\"b\":1}}\n",
        ),
        (
            "a: &x {b: 1}\nc: {<<: *x, d: 2}\n",
            "(.c.b | parent | .k) = 9",
            "{\"a\":{\"b\":1,\"k\":9},\"c\":{\"b\":1,\"k\":9,\"d\":2}}\n",
        ),
        (
            "a: &x {b: 1}\nc: {<<: *x, d: 2}\n",
            "(.c.d | parent | .k) = 9",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1,\"d\":2,\"k\":9}}\n",
        ),
        (
            "a: &x {b: 1}\nc: *x\n",
            "(.c.b | parent | key) = \"z\"",
            "{\"z\":{\"b\":1},\"c\":{\"b\":1}}\n",
        ),
        ("a: &x [1, 2, 3]\nc: *x\n", "(.c[1:] | parent) = 5", "5\n"),
        (
            "a: {p: &x [1, 2, 3]}\nc: *x\n",
            "(.c[1:] | parent) = 5",
            "5\n",
        ),
    ];
    for (doc, filter, expected) in cases {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "JSON {filter} on {doc:?}"
        );
        // YAML output must always round-trip back to the identical JSON (ADR-0018 rule 4(a)).
        let (yaml_out, yaml_err, yaml_code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((yaml_code, yaml_err.as_str()), (0, ""), "YAML {filter}");
        let (rt, rt_err, rt_code) = run(".", &yaml_out)?;
        assert_eq!(
            (rt_code, rt.as_str(), rt_err.as_str()),
            (0, *expected, ""),
            "YAML round-trip {filter}: {yaml_out:?}"
        );
    }

    // Specific YAML anchor preservation for `(.c.b | parent) = 5`.
    let (yaml_out, yaml_err, yaml_code) =
        run_yq_stdin_with_stderr("(.c.b | parent) = 5", "a: &x {b: 1}\nc: *x\n", &[])?;
    assert_eq!(
        (yaml_code, yaml_out.as_str(), yaml_err.as_str()),
        (0, "a: &x 5\nc: *x\n", "")
    );
    // ADR-0018 rule 4(a): replacing `.a` above `&x` must not emit a dangling `*x`.
    let (yaml_out, yaml_err, yaml_code) = run_yq_stdin_with_stderr(
        "(.c.b | parent | parent) = 5",
        "a: {p: &x {b: 1}}\nc: *x\n",
        &[],
    )?;
    assert_eq!((yaml_code, yaml_err.as_str()), (0, ""));
    assert!(
        !yaml_out.contains("*x"),
        "ADR-0018 rule 4(a): dangling *x in {yaml_out:?}"
    );
    Ok(())
}

/// Errors propagate cleanly, YAML comments/flow style are preserved, and jq mode is untouched.
#[test]
fn assign_through_parent_errors_yaml_presentation_and_jq_unchanged_8934() -> Result<()> {
    // Error propagation.
    let error_cases: &[(&str, &str)] = &[
        (MAP, "(.c.b | parent) = error(\"boom\")"),
        (MAP, "(.c.b | parent) |= error(\"boom\")"),
        (MAP, "(.c.b | parent(\"x\")) = 5"),
        (MAP, "(.c.b | parent(null)) = 5"),
        (MAP, "(.c.b | parent(true)) = 5"),
        (MAP, "parent(\"x\") = 5"),
        (MAP, "(.c.b | parent) |= . + 1"),
        (MAP, "(.c.b | parent) += 1"),
        (ARR, "(.a[-5] | parent) = 5"),
        ("a: []\n", "(.a[-1] | parent) = 5"),
    ];
    for (doc, filter) in error_cases {
        let (out, err, code) = run_ext(filter, doc)?;
        assert_eq!(code, 1, "{filter}");
        assert_eq!(out, "", "{filter}");
        assert_ne!(err, "", "{filter}");
    }

    // YAML comment and flow-style preservation.
    let yaml_doc = "# head\na: {b: 1} # a-comment\nc: # c-comment\n  b: 1 # b-comment\n";
    let yaml_cases: &[(&str, &str, &str)] = &[
        (
            yaml_doc,
            "(.c.b | parent) = 5",
            "# head\na: {b: 1} # a-comment\nc: 5 # c-comment\n",
        ),
        (
            yaml_doc,
            "(.c.b | parent) |= 5",
            "# head\na: {b: 1} # a-comment\nc: 5 # c-comment\n",
        ),
        (
            yaml_doc,
            "((.c.b | parent), .a.b) = 5",
            "# head\na: {b: 5} # a-comment\nc: 5 # c-comment\n",
        ),
        (
            yaml_doc,
            "(.c.b | parent | .x) = 9",
            "# head\na: {b: 1} # a-comment\nc: # c-comment\n  b: 1 # b-comment\n  x: 9\n",
        ),
        ("b: 1 # b\n", "(.b | parent) = 5", "5\n"),
        (yaml_doc, "(. | parent) = 5", yaml_doc),
        (
            yaml_doc,
            "(.c.b | parent | key) = \"z\"",
            "# head\na: {b: 1} # a-comment\nz: # c-comment\n  b: 1 # b-comment\n",
        ),
    ];
    for (doc, filter, expected) in yaml_cases {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "YAML {filter}"
        );
    }

    // jq mode is strictly unaffected: `parent` in a path expression keeps its compile-time refusal.
    for filter in [
        "(.c.b | parent) = 5",
        "(.c.b | parent) |= 5",
        "parent = 5",
        "(.c.b | parent(1)) = 5",
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, MAP_JSON, &["-c"])?;
        assert_eq!(code, 3, "{filter}: {err}");
        assert_eq!(out, "", "{filter}");
        assert!(err.contains("parent is not supported"), "{filter}: {err}");
    }
    Ok(())
}

/// Regression tests for review findings on #8934: cursor metadata `answers_root`, `--eval-all`
/// `may_yield_its_input`, variable-rooted and built-collection `parent` under `//` and `error()`,
/// alias slice after `parent`, vivified null/missing parent truthiness under `//`, `parent |
/// select(false)` RHS skipping, and non-numeric `parent("x")` after missing `.[]`.
#[test]
fn assign_through_parent_review_regressions_8934() -> Result<()> {
    let cases: &[(&str, &str, &str)] = &[
        // Cursor metadata `answers_root`: only marks root when `parent` is not followed by a
        // downward step, not inside `select(...)`, and not mixed with a missing comma sibling.
        (
            "a: \"hi\"\nb: 2\n",
            "(.a | select(style == \"double\") | parent | .missing) = 5",
            "{\"a\":\"hi\",\"b\":2,\"missing\":5}\n",
        ),
        (
            "a: {x: \"hi\"}\nb: 2\n",
            "(.a | select((.x | style == \"double\") and (parent | .b == 2)) | .missing) = 5",
            "{\"a\":{\"x\":\"hi\",\"missing\":5},\"b\":2}\n",
        ),
        (
            "a: {x: \"hi\"}\nb: 2\n",
            "((.a.x | select(style == \"double\") | parent), .missing) = 5",
            "{\"a\":5,\"b\":2,\"missing\":5}\n",
        ),
        (
            "a: \"hi\"\nb: 2\n",
            "(.a | select(style == \"double\") | parent) = 5",
            "5\n",
        ),
        (
            "a: \"hi\"\nb: 2\n",
            "(.a | (. | select(style == \"double\"))) = 5",
            "{\"a\":5,\"b\":2}\n",
        ),
        // Built-collection `parent` under `//`: detached truthy targets suppress fallback to
        // `.c.b` while past-root targets fall through.
        (MAP, "(([1, 2] | .[0] | parent) // .c.b) = 5", MAP_JSON),
        (
            MAP,
            "(([1, 2] | .[0] | parent(2)) // .c.b) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        // Vivified missing descendants below `parent` / `parent(n)` are visible to downstream
        // `select(...)`, and filtered-out targets still vivify the missing steps yq walked.
        (
            "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n",
            "(.c.missing | parent | select(length == 2)) = 5",
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}],\"missing\":null}}\n",
        ),
        (
            "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n",
            "(.c.missing | parent | select(length == 3)) = 5",
            "{\"a\":1,\"c\":5}\n",
        ),
        (
            "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n",
            "(.c.missing | parent | select(has(\"missing\"))) = 5",
            "{\"a\":1,\"c\":5}\n",
        ),
        (
            "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n",
            "(.missing[2] | parent | select(length == 0)) = 5",
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"missing\":[null,null,null]}\n",
        ),
        (
            "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n",
            "(.missing[2] | parent | select(length == 3)) = 5",
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]},\"missing\":5}\n",
        ),
        (
            "{}\n",
            "(.missing.sub | parent | select(length == 0)) = 5",
            "{\"missing\":{\"sub\":null}}\n",
        ),
        (
            "{}\n",
            "(.missing.sub | parent | select(length == 1)) = 5",
            "{\"missing\":5}\n",
        ),
        (
            "{}\n",
            "(.missing.sub | parent(2) | select(length == 1)) = 5",
            "5\n",
        ),
        (
            "{}\n",
            "(.missing.sub | parent(2) | select(length == 0)) = 5",
            "{\"missing\":{\"sub\":null}}\n",
        ),
        (
            "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n",
            "(.c.missing | parent | select(length == 3)) |= 5",
            "{\"a\":1,\"c\":5}\n",
        ),
        (
            "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n",
            "(.c.missing | parent | select(length == 2)) |= 5",
            "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}],\"missing\":null}}\n",
        ),
        (
            "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n",
            "(.c.b | parent | select(length == 2)) = 5",
            "{\"a\":1,\"c\":5}\n",
        ),
        // Alias slice after `parent` uses the absolute path frame.
        (
            "a: {p: &x [1, 2, 3]}\nc: *x\n",
            "(.c | parent | .c[1:]) = 5",
            "{\"a\":{\"p\":[1,2,3]},\"c\":[1,2,3]}\n",
        ),
        (
            "a: {p: &x [1, 2, 3]}\nc: *x\n",
            "(.c[0] | parent | .[1:]) = [9]",
            "{\"a\":{\"p\":[1,2,3]},\"c\":[1,2,3]}\n",
        ),
        // Vivified null/missing parent container is truthy under `//`.
        (
            "a: null\nc: {b: 1}\n",
            "((.a.b | parent) // .c.b) = 5",
            "{\"a\":5,\"c\":{\"b\":1}}\n",
        ),
        (
            "c: {b: 1}\n",
            "((.a.b | parent) // .c.b) = 5",
            "{\"c\":{\"b\":1},\"a\":5}\n",
        ),
        (
            "a: null\nc: {b: 1}\n",
            "((.a[0] | parent) // .c.b) = 5",
            "{\"a\":5,\"c\":{\"b\":1}}\n",
        ),
        (
            "c: {b: 1}\n",
            "((.a[0] | parent) // .c.b) = 5",
            "{\"c\":{\"b\":1},\"a\":5}\n",
        ),
        // `parent | select(false)` skips RHS evaluation (and preserves any vivified missing prefix).
        (
            MAP,
            "(.a | parent | select(false)) = error(\"boom\")",
            MAP_JSON,
        ),
        (MAP, "(parent | select(false)) = error(\"boom\")", MAP_JSON),
        (
            MAP,
            "(.c.b | parent | select(false)) = error(\"boom\")",
            MAP_JSON,
        ),
        (
            MAP,
            "(.missing.deep | parent | select(false)) = error(\"boom\")",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":{\"deep\":null}}\n",
        ),
        (
            MAP,
            "(.a.b.x | parent | select(false)) = error(\"boom\")",
            MAP_JSON,
        ),
    ];
    for (doc, filter, expected) in cases {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter} on {doc:?}"
        );
    }

    // Nested non-climbing pipe over a missing metadata-selected node keeps `#8621`'s refusal
    // rather than falsely treating the inner pipe as answering the document root.
    let (out, err, code) = run(
        "(.missing | (. | select(style == \"\"))) = 5",
        "a: \"hi\"\nb: 2\n",
    )?;
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("missing node"), "{err}");

    // `--eval-all` `del(... | parent)` stays on the multi-doc route instead of rerouting to the
    // per-document cursor pass (which would delete both documents on `style == "double"`).
    // Safe-direction guard (#8054/#8103): `ea` owned route keeps both docs rather than deleting
    // both documents.
    let (out, err, code) = run_yq_stdin_with_stderr(
        "del(.[] | select(style == \"double\") | parent)",
        "a: \"hi\"\n---\nb: \"lo\"\n",
        &["ea", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "{\"a\":\"hi\"}\n{\"b\":\"lo\"}\n", "")
    );

    // Variable-rooted `parent`/`parent(n)` keeps a loud refusal rather than silently writing
    // wrong targets under `//`, built-collection `parent` propagates RHS/update errors, negative
    // index on a missing array errors, and non-numeric `parent("x")` after missing `.[]` errors.
    let nested_doc = "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n";
    for (doc, filter) in [
        (nested_doc, "((.c as $v | ($v.b | parent(2))) // .a) = 9"),
        (nested_doc, "((.c as $v | ($v.missing | parent)) // .a) = 9"),
        (nested_doc, "((.c as $v | ($v | parent)) // .a) = 9"),
        (nested_doc, "(.missing[-1] | parent | select(false)) = 5"),
        (MAP, "(.a as $y | ($y.b | parent)) = 5"),
        (MAP, "(.a as $y | ($y.b | parent)) |= 5"),
        (MAP, "(. as $y | ($y.a | parent)) = 5"),
        (MAP, "(.a as $y | ($y.b | parent)) = error(\"boom\")"),
        (MAP, "(.a as $y | ($y.b | parent)) |= error(\"boom\")"),
        (MAP, "([1, 2] | .[0] | parent) = error(\"boom\")"),
        (MAP, "([1, 2] | .[0] | parent) |= error(\"boom\")"),
        (MAP, "(.missing[] | parent(\"x\")) = 5"),
    ] {
        let (out, err, code) = run_ext(filter, doc)?;
        assert_eq!(code, 1, "{filter}");
        assert_eq!(out, "", "{filter}");
        assert_ne!(err, "", "{filter}");
    }
    Ok(())
}
