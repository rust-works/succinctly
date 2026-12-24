//! #6838: an update body that deletes a merged member and writes more, or that changes one in place
//! at several mappings, changed only the mapping's copy or counted once. yq runs such a body on the
//! source's own node: `.list[0] |= (del(.x) | .x = 3)` takes `x` from the source and gives the
//! mapping its own, and `.list[] |= (.x += 1)` adds one per mapping. Every expected output was
//! captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];

/// One source of two mappings.
const ONE: &str = "base: &base {x: 1, y: 2}\nlist: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
/// Two sources hold `z`.
const TWO: &str =
    "a: &a {x: 1, z: 9}\nb: &b {y: 2, z: 8}\nlist: [{<<: [*a, *b], i: 0}, {<<: [*a, *b], i: 1}]\n";
/// A merged member that is a mapping.
const NEST: &str = "base: &base {x: {p: 1}, y: 2}\nlist: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
/// A merging mapping, a number and a plain mapping.
const MIXED: &str = "base: &base {x: 1, y: 2}\nm: {<<: *base, t: [5, 6]}\nn: 4\nq: {w: 1}\n";
/// A merged mapping `n` in both sources: `m` shows the first one's, and yq writes the last one's.
const HIDDEN: &str = "a: &a {n: {p: 1}}\nb: &b {n: {p: 3, k: 2}}\nm: {<<: [*a, *b], i: 0}\n";
/// The same with the sources the other way round.
const REVERSED: &str = "a: &a {n: {p: 1}}\nb: &b {n: {p: 3, k: 2}}\nm: {<<: [*b, *a], i: 0}\n";
/// A merged member that is an alias.
const ALIAS: &str = "v: &v [1, 2]\nbase: &base {x: 1, n: *v}\nm: {<<: *base, i: 0}\n";
/// A merged member that itself merges.
const INNER: &str =
    "x: &x {p: 1}\na: &a {n: {<<: *x, q: 1}}\nl: [{<<: *a, i: 0}, {<<: *a, i: 1}]\n";
/// Two sources with a key each.
const SPLIT: &str = "a: &a {x: 1}\nb: &b {y: 2}\nm: {<<: [*a, *b]}\n";

