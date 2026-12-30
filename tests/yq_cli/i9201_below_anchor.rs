//! #9201: a variable bound to an alias, or to a mapping with a `<<` merge, follows a write made after
//! the filter has stepped strictly below the anchor. Every expected output was captured live from
//! yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str =
    "a: &x [1, 2]\nc: *x\ne: &m {p: 1, q: [4, 5], s: {t: 0}}\nf: *m\nz: 0\nw: {<<: *m, k: 3}\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((code, out.as_str()), (0, want), "{filter} over {doc}");
    }
    Ok(())
}

#[test]
fn test_9201_a_write_below_the_anchor_shows_in_the_variable() -> Result<()> {
    check(
        DOC,
        &[
            (".f as $v | .e.q | .[0] = 7 | $v.q[0]", "7\n"),
            (
                ".f as $v | .e.q | .[0] = 7 | $v",
                "{\"p\":1,\"q\":[7,5],\"s\":{\"t\":0}}\n",
            ),
            (".f as $v | .f.q | .[0] = 7 | $v.q", "[7,5]\n"),
            (".f as $v | .w.q | .[0] = 7 | $v.q", "[7,5]\n"),
            (".f as $v | .e | .q | .[0] = 7 | $v.q", "[7,5]\n"),
            (".f as $v | .e.s.t | . = 7 | $v.s", "{\"t\":7}\n"),
            (".f as $v | .e.s | .n = 7 | $v.s", "{\"t\":0,\"n\":7}\n"),
            (".f as $v | .e.q[-1] | . = 7 | $v.q", "[4,7]\n"),
            (".f as $v | .e.q | . = [8] | $v.q", "[8]\n"),
            (".f as $v | .e.q | .[0] += 3 | $v.q", "[7,5]\n"),
            (".f as $v | .e.q | . += [6] | $v.q", "[4,5,6]\n"),
            (".f as $v | .e.q | del(.[0]) | $v.q", "[5]\n"),
            (
                ".f as $v | .e.q | .[0] = 7 | .[1] = $v.q[0] | $v.q",
                "[7,7]\n",
            ),
            (".f as $v | (.e.q | .[0] = 7) | $v.q[0]", "7\n"),
            (".f as $v | .e.q | .[0] = 7 | [$v.q[0], $v.p]", "[7,1]\n"),
            (
                ". as $v | .e.q | .[0] = 7 | [$v.f.q, $v.w.q, $v.e.q]",
                "[[7,5],[7,5],[4,5]]\n",
            ),
        ],
    )?;
    // The same without a JSON target.
    let (out, code) = run_yq_stdin(".f as $v | .e.q | .[0] = 7 | $v.q[0]", DOC, &[])?;
    assert_eq!((code, out.as_str()), (0, "7\n"));
    Ok(())
}

#[test]
fn test_9201_a_write_below_the_anchor_after_an_earlier_write() -> Result<()> {
    check(
        DOC,
        &[
            (".f as $v | .z = 1 | .e.q | .[0] = 7 | $v.q", "[7,5]\n"),
            (
                ".f as $v | .e.p = 3 | .e.q | .[0] = 7 | $v",
                "{\"p\":3,\"q\":[7,5],\"s\":{\"t\":0}}\n",
            ),
            (
                ".e.p = 3 | .f as $v | .e.q | .[0] = 7 | $v",
                "{\"p\":3,\"q\":[7,5],\"s\":{\"t\":0}}\n",
            ),
            (".f as $v | .e.q[1] = 6 | .e.q | .[0] = 7 | $v.q", "[7,6]\n"),
            (
                ".f as $v | .e | .p = 6 | .q | .[0] = 7 | $v",
                "{\"p\":6,\"q\":[7,5],\"s\":{\"t\":0}}\n",
            ),
            (".f as $v | .e.q | .[0] = 7 | .[1] = 8 | $v.q", "[7,8]\n"),
            (
                ".f as $v | select($v.p == 1) | .e.q | .[0] = 7 | $v.q",
                "[7,5]\n",
            ),
            (".w as $v | .z = 3 | .e.q | .[0] = 7 | $v.q", "[7,5]\n"),
            (".f as $v | del(.e) | .f.q | .[0] = 7 | $v.q", "[7,5]\n"),
            (".f as $v | explode(.e) | .e.q | .[0] = 7 | $v.q", "[7,5]\n"),
        ],
    )
}

