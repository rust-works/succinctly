//! #5521: default-mode JSON output (`-o=json`, `tojson`, `to_json`, `@json`) omits inline
//! `<<: {...}` merge keys on constructed, copied, merged, and written values while preserving
//! YAML output, read-after-build lookups, and `--yaml-fix-merge-anchor-to-spec`.
use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const INL: &str = "item:\n  <<: {q: 1}\n  k: 0\n";
const PRE: &str = "item:\n  q: 2\n  <<: {q: 1}\n  k: 0\n";
const LIST: &str = "a: &a {x: 1, z: 9}\nitem:\n  <<: [*a, {q: 1}]\n  k: 0\n";
const LREV: &str = "a: &a {q: 9}\nitem:\n  <<: [{q: 1}, *a]\n  k: 0\n";
const NEST: &str = "a: &a {<<: {z: 1}, x: 1}\nitem: {<<: *a, k: 0}\n";
const NBOTH: &str = "b: &b {p: 1}\na: &a {<<: [*b, {z: 1}], x: 1}\nitem: {<<: *a, k: 0}\n";
const ANC: &str = "item:\n  <<: {a: &y 1}\n  b: 2\nz: *y\n";
const J: &[&str] = &["-o=json", "-I=0"];
const SJ: &[&str] = &["-o=json", "-I=0", "--yaml-fix-merge-anchor-to-spec"];

