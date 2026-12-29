//! #2505: an assignment with several targets reads its construction again for each, so in
//! `(.l, .c) = [.l, .e]` the `.l` in `c` is the array just written, whose slots are not the aliases
//! the document held there. A write below such a slot does not reach the anchor.
//! Expected values are captured from yq v4.53.3 unless a row says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

const SAME: &str = "a: &x {r: 1}\nl: [0, *x]\ne: {r: 1}\nm: {p: [0, *x], q: *x}\n";
const THRO: &str = "y: &y {r: 1}\na: &x [*y, {r: 1}]\nb: *x\n";
const SCAL: &str = "a: &x 1\nb: *x\nl: [2, *x]\nm: {p: 0, q: *x}\nd: *x\n";
const HOME: &str = "y: &y {r: 1}\nw: {a: &x [*y, 2]}\nb: *x\n";
const JSON: [&str; 2] = ["-o=json", "-I=0"];

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, json) in rows {
        let json = (json.to_string(), 0);
        assert_eq!(run_yq_stdin(filter, input, &JSON)?, json, "json {filter}");
        let (yaml, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(run_yq_stdin(".", &yaml, &JSON)?, json, "reread {filter}");
    }
    Ok(())
}

/// Each of these wrote the 9 into the anchor, and so into every alias of it, too.
#[test]
fn test_a_slot_that_is_no_alias_does_not_write_the_anchor_2505() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (SAME, "(.l, .c) = [.l, .e] | .c[0][1].r = 9", "{\"a\":{\"r\":1},\"l\":[[0,{\"r\":1}],{\"r\":1}],\"e\":{\"r\":1},\"m\":{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},\"c\":[[[0,{\"r\":1}],{\"r\":9}],{\"r\":1}]}\n"),
        (SAME, "(.m.p, .c) = [.m.p, .e] | .c[0][1].r = 9", "{\"a\":{\"r\":1},\"l\":[0,{\"r\":1}],\"e\":{\"r\":1},\"m\":{\"p\":[[0,{\"r\":1}],{\"r\":1}],\"q\":{\"r\":1}},\"c\":[[[0,{\"r\":1}],{\"r\":9}],{\"r\":1}]}\n"),
        (SAME, "(.m.p, .c) = [.m, .e] | .c[0].p[1].r = 9", "{\"a\":{\"r\":1},\"l\":[0,{\"r\":1}],\"e\":{\"r\":1},\"m\":{\"p\":[{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},{\"r\":1}],\"q\":{\"r\":1}},\"c\":[{\"p\":[{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},{\"r\":9}],\"q\":{\"r\":1}},{\"r\":1}]}\n"),
        (SAME, "(.l, .c) = [., .e] | .c[0].l[1].r = 9", "{\"a\":{\"r\":1},\"l\":[{\"a\":{\"r\":1},\"l\":[0,{\"r\":1}],\"e\":{\"r\":1},\"m\":{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},\"c\":null},{\"r\":1}],\"e\":{\"r\":1},\"m\":{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},\"c\":[{\"a\":{\"r\":1},\"l\":[{\"a\":{\"r\":1},\"l\":[0,{\"r\":1}],\"e\":{\"r\":1},\"m\":{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},\"c\":null},{\"r\":9}],\"e\":{\"r\":1},\"m\":{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},\"c\":null},{\"r\":1}]}\n"),
        (SAME, "(.l, .c) = [[.l], .e] | .c[0][0][1].r = 9", "{\"a\":{\"r\":1},\"l\":[[[0,{\"r\":1}]],{\"r\":1}],\"e\":{\"r\":1},\"m\":{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},\"c\":[[[[[0,{\"r\":1}]],{\"r\":9}]],{\"r\":1}]}\n"),
        (SAME, ".z = 1 | (.l, .c) = [.l, .e] | .c[0][1].r = 9", "{\"a\":{\"r\":1},\"l\":[[0,{\"r\":1}],{\"r\":1}],\"e\":{\"r\":1},\"m\":{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},\"z\":1,\"c\":[[[0,{\"r\":1}],{\"r\":9}],{\"r\":1}]}\n"),
        (THRO, "(.a, .c) = [.b[1], .b[0]] | .c[1].r = 9", "{\"y\":{\"r\":1},\"a\":[{\"r\":1},{\"r\":1}],\"b\":[{\"r\":1},{\"r\":1}],\"c\":[{\"r\":1},{\"r\":9}]}\n"),
        (SAME, "(.l, .c) = [.l, (.a | select(true))] | .c[0][1].r = 9", "{\"a\":{\"r\":1},\"l\":[[0,{\"r\":1}],{\"r\":1}],\"e\":{\"r\":1},\"m\":{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},\"c\":[[[0,{\"r\":1}],{\"r\":9}],{\"r\":1}]}\n"),
    ];
    check(&rows)
}

/// The slots that do hold the alias stay linked.
#[test]
fn test_the_other_slots_stay_linked_2505() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        // The first target replaces the mapping around the anchor, not the node `.b` still reads.
        (HOME, "(.w, .c) = [.b[0]] | .y.r = 5", "{\"y\":{\"r\":5},\"w\":[{\"r\":5}],\"b\":[{\"r\":5},2],\"c\":[{\"r\":5}]}\n"),
        // yq has 5 for each 1 in "c" here: a copy of a node this write made keeps the old value.
        (SCAL, "(.m.p, .c) = {\"k\": .m.p, \"b\": .b} | .a = 5", "{\"a\":5,\"b\":5,\"l\":[2,5],\"m\":{\"p\":{\"k\":0,\"b\":5},\"q\":5},\"d\":5,\"c\":{\"k\":{\"k\":0,\"b\":1},\"b\":5}}\n"),
        // The slot of `.l` that `.b` fills again is still an alias of the same anchor.
        (SCAL, "(.l, .c) = [.l, .b] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[[2,5],5],\"m\":{\"p\":0,\"q\":5},\"d\":5,\"c\":[[[2,1],5],5]}\n"),
        (SCAL, "(.m.p, .c) = [.m] | .a = 5", "{\"a\":5,\"b\":5,\"l\":[2,5],\"m\":{\"p\":[{\"p\":0,\"q\":5}],\"q\":5},\"d\":5,\"c\":[{\"p\":[{\"p\":0,\"q\":1}],\"q\":5}]}\n"),
    ];
    check(&rows)
}

/// The new slot is an alias here, put there by a computed member, which no link is made for: yq
/// writes `a`, and the write stays in `c` (limitations.md).
#[test]
fn test_a_slot_a_computed_member_fills_is_written_alone_2505() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (SAME, "(.l, .c) = [.l, (.m.q // 0)] | .c[0][1].r = 9", "{\"a\":{\"r\":1},\"l\":[[0,{\"r\":1}],{\"r\":1}],\"e\":{\"r\":1},\"m\":{\"p\":[0,{\"r\":1}],\"q\":{\"r\":1}},\"c\":[[[0,{\"r\":1}],{\"r\":9}],{\"r\":1}]}\n"),
    ];
    check(&rows)
}
