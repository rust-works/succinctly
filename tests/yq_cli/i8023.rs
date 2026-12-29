//! #8023: a `$name` branch of a union after a fan-out is one node in yq, whose `GET_VARIABLE` hands
//! back the variable's own list, where a literal branch is one node per input:
//! `.a[] | ($v, 1)` over three members is `$v` once and `1` three times. A variable bound to a
//! scalar that is no node of the document (`5 as $v`, or `.n as $v` after a write) was substituted
//! as a literal, so it was read per node. Every row is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: [1, 2, 3]\nn: 4\n";

/// Rows that read the variable once per input before the fix.
const ONCE: &[(&str, &str)] = &[
    (
        ".n = 7 | .n as $v | .y = [.a[] | ($v, $v)]",
        "{\"a\":[1,2,3],\"n\":7,\"y\":[7]}\n",
    ),
    (
        ".n = 7 | .n as $v | .a |= [.[] | ($v, 1)]",
        "{\"a\":[7,1,1,1],\"n\":7}\n",
    ),
    (
        ".n = 7 | .n as $v | .a += [.a[] | ($v, 1)]",
        "{\"a\":[1,2,3,7,1,1,1],\"n\":7}\n",
    ),
    (".n = 7 | .n as $v | [.a[] | ($v, $v)]", "[7]\n"),
    (".n = 7 | .n as $v | [.a[] | ($v, $v, $v)]", "[7,7]\n"),
    (".n = 7 | .n as $v | [.a[] | ($v, $v, $v, $v)]", "[7,7,7]\n"),
    (
        ".n = 7 | .n as $v | .n as $w | [.a[] | ($v, $w)]",
        "[7,7]\n",
    ),
    (".n = 7 | .n as $v | [.a[] | ($v, 1)]", "[7,1,1,1]\n"),
    (".n = 7 | .n as $v | [.a[] | ($v, 1, $v)]", "[7,1,1,1,7]\n"),
    (".n = 7 | .n as $v | [.a[] | ($v, $v, 1)]", "[7,7,1,1,1]\n"),
    (".n = 7 | .n as $v | [.a[] | (1, $v, $v)]", "[1,1,1,7]\n"),
    (
        ".n = 7 | .n as $v | [.a[] | (($v, 1), $v)]",
        "[7,1,1,1,7]\n",
    ),
    (".n = 7 | .n as $v | [.a[] | ({}, $v)]", "[{},7]\n"),
    (".n = 7 | .n as $v | .a | map($v, 1)", "[7,1,1,1]\n"),
    (".n = 7 | .n as $v | .a[] | ($v, 1)", "7\n1\n1\n1\n"),
    ("5 as $v | [.a[] | ($v, 5)]", "[5,5,5,5]\n"),
    (
        "5 as $v | .y = [.a[] | ($v, .)]",
        "{\"a\":[1,2,3],\"n\":4,\"y\":[5,1,2,3]}\n",
    ),
    ("null as $v | [.a[] | ($v, 1)]", "[null,1,1,1]\n"),
    ("(1, 2) as $v | [.a[] | ($v, .)]", "[1,1,2,3]\n[2,1,2,3]\n"),
    (
        "5 as $v | .a[] as $i | [.a[] | ($v, $i)]",
        "[5,1]\n[5,2]\n[5,3]\n",
    ),
    ("5 as $v | [.a[] | (($v, 1) | . + 1)]", "[6,2,2,2]\n"),
    ("5 as $v | [.a[] | ($v | . + 1, 1)]", "[6,1,1,1]\n"),
    ("5 as $v | [.a[] | ((. | $v), 1) | . + 1]", "[6,2,2,2]\n"),
    (
        "5 as $v | [.a[] | with_dtf(\"2006\"; $v, 1)]",
        "[5,1,1,1]\n",
    ),
    (
        "5 as $v | [with_dtf(\"2006\"; .a[] | ($v, 1))]",
        "[5,1,1,1]\n",
    ),
    ("[1, 2] | 5 as $v | [.[] | ($v, 1)]", "[5,1,1]\n"),
    ("5 as $v | [.a[] | (($v | line), 1)]", "[0,1,1,1]\n"),
    ("5 as $v | [.a[] | (($v | [key]), 1)]", "[[],1,1,1]\n"),
    (
        "5 as $v | with(.a; . = [.[] | ($v, .)])",
        "{\"a\":[5,1,2,3],\"n\":4}\n",
    ),
];

