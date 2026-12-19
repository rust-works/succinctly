//! #9269: an alias inside a node whose `&anchor` a `del` or a write took away moves with the node to
//! the positions that still name it, so a later write through it, or to it, reaches all of them.
//! Before, the alias was dropped with the removed position.
//!
//! Every `-o=json` row is yq v4.53.3's answer.

use anyhow::Result;

use crate::run_yq_stdin;

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn an_alias_beside_its_anchor_in_the_removed_node_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | .d.p = 9", r#"{"b":{"r":{"p":9},"q":{"p":9}},"c":{"r":{"p":9},"q":{"p":9}},"d":{"p":9}}"#),
        ("del(.a) | .b.q.p = 9", r#"{"b":{"r":{"p":9},"q":{"p":9}},"c":{"r":{"p":9},"q":{"p":9}},"d":{"p":9}}"#),
        ("del(.a) | .b.r.p = 9", r#"{"b":{"r":{"p":9},"q":{"p":9}},"c":{"r":{"p":9},"q":{"p":9}},"d":{"p":9}}"#),
        ("del(.a) | .c.q.p = 9", r#"{"b":{"r":{"p":9},"q":{"p":9}},"c":{"r":{"p":9},"q":{"p":9}},"d":{"p":9}}"#),
        ("del(.a) | .c.r.p = 9", r#"{"b":{"r":{"p":9},"q":{"p":9}},"c":{"r":{"p":9},"q":{"p":9}},"d":{"p":9}}"#),
        ("del(.a) | .b = 5 | .d.p = 9", r#"{"b":5,"c":{"r":{"p":9},"q":{"p":9}},"d":{"p":9}}"#),
        ("del(.a) | del(.b.q.p)", r#"{"b":{"r":{},"q":{}},"c":{"r":{},"q":{}},"d":{}}"#),
        ("del(.a) | .d = 3 | .c.q.p = 9", r#"{"b":{"r":{"p":9},"q":{"p":9}},"c":{"r":{"p":9},"q":{"p":9}},"d":3}"#),
        ("del(.a) | .b.r = 5 | .c.q.p = 9", r#"{"b":{"r":5,"q":5},"c":{"r":5,"q":5},"d":5}"#),
    ];
    check("a: &n {r: &m {p: 1}, q: *m}\nb: *n\nc: *n\nd: *m\n", rows)
}

#[test]
fn an_alias_of_an_outside_anchor_in_the_removed_node_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | .m.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.a) | .d.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.a) | .b.q.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.a) | .c.q.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.a) | .b.k = 7 | .m.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"k":7},"c":{"q":{"p":9},"k":7},"d":{"p":9}}"#),
        ("del(.a) | .m.p = 9 | .b.k = 7", r#"{"m":{"p":9},"b":{"q":{"p":9},"k":7},"c":{"q":{"p":9},"k":7},"d":{"p":9}}"#),
        ("del(.a) | .b = 5 | .m.p = 9", r#"{"m":{"p":9},"b":5,"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.a) | del(.m) | .d.p = 9", r#"{"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.a) | del(.m) | .c.q.p = 9", r#"{"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.a) | del(.b) | .m.p = 9", r#"{"m":{"p":9},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.a) | del(.d.p)", r#"{"m":{},"b":{"q":{},"k":2},"c":{"q":{},"k":2},"d":{}}"#),
        (r#"del(.a) | .m = {"p": 3} | .d.p = 9"#, r#"{"m":{"p":9},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        (r#"del(.a) | .m = {"p": 3} | .b.q.p = 9"#, r#"{"m":{"p":9},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
    ];
    check(
        "m: &m {p: 1}\na: &n {q: *m, k: 2}\nb: *n\nc: *n\nd: *m\n",
        rows,
    )
}

#[test]
fn an_alias_in_a_removed_sequence_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | .m.p = 9", r#"{"m":{"p":9},"b":[{"p":9},5],"c":{"h":[{"p":9},5]},"d":{"p":9}}"#),
        ("del(.a) | .b[0].p = 9", r#"{"m":{"p":9},"b":[{"p":9},5],"c":{"h":[{"p":9},5]},"d":{"p":9}}"#),
        ("del(.a) | .c.h[0].p = 9", r#"{"m":{"p":9},"b":[{"p":9},5],"c":{"h":[{"p":9},5]},"d":{"p":9}}"#),
        ("del(.a) | .b[1] = 6 | .d.p = 9", r#"{"m":{"p":9},"b":[{"p":9},6],"c":{"h":[{"p":9},6]},"d":{"p":9}}"#),
        ("del(.a) | del(.b[1]) | .m.p = 9", r#"{"m":{"p":9},"b":[{"p":9}],"c":{"h":[{"p":9}]},"d":{"p":9}}"#),
    ];
    check(
        "m: &m {p: 1}\na: &n [*m, 5]\nb: *n\nc: {h: *n}\nd: *m\n",
        rows,
    )
}

#[test]
fn a_detached_node_inside_another_removed_node_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | .m.p = 9", r#"{"m":{"p":9},"b":{"z":{"w":{"q":{"p":9}}}},"c":{"z":{"w":{"q":{"p":9}}}},"e":{"w":{"q":{"p":9}}},"d":{"p":9}}"#),
        ("del(.a) | .c.z.w.q.p = 9", r#"{"m":{"p":9},"b":{"z":{"w":{"q":{"p":9}}}},"c":{"z":{"w":{"q":{"p":9}}}},"e":{"w":{"q":{"p":9}}},"d":{"p":9}}"#),
        ("del(.a) | .e.w.q.p = 9", r#"{"m":{"p":9},"b":{"z":{"w":{"q":{"p":9}}}},"c":{"z":{"w":{"q":{"p":9}}}},"e":{"w":{"q":{"p":9}}},"d":{"p":9}}"#),
        ("del(.a) | .b.z.w.q.p = 9", r#"{"m":{"p":9},"b":{"z":{"w":{"q":{"p":9}}}},"c":{"z":{"w":{"q":{"p":9}}}},"e":{"w":{"q":{"p":9}}},"d":{"p":9}}"#),
        ("del(.a) | del(.b) | .m.p = 9", r#"{"m":{"p":9},"c":{"z":{"w":{"q":{"p":9}}}},"e":{"w":{"q":{"p":9}}},"d":{"p":9}}"#),
        ("del(.a) | del(.b) | .c.z.w.q.p = 9", r#"{"m":{"p":9},"c":{"z":{"w":{"q":{"p":9}}}},"e":{"w":{"q":{"p":9}}},"d":{"p":9}}"#),
    ];
    check(
        "m: &m {p: 1}\na: &n {w: {q: *m}}\nb: &o {z: *n}\nc: *o\ne: *n\nd: *m\n",
        rows,
    )
}

#[test]
fn one_surviving_alias_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | .m.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9}}}"#),
        ("del(.a) | .b.q.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9}}}"#),
    ];
    check("m: &m {p: 1}\na: &n {q: *m}\nb: *n\n", rows)
}

#[test]
fn an_alias_under_a_replaced_container_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".w = 5 | .m.p = 9", r#"{"m":{"p":9},"w":5,"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        (".w = 5 | .c.q.p = 9", r#"{"m":{"p":9},"w":5,"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        (".w = 5 | .b.k = 7 | .d.p = 9", r#"{"m":{"p":9},"w":5,"b":{"q":{"p":9},"k":7},"c":{"q":{"p":9},"k":7},"d":{"p":9}}"#),
        (r#".w = {"a": 3} | .m.p = 9"#, r#"{"m":{"p":9},"w":{"a":3},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        (r#".w = {"a": 3} | .c.q.p = 9"#, r#"{"m":{"p":9},"w":{"a":3},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        (r#".w = {"a": 3} | .b.k = 7 | .d.p = 9"#, r#"{"m":{"p":9},"w":{"a":3},"b":{"q":{"p":9},"k":7},"c":{"q":{"p":9},"k":7},"d":{"p":9}}"#),
        (r#".w |= {"z": 1} | .m.p = 9"#, r#"{"m":{"p":9},"w":{"z":1},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        (r#".w |= {"z": 1} | .c.q.p = 9"#, r#"{"m":{"p":9},"w":{"z":1},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        (r#".w |= {"z": 1} | .b.k = 7 | .d.p = 9"#, r#"{"m":{"p":9},"w":{"z":1},"b":{"q":{"p":9},"k":7},"c":{"q":{"p":9},"k":7},"d":{"p":9}}"#),
        ("del(.w) | .m.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.w) | .c.q.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.w) | .b.k = 7 | .d.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"k":7},"c":{"q":{"p":9},"k":7},"d":{"p":9}}"#),
        ("del(.w.a) | .m.p = 9", r#"{"m":{"p":9},"w":{},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.w.a) | .c.q.p = 9", r#"{"m":{"p":9},"w":{},"b":{"q":{"p":9},"k":2},"c":{"q":{"p":9},"k":2},"d":{"p":9}}"#),
        ("del(.w.a) | .b.k = 7 | .d.p = 9", r#"{"m":{"p":9},"w":{},"b":{"q":{"p":9},"k":7},"c":{"q":{"p":9},"k":7},"d":{"p":9}}"#),
    ];
    check(
        "m: &m {p: 1}\nw: {a: &n {q: *m, k: 2}}\nb: *n\nc: *n\nd: *m\n",
        rows,
    )
}

#[test]
fn an_alias_whose_anchor_is_removed_too_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a, .b) | .m.p = 9", r#"{"m":{"p":9},"c":{"q":{"p":9}}}"#),
        ("del(.a, .b) | .c.q.p = 9", r#"{"m":{"p":9},"c":{"q":{"p":9}}}"#),
    ];
    check("m: &m {p: 1}\na: &n {q: *m}\nb: *n\nc: *n\n", rows)
}

#[test]
fn a_chain_of_removed_nodes_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.e) | .m.p = 9", r#"{"m":{"p":9},"a":{"q":{"p":9}},"b":{"z":{"q":{"p":9}}},"c":{"z":{"q":{"p":9}}}}"#),
        ("del(.e) | .a.q.p = 9", r#"{"m":{"p":9},"a":{"q":{"p":9}},"b":{"z":{"q":{"p":9}}},"c":{"z":{"q":{"p":9}}}}"#),
        ("del(.e) | .c.z.q.p = 9", r#"{"m":{"p":9},"a":{"q":{"p":9}},"b":{"z":{"q":{"p":9}}},"c":{"z":{"q":{"p":9}}}}"#),
        ("del(.a) | .m.p = 9", r#"{"m":{"p":9},"e":{"z":{"q":{"p":9}}},"b":{"z":{"q":{"p":9}}},"c":{"z":{"q":{"p":9}}}}"#),
        ("del(.a) | del(.e) | .m.p = 9", r#"{"m":{"p":9},"b":{"z":{"q":{"p":9}}},"c":{"z":{"q":{"p":9}}}}"#),
        ("del(.e) | del(.a) | .c.z.q.p = 9", r#"{"m":{"p":9},"b":{"z":{"q":{"p":9}}},"c":{"z":{"q":{"p":9}}}}"#),
        ("del(.a, .e) | .m.p = 9", r#"{"m":{"p":9},"b":{"z":{"q":{"p":9}}},"c":{"z":{"q":{"p":9}}}}"#),
    ];
    check(
        "m: &m {p: 1}\na: &n {q: *m}\ne: &o {z: *n}\nb: *o\nc: *o\n",
        rows,
    )
}

#[test]
fn two_aliases_in_the_removed_node_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | .b.q.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"r":{"p":9}},"c":{"q":{"p":9},"r":{"p":9}}}"#),
        ("del(.a) | .m.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"r":{"p":9}},"c":{"q":{"p":9},"r":{"p":9}}}"#),
        ("del(.m, .a) | .c.r.p = 9", r#"{"b":{"q":{"p":9},"r":{"p":9}},"c":{"q":{"p":9},"r":{"p":9}}}"#),
        ("del(.m, .a) | .b.q.p = 9", r#"{"b":{"q":{"p":9},"r":{"p":9}},"c":{"q":{"p":9},"r":{"p":9}}}"#),
        ("del(.a) | del(.b.q) | .m.p = 9", r#"{"m":{"p":9},"b":{"r":{"p":9}},"c":{"r":{"p":9}}}"#),
    ];
    check("m: &m {p: 1}\na: &n {q: *m, r: *m}\nb: *n\nc: *n\n", rows)
}

#[test]
fn an_alias_in_a_removed_merge_source_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | .m.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"z":1},"c":{"q":{"p":9}},"d":{"q":{"p":9}}}"#),
        ("del(.a) | .b.q.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"z":1},"c":{"q":{"p":9}},"d":{"q":{"p":9}}}"#),
        ("del(.a) | .d.q.p = 9", r#"{"m":{"p":9},"b":{"q":{"p":9},"z":1},"c":{"q":{"p":9}},"d":{"q":{"p":9}}}"#),
    ];
    check(
        "m: &m {p: 1}\na: &n {q: *m}\nb: {<<: *n, z: 1}\nc: {<<: *n}\nd: *n\n",
        rows,
    )
}

#[test]
fn an_alias_in_a_removed_sequence_item_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.s[0]) | .d.p = 9", r#"{"m":{"p":9},"s":[[{"p":9},2],[{"p":9},2]],"d":{"p":9}}"#),
        ("del(.s[0]) | .s[1][0].p = 9", r#"{"m":{"p":9},"s":[[{"p":9},2],[{"p":9},2]],"d":{"p":9}}"#),
        ("del(.s[0]) | .s[0][1] = 5 | .m.p = 9", r#"{"m":{"p":9},"s":[[{"p":9},5],[{"p":9},5]],"d":{"p":9}}"#),
        ("del(.s[0], .s[1]) | .m.p = 9", r#"{"m":{"p":9},"s":[[{"p":9},2]],"d":{"p":9}}"#),
        ("del(.s[0]) | del(.s[0]) | .m.p = 9", r#"{"m":{"p":9},"s":[[{"p":9},2]],"d":{"p":9}}"#),
    ];
    check("m: &m {p: 1}\ns: [&n [*m, 2], *n, *n]\nd: *m\n", rows)
}

#[test]
fn two_aliases_of_the_node_in_another_anchor_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | .m.p = 9", r#"{"m":{"p":9},"b":{"z":{"v":{"q":{"p":9}}},"y":{"v":{"q":{"p":9}}}},"c":{"z":{"v":{"q":{"p":9}}},"y":{"v":{"q":{"p":9}}}},"d":{"p":9}}"#),
        ("del(.a) | .c.y.v.q.p = 9", r#"{"m":{"p":9},"b":{"z":{"v":{"q":{"p":9}}},"y":{"v":{"q":{"p":9}}}},"c":{"z":{"v":{"q":{"p":9}}},"y":{"v":{"q":{"p":9}}}},"d":{"p":9}}"#),
        ("del(.a) | .b.z.v.q.p = 9", r#"{"m":{"p":9},"b":{"z":{"v":{"q":{"p":9}}},"y":{"v":{"q":{"p":9}}}},"c":{"z":{"v":{"q":{"p":9}}},"y":{"v":{"q":{"p":9}}}},"d":{"p":9}}"#),
        ("del(.a, .b) | .m.p = 9", r#"{"m":{"p":9},"c":{"z":{"v":{"q":{"p":9}}},"y":{"v":{"q":{"p":9}}}},"d":{"p":9}}"#),
        ("del(.a) | .b.y = 1 | .m.p = 9", r#"{"m":{"p":9},"b":{"z":{"v":{"q":{"p":9}}},"y":1},"c":{"z":{"v":{"q":{"p":9}}},"y":1},"d":{"p":9}}"#),
        ("del(.a) | del(.b.z) | .m.p = 9", r#"{"m":{"p":9},"b":{"y":{"v":{"q":{"p":9}}}},"c":{"y":{"v":{"q":{"p":9}}}},"d":{"p":9}}"#),
    ];
    check(
        "m: &m {p: 1}\na: &n {v: {q: *m}}\nb: &o {z: *n, y: *n}\nc: *o\nd: *m\n",
        rows,
    )
}
/// The first position of a node with no anchor left is removed for good, while another one lies in a
/// second removed node and moves.
#[test]
fn a_detached_node_whose_first_position_is_gone_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | del(.x, .b) | .m.p = 9", r#"{"m":{"p":9},"c":{"z":{"q":{"p":9}}},"e":{"q":{"p":9}}}"#),
        ("del(.a) | del(.x, .b) | .c.z.q.p = 9", r#"{"m":{"p":9},"c":{"z":{"q":{"p":9}}},"e":{"q":{"p":9}}}"#),
        ("del(.a) | del(.x, .b) | .e.q.p = 9", r#"{"m":{"p":9},"c":{"z":{"q":{"p":9}}},"e":{"q":{"p":9}}}"#),
    ];
    check(
        "m: &m {p: 1}\na: &n {q: *m}\nx: {y: *n}\nb: &o {z: *n}\nc: *o\ne: *n\n",
        rows,
    )?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | del(.x, .b) | .m.p = 9", r#"{"m":{"p":9},"e":{"q":{"p":9}},"c":{"z":{"q":{"p":9}}}}"#),
        ("del(.a) | del(.x, .b) | .c.z.q.p = 9", r#"{"m":{"p":9},"e":{"q":{"p":9}},"c":{"z":{"q":{"p":9}}}}"#),
    ];
    check(
        "m: &m {p: 1}\na: &n {q: *m}\nx: {y: *n}\ne: *n\nb: &o {z: *n}\nc: *o\n",
        rows,
    )?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | del(.x, .b) | .m.p = 9", r#"{"m":{"p":9},"c":{"z":{"q":{"p":9}}},"d":{"z":{"q":{"p":9}}}}"#),
        ("del(.a) | del(.x, .b) | .c.z.q.p = 9", r#"{"m":{"p":9},"c":{"z":{"q":{"p":9}}},"d":{"z":{"q":{"p":9}}}}"#),
    ];
    check(
        "m: &m {p: 1}\na: &n {q: *m}\nx: {y: *n}\nb: &o {z: *n}\nc: *o\nd: *o\n",
        rows,
    )
}

/// An anchor inside a detached node, at a position that lies inside a second removed node: the
/// detached node is the nearer of the two, so the anchor follows its other positions.
#[test]
fn an_anchor_in_a_detached_node_in_another_removed_node_9269() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | del(.b) | .d.p = 9", r#"{"c":{"z":{"r":{"p":9}}},"e":{"r":{"p":9}},"d":{"p":9}}"#),
        ("del(.a) | del(.b) | .c.z.r.p = 9", r#"{"c":{"z":{"r":{"p":9}}},"e":{"r":{"p":9}},"d":{"p":9}}"#),
        ("del(.a) | del(.b) | .e.r.p = 9", r#"{"c":{"z":{"r":{"p":9}}},"e":{"r":{"p":9}},"d":{"p":9}}"#),
        ("del(.a) | del(.b) | .e.r = 5 | .d.p = 9", r#"{"c":{"z":{"r":5}},"e":{"r":5},"d":5}"#),
    ];
    check(
        "a: &n {r: &r {p: 1}}\nb: &o {z: *n}\nc: *o\ne: *n\nd: *r\n",
        rows,
    )
}

/// What is printed as YAML: an alias whose anchor is still there stays one at every position, and a
/// value with no anchor left is written out.
#[test]
fn the_yaml_output_keeps_the_aliases_it_can_9269() -> Result<()> {
    for (doc, filter, out) in [
        (
            "m: &m {p: 1}\na: &n {q: *m, k: 2}\nb: *n\nc: *n\nd: *m\n",
            "del(.a) | .d.p = 9",
            "m: &m {p: 9}\nb:\n  q: *m\n  k: 2\nc:\n  q: *m\n  k: 2\nd: *m\n",
        ),
        (
            "m: &m {p: 1}\ns: [&n [*m, 2], *n, *n]\nd: *m\n",
            "del(.s[0]) | .d.p = 9",
            "m: &m {p: 9}\ns: [[*m, 2], [*m, 2]]\nd: *m\n",
        ),
        (
            "a: &n {r: &m {p: 1}, q: *m}\nb: *n\nc: *n\nd: *m\n",
            "del(.a) | .d.p = 9",
            "b:\n  r: {p: 9}\n  q:\n    p: 9\nc:\n  r: {p: 9}\n  q:\n    p: 9\nd:\n  p: 9\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}
