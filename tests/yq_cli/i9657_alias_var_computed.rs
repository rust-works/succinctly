//! #9657: a scalar computed from a variable bound to an alias is a new node. A later write to the
//! anchor does not change it, and writing it over an alias replaces the alias. Every expected
//! output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "a: &x [1, 2]\nc: *x\nd: {b: *x}\ns: &s 1\nt: *s\ng: &g 0\n\
                   h: *g\ni: &i 0\nj: *i\nz: 0\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9657_a_scalar_computed_from_a_variable_keeps_its_value() -> Result<()> {
    check(&[
        (".c as $v | ($v | length) as $n | .a[0] = 7 | $n", "0\n"),
        (".c as $v | ($v | type) as $n | .a[0] = 7 | $n", "\"\"\n"),
        (".c as $v | ($v | not) as $n | .a[0] = 7 | $n", "false\n"),
        (
            ".c as $v | ($v | to_string) as $n | .a[0] = 7 | $n",
            "\"*x\"\n",
        ),
        (
            ".c as $v | ($v | to_json(0)) as $n | .a[0] = 7 | $n",
            "\"[1,2]\"\n",
        ),
        (
            ".c as $v | ($v | @json) as $n | .a[0] = 7 | $n",
            "\"[1,2]\"\n",
        ),
        (".t as $v | ($v | length) as $n | .s = 7 | $n", "0\n"),
        (
            ".c as $v | ($v | length) as $n | $n as $m | .a[0] = 7 | $m",
            "0\n",
        ),
        (
            ".c as $v | ($v | length | [.]) as $n | .a[0] = 7 | $n",
            "[0]\n",
        ),
        (
            ".c as $v | ($v | [.] | length) as $n | .a[0] = 7 | $n",
            "1\n",
        ),
        (
            ".d as $v | $v.b as $w | ($w | length) as $n | .a[0] = 7 | $n",
            "0\n",
        ),
        (
            ".c as $v | ($v | select(true)) as $n | .a[0] = 7 | $n",
            "[7,2]\n",
        ),
    ])
}

#[test]
fn test_9657_a_write_of_the_scalar_replaces_an_alias() -> Result<()> {
    check(&[
        (
            ".c as $v | ($v | length) as $n | .z = 0 | .c = $n | .a[0] = 7 | [.a, .c]",
            "[[7,2],0]\n",
        ),
        (
            ".c as $v | ($v | length) as $n | .z = 0 | .c = $n | .a = 5 | [.a, .c]",
            "[5,0]\n",
        ),
        (
            ".c as $v | ($v | length) as $n | .z = 0 | .c = $n | .c = 4 | [.a, .c]",
            "[[1,2],4]\n",
        ),
        (
            ".c as $v | ($v | length) as $n | .z = 0 | .c |= $n | .a = 5 | [.a, .c]",
            "[5,0]\n",
        ),
        (
            ".c as $v | ($v | length) as $n | .c = $n | .a = 5 | [.a, .c]",
            "[5,0]\n",
        ),
        (
            ".c as $v | ($v | length) as $n | .a = 0 | .c = $n | .a = 5 | [.a, .c]",
            "[5,0]\n",
        ),
        (
            ".d as $v | $v.b as $w | ($w | length) as $n | .a = 0 | .c = $n | .a = 5 | [.a, .c]",
            "[5,0]\n",
        ),
        (
            ".a as $v | ($v | length) as $n | .z = 0 | .c = $n | .a = 5 | [.a, .c]",
            "[5,2]\n",
        ),
    ])
}

#[test]
fn test_9657_a_scalar_equal_to_the_anchor_is_no_alias() -> Result<()> {
    check(&[
        (
            ".h as $v | ($v | length) as $n | .h = $n | .g = 5 | [.g, .h]",
            "[5,0]\n",
        ),
        (
            ".h as $v | ($v | length) as $n | .z = 9 | .h = $n | .g = 5 | [.g, .h]",
            "[5,0]\n",
        ),
        (
            ".h as $v | ($v | length) as $n | .z = 9 | .h |= $n | .g = 5 | [.g, .h]",
            "[5,0]\n",
        ),
        (
            ".h as $v | ($v | length) as $n | .z = $n | .g = 5 | [.g, .z]",
            "[5,0]\n",
        ),
        (
            ".h as $v | ($v | length) as $n | .z = 9 | .z = [$n] | .g = 5 | [.g, .z]",
            "[5,[0]]\n",
        ),
        (
            ".h as $v | ($v | length) as $n | .z = 9 | .j = $n | .g = 5 | [.g, .j]",
            "[5,0]\n",
        ),
        (
            ".h as $v | ($v | length) as $n | .z = 9 | .j = ($n) | .g = 5 | [.g, .j]",
            "[5,0]\n",
        ),
        (
            ".h as $v | ($v | length) as $n | .z = 9 | .j = $n | .i = 5 | [.i, .j]",
            "[5,0]\n",
        ),
        (
            ".h as $v | ($v | length) as $n | .z = 9 | .j = $n | .j = 5 | [.g, .i]",
            "[0,0]\n",
        ),
        (
            ".s as $v | ($v | length) as $n | .z = 9 | .t = $n | .s = 5 | [.s, .t]",
            "[5,1]\n",
        ),
        (
            ".s as $v | ($v | to_string) as $n | .z = 9 | .t = $n | .s = 5 | [.s, .t]",
            "[5,\"1\"]\n",
        ),
    ])
}

#[test]
fn test_9657_an_expression_over_the_scalar_may_hand_on_the_alias() -> Result<()> {
    check(&[
        (".c as $v | ($v | length) as $n | .z = 0 | .c |= ($n | select(false)) | .a = 5 | [.a, .c]", "[5,5]\n"),
        (".c as $v | ($v | length) as $n | .z = 0 | .c = ($n | select(false)) | .a = 5 | [.a, .c]", "[5,5]\n"),
        (".c as $v | ($v | not) as $n | .z = 0 | .c = ($n // .c) | .a = 5 | [.a, .c]", "[5,5]\n"),
        (".h as $v | ($v | length) as $n | .z = 9 | .j = $n + 0 | .i = 5 | [.i, .j]", "[5,0]\n"),
    ])
}

#[test]
fn test_9657_the_slot_of_the_scalar_is_still_the_node() -> Result<()> {
    check(&[
        (
            ".c as $v | ($v | length) as $n | .z = 0 | del($n) | [.a, .c]",
            "[[1,2],null]\n",
        ),
        (
            ".c as $v | ($v | length) as $n | .z = 0 | .a = $n | .c",
            "0\n",
        ),
    ])
}
