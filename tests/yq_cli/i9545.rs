//! #9545: `scan_merge_records` folds `<<: *anchor` merges targeting an earlier sibling anchor
//! in the same mapping (root or nested), while preserving all order/redeclaration/shadow soundness.
//! Every expected output in `EXACT_CASES` was captured live from `yq` v4.53.3; every expected YAML
//! in `SOUNDNESS_CASES` was verified to round-trip to the asserted JSON under `yq` v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const ROOT: &str = "x: &x {k: 1, n: 2}\n<<: *x\nz: 3\n";
const NESTED: &str = "m:\n  x: &x {k: 1, n: 2}\n  <<: *x\n  z: 3\n";
const SEQ: &str = "a: &a {k: 1, n: 2}\nb: &b {n: 20, p: 30}\n<<: [*a, *b]\nz: 3\n";
const CHAIN: &str = "a: &a {k: 1}\nb: &b {<<: *a, p: 2}\n<<: *b\nz: 3\n";
const INTERLEAVED: &str = "a: &a {k: 1}\n<<: *a\nb: &b {m: 2}\n<<: *b\nz: 3\n";
const SORT_LT: &str = "1a: &x {k: 1, n: 2}\n<<: *x\nz: 3\n";
const PRE_SHADOW: &str = "a: 1\nx: &x {a: 2, b: 3}\n<<: *x\nz: 4\n";
const OUTER_REDECL: &str = "outer: &x {k: 1}\nm:\n  a: 0\n  <<: *x\n  z: 3\n";
const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec"];

