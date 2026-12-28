//! #4136: a mapping key that `|=`, or a target with a comma or `//`, creates from a bool, a null or a
//! float is that scalar and not a string (rows captured live from pinned yq v4.53.3).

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
fn updated_typed_path_keys_are_bare_over_json_input_4136() -> Result<()> {
    check(&["-p=json", "-o=yaml"], &[
        ("{\"m\":{}}", ".m[true] |= 1", "m:\n  true: 1\n"),
        ("{\"m\":{}}", ".m[null] |= 1", "m:\n  null: 1\n"),
        ("{\"m\":{}}", ".m[1.5].x |= 1", "m:\n  1.5:\n    x: 1\n"),
        ("{\"m\":{}}", ".m[5][true] |= 1", "m:\n  5:\n    true: 1\n"),
        ("{\"b\":true,\"f\":1.5}", ".m[.b][.f] |= 1", "b: true\nf: 1.5\nm:\n  true:\n    1.5: 1\n"),
        ("{\"m\":{}}", ".m[true][\"true\"] |= 1", "m:\n  true:\n    \"true\": 1\n"),
        ("{\"m\":{}}", ".m[\"true\"][true] |= 1", "m:\n  \"true\":\n    true: 1\n"),
        ("{\"m\":{}}", ".m[true][1] |= 3", "m:\n  true:\n    - null\n    - 3\n"),
        ("{\"m\":{}}", ".m[true] |= {\"true\": 1}", "m:\n  true:\n    \"true\": 1\n"),
        ("{\"m\":{}}", ".m[true] |= 1 | .m[\"true\"] |= 2", "m:\n  true: 2\n"),
        ("{\"l\":[{},{\"b\":1}]}", ".l[][true] |= 1", "l:\n  - true: 1\n  - b: 1\n    true: 1\n"),
        ("{\"m\":{}}", "with(.m[true]; .x = 1 | .y = 2)", "m:\n  true:\n    x: 1\n    y: 2\n"),
        ("{\"m\":{}}", ".m[true] |= select(. == 1)", "m:\n  true: null\n"),
        ("{\"m\":{\"true\":0}}", ".m[true] |= 1", "m:\n  \"true\": 1\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn typed_path_keys_of_several_targets_are_bare_over_json_input_4136() -> Result<()> {
    check(&["-p=json", "-o=yaml"], &[
        ("{\"m\":{}}", "(.m[true], .m[false], .m[1.5]) = 1", "m:\n  true: 1\n  false: 1\n  1.5: 1\n"),
        ("{\"m\":{}}", "(.m[true], .m[false]) += 1", "m:\n  true: 1\n  false: 1\n"),
        ("{\"m\":{}}", "(.m[true], .m[\"false\"]) |= 1", "m:\n  true: 1\n  \"false\": 1\n"),
        ("{\"m\":{}}", "(.m.a, .m[true]) |= 1", "m:\n  a: 1\n  true: 1\n"),
        ("{\"m\":{}}", "(.m[true], .m.a) |= 1", "m:\n  true: 1\n  a: 1\n"),
        ("{\"m\":{}}", "(.m | .[true, false]) |= 3", "m:\n  true: 3\n  false: 3\n"),
        ("{\"m\":{\"true\":0}}", "(.m[true], .m[false]) |= 1", "m:\n  \"true\": 1\n  false: 1\n"),
        ("{\"l\":[{},{\"b\":1}]}", "(.l[] | (.[true], .[false])) = 1", "l:\n  - true: 1\n    false: 1\n  - b: 1\n    true: 1\n    false: 1\n"),
        ("{\"m\":{}}", "((.m[true] | select(. == 5)), .m[false]) |= 1", "m:\n  true: null\n  false: 1\n"),
        ("{\"m\":{}}", "(.m[true][0], .m[false][1]) |= 7", "m:\n  true:\n    - 7\n  false:\n    - null\n    - 7\n"),
        ("{\"m\":{}}", "(.m[true], .m[true]) |= . + 1", "m:\n  true: 2\n"),
        ("{\"m\":{}}", "(.m[true] // .m[false]) = 1", "m:\n  true: null\n  false: 1\n"),
        ("{\"m\":{}}", "(.m[true] // .m[false]) |= 1", "m:\n  true: null\n  false: 1\n"),
        ("{\"m\":{}}", "(.m[true] // .m.x) |= 2", "m:\n  true: null\n  x: 2\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn updated_typed_path_keys_compare_as_typed_4136() -> Result<()> {
    check(&[], &[
        ("m:\n  a: 1\n", ".m[true] |= 9 | .m | omit([true])", "a: 1\n"),
        ("m:\n  a: 1\n", "(.m[true], .m[1.5]) |= 9 | .m | omit([1.5])", "a: 1\ntrue: 9\n"),
        ("m:\n  a: 1\n", "(.m[true] // .m[false]) = 9 | .m | omit([true])", "a: 1\nfalse: 9\n"),
        ("m:\n  a: 1\n", ".m[true] |= 9 | .m += {\"true\": 4} | .m", "a: 1\ntrue: 9\n\"true\": 4\n"),
        ("a: &a {x: 1}\nb: *a\n", ".b[true] |= 1", "a: &a {x: 1, true: 1}\nb: *a\n"),
        ("a: &a {x: 1}\nb: *a\n", "(.b[true], .b[false]) |= 1", "a: &a {x: 1, true: 1, false: 1}\nb: *a\n"),
        ("a: &a {x: 1}\nb: *a\n", "(.b[true] // .b.y) |= 2", "a: &a {x: 1, true: null, y: 2}\nb: *a\n"),
        ("a: &a {x: 1}\nb: *a\n", ".b[true] |= 1 | .a | omit([true]) | length", "1\n"),
        ("a: &a {x: 1}\nb: *a\n", "(.b[true], .b[false]) = 1 | .a | omit([true, false]) | length", "1\n"),
        ("a: &a {x: 1}\nb: *a\n", "(.a[true], .b[true]) |= . + 1", "a: &a {x: 1, true: 2}\nb: *a\n"),
    ])
}
