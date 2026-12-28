//! #6838: an update body that writes each item of a list (`.t[]`, `.t[].p`) changed only the
//! merging mapping's copy, or the source once. yq runs it on the source's node, at each mapping in
//! turn. A `del` of a list item, or below one, still runs on the copy. Every yq output was captured
//! from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

/// A list of the mapping's own.
const OWN: &str = "base: &base {x: 1, y: 2}\nm: {<<: *base, t: [5, 6]}\nn: 4\nq: {w: 1}\n";
/// A merged list.
const SHARED: &str =
    "base: &base {x: 1, t: [5, 6, 7]}\nl: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
/// A merged list with an anchored item.
const ANCHORED: &str =
    "base: &base {x: 1, t: [&i 5, 6]}\nl: [{<<: *base, i: 0}, {<<: *base, i: 1}]\nz: *i\n";
/// A merged list of mappings.
const ITEMS: &str =
    "base: &base {x: 1, t: [{p: 1}, {p: 2}]}\nl: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
/// An anchored item that a mapping elsewhere merges. A body that writes the items twice runs on the
/// copy: as writes to the document it would leave `z` with the old members.
const MERGED_ITEM: &str =
    "base: &base {x: 1, t: [&i {p: 1}, {p: 2}]}\nl: [{<<: *base, i: 0}]\nz: {<<: *i, k: 1}\n";
/// A list of mappings in each mapping.
const LISTS: &str =
    "base: &base {x: 1}\nl: [{<<: *base, t: [{p: 1}, {p: 2}]}, {<<: *base, t: [{p: 3}]}]\n";
/// An item of the list merges the source too.
const MERGING: &str = "base: &base {x: 1, y: 2}\nm: {<<: *base, t: [{<<: *base, p: 1}, {p: 2}]}\n";
/// An empty list.
const EMPTY: &str = "base: &base {x: 1}\nm: {<<: *base, t: []}\n";
/// `t` in both sources.
const HIDDEN: &str = "a: &a {x: 1, t: [1, 2]}\nb: &b {y: 2, t: [3, 4]}\nm: {<<: [*a, *b], i: 0}\n";
/// A merged mapping.
const MAPPING: &str =
    "base: &base {x: 1, t: {p: 1, q: 2}}\nl: [{<<: *base, i: 0}, {<<: *base, i: 1}]\n";
/// Items that are not all mappings.
const MIXED: &str = "base: &base {x: 1, t: [{p: 1}, 3]}\nm: {<<: *base, i: 0}\n";

