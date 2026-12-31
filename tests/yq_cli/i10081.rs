//! #10081: a node replaced by one of its own members (`.a = .a.x`) keeps the member's tag, quoting,
//! style and comments, as a copy of any other node does (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

/// Runs each filter on its document and expects yq's output.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc}");
    }
    Ok(())
}

#[test]
fn a_node_replaced_by_its_own_member_keeps_the_members_presentation() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        ("l:\n- [!Ref a, \"yes\"]\n- !Sub b\n", ".l = .l[0]", "l: [!Ref a, \"yes\"]\n"),
        ("l:\n- [!Ref a, \"yes\"]\n- !Sub b\n", ".l = .l[-1]", "l: !Sub b\n"),
        ("d: {r: !GetAtt X.Y, s: 1}\n", ".d = .d.r", "d: !GetAtt X.Y\n"),
        ("a:\n  x: 0x1F # xc\n  y: 2\n", ".a = .a.x", "a: 0x1F # xc\n"),
        ("a:\n  x: {p: 'q', r: !t 1} # xc\n", ".a = .a.x", "a: {p: 'q', r: !t 1} # xc\n"),
        ("a: {x: {p: \"q\"}}\nb: 1\n", ".a = .a.x.p", "a: \"q\"\nb: 1\n"),
        ("a: {x: {p: \"q\"}}\nb: 1\n", ".a = (.a | .x)", "a: {p: \"q\"}\nb: 1\n"),
        ("a:\n  - k: \"v\"\n    n: !t 1\n  - 2\n", ".a = .a[0]", "a:\n  k: \"v\"\n  n: !t 1\n"),
        ("l:\n- - \"a\"\n  - !t [b, \"c\"] # c\n- z\n", ".l[0] = .l[0][1]", "l:\n  - !t [b, \"c\"] # c\n  - z\n"),
        ("a:\n  x: !!null zzz\n", ".a = .a.x", "a: !!null zzz\n"),
        ("a:\n  x: !!str 5\n", ".a = .a.x", "a: !!str 5\n"),
        ("a:\n  x: \"q\"\n---\na:\n  x: !t [1]\n", ".a = .a.x", "a: \"q\"\n---\na: !t [1]\n"),
    ];
    check(rows)
}

#[test]
fn comments_and_the_targets_own_tag_follow_the_rules_of_any_other_copy() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        ("a: {x: \"q\"} # ac\n", ".a = .a.x", "a: \"q\" # ac\n"),
        ("a: !T\n  x: !U\n    p: \"q\"\n", ".a = .a.x", "a: !T\n  p: \"q\"\n"),
        ("a:\n  # h\n  x:\n    # hh\n    p: \"q\" # c\n    # ff\n  y: 1\nb: 2\n", ".a = .a.x", "a:\n  # hh\n  p: \"q\" # c\n  # ff\nb: 2\n"),
        ("l:\n# h0\n- \"a\" # c0\n# h1\n- !X b\n", ".l = .l[0]", "l: \"a\" # c0\n# h0\n"),
    ];
    check(rows)
}

#[test]
fn a_member_that_holds_the_key_it_is_read_by() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        ("a:\n  x: {x: \"q\"}\n", ".a = .a.x", "a: {x: \"q\"}\n"),
        ("a:\n  x:\n    x:\n      x: \"q\" # c\n", ".a = .a.x", "a:\n  x:\n    x: \"q\" # c\n"),
        ("a:\n  x: {p: \"q\"}\nb: 1\n", "(.b, .a) = .a.x", "a: {p: \"q\"}\nb: {p: \"q\"}\n"),
    ];
    check(rows)
}

#[test]
fn aliases_in_the_member_stay() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        ("b: &b {z: \"1\"}\na:\n  x:\n    p: *b\n    q: !t 2\n", ".a = .a.x", "b: &b {z: \"1\"}\na:\n  p: *b\n  q: !t 2\n"),
        ("b: &b {z: \"1\"}\na:\n  x: [*b, \"2\"]\n", ".a = .a.x", "b: &b {z: \"1\"}\na: [*b, \"2\"]\n"),
        ("b: &b {z: \"1\"}\na:\n  x: *b\n  y: \"2\"\n", ".a = .a.x", "b: &b {z: \"1\"}\na: *b\n"),
    ];
    check(rows)
}
