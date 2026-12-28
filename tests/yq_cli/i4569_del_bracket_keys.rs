//! #4569: `del()` through a bracket key (`.["a"]`, `.[.k]`) and a slice of an unquoted timestamp or
//! a `!!binary`, which yq slices to an empty sequence. Every row is a live yq v4.53.3 capture over
//! the document below; yq says `cannot index array with 'x'` where this build keeps jq's wording
//! (limitations.md).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: 2024-01-01\n\
b: !!binary aGVsbG8=\n\
q: \"2024-01-01\"\n\
k: a\n\
n: x\n\
m: {n: 2024-01-01, s: \"2024-01-01\"}\n\
l: [2024-01-01, x]\n\
i: 5\n";

/// The document as yq prints it when nothing is deleted.
const UNCHANGED: &str = r#"{"a":"2024-01-01","b":"aGVsbG8=","q":"2024-01-01","k":"a","n":"x","m":{"n":"2024-01-01","s":"2024-01-01"},"l":["2024-01-01","x"],"i":5}"#;

/// The same without `.q`.
const WITHOUT_Q: &str = r#"{"a":"2024-01-01","b":"aGVsbG8=","k":"a","n":"x","m":{"n":"2024-01-01","s":"2024-01-01"},"l":["2024-01-01","x"],"i":5}"#;

const FIELD_X: &str = r#"Cannot index array with string "x""#;
const FIELD_Y: &str = r#"Cannot index array with string "y""#;
const INDEX: &str = "index [-1] out of range, array size is 0";

fn assert_fails(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, message) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains(message), "{filter}: {stderr}");
    }
    Ok(())
}

fn assert_prints(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I0"])?;
        assert_eq!((stdout.trim_end(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}

/// A literal bracket key names a field, on either side of the slice, and a `?` covers it alone.
#[test]
fn test_del_through_a_bracket_key_and_a_timestamp_slice_fails_4569() -> Result<()> {
    assert_fails(&[
        (r#"del(.["a"][0:2].x)"#, FIELD_X),
        (r#"del(.["b"][0:2].x)"#, FIELD_X),
        (r#"del(.["m"]["n"][0:2].x)"#, FIELD_X),
        (r#"del(.m["n"][0:2]["x"])"#, FIELD_X),
        (r#"del(.["l"][][0:2].x)"#, FIELD_X),
        (r#"del(.["a"][0:2].x, .q)"#, FIELD_X),
        (r#"del(.["q"], .a[0:2].x)"#, FIELD_X),
        (r#"del((.["a"], .q)[0:2].x)"#, FIELD_X),
        (r#"del(.["a"]?[0:2].x)"#, FIELD_X),
        (r#"del(.a[0:2]["x"])"#, FIELD_X),
        (r#"del(.a[0:2]["-1"])"#, INDEX),
        (r#"del(.a[0:2]["x"], .q)"#, FIELD_X),
        (r#"del(.a[1+0:]["x"])"#, FIELD_X),
        (r#"del(.a[0:2]["y"]["x"]?)"#, FIELD_Y),
        (r#"del(.a[0:2]["y"], .l[.n])"#, FIELD_Y),
    ])
}

/// A computed key ahead of the slice reads the whole input, and one in a later pipe stage the slice.
#[test]
fn test_del_through_a_computed_key_and_a_timestamp_slice_fails_4569() -> Result<()> {
    assert_fails(&[
        ("del(.[.k][0:2].x)", FIELD_X),
        ("del(.[.k][0:2].x, .q)", FIELD_X),
        (r#"del(.q, .[.k][0:2]["x"])"#, FIELD_X),
        ("del(.[.k]?[0:2].x)", FIELD_X),
        (r#"del(.[("q", "a")][0:2].x)"#, FIELD_X),
        (r#"del(.m[("s", "n")][0:2].x)"#, FIELD_X),
        ("del(.l[.i - 5][0:2].x)", FIELD_X),
        ("del(.m[.n], .a[0:2].y)", FIELD_Y),
        (
            "del(.a[0:2] | .[.k])",
            r#"Cannot index array with string "k""#,
        ),
        (
            r#"del(.a[0:2] | .["x" + "y"])"#,
            r#"Cannot index array with string "xy""#,
        ),
        (r#"del(.a[0:2] | .[("0", "x")])"#, FIELD_X),
    ])
}

/// A string cuts its text, and `?`, an absent key and an integer key cannot fail on an empty
/// sequence, so the other targets are still deleted.
#[test]
fn test_del_through_a_bracket_key_that_cannot_fail_still_deletes_4569() -> Result<()> {
    assert_prints(&[
        (r#"del(.["q"][0:2].x)"#, UNCHANGED),
        (r#"del(.m["s"][0:2].x)"#, UNCHANGED),
        (r#"del(.["zz"][0:2].x, .q)"#, WITHOUT_Q),
        (r#"del(.["a"][0:2].x?)"#, UNCHANGED),
        (r#"del(.a[0:2]["x"]?, .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2]["y"]?["x"])"#, UNCHANGED),
        (r#"del(.a[0:2]["0"], .["q"])"#, WITHOUT_Q),
        (r#"del(.a["y"][0:2].x)"#, UNCHANGED),
        ("del(.m[.k][0:2].y)", UNCHANGED),
        (r#"del(.["m"].s[0:2][.n])"#, UNCHANGED),
        ("del(.[.k][0:2][0])", UNCHANGED),
        ("del(.[.k][0:2].x?)", UNCHANGED),
        ("del(.l[.i - 4][0:2].x)", UNCHANGED),
        (r#"del(.a[0:2] | .["0" + "1"], .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2] | .[("0", "1")])"#, UNCHANGED),
    ])
}

/// An index into the empty sequence is a null, whose slice yq still tags `!!null`: a bracket step
/// takes that for a null and cannot fail, where a dotted field does.
#[test]
fn test_del_through_a_bracket_key_on_a_slice_of_a_null_deletes_the_rest_4569() -> Result<()> {
    assert_prints(&[
        (r#"del(.a[0:2][0][0:1]["x"], .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2]["0"][0:1]["x"], .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2].0[0:1]["x"], .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2][5][0:1]["x"], .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2][0][1+0:]["x"], .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2][0][0:1][0:1]["x"], .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2][0][0:1]["-1"], .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2][0][0:1]["x"].y, .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2][0]["x"][0:1]["y"], .q)"#, WITHOUT_Q),
        ("del(.a[0:2][0][0:1][.n], .q)", WITHOUT_Q),
        (r#"del(.a[0:2][0] | .[0:1] | .["x"], .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2][0] | .[0:1] | .["x" + "y"], .q)"#, WITHOUT_Q),
        (r#"del(.a[0:2] | .[1 + 0] | .[0:1]["x"], .q)"#, WITHOUT_Q),
        (
            r#"del(.["a"][0:2] | select(true) | .[0] | .[0:1]["x"], .q)"#,
            WITHOUT_Q,
        ),
        (r#"del(.[.k][0:2][0][0:1]["x"], .q)"#, WITHOUT_Q),
        (r#"del((.a, .b)[0:2][0][0:1]["x"], .q)"#, WITHOUT_Q),
    ])?;
    assert_fails(&[
        ("del(.a[0:2][0][0:1].x, .q)", FIELD_X),
        (r#"del(.["a"][0:2]["0"][0:1].x, .q)"#, FIELD_X),
        (r#"del(.a[0:2][0:1]["x"], .q)"#, FIELD_X),
    ])
}
