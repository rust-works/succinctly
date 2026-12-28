//! #9879: an alias written after a mapping that merges its anchor's mapping names the anchored node,
//! not the member the merging mapping shows. With two sources holding the key, a write through `z`
//! (`l: {<<: [*b, *c]}`, `z: *i`, `&i` on `b.a`) landed in `c.a`, the source a write through `.l.a`
//! goes to. Every row is a live yq v4.53.3 capture (`yq -o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin;

/// `b` and `c` both hold `a`; the alias comes after the mapping that merges them.
const TWO: &str = "b: &b {a: &i {p: 5}}\nc: &c {a: {p: 9}}\nl: {<<: [*b, *c]}\nz: *i\n";
/// The same with the anchored node below the shared key.
const NEST: &str = "b: &b {a: {q: &i {p: 5}}}\nc: &c {a: {q: {p: 9}}}\nl: {<<: [*b, *c]}\nz: *i\n";
/// One alias before the merging mapping and one after.
const BOTH: &str = "b: &b {a: &i {p: 5}}\nc: &c {a: {p: 9}}\nz: *i\nl: {<<: [*b, *c]}\ny: *i\n";
/// The shared key holds a list.
const LIST: &str = "b: &b {a: &i [1, 2]}\nc: &c {a: [8, 9]}\nl: {<<: [*b, *c]}\nz: *i\n";
/// The second source takes the anchor's name over, with an equal value.
const RENAMED: &str = "b: &b {a: &i {p: 5}}\nc: &c {a: &i {p: 5}}\nl: {<<: [*b, *c]}\nz: *i\n";
/// A node outside the merge takes the name over.
const RENAMED_ONE: &str = "b: &b {a: &i {p: 5}}\nc: {a: &i {p: 9}}\nl: {<<: *b}\nz: *i\n";
/// The merged member is itself an alias, and its name is taken over before the merge.
const RENAMED_ALIAS: &str = "a: &i {p: 1}\nb: &b {y: *i}\nc: &i {p: 1}\nl: {<<: *b}\nz: *i\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (TWO, ".z.p = 3", r#"{"b":{"a":{"p":3}},"c":{"a":{"p":9}},"l":{"a":{"p":3}},"z":{"p":3}}"#),
    (TWO, ".z.p += 1", r#"{"b":{"a":{"p":6}},"c":{"a":{"p":9}},"l":{"a":{"p":6}},"z":{"p":6}}"#),
    (TWO, "del(.z.p)", r#"{"b":{"a":{}},"c":{"a":{"p":9}},"l":{"a":{}},"z":{}}"#),
    (TWO, ".z.q = 1", r#"{"b":{"a":{"p":5,"q":1}},"c":{"a":{"p":9}},"l":{"a":{"p":5,"q":1}},"z":{"p":5,"q":1}}"#),
    (TWO, ".z |= (.p = 3)", r#"{"b":{"a":{"p":3}},"c":{"a":{"p":9}},"l":{"a":{"p":3}},"z":{"p":3}}"#),
    (TWO, "with(.z; .p = 3)", r#"{"b":{"a":{"p":3}},"c":{"a":{"p":9}},"l":{"a":{"p":3}},"z":{"p":3}}"#),
    (TWO, ".z[] = 3", r#"{"b":{"a":{"p":3}},"c":{"a":{"p":9}},"l":{"a":{"p":3}},"z":{"p":3}}"#),
    (TWO, ".[].p = 3", r#"{"b":{"a":{"p":3},"p":3},"c":{"a":{"p":9},"p":3},"l":{"a":{"p":3},"p":3},"z":{"p":3}}"#),
    (TWO, ".z.p = 3 | .b.a.p += 1", r#"{"b":{"a":{"p":4}},"c":{"a":{"p":9}},"l":{"a":{"p":4}},"z":{"p":4}}"#),
    // A write through the member itself still goes to the last source.
    (TWO, ".l.a.p = 3 | .z.p = 4", r#"{"b":{"a":{"p":4}},"c":{"a":{"p":3}},"l":{"a":{"p":4}},"z":{"p":4}}"#),
    (TWO, ".b.a = {\"p\": 1} | .z.p = 3", r#"{"b":{"a":{"p":3}},"c":{"a":{"p":9}},"l":{"a":{"p":3}},"z":{"p":3}}"#),
    // The node stays in `l` and `z` when its source goes.
    (TWO, "del(.b) | .z.p = 3", r#"{"c":{"a":{"p":9}},"l":{"a":{"p":3}},"z":{"p":3}}"#),
    (NEST, ".z.p = 3", r#"{"b":{"a":{"q":{"p":3}}},"c":{"a":{"q":{"p":9}}},"l":{"a":{"q":{"p":3}}},"z":{"p":3}}"#),
    (NEST, "del(.z.p)", r#"{"b":{"a":{"q":{}}},"c":{"a":{"q":{"p":9}}},"l":{"a":{"q":{}}},"z":{}}"#),
    (BOTH, ".y.p = 3", r#"{"b":{"a":{"p":3}},"c":{"a":{"p":9}},"z":{"p":3},"l":{"a":{"p":3}},"y":{"p":3}}"#),
    (LIST, ".z[0] = 3", r#"{"b":{"a":[3,2]},"c":{"a":[8,9]},"l":{"a":[3,2]},"z":[3,2]}"#),
    (LIST, "del(.z[0])", r#"{"b":{"a":[2]},"c":{"a":[8,9]},"l":{"a":[2]},"z":[2]}"#),
    // An alias names the last node with the name, however often a merge shows an earlier one again.
    (RENAMED, ".z.p = 3", r#"{"b":{"a":{"p":5}},"c":{"a":{"p":3}},"l":{"a":{"p":5}},"z":{"p":3}}"#),
    (RENAMED_ONE, ".z.p = 3", r#"{"b":{"a":{"p":5}},"c":{"a":{"p":3}},"l":{"a":{"p":5}},"z":{"p":3}}"#),
    (RENAMED_ALIAS, ".c.p = 3", r#"{"a":{"p":1},"b":{"y":{"p":1}},"c":{"p":3},"l":{"y":{"p":1}},"z":{"p":3}}"#),
    (RENAMED_ALIAS, ".l.y.p = 3", r#"{"a":{"p":3},"b":{"y":{"p":3}},"c":{"p":1},"l":{"y":{"p":3}},"z":{"p":1}}"#),
];

#[test]
fn a_write_through_an_alias_reaches_its_anchor_past_a_shared_merge_key_9879() -> Result<()> {
    for (doc, filter, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (*want, 0),
            "`{filter}` over:\n{doc}"
        );
    }
    Ok(())
}

#[test]
fn the_yaml_of_such_a_write_keeps_its_marks_9879() -> Result<()> {
    let (out, code) = run_yq_stdin(".z.p = 3", TWO, &[])?;
    let want = "b: &b {a: &i {p: 3}}\nc: &c {a: {p: 9}}\nl: {!!merge <<: [*b, *c]}\nz: *i\n";
    assert_eq!((out.as_str(), code), (want, 0));
    Ok(())
}