#[test]
fn test_9201_a_write_below_a_merge_source_shows_in_the_variable() -> Result<()> {
    check(
        DOC,
        &[
            (
                ".w as $v | .e.q | .[0] = 7 | $v",
                "{\"p\":1,\"q\":[7,5],\"s\":{\"t\":0},\"k\":3}\n",
            ),
            (".w as $v | .w.q | .[0] = 7 | $v.q", "[7,5]\n"),
            (".w as $v | .e.q | .[0] = 7 | $v.k", "3\n"),
        ],
    )?;
    check(
        "base: &b\n  img: x\n  env: {A: 1, B: 2}\nweb: {<<: *b, port: 80}\n",
        &[
            (".web as $v | .base.env | .A = 7 | $v.env.A", "7\n"),
            (
                ".web as $v | .base.env | .A = 7 | $v",
                "{\"img\":\"x\",\"env\":{\"A\":7,\"B\":2},\"port\":80}\n",
            ),
            (
                ".web as $v | .base.env | .C = 7 | $v.env",
                "{\"A\":1,\"B\":2,\"C\":7}\n",
            ),
            (".web as $v | .base.env | del(.A) | $v.env", "{\"B\":2}\n"),
            (r#".web as $v | .base.img | . = "n" | $v.img"#, "\"n\"\n"),
        ],
    )?;
    check(
        "a: &a {p: 1, q: [1]}\nb: &b {q: [5], r: [3]}\nd: {<<: [*a, *b], k: 9}\nh: *b\n",
        &[(".h as $v | .b.q | .[0] = 7 | $v.q", "[7]\n")],
    )
}

/// What stays as it was bound: a node of its own, a copy, a replaced alias, and another part.
#[test]
fn test_9201_a_write_that_the_variable_does_not_see() -> Result<()> {
    check(
        DOC,
        &[
            (".e as $v | .e.q | .[0] = 7 | $v.q", "[4,5]\n"),
            (".f.q as $v | .e.q | .[0] = 7 | $v", "[4,5]\n"),
            (".c as $v | .e.q | .[0] = 7 | $v", "[1,2]\n"),
            (".f as $v | .e.q | .[0] = 7 | $v.s", "{\"t\":0}\n"),
            (
                r#".f as $v | .f = {"q": [0]} | .f.q | .[0] = 7 | $v.q"#,
                "[4,5]\n",
            ),
            (".f as $v | .e.q | . as $q | ($q[0] = 7) | $v.q", "[4,5]\n"),
            (
                ".f as $v | .e.q | . as $q | $q | .[0] = 7 | $v.q",
                "[4,5]\n",
            ),
            (".f as $v | .e.q | . + [3] | .[0] = 7 | $v.q", "[4,5]\n"),
            (".f as $v | .e.q | .[0:1] | .[0] = 7 | $v.q", "[4,5]\n"),
            (
                r#".f as $v | .e.q | {"k": .} | .k[0] = 7 | $v.q"#,
                "[4,5]\n",
            ),
            (".f as $v | .e.q | sort | .[0] = 7 | $v.q", "[4,5]\n"),
            (".f as $v | .e.q | map(. + 1) | $v.q", "[4,5]\n"),
        ],
    )?;
    check(
        "e: &m\n  p: 1\n  q:\n    - 4\n    - 5\n  s: {t: 0}\nf: *m\n",
        &[
            (".f as $v | .e.q | .[0] = 7 | $v.s | line", "6\n"),
            (".f as $v | .e.q | .[0] = 7 | $v.q[1] | line", "5\n"),
            (
                ".f as $v | .e.q | .[0] = 7 | $v.q | path",
                "[\"e\",\"q\"]\n",
            ),
        ],
    )?;
    check(
        "e: &m {r: &y [1], q: *y}\nf: *m\n",
        &[(".f as $v | .e.q | . = 99 | $v.r", "[1]\n")],
    )
}