/// `(doc, filter, args, expected stdout)` verified live against pinned yq v4.53.3.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    // Constructions, copies, writes, deletes, reshapes, and read-after-build lookups.
    (INL, r#"{"a": .item}"#, J, "{\"a\":{\"k\":0}}\n"), (INL, "[.item]", J, "[{\"k\":0}]\n"), (INL, "[.]", J, "[{\"item\":{\"k\":0}}]\n"), (INL, ". * {}", J, "{\"item\":{\"k\":0}}\n"), (INL, ".item * {}", J, "{\"k\":0}\n"), (INL, ".item + {}", J, "{\"k\":0}\n"),
    (INL, ".item.k = 1", J, "{\"item\":{\"k\":1}}\n"), (INL, "del(.item.k)", J, "{\"item\":{}}\n"), (INL, "del(.item.q)", J, "{\"item\":{\"k\":0}}\n"), (INL, "del(.item[] | select(. == 1))", J, "{\"item\":{\"k\":0}}\n"), (INL, ".item.q = 9", J, "{\"item\":{\"k\":0}}\n"), (INL, ".item.q = 9 | .item.q", J, "9\n"),
    (INL, ".item.k = 1 | .item", J, "{\"k\":1}\n"), (INL, r#".item.k = 1 | {"a": .item}"#, J, "{\"a\":{\"k\":1}}\n"), (INL, "with_entries(.)", J, "{\"item\":{\"k\":0}}\n"), (INL, "to_entries | from_entries", J, "{\"item\":{\"k\":0}}\n"), (INL, r#"pick(["item"])"#, J, "{\"item\":{\"k\":0}}\n"), (INL, r#"omit(["none"])"#, J, "{\"item\":{\"k\":0}}\n"),
    (INL, "sort_keys(..)", J, "{\"item\":{\"k\":0}}\n"), (INL, ".item | sort_keys(.)", J, "{\"k\":0}\n"), (INL, ".item | map_values(. + 10)", J, "{\"k\":10}\n"), (INL, ".item | map_values(.)", J, "{\"k\":0}\n"), (INL, r#"{"a": .item} | .a | map_values(. + 10)"#, J, "{\"k\":10}\n"), (INL, r#"{"a": .item} | .a | map_values(.)"#, J, "{\"k\":0}\n"),
    (INL, r#"{"a": .item} | .a | pick(["k"])"#, J, "{\"k\":0}\n"), (INL, r#"{"a": .item} | .a | pick(["q"])"#, J, "{}\n"), (INL, r#"{"a": .item} | .a | omit(["k"])"#, J, "{}\n"), (INL, r#".item | pick(["k"])"#, J, "{\"k\":0}\n"), (INL, r#".item | pick(["q"])"#, J, "{}\n"), (INL, r#".item | omit(["k"])"#, J, "{}\n"), (INL, r#".item | omit(["none"])"#, J, "{\"k\":0}\n"), (INL, r#".item | omit(["q"])"#, J, "{\"k\":0}\n"),
    (INL, r#"{"a": .item} | .a.q"#, J, "1\n"), ("item:\n  <<: {q: 1, r: 2}\n  k: 0\n", "del(.item.q)", J, "{\"item\":{\"k\":0}}\n"), (INL, ".", &["-P", "-o=json", "-I=0"], "{\"item\":{\"k\":0}}\n"), ("<<: {q: [1, 2]}\nk: [3, 4]\n", "map_values(first)", J, "{\"k\":3}\n"), ("ka: &ka z\nitem:\n  <<: {q: 1}\n  *ka: 1\n  a: 0\n", "sort_keys(..)", J, "{\"item\":{\"a\":0,\"z\":1},\"ka\":\"z\"}\n"),
    // Object `+` and `*` combinations, `--eval-all`, `tojson` / `to_json` / `@json`, and spec mode.
    (INL, r#".item + {"r": 2}"#, J, "{\"k\":0,\"r\":2}\n"), (INL, r#".item + {"q": 9}"#, J, "{\"k\":0,\"q\":9}\n"), (INL, r#"{"r": 2} + .item"#, J, "{\"r\":2,\"k\":0}\n"), (INL, r#"{"q": 9} + .item"#, J, "{\"q\":9,\"k\":0}\n"), (INL, ".item + .item", J, "{\"k\":0}\n"), (INL, r#".item * {"r": 2}"#, J, "{\"k\":0,\"r\":2}\n"),
    (INL, r#".item * {"q": 9}"#, J, "{\"k\":0,\"q\":9}\n"), (INL, r#"{"q": 9} * .item"#, J, "{\"q\":9,\"k\":0}\n"), (INL, r#"(.item + {}) *n {"q": 9}"#, J, "{\"k\":0,\"q\":9}\n"), (INL, r#".item *? {"r": 2}"#, J, "{\"k\":0}\n"), (INL, r#"(.item + {}) *? {"q": 9}"#, J, "{\"k\":0}\n"), (INL, r#"({"a": .item} | .a) *? {"q": 9}"#, J, "{\"k\":0}\n"),
    (INL, r#".item * {"q": 9} | @json"#, &[], "{\"k\":0,\"q\":9}\n"), (INL, r#".item * {"r": 2} | @json"#, &[], "{\"k\":0,\"r\":2}\n"), (INL, r#"{"a": .item}"#, &["--eval-all", "-o=json", "-I=0"], "{\"a\":{\"k\":0}}\n"), (INL, "[.]", &["--eval-all", "-o=json", "-I=0"], "[{\"item\":{\"k\":0}}]\n"),
    (INL, r#"{"a": .item} | tojson"#, J, "\"{\\n  \\\"a\\\": {\\n    \\\"k\\\": 0\\n  }\\n}\\n\"\n"), (INL, r#"{"a": .item} | to_json(0)"#, &[], "{\"a\":{\"k\":0}}\n"), (INL, r#"{"a": .item} | @json"#, &[], "{\"a\":{\"k\":0}}\n"), (INL, "[.item] | @json", &[], "[{\"k\":0}]\n"), (INL, ".item.k = 1 | .item | @json", &[], "{\"k\":1}\n"),
    (INL, r#"{"a": .item}"#, SJ, "{\"a\":{\"q\":1,\"k\":0}}\n"), (INL, ".item.k = 1", SJ, "{\"item\":{\"q\":1,\"k\":1}}\n"), (INL, r#"{"a": .item} | @json"#, &["--yaml-fix-merge-anchor-to-spec"], "{\"a\":{\"q\":1,\"k\":0}}\n"),
    // Own-key overrides, mixed alias/inline lists, nested inline merges, anchors, and non-contributing `<<`.
    (PRE, r#"{"a": .item}"#, J, "{\"a\":{\"q\":2,\"k\":0}}\n"), (PRE, ".item.k = 1", J, "{\"item\":{\"q\":2,\"k\":1}}\n"), (PRE, r#".item + {"r": 3}"#, J, "{\"q\":2,\"k\":0,\"r\":3}\n"), (PRE, r#"{"r": 3} + .item"#, J, "{\"r\":3,\"q\":2,\"k\":0}\n"), (PRE, r#".item *n {"q": 9}"#, J, "{\"q\":2,\"k\":0}\n"), (PRE, r#"(.item + {}) *? {"q": 9}"#, J, "{\"q\":9,\"k\":0}\n"), (PRE, ".item | map_values(. + 10)", J, "{\"q\":2,\"k\":10}\n"),
    (PRE, r#".item | omit(["k"])"#, J, "{\"q\":2}\n"), (PRE, r#".item | omit(["q"])"#, J, "{\"k\":0}\n"), (PRE, r#".item | pick(["q"])"#, J, "{\"q\":2}\n"), (PRE, r#"{"a": .item} | @json"#, &[], "{\"a\":{\"q\":2,\"k\":0}}\n"), (INL, "del(.item.q) | .item.q = 9", J, "{\"item\":{\"k\":0,\"q\":9}}\n"),
    ("item:\n  <<: {q: 1}\n  q: 2\n  k: 0\n", r#"{"a": .item}"#, J, "{\"a\":{\"q\":2,\"k\":0}}\n"), (LIST, r#"{"a": .item}"#, J, "{\"a\":{\"x\":1,\"z\":9,\"k\":0}}\n"), (LIST, ".item.k = 1", J, "{\"a\":{\"x\":1,\"z\":9},\"item\":{\"x\":1,\"z\":9,\"k\":1}}\n"), (LREV, r#"{"a": .item}"#, J, "{\"a\":{\"q\":9,\"k\":0}}\n"), (LREV, ".item.k = 1", J, "{\"a\":{\"q\":9},\"item\":{\"q\":9,\"k\":1}}\n"),
    (NEST, ".", J, "{\"a\":{\"x\":1},\"item\":{\"x\":1,\"k\":0}}\n"), (NEST, ".[]", J, "{\"x\":1}\n{\"x\":1,\"k\":0}\n"), (NEST, ".item", J, "{\"<<\":{\"z\":1},\"x\":1,\"k\":0}\n"), (NEST, ".item.k = 1", J, "{\"a\":{\"x\":1},\"item\":{\"x\":1,\"k\":1}}\n"), (NEST, "[.a, .item]", J, "[{\"x\":1},{\"<<\":{\"z\":1},\"x\":1,\"k\":0}]\n"), (NEST, ". * {}", J, "{\"a\":{\"x\":1},\"item\":{\"<<\":{\"z\":1},\"x\":1,\"k\":0}}\n"),
    (NEST, "del(.a)", J, "{\"item\":{\"<<\":{\"z\":1},\"x\":1,\"k\":0}}\n"), (NBOTH, ".item.k = 1", J, "{\"b\":{\"p\":1},\"a\":{\"p\":1,\"x\":1},\"item\":{\"p\":1,\"x\":1,\"k\":1}}\n"), (NBOTH, "[.a, .item]", J, "[{\"p\":1,\"x\":1},{\"<<\":[{\"p\":1},{\"z\":1}],\"x\":1,\"k\":0}]\n"), ("l: [&a {<<: {z: 1}, x: 1}, {<<: *a, k: 0}]\n", ".l[1].k = 1", J, "{\"l\":[{\"x\":1},{\"x\":1,\"k\":1}]}\n"),
    ("a: &a {<<: {z: 1}, x: 1}\nitem:\n  <<: [*a, {q: 1}]\n  k: 0\n", ".item.k = 1", J, "{\"a\":{\"x\":1},\"item\":{\"x\":1,\"k\":1}}\n"), ("a: &a {x: 1}\nitem:\n  <<: {q: 1}\n  \"<<\": *a\n  k: 0\n", ".item.k = 1", J, "{\"a\":{\"x\":1},\"item\":{\"x\":1,\"k\":1}}\n"), ("a: &a {<<: {z: 1}, x: 1}\nb:\n  \"<<\": *a\n  k: 0\n", ".b.k = 1", J, "{\"a\":{\"x\":1},\"b\":{\"x\":1,\"k\":1}}\n"),
    ("item: {sub: {<<: {q: 1}, k: 0}, <<: {r: 2}, m: 1}\n", r#"{"a": .item}"#, J, "{\"a\":{\"sub\":{\"k\":0},\"m\":1}}\n"), (ANC, r#"{"a": .item}"#, J, "{\"a\":{\"b\":2}}\n"), (ANC, ".item.b = 3", J, "{\"item\":{\"b\":3},\"z\":1}\n"), ("item: {<<: {}, k: 0}\n", r#"{"a": .item} | @json"#, &[], "{\"a\":{\"k\":0}}\n"), ("item: {<<: 5, k: 0}\n", r#"{"a": .item} | @json"#, &[], "{\"a\":{\"k\":0}}\n"),
];

/// YAML output keeps inline merge keys expanded as before (#2513, #9700).
#[rustfmt::skip]
const YAML_ROWS: &[(&str, &str, &str)] = &[
    (INL, ".item.k = 1", "item:\n  q: 1\n  k: 1\n"), (INL, r#".item * {"q": 9}"#, "k: 0\nq: 9\n"), (ANC, ".item.b = 3", "item:\n  a: &y 1\n  b: 3\nz: *y\n"),
];

#[test]
fn inline_merge_omitted_in_built_json_5521() -> Result<()> {
    for &(doc, filter, args, expected) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}: {err}");
    }
    for &(doc, filter, expected) in YAML_ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}: {err}");
    }
    Ok(())
}
