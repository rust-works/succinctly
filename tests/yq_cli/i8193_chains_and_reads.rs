//! #8193: `|=`/`with` write+merge chains, read-form `*` merges, and lone aliases (yq v4.53.3).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "x: &x {b: 9}\nm: {a: *x, k: 1}\nn: {a: *x, k: 2}\n";
const BLK: &str = "x: &x\n  b: 9\nm:\n  a: *x\n  k: 1\n";
const B_NEST: &str = "x: &x\n  b: 9\nm:\n  e:\n    a: *x\n    k: 1\n";
const MDOC: &str = "x: &x {p: 1}\nm: {<<: *x, q: 1}\nz: *x\n";
const MNEST: &str = "x: &x\n  p: 1\nm:\n  k: 1\n  e:\n    <<: *x\n    q: 1\n";
const MAP_A: &str = "x: &x {b: 9}\na: *x\nc: {x: {b: 9}, a: {b: 9}}\n";

/// `(doc, filter, args, expected stdout)` captured live from yq v4.53.3.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    // 1. `|=` / `with` write+merge chains and nested updates.
    (DOC, r#".m |= ((.k = 2 | . *=? {"a": {"b": 5}}))"#, &["-P"], "x: &x\n  b: 9\nm:\n  a: {}\n  k: 2\nn:\n  a: *x\n  k: 2\n"),
    (DOC, r#".m |= (.k = 2 | . *? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 2}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m |= (. *=? {"k": 2} | .a.b = 7)"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":7},\"m\":{\"a\":{\"b\":7},\"k\":2},\"n\":{\"a\":{\"b\":7},\"k\":2}}\n"),
    (DOC, r#".m |= (. * {"k": 9} | select(false))"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{\"b\":9},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    (DOC, r#".m |= (. *=? {"a": {"b": 5}} | select(false))"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    (DOC, r#".m |= (select(.k == 1) | .k = 2 | . *=? {"a": {"b": .k}, "k": .k + 10})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 12}\nn: {a: *x, k: 2}\n"),
    (MDOC, r#".m |= (.q = 2 | . * {"p": 5})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"q\":2,\"p\":5},\"z\":{\"p\":1}}\n"),
    (B_NEST, r#".m |= (.e |= (. *? {"a": {"b": 5}}))"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"e\":{\"a\":{},\"k\":1}}}\n"),
    (MNEST, r#".m |= (.e |= (. *? {"p": 5}))"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"k\":1,\"e\":{\"p\":1,\"q\":1}}}\n"),
    // 2. Read-form `*`: standalone, deep alias/`<<` descent, metadata, RHS aliases, write RHS, `|=`, post-write.
    (DOC, r#".m *? {"a": {"b": 5}}"#, &[], "{a: {}, k: 1}\n"),
    (BLK, r#".m | (. *? {"a": {"b": 5}})"#, &[], "a: {}\nk: 1\n"),
    ("x: &x {b: 9}\np: {q: {a: &a {sub: {a: *x, k: 1}}}}\nm: *a\n", r#".m.sub | (. *? {"a": {"b": 5}})"#, &["-o=json", "-I=0"], "{\"a\":{},\"k\":1}\n"),
    ("x: &x {b: 9}\np: {q: {base: &base {e: {a: *x, k: 1}}}}\nm: {<<: *base}\n", r#".m.e | (. *? {"a": {"b": 5}})"#, &["-o=json", "-I=0"], "{\"a\":{},\"k\":1}\n"),
    (BLK, r#".m *? ({"a": {"b": 5}}, {"k": 2})"#, &["-o=json", "-I=0"], "{\"a\":{},\"k\":1}\n{\"a\":{\"b\":9},\"k\":2}\n"),
    (BLK, ".m *? (.k = 2)", &["-o=json", "-I=0"], "{\"a\":{\"b\":9},\"k\":1}\n"),
    (DOC, ".m *? .n", &["-o=json", "-I=0"], "{\"a\":{\"b\":9},\"k\":2}\n"),
    (DOC, r#".m *? {"a": .n.a}"#, &["-o=json", "-I=0"], "{\"a\":{\"b\":9},\"k\":1}\n"),
    (DOC, r#".m *? (.n * {"k": 3})"#, &["-o=json", "-I=0"], "{\"a\":{\"b\":9},\"k\":3}\n"),
    (DOC, r#".m *? {"a": (.n | select(true) | .a)}"#, &["-o=json", "-I=0"], "{\"a\":{\"b\":9},\"k\":1}\n"),
    (DOC, r#".m *? {"a": (.n.k | parent | .a)}"#, &["-o=json", "-I=0"], "{\"a\":{\"b\":9},\"k\":1}\n"),
    (DOC, ".n as $v | .m *? $v", &["-o=json", "-I=0"], "{\"a\":{\"b\":9},\"k\":2}\n"),
    (DOC, r#".m *? {"a": {"b": 5}, "k": [({} | .missing)]}"#, &["-o=json", "-I=0"], "{\"a\":{},\"k\":[]}\n"),
    (DOC, r#".m *? {"a": {"b": 5}, "k": ({} | .missing)}"#, &["-o=json", "-I=0"], ""),
    (BLK, r#".m *? {"a": {"b": 5}, "k": (.m.k | line)}"#, &["-o=json", "-I=0"], "{\"a\":{},\"k\":5}\n"),
    (BLK, r#".m | (. *? {"a": {"b": 5}, "k": key})"#, &["-o=json", "-I=0"], "{\"a\":{},\"k\":\"m\"}\n"),
    (MDOC, r#".m | (. *? {"p": 5})"#, &["-o=json", "-I=0"], "{\"p\":1,\"q\":1}\n"),
    (MDOC, r#".m | (. *n {"p": 5})"#, &["-o=json", "-I=0"], "{\"q\":1,\"p\":5}\n"),
    (MDOC, r#"del(.x) | .m *= {"p": 5}"#, &["-o=json", "-I=0"], "{\"m\":{\"q\":1,\"p\":5},\"z\":{\"p\":1}}\n"),
    (MNEST, r#".m | .e *= {"p": 5}"#, &["-o=json", "-I=0"], "{\"k\":1,\"e\":{\"q\":1,\"p\":5}}\n"),
    (BLK, r#".r = (.m *? {"a": {"b": 5}})"#, &[], "x: &x\n  b: 9\nm:\n  a: *x\n  k: 1\nr:\n  a: {}\n  k: 1\n"),
    (BLK, ".r = (.m.a *? null)", &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{\"b\":9},\"k\":1},\"r\":{\"b\":9}}\n"),
    (MNEST, r#".m.e = (.m.e *n {"p": 5})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"k\":1,\"e\":{\"q\":1,\"p\":5}}}\n"),
    (B_NEST, r#".m |= (.e *? {"a": {"b": 5}})"#, &[], "x: &x\n  b: 9\nm:\n  a: {}\n  k: 1\n"),
    (BLK, r#".m.k = 2 | .m | (. *? {"a": {"b": 5}})"#, &[], "a: {}\nk: 2\n"),
    (BLK, r#"del(.x) | (.m *? {"a": {"b": 5}})"#, &[], "a: {}\nk: 1\n"),
    // 3. No stale root table in `map`/`with_entries`/`ireduce`, and numeric `*` keeps presentation.
    ("x: &x {p: 1}\nm: {<<: *x, q: 1}\nother: {m: {p: 1, q: 1}}\n", r#"map(select(has("m")) | .m *? {"p": 5})"#, &["-o=json", "-I=0"], "[{\"p\":5,\"q\":1}]\n"),
    (MAP_A, r#"map(select(key == "c") | . *? {"a": {"b": 5}})"#, &["-o=json", "-I=0"], "[{\"x\":{\"b\":9},\"a\":{\"b\":5}}]\n"),
    (MAP_A, r#"del(.x) | map(select(has("a")) | . *? {"a": {"b": 5}})"#, &["-o=json", "-I=0"], "[{\"x\":{\"b\":9},\"a\":{\"b\":5}}]\n"),
    ("value: {x: &x {b: 9}, a: *x}\nother: {x: {b: 9}, a: {b: 9}}\n", r#"with_entries(select(.key == "other") | {"key": .key, "value": (.value *? {"a": {"b": 5}})})"#, &["-o=json", "-I=0"], "{\"other\":{\"x\":{\"b\":9},\"a\":{\"b\":5}}}\n"),
    (DOC, r#". as $d ireduce ({"x": {"b": 9}, "m": {"a": {"b": 9}, "k": 1}}; .m *? {"a": {"b": 5}})"#, &["-o=json", "-I=0"], "{\"a\":{\"b\":5},\"k\":1}\n"),
    ("x: &x {b: 1} # xcmt\nm: {a: *x, k: 2}\n", ".x.b = 2 | (.x, .m.k * 3)", &[], "&x {b: 2} # xcmt\n6\n"),
    // 4. Lone surviving alias after anchor deletion.
    ("x: &x {b: 9}\nm: {a: *x, k: 1}\n", r#"del(.x) | .m *=? {"a": {"b": 5}}"#, &[], "m: {a: {}, k: 1}\n"),
];

#[test]
fn update_merge_chains_read_form_and_lone_alias_8193() -> Result<()> {
    for &(doc, filter, args, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} ({args:?}): {stderr}"
        );
    }
    for f in [
        r#".m |= (.k = 2 | . *=? error("boom"))"#,
        r#".m *? ({"a": {"b": 5}}, error("boom"))"#,
        r#".m *? ({"a": {"b": 5}}, 1)"#,
    ] {
        assert_eq!(run_yq_stdin(f, BLK, &[])?, (String::new(), 1), "{f}");
    }
    Ok(())
}
