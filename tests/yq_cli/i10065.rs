//! #10065: `pivot` inside a larger filter and `array_to_map` on a mapping wrote their keys with no
//! record of what they are, so a string key that reads as a number or a bool lost its quotes. yq's
//! `pivot` makes every key a new string (`{8080: a}` gives `"8080"`), and `array_to_map` keeps each
//! key as it is in the mapping. Every expected output is what yq v4.53.3 prints.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin};

/// (document, filter, expected stdout).
type Row = (&'static str, &'static str, &'static str);

const PIVOT_ROWS: &[Row] = &[
    (
        "svc:\n  - {\"8080\": a}\n  - {\"8080\": b}\n",
        ".svc |= pivot",
        "svc:\n  \"8080\":\n    - a\n    - b\n",
    ),
    (
        "svc:\n  - {\"8080\": a}\n  - {\"8080\": b}\n",
        "[.svc | pivot]",
        "- \"8080\":\n    - a\n    - b\n",
    ),
    (
        "svc:\n  - {\"8080\": a}\n  - {\"8080\": b}\n",
        "{\"k\": (.svc | pivot)}",
        "k:\n  \"8080\":\n    - a\n    - b\n",
    ),
    (
        "svc:\n  - {\"8080\": a}\n  - {\"8080\": b}\n",
        ".x = (.svc | pivot)",
        "svc:\n  - {\"8080\": a}\n  - {\"8080\": b}\nx:\n  \"8080\":\n    - a\n    - b\n",
    ),
    (
        "m:\n  - {8080: a, 1.5: x}\n  - {8080: b, 1.5: y}\n",
        ".m |= pivot",
        "m:\n  \"8080\":\n    - a\n    - b\n  \"1.5\":\n    - x\n    - y\n",
    ),
    (
        "m:\n  - {~: a, 2001-01-01: x, k: 1}\n",
        ".m |= pivot",
        "m:\n  \"~\":\n    - a\n  \"2001-01-01\":\n    - x\n  k:\n    - 1\n",
    ),
    (
        "svc:\n  - {8080: a}\n  - {\"8080\": b}\n",
        ".svc |= pivot",
        "svc:\n  \"8080\":\n    - a\n    - b\n",
    ),
    (
        "m:\n  - - {\"true\": a}\n    - {\"true\": b}\n",
        ".m |= map(pivot)",
        "m:\n  - \"true\":\n      - a\n      - b\n",
    ),
    (
        "m:\n  - {\"1\": a}\n  - {1: b}\n",
        "[.m[]] | pivot",
        "\"1\":\n  - a\n  - b\n",
    ),
    (
        "m:\n  - {\"1\": a}\n  - {1: b}\n",
        "(.m | pivot) as $p | $p",
        "\"1\":\n  - a\n  - b\n",
    ),
    (
        "m:\n  - {1: a, 2: b}\n",
        ".m |= (pivot | del(.[\"1\"]))",
        "m:\n  \"2\":\n    - b\n",
    ),
];

const ARRAY_TO_MAP_ROWS: &[Row] = &[
    (
        "\"1\": a\n\"true\": b\n",
        "array_to_map",
        "\"1\": a\n\"true\": b\n",
    ),
    (
        "2: b\n~: d\n\"1.50\": e\n1.5: f\n",
        "array_to_map",
        "2: b\n~: d\n\"1.50\": e\n1.5: f\n",
    ),
    (
        "k: g\nn: ~\n\"2001-01-01\": h\n2001-01-02: i\n",
        "array_to_map",
        "k: g\n\"2001-01-01\": h\n2001-01-02: i\n",
    ),
    ("\"1\": a\n1: b\n", "array_to_map", "1: b\n"),
    ("1: a\n\"1\": b\n", "array_to_map", "\"1\": b\n"),
    ("? [a]\n: 1\nk: 2\n", "array_to_map", "? [a]\n: 1\nk: 2\n"),
    (
        "m:\n  \"1\": a\n  2: b\n",
        "[.m | array_to_map]",
        "- \"1\": a\n  2: b\n",
    ),
    (
        "m:\n  \"1\": a\n  2: b\n",
        ".m |= array_to_map",
        "m:\n  \"1\": a\n  2: b\n",
    ),
    (
        "m:\n  \"1\": a\n  2: b\n",
        "{\"a\": .m} | .a |= array_to_map",
        "a:\n  \"1\": a\n  2: b\n",
    ),
    (
        "m:\n  \"1\": a\n  2: b\n",
        ". as $x | $x.m | array_to_map",
        "\"1\": a\n2: b\n",
    ),
    (
        "m:\n  \"1\": a\n  2: b\n",
        ".m | array_to_map | keys",
        "- \"1\"\n- 2\n",
    ),
    (
        "m:\n  \"1\": a\n  2: b\n",
        ".m | array_to_map | to_entries",
        "- key: \"1\"\n  value: a\n- key: 2\n  value: b\n",
    ),
    (
        "m:\n  \"1\": a\n  2: b\n",
        ".m |= (array_to_map | with_entries(.))",
        "m:\n  \"1\": a\n  2: b\n",
    ),
    (
        "m:\n  \"1\": a\n  2: b\n",
        ".m | array_to_map | del(.[\"1\"])",
        "2: b\n",
    ),
    (
        "m:\n  \"1\": a\n  2: b\n",
        ".m | array_to_map | .[\"1\"] = 5 | .[\"2\"] = 6",
        "\"1\": 5\n2: 6\n",
    ),
    (
        "x: 1\n",
        "{\"1\": \"a\", \"2\": \"b\"} | array_to_map",
        "\"1\": a\n\"2\": b\n",
    ),
    ("- a\n- b\n", "array_to_map", "0: a\n1: b\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    for &(document, filter, expected) in rows {
        let (output, code) = run_yq_stdin(filter, document, &[])?;
        assert_eq!(
            (output.as_str(), code),
            (expected, 0),
            "{filter} on {document:?}"
        );
    }
    Ok(())
}

#[test]
fn pivot_writes_every_key_as_a_string_10065() -> Result<()> {
    check(PIVOT_ROWS)
}

#[test]
fn array_to_map_keeps_the_type_of_each_key_10065() -> Result<()> {
    check(ARRAY_TO_MAP_ROWS)
}

/// JSON output spells every key as a string, in both modes.
#[test]
fn json_output_of_pivot_is_as_it_was_10065() -> Result<()> {
    let document = "[{\"8080\":1},{\"8080\":2}]";
    let (output, code) = run_yq_stdin("[pivot]", document, &["-o=json", "-I=0"])?;
    assert_eq!((output.as_str(), code), ("[{\"8080\":[1,2]}]\n", 0));
    let (output, code) = run_jq_stdin("[pivot]", document, &["-c"])?;
    assert_eq!((output.as_str(), code), ("[{\"8080\":[1,2]}]\n", 0));
    Ok(())
}
