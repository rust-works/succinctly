//! #8193: inline `<<: {...}` merges, `*+`/`*=?+` sequence collisions, and unions piped into `*`.
use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = "x: &x {b: 9}\nm: {a: *x, k: 1}\nn: {a: *x, k: 2}\n";
const DOC2: &str = "x: &x {b: 9, c: 2}\nm: {a: *x, k: 1}\nn: {a: *x, k: 2}\n";
const MIX: &str = "x: &x {b: 9}\nm: {a: *x, k: 1}\nn: {a: {b: 9}, k: 2}\n";
const BLK: &str = "x: &x\n  b: 9\nm:\n  a: *x\n  k: 1\nn:\n  a: *x\n  k: 2\n";
const LIST: &str = "x: &x {b: 9}\nl: [{a: *x, k: 1}, {a: {b: 9}, k: 2}]\n";
const DEEP: &str = "x: &x {b: 9}\np: {m: {a: *x, k: 1}, n: {a: {b: 9}, k: 2}}\nq: {m: {a: *x, k: 3}, n: {a: *x, k: 4}}\n";
const INL: &str = "m: {<<: {b: 9}, k: 1}\n";
const INL_SUB: &str = "m: {<<: {sub: {b: 9}}, k: 1}\n";
const INL_OV: &str = "m: {<<: {b: 9}, b: 1, k: 2}\n";
const INL_PRE: &str = "m: {b: 1, <<: {b: 9}, k: 2}\n";
const INL_LIST: &str = "x: &x {a: 1}\nm: {<<: [*x, {b: 9}], k: 1}\n";
const INL_TWO: &str = "m: {<<: {b: 9}, k: 1}\nn: {<<: {b: 8}, k: 2}\n";
const MDOC: &str = "x: &x {p: 1}\nm: {<<: *x, q: 1}\nn: {p: 1, q: 2}\n";
const J: &[&str] = &["-o=json", "-I=0"];
const SJ: &[&str] = &["-o=json", "-I=0", "--yaml-fix-merge-anchor-to-spec=true"];

