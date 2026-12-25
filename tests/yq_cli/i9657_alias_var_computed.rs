//! #9657: a scalar computed from a variable bound to an alias is a new node. A later write to the
//! anchor does not change it, and writing it over an alias replaces the alias. Every expected
//! output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "a: &x [1, 2]\nc: *x\nd: {b: *x}\no: &o {b: *x}\nao: *o\n\
                   e: &e {p: 1}\nl: [{k: *e}, {k: *e}]\n\
                   s: &s 1\nt: *s\ng: &g 0\nh: *g\ni: &i 0\nj: *i\nz: 0\n";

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

#[test]
fn test_9657_slices_arrays_and_direct_pipes() -> Result<()> {
    let run = |d: &str, f: &str, want: &str| -> Result<()> {
        let (out, code) = run_yq_stdin(f, d, &["-o=json", "-I=0"])?;
        assert_eq!((code, out.trim_end()), (0, want), "{f}");
        Ok(())
    };
    for &(src, want) in &[
        ("(.c | length)", "0"),
        ("(.c | select(true))", "[7,2]"),
        ("(.c | select(true) | [.])", "[[7,2]]"),
        (".c[0:1]", "[]"),
        (".c as $v | $v[0:1]", "[]"),
        (".a[0:1]", "[1]"),
        (".a[-1:]", "[2]"),
        ("(.c[0:1] | [.])", "[[]]"),
        ("(.c | length | [.])", "[0]"),
        ("(.c | [.])", "[[7,2]]"),
        ("(.c | [., .])", "[[7,2]]"),
        ("(.c | [., .] | .[1])", "null"),
        ("(.c | [., .] | .[1:])", "[]"),
        (".c as $v | ([$v, $v] | .[1:])", "[]"),
        ("(.c | [., ., 9])", "[[7,2],[7,2],9]"),
        ("(.c | [9, .])", "[9,[7,2]]"),
        ("(.c | [[.]])", "[[[7,2]]]"),
        ("(.c | [length])", "[0]"),
        ("(.c | [.] | .[0])", "[7,2]"),
        ("(.c | [.] | .[0:1])", "[[7,2]]"),
        ("(.c | [.]) as $v | ($v | length)", "1"),
        ("[.c]", "[[7,2]]"),
        ("([.c, .c] | .[1:])", "[[7,2]]"),
        ("([.c] | .[0])", "[7,2]"),
        ("([1, 2] | .[0]) as $v | ($v | length)", "1"),
        (r#"(.d | [{"k": .b}])"#, r#"[{"k":[7,2]}]"#),
        ("(.ao | [.b])", "[[7,2]]"),
        (".c as $v | [$v]", "[[7,2]]"),
        (".c as $v | ($v | [.] | .[0] | length)", "0"),
    ] {
        run(DOC, &format!("{src} as $n | .a[0] = 7 | $n"), want)?;
    }
    for &(src, end, want) in &[
        (".l[1:]", ".e.p = 7 | $n", r#"[{"k":{"p":7}}]"#),
        (".l as $v | $v[1:]", ".e.p = 7 | $n", r#"[{"k":{"p":7}}]"#),
        ("(.l | .[2:])", ".e.p = 7 | $n", "[]"),
        ("(.l[1:] | [.])", ".e.p = 7 | $n", r#"[[{"k":{"p":7}}]]"#),
        ("(.l[1:] | .[0])", ".e.p = 7 | $n", r#"{"k":{"p":7}}"#),
        ("(.c | [.])", ".c = $n | .a = 5 | [.a, .c]", "[5,[5]]"),
        ("[.c]", ".c = $n | .a[0] = 7 | [.a, .c]", "[[7,2],[[7,2]]]"),
        (".c[0:1]", ".c = $n | .a = 5 | [.a, .c]", "[5,[]]"),
        ("(.c | length)", ".c = $n | .a = 5 | [.a, .c]", "[5,0]"),
        ("(.c | [.])", "del($n) | [.a, .c]", "[[1,2],null]"),
        ("[.c]", "del($n) | [.a, .c]", "[[1,2],[1,2]]"),
        (".l[1:]", "del($n) | [.e, .l]", r#"[{"p":1},null]"#),
    ] {
        run(DOC, &format!("{src} as $n | .z = 0 | {end}"), want)?;
    }
    run("a: [1, 2]\n", "[1, 2] as $n | .a[0] = 7 | $n", "[1,2]")
}
