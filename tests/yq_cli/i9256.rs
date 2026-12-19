//! #9256: a wildcard key in a bracket straight after a path (`.m["a*"]`) was matched against the
//! keys of the filter's input instead of `.m`'s, so a read answered `null`, a write added the
//! pattern as a stray key and `del()` removed nothing. Every row is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, output)`, run with `-o=json -I=0`.
const ROWS: &[(&str, &str, &str)] = &[
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m[\"a*\"]",
        "1\n3\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".[\"m\"][\"a*\"]",
        "1\n3\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        "(.m)[\"a*\"]",
        "1\n3\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".l[0][\"a*\"]",
        "1\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".l[][\"a*\"]",
        "1\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m[\"?\"]",
        "1\n5\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m[\"a*\"] | key",
        "\"a\"\n\"ab\"\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m[\"a*\"]?",
        "1\n3\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m[(\"a*\")]",
        "1\n3\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m[\"zz*\"]",
        "null\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".zz[\"a*\"]",
        "null\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m as $v | $v[\"a*\"]",
        "1\n3\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        "[.m[\"a*\"]]",
        "[1,3]\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".[\"m*\"][\"a*\"]",
        "1\n3\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        "(.m)[\"a*\"] = 9",
        "{\"m\":{\"a\":9,\"ab\":9,\"b\":5},\"l\":[{\"a\":1}],\"p\":\"a*\"}\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m[\"a*\"] = 9",
        "{\"m\":{\"a\":9,\"ab\":9,\"b\":5},\"l\":[{\"a\":1}],\"p\":\"a*\"}\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m[\"a*\"] |= . + 1",
        "{\"m\":{\"a\":2,\"ab\":4,\"b\":5},\"l\":[{\"a\":1}],\"p\":\"a*\"}\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m[\"a*\"] += 1",
        "{\"m\":{\"a\":2,\"ab\":4,\"b\":5},\"l\":[{\"a\":1}],\"p\":\"a*\"}\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        "del(.m[\"a*\"])",
        "{\"m\":{\"b\":5},\"l\":[{\"a\":1}],\"p\":\"a*\"}\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        "del(.[\"m\"][\"a*\"])",
        "{\"m\":{\"b\":5},\"l\":[{\"a\":1}],\"p\":\"a*\"}\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".m[\"zz*\"] = 9",
        "{\"m\":{\"a\":1,\"ab\":3,\"b\":5,\"zz*\":9},\"l\":[{\"a\":1}],\"p\":\"a*\"}\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        "del(.m[\"zz*\"])",
        "{\"m\":{\"a\":1,\"ab\":3,\"b\":5},\"l\":[{\"a\":1}],\"p\":\"a*\"}\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".l[][\"a*\"] = 7",
        "{\"m\":{\"a\":1,\"ab\":3,\"b\":5},\"l\":[{\"a\":7}],\"p\":\"a*\"}\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        "with(.; .m[\"a*\"] = 9)",
        "{\"m\":{\"a\":9,\"ab\":9,\"b\":5},\"l\":[{\"a\":1}],\"p\":\"a*\"}\n",
    ),
    (
        "m: {a: 1, ab: 3, b: 5}\nl: [{a: 1}]\np: a*\n",
        ".zz[\"a*\"] = 9",
        "{\"m\":{\"a\":1,\"ab\":3,\"b\":5},\"l\":[{\"a\":1}],\"p\":\"a*\",\"zz\":{\"a*\":9}}\n",
    ),
    (
        "k:\n  m: {a: 1}\nm: {a: 1}\n",
        ".m[\"?\"] = 9",
        "{\"k\":{\"m\":{\"a\":1}},\"m\":{\"a\":9}}\n",
    ),
    ("k:\n  m: {a: 1}\nm: {a: 1}\n", ".k.m[\"a*\"]", "1\n"),
    (
        "k:\n  m: {a: 1}\nm: {a: 1}\n",
        ".k | .m[\"a*\"] = 9",
        "{\"m\":{\"a\":9}}\n",
    ),
    (
        "k:\n  m: {a: 1}\nm: {a: 1}\n",
        ".k.m.a as $v | .k.m[\"a*\"] = $v",
        "{\"k\":{\"m\":{\"a\":1}},\"m\":{\"a\":1}}\n",
    ),
    (
        "k:\n  m: {a: 1}\nm: {a: 1}\n",
        "with(.k; .m[\"a*\"] = 9)",
        "{\"k\":{\"m\":{\"a\":9}},\"m\":{\"a\":1}}\n",
    ),
    (
        "k:\n  m: {a: 1}\nm: {a: 1}\n",
        ".k as $x | $x.m[\"a*\"]",
        "1\n",
    ),
    (
        "k:\n  m: {a: 1}\nm: {a: 1}\n",
        ".k as $x | $x[\"m*\"][\"a*\"]",
        "1\n",
    ),
    ("m: null\ne: {}\n", ".m[\"a*\"]", "null\n"),
    ("m: null\ne: {}\n", ".e[\"a*\"]", "null\n"),
    (
        "m: null\ne: {}\n",
        ".e[\"a*\"] = 9",
        "{\"m\":null,\"e\":{\"a*\":9}}\n",
    ),
    (
        "m: null\ne: {}\n",
        ".m[\"a*\"] = 9",
        "{\"m\":{\"a*\":9},\"e\":{}}\n",
    ),
];

#[test]
fn test_wildcard_bracket_after_a_path_matches_that_mapping_9256() -> Result<()> {
    for (doc, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{doc:?} {filter}");
    }
    Ok(())
}
