//! #10047: a `select` in the target of a write (`=`, `|=`, `op=`, `del()`) that collects `key` into
//! `[..]` or `{..}` is judged against the key of the node the select stands at, as yq does. It used
//! to resolve to no target, so the write did nothing and exited 0. Every row was captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// (input, filter, yq's `-o=json -I=0` output). The last rows are ones where yq's collected key is not
/// the plain string of its text, so the member stays.
const ROWS: &[(&str, &str, &str)] = &[
    (
        "arr: [a, b]\n",
        "del(.arr[] | select([key] | .[0] == 0))",
        r#"{"arr":["b"]}"#,
    ),
    (
        "arr: [a, b]\n",
        r#"(.arr[] | select([key] | contains([0]))) = "z""#,
        r#"{"arr":["z","b"]}"#,
    ),
    (
        "arr: [a, b]\n",
        r#"(.arr[] | select({"k": key} | .k == 0)) |= "z""#,
        r#"{"arr":["z","b"]}"#,
    ),
    (
        "arr: [a, b]\n",
        "del(.arr[] | select([key] | length == 1))",
        r#"{"arr":[]}"#,
    ),
    (
        "arr: [a, b]\n",
        r#"(.arr[] | select([key, .] | .[1] == "b")) = "z""#,
        r#"{"arr":["a","z"]}"#,
    ),
    (
        "arr: [a, b]\n",
        r#"(.arr[] | select([key] == [0])) = "z""#,
        r#"{"arr":["a","b"]}"#,
    ),
    (
        "arr: [a, b]\n",
        r#"(.arr[] | select([key + 1] | .[0] == 2)) = "z""#,
        r#"{"arr":["a","z"]}"#,
    ),
    (
        "arr: [a, b]\n",
        "del(.arr[] | select([key] as $k | $k[0] == 1))",
        r#"{"arr":["a"]}"#,
    ),
    (
        "arr: [a, b]\n",
        "with(.arr; del(.[] | select([key] | .[0] == 0)))",
        r#"{"arr":["b"]}"#,
    ),
    (
        "arr: [a, b]\n",
        r#".arr |= ((.[] | select([key] | .[0] == 1)) |= "z")"#,
        r#"{"arr":["a","z"]}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"del(.m[] | select([key] | .[0] == "x"))"#,
        r#"{"m":{"y":2}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"(.m[] | select([key] | contains(["y"]))) += 5"#,
        r#"{"m":{"x":1,"y":7}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"(.m[] | select({(key): 1} | has("x"))) = 9"#,
        r#"{"m":{"x":9,"y":2}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"(.m[] | select({"k": key, "v": .} | (.k == "y" and .v == 2))) = 9"#,
        r#"{"m":{"x":1,"y":9}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"(.m[] | select({"k": key, "v": .} | .k == "y" and .v == 2)) = 9"#,
        r#"{"m":{"x":1,"y":2}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"(.m[] | select({"k": [key]} | .k[0] == "x")) = 9"#,
        r#"{"m":{"x":9,"y":2}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"(.m[] | select([key] | .[0] | tag == "!!str")) = 9"#,
        r#"{"m":{"x":9,"y":9}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"(.. | select([key] | .[0] == "x")) = 9"#,
        r#"{"m":{"x":9,"y":2}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"del(.m[] | select(["x", "z"] - [key] | length == 1))"#,
        r#"{"m":{"y":2}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"(.m[] | select([key] | .[0] == "x") | key) = "q""#,
        r#"{"m":{"q":1,"y":2}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        "del(.m[] | select([.x | key] | length == 0))",
        r#"{"m":{}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"(.m[] | select([key, tag] | .[0] == "x")) = 9"#,
        r#"{"m":{"x":9,"y":2}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"(.m[] | select({"k": key, "s": style} | .k == "x")) = 9"#,
        r#"{"m":{"x":9,"y":2}}"#,
    ),
    (
        "q: &x x\nm: {*x : a}\n",
        r#"del(.m[] | select([key] | .[0] == "x"))"#,
        r#"{"q":"x","m":{"x":"a"}}"#,
    ),
    (
        "m: {~: a}\n",
        "del(.m[] | select([key] | .[0]))",
        r#"{"m":{"~":"a"}}"#,
    ),
    (
        "m: {1: a}\n",
        r#"(.m[] | select([key] | contains(["1"]))) = 9"#,
        r#"{"m":{"1":"a"}}"#,
    ),
    (
        "m: {\"x\": a}\n",
        r#"del(.m[] | select([key] | tostring == "- x"))"#,
        r#"{"m":{"x":"a"}}"#,
    ),
    (
        "m: {\"x\": a}\n",
        r#"del(.m[] | select([key] | to_yaml == "- x\n"))"#,
        r#"{"m":{"x":"a"}}"#,
    ),
    (
        "m: {\"x\": a}\n",
        r#"del(.m[] | select([key] | "\(.)" == "- x"))"#,
        r#"{"m":{"x":"a"}}"#,
    ),
];

