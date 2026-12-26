//! #8193: `|=`/`with` write+merge chains, read-form `*` merges, and lone aliases (yq v4.53.3).
use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "x: &x {b: 9}\nm: {a: *x, k: 1}\nn: {a: *x, k: 2}\n";
const BLK: &str = "x: &x\n  b: 9\nm:\n  a: *x\n  k: 1\n";
const B_NEST: &str = "x: &x\n  b: 9\nm:\n  e:\n    a: *x\n    k: 1\n";
const MDOC: &str = "x: &x {p: 1}\nm: {<<: *x, q: 1}\nz: *x\n";
const MNEST: &str = "x: &x\n  p: 1\nm:\n  k: 1\n  e:\n    <<: *x\n    q: 1\n";
const MAP_A: &str = "x: &x {b: 9}\na: *x\nc: {x: {b: 9}, a: {b: 9}}\n";
const J: &[&str] = &["-o=json", "-I=0"];

/// `(doc, filter, args, expected stdout)` captured live from yq v4.53.3.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    (DOC, r#".m |= ((.k = 2 | . *=? {"a": {"b": 5}}))"#, &["-P"], "x: &x\n  b: 9\nm:\n  a: {}\n  k: 2\nn:\n  a: *x\n  k: 2\n"),
    (DOC, r#".m |= (.k = 2 | . *? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 2}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m |= (. *=? {"k": 2} | .a.b = 7)"#, J, "{\"x\":{\"b\":7},\"m\":{\"a\":{\"b\":7},\"k\":2},\"n\":{\"a\":{\"b\":7},\"k\":2}}\n"),
    (DOC, r#".m |= (. * {"k": 9} | select(false))"#, J, "{\"x\":{\"b\":9},\"m\":{\"a\":{\"b\":9},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    (DOC, r#".m |= (. *=? {"a": {"b": 5}} | select(false))"#, J, "{\"x\":{\"b\":9},\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    (DOC, r#".m |= (select(.k == 1) | .k = 2 | . *=? {"a": {"b": .k}, "k": .k + 10})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 12}\nn: {a: *x, k: 2}\n"),
    (MDOC, r#".m |= (.q = 2 | . * {"p": 5})"#, J, "{\"x\":{\"p\":1},\"m\":{\"q\":2,\"p\":5},\"z\":{\"p\":1}}\n"),
    (B_NEST, r#".m |= (.e |= (. *? {"a": {"b": 5}}))"#, J, "{\"x\":{\"b\":9},\"m\":{\"e\":{\"a\":{},\"k\":1}}}\n"),
    (MNEST, r#".m |= (.e |= (. *? {"p": 5}))"#, J, "{\"x\":{\"p\":1},\"m\":{\"k\":1,\"e\":{\"p\":1,\"q\":1}}}\n"),
    (DOC, r#".m *? {"a": {"b": 5}}"#, &[], "{a: {}, k: 1}\n"),
    (BLK, r#".m | (. *? {"a": {"b": 5}})"#, &[], "a: {}\nk: 1\n"),
    ("x: &x {b: 9}\np: {q: {a: &a {sub: {a: *x, k: 1}}}}\nm: *a\n", r#".m.sub | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":1}\n"),
    ("x: &x {b: 9}\np: {q: {base: &base {e: {a: *x, k: 1}}}}\nm: {<<: *base}\n", r#".m.e | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":1}\n"),
    (BLK, r#".m *? ({"a": {"b": 5}}, {"k": 2})"#, J, "{\"a\":{},\"k\":1}\n{\"a\":{\"b\":9},\"k\":2}\n"),
    (BLK, ".m *? (.n = 2)", J, "{\"a\":{\"b\":9},\"k\":1}\n"),
    (DOC, ".m *? .n", J, "{\"a\":{\"b\":9},\"k\":2}\n"),
    (DOC, r#".m *? {"a": .n.a}"#, J, "{\"a\":{\"b\":9},\"k\":1}\n"),
    (DOC, r#".m *? (.n * {"k": 3})"#, J, "{\"a\":{\"b\":9},\"k\":3}\n"),
    (DOC, r#".m *? {"a": (.n | select(true) | .a)}"#, J, "{\"a\":{\"b\":9},\"k\":1}\n"),
    (DOC, r#".m *? {"a": (.n.k | parent | .a)}"#, J, "{\"a\":{\"b\":9},\"k\":1}\n"),
    (DOC, ".n as $v | .m *? $v", J, "{\"a\":{\"b\":9},\"k\":2}\n"),
    (DOC, r#".m *? {"a": {"b": 5}, "k": [({} | .missing)]}"#, J, "{\"a\":{},\"k\":[]}\n"),
    (DOC, r#".m *? {"a": {"b": 5}, "k": ({} | .missing)}"#, J, ""),
    (BLK, r#".m *? {"a": {"b": 5}, "k": (.m.k | line)}"#, J, "{\"a\":{},\"k\":5}\n"),
    (BLK, r#".m | (. *? {"a": {"b": 5}, "k": key})"#, J, "{\"a\":{},\"k\":\"m\"}\n"),
    (MDOC, r#".m | (. *? {"p": 5})"#, J, "{\"p\":1,\"q\":1}\n"),
    (MDOC, r#".m | (. *n {"p": 5})"#, J, "{\"q\":1,\"p\":5}\n"),
    (MDOC, r#"del(.x) | .m *= {"p": 5}"#, J, "{\"m\":{\"q\":1,\"p\":5},\"z\":{\"p\":1}}\n"),
    (MNEST, r#".m | .e *= {"p": 5}"#, J, "{\"k\":1,\"e\":{\"q\":1,\"p\":5}}\n"),
    (BLK, r#".r = (.m *? {"a": {"b": 5}})"#, &[], "x: &x\n  b: 9\nm:\n  a: *x\n  k: 1\nr:\n  a: {}\n  k: 1\n"),
    (BLK, ".r = (.m.a *? null)", J, "{\"x\":{\"b\":9},\"m\":{\"a\":{\"b\":9},\"k\":1},\"r\":{\"b\":9}}\n"),
    (MNEST, r#".m.e = (.m.e *n {"p": 5})"#, J, "{\"x\":{\"p\":1},\"m\":{\"k\":1,\"e\":{\"q\":1,\"p\":5}}}\n"),
    (B_NEST, r#".m |= (.e *? {"a": {"b": 5}})"#, &[], "x: &x\n  b: 9\nm:\n  a: {}\n  k: 1\n"),
    (BLK, r#".m.k = 2 | .m | (. *? {"a": {"b": 5}})"#, &[], "a: {}\nk: 2\n"),
    (BLK, r#"del(.x) | (.m *? {"a": {"b": 5}})"#, &[], "a: {}\nk: 1\n"),
    ("x: &x {p: 1}\nm: {<<: *x, q: 1}\nother: {m: {p: 1, q: 1}}\n", r#"map(select(has("m")) | .m *? {"p": 5})"#, J, "[{\"p\":5,\"q\":1}]\n"),
    (MAP_A, r#"map(select(key == "c") | . *? {"a": {"b": 5}})"#, J, "[{\"x\":{\"b\":9},\"a\":{\"b\":5}}]\n"),
    (MAP_A, r#"del(.x) | map(select(has("a")) | . *? {"a": {"b": 5}})"#, J, "[{\"x\":{\"b\":9},\"a\":{\"b\":5}}]\n"),
    ("value: {x: &x {b: 9}, a: *x}\nother: {x: {b: 9}, a: {b: 9}}\n", r#"with_entries(select(.key == "other") | {"key": .key, "value": (.value *? {"a": {"b": 5}})})"#, J, "{\"other\":{\"x\":{\"b\":9},\"a\":{\"b\":5}}}\n"),
    (DOC, r#". as $d ireduce ({"x": {"b": 9}, "m": {"a": {"b": 9}, "k": 1}}; .m *? {"a": {"b": 5}})"#, J, "{\"a\":{\"b\":5},\"k\":1}\n"),
    ("x: &x {b: 1} # xcmt\nm: {a: *x, k: 2}\n", ".x.b = 2 | (.x, .m.k * 3)", &[], "&x {b: 2} # xcmt\n6\n"),
    ("x: &x {b: 9}\nm: {a: *x, k: 1}\n", r#"del(.x) | .m *=? {"a": {"b": 5}}"#, &[], "m: {a: {}, k: 1}\n"),
];
#[rustfmt::skip]
const ERRS: &[&str] = &[r#".m |= (.k = 2 | . *=? error("boom"))"#, r#".m *? ({"a": {"b": 5}}, error("boom"))"#, r#".m *? ({"a": {"b": 5}}, 1)"#];

#[test]
fn update_merge_chains_read_form_and_lone_alias_8193() -> Result<()> {
    for &(doc, filter, args, expected) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}: {err}");
    }
    for &f in ERRS {
        assert_eq!(run_yq_stdin(f, BLK, &[])?, (String::new(), 1), "{f}");
    }
    Ok(())
}
