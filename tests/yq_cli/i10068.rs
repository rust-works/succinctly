//! #10068: yq finds every target of a `=` before it writes any, so a write to a node under one it
//! has already replaced is lost, however the targets nest: `(.. | select(tag == "!!seq")) = []` over
//! `l: [{args: [a]}]` is `l: []`. Every expected value was captured from yq v4.53.3, but for the
//! recorded gaps.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o", "json", "-I0"];
const ARGS: &str = "l:\n  - args: [a]\n  - args: [b]\n";
const FLAT: &str = "l: [1, 2]\nm: {k: 3}\n";
const DEEP: &str = "a: {b: {c: 1}, l: [[1], [2]]}\nz: 0\nw: {k: 1}\n";

fn check(input: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!((out.as_str(), code), (*expected, 0), "{filter} {args:?}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn a_descent_does_not_write_into_what_it_replaced_10068() -> Result<()> {
    check(ARGS, JSON, &[
        (r#"(.. | select(tag == "!!seq")) = []"#, "{\"l\":[]}\n"),
        (r#"(.. | select(tag == "!!seq")) = {"k": 1}"#, "{\"l\":{\"k\":1}}\n"),
        (r#"(.. | select(tag == "!!seq")) = [[1]]"#, "{\"l\":[[1]]}\n"),
        (r#"(.. | select(tag == "!!seq")) = null"#, "{\"l\":null}\n"),
        (r#"(.. | select(tag == "!!map")) = {}"#, "{}\n"),
        (r#"(.. | select(tag == "!!map")) = [1]"#, "[1]\n"),
    ])?;
    check(FLAT, JSON, &[
        (".. = {}", "{}\n"),
        (".. = [1]", "[1]\n"),
        (".. = null", "null\n"),
        ("... = {\"k\": 1}", "{\"k\":1}\n"),
        (".. = {\"l\": {\"l\": 2}}", "{\"l\":{\"l\":2}}\n"),
        ("(.l | ..) = []", "{\"l\":[],\"m\":{\"k\":3}}\n"),
        ("(.l, (.l[] | select(. != 1))) = [1, 2]", "{\"l\":[1,2],\"m\":{\"k\":3}}\n"),
        // The right side reads what no target holds, or what each write changes.
        ("(.l | ..) = .m", "{\"l\":{\"k\":3},\"m\":{\"k\":3}}\n"),
        ("(.l | ..) = (.m | keys)", "{\"l\":[\"k\"],\"m\":{\"k\":3}}\n"),
        ("(.. | select(tag == \"!!int\")) = [1]", "{\"l\":[[1],[1]],\"m\":{\"k\":[1]}}\n"),
    ])?;
    check(DEEP, JSON, &[
        ("(.a | .. | select(tag == \"!!seq\") | .[0]) = [3]", "{\"a\":{\"b\":{\"c\":1},\"l\":[[3],[[3]]]},\"z\":0,\"w\":{\"k\":1}}\n"),
        ("(.a.l[] | ..) = {\"k\": 1}", "{\"a\":{\"b\":{\"c\":1},\"l\":[{\"k\":1},{\"k\":1}]},\"z\":0,\"w\":{\"k\":1}}\n"),
        ("(.a | ..) = [.w, .z]", "{\"a\":[{\"k\":1},0],\"z\":0,\"w\":{\"k\":1}}\n"),
        ("(.a.l | ..) = .a.b", "{\"a\":{\"b\":{\"c\":1},\"l\":{\"c\":1}},\"z\":0,\"w\":{\"k\":1}}\n"),
        ("with(.a; .. = {})", "{\"a\":{},\"z\":0,\"w\":{\"k\":1}}\n"),
        (".a |= (.. = {})", "{\"a\":{},\"z\":0,\"w\":{\"k\":1}}\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn named_targets_nest_to_any_depth_10068() -> Result<()> {
    check("a: {b: {c: 1}, l: [[1], [2]]}\n", JSON, &[
        ("(.a, .a.b, .a.b.c) = {\"b\": {\"c\": 9}}", "{\"a\":{\"b\":{\"c\":9}}}\n"),
        ("(.a.b, .a, .a.b.c) = {\"b\": {\"c\": 9}}", "{\"a\":{\"b\":{\"c\":9}}}\n"),
        ("(.a.b.c, .a.b, .a) = {\"b\": {\"c\": 9}}", "{\"a\":{\"b\":{\"c\":9}}}\n"),
        ("(.a.l, .a.l[]) = [3]", "{\"a\":{\"b\":{\"c\":1},\"l\":[3]}}\n"),
        ("(.a.l, .a.l[-1], .a.l[-1][0]) = [3]", "{\"a\":{\"b\":{\"c\":1},\"l\":[3]}}\n"),
        ("(.a.l[0], .a.l[\"0\"][0]) = [3]", "{\"a\":{\"b\":{\"c\":1},\"l\":[[3],[2]]}}\n"),
        ("(.a, .a[\"b*\"].c) = [3]", "{\"a\":[3]}\n"),
    ])
}

const COMMENTED: &str = "x: 1\nl:  # c0\n  - a  # c1\n  # h\n  - b: 2  # c2\nm:\n  k: 3  # c3\n";

/// The node written keeps its comment; what stood on its old members goes with them.
#[test]
#[rustfmt::skip]
fn comments_follow_the_node_a_select_picks_10068() -> Result<()> {
    check(COMMENTED, &[], &[
        (r#"(.l | .. | select(tag == "!!seq")) = [7, {"b": 8}]"#, "x: 1\nl: # c0\n  - 7\n  - b: 8\nm:\n  k: 3 # c3\n"),
    ])
}

/// Recorded gap, WRONG here and pinned so that a change is deliberate: under a target that ends in
/// `..` the new items take the comments of the old ones. yq prints
/// `x: 1\nl: # c0\n  - 7\n  - b: 8\nm:\n  k: 3 # c3\n`. It is older than #10068: the comments are matched
/// apart from the values, by targets that can be read off the program (`(.l | (., .)) = [7, 8]`,
/// with no nested target, does the same).
#[test]
#[rustfmt::skip]
fn a_bare_descent_leaves_old_comments_on_new_items_gap_10068() -> Result<()> {
    check(COMMENTED, &[], &[
        ("(.l | ..) = [7, {\"b\": 8}]", "x: 1\nl: # c0\n  - 7 # c1\n  # h\n  - b: 8 # c2\nm:\n  k: 3 # c3\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn each_document_has_its_own_targets_10068() -> Result<()> {
    let docs = "a: {b: 1}\n---\na: {b: 2, c: [3]}\n";
    let all = &["--eval-all", "-o", "json", "-I0"];
    for args in [JSON, all] {
        check(docs, args, &[
            ("(.a | ..) = {}", "{\"a\":{}}\n{\"a\":{}}\n"),
            (".. = {}", "{}\n{}\n"),
            ("(select(di == 0) | ..) = {\"a\": 1}", "{\"a\":1}\n{\"a\":{\"b\":2,\"c\":[3]}}\n"),
        ])?;
    }
    check(docs, all, &[("(select(di == 1), .a, .a.b) = {\"b\": 7}", "{\"a\":{\"b\":7}}\n{\"b\":7}\n")])
}

/// A target that touches an alias keeps the alias route, which answers as yq does.
#[test]
#[rustfmt::skip]
fn a_document_with_an_alias_keeps_its_route_10068() -> Result<()> {
    check("x: &a {p: {q: 1}}\ny: *a\n", JSON, &[
        ("(.x | ..) = {}", "{\"x\":{},\"y\":{}}\n"),
        ("(.y | ..) = {\"p\": 1}", "{\"x\":{\"p\":{\"q\":1}},\"y\":{\"p\":1}}\n"),
        ("(.. | select(tag == \"!!map\")) = {\"p\": [1]}", "{\"p\":[1]}\n"),
    ])
}

/// yq reads the right side again for a target it has lost, and what that raises is raised.
#[test]
fn a_right_side_the_first_write_breaks_still_raises_10068() -> Result<()> {
    for filter in [
        ".. = .l",
        ".. = [.l]",
        "(.. | select(tag == \"!!map\")) = .l",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, FLAT, JSON)?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert!(err.contains("Cannot index array"), "{filter}: {err}");
    }
    Ok(())
}

/// Recorded gaps, pinned at main's answer: yq writes `a: {c: 1}` and `l: [[3], [3]]`.
#[test]
#[rustfmt::skip]
fn what_is_still_written_in_turn_gap_10068() -> Result<()> {
    check("a: {b: {c: 1}}\n", JSON, &[
        ("(.a | ..) = .a.b", "{\"a\":{\"c\":1,\"b\":{\"c\":{\"c\":1}}}}\n"),
    ])?;
    check("l: [[1], [2]]\n", JSON, &[("(.l[], .l[0][0]) = [3]", "{\"l\":[[[3]],[3]]}\n")])
}

/// jq writes each path in turn over what the earlier ones wrote (captured from jq 1.7.1).
#[test]
fn jq_mode_is_unchanged_10068() -> Result<()> {
    let (out, code) = run_jq_stdin("(.a | ..) = {\"k\": 1}", "{\"a\":{\"b\":1}}", &["-c"])?;
    assert_eq!(
        (out.as_str(), code),
        ("{\"a\":{\"k\":1,\"b\":{\"k\":1}}}\n", 0)
    );
    Ok(())
}
