//! #9464: metadata writes to `<<: *x` merged members land on the anchor and keep `<<: *x` folded.
//! Every expected output was captured live from yq v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const M: &str = "x: &x {k: 1, n: 2}\nm:\n  <<: *x\n  z: 3\n";
const MA: &str = "x: &x {k: 1, n: 2}\nm: {<<: *x, z: 3}\na: *x\n";
const B: &str =
    "x: &x\n  k: 1\n  n: 2\n  sub:\n    &ka p: 1\n  list:\n    - 1\nm:\n  <<: *x\n  z: 3\n";
const MS: &str = "x: &x {k: 1, n: 2}\ny: &y {n: 20, p: 30}\nm:\n  <<: [*x, *y]\n  z: 3\n";
const OV: &str = "x: &x {k: 1, n: 2}\nm:\n  <<: *x\n  n: 9\n  z: 3\n";
const OVB: &str = "x: &x {k: 1, n: 2}\nm:\n  n: 9\n  <<: *x\n  z: 3\n";
const ML: &str = "x: &x {n: 2}\ny: &y {<<: *x, q: 4}\nw: &w {<<: *y, r: 5}\nm: {<<: *w, z: 3}\n";
const AM: &str = "x: &x {n: 1}\ny: &y\n  <<: *x\n  q: 2\na: *y\n";
const S: &str = "s: &s {p: 1}\nx: &x {sub: *s}\nm: {<<: *x, z: 3}\n";
const KC: &str = "x: &x\n  sub: # kc\n    p: 1\nm:\n  <<: *x\n  z: 3\n";

