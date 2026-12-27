//! #6838 (follow-up): update bodies on merging mappings with `select(...)`, nested `|=` writes
//! (`.x |= (.p += 1)`), `//` alternatives (`((.x = 7) // .)`), and `--jq-extensions` `if/then/else`
//! run against the source's own node. Every yq row was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];
const JQ_EXT: &[&str] = &["--jq-extensions", "-o=json", "-I=0"];

const ONE: &str = "base: &base {x: 1, y: 2}\nlist: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
const DONE: &str =
    "base: &base {x: 1, y: 2}\nlist: [{<<: *base, done: false}, {<<: *base, done: true}]\n";
const TWO: &str =
    "a: &a {x: 1, z: 9}\nb: &b {y: 2, z: 8}\nlist: [{<<: [*a, *b], i: 0}, {<<: [*a, *b], i: 1}]\n";
const NEST: &str = "base: &base {x: {p: 1}, y: 2}\nlist: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
const INNER: &str =
    "x: &x {p: 1}\na: &a {n: {<<: *x, q: 1}}\nl: [{<<: *a, i: 0}, {<<: *a, i: 1}]\n";
const HIDDEN: &str = "a: &a {n: {p: 1}}\nb: &b {n: {p: 3, k: 2}}\nm: {<<: [*a, *b], i: 0}\n";
const EMPTY_M: &str = "base: &base {x: 1}\nlist: [{<<: *base}]\n";
const NULL_M: &str = "base: &base {x: null, y: 2}\nlist: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
const ALIAS_MAP: &str = "a: &a {p: 1}\nm: {n: *a}\n";
const ALIAS_NULL: &str = "a: &a null\nb: *a\n";

