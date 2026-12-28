//! #5053: a dedented comment at the end of an input with no final line break is the foot of the
//! innermost block at or left of the last column.
//!
//! Every expected output was captured live from pinned `yq` v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(doc, expected of `.` and `-P .`, a write, expected of the write)`.
type Row = (&'static str, &'static str, &'static str, &'static str);

#[rustfmt::skip]
const NO_FINAL_BREAK: &[Row] = &[
    ("- uses: a\n# note", "- uses: a\n  # note\n", ".[0].zz = 9", "- uses: a\n  # note\n\n  zz: 9\n"),
    ("steps:\n  - uses: a\n  # - uses: b", "steps:\n  - uses: a\n    # - uses: b\n", ".zz = 9", "steps:\n  - uses: a\n    # - uses: b\nzz: 9\n"),
    ("steps:\n  - uses: a\n# n", "steps:\n  - uses: a\n# n\n", ".zz = 9", "steps:\n  - uses: a\n# n\n\nzz: 9\n"),
    ("s:\n  i: d\n# n", "s:\n  i: d\n  # n\n", ".zz = 9", "s:\n  i: d\n  # n\nzz: 9\n"),
    ("s:\r\n  i: d\r\n# n", "s:\n  i: d\n  # n\n", ".zz = 9", "s:\n  i: d\n  # n\nzz: 9\n"),
    ("s:\n  i: d\n# n\n  ", "s:\n  i: d\n  # n\n", ".zz = 9", "s:\n  i: d\n  # n\nzz: 9\n"),
    ("s:\n  i: d\n# n\n", "s:\n  i: d\n# n\n", ".zz = 9", "s:\n  i: d\n# n\n\nzz: 9\n"),
    ("s:\n  t:\n    u: 1\n# n", "s:\n  t:\n    u: 1\n  # n\n", ".zz = 9", "s:\n  t:\n    u: 1\n  # n\nzz: 9\n"),
    ("s:\n  t:\n    u: 1\n# note", "s:\n  t:\n    u: 1\n    # note\n", ".zz = 9", "s:\n  t:\n    u: 1\n    # note\nzz: 9\n"),
    ("s:\n  t:\n    u: 1\n# é", "s:\n  t:\n    u: 1\n  # é\n", ".zz = 9", "s:\n  t:\n    u: 1\n  # é\nzz: 9\n"),
    ("s:\n  t:\n    - u: 1\n  # n", "s:\n  t:\n    - u: 1\n  # n\n", ".zz = 9", "s:\n  t:\n    - u: 1\n  # n\nzz: 9\n"),
    ("- - 1\n# note", "- - 1\n# note\n", ".[0][0] = 9", "- - 9\n# note\n"),
    ("s:\n  i: d\n\n# note", "s:\n  i: d\n# note\n", ".zz = 9", "s:\n  i: d\nzz: 9\n# note\n"),
    ("s:\n  i: d\n  # a\n# note", "s:\n  i: d\n  # a\n# note\n", ".zz = 9", "s:\n  i: d\n  # a\n# note\n\nzz: 9\n"),
    ("q: 1\n---\ns:\n  i: d\n# n", "q: 1\n---\ns:\n  i: d\n  # n\n", ".zz = 9", "q: 1\nzz: 9\n---\ns:\n  i: d\n  # n\nzz: 9\n"),
];

/// `(doc, filter, expected of `-o=json -I=0`)`.
#[rustfmt::skip]
const GETTERS: &[(&str, &str, &str)] = &[
    ("s:\n  i: d\n# n", "[(.s | key | foot_comment), (.s.i | key | foot_comment)]", "[\"\",\"n\"]\n"),
    ("s:\n  i: d\n# n\n", "[(.s | key | foot_comment), (.s.i | key | foot_comment)]", "[\"n\",\"\"]\n"),
];

/// `(doc, filter, expected)`: the comment stays with its node on the routes that build a new value.
#[rustfmt::skip]
const DERIVED: &[(&str, &str, &str)] = &[
    ("x: 1\ns:\n  i: d\n# n", "with_entries(.)", "x: 1\ns:\n  i: d\n  # n\n"),
    ("x: 1\ns:\n  i: d\n# n", "to_entries | from_entries", "x: 1\ns:\n  i: d\n  # n\n"),
    ("x: 1\ns:\n  i: d\n# n", ".s", "i: d\n# n\n"),
    ("- b: 1\n- a: 1\n# note", "reverse", "- a: 1\n  # note\n- b: 1\n"),
    ("- b: 1\n- a: 1\n# note", "map(.)", "- b: 1\n- a: 1\n  # note\n"),
    ("- b: 1\n- a: 1\n# note", "del(.[0])", "- a: 1\n  # note\n"),
];

fn check(doc: &str, filter: &str, flags: &[&str], expected: &str) -> Result<()> {
    let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
    assert_eq!(
        (stdout.as_str(), code),
        (expected, 0),
        "{doc:?} {filter} {flags:?}"
    );
    Ok(())
}

fn check_rows(rows: &[Row]) -> Result<()> {
    for &(doc, expected, write, expected_write) in rows {
        check(doc, ".", &[], expected)?;
        check(doc, ".", &["-P"], expected)?;
        check(doc, write, &[], expected_write)?;
    }
    Ok(())
}

#[test]
fn a_comment_that_ends_the_input_without_a_line_break_5053() -> Result<()> {
    check_rows(NO_FINAL_BREAK)
}

#[test]
fn the_getters_agree_with_the_printed_place_5053() -> Result<()> {
    for &(doc, filter, expected) in GETTERS {
        check(doc, filter, &["-o=json", "-I=0"], expected)?;
    }
    Ok(())
}

#[test]
fn a_derived_value_keeps_the_comment_5053() -> Result<()> {
    for &(doc, filter, expected) in DERIVED {
        check(doc, filter, &[], expected)?;
    }
    Ok(())
}
