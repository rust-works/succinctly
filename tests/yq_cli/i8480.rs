//! #8480: yq's `..` visits an alias node and does not go into it, so a `del` of what `..` finds
//! deletes the anchor's own items once, not once more through each alias. An explicit step does
//! follow an alias, before the `..` (`.c.k | ..`) or after it (`.. | .[0]`). A `del` that selects by
//! `tag` or `type` reads the alias node itself, whose tag is `""`.
//! Every row is a live yq v4.53.3 capture (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin;
const SEQ: &str = "x: &a [1, 2, 3]\ny: *a\n";
const TWICE: &str = "x: &a [1, 2]\ns: [*a, 5, *a, 6]\n";
const NESTED: &str = "x: &o {p: &i [1, 2], q: 3}\ny: *o\nz: *i\n";
const MAP: &str = "b: &b {k: [1, 2]}\nc: *b\n";
const DEEP: &str = "x: &a [[1, 2], 3]\ny: *a\n";
const TAGS: &str = "x: &a [1, 2]\ny: *a\nz: [3]\n";
const INNER: &str = "i: &i [1, 2]\no: &o {k: {q: *i}}\ny: *o\n";
const NAMES: &str = "x: &z 1\ny: *z\na: {k: {m: {}}}\n";
const ALIASED: &str = "x: &z 1\ny: *z\na: {k: 1}\n";

/// (document, filter, what both print).
const ROWS: &[(&str, &str, &str)] = &[
    (
        SEQ,
        r#"del(.. | select(. == 2))"#,
        r#"{"x":[1,3],"y":[1,3]}"#,
    ),
    (
        SEQ,
        r#"del(.. | select(. == 2 or . == 3))"#,
        r#"{"x":[1],"y":[1]}"#,
    ),
    (
        TWICE,
        r#"del(.. | select(. == 1))"#,
        r#"{"x":[2],"s":[[2],5,[2],6]}"#,
    ),
    (
        NESTED,
        r#"del(.. | select(. == 1))"#,
        r#"{"x":{"p":[2],"q":3},"y":{"p":[2],"q":3},"z":[2]}"#,
    ),
    (
        MAP,
        r#"del(.. | select(. == 1))"#,
        r#"{"b":{"k":[2]},"c":{"k":[2]}}"#,
    ),
    (
        SEQ,
        r#"del(.y | .. | select(. == 2))"#,
        r#"{"x":[1,2,3],"y":[1,2,3]}"#,
    ),
    (
        MAP,
        r#"del(.c | .. | select(. == 1))"#,
        r#"{"b":{"k":[1,2]},"c":{"k":[1,2]}}"#,
    ),
    (
        DEEP,
        r#"del(.y | .. | select(. == 1))"#,
        r#"{"x":[[1,2],3],"y":[[1,2],3]}"#,
    ),
    (
        DEEP,
        r#"del(.y[0] | .. | select(. == 1))"#,
        r#"{"x":[[2],3],"y":[[2],3]}"#,
    ),
    (
        MAP,
        r#"del(.c.k | .. | select(. == 1))"#,
        r#"{"b":{"k":[2]},"c":{"k":[2]}}"#,
    ),
    (
        MAP,
        r#"del(.[] | .k | .. | select(. == 1))"#,
        r#"{"b":{"k":[]},"c":{"k":[]}}"#,
    ),
    (SEQ, r#"del(.. | .[0])"#, r#"{"x":[3],"y":[3]}"#),
    (
        SEQ,
        r#"del(.. | .[0] | select(. == 1))"#,
        r#"{"x":[3],"y":[3]}"#,
    ),
    (
        MAP,
        r#"del(.. | .k? | .[0])"#,
        r#"{"b":{"k":[]},"c":{"k":[]}}"#,
    ),
    (
        SEQ,
        r#"del((.. | select(. == 2)), .y[0])"#,
        r#"{"x":[3],"y":[3]}"#,
    ),
    (
        SEQ,
        r#"del(.y[0], (.. | select(. == 2)))"#,
        r#"{"x":[3],"y":[3]}"#,
    ),
    (
        MAP,
        r#"(.c.k | .. | select(. == 1)) = 9"#,
        r#"{"b":{"k":[9,2]},"c":{"k":[9,2]}}"#,
    ),
    (
        MAP,
        r#"(.c | .. | select(. == 1)) = 9"#,
        r#"{"b":{"k":[1,2]},"c":{"k":[1,2]}}"#,
    ),
    (
        TAGS,
        r#"del(.. | select(tag == "!!seq"))"#,
        r#"{"y":[1,2]}"#,
    ),
    (
        TAGS,
        r#"del(.[] | select(tag == "!!seq"))"#,
        r#"{"y":[1,2]}"#,
    ),
    (
        TAGS,
        r#"del(.[] | select(type == "!!seq"))"#,
        r#"{"y":[1,2]}"#,
    ),
    (
        TAGS,
        r#"del(.[] | select(tag != "!!seq"))"#,
        r#"{"x":[1,2],"z":[3]}"#,
    ),
    (
        TAGS,
        r#"del(.[] | select(tag == ""))"#,
        r#"{"x":[1,2],"z":[3]}"#,
    ),
    (
        TAGS,
        r#"(.[] | select(tag != "!!seq")) = 5"#,
        r#"{"x":[1,2],"y":5,"z":[3]}"#,
    ),
    (SEQ, r#"(.. | .[0]?) |= . + 10 | .x"#, r#"[21,2,3]"#),
    (
        INNER,
        r#"(.y.k | .. | select(. == 1)) = 9"#,
        r#"{"i":[1,2],"o":{"k":{"q":[1,2]}},"y":{"k":{"q":[1,2]}}}"#,
    ),
    (
        INNER,
        r#"del(.y.k | .. | select(. == 1))"#,
        r#"{"i":[1,2],"o":{"k":{"q":[1,2]}},"y":{"k":{"q":[1,2]}}}"#,
    ),
    (
        INNER,
        r#"del(.o.k | .. | select(. == 1))"#,
        r#"{"i":[1,2],"o":{"k":{"q":[1,2]}},"y":{"k":{"q":[1,2]}}}"#,
    ),
    (
        NAMES,
        r#"(.. | select(tag == "!!map") | .[] | key) |= upcase"#,
        r#"{"X":1,"Y":1,"A":{"K":{"M":{}}}}"#,
    ),
    (
        ALIASED,
        r#"del(.[("" + "a")] | select(tag == "!!map"))"#,
        r#"{"x":1,"y":1}"#,
    ),
    (
        ALIASED,
        r#"(.[("" + "a")] | select(tag == "!!map")).k = 2"#,
        r#"{"x":1,"y":1,"a":{"k":2}}"#,
    ),
];

#[test]
fn a_descent_does_not_delete_or_write_through_an_alias_8480() -> Result<()> {
    for (document, filter, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, document, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (*expected, 0),
            "{filter} over {document:?}"
        );
    }
    Ok(())
}