#[test]
fn a_select_that_collects_key_reaches_the_matching_nodes_10047() -> Result<()> {
    for (input, filter, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(out.trim_end(), *expected, "{filter} on {input:?}");
        assert_eq!(code, 0, "{filter} on {input:?}");
    }
    Ok(())
}

#[test]
fn the_document_keeps_its_presentation_10047() -> Result<()> {
    let input = "# top\narr:\n  - a # one\n  - b # two\nm:\n  x: 1 # ex\n  \"y\": 2\n";
    for (filter, expected) in [
        (
            "del(.arr[] | select([key] | .[0] == 0))",
            "# top\narr:\n  - b # two\nm:\n  x: 1 # ex\n  \"y\": 2\n",
        ),
        (
            r#"(.m[] | select({"k": key} | .k == "y")) = 9"#,
            "# top\narr:\n  - a # one\n  - b # two\nm:\n  x: 1 # ex\n  \"y\": 9\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(out, expected, "{filter}");
        assert_eq!(code, 0, "{filter}");
    }
    Ok(())
}

/// Where the write still does nothing: (input, filter, this tool's answer, yq v4.53.3's). The key's
/// type is not known, the document has an alias, or the condition may read how the key is spelled.
const GAPS: &[(&str, &str, &str, &str)] = &[
    (
        "m: {1: a}\n",
        r#"(.m[] | select([key] | .[0] == "1")) = 9"#,
        r#"{"m":{"1":"a"}}"#,
        r#"{"m":{"1":9}}"#,
    ),
    (
        "q: &a 1\nm: {x: *a, y: 2}\n",
        r#"del(.m[] | select([key] | .[0] == "x"))"#,
        r#"{"q":1,"m":{"x":1,"y":2}}"#,
        r#"{"q":1,"m":{"y":2}}"#,
    ),
    (
        "q: &a 1\nm: {x: *a, y: 2}\n",
        r#".m |= del(.[] | select([key] | .[0] == "y"))"#,
        r#"{"q":1,"m":{"x":1,"y":2}}"#,
        r#"{"q":1,"m":{"x":1}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"del(.m[] | select([key] | tostring == "- x"))"#,
        r#"{"m":{"x":1,"y":2}}"#,
        r#"{"m":{"y":2}}"#,
    ),
    (
        "m: {x: 1, y: 2}\n",
        r#"del(.m[] | select([select(key == "x")] | length == 1))"#,
        r#"{"m":{"x":1,"y":2}}"#,
        r#"{"m":{"y":2}}"#,
    ),
];

#[test]
fn a_collected_key_that_is_not_bound_still_differs_from_yq_10047() -> Result<()> {
    for &(input, filter, ours, yq) in GAPS {
        let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter} on {input:?}");
        assert_eq!(out.trim_end(), ours, "{filter} on {input:?}");
        assert_ne!(
            ours, yq,
            "{filter}: no longer a gap, drop it from the table"
        );
    }
    Ok(())
}
