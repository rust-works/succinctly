//! #10240: a write or `del()` through an array subtraction was dropped. yq's `-` answers a list of
//! the left side's own nodes, so the write lands on them. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const NUMBERS: &str = "a: [1, 2, 3]\n";
const MAPS: &str = "a: [{x: 1}, {x: 2}, {x: 1}]\n";
const NESTED: &str = "a: [[1, 2], [3], [4]]\n";

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter} on {doc}"
        );
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn a_write_through_a_subtraction_reaches_the_kept_items_10240() -> Result<()> {
    check(&[
        (NUMBERS, "(.a - [2])[0] = 9", "a: [9, 2, 3]\n"),
        (NUMBERS, "(.a - [2])[1] = 9", "a: [1, 2, 9]\n"),
        (NUMBERS, "(.a - [2])[-1] = 9", "a: [1, 2, 9]\n"),
        (NUMBERS, "(.a - [2])[] = 9", "a: [9, 2, 9]\n"),
        (NUMBERS, "(.a - [2])[] += 1", "a: [2, 2, 4]\n"),
        (NUMBERS, "(.a - [2] | .[]) |= . * 2", "a: [2, 2, 6]\n"),
        (NUMBERS, "(.a - [2])[] = .a[1]", "a: [2, 2, 2]\n"),
        (NUMBERS, "(.a - [])[1] = 9", "a: [1, 9, 3]\n"),
        (NUMBERS, "(.a - [.c])[0] = 9", "a: [9, 2, 3]\n"),
        (NUMBERS, "(.a - [2])[] style = \"double\"", "a: [\"1\", 2, \"3\"]\n"),
        (NUMBERS, "(.a - [2])[0] = 9 | .a[1] = 7", "a: [9, 7, 3]\n"),
        (NUMBERS, "((.a - [2])[0], (.a - [3])[1]) = 9", "a: [9, 9, 3]\n"),
        ("[1, 2, 3]\n", "(. - [2])[0] = 9", "[9, 2, 3]\n"),
        ("b: {a: [1, 2, 3], x: [2]}\n", "(.b | .a - .x | .[]) = 9", "b: {a: [9, 2, 9], x: [2]}\n"),
        ("a: [1, 2, 3]\n---\na: [2, 5]\n---\nb: 1\n", "(.a - [2])[0] = 9", "a: [9, 2, 3]\n---\na: [2, 9]\n---\nb: 1\n"),
        ("a:\n  - 1 # one\n  - 2 # two\n  - 3 # three\n", "(.a - [2])[1] = 9", "a:\n  - 1 # one\n  - 2 # two\n  - 9 # three\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn a_del_through_a_subtraction_removes_the_kept_items_10240() -> Result<()> {
    check(&[
        ("a: [a, b, c]\nx: [b]\n", "del((.a - .x)[])", "a: [b]\nx: [b]\n"),
        ("a: [a, b, c]\nx: b\n", "del((.a - [.x])[])", "a: [b]\nx: b\n"),
        ("a: [1, 2, 1, 3]\n", "del((.a - [2])[1])", "a: [1, 2, 3]\n"),
        ("a: [1, 2, 3, 4]\n", "del((.a - [2])[0], (.a - [2])[2])", "a: [2, 3]\n"),
        ("a: [1, 2, 3, 4]\n", "del((.a - [2])[2], (.a - [2])[0])", "a: [2, 3]\n"),
        ("a: [1, 2, 3, 4]\n", "del((.a - [2])[0], .a[1])", "a: [3, 4]\n"),
        (NESTED, "del((.a - [[3]])[][0])", "a: [[2], [3], []]\n"),
        ("a:\n  - 1 # one\n  # h2\n  - 2 # two\n  - 3 # three\n", "del((.a - [2])[])", "a:\n  # h2\n  - 2 # two\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn equal_items_maps_and_spellings_are_told_apart_as_yq_does_10240() -> Result<()> {
    check(&[
        ("a: [1, 2, 1, 3]\n", "(.a - [2])[1] = 9", "a: [1, 2, 9, 3]\n"),
        (MAPS, "(.a - [{\"x\": 2}])[1].x = 9", "a: [{x: 1}, {x: 2}, {x: 9}]\n"),
        (MAPS, "(.a - [{\"x\": 2}])[].y = 9", "a: [{x: 1, y: 9}, {x: 2}, {x: 1, y: 9}]\n"),
        (MAPS, "(.a - [{\"x\": 1}])[0] = 9", "a: [{x: 1}, 9, {x: 1}]\n"),
        (NESTED, "(.a - [[3]])[][0] = 9", "a: [[9, 2], [3], [9]]\n"),
        ("a: [0x10, 16, 3]\n", "(.a - [16])[0] = 9", "a: [9, 16, 3]\n"),
        ("a: [1.50, 1.5, 3]\n", "(.a - [1.5])[0] = 9", "a: [9, 1.5, 3]\n"),
        ("a: [\"2\", 2, 3]\n", "(.a - [2])[0] = 9", "a: [9, 2, 3]\n"),
        ("a: [~, null, 3]\n", "(.a - [null])[0] = 9", "a: [~, null, 9]\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn an_alias_elsewhere_does_not_stop_the_write_10240() -> Result<()> {
    check(&[
        ("a: [&v 1, 2, 3]\nb: *v\n", "(.a - [2])[] = 9", "a: [&v 9, 2, 9]\nb: *v\n"),
        ("a: &q {l: [1, 2, 3]}\nb: *q\n", "(.b.l - [2])[] = 9", "a: &q {l: [9, 2, 9]}\nb: *q\n"),
    ])
}

/// These write nothing in yq either: the list a subtraction answers is a new one.
#[test]
#[rustfmt::skip]
fn a_target_that_is_no_kept_item_stays_a_no_op_10240() -> Result<()> {
    check(&[
        (NUMBERS, "(.a - [2]) = 9", "a: [1, 2, 3]\n"),
        (NUMBERS, "(.a - [2])[5] = 9", "a: [1, 2, 3]\n"),
        (NUMBERS, "(.a - [1, 2, 3])[0] = 9", "a: [1, 2, 3]\n"),
        (NUMBERS, "(.a - [1, 2, 3])[] = 9", "a: [1, 2, 3]\n"),
        (NUMBERS, "(.a + [2])[0] = 9", "a: [1, 2, 3]\n"),
        (NUMBERS, "del((.a - [2])[7])", "a: [1, 2, 3]\n"),
        (NUMBERS, "(.a - [2])[0].x = 9", "a: [1, 2, 3]\n"),
    ])
}