/// (document, filter, stdout without its newline).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (ONE, ".list[0] |= (del(.x) | .x = 3)", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"x":3},{"y":2,"i":1}]}"#),
    (ONE, ".list[0] |= ((del(.x)) | .x = 3)", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"x":3},{"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (del(.x) | .x = 3)", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"x":3},{"y":2,"i":1,"x":3}]}"#),
    (ONE, "with(.list[0]; del(.x) | .x = 3)", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"x":3},{"y":2,"i":1}]}"#),
    (ONE, ".list[0] |= (.x = 3 | del(.y))", r#"{"base":{"x":3},"list":[{"x":3,"i":0},{"x":3,"i":1}]}"#),
    (ONE, ".list[0] |= (.x = 3 | del(.x))", r#"{"base":{"y":2},"list":[{"y":2,"i":0},{"y":2,"i":1}]}"#),
    (ONE, ".list[0] |= (del(.x) | del(.y))", r#"{"base":{},"list":[{"i":0},{"i":1}]}"#),
    (ONE, ".list[0] |= (del(.x, .y) | .y = 4)", r#"{"base":{},"list":[{"i":0,"y":4},{"i":1}]}"#),
    (ONE, ".list[0] |= (del(.i) | .x = 3)", r#"{"base":{"x":3,"y":2},"list":[{"x":3,"y":2},{"x":3,"y":2,"i":1}]}"#),
    (ONE, ".list[0] |= (.z = .y | del(.y))", r#"{"base":{"x":1},"list":[{"x":1,"i":0,"z":2},{"x":1,"i":1}]}"#),
    (ONE, ".list[] |= (.z = .y | del(.y))", r#"{"base":{"x":1},"list":[{"x":1,"i":0,"z":null},{"x":1,"i":1,"z":2}]}"#),
    (ONE, "with(.list[]; .z = .y | del(.y))", r#"{"base":{"x":1},"list":[{"x":1,"i":0,"z":2},{"x":1,"i":1,"z":null}]}"#),
    (ONE, ".list |= (del(.[0].x) | .[0].x = 3)", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"x":3},{"y":2,"i":1}]}"#),
    (ONE, "(.list[] | select(.i == 1)) |= (del(.x) | .x = 3)", r#"{"base":{"y":2},"list":[{"y":2,"i":0},{"y":2,"i":1,"x":3}]}"#),
    (ONE, ".list[0] |= (del(.x) | .x = 3) | .list[1].y = 4", r#"{"base":{"y":4},"list":[{"y":4,"i":0,"x":3},{"y":4,"i":1}]}"#),
    (ONE, ".list[] |= (.x += 1)", r#"{"base":{"x":3,"y":2},"list":[{"x":3,"y":2,"i":0},{"x":3,"y":2,"i":1}]}"#),
    (ONE, "with(.list[]; .x += 1)", r#"{"base":{"x":3,"y":2},"list":[{"x":3,"y":2,"i":0},{"x":3,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (.x |= . + 1)", r#"{"base":{"x":3,"y":2},"list":[{"x":3,"y":2,"i":0},{"x":3,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (.x -= 1)", r#"{"base":{"x":-1,"y":2},"list":[{"x":-1,"y":2,"i":0},{"x":-1,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (.x += .i)", r#"{"base":{"x":2,"y":2},"list":[{"x":2,"y":2,"i":0},{"x":2,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= (.x += 1 | .y = .x)", r#"{"base":{"x":3,"y":3},"list":[{"x":3,"y":3,"i":0},{"x":3,"y":3,"i":1}]}"#),
    (ONE, "(.list[0], .base) |= (.x += 1)", r#"{"base":{"x":3,"y":2},"list":[{"x":3,"y":2,"i":0},{"x":3,"y":2,"i":1}]}"#),
    (TWO, ".list[0] |= (del(.z) | .z = 3)", r#"{"a":{"x":1,"z":3},"b":{"y":2},"list":[{"y":2,"x":1,"z":3,"i":0},{"y":2,"x":1,"z":3,"i":1}]}"#),
    (TWO, ".list[0] |= (del(.x) | .y = 5)", r#"{"a":{"z":9},"b":{"y":5,"z":8},"list":[{"y":5,"z":9,"i":0},{"y":5,"z":9,"i":1}]}"#),
    (TWO, ".list[] |= (.z += 1)", r#"{"a":{"x":1,"z":9},"b":{"y":2,"z":10},"list":[{"y":2,"z":9,"x":1,"i":0},{"y":2,"z":9,"x":1,"i":1}]}"#),
    (NEST, ".list[0] |= (del(.x.p) | .x.q = 3)", r#"{"base":{"x":{"q":3},"y":2},"list":[{"x":{"q":3},"y":2,"i":0},{"x":{"q":3},"y":2,"i":1}]}"#),
    (NEST, ".list[] |= (.x.p += 1)", r#"{"base":{"x":{"p":3},"y":2},"list":[{"x":{"p":3},"y":2,"i":0},{"x":{"p":3},"y":2,"i":1}]}"#),
    (NEST, ".list[0] |= (.z = .x | del(.x))", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"z":{"p":1}},{"y":2,"i":1}]}"#),
    (MIXED, "(.m, .q) |= (del(.x) | .x = 3)", r#"{"base":{"y":2},"m":{"y":2,"t":[5,6],"x":3},"n":4,"q":{"w":1,"x":3}}"#),
    (HIDDEN, ".m |= (.n.z = 3 | del(.n.z))", r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"p":1},"i":0}}"#),
    (HIDDEN, "with(.m; .n.z = 3 | del(.n.z))", r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"p":1},"i":0}}"#),
    (HIDDEN, ".m |= (.n.z += 3 | del(.n.z))", r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"p":1},"i":0}}"#),
    (HIDDEN, ".m |= (del(.n) | .n.z = 3)", r#"{"a":{"n":{"p":1,"z":3}},"b":{},"m":{"n":{"p":1,"z":3},"i":0}}"#),
    (REVERSED, ".m |= (.n.z = 3 | del(.n.z))", r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"p":3,"k":2},"i":0}}"#),
    (REVERSED, "with(.m; .n.z = 3 | del(.n.z))", r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"p":3,"k":2},"i":0}}"#),
    (REVERSED, ".m |= (.n.z += 3 | del(.n.z))", r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"p":3,"k":2},"i":0}}"#),
    (REVERSED, ".m |= (del(.n) | .n.z = 3)", r#"{"a":{},"b":{"n":{"p":3,"k":2,"z":3}},"m":{"n":{"p":3,"k":2,"z":3},"i":0}}"#),
    (INNER, ".l[] |= (.n = {\"p\": 5} | .n.p += 1)", r#"{"x":{"p":1},"a":{"n":{"p":6}},"l":[{"n":{"p":6},"i":0},{"n":{"p":6},"i":1}]}"#),
    (INNER, "with(.l[]; .n = {\"p\": 5} | .n.p += 1)", r#"{"x":{"p":1},"a":{"n":{"p":6}},"l":[{"n":{"p":6},"i":0},{"n":{"p":6},"i":1}]}"#),
    (INNER, ".l[] |= (.n = {\"k\": 1} | .n.p += 1)", r#"{"x":{"p":1},"a":{"n":{"k":1,"p":1}},"l":[{"n":{"k":1,"p":1},"i":0},{"n":{"k":1,"p":1},"i":1}]}"#),
    (INNER, "with(.l[]; .n = {\"k\": 1} | .n.p += 1)", r#"{"x":{"p":1},"a":{"n":{"k":1,"p":1}},"l":[{"n":{"k":1,"p":1},"i":0},{"n":{"k":1,"p":1},"i":1}]}"#),
    (SPLIT, "(.m, .a) |= (.x += .y | .y = 7)", r#"{"a":{"x":3,"y":7},"b":{"y":7},"m":{"y":7,"x":3}}"#),
    (SPLIT, "with((.m, .a); .x += .y | .y = 7)", r#"{"a":{"x":3,"y":7},"b":{"y":7},"m":{"y":7,"x":3}}"#),
    (ONE, "(.list[0], .base) |= (.x += .y | .y = 7)", r#"{"base":{"x":10,"y":7},"list":[{"x":10,"y":7,"i":0},{"x":10,"y":7,"i":1}]}"#),
];

/// (document, filter, yq's stdout, ours): the bodies still run over the mapping's copy.
#[rustfmt::skip]
const STILL_DIVERGENT: &[(&str, &str, &str, &str)] = &[
    (ONE, ".list[] |= (select(.i == 0) | del(.x) | .x = 3)", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"x":3},{"y":2,"i":1}]}"#, r#"{"base":{"x":1,"y":2},"list":[{"y":2,"i":0,"x":3},{"x":1,"y":2,"i":1}]}"#),
    (ONE, ".list[] |= ((.x = 7) // .)", r#"{"base":{"x":7,"y":2},"list":[{"x":7,"y":2,"i":0},{"x":7,"y":2,"i":1}]}"#, r#"{"base":{"x":1,"y":2},"list":[{"x":7,"y":2,"i":0},{"x":7,"y":2,"i":1}]}"#),
    (TWO, ".list[] |= (del(.z) | .x = 3)", r#"{"a":{"x":3},"b":{"y":2},"list":[{"y":2,"x":3,"i":0},{"y":2,"x":3,"i":1}]}"#, r#"{"a":{"x":1,"z":9},"b":{"y":2,"z":8},"list":[{"y":2,"x":3,"i":0},{"y":2,"x":3,"i":1}]}"#),
    (TWO, ".list[0] |= (.y = .z | del(.x))", r#"{"a":{"z":9},"b":{"y":8,"z":8},"list":[{"y":8,"z":9,"i":0},{"y":8,"z":9,"i":1}]}"#, r#"{"a":{"x":1,"z":9},"b":{"y":2,"z":8},"list":[{"y":9,"z":9,"i":0},{"y":2,"z":9,"x":1,"i":1}]}"#),
    (MIXED, ".m |= (.x = 3 | del(.t[0]))", r#"{"base":{"x":3,"y":2},"m":{"x":3,"y":2,"t":[6]},"n":4,"q":{"w":1}}"#, r#"{"base":{"x":1,"y":2},"m":{"x":3,"y":2,"t":[6]},"n":4,"q":{"w":1}}"#),
    (MIXED, "(.m, .n) |= (del(.x) | .x = 3)", r#"{"base":{"y":2},"m":{"y":2,"t":[5,6],"x":3},"n":4,"q":{"w":1}}"#, r#"{"base":{"x":1,"y":2},"m":{"y":2,"t":[5,6],"x":3},"n":4,"q":{"w":1}}"#),
    (MIXED, ".m |= (del(.x) | .t[] = 3)", r#"{"base":{"y":2},"m":{"y":2,"t":[3,3]},"n":4,"q":{"w":1}}"#, r#"{"base":{"x":1,"y":2},"m":{"y":2,"t":[3,3]},"n":4,"q":{"w":1}}"#),
    (HIDDEN, ".m |= (.n.p = 5 | del(.n.p))", r#"{"a":{"n":{"p":1}},"b":{"n":{"k":2}},"m":{"n":{"p":1},"i":0}}"#, r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{},"i":0}}"#),
    (HIDDEN, ".m |= (.n.p += 1 | del(.n.p))", r#"{"a":{"n":{"p":1}},"b":{"n":{"k":2}},"m":{"n":{"p":1},"i":0}}"#, r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{},"i":0}}"#),
    (HIDDEN, "with(.m; .n.p = 5 | del(.n.p))", r#"{"a":{"n":{"p":1}},"b":{"n":{"k":2}},"m":{"n":{"p":1},"i":0}}"#, r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{},"i":0}}"#),
    (REVERSED, ".m |= (.n.p = 5 | del(.n.p))", r#"{"a":{"n":{}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"p":3,"k":2},"i":0}}"#, r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"k":2},"i":0}}"#),
    (REVERSED, ".m |= (.n.p += 1 | del(.n.p))", r#"{"a":{"n":{}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"p":3,"k":2},"i":0}}"#, r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"k":2},"i":0}}"#),
    (REVERSED, "with(.m; .n.p = 5 | del(.n.p))", r#"{"a":{"n":{}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"p":3,"k":2},"i":0}}"#, r#"{"a":{"n":{"p":1}},"b":{"n":{"p":3,"k":2}},"m":{"n":{"k":2},"i":0}}"#),
    (ONE, ".list[0] |= (.z = length | del(.x))", r#"{"base":{"y":2},"list":[{"y":2,"i":0,"z":3},{"y":2,"i":1}]}"#, r#"{"base":{"x":1,"y":2},"list":[{"y":2,"i":0,"z":4},{"x":1,"y":2,"i":1}]}"#),
    (INNER, ".l[] |= (.n.p += 1 | del(.n))", r#"{"x":{"p":2},"a":{},"l":[{"i":0},{"i":1}]}"#, r#"{"x":{"p":1},"a":{"n":{"p":1,"q":1}},"l":[{"i":0},{"i":1}]}"#),
    (ONE, "(.list[0], .base) |= (.x += .y | .z = 7)", r#"{"base":{"x":5,"y":2,"z":7},"list":[{"x":5,"y":2,"z":7,"i":0},{"x":5,"y":2,"z":7,"i":1}]}"#, r#"{"base":{"x":3,"y":2,"z":7},"list":[{"x":3,"y":2,"z":7,"i":0},{"x":3,"y":2,"z":7,"i":1}]}"#),
    (ALIAS, ".m |= (.z = (.n | length) | del(.x))", r#"{"v":[1,2],"base":{"n":[1,2]},"m":{"n":[1,2],"i":0,"z":0}}"#, r#"{"v":[1,2],"base":{"x":1,"n":[1,2]},"m":{"n":[1,2],"i":0,"z":2}}"#),
];

#[test]
fn test_a_body_that_deletes_or_counts_runs_on_the_sources_node_6838() -> Result<()> {
    for (document, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_the_bodies_that_still_change_only_the_copy_6838() -> Result<()> {
    for (document, filter, yq, ours) in STILL_DIVERGENT {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*ours, 0), "{filter}");
        assert_ne!(ours, yq, "{filter} now matches yq: move the row to ROWS");
    }
    Ok(())
}

/// The merge key, and the comments around it, stay as they were.
#[test]
fn test_the_merge_key_stays_in_yaml_6838() -> Result<()> {
    let document = "base: &base {x: 1, y: 2} # b\nlist:\n  - <<: *base\n    i: 0 # i0\n  - <<: *base\n    i: 1\n";
    for (filter, want) in [
        (
            ".list[0] |= (del(.x) | .x = 3)",
            "base: &base {y: 2} # b\nlist:\n  - !!merge <<: *base\n    i: 0 # i0\n    x: 3\n  - !!merge <<: *base\n    i: 1\n",
        ),
        (
            ".list[0] |= (.x = 3 | del(.y))",
            "base: &base {x: 3} # b\nlist:\n  - !!merge <<: *base\n    i: 0 # i0\n  - !!merge <<: *base\n    i: 1\n",
        ),
        (
            ".list[] |= (.x += 1)",
            "base: &base {x: 3, y: 2} # b\nlist:\n  - !!merge <<: *base\n    i: 0 # i0\n  - !!merge <<: *base\n    i: 1\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, document, &[])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// Past 16 targets the body runs on the source only where one pass over them all does it.
#[test]
fn test_many_mappings_6838() -> Result<()> {
    let items: Vec<String> = (0..17)
        .map(|i| format!("  - {{<<: *base, i: {i}}}\n"))
        .collect();
    let document = format!("base: &base {{x: 1, y: 2}}\nlist:\n{}", items.concat());
    for (filter, want) in [
        (".list[] |= (.x += 1) | .base", r#"{"x":18,"y":2}"#),
        ("with(.list[]; .x += 1) | .base", r#"{"x":18,"y":2}"#),
        (
            ".list[] |= (del(.x) | .z = 3) | [.base, .list[16]]",
            r#"[{"y":2},{"y":2,"i":16,"z":3}]"#,
        ),
        // yq: `[{"y":2},{"y":2,"i":16,"x":3}]`.
        (
            ".list[] |= (del(.x) | .x = 3) | [.base, .list[16]]",
            r#"[{"x":1,"y":2},{"y":2,"i":16,"x":3}]"#,
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, &document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// A write that raises at one of many mappings gives its error from the run over the copies.
#[test]
fn test_an_error_among_many_mappings_6838() -> Result<()> {
    let items = "  - {<<: *base}\n".repeat(17);
    let document = format!("base: &base {{x: 1, y: 2}}\nlist:\n  - {{x: {{q: 1}}}}\n{items}");
    for filter in [".list[] |= (.x *= 2)", "with(.list[]; .x *= 2)"] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, &document, JSON)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(
            stderr.contains("cannot multiply !!map with !!int"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
