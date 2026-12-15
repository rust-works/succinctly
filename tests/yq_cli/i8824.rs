//! #8824 (#8728 follow-up): yq `del()` pads arrays and vivifies `null` nodes inside read-only
//! subexpressions (`select(...)`, `as` RHS, `[...]`, `{...}`, dynamic index keys, dynamic slice
//! bounds), and preserves parent links across detached children of `CreateReplacement` containers
//! (`[1]`, `.[s:e]`, etc.) for `parent` and `parent(n)`.
//!
//! All yq expected outputs are captured live from pinned `yq` v4.53.3; all jq expected outputs
//! are captured live from `/usr/bin/jq` 1.7.1.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

fn assert_yq_json(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (want, 0),
            "{filter} over {input:?} (stderr={err:?})"
        );
    }
    Ok(())
}

fn assert_yq_err(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, needle) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), code),
            ("", 1),
            "{filter} over {input:?} expected error containing {needle:?}, stderr={err:?}"
        );
        assert!(
            err.contains(needle),
            "{filter} over {input:?}: expected stderr to contain {needle:?}, got {err:?}"
        );
    }
    Ok(())
}

/// Exact reproducer rows from issue #8824.
#[test]
fn issue_8824_repro_rows() -> Result<()> {
    let one = r#"{"a":[1]}"#;
    let ab = r#"{"a":[1],"b":2}"#;
    assert_yq_json(&[
        // Family 1: padding inside read-only subexpressions
        (
            one,
            "del(.a | select(.[3] == 1))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (ab, "del(.a[3] as $x | .b)", r#"{"a":[1,null,null,null]}"#),
        (
            ab,
            "del(.a | [.[3]] | select(false))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            ab,
            r#"del(.a | {"k": .[3]})"#,
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        // Family 2: `parent` of a detached child of a CreateReplacement container
        (ab, "del(.a | [1] | .[0] | parent)", r#"{"b":2}"#),
        (ab, "del(.a[0:1][0] | parent)", r#"{"b":2}"#),
    ])
}

/// Padding, vivification, short-circuiting, mutation visibility, and absent-key semantics inside
/// `select(...)` conditions during `del()`.
#[test]
fn readonly_subexpr_padding_select_and_boolean_8824() -> Result<()> {
    let one = r#"{"a":[1]}"#;
    let ab = r#"{"a":[1],"b":2}"#;
    assert_yq_json(&[
        // `select` condition padding and deletion
        (one, "del(.a | select(.[3] == null))", "{}"),
        (one, "del(.a | select(.[3]))", r#"{"a":[1,null,null,null]}"#),
        (one, "del(.a | select(.[3] | not))", "{}"),
        (ab, "del(.a | select(.[3] == 1 | not))", r#"{"b":2}"#),
        (
            ab,
            "del(.a | select(.[3] | . == 1))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (ab, "del(.a | select(.[3] | . == null))", r#"{"b":2}"#),
        // Short-circuit `and` / `or`
        (one, "del(.a | select(.[3] == null and .[5] == null))", "{}"),
        (
            one,
            "del(.a | select(.[3] == 1 and .[5] == null))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (one, "del(.a | select(.[3] == null or .[5] == null))", "{}"),
        (
            one,
            "del(.a | select(.[3] == 1 or .[5] == 1))",
            r#"{"a":[1,null,null,null,null,null]}"#,
        ),
        (
            r#"{"a":[1],"b":[2]}"#,
            "del(. | select(.a[3] == 1 and .b[2] == null) | .b)",
            r#"{"a":[1,null,null,null],"b":[2]}"#,
        ),
        (
            r#"{"a":[1],"b":[2]}"#,
            "del(. | select(.a[3] == 1 or .b[2] == null) | .b)",
            r#"{"a":[1,null,null,null]}"#,
        ),
        // Mutation visibility inside and after `select`
        (one, "del(.a | select(.[3] == null and length == 4))", "{}"),
        (
            one,
            "del(.a | select(.[3] == null and length == 1))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            ab,
            "del(.a | select(.[3] == 1 or length == 4))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select(.[3] == 1 or length == 1))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            ab,
            "del(.a | select(.[3] == null) | select(length == 4))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select(.[3] == null) | select(length == 1))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        // Nested `select`, chained padding, arithmetic, `//`, comma, string index
        (
            ab,
            "del(.a | select(select(.[3] == 1)))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            r#"{"a":[[1]]}"#,
            "del(.a | select(.[0][3] == 1))",
            r#"{"a":[[1,null,null,null]]}"#,
        ),
        (
            r#"{"a":[[1]]}"#,
            "del(.a | select(.[2][3] == 1))",
            r#"{"a":[[1],null,[null,null,null,null]]}"#,
        ),
        (
            r#"{"a":[[1]]}"#,
            "del(.a | select(.[2].x == 1))",
            r#"{"a":[[1],null,null]}"#,
        ),
        (
            r#"{"a":[[1]]}"#,
            r#"del(.a | select(.[2]["x"] == 1))"#,
            r#"{"a":[[1],null,{}]}"#,
        ),
        (
            ab,
            "del(.a | select(.[3] + 1 == 2))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            ab,
            "del(.a | select(.[3] // false))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (ab, "del(.a | select(true // .[3]))", r#"{"b":2}"#),
        (
            ab,
            "del(.a | select((.[2], .[4]) == 9))",
            r#"{"a":[1,null,null,null,null],"b":2}"#,
        ),
        (
            one,
            r#"del(.a | select(.["3"] == 1))"#,
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            ab,
            "del(.a | select(.[3] == 1) // .[0])",
            r#"{"a":[null,null,null],"b":2}"#,
        ),
        // `null` vivification rules: `.[N]`, `.[]`, `["x"]` vivify; `.x` does not
        (
            r#"{"a":null}"#,
            "del(.a | select(.[3] == 1))",
            r#"{"a":[null,null,null,null]}"#,
        ),
        (
            r#"{"a":null}"#,
            "del(.a | select(.x == 1))",
            r#"{"a":null}"#,
        ),
        (
            r#"{"a":null}"#,
            r#"del(.a | select(.["x"] == 1))"#,
            r#"{"a":{}}"#,
        ),
        (r#"{"a":null}"#, "del(.a | select(.[] == 1))", r#"{"a":[]}"#),
        // #6130 absent-key emptiness in `select`
        (
            r#"{"a":{}}"#,
            "del(.a | select(.missing | .[3] == 1))",
            r#"{"a":{}}"#,
        ),
        (r#"{"a":{}}"#, "del(.a | select(.missing == null))", "{}"),
        (
            r#"{"a":{}}"#,
            "del(.a | select(.missing | not))",
            r#"{"a":{}}"#,
        ),
        (r#"{"a":{}}"#, "del(.a | select(.missing | 1 == 1))", "{}"),
        (
            r#"{"a":{}}"#,
            "del(.a | select(.missing | . == null))",
            r#"{"a":{}}"#,
        ),
        (
            r#"{"a":[1],"b":{}}"#,
            "del(. | select(.b.missing == .a[3]) | .b)",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            r#"{"a":[1],"b":{}}"#,
            "del(. | select(.b.missing and .a[3] == 1))",
            r#"{"a":[1],"b":{}}"#,
        ),
        (
            r#"{"a":[1],"b":{}}"#,
            "del(. | select(.b.missing or .a[3] == 1))",
            r#"{"a":[1,null,null,null],"b":{}}"#,
        ),
        // Non-live replacement containers must NOT pad the underlying document
        (ab, "del(.a[0:1] | select(.[3] == 1))", ab),
        (ab, "del(.a | [1] | select(.[3] == 1))", ab),
    ])?;

    assert_yq_err(&[
        (
            one,
            "del(.a | select(.[-5] == 1))",
            "index [-5] out of range",
        ),
        (
            one,
            "del(.a | select(.[-5]? == 1))",
            "index [-5] out of range",
        ),
    ])
}

/// Padding and vivification inside `as` RHS, `[...]` and `{...}` constructors, dynamic index
/// keys, and dynamic slice bounds during `del()`.
#[test]
fn readonly_subexpr_padding_as_array_object_keys_bounds_8824() -> Result<()> {
    let one = r#"{"a":[1]}"#;
    let ab = r#"{"a":[1],"b":2}"#;
    assert_yq_json(&[
        // `as $x` RHS
        (
            ab,
            "del(.a[3] as $x | .a[0])",
            r#"{"a":[null,null,null],"b":2}"#,
        ),
        (
            r#"{"a":null,"b":2}"#,
            "del(.a[3] as $x | .b)",
            r#"{"a":[null,null,null,null]}"#,
        ),
        (
            r#"{"a":null,"b":2}"#,
            "del(.a.x as $x | .b)",
            r#"{"a":null}"#,
        ),
        (
            r#"{"a":null,"b":2}"#,
            r#"del(.a | .["x"] as $x | select(false))"#,
            r#"{"a":{},"b":2}"#,
        ),
        (r#"{"a":null,"b":2}"#, "del(.a[] as $x | .b)", r#"{"a":[]}"#),
        (
            ab,
            "del((.a[2], .a[4]) as $x | .b)",
            r#"{"a":[1,null,null,null,null]}"#,
        ),
        (ab, "del((.a[2] | .x) as $x | .b)", r#"{"a":[1,null,null]}"#),
        (ab, "del((.missing | .a[3]) as $x | .b)", r#"{"a":[1]}"#),
        (one, "del(.a | .[3] as $x | select(length == 4))", "{}"),
        (
            one,
            "del(.a | (.[3], length) as $x | select($x == 4))",
            "{}",
        ),
        (
            ab,
            "del(.a | (.[3] | parent) as $x | select(false))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            r#"{"a":{}}"#,
            "del(.a | .missing as $x | select($x == null))",
            "{}",
        ),
        // `[...]` array construction
        (ab, "del(.a | [.[3]])", r#"{"b":2}"#),
        (ab, "del([.a[3]])", r#"{"a":[1,null,null,null],"b":2}"#),
        (
            ab,
            "del([.a[3]] | select(false))",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            r#"{"a":null,"b":2}"#,
            "del([.a[3]])",
            r#"{"a":[null,null,null,null],"b":2}"#,
        ),
        (r#"{"a":null,"b":2}"#, "del([.a.x])", r#"{"a":null,"b":2}"#),
        (r#"{"a":null,"b":2}"#, "del([.a[]])", r#"{"a":[],"b":2}"#),
        (one, "del(.a | [.[3], length] | select(.[1] == 4))", "{}"),
        (
            one,
            "del(.a | [.[3], length] | select(.[1] == 1))",
            r#"{"a":[1,null,null,null]}"#,
        ),
        (ab, "del(.a | [.[3] + 1] | select(.[0] == 1))", r#"{"b":2}"#),
        (
            ab,
            "del(.a | [.[3] // 9] | select(.[0] == 9))",
            r#"{"b":2}"#,
        ),
        (
            r#"{"a":{}}"#,
            "del(.a | [.missing] | select(length == 0))",
            "{}",
        ),
        (
            r#"{"a":{"x":1}}"#,
            r#"del(.a | [(.missing | "hi")] | select(.[0] == "hi"))"#,
            "{}",
        ),
        // `{...}` object construction
        (
            ab,
            r#"del({"k": .a[3]})"#,
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            ab,
            "del({(.a[3] | tostring): 1})",
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            ab,
            r#"del({"k": .a[3], "m": .a[5]})"#,
            r#"{"a":[1,null,null,null,null,null],"b":2}"#,
        ),
        (
            r#"{"a":null,"b":2}"#,
            r#"del({"k": .a[3]})"#,
            r#"{"a":[null,null,null,null],"b":2}"#,
        ),
        (
            r#"{"a":null,"b":2}"#,
            r#"del({"k": .a.x})"#,
            r#"{"a":null,"b":2}"#,
        ),
        (
            r#"{"a":null,"b":2}"#,
            r#"del(.a | {"k": .["x"]})"#,
            r#"{"a":{},"b":2}"#,
        ),
        (
            r#"{"a":null,"b":2}"#,
            r#"del({"k": .a[]})"#,
            r#"{"a":[],"b":2}"#,
        ),
        (
            ab,
            r#"del(.b, (. | {"k": .a[3], "m": .missing}))"#,
            r#"{"a":[1,null,null,null]}"#,
        ),
        (
            ab,
            r#"del(.b, (. | {"k": .missing, "m": .a[3]}))"#,
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        (
            ab,
            r#"del(.b, (.a | {"k": .[3]}))"#,
            r#"{"a":[1,null,null,null],"b":2}"#,
        ),
        // Dynamic index keys and dynamic slice bounds
        (
            r#"{"a":[1],"b":[10,20]}"#,
            "del(.b[(.a[3] // 0)])",
            r#"{"a":[1,null,null,null],"b":[20]}"#,
        ),
        (
            r#"{"a":[10,20]}"#,
            "del(.a[(.[3] // 0):1] | select(false))",
            r#"{"a":[10,20,null,null]}"#,
        ),
        (
            r#"{"a":[10,20]}"#,
            "del(.a[0:(.[3] // 1)] | select(false))",
            r#"{"a":[10,20,null,null]}"#,
        ),
    ])
}

/// `parent` and `parent(n)` on detached children of `CreateReplacement` containers (`[1]`,
/// `.[s:e]`, `tostring`, etc.) and `Parentless` containers (`{...}`, root `[1]`).
#[test]
fn detached_replacement_parent_and_parent_n_8824() -> Result<()> {
    let ab = r#"{"a":[1],"b":2}"#;
    let ab2 = r#"{"a":[10,20],"b":2}"#;
    let nested = r#"{"a":{"x":[1]},"b":2}"#;
    assert_yq_json(&[
        // Iterate and computed indexing
        (ab, "del(.a | [1] | .[] | parent)", r#"{"b":2}"#),
        (ab, "del(.a[0:1][] | parent)", r#"{"b":2}"#),
        (ab, r#"del(.a | [1] | .["0"] | parent)"#, r#"{"b":2}"#),
        (ab, "del(.a | [1] | .[0 + 0] | parent)", r#"{"b":2}"#),
        // Multi-level detached containers
        (ab, "del(.a | [[1]] | .[0][0] | parent)", ab),
        (
            ab,
            "del(.a | [[1]] | .[0][0] | parent | parent)",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | [[1,2]] | .[][] | parent | parent)",
            r#"{"b":2}"#,
        ),
        (ab, r#"del(.a | [{"x": 1}] | .[0].x | parent)"#, ab),
        (
            ab,
            r#"del(.a | [{"x": 1}] | .[0].x | parent | parent)"#,
            r#"{"b":2}"#,
        ),
        (
            ab,
            r#"del(.a | [{"x": 1}] | .[0]["x"] | parent | parent)"#,
            r#"{"b":2}"#,
        ),
        (
            ab,
            r#"del(.a | [{"0": 9}] | .[0][0] | parent | parent)"#,
            r#"{"b":2}"#,
        ),
        (
            ab,
            r#"del(.a | [{"k": 1}] | .[] | .k | parent | parent)"#,
            r#"{"b":2}"#,
        ),
        // Crossing from replacement up into real ancestors and document root
        (
            nested,
            "del(.a.x | [1] | .[0] | parent)",
            r#"{"a":{},"b":2}"#,
        ),
        (
            nested,
            "del(.a.x | [1] | .[0] | parent | parent)",
            r#"{"b":2}"#,
        ),
        (ab, "del(.a | [1] | .[0] | parent | parent)", ""),
        (ab, "del(.a | [1] | .[0] | parent | parent | parent)", ab),
        // `CreateReplacement` on a detached child keeps its parent
        (ab, "del(.a | [1] | .[0] | tostring | parent)", r#"{"b":2}"#),
        (
            ab,
            "del(.a | [1] | .[0] | tostring | parent | select(.[0] == 1))",
            r#"{"b":2}"#,
        ),
        (ab, "del(.a | [[9]] | .[0] | .[0:1] | parent)", r#"{"b":2}"#),
        (ab, "del(.a | [[9]] | .[0] | .[0:1] | parent | parent)", ""),
        (ab, "del(.a | [[9]] | .[0] | .[0:1][0] | parent)", ab),
        (
            ab,
            "del(.a | [[9]] | .[0] | .[0:1][0] | parent | parent)",
            r#"{"b":2}"#,
        ),
        (ab, "del(.a | [1] | .[0:1] | parent)", ""),
        (ab, "del(.a | [1] | .[0:1][0] | parent)", r#"{"b":2}"#),
        // Recovered replacement keeps its own value_override (not the underlying doc slot)
        (
            ab2,
            "del(.a | [1] | .[0] | parent | select(.[0] == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab2,
            "del(.a | [1] | .[0] | parent | select(.[0] == 10))",
            ab2,
        ),
        (
            ab2,
            "del(.a[0:1] | .[0] | parent | select(length == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab2,
            "del(.a[0:1] | .[0] | parent | select(length == 2))",
            ab2,
        ),
        (
            ab2,
            "del(.a[0:1] | .[0] | parent | .[3] | select(false))",
            ab2,
        ),
        (
            ab,
            "del(.a | [1] | .[5] | parent | select(length == 6))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | [1] | .[5] | parent | select(length == 1))",
            ab,
        ),
        (
            ab,
            "del(.a | [null] | .[0][3] | parent | select(length == 4) | parent)",
            r#"{"b":2}"#,
        ),
        // `parent` inside `select` condition
        (
            ab,
            "del(.a | [1] | .[0] | select((parent | length) == 1) | parent)",
            r#"{"b":2}"#,
        ),
        // `Parentless` parent stops back-to-front deletion; `Detached` does not
        (ab, r#"del(.b, (.a | {"x": 1} | .x | parent))"#, ab),
        (ab, "del(.b, ([1] | .[0] | parent))", ab),
        ("[1,2]", "del(.[1], (.[0:1][0] | parent))", "[1,2]"),
        (
            ab,
            "del(.b, (.a | [[1]] | .[0][0] | parent))",
            r#"{"a":[1]}"#,
        ),
        (ab, "del(.b, ([[1]] | .[0][0] | parent))", r#"{"a":[1]}"#),
        (ab, "del(.b, ([[1]] | .[0][0] | parent | parent))", ab),
        // `parent(n)` positive, zero, and negative wraparound
        (ab, "del(.a | [1] | .[0] | parent(0))", ab),
        (
            ab,
            "del(.a | [1] | .[0] | parent(0) | parent)",
            r#"{"b":2}"#,
        ),
        (ab, "del(.a | [1] | .[0] | parent(1))", r#"{"b":2}"#),
        (ab, "del(.a | [1] | .[0] | parent(2))", ""),
        (ab, "del(.a | [1] | .[0] | parent(3))", ab),
        (ab, "del(.a | [1] | .[0] | parent(-1))", ""),
        (ab, "del(.a | [1] | .[0] | parent(-2))", r#"{"b":2}"#),
        (ab, "del(.a | [1] | .[0] | parent(-3))", ab),
        (ab, "del(.a | [[1]] | .[0][0] | parent(2))", r#"{"b":2}"#),
        (ab, "del(.a | [[1]] | .[0][0] | parent(-2))", r#"{"b":2}"#),
        (ab, "del(.a | [[1]] | .[0][0] | parent(-1))", ""),
        (nested, "del(.a.x | [1] | .[0] | parent(2))", r#"{"b":2}"#),
        (ab, r#"del(.b, (.a | {"x": 1} | .x | parent(-1)))"#, ab),
    ])
}

/// Alias and merge-key interactions for both read-only subexpression padding and detached `parent`.
#[test]
fn aliases_and_merge_keys_8824() -> Result<()> {
    let alias_arr = "a: &a [1]\nb: *a\n";
    let merged_arr = "a: &a {x: [1]}\nb:\n  <<: *a\n  y: 2\n";
    let merged_obj = "a: &a {x: 1}\nb: {<<: *a, y: 2}\n";
    assert_yq_json(&[
        // Family 1 with aliases and merge keys
        (
            alias_arr,
            "del(.b | select(.[3] == 1))",
            r#"{"a":[1,null,null,null],"b":[1,null,null,null]}"#,
        ),
        (
            alias_arr,
            "del(.b[3] as $x | select(false))",
            r#"{"a":[1,null,null,null],"b":[1,null,null,null]}"#,
        ),
        (
            alias_arr,
            "del(.b | [.[3]] | select(false))",
            r#"{"a":[1,null,null,null],"b":[1,null,null,null]}"#,
        ),
        (
            alias_arr,
            r#"del(.b | {"k": .[3]})"#,
            r#"{"a":[1,null,null,null],"b":[1,null,null,null]}"#,
        ),
        (
            merged_arr,
            "del(.b | select(.x[3] == 1))",
            r#"{"a":{"x":[1,null,null,null]},"b":{"x":[1,null,null,null],"y":2}}"#,
        ),
        // Family 2 with aliases, slices, and merge keys
        (
            "q: &q [1]\ns: [*q]\n",
            "del(.s[0:1][0] | parent)",
            r#"{"q":[1]}"#,
        ),
        (
            "q: &q [1]\ns: [*q]\n",
            "del(.s[0:1][0][0] | parent)",
            r#"{"s":[[1]]}"#,
        ),
        (
            "a: &a [10, 20]\nb: *a\n",
            "del(.b[0:1][0] | parent)",
            r#"{"a":[10,20]}"#,
        ),
        (
            "a: &a {x: 1}\nb: [1, *a]\n",
            "del(.b[1:2][0] | parent)",
            r#"{"a":{"x":1}}"#,
        ),
        (
            "a: &a {x: 1}\nb: [1, *a]\n",
            "del(.b[1:2][0].x | parent)",
            r#"{"b":[1,{"x":1}]}"#,
        ),
        (
            merged_obj,
            "del(.b | [1] | .[0] | parent)",
            r#"{"a":{"x":1}}"#,
        ),
        (
            merged_obj,
            "del(.b.x | [1] | .[0] | parent)",
            r#"{"a":{},"b":{"y":2}}"#,
        ),
        (
            merged_obj,
            "del(.b.x | [1] | .[0] | parent | parent)",
            r#"{"b":{"x":1,"y":2}}"#,
        ),
    ])
}

/// Review follow-up regressions for #8824:
/// - `parent` downstream of binary ops (`+`, `==`, `and`, `or`) and unhandled subexpression stages
///   (`reverse`, `unique`) inside `select(...)`
/// - `--eval-all` (`ea`) `IndexExpr.key` with `parent`, padding, and absent-key-as-`null` (#8497)
/// - `#8020` spelled-boolean `select(...)` preservation on `del()`
/// - deep detached parent chains via flat pipes (iterative `Drop` and `yq_del_node_depth`)
#[test]
fn review_regressions_eval_all_binary_parent_and_deep_chain_8824() -> Result<()> {
    let ab = r#"{"a":[1],"b":2}"#;
    assert_yq_json(&[
        // `Compare` / `Arithmetic` preserve LHS node's parent; `and`/`or` yield Parentless
        (
            ab,
            "del(.a | select((. + [9] | parent | .b) == 2))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((.[0] + 1 | parent | length) == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((.[0] == 1 | parent | length) == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((1 == .[0] | parent | length) == 1))",
            ab,
        ),
        (ab, "del(.a | select((1 + .[0] | parent | .[0]) == 1))", ab),
        (
            ab,
            "del(.a | select((.[3] == null | parent | length) == 4))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((.[0] + 1 | parent | parent | .b) == 2))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((.[0] and true | parent | length) == 1))",
            ab,
        ),
        (
            ab,
            "del(.a | select((.[0] or false | parent | length) == 1))",
            ab,
        ),
        (
            r#"{"a":{"x":1},"b":2}"#,
            "del(.a | select((.missing == null | parent | .b) == 2))",
            r#"{"a":{"x":1},"b":2}"#,
        ),
        // Fallback subexpression stages consult `owned_identity_rule`: `Keeps` (`reverse`,
        // `unique`, `sort`, `flatten`) preserves parent, `Detaches` (`keys`) drops it.
        (
            ab,
            "del(.a | select((reverse | parent | .b) == 2))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((unique | parent | .b) == 2))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((sort | parent | .b) == 2))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((flatten | parent | .b) == 2))",
            r#"{"b":2}"#,
        ),
        (ab, "del(.a | select((keys | parent | .b) == 2))", ab),
        // #8020: canonical `flag: true` passes `owned_shape_needs` and deletes `.a`; spelled
        // `flag: True` declines the owned walker (`| line` keeps `.a` untouched; `| tostring` and
        // nested `[select(...)]` both keep `.a`'s slot in yq and refuse below rather than falsely
        // deleting `.a` or treating `[...]` as parentless).
        (
            "a:\n  flag: True\n",
            "del(.a | select(.flag == true) | line)",
            r#"{"a":{"flag":true}}"#,
        ),
        (
            "a:\n  flag: true\n",
            "del(.a | select(.flag == true) | line)",
            "{}",
        ),
        (
            "a:\n  flag: true\n",
            "del(.a | select(.flag == true) | tostring)",
            "{}",
        ),
        (
            "a:\n  flag: true\n",
            "del(.a | [select(.flag == true)] | select(length == 1))",
            "{}",
        ),
        // Plain multi-doc `parent` inside `IndexExpr.key`
        (
            "a: [10, 20, 30]\nidx: 0\n---\na: [40, 50, 60]\nidx: 1\n",
            "del(.a | .[parent | .idx])",
            "{\"a\":[20,30],\"idx\":0}\n{\"a\":[40,60],\"idx\":1}",
        ),
    ])?;

    // #8020: spelled `flag: True` declines the owned walker on slot-keeping `| tostring` and
    // nested `[select(...)]` (refusing in the fallback path resolver instead of falsely deleting
    // `.a` or treating `[...]` as parentless).
    assert_yq_err(&[
        (
            "a:\n  flag: True\n",
            "del(.a | select(.flag == true) | tostring)",
            "Invalid path expression",
        ),
        (
            "a:\n  flag: True\n",
            "del(.a | [select(.flag == true)] | select(length == 1))",
            "Invalid path expression",
        ),
    ])?;

    // `--eval-all` (`ea`): `parent` and padding inside `IndexExpr.key`
    for &(input, filter, want) in &[
        (
            "a: [10, 20]\nidx: 0\n---\na: [30, 40]\nidx: 0\n",
            "del(.a | .[parent | .idx])",
            "{\"a\":[20],\"idx\":0}\n{\"a\":[40],\"idx\":0}",
        ),
        (
            "a: [1]\nb: [10, 20]\n---\na: [2]\nb: [30, 40]\n",
            "del(.b[(.a[3] // 0)] | select(false))",
            "{\"a\":[1,null,null,null],\"b\":[10,20]}\n{\"a\":[2,null,null,null],\"b\":[30,40]}",
        ),
        (
            "a: [1]\nb: [10, 20]\n",
            "del(.b[(.a[3] // 0)])",
            "{\"a\":[1,null,null,null],\"b\":[20]}",
        ),
    ] {
        let (out, err, code) =
            run_yq_stdin_with_stderr(filter, input, &["--eval-all", "-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (want, 0),
            "ea {filter} over {input:?} (stderr={err:?})"
        );
    }

    // Deep flat pipe parent chain (iterative Drop + iterative yq_del_node_depth)
    let mut deep = String::from("del(.a | [null]");
    for _ in 0..200 {
        deep.push_str(" | .[0]");
    }
    let deep_a = format!("{deep} | parent(200))");
    let deep_root = format!("{deep} | parent(201))");
    assert_yq_json(&[(ab, &deep_a, r#"{"b":2}"#), (ab, &deep_root, "")])
}

/// `succinctly jq` stays untouched and matches `/usr/bin/jq` 1.7.1 on all relevant shapes.
#[test]
fn jq_mode_stays_untouched_8824() -> Result<()> {
    let one = r#"{"a":[1]}"#;
    let ab = r#"{"a":[1],"b":2}"#;
    for (input, filter, want) in [
        (one, "del(.a | select(.[3] == 1))", one),
        (ab, "del(.a[3] as $x | .b)", one),
        (ab, "del(.a | [.[3]] | select(false))", ab),
        (ab, "del(.a[0:1][0])", r#"{"a":[],"b":2}"#),
    ] {
        let (out, code) = run_jq_stdin(filter, input, &["-c"])?;
        assert_eq!(
            (out.trim_end(), code),
            (want, 0),
            "jq {filter} over {input:?}"
        );
    }
    for (input, filter) in [
        (ab, r#"del(.a | {"k": .[3]})"#),
        (ab, "del(.a | [1] | .[0])"),
    ] {
        let (out, code) = run_jq_stdin(filter, input, &["-c"])?;
        assert_eq!((out.as_str(), code), ("", 5), "jq {filter} over {input:?}");
    }
    Ok(())
}
