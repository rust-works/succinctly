//! #8464: yq's bare `first` read is its own operator, not jq's `.[0]`: a non-empty sequence answers
//! its element 0, a mapping its first key as a string, and a scalar, `null`, `[]` or `{}` answer
//! nothing (exit 0). It used to read `Cannot index string with number` on a string and `null` on `null`
//! or `[]`. Every row is captured from yq v4.53.3 (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin;

/// `(input, filter, stdout)`.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    ("\"x\"", "first", ""),
    ("5", "first", ""),
    ("true", "first", ""),
    ("~", "first", ""),
    ("[]", "first", ""),
    ("{}", "first", ""),
    ("[1, 2]", "first", "1\n"),
    ("[[], [3]]", "first", "[]\n"),
    ("{a: 1, b: 2}", "first", "\"a\"\n"),
    ("{a: [1, 2], b: {c: 3}}", "first", "\"a\"\n"),
    // Wrapped, combined and bound.
    ("\"x\"", "[first]", "[]\n"),
    ("~", "[first]", "[]\n"),
    ("{a: 1, b: 2}", "[first]", "[\"a\"]\n"),
    ("{a: 1, b: 2}", "(first)", "\"a\"\n"),
    ("{a: 1, b: 2}", "first | length", "1\n"),
    ("{a: 1, b: 2}", "first | type", "\"!!str\"\n"),
    ("{a: 1, b: 2}", "first as $x | $x", "\"a\"\n"),
    ("5", "first // \"d\"", "\"d\"\n"),
    ("{}", "first // \"d\"", "\"d\"\n"),
    ("{a: 1, b: 2}", "first // \"d\"", "\"a\"\n"),
    ("5", "first, .", "5\n"),
    ("{}", "first, .", "{}\n"),
    ("{a: 1, b: 2}", "first, .", "\"a\"\n{\"a\":1,\"b\":2}\n"),
    ("5", "first == 1", "false\n"),
    // Per member of a map.
    ("[\"x\"]", "map(first)", "[]\n"),
    ("[[], [3]]", "map(first)", "[3]\n"),
    ("[[1], [~, 2]]", "map(first)", "[1,null]\n"),
    ("[{a: 1}, {b: 2}]", "map(first)", "[\"a\",\"b\"]\n"),
    ("{a: [1, 2], b: {c: 3}}", "map(first)", "[1,\"c\"]\n"),
    ("[[], [3]]", "map_values(first)", "[[],3]\n"),
    ("{a: [1, 2], b: {c: 3}}", "map_values(first)", "{\"a\":1,\"b\":\"c\"}\n"),
];

#[test]
fn bare_first_reads_as_yqs_operator_8464() -> Result<()> {
    for (input, filter, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} over {input}"
        );
    }
    Ok(())
}

/// A write through `first` is unchanged: it names element 0 of a sequence and nothing on the rest.
#[test]
fn writes_through_first_stay_as_before_8464() -> Result<()> {
    for (input, filter, expected) in [
        ("[1, 2]", "first = 9", "[9,2]\n"),
        ("[1, 2]", "del(first)", "[2]\n"),
        ("[]", "first = 9", "[]\n"),
        ("5", "first = 9", "5\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} over {input}"
        );
    }
    Ok(())
}
