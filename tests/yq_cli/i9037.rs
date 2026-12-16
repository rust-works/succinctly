//! #9037: a write of scalar arithmetic writes the node yq computes on a copy of the left operand,
//! retagged (`!!int 5 # k` plus `1.5` is `!!float 6.5 # k`), as `=` writes a copy; so does a
//! construction entry carried on by `. OP literal` stages. The write passes left a bare node, or the
//! target's own without the core tag the new value no longer has. Every expected output was
//! captured from yq v4.53.3; `DOC` stands for the document as read.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str =
    "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n";

/// `(filter, yq's output)`, with each copy of the input written `{DOC}`.
const ROWS: &[(&str, &str)] = &[
    (".x = .k + .f", "{DOC}x: !!float 6.5 # k\n"),
    (".x = .k - .f", "{DOC}x: !!float 3.5 # k\n"),
    (".x = .k * .f", "{DOC}x: !!float 7.5 # k\n"),
    (".x = .k / 2", "{DOC}x: !!float 2.5 # k\n"),
    (".x = .a + .b", "{DOC}x: 7 # a\n"),
    (".x = .b + .a", "{DOC}x: 7 # b\n"),
    (".x = .q + .s", "{DOC}x: \"qx\" # q\n"),
    (".x = .a * .q", "{DOC}x: \"qqqqq\" # q\n"),
    (".x = .k + .q", "{DOC}x: !!str 5q # k\n"),
    (".x = .c + 1", "{DOC}x: !foo 5 # c\n"),
    (".x = .n + 1", "{DOC}x: 4 # n\n"),
    (".x = 1 + .a", "{DOC}x: 6\n"),
    (".k = .k + .f", "k: !!float 6.5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".a = .a + .b", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 7 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".a = .b + .a", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 7 # b\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".n = .n + 1", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 4 # n\nc: !foo 4 # c\n"),
    (".k += .f", "k: !!float 6.5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".k -= .f", "k: !!float 3.5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".k *= .f", "k: !!float 7.5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".a += .b", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 7 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".a += 1", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 6 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".q += .s", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"qx\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".n += 1", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 4 # n\nc: !foo 4 # c\n"),
    (".c += 1", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 5 # c\n"),
    (".k |= . + 1.5", "k: !!float 6.5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".a |= . + 1", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 6 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".k |= . * 2", "k: !!int 10 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".x = .k + .f | .y = 1", "{DOC}x: !!float 6.5 # k\ny: 1\n"),
    (".y = 1 | .x = .k + .f", "{DOC}y: 1\nx: !!float 6.5 # k\n"),
    ("[.k + .f | . + 1]", "- !!float 7.5 # k\n"),
    ("del(.s) | .x = .k + .f", "k: !!int 5 # k\nf: 1.5\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\nx: !!float 6.5 # k\n"),
    (".y = 1 | .a = .b + .a", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 7 # b\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\ny: 1\n"),
    (".x = .k + .f | .k = 1", "k: !!int 1 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 5 # a\nb: 2 # b\nn: &na 3 # n\nc: !foo 4 # c\nx: !!float 6.5 # k\n"),
    (".a += 1 | .b += 1", "k: !!int 5 # k\nf: 1.5\ns: x\nq: \"q\" # q\na: 6 # a\nb: 3 # b\nn: &na 3 # n\nc: !foo 4 # c\n"),
    (".x = .q + \"z\" | .y = 1", "{DOC}x: \"qz\" # q\ny: 1\n"),
    (".x = (.k + .f) | .y = 1", "{DOC}x: !!float 6.5 # k\ny: 1\n"),
    ("[.a + .b | . * 2]", "- 14 # a\n"),
    ("[.q + \"z\" | . + \"w\"]", "- \"qzw\" # q\n"),
    ("[(.k + .f) | . - 1]", "- !!float 5.5 # k\n"),
    ("{\"x\": .k + .f | . + 1}", "x: !!float 7.5 # k\n"),
];

#[test]
fn test_9037_scalar_arithmetic_writes_keep_the_computed_node() -> Result<()> {
    for &(filter, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want.replace("{DOC}", DOC), "{filter}");
    }
    Ok(())
}

/// A construction entry carried on by `. OP literal` keeps the other entries' nodes, and one that
/// computes from no node (`null + 1`) or adds a container is left to the routes it had before.
#[test]
fn test_9037_arithmetic_tail_beside_other_entries() -> Result<()> {
    let doc = "arr:\n  - 1 # one\n  - 2\nc: 3 # cc\nd:\n  e: 1 # e\nk: !!int 5 # k\nf: 1.5\n";
    for (filter, want) in [
        ("[.c, (.k + .f | . + 1)]", "- 3 # cc\n- !!float 7.5 # k\n"),
        ("[.c, .x + .y | . + 1]", "- 3 # cc\n"),
        ("[.c, ([.d | keys] + [.c] | .[0])]", "- 3 # cc\n- - e\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}
