//! #4136: a mapping key that `.m[K] = v` creates from a bool, a null or a float is that scalar and
//! not a string, through every step of the path (rows verified live against pinned yq v4.53.3).

use anyhow::Result;

use crate::run_yq_stdin;

fn check(flags: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let got = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((got.0.as_str(), got.1), (expected, 0), "{filter} on {doc}");
    }
    Ok(())
}

/// JSON input quotes a string key that reads as another type, so a typed one is told apart.
#[test]
#[rustfmt::skip]
fn typed_path_keys_are_bare_over_json_input_4136() -> Result<()> {
    check(&["-p=json", "-o=yaml"], &[
        ("{\"b\":true,\"f\":1.5,\"n\":null}", ".m[.b][.f][.n] = 1 | .m", "true:\n  1.5:\n    null: 1\n"),
        ("{\"b\":true}", ".b as $k | .[$k] = 1", "b: true\ntrue: 1\n"),
        ("{\"m\":{}}", ".m[true] += 1", "m:\n  true: 1\n"),
        ("{\"m\":{}}", ".m[true][\"true\"] = 1", "m:\n  true:\n    \"true\": 1\n"),
        ("{\"m\":{}}", ".m[\"true\"][true] = 1", "m:\n  \"true\":\n    true: 1\n"),
        ("{\"m\":{}}", ".m[5][true] = 1", "m:\n  5:\n    true: 1\n"),
        ("{\"m\":{\"5\":{}}}", ".m[5][true] = 1", "m:\n  \"5\":\n    true: 1\n"),
        // The step keeps its type where a pipe joins it to the path before it.
        ("{\"a\":[{},{\"b\":1}]}", "(.a[] | .[true]) = 1", "a:\n  - true: 1\n  - b: 1\n    true: 1\n"),
        // A key the mapping already has stays what it is, and a string key stays a string.
        ("{\"m\":{\"true\":0}}", ".m[true] = 1", "m:\n  \"true\": 1\n"),
        // `.a[1.0]` is the element the write goes through, so its key is not a new one.
        ("{\"a\":[0,{\"true\":5}]}", ".a[(.a|length)/2][true] = 9", "a:\n  - 0\n  - \"true\": 9\n"),
        ("{}", ".z[true] = 1 | .z[\"true\"] = 2", "z:\n  true: 2\n"),
        // A list or mapping key is the string key `""` here (yq creates the collection key).
        ("{\"k\":[1]}", ".m[.k] = 1 | .m", "\"\": 1\n"),
        ("{\"o\":{\"x\":1}}", ".m[.o] = 1 | .m", "\"\": 1\n"),
        ("{\"t\":\"xtrue\"}", ".[.t | sub(\"x\";\"\")] = 1", "t: xtrue\n\"true\": 1\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn typed_path_keys_compare_as_typed_4136() -> Result<()> {
    check(&[], &[
        ("m:\n  a: 1\n", ".m[true] = 9 | .m | omit([true])", "a: 1\n"),
        ("m:\n  a: 1\n", ".m[1.5] = 9 | .m | omit([1.5])", "a: 1\n"),
        ("m: {}\n", ".m[true] = 9 | .m += {\"true\": 4} | .m", "true: 9\n\"true\": 4\n"),
        // Each path of a fan-out keeps its own steps' types when an alias redirects it (#1351).
        ("a: &a {x: 1}\nb: *a\nc: {y: 2}\n", "(.[] | .[true]) = 9 | .a | omit([true]) | length", "1\n"),
        ("a: &a {x: 1}\nb: *a\nc: {y: 2}\n", "(.[] | .[true]) = 9 | .c | omit([true]) | length", "1\n"),
    ])
}