/// `(doc, filter, args, expected stdout)` verified live against yq v4.53.3.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    // Inline `<<: {...}` merge sources under `*=?`, `*=`, `*?`, `*`, `*n`, `*=+`, and `|=` chains.
    (INL, r#".m *=? {"b": 5} | .m.b"#, &[], "9\n"), (INL, r#".m *=? {"b": 5}"#, SJ, "{\"m\":{\"b\":9,\"k\":1}}\n"),
    (INL, r#".m *= {"b": 5}"#, J, "{\"m\":{\"k\":1,\"b\":5}}\n"), (INL, r#".m *=n {"b": 5}"#, SJ, "{\"m\":{\"k\":1,\"b\":5}}\n"),
    (INL, r#".m *=?n {"b": 5} | .m.b"#, &[], "9\n"), (INL, r#".m *? {"b": 5}"#, SJ, "{\"b\":9,\"k\":1}\n"),
    (INL, r#"(.m *? {"b": 5}) | .b"#, &[], "9\n"), (INL, r#".m * {"b": 5}"#, J, "{\"k\":1,\"b\":5}\n"),
    (INL, r#".m *n {"b": 5}"#, SJ, "{\"k\":1,\"b\":5}\n"), (INL, r#".m |= (.k = 2 | . *=? {"b": 5})"#, SJ, "{\"m\":{\"b\":9,\"k\":2}}\n"),
    (INL, r#".m |= (.k = 2 | . *? {"b": 5})"#, SJ, "{\"m\":{\"b\":9,\"k\":2}}\n"), (INL, r#".m *= {"b": 5} | .m *=? {"b": 6}"#, J, "{\"m\":{\"k\":1,\"b\":6}}\n"),
    (INL, r#".m += {"b": 5} | .m *=? {"b": 6} | .m.b"#, J, "6\n"), (INL, r#"setpath(["m"]; {"b": 1}) | .m *=? {"b": 5}"#, J, "{\"m\":{\"b\":5}}\n"),
    (INL, r#".m.b = 5 | .m *=? {"b": 6}"#, SJ, "{\"m\":{\"b\":5,\"k\":1}}\n"),
    ("x: &x {b: 9}\nm: {<<: *x, k: 1}\n", r#".x = {"c": 1} | .m.b = 5 | .m | (. *? {"b": 6})"#, J, "{\"c\":1,\"k\":1,\"b\":6}\n"),
    ("x: &x {b: 9}\nm: {<<: *x, k: 1}\n", r#"del(.x) | del(.m.b) | .m.b = 5 | .m | (. *? {"b": 6})"#, J, "{\"k\":1,\"b\":6}\n"),
    (INL_SUB, r#".m *= {"sub": {"c": 5}}"#, J, "{\"m\":{\"k\":1,\"sub\":{\"c\":5}}}\n"), (INL_SUB, r#".m * {"sub": {"c": 5}}"#, J, "{\"k\":1,\"sub\":{\"c\":5}}\n"),
    (INL_OV, r#".m *=? {"b": 5}"#, J, "{\"m\":{\"b\":5,\"k\":2}}\n"), (INL_PRE, r#".m *=? {"b": 5}"#, J, "{\"m\":{\"b\":5,\"k\":2}}\n"),
    (INL_LIST, r#".m *=? {"a": 5, "b": 5}"#, SJ, "{\"x\":{\"a\":1},\"m\":{\"a\":1,\"b\":9,\"k\":1}}\n"),
    (INL_LIST, r#".m *= {"a": 5, "b": 5}"#, SJ, "{\"x\":{\"a\":1},\"m\":{\"k\":1,\"a\":5,\"b\":5}}\n"),
    (INL, r#".m *=?+ {"b": [5]} | .m.b"#, &[], "9\n"), (INL, r#".m *=+ {"b": [5]}"#, J, "{\"m\":{\"k\":1,\"b\":[5]}}\n"),
    ("m: {<<: {}, k: 1}\n", r#".m *=? {"k": 5}"#, J, "{\"m\":{\"k\":5}}\n"),
    ("b: &b {<<: {}, r: 2}\nm: *b\n", ".b.r = 9", J, "{\"b\":{\"r\":9},\"m\":{\"r\":9}}\n"),
    ("b: &b {<<: {}, r: 2}\nm: *b\n", ".m", J, "{\"<<\":{},\"r\":2}\n"),
    (INL_TWO, r#"(.m, .n) | (. *? {"b": 5})"#, SJ, "{\"b\":9,\"k\":1}\n{\"b\":8,\"k\":2}\n"),
    (INL_TWO, r#"(.m, .n) | (. * {"b": 5})"#, J, "{\"k\":1,\"b\":5}\n{\"k\":2,\"b\":5}\n"),
    // `*+`/`*=+`/`*?+`/`*=?+` non-error cases (nulls, arrays, absent keys, aliases, merged keys).
    ("m: {k: ~, s: [1]}\n", r#".m *=?+ {"k": [2], "s": [3]}"#, J, "{\"m\":{\"k\":[2],\"s\":[1,3]}}\n"),
    ("m: {k: 1}\n", r#".m *=?+ {"z": [2]}"#, J, "{\"m\":{\"k\":1}}\n"), ("m: {k: 1}\n", r#".m *+ {"k": {"z": [2]}}"#, J, "{\"k\":{\"z\":[2]}}\n"),
    (DOC, r#".m *=?+ {"a": [2], "k": 3}"#, &[], "x: &x {b: 9}\nm: {a: *x, k: 3}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m *=+ {"a": [2], "k": 3}"#, &[], "x: &x {b: 9}\nm: {a: *x, k: 3}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m *+ {"a": [2], "k": 3}"#, J, "{\"a\":{\"b\":9},\"k\":3}\n"), (DOC, r#".m *?+ {"a": [2], "k": 3}"#, J, "{\"a\":{\"b\":9},\"k\":3}\n"),
    (DOC2, r#".m *=+ {"a": {"b": [5]}}"#, &[], "x: &x {b: 9, c: 2}\nm: {a: {b: [5]}, k: 1}\nn: {a: *x, k: 2}\n"),
    ("x: &x [1]\nm: {a: *x}\n", r#".m *=+ {"a": [2]}"#, &[], "x: &x [1]\nm: {a: *x}\n"),
    ("x: &x [1]\nm: {a: *x}\nn: {a: *x}\n", ".m *+ .n", J, "{\"a\":[1]}\n"),
    (MDOC, r#".m *=+ {"p": [2]}"#, J, "{\"x\":{\"p\":1},\"m\":{\"q\":1,\"p\":[2]},\"n\":{\"p\":1,\"q\":2}}\n"),
    // Unions and `.[]` piped into `*`.
    (DOC, r#"(.m, .n) | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":1}\n{\"a\":{},\"k\":2}\n"),
    (BLK, r#"(.m, .n) | (. *? {"a": {"b": 5}})"#, &[], "a: {}\nk: 1\na: {}\nk: 2\n"),
    (MIX, r#"(.m, .n) | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":1}\n{\"a\":{\"b\":5},\"k\":2}\n"),
    (MDOC, r#"(.m, .n) | (. *? {"p": 5})"#, J, "{\"p\":1,\"q\":1}\n{\"p\":5,\"q\":2}\n"),
    (MDOC, r#"(.m, .n) | (. * {"p": 5})"#, J, "{\"q\":1,\"p\":5}\n{\"p\":5,\"q\":2}\n"),
    (DOC, r#"(.m, (.n | select(.k == 2))) | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":1}\n{\"a\":{},\"k\":2}\n"),
    (DOC, r#"(.m, .n) | select(.k > 0) | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":1}\n{\"a\":{},\"k\":2}\n"),
    (BLK, r#"(.m, .n) | (. *? {"a": {"b": 5}, "k": key})"#, J, "{\"a\":{},\"k\":\"m\"}\n{\"a\":{},\"k\":\"n\"}\n"),
    (DOC, r#"(.m, .n) | ((. *? {"a": {"b": 5}}), .k)"#, J, "{\"a\":{},\"k\":1}\n{\"a\":{},\"k\":2}\n1\n2\n"),
    (DOC, r#"[(.m, .n) | (. *? {"a": {"b": 5}})]"#, J, "[{\"a\":{},\"k\":1},{\"a\":{},\"k\":2}]\n"),
    (DOC, r#".m.k = 9 | (.m, .n) | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":9}\n{\"a\":{},\"k\":2}\n"),
    (DOC, r#"del(.x) | (.m, .n) | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":1}\n{\"a\":{},\"k\":2}\n"),
    (DEEP, r#".p | (.m, .n) | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":1}\n{\"a\":{\"b\":5},\"k\":2}\n"),
    (DEEP, r#"(.p, .q) | (.m, .n) | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":1}\n{\"a\":{},\"k\":3}\n{\"a\":{\"b\":5},\"k\":2}\n{\"a\":{},\"k\":4}\n"),
    (LIST, r#".l[] | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":1}\n{\"a\":{\"b\":5},\"k\":2}\n"),
    (LIST, r#".l[] | (. *? {"a": {"b": 5}, "k": key})"#, J, "{\"a\":{},\"k\":0}\n{\"a\":{\"b\":5},\"k\":1}\n"),
    (DOC, r#"(., .m) | (. *? {"a": {"b": 5}})"#, J, "{\"x\":{\"b\":9},\"m\":{\"a\":{\"b\":9},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n{\"a\":{},\"k\":1}\n"),
    (DOC, ".m.a | (. *? null)", J, "{\"b\":9}\n"),
    (DOC, r#"(.m | parent) | (. *? {"m": {"a": {"b": 5}}})"#, J, "{\"x\":{\"b\":9},\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    (DOC, "(first, .m) | (. *? null)", J, "\"x\"\n{\"a\":{\"b\":9},\"k\":1}\n"),
    (DOC, r#"(.m | parent | .n) | (. *? {"a": {"b": 5}})"#, J, "{\"a\":{},\"k\":2}\n"),
];

/// `(doc, filter, expected stderr substring)` verified live against yq v4.53.3.
#[rustfmt::skip]
const ERRS: &[(&str, &str, &str)] = &[
    ("m: {k: 1}\n", r#".m *=?+ {"k": [2]}"#, "!!seq (k) cannot be added to a !!int"),
    ("m: {k: 1}\n", r#".m *?+ {"k": [2]}"#, "!!seq (k) cannot be added to a !!int"),
    ("m: {k: 1}\n", r#".m *=+ {"k": [2]}"#, "!!seq (k) cannot be added to a !!int"),
    ("m: {k: 1}\n", r#".m *+ {"k": [2]}"#, "!!seq (k) cannot be added to a !!int"),
    ("m: {k: 1}\n", r#".m *=n+ {"k": [2]}"#, "!!seq (k) cannot be added to a !!int"),
    ("m: {k: hi}\n", r#".m *=?+ {"k": [2]}"#, "!!seq (k) cannot be added to a !!str"),
    ("m: {k: {z: 1}}\n", r#".m *=?+ {"k": [2]}"#, "!!seq (k) cannot be added to a !!map"),
    ("m: {sub: {k: 1}}\n", r#".m *=?+ {"sub": {"k": [2]}}"#, "!!seq (sub.k) cannot be added to a !!int"),
    (DOC, r#".m *=?+ {"a": {"b": 5}, "k": [2]}"#, "!!seq (k) cannot be added to a !!int"),
    (DOC, r#".m *?+ {"a": {"b": 5}, "k": [2]}"#, "!!seq (k) cannot be added to a !!int"),
    (DOC, r#".m *=?+ {"a": [2], "k": [3]}"#, "!!seq (k) cannot be added to a !!int"),
    (DOC, r#".m *=n+ {"a": {"b": [5]}}"#, "!!seq (a.b) cannot be added to a !!int"),
];

#[test]
fn inline_merges_append_collisions_and_union_reads_8193() -> Result<()> {
    for &(doc, filter, args, expected) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}: {err}");
    }
    for &(doc, filter, needle) in ERRS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains(needle), "{filter}: {err}");
    }
    Ok(())
}
