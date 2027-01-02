//! #10210: a write of node metadata, or `|= .`, whose targets a `select` on metadata names keeps the
//! `<<` merges it walks past. Every output is yq v4.53.3's but those of `HERE`, which say what yq has.

use crate::run_yq_stdin;
use anyhow::Result;

const ONE: &str = "d: &d {k: 1}\nsvc:\n  <<: *d\n  image: nginx\n";
const LIST: &str =
    "a: &d {k: 1}\nb: &e {j: 2}\nsvc:\n  <<: [*d, *e]\n  image: nginx\n\"q\":\n  \"<<\": v\n";
const INLINE: &str = "svc:\n  <<: {k: 1, j: {z: 2}}\n  image: nginx\nk: 7\n";
const BLOCK: &str = "svc:\n  <<:\n    k: 1\n  image: x\nk: 5\n";
const ROOT: &str = "<<: {k: 1, j: {z: 2}}\nb: 3\n";
const ROOT_LIST: &str = "d: &d {k: 1}\n<<: [*d, {m: 1}]\nz: 2\n";
const SCALAR: &str = "s: &s 5\nsvc:\n  <<: *s\n  image: nginx\nt:\n  <<: 7\nu:\n  <<: [1]\n";

#[rustfmt::skip]
const CASES: &[(&str, &str, &str)] = &[
    (ONE, r#"(.. | select(style == "")) style="double""#, "d: &d {k: \"1\"}\nsvc:\n  !!merge <<: *d\n  image: \"nginx\"\n"),
    (ONE, r#"(.. | select(style == "")) style |= "double""#, "d: &d {k: \"1\"}\nsvc:\n  !!merge <<: *d\n  image: \"nginx\"\n"),
    (ONE, r#"(.. | select(style == "")) tag="!x""#, "!x\nd: &d {k: !x 1}\nsvc: !x\n  !!merge <<: *d\n  image: !x nginx\n"),
    (ONE, r#"(.. | select(style == "")) anchor="z""#, "&z\nd: &d {k: &z 1}\nsvc: &z\n  !!merge <<: *d\n  image: &z nginx\n"),
    (ONE, r#"(.. | select(style == "")) |= ."#, "d: &d {k: 1}\nsvc:\n  !!merge <<: *d\n  image: nginx\n"),
    (ONE, r#"with(.. | select(style == ""); .)"#, "d: &d {k: 1}\nsvc:\n  !!merge <<: *d\n  image: nginx\n"),
    (ONE, r#"(.. | select(kind == "alias")) style="double""#, "d: &d {k: 1}\nsvc:\n  !!merge <<: *d\n  image: nginx\n"),
    (ONE, r#"(.. | select(line == 3)) tag="!x""#, "d: &d {k: 1}\nsvc: !x\n  !!merge <<: *d\n  image: nginx\n"),
    (ONE, r#"(.svc.image, (.. | select(line == 3))) style="double""#, "d: &d {k: 1}\nsvc:\n  !!merge <<: *d\n  image: \"nginx\"\n"),
    (LIST, r#"(.. | select(style == "")) style="double""#, "a: &d {k: \"1\"}\nb: &e {j: \"2\"}\nsvc:\n  !!merge <<: [*d, *e]\n  image: \"nginx\"\n\"q\":\n  \"<<\": \"v\"\n"),
    (LIST, r#"(.. | select(style == "")) tag="!x""#, "!x\na: &d {k: !x 1}\nb: &e {j: !x 2}\nsvc: !x\n  !!merge <<: [*d, *e]\n  image: !x nginx\n\"q\": !x\n  \"<<\": !x v\n"),
    (LIST, r#"(.. | select(style == "")) |= ."#, "a: &d {k: 1}\nb: &e {j: 2}\nsvc:\n  !!merge <<: [*d, *e]\n  image: nginx\n\"q\":\n  \"<<\": v\n"),
];

/// What is left out: the comment yq has on the `<<` itself, and what it writes inside one written in
/// place, whose members the output still writes out as the mapping's own.
#[rustfmt::skip]
const HERE: &[(&str, &str, &str)] = &[
    // yq: `!!merge <<: *d # c`.
    (ONE, r#"(.. | select(line > 2)) line_comment="c""#, "d: &d {k: 1}\nsvc:\n  !!merge <<: *d\n  image: nginx # c\n"),
    // yq: `!!merge <<: {k: "1", j: {z: "2"}}`.
    (INLINE, r#"(.. | select(style == "")) style="double""#, "svc:\n  k: 1\n  j: {z: 2}\n  image: \"nginx\"\nk: \"7\"\n"),
    (INLINE, r#"(.. | select(style == "")) |= ."#, "svc:\n  k: 1\n  j: {z: 2}\n  image: nginx\nk: 7\n"),
    // yq: `!!merge <<: !x` and `k: !x 1` below it. The root and the other `k` are not selected.
    (BLOCK, r#"(.. | select(line == 3)) tag="!x""#, "svc:\n  k: 1\n  image: x\nk: 5\n"),
    // A member is written where its `path` names it: under the root, or by name and `kind`.
    (ROOT, r#"(.. | select(style == "")) style="double""#, "k: \"1\"\nj: {z: \"2\"}\nb: \"3\"\n"),
    (ROOT, r#"(.. | select(style == "flow")) style="""#, "k: 1\nj:\n  z: 2\nb: 3\n"),
    ("<<:\n  k: 1\nz: 2\n", r#"(.k | select(style == "")) style="double""#, "k: \"1\"\nz: 2\n"),
    ("<<:\n  k: 1\nz: 2\n", r#"(.. | select(line == 2)) tag="!x""#, "k: !x 1\nz: 2\n"),
    ("<<: &x {k: 1}\nb: *x\n", r#"(.. | select(style == "")) style="double""#, "k: \"1\"\nb: {k: 1}\n"),
    // The selected `k` is the merged one, not the mapping's own.
    ("<<: {k: 1}\nk: \"2\"\n", r#"(.. | select(style == "")) style="single""#, "k: \"2\"\n"),
    (ROOT_LIST, r#"(.. | select(style == "")) style="double""#, "d: &d {k: \"1\"}\nm: 1\nk: 1\nz: \"2\"\n"),
    (INLINE, r#"(.svc.k | select(kind == "scalar")) style="double""#, "svc:\n  k: \"1\"\n  j: {z: 2}\n  image: nginx\nk: 7\n"),
    (INLINE, r#"(.svc.k | select(style == "")) style="double""#, "svc:\n  k: 1\n  j: {z: 2}\n  image: nginx\nk: 7\n"),
    // A `<<` that merges nothing is an entry of its own, written as before.
    (SCALAR, r#"(.. | select(kind == "alias")) line_comment="c""#, "s: &s 5\nsvc:\n  <<: *s # c\n  image: nginx\nt:\n  <<: 7\nu:\n  <<: [1]\n"),
    (SCALAR, r#"(.. | select(kind == "scalar")) style="double""#, "s: &s \"5\"\nsvc:\n  <<: *s\n  image: \"nginx\"\nt:\n  <<: \"7\"\nu:\n  <<: [\"1\"]\n"),
];

#[test]
fn a_metadata_selected_write_keeps_merges_10210() -> Result<()> {
    for (doc, filter, want) in CASES.iter().chain(HERE) {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} over {doc}");
    }
    Ok(())
}
