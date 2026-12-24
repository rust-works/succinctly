//! #9657: a value computed from an alias is no alias, so a later write to the anchor does not
//! change it; a value that holds the alias shows the write in the place where it holds it. Every
//! expected output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "a: &x [1, 2]\nc: *x\ne: &m {p: 1, q: [4]}\nf: *m\ns: &s 1\nt: *s\n\
                   l: [*x, *m]\nd: {a: 0, b: *x}\nz: 0\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9657_a_value_computed_from_an_alias_keeps_its_value() -> Result<()> {
    check(
        DOC,
        &[
            ("(.c | length) as $n | .a[0] = 7 | $n", "0\n"),
            (".c[0:1] as $n | .a[0] = 7 | $n", "[]\n"),
            ("(.c | type) as $n | .a[0] = 7 | $n", "\"\"\n"),
            ("(.c | not) as $n | .a[0] = 7 | $n", "false\n"),
            ("(.c | @json) as $n | .a[0] = 7 | $n", "\"[1,2]\"\n"),
            ("(.c | [.[]]) as $n | .a[0] = 7 | $n", "[1,2]\n"),
            ("(.c | [.[0]]) as $n | .a[0] = 7 | $n", "[1]\n"),
            ("(.c | select(true) | length) as $n | .a[0] = 7 | $n", "0\n"),
            ("(.c | length | select(true)) as $n | .a[0] = 7 | $n", "0\n"),
            ("(.l | length) as $n | .a[0] = 7 | $n", "2\n"),
            ("(.a | length) as $n | .a[0] = 7 | $n", "2\n"),
        ],
    )
}

#[test]
fn test_9657_a_value_computed_from_a_variable_keeps_its_value() -> Result<()> {
    check(
        DOC,
        &[
            (".c as $v | ($v | length) as $n | .a[0] = 7 | $n", "0\n"),
            (".c as $v | $v[0:1] as $n | .a[0] = 7 | $n", "[]\n"),
            (".c as $v | ($v | not) as $n | .a[0] = 7 | $n", "false\n"),
            (".c as $v | ($v | [.[]]) as $n | .a[0] = 7 | $n", "[1,2]\n"),
            (".f as $v | ($v | length) as $n | del(.e.p) | $n", "0\n"),
            (".t as $v | ($v | length) as $n | .s = 7 | $n", "0\n"),
            (
                ".c as $v | ($v | select(true)) as $n | .a[0] = 7 | $n",
                "[7,2]\n",
            ),
        ],
    )
}

#[test]
fn test_9657_an_array_around_the_alias_holds_the_written_anchor() -> Result<()> {
    check(
        DOC,
        &[
            ("(.c | [.]) as $n | .a[0] = 7 | $n", "[[7,2]]\n"),
            (".c as $v | ($v | [.]) as $n | .a[0] = 7 | $n", "[[7,2]]\n"),
            (
                "(.l | [.]) as $n | .a[0] = 7 | $n",
                "[[[7,2],{\"p\":1,\"q\":[4]}]]\n",
            ),
            (
                "(.d | [.]) as $n | .a[0] = 7 | $n",
                "[{\"a\":0,\"b\":[7,2]}]\n",
            ),
        ],
    )
}

#[test]
fn test_9657_a_slice_keeps_the_aliases_of_its_items() -> Result<()> {
    check(
        DOC,
        &[
            (".l[0:1] as $n | .a[0] = 7 | $n", "[[7,2]]\n"),
            (".l[1:] as $n | .a[0] = 7 | $n", "[{\"p\":1,\"q\":[4]}]\n"),
            (".l[1:] as $n | .e.p = 7 | $n", "[{\"p\":7,\"q\":[4]}]\n"),
            (
                ".l[1:2] as $n | .e.p = 7 | .a[0] = 7 | $n",
                "[{\"p\":7,\"q\":[4]}]\n",
            ),
            (".l[:1] as $n | .e.p = 7 | $n", "[[1,2]]\n"),
            (".l[-1:] as $n | .a[0] = 7 | $n", "[{\"p\":1,\"q\":[4]}]\n"),
            (".l[0:-1] as $n | .a[0] = 7 | $n", "[[7,2]]\n"),
            (
                ".l as $v | $v[1:] as $n | .e.p = 7 | $n",
                "[{\"p\":7,\"q\":[4]}]\n",
            ),
            (
                ".l[1:] as $n | $n[0:] as $m | .e.p = 7 | $m",
                "[{\"p\":7,\"q\":[4]}]\n",
            ),
            (
                ".l[1:] as $n | .z = $n | .a[0] = 7 | .z",
                "[{\"p\":1,\"q\":[4]}]\n",
            ),
        ],
    )?;
    check(
        "- &x [1, 2]\n- *x\n- 0\n",
        &[
            (".[1:] as $n | .[0][0] = 7 | $n", "[[7,2],0]\n"),
            ("length as $n | .[0][0] = 7 | $n", "3\n"),
        ],
    )
}

#[test]
fn test_9657_a_write_of_the_computed_value_leaves_the_anchor() -> Result<()> {
    check(
        DOC,
        &[
            (".c[0:1] as $n | ($n[0] = 9) | .a", "[1,2]\n"),
            ("(.c | [.]) as $n | ($n[0][0] = 9) | .a", "[9,2]\n"),
            (".l[1:] as $n | ($n[0].p = 9) | .e", "{\"p\":9,\"q\":[4]}\n"),
        ],
    )
}
