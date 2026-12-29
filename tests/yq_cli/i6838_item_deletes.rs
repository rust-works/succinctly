//! #6838: an update body that deletes a list item (`del(.t[0])`) ran on the merging mapping's copy,
//! so several mappings that merge one list deleted once, and a write beside the `del` missed the
//! source. yq runs it on the source's node, at each mapping in turn. Every yq output was captured
//! from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

/// A merged list.
const SHARED: &str =
    "base: &base {x: 1, t: [5, 6, 7]}\nl: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
/// A list of the mapping's own.
const OWN: &str = "base: &base {x: 1, y: 2}\nm: {<<: *base, t: [5, 6]}\nn: 4\n";
/// Items that merge a mapping themselves.
const MERGING: &str = "o: &o {q: 1}\nbase: &base {x: 1, t: [{<<: *o, p: 1}, {<<: *o, p: 2}, {<<: *o, p: 3}]}\nl: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
/// The merged list is an alias.
const ALIAS: &str =
    "q: &q [5, 6, 7]\nbase: &base {x: 1, t: *q}\nl: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
/// An alias among the items.
const ALIASED_ITEM: &str =
    "i: &i 5\nbase: &base {x: 1, t: [*i, 6, 7]}\nl: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
/// An anchor among the items.
const ANCHORED_ITEM: &str =
    "base: &base {x: 1, t: [&i 5, 6, 7]}\nl: [{<<: *base, i: 0}, {<<: *base, i: 1}]\nz: *i\n";
/// A list of one item.
const SHORT: &str = "base: &base {x: 1, t: [5]}\nl: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
/// A mapping whose own list hides the merged one.
const HIDDEN: &str = "base: &base {x: 1, t: [5, 6, 7, 8]}\nl: [{<<: *base}, {i: 1, t: [1, 2]}, {<<: *base, t: [3, 4]}, {<<: *base}]\n";

