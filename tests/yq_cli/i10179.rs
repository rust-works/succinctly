//! #10179: a metadata write stays on its node when a later `del` renumbers the sequence around it.
//! Every output is captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

fn check(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}

/// A write keeps to the item it was made on.
#[test]
#[rustfmt::skip]
fn a_write_follows_its_item_past_a_del_10179() -> Result<()> {
    check(&[], &[
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] line_comment=\"k\" | del(.b[0])", "b:\n  - b # k\n  - c\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] tag=\"!x\" | del(.b[0])", "b:\n  - !x b\n  - c\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] style=\"double\" | del(.b[0])", "b:\n  - \"b\"\n  - c\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] anchor=\"q\" | del(.b[0])", "b:\n  - &q b\n  - c\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] head_comment=\"k\" | del(.b[0])", "b:\n  # k\n  - b\n  - c\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] foot_comment=\"k\" | del(.b[0])", "b:\n  - b\n  # k\n\n  - c\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[-1] line_comment=\"k\" | del(.b[0])", "b:\n  - b\n  - c\n  - d # k\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] line_comment=\"k\" | del(.b[2])", "b:\n  - a\n  - b # k\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] line_comment=\"k\" | del(.b[0]) | .b[1] line_comment=\"m\"", "b:\n  - b # k\n  - c # m\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] line_comment=\"k\" | del(.b[0]) | .b[0] line_comment=\"m\"", "b:\n  - b # m\n  - c\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] line_comment=\"k\" | del(.b[0]) | .b", "- b # k\n- c\n- d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b | .[1] line_comment=\"k\" | del(.[0])", "- b # k\n- c\n- d\n"),
        ("# top\nb:\n  # ha\n  - a # la\n  - b # lb\n  - c\nz: 1\n", ".b[1] line_comment=\"k\" | del(.b[0])", "# top\nb:\n  - b # k\n  - c\nz: 1\n"),
        ("# top\nb:\n  # ha\n  - a # la\n  - b # lb\n  - c\nz: 1\n", ".b[1] line_comment=\"\" | del(.b[0])", "# top\nb:\n  - b\n  - c\nz: 1\n"),
        ("b:\n  - [p, q]\n  - [s, t]\n  - x: 1\n    y: 2\n", ".b[2].y style=\"double\" | del(.b[0])", "b:\n  - [s, t]\n  - x: 1\n    y: \"2\"\n"),
        ("b:\n  - [p, q]\n  - [s, t]\n  - x: 1\n    y: 2\n", ".b[2] style=\"flow\" | del(.b[0], .b[1])", "b:\n  - {x: 1, y: 2}\n"),
        ("b:\n  - [p, q]\n  - [s, t]\n  - x: 1\n    y: 2\n", ".b[1][1] style=\"double\" | del(.b[0], .b[1][0])", "b:\n  - [\"t\"]\n  - x: 1\n    y: 2\n"),
        ("b:\n  - [p, q]\n  - [s, t]\n  - x: 1\n    y: 2\n", ".b[1][1] style=\"double\" | del(.b[0]) | del(.b[0][0])", "b:\n  - [\"t\"]\n  - x: 1\n    y: 2\n"),
        ("b:\n  - [p, q]\n  - [s, t]\n  - x: 1\n    y: 2\n", "(.b[2].y | key) line_comment=\"k\" | del(.b[0])", "b:\n  - [s, t]\n  - x: 1\n    y: 2 # k\n"),
        ("- 1\n- 2\n- 3\n", ".[2] tag=\"!!str\" | del(.[0])", "- 2\n- \"3\"\n"),
    ])?;
    check(&["-o=json", "-I=0"], &[
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] tag=\"!!str\" | del(.a[0])", "{\"a\":[\"2\",3],\"d\":7}\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] tag=\"!!str\" | del(.a[1])", "{\"a\":[1,3],\"d\":7}\n"),
    ])
}

/// An index counted from the end names an item of the document that stage of the pipe sees, and one
/// `del` may name several items.
#[test]
#[rustfmt::skip]
fn a_del_counted_from_the_end_or_of_several_items_10179() -> Result<()> {
    check(&[], &[
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[2] line_comment=\"k\" | del(.b[-4])", "b:\n  - b\n  - c # k\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[2] line_comment=\"k\" | del(.b[-1])", "b:\n  - a\n  - b\n  - c # k\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[2] line_comment=\"k\" | del(.b[0]) | del(.b[-3])", "b:\n  - c # k\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[2] line_comment=\"k\" | del(.b[-4]) | .b[0] style=\"double\" | del(.b[-3])", "b:\n  - c # k\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[3] line_comment=\"k\" | del(.b[0], .b[-2])", "b:\n  - b\n  - d # k\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[3] line_comment=\"k\" | del(.b[0, 2])", "b:\n  - b\n  - d # k\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[3] line_comment=\"k\" | del(.b[0], .b[0])", "b:\n  - c\n  - d # k\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[5] style=\"double\" | del(.a[-1])", "a: [1, 2, 3, null, null]\nd: 7\n"),
        ("b:\n  - [p, q]\n  - [s, t]\n  - x: 1\n    y: 2\n", ".b[1][1] style=\"double\" | del(.b[-2][0])", "b:\n  - [p, q]\n  - [\"t\"]\n  - x: 1\n    y: 2\n"),
    ])
}