#[rustfmt::skip]
const CASES: &[(&[&str], &str, &str, &str)] = &[
    (&[], M, ".m.n line_comment = \"c\"", "x: &x {k: 1, n: 2, # c\n}\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], M, ".m.n tag = \"!!str\"", "x: &x {k: 1, n: \"2\"}\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], M, ".m.n anchor = \"an\"", "x: &x {k: 1, n: &an 2}\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], M, ".m.z line_comment = \"c\"", "x: &x {k: 1, n: 2}\nm:\n  !!merge <<: *x\n  z: 3 # c\n"),
    (&[], MA, ".a.k = 1 | .a.k tag = \"!t\"", "x: &x {k: !t 1, n: 2}\nm: {!!merge <<: *x, z: 3}\na: *x\n"),
    (&[], MA, ".a.n = 5 | .a.k style = \"double\"", "x: &x {k: \"1\", n: 5}\nm: {!!merge <<: *x, z: 3}\na: *x\n"),
    (&[], B, ".m.k head_comment = \"h\"", "x: &x\n  k: 1\n  # h\n  n: 2\n  sub:\n    &ka p: 1\n  list:\n    - 1\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], B, "(.m.n | key) line_comment = \"kc\"", "x: &x\n  k: 1\n  n: 2 # kc\n  sub:\n    &ka p: 1\n  list:\n    - 1\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], B, ".m.sub.p line_comment = \"c\"", "x: &x\n  k: 1\n  n: 2\n  sub:\n    &ka p: 1 # c\n  list:\n    - 1\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], B, ".m.list[0] tag = \"!!str\"", "x: &x\n  k: 1\n  n: 2\n  sub:\n    &ka p: 1\n  list:\n    - \"1\"\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], KC, ".m.sub.p line_comment = \"c\"", "x: &x\n  sub: # kc\n    p: 1 # c\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], KC, "... comments = \"\"", "x: &x\n  sub:\n    p: 1\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], MS, ".m.n line_comment = \"c\"", "x: &x {k: 1, n: 2}\ny: &y {n: 20, # c\n  p: 30}\nm:\n  !!merge <<: [*x, *y]\n  z: 3\n"),
    (&[], MS, ".m.n line_comment |= .", "x: &x {k: 1, n: 2}\ny: &y {n: 20, # 20\n  p: 30}\nm:\n  !!merge <<: [*x, *y]\n  z: 3\n"),
    (&[], MS, ".m.k line_comment = \"c\"", "x: &x {k: 1, # c\n  n: 2}\ny: &y {n: 20, p: 30}\nm:\n  !!merge <<: [*x, *y]\n  z: 3\n"),
    (&[], OV, ".m.n line_comment = \"c\"", "x: &x {k: 1, n: 2}\nm:\n  !!merge <<: *x\n  n: 9 # c\n  z: 3\n"),
    (&[], OV, "del(.m.n) | .m.n line_comment = \"c\"", "x: &x {k: 1, n: 2, # c\n}\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], ML, ".m.n line_comment = \"c\"", "x: &x {n: 2, # c\n}\ny: &y {!!merge <<: *x, q: 4}\nw: &w {!!merge <<: *y, r: 5}\nm: {!!merge <<: *w, z: 3}\n"),
    (&[], AM, ".a.n line_comment = \"c\"", "x: &x {n: 1, # c\n}\ny: &y\n  !!merge <<: *x\n  q: 2\na: *y\n"),
    (&[], S, ".m.sub line_comment = \"c\"", "s: &s {p: 1}\nx: &x {sub: *s, # c\n}\nm: {!!merge <<: *x, z: 3}\n"),
    (&[], S, ".m.sub.p line_comment = \"c\"", "s: &s {p: 1, # c\n}\nx: &x {sub: *s}\nm: {!!merge <<: *x, z: 3}\n"),
    (&["-o=json", "-I=0"], "x: &x {k: 1, n: 2}\n<<: *x\nz: 3\n", ".n tag = \"!!str\"", "{\"x\":{\"k\":1,\"n\":\"2\"},\"k\":1,\"n\":\"2\",\"z\":3}\n"),
    (&[], M, ".m.n = 5 | .m.n line_comment |= .", "x: &x {k: 1, n: 5, # 5\n}\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], M, ".m.w = 4 | .x.w = 99 | .m.w line_comment = \"c\"", "x: &x {k: 1, n: 2, w: 99}\nm:\n  !!merge <<: *x\n  z: 3\n  w: 4 # c\n"),
    (&[], M, "del(.m.n) | .m.k line_comment = \"c\"", "x: &x {k: 1, # c\n}\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&[], M, "del(.m[\"<<\"]) | .m.n line_comment = \"c\"", "x: &x {k: 1, n: 2}\nm:\n  z: 3\n  n: null # c\n"),
    (&[], M, ".m = {\"k\": 9, \"n\": 8} | .m.n line_comment = \"c\"", "x: &x {k: 1, n: 2}\nm:\n  k: 9\n  n: 8 # c\n"),
    (&[], "x: &x {k: 1, n: 2}\nm: {<<: *x, z: 3}\nl: [1, 2]\n", "del(.l[0]) | .m.n line_comment = \"c\"", "x: &x {k: 1, n: 2, # c\n}\nm: {!!merge <<: *x, z: 3}\nl: [2]\n"),
    (&[], M, "explode(.m) | .m.n line_comment = \"c\"", "x: &x {k: 1, n: 2}\nm:\n  k: 1\n  n: 2 # c\n  z: 3\n"),
    (&[], M, ".m.n line_comment = \"c\" | explode(.m)", "x: &x {k: 1, n: 2, # c\n}\nm:\n  k: 1\n  n: 2 # c\n  z: 3\n"),
    (&[], M, "explode(.m) | .x.n tag = \"!!str\"", "x: &x {k: 1, n: \"2\"}\nm:\n  k: 1\n  n: 2\n  z: 3\n"),
    (&[], M, ".m |= (.n line_comment = \"c\")", "x: &x {k: 1, n: 2, # c\n}\nm:\n  !!merge <<: *x\n  z: 3\n"),
    (&["--yaml-fix-merge-anchor-to-spec"], MS, ".m.n line_comment = \"c\"", "x: &x {k: 1, n: 2, # c\n}\ny: &y {n: 20, p: 30}\nm:\n  !!merge <<: [*x, *y]\n  z: 3\n"),
    (&["--yaml-fix-merge-anchor-to-spec"], OVB, ".m.n line_comment = \"c\"", "x: &x {k: 1, n: 2}\nm:\n  n: 9 # c\n  !!merge <<: *x\n  z: 3\n"),
    (&["--yaml-fix-merge-anchor-to-spec"], OVB, ".m.k line_comment = \"c\"", "x: &x {k: 1, # c\n  n: 2}\nm:\n  n: 9\n  !!merge <<: *x\n  z: 3\n"),
    (&["--yaml-fix-merge-anchor-to-spec"], MS, "del(.x.n) | .m.n line_comment = \"c\"", "x: &x {k: 1}\ny: &y {n: 20, # c\n  p: 30}\nm:\n  !!merge <<: [*x, *y]\n  z: 3\n"),
    (&["-o=json", "-I=0"], M, ".m.n tag = \"!!str\"", "{\"x\":{\"k\":1,\"n\":\"2\"},\"m\":{\"k\":1,\"n\":\"2\",\"z\":3}}\n"),
    (&["-o=json", "-I=0"], MA, ".a.n tag = \"!!str\"", "{\"x\":{\"k\":1,\"n\":\"2\"},\"m\":{\"k\":1,\"n\":\"2\",\"z\":3},\"a\":{\"k\":1,\"n\":\"2\"}}\n"),
    (&["-o=json", "-I=0"], MS, ".m.n tag = \"!!str\"", "{\"x\":{\"k\":1,\"n\":2},\"y\":{\"n\":\"20\",\"p\":30},\"m\":{\"n\":2,\"p\":30,\"k\":1,\"z\":3}}\n"),
    (&["-o=json", "-I=0"], AM, ".a.n tag = \"!!str\"", "{\"x\":{\"n\":\"1\"},\"y\":{\"n\":\"1\",\"q\":2},\"a\":{\"n\":\"1\",\"q\":2}}\n"),
    (&["-o=json", "-I=0"], ML, ".m.n tag = \"!!str\"", "{\"x\":{\"n\":\"2\"},\"y\":{\"n\":\"2\",\"q\":4},\"w\":{\"n\":\"2\",\"q\":4,\"r\":5},\"m\":{\"n\":\"2\",\"q\":4,\"r\":5,\"z\":3}}\n"),
    (&["-o=json", "-I=0"], OV, ".x.n tag = \"!!str\"", "{\"x\":{\"k\":1,\"n\":\"2\"},\"m\":{\"k\":1,\"n\":9,\"z\":3}}\n"),
];

#[test]
fn a_metadata_write_to_a_merged_member_lands_on_the_anchor_9464() -> Result<()> {
    for &(flags, doc, filter, expected) in CASES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}\n{stderr}");
    }
    Ok(())
}