/// (document, filter, stdout without its newline).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (SHARED, ".l[] |= del(.t[0])", r#"{"base":{"x":1,"t":[7]},"l":[{"x":1,"t":[7],"i":0},{"x":1,"t":[7],"i":1}]}"#),
    (SHARED, ".l[] |= del(.t[1])", r#"{"base":{"x":1,"t":[5]},"l":[{"x":1,"t":[5],"i":0},{"x":1,"t":[5],"i":1}]}"#),
    (SHARED, ".l[] |= del(.t[2])", r#"{"base":{"x":1,"t":[5,6]},"l":[{"x":1,"t":[5,6],"i":0},{"x":1,"t":[5,6],"i":1}]}"#),
    (SHARED, ".l[] |= del(.t[-1])", r#"{"base":{"x":1,"t":[5]},"l":[{"x":1,"t":[5],"i":0},{"x":1,"t":[5],"i":1}]}"#),
    (SHARED, "with(.l[]; del(.t[0]))", r#"{"base":{"x":1,"t":[7]},"l":[{"x":1,"t":[7],"i":0},{"x":1,"t":[7],"i":1}]}"#),
    (SHARED, ".l[] |= (.x += 1 | del(.t[0]))", r#"{"base":{"x":3,"t":[7]},"l":[{"x":3,"t":[7],"i":0},{"x":3,"t":[7],"i":1}]}"#),
    (SHARED, ".l[] |= (.n = .t[0] | del(.t[0]))", r#"{"base":{"x":1,"t":[7]},"l":[{"x":1,"t":[7],"i":0,"n":6},{"x":1,"t":[7],"i":1,"n":5}]}"#),
    (SHARED, ".l[] |= (del(.t[0]) | .n = .x)", r#"{"base":{"x":1,"t":[7]},"l":[{"x":1,"t":[7],"i":0,"n":1},{"x":1,"t":[7],"i":1,"n":1}]}"#),
    (SHARED, ".l[] |= del(.t[0], .x)", r#"{"base":{"t":[7]},"l":[{"t":[7],"i":0},{"t":[7],"i":1}]}"#),
    (SHARED, ".l[] |= (select(.i == 0) | del(.t[0]))", r#"{"base":{"x":1,"t":[6,7]},"l":[{"x":1,"t":[6,7],"i":0},{"x":1,"t":[6,7],"i":1}]}"#),
    (SHARED, ".l[0] |= (.x = 3 | del(.t[0]))", r#"{"base":{"x":3,"t":[6,7]},"l":[{"x":3,"t":[6,7],"i":0},{"x":3,"t":[6,7],"i":1}]}"#),
    (SHARED, ".l[] |= del(.t[0]) | .l[0].t[0] = 9", r#"{"base":{"x":1,"t":[9]},"l":[{"x":1,"t":[9],"i":0},{"x":1,"t":[9],"i":1}]}"#),
    (SHORT, ".l[] |= del(.t[0])", r#"{"base":{"x":1,"t":[]},"l":[{"x":1,"t":[],"i":0},{"x":1,"t":[],"i":1}]}"#),
    (OWN, ".m |= (.x = 3 | del(.t[0]))", r#"{"base":{"x":3,"y":2},"m":{"x":3,"y":2,"t":[6]},"n":4}"#),
    (OWN, ".m |= (del(.t[0]) | del(.x))", r#"{"base":{"y":2},"m":{"y":2,"t":[6]},"n":4}"#),
    (MERGING, ".l[] |= (del(.t[1]) | .x = 3)", r#"{"o":{"q":1},"base":{"x":3,"t":[{"q":1,"p":1}]},"l":[{"x":3,"t":[{"q":1,"p":1}],"i":0},{"x":3,"t":[{"q":1,"p":1}],"i":1}]}"#),
    (MERGING, ".l[] |= del(.t[0]) | .o.q = 4", r#"{"o":{"q":4},"base":{"x":1,"t":[{"q":4,"p":3}]},"l":[{"x":1,"t":[{"q":4,"p":3}],"i":0},{"x":1,"t":[{"q":4,"p":3}],"i":1}]}"#),
    (ALIAS, ".l[] |= del(.t[0])", r#"{"q":[7],"base":{"x":1,"t":[7]},"l":[{"x":1,"t":[7],"i":0},{"x":1,"t":[7],"i":1}]}"#),
    (ALIASED_ITEM, ".l[] |= del(.t[0])", r#"{"i":5,"base":{"x":1,"t":[7]},"l":[{"x":1,"t":[7],"i":0},{"x":1,"t":[7],"i":1}]}"#),
];

/// (document, filter, yq's stdout, ours): the bodies still run over the mapping's copy.
#[rustfmt::skip]
const STILL_DIVERGENT: &[(&str, &str, &str, &str)] = &[
    (ANCHORED_ITEM, ".l[] |= del(.t[0])", r#"{"base":{"x":1,"t":[7]},"l":[{"x":1,"t":[7],"i":0},{"x":1,"t":[7],"i":1}],"z":5}"#, r#"{"base":{"x":1,"t":[6,7]},"l":[{"x":1,"t":[6,7],"i":0},{"x":1,"t":[6,7],"i":1}],"z":5}"#),
    (ANCHORED_ITEM, ".l[0] |= (.x = 3 | del(.t[0]))", r#"{"base":{"x":3,"t":[6,7]},"l":[{"x":3,"t":[6,7],"i":0},{"x":3,"t":[6,7],"i":1}],"z":5}"#, r#"{"base":{"x":1,"t":[5,6,7]},"l":[{"x":3,"t":[6,7],"i":0},{"x":1,"t":[5,6,7],"i":1}],"z":5}"#),
    (SHARED, ".l[] |= (del(.t[0]) | del(.t[0]))", r#"{"base":{"x":1,"t":[]},"l":[{"x":1,"t":[],"i":0},{"x":1,"t":[],"i":1}]}"#, r#"{"base":{"x":1,"t":[5,6,7]},"l":[{"x":1,"t":[7],"i":0},{"x":1,"t":[7],"i":1}]}"#),
    (SHARED, ".l[] |= (.t[1] = 3 | del(.t[0]))", r#"{"base":{"x":1,"t":[3]},"l":[{"x":1,"t":[3],"i":0},{"x":1,"t":[3],"i":1}]}"#, r#"{"base":{"x":1,"t":[5,6,7]},"l":[{"x":1,"t":[3,7],"i":0},{"x":1,"t":[3,7],"i":1}]}"#),
    (HIDDEN, ".l[] |= del(.t[0])", r#"{"base":{"x":1,"t":[7,8]},"l":[{"x":1,"t":[7,8]},{"i":1,"t":[2]},{"x":1,"t":[4]},{"x":1,"t":[7,8]}]}"#, r#"{"base":{"x":1,"t":[6,7,8]},"l":[{"x":1,"t":[6,7,8]},{"i":1,"t":[2]},{"x":1,"t":[4]},{"x":1,"t":[6,7,8]}]}"#),
];

#[test]
fn test_a_body_that_deletes_a_list_item_runs_on_the_sources_node_6838() -> Result<()> {
    for (document, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_the_item_deletes_that_still_change_only_the_copy_6838() -> Result<()> {
    for (document, filter, yq, ours) in STILL_DIVERGENT {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*ours, 0), "{filter}");
        assert_ne!(ours, yq, "{filter} now matches yq: move the row to ROWS");
    }
    Ok(())
}

/// The second mapping's turn finds the list empty, which yq refuses for an index from the end.
#[test]
fn test_an_index_from_the_end_of_a_list_that_an_earlier_turn_emptied_6838() -> Result<()> {
    let (stdout, code) = run_yq_stdin(".l[] |= del(.t[-1])", SHORT, JSON)?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    Ok(())
}

/// Sources chained through several merges: the write reaches the mapping that owns the list.
#[test]
fn test_an_item_delete_through_chained_merges_6838() -> Result<()> {
    let document = "b: &b {x: 1, t: [5, 6, 7, 8]}\nn: &n {<<: *b, u: [1, 2, 3, 4]}\no: &o {<<: *n, y: 1}\nl: [{<<: *o, i: 0}, {<<: *b, i: 1, u: [1, 2]}]\n";
    let want = r#"{"b":{"t":[5,6,7,8]},"n":{"t":[5,6,7,8],"u":[2,3,4]},"o":{"t":[5,6,7,8],"u":[2,3,4],"y":1},"l":[{"t":[5,6,7,8],"u":[2,3,4],"y":1},{"t":[5,6,7,8],"u":[2]}]}"#;
    let (stdout, code) = run_yq_stdin(".l[] |= (del(.i) | del(.u[0]) | del(.x))", document, JSON)?;
    assert_eq!((stdout.trim_end(), code), (want, 0));
    Ok(())
}

/// The merge keys stay, and the comments with their items.
#[test]
fn test_the_yaml_of_an_item_delete_6838() -> Result<()> {
    let document = "base: &base\n  x: 1\n  t:\n    - 5 # five\n    - 6 # six\n    - 7 # seven\nl:\n  - <<: *base # m0\n    i: 0\n  - <<: *base # m1\n    i: 1\n";
    let want = "base: &base\n  x: 1\n  t:\n    - 5 # five\nl:\n  - !!merge <<: *base # m0\n    i: 0\n  - !!merge <<: *base # m1\n    i: 1\n";
    let (stdout, code) = run_yq_stdin(".l[] |= del(.t[1])", document, &[])?;
    assert_eq!((stdout.as_str(), code), (want, 0));
    Ok(())
}
