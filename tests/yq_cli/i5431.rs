//! #5431: when a pipe modifies or deletes an element inside an array and then rewrites that
//! array whole (prepend, append, `reverse`, `sort`, ...), each surviving or modified element
//! keeps its own metadata and deleted elements' metadata is dropped before the rewrite runs.
//! Every row was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const NEST: &str = "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - b0 # b0\n    - b1 # b1\n";
const ROOT: &str = "- a0 # a0\n- a1 # a1\n";
const TAG: &str = "arr:\n  - !!str 5 # s5\n  - 'q' # sq\n  - !custom x # cx\n";
const FLOW: &str = "arr: [\"a0\", 'a1'] # arr comment\n";
const EMPTY: &str = "arr: [\"a0\"] # c\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn array_rewrite_after_write_or_del_keeps_element_presentation_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (NEST, r#".arr[1][0] = "Z" | .arr[1] = ["n"] + .arr[1]"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - n\n    - Z # b0\n    - b1 # b1\n"),
        (NEST, r#"del(.arr[0][0]) | .arr[0] = ["n"] + .arr[0]"#, "arr:\n  - - n\n    - a1 # a1\n  - - b0 # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[1][0] = "Z" | .arr[1] |= reverse"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - b1 # b1\n    - Z # b0\n"),
        (NEST, r#".arr[1][1] = "Z" | .arr[1] |= reverse"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - Z # b1\n    - b0 # b0\n"),
        (NEST, r#".arr[1][0] |= "Z" | .arr[1] = ["n"] + .arr[1]"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - n\n    - Z # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[1][0] = "Z" | .arr[1] = .arr[1] + ["m"]"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - Z # b0\n    - b1 # b1\n    - m\n"),
        (NEST, r#"del(.arr[0][0]) | .arr[0] = .arr[0] + ["m"]"#, "arr:\n  - - a1 # a1\n    - m\n  - - b0 # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[1][0] |= (. + "!") | .arr[1] = ["n"] + .arr[1]"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - n\n    - b0! # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[1][0] = "Z" | .arr[1] |= ["n"] + ."#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - n\n    - Z # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[1][0] = "Z" | .arr[1] |= . + ["m"]"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - Z # b0\n    - b1 # b1\n    - m\n"),
        (NEST, r#".arr[1][0] = "Z" | .arr[1] |= (["n"] + . + ["m"])"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - n\n    - Z # b0\n    - b1 # b1\n    - m\n"),
        (NEST, r#".arr[1][0] = "Z" | .arr[1] |= sort"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - Z # b0\n    - b1 # b1\n"),
    ];
    assert_rows(rows)
}

#[test]
fn multi_stage_and_duplicate_array_rewrites_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (NEST, r#".arr[1][0] = "Z" | .arr[1] = ["n"] + .arr[1] | .arr[1] = .arr[1] + ["m"]"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - n\n    - Z # b0\n    - b1 # b1\n    - m\n"),
        (NEST, r#".arr[1][0] = "Z" | .arr[1] = ["n"] + .arr[1] | .arr[1][1] = "W""#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - n\n    - W # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[1][0] = "Z" | .arr[1] = ["n"] + .arr[1] | .arr[1] |= reverse"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - b1 # b1\n    - Z # b0\n    - n\n"),
        (NEST, r#".arr[1][0] = "Z" | .arr[1] = ["n"] + .arr[1] | del(.arr[1][2])"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - n\n    - Z # b0\n"),
        (NEST, r#"del(.arr[0][0]) | .arr[0][0] = "a0" | .arr[0] = ["n"] + .arr[0]"#, "arr:\n  - - n\n    - a0 # a1\n  - - b0 # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[1][0] = "Z" | del(.arr[1][1]) | .arr[1] = ["n"] + .arr[1]"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - n\n    - Z # b0\n"),
        (NEST, r#".arr[0][0] = "a1" | .arr[0] = ["n"] + .arr[0]"#, "arr:\n  - - n\n    - a1 # a0\n    - a1 # a1\n  - - b0 # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[0][0] = "a1" | .arr[0] |= reverse"#, "arr:\n  - - a1 # a1\n    - a1 # a0\n  - - b0 # b0\n    - b1 # b1\n"),
        (NEST, r#"del(.arr[0][0]) | .arr[0] = ["a0"] + .arr[0]"#, "arr:\n  - - a0\n    - a1 # a1\n  - - b0 # b0\n    - b1 # b1\n"),
        (NEST, r#"del(.arr[0][0]) | .arr[0] = .arr[0] + ["a0"]"#, "arr:\n  - - a1 # a1\n    - a0\n  - - b0 # b0\n    - b1 # b1\n"),
        (NEST, r#"del(.arr[0][0]) | .arr[0] = ["a1"] + .arr[0]"#, "arr:\n  - - a1\n    - a1 # a1\n  - - b0 # b0\n    - b1 # b1\n"),
    ];
    assert_rows(rows)
}

#[test]
fn root_tags_flow_and_emptied_array_rewrites_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (ROOT, r#".[0] = "Z" | . = ["n"] + ."#, "- n\n- Z # a0\n- a1 # a1\n"),
        (ROOT, r#"del(.[0]) | . = ["n"] + ."#, "- n\n- a1 # a1\n"),
        (ROOT, r#".[0] = "Z" | . |= reverse"#, "- a1 # a1\n- Z # a0\n"),
        (ROOT, r#"del(.[0]) | . = . + ["m"]"#, "- a1 # a1\n- m\n"),
        (TAG, r#".arr[0] = "9" | .arr = ["n"] + .arr"#, "arr:\n  - n\n  - !!str 9 # s5\n  - 'q' # sq\n  - !custom x # cx\n"),
        (TAG, r#"del(.arr[0]) | .arr = ["n"] + .arr"#, "arr:\n  - n\n  - 'q' # sq\n  - !custom x # cx\n"),
        (TAG, r#".arr[1] = "r" | .arr |= reverse"#, "arr:\n  - !custom x # cx\n  - 'r' # sq\n  - !!str 5 # s5\n"),
        (FLOW, r#"del(.arr[0]) | .arr = ["n"] + .arr"#, "arr: [n, 'a1'] # arr comment\n"),
        (FLOW, r#".arr[0] = "Z" | .arr = ["n"] + .arr"#, "arr: [n, \"Z\", 'a1'] # arr comment\n"),
        (FLOW, r#".arr[0] = "Z" | .arr |= reverse"#, "arr: ['a1', \"Z\"] # arr comment\n"),
        (EMPTY, r#"del(.arr[0]) | .arr = ["n"] + .arr"#, "arr:\n  - n\n"),
        (NEST, r#".arr[-1][0] = "Z" | .arr[-1] = ["n"] + .arr[-1]"#, "arr:\n  - - a0 # a0\n    - a1 # a1\n  - - n\n    - Z # b0\n    - b1 # b1\n"),
        (NEST, r#"del(.arr[0]) | .arr[0][0] = "Z" | .arr[-1] = ["n"] + .arr[-1]"#, "arr:\n  - - n\n    - Z # b0\n    - b1 # b1\n"),
        ("a:\n  x: 1 # cx\n", r#".a.x = 2 | .a = {"y": 3} + .a"#, "a:\n  y: 3\n  x: 2 # cx\n"),
        ("arr:\n  - a0\n  - a1\n", r#".arr[0] = "Z" | .arr |= ["n"] + ."#, "arr:\n  - n\n  - Z\n  - a1\n"),
        (NEST, r#".arr[0][0] = "Z" | .arr[0] = (["x"], ["y"]) + .arr[0]"#, "arr:\n  - - y\n    - Z # a0\n    - a1 # a1\n  - - b0 # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[0][0] = "Z" | .arr[0] = .arr[1] + .arr[0]"#, "arr:\n  - - b0 # b0\n    - b1 # b1\n    - Z # a0\n    - a1 # a1\n  - - b0 # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[0][0] = "Z" | .arr[0] = [.arr[1][0]] + .arr[0]"#, "arr:\n  - - b0 # b0\n    - Z # a0\n    - a1 # a1\n  - - b0 # b0\n    - b1 # b1\n"),
        (NEST, r#".arr[0][0] = "Z" | .arr[0] |= . + ."#, "arr:\n  - - Z # a0\n    - a1 # a1\n    - Z # a0\n    - a1 # a1\n  - - b0 # b0\n    - b1 # b1\n"),
        ("arr: [\"a0\"] # c\nother: [\"x\"] # o\n", r#"del(.arr[0]) | .arr = .other + .arr"#, "arr: [\"x\"] # o\nother: [\"x\"] # o\n"),
        ("arr:\n  - a0 # a0\nother: [\"x\"] # o\n", r#"del(.arr[0]) | .arr = .other + .arr"#, "arr: [\"x\"] # o\nother: [\"x\"] # o\n"),
        ("arr:\n  - a0 # a0\n  - a1 # a1\nx: ~ # x\n", r#".arr[0] = "Z" | .arr = [.x] + .arr"#, "arr:\n  - ~ # x\n  - Z # a0\n  - a1 # a1\nx: ~ # x\n"),
        ("arr:\n  - a0 # a0\n  - a1 # a1\n", r#".arr[0] = "Z" | .arr = (["a"] + ["b"]) + .arr"#, "arr:\n  - a\n  - b\n  - Z # a0\n  - a1 # a1\n"),
        ("arr:\n  - 1: a # c1\n    x: 2 # cx\n", r#".arr[0].x = 9 | .arr = ["n"] + .arr | del(.arr[1]["1"])"#, "arr:\n  - n\n  - 1: a # c1\n    x: 9 # cx\n"),
        ("arr:\n  - - 1: a # c1\n      x: 2 # cx\n2:\n  - 3: d\n", r#".arr[0][0].x = 9 | .arr[0] = ["n"] + .arr[0] | del(.arr[0][1]["1"])"#, "arr:\n  - - n\n    - 1: a # c1\n      x: 9 # cx\n2:\n  - 3: d\n"),
    ];
    assert_rows(rows)
}