#[rustfmt::skip]
const EXACT_CASES: &[(&[&str], &str, &str, &str)] = &[
    (&[], ROOT, ".z = 4", "x: &x {k: 1, n: 2}\n!!merge <<: *x\nz: 4\n"),
    (&[], ROOT, ".n line_comment = \"c\"", "x: &x {k: 1, n: 2, # c\n}\n!!merge <<: *x\nz: 3\n"),
    (&[], ROOT, ".n tag = \"!!str\"", "x: &x {k: 1, n: \"2\"}\n!!merge <<: *x\nz: 3\n"),
    (&[], ROOT, ".x.k = 9", "x: &x {k: 9, n: 2}\n!!merge <<: *x\nz: 3\n"),
    (&[], ROOT, ".n = 99", "x: &x {k: 1, n: 99}\n!!merge <<: *x\nz: 3\n"),
    (&[], ROOT, ".x.w = 9", "x: &x {k: 1, n: 2, w: 9}\n!!merge <<: *x\nz: 3\n"),
    (&[], ROOT, "del(.n)", "x: &x {k: 1}\n!!merge <<: *x\nz: 3\n"),
    (&[], ROOT, "del(.[\"<<\"])", "x: &x {k: 1, n: 2}\nz: 3\n"),
    (&[], ROOT, ". |= . + {\"k\": 9}", "x: &x {k: 1, n: 2}\n!!merge <<: *x\nz: 3\nk: 9\n"),
    (&["-P"], ROOT, ".", "x: &x\n  k: 1\n  n: 2\n!!merge <<: *x\nz: 3\n"),
    (&[], "{x: &x {k: 1, n: 2}, <<: *x, z: 3}\n", ".z = 4", "{x: &x {k: 1, n: 2}, !!merge <<: *x, z: 4}\n"),
    (&[], NESTED, ".m.z = 4", "m:\n  x: &x {k: 1, n: 2}\n  !!merge <<: *x\n  z: 4\n"),
    (&[], NESTED, ".m.n line_comment = \"c\"", "m:\n  x: &x {k: 1, n: 2, # c\n}\n  !!merge <<: *x\n  z: 3\n"),
    (&[], "wrap:\n  x: &x {k: 1, n: 2}\n<<: *x\nz: 3\n", ".z = 4", "wrap:\n  x: &x {k: 1, n: 2}\n!!merge <<: *x\nz: 4\n"),
    (&[], "list:\n  - &x {k: 1, n: 2}\n<<: *x\nz: 3\n", ".z = 4", "list:\n  - &x {k: 1, n: 2}\n!!merge <<: *x\nz: 4\n"),
    (&[], SEQ, ".z = 4", "a: &a {k: 1, n: 2}\nb: &b {n: 20, p: 30}\n!!merge <<: [*a, *b]\nz: 4\n"),
    (&[], SEQ, ".n line_comment = \"c\"", "a: &a {k: 1, n: 2}\nb: &b {n: 20, # c\n  p: 30}\n!!merge <<: [*a, *b]\nz: 3\n"),
    (SPEC, SEQ, ".z = 4", "a: &a {k: 1, n: 2}\nb: &b {n: 20, p: 30}\n!!merge <<: [*a, *b]\nz: 4\n"),
    (SPEC, SEQ, ".n line_comment = \"c\"", "a: &a {k: 1, n: 2, # c\n}\nb: &b {n: 20, p: 30}\n!!merge <<: [*a, *b]\nz: 3\n"),
    (&[], CHAIN, ".z = 4", "a: &a {k: 1}\nb: &b {!!merge <<: *a, p: 2}\n!!merge <<: *b\nz: 4\n"),
    (&[], CHAIN, ".k = 9", "a: &a {k: 9}\nb: &b {!!merge <<: *a, p: 2}\n!!merge <<: *b\nz: 3\n"),
    (&[], CHAIN, ".k line_comment = \"c\"", "a: &a {k: 1, # c\n}\nb: &b {!!merge <<: *a, p: 2}\n!!merge <<: *b\nz: 3\n"),
    (SPEC, CHAIN, ".z = 4", "a: &a {k: 1}\nb: &b {!!merge <<: *a, p: 2}\n!!merge <<: *b\nz: 4\n"),
    (&[], INTERLEAVED, ".z = 4", "a: &a {k: 1}\n!!merge <<: *a\nb: &b {m: 2}\n!!merge <<: *b\nz: 4\n"),
    (SPEC, INTERLEAVED, ".z = 4", "a: &a {k: 1}\n!!merge <<: *a\nb: &b {m: 2}\n!!merge <<: *b\nz: 4\n"),
    (&[], "a: &x {k: 1}\n<<: *x\nb: &x {m: 2}\n<<: *x\nz: 3\n", ".z = 4", "a: &x {k: 1}\n!!merge <<: *x\nb: &x {m: 2}\n!!merge <<: *x\nz: 4\n"),
    (&[], "outer: &x {k: 1}\nm:\n  x: &x {k: 9}\n  <<: *x\n  z: 3\n", ".m.z = 4", "outer: &x {k: 1}\nm:\n  x: &x {k: 9}\n  !!merge <<: *x\n  z: 4\n"),
    (&[], "outer: &x {k: 1}\nm:\n  <<: *x\n  x: &x {k: 9}\n  z: 3\n", ".m.z = 4", "outer: &x {k: 1}\nm:\n  !!merge <<: *x\n  x: &x {k: 9}\n  z: 4\n"),
    (&[], "a: &a\n  x: &x {k: 1}\n  <<: *x\n  z: 3\nb:\n  <<: *a\n  w: 4\n", ".b.w = 5", "a: &a\n  x: &x {k: 1}\n  !!merge <<: *x\n  z: 3\nb:\n  !!merge <<: *a\n  w: 5\n"),
    (&[], SORT_LT, "sort_keys(.)", "1a: &x {k: 1, n: 2}\n!!merge <<: *x\nz: 3\n"),
    (SPEC, PRE_SHADOW, ".z = 5", "a: 1\nx: &x {a: 2, b: 3}\n!!merge <<: *x\nz: 5\n"),
    (SPEC, "x: &x {x: 2, k: 1}\n<<: *x\nz: 3\n", ".z = 4", "x: &x {x: 2, k: 1}\n!!merge <<: *x\nz: 4\n"),
];