/// Stages that leave the items in place do not stop it, before or after the `del`.
#[test]
#[rustfmt::skip]
fn a_write_follows_its_item_past_other_stages_10179() -> Result<()> {
    check(&[], &[
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] style=\"double\" | del(.a[0]) | .a[0] = 9", "a: [\"9\", 3]\nd: 7\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] tag=\"!!str\" | del(.a[0]) | .a[0] = 9", "a: [9, 3]\nd: 7\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] tag=\"!!str\" | .a[1] = 9 | del(.a[0])", "a: [9, 3]\nd: 7\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] style=\"double\" | del(.a[0]) | .a[0] |= . + 1", "a: [\"3\", 3]\nd: 7\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] style=\"double\" | .x = .d + 1 | del(.a[0])", "a: [\"2\", 3]\nd: 7\nx: 8\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] style=\"double\" | .a += [5] | del(.a[0])", "a: [\"2\", 3, 5]\nd: 7\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[2] style=\"double\" | del(.a[0]) | .a += [5]", "a: [2, \"3\", 5]\nd: 7\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[2] style=\"double\" | select(.d == 7) | sort_keys(.) | del(.a[0])", "a: [2, \"3\"]\nd: 7\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] tag=\"!x\" | del(.a[0]) | .a[0] tag=\"!y\"", "a: [!y 2, 3]\nd: 7\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] tag=\"!x\" | del(.a[0]) | .a[1] tag=\"!y\"", "a: [!x 2, !y 3]\nd: 7\n"),
    ])
}

/// A write goes with the item the `del` removes, and not to the one that takes its place.
#[test]
#[rustfmt::skip]
fn a_write_to_a_removed_item_is_gone_10179() -> Result<()> {
    check(&[], &[
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] line_comment=\"k\" | del(.b[1])", "b:\n  - a\n  - c\n  - d\n"),
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] line_comment=\"k\" | del(.b[1]) | .b[1] = \"n\"", "b:\n  - a\n  - n\n  - d\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[2] style=\"double\" | del(.a[2]) | .a += [5]", "a: [1, 2, 5]\nd: 7\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[1] style=\"double\" | del(.a[1]) | del(.a[0]) | .a[1] = 4", "a: [3, 4]\nd: 7\n"),
        ("b:\n  - [p, q]\n  - [s, t]\n  - x: 1\n    y: 2\n", ".b[1][1] style=\"double\" | del(.b[1]) | .b[1].x line_comment=\"k\"", "b:\n  - [p, q]\n  - x: 1 # k\n    y: 2\n"),
        ("- 1\n- 2\n- 3\n", ".[0] style=\"double\" | del(.[0])", "- 2\n- 3\n"),
    ])
}

/// Where a stage reorders or replaces the sequence, or writes another node over the item, the write
/// is placed as before, which is right here.
#[test]
#[rustfmt::skip]
fn a_write_that_is_not_followed_is_left_alone_10179() -> Result<()> {
    check(&[], &[
        ("b:\n  - a\n  - b\n  - c\n  - d\n", ".b[1] line_comment=\"k\" | .b |= reverse | del(.b[0])", "b:\n  - c\n  - b # k\n  - a\n"),
        ("a: [1, 2, 3]\n", ".a[1] style=\"double\" | del(.a[0]) | .a |= reverse", "a: [3, \"2\"]\n"),
        ("a: [1, 2, 3]\nd: 7\n", ".a[2] tag=\"!!str\" | del(.a[0]) | .a[1] = .d", "a: [2, 7]\nd: 7\n"),
        ("a: [1, 2, 3]\n", ".a[2] style=\"double\" | del(.a[0]) | del(.a) | .a[1] = 3", "a:\n  - null\n  - 3\n"),
        ("a: {\"0\": x, \"1\": y}\n", ".a[\"1\"] style=\"double\" | del(.a[0])", "a: {\"1\": \"y\"}\n"),
    ])
}