/// Rows that agreed already: over an empty list, where the variable is no stage, where the list is
/// one node, and in a write's target or `del`, where the variable stays a literal.
const KEPT: &[(&str, &str)] = &[
    ("5 as $v | [.a[] | select(. > 9) | ($v, .)]", "[5]\n"),
    (
        "5 as $v | [.a[] | (. + $v, [$v], {\"k\": $v}, \"\\($v)\")]",
        "[6,7,8,[5],[5],[5],{\"k\":5},{\"k\":5},{\"k\":5},\"5\",\"5\",\"5\"]\n",
    ),
    (
        "5 as $v | [.a[] | ($v == 1, 1)]",
        "[false,false,false,1,1,1]\n",
    ),
    ("5 as $v | [.a[] | ($v, 1) + 1]", "[6,2,6,2,6,2]\n"),
    ("5 as $v | [.a[] | . as $q | ($v, $q)]", "[5,1,5,2,5,3]\n"),
    (
        "5 as $v | (.a[] | ($v, .)) += 1",
        "{\"a\":[2,3,4],\"n\":4}\n",
    ),
    ("5 as $v | del(.a[] | ($v, .))", "{\"a\":[],\"n\":4}\n"),
    ("5 as $v | [.a[] | ($v, .) | key]", "[0,1,2]\n"),
    (
        "5 as $v | (.a[] | (($v | parent), .)) = 9",
        "{\"a\":[9,9,9],\"n\":4}\n",
    ),
    (
        "5 as $v | (.a[] | (($v | parent), .)) |= 9",
        "{\"a\":[9,9,9],\"n\":4}\n",
    ),
    (
        "5 as $v | (.a[] | (($v | parent), .)) += 1",
        "{\"a\":[2,3,4],\"n\":4}\n",
    ),
    (
        "5 as $v | with(.a[] | (($v | parent), .); . = 9)",
        "{\"a\":[9,9,9],\"n\":4}\n",
    ),
    (
        "5 as $v | (.a[] | ($v, .) | parent) = 9",
        "{\"a\":9,\"n\":4}\n",
    ),
    (
        "5 as $v | (.a[] | ((($v, 1) | parent), .)) = 9",
        "{\"a\":[9,9,9],\"n\":4}\n",
    ),
    (
        "5 as $v | (.a[] | with_dtf(\"2006\"; ($v | parent), .)) = 9",
        "{\"a\":[9,9,9],\"n\":4}\n",
    ),
    (
        "5 as $v | (.a[] | (($v | style), .)) += 1",
        "{\"a\":[2,3,4],\"n\":4}\n",
    ),
    (
        "5 as $v | (.a[] | (($v | anchor), .)) = 9",
        "{\"a\":[9,9,9],\"n\":4}\n",
    ),
    (
        "5 as $v | del(.a[] | (($v | key), key))",
        "{\"a\":[],\"n\":4}\n",
    ),
    (
        "5 as $v | del(.a[] | ($v, .) | key)",
        "{\"a\":[],\"n\":4}\n",
    ),
    (
        "5 as $v | sort_keys(.a[] | (($v | parent), .))",
        "{\"a\":[1,2,3],\"n\":4}\n",
    ),
    (
        "5 as $v | sort_keys(.a[] | ($v, .) | key)",
        "{\"a\":[1,2,3],\"n\":4}\n",
    ),
    (
        "5 as $v | explode(.a[] | (($v | parent), .))",
        "{\"a\":[1,2,3],\"n\":4}\n",
    ),
];

fn assert_rows(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_scalar_variable_branch_is_read_once_8023() -> Result<()> {
    assert_rows(ONCE)
}

#[test]
fn a_variable_that_is_no_union_stage_is_unchanged_8023() -> Result<()> {
    assert_rows(KEPT)
}

/// The value is printed as it was written, as the literal is.
#[test]
fn the_variable_keeps_its_spelling_8023() -> Result<()> {
    let filter = "1.50 as $v | .y = [.a[] | ($v, \"x\")]";
    let (out, code) = run_yq_stdin(filter, DOC, &[])?;
    let expected = "a: [1, 2, 3]\nn: 4\ny:\n  - 1.50\n  - x\n  - x\n  - x\n";
    assert_eq!((out.as_str(), code), (expected, 0));
    Ok(())
}