/// (document, filter, stdout without its newline), live-captured from yq v4.53.3.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    // `select(...)` before or between writes/deletes.
    (ONE, ".list[] |= (select(.i == 0) | .x = 7)", r#"{"base":{"x":7,"y":2},"list":[{"x":7,"y":2,"i":0},{"x":7,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (select(.i == 1) | .x += 1)", r#"{"base":{"x":2,"y":2},"list":[{"x":2,"y":2,"i":0},{"x":2,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (select(.i >= 0) | .x += 1)", r#"{"base":{"x":3,"y":2},"list":[{"x":3,"y":2,"i":0},{"x":3,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (select(.i == 99) | .x = 7)", r#"{"base":{"x":1,"y":2},"list":[{"x":1,"y":2,"i":0},{"x":1,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (select(.i == 0) | del(.x))", r#"{"base":{"y":2},"list":[{"y":2,"i":0},{"y":2,"i":1}]}"#),
    (ONE, "with(.list[]; select(.i == 0) | del(.x) | .x = 3)", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"x":3},{"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (select(.x == 1) | .x += 1)", r#"{"base":{"x":2,"y":2},"list":[{"x":2,"y":2,"i":0},{"x":2,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (.x += 1 | select(.x == 2) | .y = 9)", r#"{"base":{"x":3,"y":9},"list":[{"x":3,"y":9,"i":0},{"x":3,"y":9,"i":1}]}"#),
    (ONE, ".list[] |= (select(.i == 0 and .y == 2) | del(.x) | .x = 3)", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"x":3},{"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (select(.i == 0 or .i == 1) | .x += 1)", r#"{"base":{"x":3,"y":2},"list":[{"x":3,"y":2,"i":0},{"x":3,"y":2,"i":1}]}"#),
    (DONE, ".list[] |= (select(.done | not) | del(.x) | .x = 3)", r#"{"base":{"y":2},"list":[{"y":2,"done":false,"x":3},{"y":2,"done":true}]}"#),
    (ONE, "(.list[0], .base) |= (select(.x == 1) | .x += 1)", r#"{"base":{"x":2,"y":2},"list":[{"x":2,"y":2,"i":0},{"x":2,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (.x = (.x // 0) + 1)", r#"{"base":{"x":3,"y":2},"list":[{"x":3,"y":2,"i":0},{"x":3,"y":2,"i":1}]}"#),
    (ONE, "with(.list[]; .x = .i)", r#"{"base":{"x":1,"y":2},"list":[{"x":1,"y":2,"i":0},{"x":1,"y":2,"i":1}]}"#),
    // Nested `|=` update bodies.
    (NEST, ".list[] |= (.x |= (.p += 1))", r#"{"base":{"x":{"p":3},"y":2},"list":[{"x":{"p":3},"y":2,"i":0},{"x":{"p":3},"y":2,"i":1}]}"#),
    (NEST, "with(.list[]; .x |= (.p += 1))", r#"{"base":{"x":{"p":3},"y":2},"list":[{"x":{"p":3},"y":2,"i":0},{"x":{"p":3},"y":2,"i":1}]}"#),
    (NEST, ".list[] |= (.x |= (del(.p) | .p = 3))", r#"{"base":{"x":{"p":3},"y":2},"list":[{"x":{"p":3},"y":2,"i":0},{"x":{"p":3},"y":2,"i":1}]}"#),
    (NEST, ".list[] |= (.x |= (select(.p == 1) | .p = 9))", r#"{"base":{"x":{"p":9},"y":2},"list":[{"x":{"p":9},"y":2,"i":0},{"x":{"p":9},"y":2,"i":1}]}"#),
    (NEST, ".list[] |= (.x |= (.p += 1) | .y = .x.p)", r#"{"base":{"x":{"p":3},"y":3},"list":[{"x":{"p":3},"y":3,"i":0},{"x":{"p":3},"y":3,"i":1}]}"#),
    (NEST, ".list[] |= (select(.i == 0) | .x |= (.p += 1))", r#"{"base":{"x":{"p":2},"y":2},"list":[{"x":{"p":2},"y":2,"i":0},{"x":{"p":2},"y":2,"i":1}]}"#),
    (NEST, "(.list[0], .base) |= (.x |= (.p += 1))", r#"{"base":{"x":{"p":3},"y":2},"list":[{"x":{"p":3},"y":2,"i":0},{"x":{"p":3},"y":2,"i":1}]}"#),
    (INNER, ".l[] |= (.n |= (.p += 1))", r#"{"x":{"p":3},"a":{"n":{"p":3,"q":1}},"l":[{"n":{"p":3,"q":1},"i":0},{"n":{"p":3,"q":1},"i":1}]}"#),
    (INNER, ".l[0] |= (.n |= (del(.p) | .p = 3))", r#"{"x":{},"a":{"n":{"q":1,"p":3}},"l":[{"n":{"q":1,"p":3},"i":0},{"n":{"q":1,"p":3},"i":1}]}"#),
    (HIDDEN, ".m |= (.n |= (.p += 1))", r#"{"a":{"n":{"p":1}},"b":{"n":{"p":4,"k":2}},"m":{"n":{"p":1},"i":0}}"#),
    (HIDDEN, ".m |= (.n |= (.q = 5))", r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2,"q":5}},"m":{"n":{"p":1},"i":0}}"#),
    (HIDDEN, ".m |= (.n |= (.q = .p | del(.p)))", r#"{"a":{"n":{"p":1}},"b":{"n":{"k":2,"q":3}},"m":{"n":{"p":1},"i":0}}"#),
    (TWO, ".list[] |= (.z |= . + 1)", r#"{"a":{"x":1,"z":9},"b":{"y":2,"z":10},"list":[{"y":2,"z":9,"x":1,"i":0},{"y":2,"z":9,"x":1,"i":1}]}"#),
    // `//` alternative bodies.
    (ONE, ".list[] |= ((del(.x) | .x = 3) // .)", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"x":3},{"y":2,"i":1,"x":3}]}"#),
    (ONE, ".list[] |= ((select(.i == 0) | .x = 7) // (.y = 9))", r#"{"base":{"x":7,"y":9},"list":[{"x":7,"y":9,"i":0},{"x":7,"y":9,"i":1}]}"#),
    (ONE, ".list[] |= ((select(.i == 0) | del(.x) | .x = 3) // (.y = 9))", r#"{"base":{"y":9},"list":[{"y":9,"i":0,"x":3},{"y":9,"i":1}]}"#),
    (ONE, ".list[1] |= ((.x = 7 | select(.i == 0)) // (.y = 9))", r#"{"base":{"x":7,"y":9},"list":[{"x":7,"y":9,"i":0},{"x":7,"y":9,"i":1}]}"#),
    (ONE, ".list[] |= (((select(.i == 0) | .x = 7) // (select(.i == 2) | .y = 9)) | .z = 1)", r#"{"base":{"x":7,"y":2},"list":[{"x":7,"y":2,"i":0,"z":1},{"x":7,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= ((.x += 1) // .)", r#"{"base":{"x":3,"y":2},"list":[{"x":3,"y":2,"i":0},{"x":3,"y":2,"i":1}]}"#),
    (EMPTY_M, ".list[] |= (del(.x) // (.y = 9))", r#"{"base":{},"list":[{}]}"#),
    (TWO, ".list[] |= ((.x = 7) // .)", r#"{"a":{"x":7,"z":9},"b":{"y":2,"z":8},"list":[{"y":2,"z":9,"x":7,"i":0},{"y":2,"z":9,"x":7,"i":1}]}"#),
    (TWO, ".list[] |= ((.z = 7) // .)", r#"{"a":{"x":1,"z":9},"b":{"y":2,"z":7},"list":[{"y":2,"z":9,"x":1,"i":0},{"y":2,"z":9,"x":1,"i":1}]}"#),
    (NEST, ".list[] |= ((.x |= (.p += 1)) // .)", r#"{"base":{"x":{"p":3},"y":2},"list":[{"x":{"p":3},"y":2,"i":0},{"x":{"p":3},"y":2,"i":1}]}"#),
    (NEST, ".list[] |= (.x |= ((select(.p == 1) | .p = 9) // .))", r#"{"base":{"x":{"p":9},"y":2},"list":[{"x":{"p":9},"y":2,"i":0},{"x":{"p":9},"y":2,"i":1}]}"#),
    (NULL_M, ".list[] |= (.x |= (. // (.p = 9)))", r#"{"base":{"x":{"p":9},"y":2},"list":[{"x":{"p":9},"y":2,"i":0},{"x":{"p":9},"y":2,"i":1}]}"#),
    (ALIAS_MAP, ".m |= (.n |= ((.p = 9) // .))", r#"{"a":{"p":9},"m":{"n":{"p":9}}}"#),
    (ALIAS_MAP, ".m |= (.n |= ((select(.p == 1) | .p = 9) // .))", r#"{"a":{"p":9},"m":{"n":{"p":9}}}"#),
    (ALIAS_NULL, ".b |= (. // (.x = 7))", r#"{"a":null,"b":null}"#),
    (ALIAS_NULL, ".b |= (select(false) // (.x = 7))", r#"{"a":{"x":7},"b":{"x":7}}"#),
    ("a: null\n", ".a |= (.n = 9 | .m = (parent | .a.n // 0))", r#"{"a":{"n":9,"m":9}}"#),
    ("k: 5\na: false\n", ".a |= (. // (. = (parent | .k)))", r#"{"k":5,"a":5}"#),
    ("k: 5\na: true\n", ".a |= (. // (. = (parent | .k)))", r#"{"k":5,"a":true}"#),
    // Guarded non-plain conditions, nested non-write updates, and merge-multiply chains.
    (ONE, ".list[] |= (select(length == 9) | del(.x) | .x = 3)", r#"{"base":{"x":1,"y":2},"list":[{"x":1,"y":2,"i":0},{"x":1,"y":2,"i":1}]}"#),
    (NEST, ".list[] |= (.x |= select(.p == 99))", r#"{"base":{"x":{"p":1},"y":2},"list":[{"x":{"p":1},"y":2,"i":0},{"x":{"p":1},"y":2,"i":1}]}"#),
    (NEST, ".list[] |= (.x |= (.p = length))", r#"{"base":{"x":{"p":1},"y":2},"list":[{"x":{"p":1},"y":2,"i":0},{"x":{"p":1},"y":2,"i":1}]}"#),
    (NEST, ".list[] |= (.x |= length)", r#"{"base":{"x":1,"y":2},"list":[{"x":1,"y":2,"i":0},{"x":1,"y":2,"i":1}]}"#),
    (ONE, r#".list[0] |= (.x = 2 | . *? {"i": 9})"#, r#"{"base":{"x":2,"y":2},"list":[{"x":2,"y":2,"i":9},{"x":2,"y":2,"i":1}]}"#),
];

#[test]
fn test_select_nested_update_and_alternative_merge_bodies_6838() -> Result<()> {
    for (document, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

/// Under `--jq-extensions`, `if/then/else` write bodies reach the merge source too.
#[test]
fn test_if_then_else_merge_body_under_jq_extensions_6838() -> Result<()> {
    for (filter, want) in [
        (
            ".list[] |= (if .i == 0 then .x = 7 else . end)",
            r#"{"base":{"x":7,"y":2},"list":[{"x":7,"y":2,"i":0},{"x":7,"y":2,"i":1}]}"#,
        ),
        (
            ".list[] |= (if .i == 0 then del(.x) | .x = 3 else .y = 9 end)",
            r#"{"base":{"y":9},"list":[{"y":9,"i":0,"x":3},{"y":9,"i":1}]}"#,
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, ONE, JQ_EXT)?;
        assert_eq!((stdout.trim_end(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// YAML presentation (merge keys and comments) stays intact for `select`, `//`, and nested `|=`.
#[test]
fn test_yaml_presentation_stays_intact_6838() -> Result<()> {
    let one_yaml = "base: &base {x: 1, y: 2} # b\nlist:\n  - <<: *base\n    i: 0 # i0\n  - <<: *base\n    i: 1\n";
    let nest_yaml = "base: &base {x: {p: 1}, y: 2} # b\nlist:\n  - <<: *base\n    i: 0 # i0\n  - <<: *base\n    i: 1\n";
    for (document, filter, want) in [
        (
            one_yaml,
            ".list[] |= (select(.i == 0) | del(.x) | .x = 3)",
            "base: &base {y: 2} # b\nlist:\n  - !!merge <<: *base\n    i: 0 # i0\n    x: 3\n  - !!merge <<: *base\n    i: 1\n",
        ),
        (
            one_yaml,
            ".list[] |= ((.x = 7) // .)",
            "base: &base {x: 7, y: 2} # b\nlist:\n  - !!merge <<: *base\n    i: 0 # i0\n  - !!merge <<: *base\n    i: 1\n",
        ),
        (
            nest_yaml,
            ".list[] |= (.x |= (.p += 1))",
            "base: &base {x: {p: 3}, y: 2} # b\nlist:\n  - !!merge <<: *base\n    i: 0 # i0\n  - !!merge <<: *base\n    i: 1\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, document, &[])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// Past 16 targets, commuting nested `|=` runs in one pass; `select` falls back to copies.
#[test]
fn test_many_mappings_nested_and_select_6838() -> Result<()> {
    let items: Vec<String> = (0..17)
        .map(|i| format!("  - {{<<: *base, i: {i}}}\n"))
        .collect();
    let nest_doc = format!(
        "base: &base {{x: {{p: 1}}, y: 2}}\nlist:\n{}",
        items.concat()
    );
    let one_doc = format!("base: &base {{x: 1, y: 2}}\nlist:\n{}", items.concat());
    let (stdout, code) = run_yq_stdin(".list[] |= (.x |= (.p += 1)) | .base", &nest_doc, JSON)?;
    assert_eq!((stdout.trim_end(), code), (r#"{"x":{"p":18},"y":2}"#, 0));
    let (stdout, code) = run_yq_stdin(
        ".list[] |= (.x |= (select(.p == 1) | .p = 9)) | .base",
        &nest_doc,
        JSON,
    )?;
    assert_eq!((stdout.trim_end(), code), (r#"{"x":{"p":9},"y":2}"#, 0));
    // yq: `[{"y":2},{"y":2,"i":0,"x":3},{"y":2,"i":16}]`; declined past 16 targets here.
    let (stdout, code) = run_yq_stdin(
        ".list[] |= (select(.i == 0) | del(.x) | .x = 3) | [.base, .list[0], .list[16]]",
        &one_doc,
        JSON,
    )?;
    assert_eq!(
        (stdout.trim_end(), code),
        (
            r#"[{"x":1,"y":2},{"y":2,"i":0,"x":3},{"x":1,"y":2,"i":16}]"#,
            0
        )
    );
    Ok(())
}
