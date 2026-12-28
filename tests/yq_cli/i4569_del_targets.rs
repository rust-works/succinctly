//! #4569: `del()` with several targets, a computed slice bound or a `select` ahead of the slice.
//! yq slices an unquoted timestamp or a `!!binary` to an empty sequence, so a field after the
//! slice fails the call. Every row is a live yq v4.53.3 capture over the document below; yq says
//! `cannot index array with 'x'` where this build keeps jq's wording (limitations.md).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: 2024-01-01\n\
b: !!binary aGVsbG8=\n\
q: \"2024-01-01\"\n\
l: [2024-01-01, x]\n\
i: 5\n";

/// The document as yq prints it when nothing is deleted.
const UNCHANGED: &str =
    r#"{"a":"2024-01-01","b":"aGVsbG8=","q":"2024-01-01","l":["2024-01-01","x"],"i":5}"#;

/// The same without `.q`.
const WITHOUT_Q: &str = r#"{"a":"2024-01-01","b":"aGVsbG8=","l":["2024-01-01","x"],"i":5}"#;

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

const FIELD_X: &str = r#"Cannot index array with string "x""#;
const FIELD_Y: &str = r#"Cannot index array with string "y""#;
const INDEX: &str = "index [-1] out of range, array size is 0";

/// One failing target fails the call, wherever it stands, and the first to fail is reported.
#[test]
fn test_del_of_several_targets_fails_through_a_timestamp_slice_4569() -> Result<()> {
    assert_fails(&[
        ("del(.a[0:2].x, .q)", FIELD_X),
        ("del(.q, .a[0:2].x)", FIELD_X),
        ("del(.a, .a[0:2].x)", FIELD_X),
        ("del(.zz, .b[0:2].x)", FIELD_X),
        ("del(.q[0:2].x, .a[0:2].x)", FIELD_X),
        ("del(.a[0:2][-1], .q)", INDEX),
        ("del((.a, .q)[0:2].x)", FIELD_X),
        ("del((.a[0:2], .q[0:2]).x)", FIELD_X),
        ("del(.a[0:2] | (.[0], .y))", FIELD_Y),
        ("del(.l.y, .a[0:2].x)", FIELD_Y),
        ("del(.i[0:2].y, .a[0:2].x)", FIELD_Y),
        ("del(.zz[0:2].x, .a[0:2].x)", FIELD_X),
        (r#"del(.a[0:2]."-1", .q)"#, INDEX),
        (r#"del(.a[0:2]."-1"?, .q)"#, INDEX),
        ("del((.a[0:2] | select(true) | .x), .b[0:2].x)", FIELD_X),
        ("del(.a[0:2] | select(length == 0) | .x, .q)", FIELD_X),
    ])
}

/// Bounds that are computed from constants slice as literal ones do.
#[test]
fn test_del_through_a_computed_slice_of_a_timestamp_fails_4569() -> Result<()> {
    assert_fails(&[
        ("del(.a[1+0:].x)", FIELD_X),
        ("del(.b[1+0:].x)", FIELD_X),
        ("del(.a[0:1+1].x)", FIELD_X),
        ("del(.a[1+0:][0:1].x)", FIELD_X),
        ("del(.a[0:2][1+0:].x)", FIELD_X),
        ("del(.a[1+0:][-1])", INDEX),
        ("del(.a[1+0:].x, .q)", FIELD_X),
    ])
}

/// A `select` ahead of the slice passes the node on, or drops it.
#[test]
fn test_del_through_a_select_and_a_timestamp_slice_fails_4569() -> Result<()> {
    assert_fails(&[
        ("del(select(.i == 5) | .a[0:2].x)", FIELD_X),
        (
            r#"del(.l[] | select(tag == "!!timestamp") | .[0:2].x)"#,
            FIELD_X,
        ),
        (
            r#"del(.. | select(tag == "!!timestamp") | .[0:2].x)"#,
            FIELD_X,
        ),
    ])?;
    assert_prints(&[
        ("del(select(.i == 6) | .a[0:2].x)", UNCHANGED),
        (r#"del(.l[] | select(. == "x") | .[0:2].x)"#, UNCHANGED),
    ])
}

/// A quoted date is a string to yq, and `?`, an index and `.[]` cannot fail on an empty sequence,
/// so the other targets are still deleted.
#[test]
fn test_del_of_targets_that_cannot_fail_still_deletes_4569() -> Result<()> {
    assert_prints(&[
        ("del(.q[0:2].x, .q)", WITHOUT_Q),
        ("del(.zz[0:2].x, .q)", WITHOUT_Q),
        ("del(.q, .a[0:2].x?)", WITHOUT_Q),
        ("del(.a[0:2][0], .q)", WITHOUT_Q),
        ("del(.a[0:2][].x, .q)", WITHOUT_Q),
        ("del((.q, .l[1])[0:2].x)", UNCHANGED),
        ("del(.q[1+0:].x)", UNCHANGED),
        ("del(.a[1+0:][0])", UNCHANGED),
        ("del(.a[1+0:].x?)", UNCHANGED),
        ("del(.a[0:2] | select(length == 1) | .x, .q)", WITHOUT_Q),
    ])
}

/// A name that spells an integer is an index into a sequence, which an empty one answers with
/// nothing.
#[test]
fn test_del_of_an_integer_name_through_a_timestamp_slice_4569() -> Result<()> {
    assert_prints(&[
        ("del(.a[0:2].0, .q)", WITHOUT_Q),
        (r#"del(.a[0:2]."0", .q)"#, WITHOUT_Q),
        ("del(.a[1+0:].0, .q)", WITHOUT_Q),
        (r#"del(.b[1+0:]."0", .q)"#, WITHOUT_Q),
        ("del((.a, .q)[0:2].0)", UNCHANGED),
        (r#"del(.l[] | select(. != "x") | .[0:2].0)"#, UNCHANGED),
    ])
}

/// A bound yq refuses is reported as itself, not as the step after the slice. yq names the text
/// it could not parse (`strconv.ParseInt: parsing "x"`) where this build keeps jq's wording.
#[test]
fn test_del_through_a_slice_with_a_bad_bound_keeps_its_error_4569() -> Result<()> {
    let bounds = "Array/string slice indices must be integers";
    assert_fails(&[
        (
            "del(.a[(1,2):].x, .q)",
            "expected to find 1 number, got 2 instead",
        ),
        (r#"del(.a[("x"):].x, .q)"#, bounds),
        ("del(.a[(null):].x, .q)", bounds),
    ])
}

/// The only member is the timestamp, so nothing but the slice can fail.
#[test]
fn test_del_of_a_selected_timestamp_in_a_lone_member_fails_4569() -> Result<()> {
    let filter = r#"del(.[] | select(tag == "!!timestamp") | .[0:2].x)"#;
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 2024-01-01\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    assert!(stderr.contains(FIELD_X), "{stderr}");
    Ok(())
}
