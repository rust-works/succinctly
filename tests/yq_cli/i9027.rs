//! #9027: yq computes a scalar `+`, `-`, `*`, `/` or `%` on a copy of the left node, which keeps
//! that node's comment and style (`5 # a` plus `2 # b` is `7 # a`); a string repetition then takes
//! the string node's comments, and its style and tagged-ness where the left node has neither a
//! style nor a tag. The traced reshape route took the right operand's comment and quoting. Every
//! expected output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "a: 5 # a\nb: 2 # b\nf: 1.5\ns: x # s\nk: !!int 5 # k\nq: \"q\" # q\nsq: 'y' # sq\nn: 3 # n\nt: \"z\" # t\no: 1 # o\np: 1 # p\nu: true # u\nz: null # z\nc: !foo 2 # c\nw: 2 # w\nr: !!str 3 # r\nv: false # v\ng: 2.0 # g\nrq: !!str \"3\" # rq\ncy: !foo \"y\" # cy\n";

/// `(filter, yq's output)`.
const ROWS: &[(&str, &str)] = &[
    // Numbers: the left node's comment, or none from a literal.
    ("[.a + .b]", "- 7 # a\n"),
    ("[.f + .b]", "- 3.5\n"),
    ("[.a * .b]", "- 10 # a\n"),
    ("[.s * .a]", "- xxxxx # s\n"),
    ("[.a * .s]", "- xxxxx # s\n"),
    ("[.a - .b]", "- 3 # a\n"),
    ("[.a / .b]", "- 2.5 # a\n"),
    ("[.a % .b]", "- 1 # a\n"),
    ("[1 + .b]", "- 3\n"),
    ("[.o * .p]", "- 1 # o\n"),
    ("[.s + .z]", "- x # s\n"),
    ("[.s * .z]", "- x # s\n"),
    ("[.o * .z]", "- 1 # o\n"),
    // String `+`: the left node's quoting and comment.
    ("[.q + .s]", "- \"qx\" # q\n"),
    ("[.s + .q]", "- xq # s\n"),
    ("[\"x\" + .q]", "- xq\n"),
    ("[.sq + .q]", "- 'yq' # sq\n"),
    ("[.a + .q]", "- 5q # a\n"),
    ("[.w + .r]", "- \"23\" # w\n"),
    // Repetition: the string node's comment, and its quoting under a plain left.
    ("[.q * .n]", "- \"qqq\" # q\n"),
    ("[.n * .q]", "- \"qqq\" # q\n"),
    ("[.sq * .a]", "- 'yyyyy' # sq\n"),
    ("[.q * .k]", "- \"qqqqq\" # q\n"),
    ("[.r * .w]", "- !!str 33 # r\n"),
    // Tags: an explicit left tag is a style, which the string node does not replace.
    ("[.k + .q]", "- !!str 5q # k\n"),
    ("[.k * .q]", "- !!str qqqqq # q\n"),
    ("[.c + .q]", "- !!str 2q # c\n"),
    ("[.w * .r]", "- !!str 33 # r\n"),
    ("[.w * .rq]", "- !!str \"33\" # rq\n"),
    ("[.k * .rq]", "- !!str 33333 # rq\n"),
    ("[.k * .c]", "- !!int 10 # k\n"),
    ("[.w * .cy]", "- !foo \"yy\" # cy\n"),
    ("[.k * .cy]", "- !foo yyyyy # cy\n"),
    ("[.f * .g]", "- !!float 3\n"),
    ("{\"x\": .a + .b}", "x: 7 # a\n"),
];

#[test]
fn test_9027_scalar_arithmetic_keeps_the_left_node() -> Result<()> {
    for &(filter, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

/// `map` and `map_values` replay the same arithmetic on each item, and a repetition from a number
/// takes the string node's anchor, not the number's. Captured from yq v4.53.3.
#[test]
fn test_9027_map_and_repetition_anchor() -> Result<()> {
    let list = "l:\n  - 5 # a\n  - 2 # b\nm:\n  x: 5 # x\nkk:\n  - !!int 5 # k\n";
    let anchors = "n: &na 3 # n\nt: \"t\"\nq: &qa \"q\" # q\n";
    for (doc, filter, want) in [
        (list, ".l | map(. - 1)", "- 4 # a\n- 1 # b\n"),
        (list, ".l | map(1 + .)", "- 6\n- 3\n"),
        (list, ".l | map(\"q\" * .)", "- qqqqq\n- qq\n"),
        (list, ".l | map(. * \"q\")", "- qqqqq # a\n- qq # b\n"),
        (list, ".m | map_values(. - 1)", "x: 4 # x\n"),
        (list, ".kk | map(. + 1.5)", "- !!float 6.5 # k\n"),
        (list, ".kk | map(. - 1.5)", "- !!float 3.5 # k\n"),
        (anchors, "[.n * .t]", "- \"ttt\" # n\n"),
        (anchors, "[.n * .q]", "- &qa \"qqq\" # q\n"),
        (anchors, "[.n + 1]", "- &na 4 # n\n"),
        (
            anchors,
            "{\"x\": .n * .t, \"y\": .n}",
            "x: \"ttt\" # n\ny: &na 3 # n\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}
