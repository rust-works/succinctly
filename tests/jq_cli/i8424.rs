//! #8424: a literal `null` slice bound (`.[null:2]`, `.[(null):2]`, `.[1:null]`) is an absent
//! one in jq mode, as in jq, whose grammar compiles `.[:2]` as `.[null:2]`.
//!
//! The parser used to keep such a bound as a runtime expression, which made the slice a dynamic
//! path target. A program holding one anywhere then ran on the path-mode interpreter instead of
//! the shipped route: it materialized its document first (+19.5% instructions on a 1 MB
//! document for `([1,2,3] | .[null:2] = []) as $q | ...`, #8424's gate), and refused succinctly's
//! extensions, as the interpreter does.
//!
//! The rows run on the call machine, the plain route and the shipped evaluators (`i8310::check`).
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64).

use anyhow::Result;

use super::i8310::{check, Row};
use crate::run_jq_full;

const E: &str = "jq: error (at <unknown>): Array/string slice indices must be integers\n";

/// Reads, paths, updates and the refusals of a `null` bound beside one that is not a number.
#[test]
fn a_null_slice_bound_is_an_absent_one_8424() -> Result<()> {
    let rows: &[Row<'_>] = &[
        ("[1,2,3] | .[null:2]", "", "[1,2]\n", "", 0),
        ("[1,2,3] | .[(null):2]", "", "[1,2]\n", "", 0),
        ("[1,2,3] | .[null:null]", "", "[1,2,3]\n", "", 0),
        ("[1,2,3] | .[1:null]", "", "[2,3]\n", "", 0),
        ("\"abcd\" | .[null:2]", "", "\"ab\"\n", "", 0),
        ("[1,2,3] | .[null:\"a\"]", "", "", E, 5),
        ("[1,2,3] | .[\"a\":null]", "", "", E, 5),
        ("[1,2,3] | .[null:2] = [9]", "", "[9,3]\n", "", 0),
        ("[1,2,3] | .[null:2] |= map(.+1)", "", "[2,3,3]\n", "", 0),
        ("[1,2,3] | .[1:null] += [7]", "", "[1,2,3,7]\n", "", 0),
        ("null | .[null:2] = [1]", "", "[1]\n", "", 0),
        ("[1,2,3] | del(.[null:2])", "", "[3]\n", "", 0),
        ("[1,2,3] | del(.[1:null])", "", "[1]\n", "", 0),
        (
            "[1,2,3] | path(.[null:null])",
            "",
            "[{\"start\":null,\"end\":null}]\n",
            "",
            0,
        ),
        (
            "[1,2,3] | path(.[null:2] | .[0])",
            "",
            "[{\"start\":null,\"end\":2},0]\n",
            "",
            0,
        ),
        ("[1,2,3] | [paths(.[null:2]?)]", "", "[]\n", "", 0),
        (
            "[1,2,3] | getpath([{\"start\":null,\"end\":2}])",
            "",
            "[1,2]\n",
            "",
            0,
        ),
        (
            "[1,2,3] | setpath([{\"start\":null,\"end\":2}]; [9])",
            "",
            "[9,3]\n",
            "",
            0,
        ),
        (
            "[1,2,3] | try (.[null:2] = 1) catch .",
            "",
            "\"A slice of an array can only be assigned another array\"\n",
            "",
            0,
        ),
        (
            "[1,2,3] | try del(.[null:\"a\"]) catch .",
            "",
            "\"Array/string slice indices must be integers\"\n",
            "",
            0,
        ),
        (
            "[1,2,3] | try (.[null:{}] |= .) catch .",
            "",
            "\"Array/string slice indices must be integers\"\n",
            "",
            0,
        ),
        (
            "{} | try .[null:2] catch .",
            "",
            "\"Cannot index object with object\"\n",
            "",
            0,
        ),
    ];
    check(rows)
}

/// The route: a program holding a `null`-bound store keeps the shipped route, as one with
/// `.[0:2]` does. The path-mode interpreter refuses succinctly's extensions (`line`, `parent`) in a
/// program with a dynamic path target, so before this fix these programs were refused at compile
/// time; a bound that really is computed (`$x`) still is.
#[test]
fn a_null_bound_store_keeps_the_shipped_route_8424() -> Result<()> {
    let input = Some(r#"{"a":[1,2,3]}"#);
    for (program, want) in [
        ("([1,2,3] | .[null:2] = []) as $q | .a | line", "1\n"),
        ("([1,2,3] | .[1:null] |= .) as $q | .a | line", "1\n"),
        ("([1,2,3] | del(.[null:2])) as $q | .a | line", "1\n"),
        (
            "([1,2,3] | .[null:2] = []) as $q | .a | parent",
            "{\"a\":[1,2,3]}\n",
        ),
        ("([1,2,3] | .[0:2] = []) as $q | .a | line", "1\n"),
    ] {
        let (stdout, stderr, code) = run_jq_full(&["-c", program], input)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "`{program}`: {stderr}");
    }
    let (stdout, stderr, code) = run_jq_full(
        &[
            "-c",
            "--argjson",
            "x",
            "null",
            "([1,2,3] | .[$x:2] = []) as $q | .a | line",
        ],
        input,
    )?;
    assert_eq!(
        (stdout.as_str(), code),
        ("", 3),
        "a computed bound is still a dynamic target: {stderr}"
    );
    assert!(
        stderr.contains("line is not supported in a program whose path expression"),
        "{stderr}"
    );
    Ok(())
}