/// (document, filter, stdout without its newline).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (OWN, ".m |= (del(.x) | .t[] = 3)", r#"{"base":{"y":2},"m":{"y":2,"t":[3,3]},"n":4,"q":{"w":1}}"#),
    (OWN, "with(.m; del(.x) | .t[] = 3)", r#"{"base":{"y":2},"m":{"y":2,"t":[3,3]},"n":4,"q":{"w":1}}"#),
    (OWN, ".m |= (.t[] += 1 | del(.x))", r#"{"base":{"y":2},"m":{"y":2,"t":[6,7]},"n":4,"q":{"w":1}}"#),
    (OWN, ".m |= (del(.x) | .t[] = 3) | .m.y = 9", r#"{"base":{"y":9},"m":{"y":9,"t":[3,3]},"n":4,"q":{"w":1}}"#),
    (SHARED, ".l[] |= (.t[] += 1)", r#"{"base":{"x":1,"t":[7,8,9]},"l":[{"x":1,"t":[7,8,9],"i":0},{"x":1,"t":[7,8,9],"i":1}]}"#),
    (SHARED, "with(.l[]; .t[] -= 1)", r#"{"base":{"x":1,"t":[3,4,5]},"l":[{"x":1,"t":[3,4,5],"i":0},{"x":1,"t":[3,4,5],"i":1}]}"#),
    (SHARED, ".l[] |= (del(.x) | .t[] += 1)", r#"{"base":{"t":[7,8,9]},"l":[{"t":[7,8,9],"i":0},{"t":[7,8,9],"i":1}]}"#),
    (SHARED, ".l[] |= (select(.i == 0) | del(.x) | .t[] = 3)", r#"{"base":{"t":[3,3,3]},"l":[{"t":[3,3,3],"i":0},{"t":[3,3,3],"i":1}]}"#),
    (ANCHORED, ".l[] |= (.t[] += 1)", r#"{"base":{"x":1,"t":[7,8]},"l":[{"x":1,"t":[7,8],"i":0},{"x":1,"t":[7,8],"i":1}],"z":7}"#),
    (ANCHORED, ".l[] |= (del(.x) | .t[] = 3)", r#"{"base":{"t":[3,3]},"l":[{"t":[3,3],"i":0},{"t":[3,3],"i":1}],"z":3}"#),
    (ITEMS, ".l[] |= (.t[].p += 1)", r#"{"base":{"x":1,"t":[{"p":3},{"p":4}]},"l":[{"x":1,"t":[{"p":3},{"p":4}],"i":0},{"x":1,"t":[{"p":3},{"p":4}],"i":1}]}"#),
    (ITEMS, ".l[] |= (.t[].p |= . + 1 | .x = 4)", r#"{"base":{"x":4,"t":[{"p":3},{"p":4}]},"l":[{"x":4,"t":[{"p":3},{"p":4}],"i":0},{"x":4,"t":[{"p":3},{"p":4}],"i":1}]}"#),
    (ITEMS, ".l[] |= (.t[] |= (.p += 1))", r#"{"base":{"x":1,"t":[{"p":3},{"p":4}]},"l":[{"x":1,"t":[{"p":3},{"p":4}],"i":0},{"x":1,"t":[{"p":3},{"p":4}],"i":1}]}"#),
    (LISTS, ".l[] |= (.x += 1 | .t[].p += 1)", r#"{"base":{"x":3},"l":[{"x":3,"t":[{"p":2},{"p":3}]},{"x":3,"t":[{"p":4}]}]}"#),
    (LISTS, ".l[] |= (.x += 1 | .t[].z = 1)", r#"{"base":{"x":3},"l":[{"x":3,"t":[{"p":1,"z":1},{"p":2,"z":1}]},{"x":3,"t":[{"p":3,"z":1}]}]}"#),
    (MERGING, ".m |= (.t[].x += 1 | del(.y))", r#"{"base":{"x":2},"m":{"x":2,"t":[{"x":2,"p":1},{"p":2,"x":1}]}}"#),
    (EMPTY, ".m |= (del(.x) | .t[] = 3)", r#"{"base":{},"m":{"t":[]}}"#),
    (MERGED_ITEM, ".l[0] |= (.t[] = null | .t[] |= (.p = 4))", r#"{"base":{"x":1,"t":[{"p":4},{"p":4}]},"l":[{"x":1,"t":[{"p":4},{"p":4}],"i":0}],"z":{"p":4,"k":1}}"#),
    (MERGED_ITEM, ".l[0] |= (.t[] = null | .t[] |= (.p += 1))", r#"{"base":{"x":1,"t":[{"p":1},{"p":1}]},"l":[{"x":1,"t":[{"p":1},{"p":1}],"i":0}],"z":{"p":1,"k":1}}"#),
];

/// (document, filter, yq's stdout, ours): the bodies still run over the mapping's copy.
#[rustfmt::skip]
const STILL_DIVERGENT: &[(&str, &str, &str, &str)] = &[
    (OWN, ".m |= (.x = 3 | del(.t[]))", r#"{"base":{"x":3,"y":2},"m":{"x":3,"y":2,"t":[]},"n":4,"q":{"w":1}}"#, r#"{"base":{"x":1,"y":2},"m":{"x":3,"y":2,"t":[]},"n":4,"q":{"w":1}}"#),
    (SHARED, ".l[] |= del(.t[0])", r#"{"base":{"x":1,"t":[7]},"l":[{"x":1,"t":[7],"i":0},{"x":1,"t":[7],"i":1}]}"#, r#"{"base":{"x":1,"t":[6,7]},"l":[{"x":1,"t":[6,7],"i":0},{"x":1,"t":[6,7],"i":1}]}"#),
    (ITEMS, ".l[] |= (.x = 3 | del(.t[].p))", r#"{"base":{"x":3,"t":[{},{}]},"l":[{"x":3,"t":[{},{}],"i":0},{"x":3,"t":[{},{}],"i":1}]}"#, r#"{"base":{"x":1,"t":[{"p":1},{"p":2}]},"l":[{"x":3,"t":[{},{}],"i":0},{"x":3,"t":[{},{}],"i":1}]}"#),
    (HIDDEN, ".m |= (del(.x) | .t[] = 3)", r#"{"a":{"t":[1,2]},"b":{"y":2,"t":[3,3]},"m":{"y":2,"t":[1,2],"i":0}}"#, r#"{"a":{"x":1,"t":[1,2]},"b":{"y":2,"t":[3,4]},"m":{"y":2,"t":[3,3],"i":0}}"#),
    (SHARED, ".l[] |= (del(.t) | .t[] = 3)", r#"{"base":{"x":1},"l":[{"x":1,"i":0,"t":[]},{"x":1,"i":1,"t":[]}]}"#, r#"{"base":{"x":1,"t":[5,6,7]},"l":[{"x":1,"i":0,"t":[]},{"x":1,"i":1,"t":[]}]}"#),
    (SHARED, ".l[] |= (.t[] += 1 | .t[] += 1)", r#"{"base":{"x":1,"t":[9,10,11]},"l":[{"x":1,"t":[9,10,11],"i":0},{"x":1,"t":[9,10,11],"i":1}]}"#, r#"{"base":{"x":1,"t":[7,8,9]},"l":[{"x":1,"t":[7,8,9],"i":0},{"x":1,"t":[7,8,9],"i":1}]}"#),
    (MAPPING, ".l[] |= (.t[] += 1)", r#"{"base":{"x":1,"t":{"p":3,"q":4}},"l":[{"x":1,"t":{"p":3,"q":4},"i":0},{"x":1,"t":{"p":3,"q":4},"i":1}]}"#, r#"{"base":{"x":1,"t":{"p":2,"q":3}},"l":[{"x":1,"t":{"p":2,"q":3},"i":0},{"x":1,"t":{"p":2,"q":3},"i":1}]}"#),
    (MIXED, ".m |= (del(.x) | .t[].p = 3)", r#"{"base":{"t":[{"p":3},3]},"m":{"t":[{"p":3},3],"i":0}}"#, r#"{"base":{"x":1,"t":[{"p":1},3]},"m":{"t":[{"p":3},3],"i":0}}"#),
];

#[test]
fn test_a_body_that_writes_list_items_runs_on_the_sources_node_6838() -> Result<()> {
    for (document, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_the_list_bodies_that_still_change_only_the_copy_6838() -> Result<()> {
    for (document, filter, yq, ours) in STILL_DIVERGENT {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*ours, 0), "{filter}");
        assert_ne!(ours, yq, "{filter} now matches yq: move the row to ROWS");
    }
    Ok(())
}

/// The merge keys and the comments stay.
#[test]
fn test_the_yaml_of_a_list_body_6838() -> Result<()> {
    let document =
        "base: &base\n  x: 1\nm:\n  <<: *base # m\n  t:\n    - p: 1 # one\n    - p: 2 # two\n";
    let want =
        "base: &base {}\nm:\n  !!merge <<: *base # m\n  t:\n    - p: 9 # one\n    - p: 9 # two\n";
    let (stdout, code) = run_yq_stdin(".m |= (del(.x) | .t[].p = 9)", document, &[])?;
    assert_eq!((stdout.as_str(), code), (want, 0));
    Ok(())
}

/// Past 16 targets such a body keeps to the copies (yq: `[{"t":[3,3]},{"t":[3,3]}]`).
#[test]
fn test_a_list_body_at_many_mappings_6838() -> Result<()> {
    let items = "  - {<<: *base}\n".repeat(17);
    let document = format!("base: &base {{x: 1, t: [5, 6]}}\nl:\n{items}");
    let filter = ".l[] |= (del(.x) | .t[] = 3) | [.base, .l[16]]";
    let (stdout, code) = run_yq_stdin(filter, &document, JSON)?;
    let want = r#"[{"x":1,"t":[5,6]},{"t":[3,3]}]"#;
    assert_eq!((stdout.trim_end(), code), (want, 0));
    Ok(())
}
