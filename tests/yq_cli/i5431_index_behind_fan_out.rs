//! #5431: a `del` at an index read from the document (`del(.d[.n])`), behind a write that may reach
//! several nodes (`.d[] |= .`, `(.d, .n) = 1`), printed the items after the deleted one with their
//! neighbours' comments and quotes. Every row was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const PLAIN: &str = "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  # ha\n  - a # ca\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n";
const ALIAS: &str =
    "q: &q 1\nr: *q\nn: 0\nd:\n  # ha\n  - a # ca\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n";
const TAGGED: &str = "n: 0\nd: [!!null a, null, !!null b, !!bool c]\nz: !!null z1\n";
const LISTS: &str = "l:\n  - {a: [1, 2], i: 1}\n  - {a: [3, 4], i: 0}\nd:\n  - \"a\" # ca\n  - b # cb\n  - 'c' # cc\n";
const NESTED: &str = "d:\n  - {l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}], v: \"x\"} # c0\n  - {l: [{a: [1, 9], i: 1}, {a: [9, 9], i: 0}], v: 'y'} # c1\n  - {l: [{a: [3, 3], i: 1}, {a: [3, 3], i: 0}], v: z} # c2\n  - {l: [{a: [1, 9], i: 1}, {a: [9, 9], i: 0}], v: \"w\"} # c3\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        if (out.as_str(), code) != (expected, 0) {
            wrong.push(format!("{filter} ({code})\n{out}--- yq\n{expected}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_del_at_an_index_behind_a_write_to_several_nodes_moves_each_items_comments_5431() -> Result<()>
{
    #[rustfmt::skip]
    let rows = &[
        (PLAIN, ".d[] |= . | del(.d[.n])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, ".d[] |= . | del(.d[.k])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  # ha\n  - a # ca\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, r#".d[] = "w" | del(.d[.n])"#, "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"w\" # cb\n  # hc\n  - 'w' # cc\n  - &x !foo w # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, r#"(.d[] | select(. == "b")) = "w" | del(.d[.n])"#, "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"w\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, r#"(.d[] | select(. == "zz")) = "w" | del(.d[.n])"#, "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, r#".d[] |= select(. != "a") | del(.d[.n])"#, "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, "(.d, .n) |= . | del(.d[.n])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, r#"(.d[0], .d[1]) = "w" | del(.d[.n])"#, "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"w\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, ".e[] |= . | del(.d[.n], .e[.s.i])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, 0x3] # ee\n"),
        (PLAIN, r#"del(.d[] | select(. == "c")) | del(.d[.n])"#, "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, "del(.d[0], .d[1]) | del(.d[.n])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, "(.x[]) = 1 | del(.d[.n])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\nx: []\n"),
        (PLAIN, ".d[] |= . | del(.d[.n]) | del(.d[.k])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, r#".d[] |= . | del(.d[.n]) | .d[0] = "z""#, "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  - \"z\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, ".d[] |= . | del(.d[.n], .n)", "k: 1 # ck\ns: {i: 1}\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, ".d[] |= . | del(.d | .[length - 2])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  # ha\n  - a # ca\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, ".d |= reverse | (.z, .y) = 1 | del(.d[.n])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  # hc\n  - 'c' # cc\n  - \"b\" # cb\n  # ha\n  - a # ca\ne: [p, \"q\", 0x3] # ee\nz: 1\ny: 1\n"),
    ];
    assert_rows(rows)
}

/// The index is the one that the stages before leave, not the one in the document.
#[test]
fn the_index_is_read_after_the_writes_before_it_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (PLAIN, "(.n, .d[0]) = 1 | del(.d[.n])", "n: 1\nk: 1 # ck\ns: {i: 1}\nd:\n  # ha\n  - 1 # ca\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, "(.n, .d[1]) |= 1 | del(.d[.n])", "n: 1\nk: 1 # ck\ns: {i: 1}\nd:\n  # ha\n  - a # ca\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, ".d[] |= . | .n = 1 | del(.d[.n])", "n: 1\nk: 1 # ck\ns: {i: 1}\nd:\n  # ha\n  - a # ca\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, ".n = 1 | .d[] |= . | del(.d[.n])", "n: 1\nk: 1 # ck\ns: {i: 1}\nd:\n  # ha\n  - a # ca\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, "(.k, .n) |= . + 1 | del(.d[.n], .d[.k])", "n: 1\nk: 2 # ck\ns: {i: 1}\nd:\n  # ha\n  - a # ca\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, ".d[] |= . | .k = .n | del(.d[.k])", "n: 0\nk: 0 # ck\ns: {i: 1}\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
    ];
    assert_rows(rows)
}

#[test]
fn the_same_beside_an_alias_the_writes_stay_clear_of_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (ALIAS, r#".d[] = "w" | del(.d[.n])"#, "q: &q 1\nr: *q\nn: 0\nd:\n  - \"w\" # cb\n  # hc\n  - 'w' # cc\n"),
        (ALIAS, r#"(.d[] | select(. == "b")) = "w" | del(.d[.n])"#, "q: &q 1\nr: *q\nn: 0\nd:\n  - \"w\" # cb\n  # hc\n  - 'c' # cc\n"),
        (ALIAS, r#"del(.d[] | select(. == "c")) | del(.d[.n])"#, "q: &q 1\nr: *q\nn: 0\nd:\n  - \"b\" # cb\n"),
        (ALIAS, r#"(.d[] | select(. == "b")) = "w" | .n = 1 | del(.d[.n])"#, "q: &q 1\nr: *q\nn: 1\nd:\n  # ha\n  - a # ca\n  # hc\n  - 'c' # cc\n"),
    ];
    assert_rows(rows)
}

#[test]
fn the_same_beside_a_mis_tagged_scalar_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (TAGGED, ".d[] |= . | del(.d[.n])", "n: 0\nd: [null, !!null b, !!bool c]\nz: !!null z1\n"),
        (TAGGED, "(.n, .y) |= 0 | del(.d[.n])", "n: 0\nd: [null, !!null b, !!bool c]\nz: !!null z1\ny: 0\n"),
        (TAGGED, "(.n, .y) = 1 | del(.d[.n])", "n: 1\nd: [!!null a, !!null b, !!bool c]\nz: !!null z1\ny: 1\n"),
        (TAGGED, r#"(.d[1], .y) = "k" | del(.d[.n])"#, "n: 0\nd: [k, !!null b, !!bool c]\nz: !!null z1\ny: k\n"),
    ];
    assert_rows(rows)
}

/// Pipes with no item to look up, or an index past the end, are read as before.
#[test]
fn pipes_with_no_item_to_look_up_are_left_as_they_were_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (PLAIN, r#".d[] |= . | .d[.n] |= "k""#, "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  # ha\n  - k # ca\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, ".d[] |= . | del(.d[.zz])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd: []\ne: [p, \"q\", 0x3] # ee\n"),
        (PLAIN, ".d[] |= . | del(.d[7 + .n])", "n: 0\nk: 1 # ck\ns: {i: 1}\nd:\n  # ha\n  - a # ca\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - &x !foo {t: e} # ce\n  - null\n  - null\n  - null\ne: [p, \"q\", 0x3] # ee\n"),
    ];
    assert_rows(rows)
}

/// A key inside a `select`, a collection or a `map` is read from the first node of its own traversal, not
/// from the document that the stages leave.
#[test]
fn a_key_bound_inside_a_stage_keeps_its_own_first_node_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (LISTS, r#".z = [.l[].a[.i]] | del(.d[] | select(. == "a"))"#, "l:\n  - {a: [1, 2], i: 1}\n  - {a: [3, 4], i: 0}\nd:\n  - b # cb\n  - 'c' # cc\nz:\n  - 2\n  - 4\n"),
        (LISTS, r#".d[] |= . | .z = [.l[].a[.i]] | del(.d[] | select(. == "a"))"#, "l:\n  - {a: [1, 2], i: 1}\n  - {a: [3, 4], i: 0}\nd:\n  - b # cb\n  - 'c' # cc\nz:\n  - 2\n  - 4\n"),
        (LISTS, ".d[] |= . | .z = [.l[].a[.i]] | del(.d[.l[1].i])", "l:\n  - {a: [1, 2], i: 1}\n  - {a: [3, 4], i: 0}\nd:\n  - b # cb\n  - 'c' # cc\nz:\n  - 2\n  - 4\n"),
        (NESTED, "del(.d[] | select(.l[].a[.i] == 4))", "d:\n  - {l: [{a: [1, 9], i: 1}, {a: [9, 9], i: 0}], v: 'y'} # c1\n  - {l: [{a: [3, 3], i: 1}, {a: [3, 3], i: 0}], v: z} # c2\n  - {l: [{a: [1, 9], i: 1}, {a: [9, 9], i: 0}], v: \"w\"} # c3\n"),
        (NESTED, "del(.d[] | select(.l | map(.a[.i]) | .[1] == 4))", "d:\n  - {l: [{a: [1, 9], i: 1}, {a: [9, 9], i: 0}], v: 'y'} # c1\n  - {l: [{a: [3, 3], i: 1}, {a: [3, 3], i: 0}], v: z} # c2\n  - {l: [{a: [1, 9], i: 1}, {a: [9, 9], i: 0}], v: \"w\"} # c3\n"),
        (NESTED, ".z = 1 | del(.d[] | select(.l[].a[.i] == 4))", "d:\n  - {l: [{a: [1, 9], i: 1}, {a: [9, 9], i: 0}], v: 'y'} # c1\n  - {l: [{a: [3, 3], i: 1}, {a: [3, 3], i: 0}], v: z} # c2\n  - {l: [{a: [1, 9], i: 1}, {a: [9, 9], i: 0}], v: \"w\"} # c3\nz: 1\n"),
    ];
    assert_rows(rows)
}