#[rustfmt::skip]
const SOUNDNESS_CASES: &[(&[&str], &str, &str, &str, &str)] = &[
    (&["--sort-keys"], SORT_LT, ".z = 4", "1a: &x {k: 1, n: 2}\n!!merge <<: *x\nz: 4\n", "{\"1a\":{\"k\":1,\"n\":2},\"k\":1,\"n\":2,\"z\":4}\n"),
    (&["--sort-keys"], SORT_LT, ".[\"0a\"] = 0", "0a: 0\n1a: &x {k: 1, n: 2}\n!!merge <<: *x\nz: 3\n", "{\"0a\":0,\"1a\":{\"k\":1,\"n\":2},\"k\":1,\"n\":2,\"z\":3}\n"),
    (&["--sort-keys"], SORT_LT, ".[\"0a\"] = 0 | .[\"0a\"] anchor = \"x\"", "0a: &x 0\n1a: &x {k: 1, n: 2}\nk: 1\nn: 2\nz: 3\n", "{\"0a\":0,\"1a\":{\"k\":1,\"n\":2},\"k\":1,\"n\":2,\"z\":3}\n"),
    (&["--sort-keys"], ROOT, ".z = 4", "k: 1\nn: 2\nx: &x {k: 1, n: 2}\nz: 4\n", "{\"k\":1,\"n\":2,\"x\":{\"k\":1,\"n\":2},\"z\":4}\n"),
    (&[], ROOT, "sort_keys(.)", "k: 1\nn: 2\nx: &x {k: 1, n: 2}\nz: 3\n", "{\"k\":1,\"n\":2,\"x\":{\"k\":1,\"n\":2},\"z\":3}\n"),
    (&[], ROOT, "del(.x)", "k: 1\nn: 2\nz: 3\n", "{\"k\":1,\"n\":2,\"z\":3}\n"),
    (&[], PRE_SHADOW, ".z = 5", "a: 2\nx: &x {a: 2, b: 3}\nb: 3\nz: 5\n", "{\"a\":2,\"x\":{\"a\":2,\"b\":3},\"b\":3,\"z\":5}\n"),
    (&[], "a: 1\nb: &b {k: 1, a: 2}\nc: &c {<<: *b, a: 3, p: 2}\n<<: *c\nz: 4\n", ".z = 5", "a: 3\nb: &b {k: 1, a: 2}\nc: &c {!!merge <<: *b, a: 3, p: 2}\nk: 1\np: 2\nz: 5\n", "{\"a\":3,\"b\":{\"k\":1,\"a\":2},\"c\":{\"k\":1,\"a\":3,\"p\":2},\"k\":1,\"p\":2,\"z\":5}\n"),
    (&["--sort-keys"], "a_outer: &x {k: 1}\nm:\n  <<: *x\n  &x 1a: 0\n  z: 3\n", ".m.z = 4", "a_outer: &x {k: 1}\nm:\n  &x 1a: 0\n  k: 1\n  z: 4\n", "{\"a_outer\":{\"k\":1},\"m\":{\"1a\":0,\"k\":1,\"z\":4}}\n"),
    (&[], OUTER_REDECL, ".m.a anchor = \"x\"", "outer: &x {k: 1}\nm:\n  a: &x 0\n  k: 1\n  z: 3\n", "{\"outer\":{\"k\":1},\"m\":{\"a\":0,\"k\":1,\"z\":3}}\n"),
];

#[test]
fn sibling_anchor_merge_folds_when_sound_9545() -> Result<()> {
    for &(flags, doc, filter, expected) in EXACT_CASES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}\n{stderr}");
    }
    for &(flags, doc, filter, expected_yaml, expected_json) in SOUNDNESS_CASES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected_yaml, 0),
            "{filter} {flags:?}\n{stderr}"
        );
        let (back, back_err, back_code) =
            run_yq_stdin_with_stderr(".", &stdout, &["-o=json", "-I=0"])?;
        assert_eq!(
            (back.as_str(), back_code),
            (expected_json, 0),
            "round-trip failed for {stdout:?}\n{back_err}"
        );
    }
    Ok(())
}
