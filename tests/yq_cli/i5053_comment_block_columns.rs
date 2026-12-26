//! #5053: differing-column blank-split comment blocks, dedented first blocks, intermediate
//! closing mappings before sequence items, and three-block dedenting runs.
//!
//! Every expected output was verified live against pinned `yq` v4.53.3 across streaming (`.`),
//! DOM (`-P`), value writes (`.w = 9`), multi-document boundaries (`---`), LF/CRLF, and
//! `foot_comment` getters.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(doc, expected_stream_and_pretty, expected_after_w_assign)`.
#[rustfmt::skip]
const MAP_ROUTE_ROWS: &[(&str, &str, &str)] = &[
    // Three-block dedenting runs (LF & CRLF).
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n# t3\n", "a:\n  k:\n    - x\n    # t1\n# t2\n# t3\n", "a:\n  k:\n    - x\n    # t1\n# t2\n\nw: 9\n# t3\n"),
    ("a:\r\n  k:\r\n    - x\r\n    # t1\r\n\r\n    # t2\r\n\r\n# t3\r\n", "a:\n  k:\n    - x\n    # t1\n# t2\n# t3\n", "a:\n  k:\n    - x\n    # t1\n# t2\n\nw: 9\n# t3\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n# t3\nz: 1\n", "a:\n  k:\n    - x\n    # t1\n# t2\n\n# t3\nz: 1\n", "a:\n  k:\n    - x\n    # t1\n# t2\n\n# t3\nz: 1\nw: 9\n"),
    ("a:\r\n  k:\r\n    - x\r\n    # t1\r\n    # t2\r\n# t3\r\nz: 1\r\n", "a:\n  k:\n    - x\n    # t1\n# t2\n\n# t3\nz: 1\n", "a:\n  k:\n    - x\n    # t1\n# t2\n\n# t3\nz: 1\nw: 9\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n  # t2\n\n# t3\n", "a:\n  k:\n    - x\n    # t1\n  # t2\n# t3\n", "a:\n  k:\n    - x\n    # t1\n  # t2\nw: 9\n# t3\n"),
    // Differing-column blank-split blocks (`k:/- v/# c28//  # c1`, LF & CRLF).
    ("k:\n  - v\n# c28\n\n  # c1\n", "k:\n  - v\n# c28\n# c1\n", "k:\n  - v\n# c28\n\nw: 9\n# c1\n"),
    ("k:\r\n  - v\r\n# c28\r\n  # c1\r\n", "k:\n  - v\n# c28\n# c1\n", "k:\n  - v\n# c28\n\nw: 9\n# c1\n"),
    ("k:\n  a: 1\n# c28\n\n  # c1\n", "k:\n  a: 1\n  # c28\n# c1\n", "k:\n  a: 1\n  # c28\nw: 9\n# c1\n"),
    ("k:\r\n  a: 1\r\n# c28\r\n  # c1\r\n", "k:\n  a: 1\n  # c28\n# c1\n", "k:\n  a: 1\n  # c28\nw: 9\n# c1\n"),
    // First block left of `prev_indent` propagating `follows_foot_at`.
    ("a:\n  k:\n    b: 1\n  # t1\n\n  # t2\nz: 1\n", "a:\n  k:\n    b: 1\n  # t1\n# t2\n\nz: 1\n", "a:\n  k:\n    b: 1\n  # t1\n# t2\n\nz: 1\nw: 9\n"),
    ("a:\n  k:\n    - b: 1\n    # t1\n\n    # t2\nz: 1\n", "a:\n  k:\n    - b: 1\n  # t1\n# t2\n\nz: 1\n", "a:\n  k:\n    - b: 1\n  # t1\n# t2\n\nz: 1\nw: 9\n"),
    // Intermediate closing mapping before a sequence item.
    ("s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n  # c2\n\n- b: 2\n  u: 3\n", "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n    # c2\n  - b: 2\n    u: 3\n", "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n    # c2\n  - b: 2\n    u: 3\nw: 9\n"),
    // Deeper sibling continuing `prev_indent` keeps `# c1` on `b` (never reordered past `d: 2`).
    ("a:\n  k:\n    b: 1\n# c1\n\n  # c2\n    d: 2\n", "a:\n  k:\n    b: 1\n    # c1\n\n    # c2\n    d: 2\n", "a:\n  k:\n    b: 1\n    # c1\n\n    # c2\n    d: 2\nw: 9\n"),
    // Three-block dedent onto a `Sequence` frame (`Seq(2)` -> enclosing `a`).
    ("a:\n  - k: 1\n    # t1\n\n    # t2\n\n  # t3\n", "a:\n  - k: 1\n    # t1\n# t2\n# t3\n", "a:\n  - k: 1\n    # t1\n# t2\n\nw: 9\n# t3\n"),
    // Deferred foot with `column < next_column` before a sequence item.
    ("s:\n  - a: 1\n    w:\n      l: x\n      # c1\n\n# c2\n\n  - b: 2\n    u: 3\n", "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b: 2\n    # c2\n\n    u: 3\n", "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b: 2\n    # c2\n\n    u: 3\nw: 9\n"),
];

/// `(doc, filter, flags, expected)`.
#[rustfmt::skip]
const SINGLE_ROWS: &[(&str, &str, &[&str], &str)] = &[
    // Three-block runs: no blank, multi-doc, intermediate column, 4 blocks, deeper/odd 3rd block.
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n# t3\nz: 1\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n# t2\n\n# t3\nz: 1\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n# t3\n---\nz: 1\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n# t2\n# t3\n---\nz: 1\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n  # t3\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n  # t2\n# t3\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n  # t3\n  y: 1\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n  # t2\n\n  # t3\n  y: 1\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n  # t3\nz: 1\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n  # t2\n\n  # t3\nz: 1\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n  # t3\n---\nz: 1\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n  # t2\n\n  # t3\n---\nz: 1\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n  # t2\n\n# t3\nz: 1\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n  # t2\n# t3\nz: 1\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n  # t2\n\n# t3\n---\nz: 1\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n  # t2\n# t3\n---\nz: 1\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n  # t3\n\n# t4\nz: 1\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n  # t2\n\n  # t3\n# t4\nz: 1\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n # t2\n\n   # t3\nz: 1\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n# t2\n\n# t3\n\nz: 1\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n # t3\nz: 1\n", ".", &[], "a:\n  k:\n    - x\n    # t1\n# t2\n\n# t3\n\nz: 1\n"),
    ("- - x\n  # t1\n\n  # t2\n---\nz: 1\n", ".", &[], "- - x\n  # t1\n# t2\n---\nz: 1\n"),
    // Differing-column split blocks covering every arm of `resolve_split_block`.
    ("k:\n  - v\n# c28\n\n  # c1\nz: 1\n", ".", &[], "k:\n  - v\n# c28\n# c1\n\nz: 1\n"),
    ("k:\n  - v\n# c28\n\n  # c1\n\nz: 1\n", ".", &[], "k:\n  - v\n# c28\n# c1\n\nz: 1\n"),
    ("k:\n  - v\n# c28\n\n  # c1\n---\nz: 1\n", ".", &[], "k:\n  - v\n# c28\n# c1\n---\nz: 1\n"),
    ("k:\n  - v\n# c1\n\n  # c2\n\n# c3\nz: 1\n", ".", &[], "k:\n  - v\n# c1\n# c2\n\n# c3\nz: 1\n"),
    ("a:\n  k:\n    b: 1\n# c1\n\n  # c2\nz: 1\n", ".", &[], "a:\n  k:\n    b: 1\n  # c1\n  # c2\nz: 1\n"),
    ("a:\n  k:\n    b: 1\n# c1\n\n  # c2\n\n  y: 1\n", ".", &[], "a:\n  k:\n    b: 1\n  # c1\n\n  # c2\n  y: 1\n"),
    ("a:\n  k:\n    b: 1\n# c1\n\n    # c2\n\nz: 1\n", ".", &[], "a:\n  k:\n    b: 1\n    # c1\n    # c2\nz: 1\n"),
    ("a:\n  k:\n    b: 1\n# c1\n\n    # c2\n\n    d: 2\n", ".", &[], "a:\n  k:\n    b: 1\n    # c1\n\n    # c2\n    d: 2\n"),
    ("a:\n  k:\n    - v\n# c1\n\n    # c2\n\n  # c3\nz: 1\n", ".", &[], "a:\n  k:\n    - v\n  # c1\n  # c2\n\n  # c3\nz: 1\n"),
    ("a:\n  k:\n    b: 1\n   # c1\n\n  # c2\nz: 1\n", ".", &[], "a:\n  k:\n    b: 1\n  # c1\n  # c2\nz: 1\n"),
    ("a:\n  b: 1\n # c1\n\n # c2\n  d: 2\n", ".", &[], "a:\n  b: 1\n  # c1\n\n  # c2\n  d: 2\n"),
    // Dedented first block and `place_settled_foot_block` arms.
    ("a:\n  k:\n    b: 1\n  # t1\n\n  # t2\n\n# t3\nz: 1\n", ".", &[], "a:\n  k:\n    b: 1\n  # t1\n# t2\n\n# t3\nz: 1\n"),
    ("a:\n  k:\n    b: 1\n  # t1\n\n  # t2\n  y: 1\n", ".", &[], "a:\n  k:\n    b: 1\n  # t1\n\n  # t2\n  y: 1\n"),
    ("a:\n  k:\n    b: 1\n  # t1\n\n   # t2\n  y: 1\n", ".", &[], "a:\n  k:\n    b: 1\n  # t1\n  # t2\n\n  y: 1\n"),
    ("a:\n  k:\n    b: 1\n  # t1\n\n   # t2\n\n  y: 1\n", ".", &[], "a:\n  k:\n    b: 1\n  # t1\n  # t2\n\n  y: 1\n"),
    ("a:\n  k:\n    b: 1\n    # t1\n\n# t2\n  y: 1\n", ".", &[], "a:\n  k:\n    b: 1\n    # t1\n  # t2\n\n  y: 1\n"),
    ("a:\n  k:\n    b: 1\n    # t1\n\n# t2\n\n  y: 1\n", ".", &[], "a:\n  k:\n    b: 1\n    # t1\n  # t2\n\n  y: 1\n"),
    ("a:\n  k:\n    b: 1\n    # t1\n\n# t2\n\nz: 1\n", ".", &[], "a:\n  k:\n    b: 1\n    # t1\n# t2\nz: 1\n"),
    ("a:\n  k:\n    b: 1\n# t1\n\n # t2\nz: 1\n", ".", &[], "a:\n  k:\n    b: 1\n# t1\n# t2\n\nz: 1\n"),
    ("a:\n  b: 1\n  # A\n\n    # B\n  d: 3\n", ".", &[], "a:\n  b: 1\n  # A\n\n  # B\n  d: 3\n"),
    // Intermediate closing mapping before a sequence item (and odd/sequence controls).
    ("s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n  # c2\n- b: 2\n  u: 3\n", ".", &[], "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n    # c2\n  - b: 2\n    u: 3\n"),
    ("s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n  # c2\n\n- [1, 2]\n", ".", &[], "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n    # c2\n  - [1, 2]\n"),
    ("s:\n  - a: 1\n    w:\n      l: x\n      # c1\n\n    # c2\n\n  - b: 2\n    u: 3\n", ".", &[], "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n    # c2\n  - b: 2\n    u: 3\n"),
    ("s:\n  - a: 1\n    w:\n      l: x\n      # c1\n\n   # c2\n\n  - b: 2\n    u: 3\n", ".", &[], "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b: 2\n    # c2\n\n    u: 3\n"),
    ("a:\n  k:\n  - x:\n      b: 1\n      # c1\n\n    # c2\n\n  - y: 2\n", ".", &[], "a:\n  k:\n    - x:\n        b: 1\n        # c1\n      # c2\n    - y: 2\n"),
    ("a:\n  k:\n  - x:\n      b: 1\n      # c1\n\n  # c2\n\nz: 1\n", ".", &[], "a:\n  k:\n    - x:\n        b: 1\n        # c1\n  # c2\nz: 1\n"),
    ("s:\n  - - k: 1\n      # c1\n\n    # c2\n\n  - b: 2\n", ".", &[], "s:\n  - - k: 1\n      # c1\n  - b: 2\n    # c2\n"),
    ("- k:\n    - v\n# c28\n\n    # c1\n- w\n", ".", &[], "- k:\n    - v\n  # c28\n  # c1\n- w\n"),
    // Deeper siblings & outer-frame guard in `resolve_split_block`, plus `...` marker.
    ("a:\n  k:\n    b: 1\n  # c1\n\n# c2\n    d: 2\n", ".", &[], "a:\n  k:\n    b: 1\n    # c1\n\n    # c2\n    d: 2\n"),
    ("a:\n  k:\n    b: 1\n# c1\n\n# c2\n    d: 2\n", ".", &[], "a:\n  k:\n    b: 1\n    # c1\n\n    # c2\n    d: 2\n"),
    ("a:\n  k:\n    b: 1\n# c1\n\n  # c2\n\n    d: 2\n", ".", &[], "a:\n  k:\n    b: 1\n    # c1\n\n    # c2\n    d: 2\n"),
    ("a:\n  k:\n    b: 1\n# c1\n\n# c2\n  y: 1\n", ".", &[], "a:\n  k:\n    b: 1\n  # c1\n  # c2\n\n  y: 1\n"),
    ("a:\n  k:\n    b: 1\n# c1\n\n# c2\n\n  y: 1\n", ".", &[], "a:\n  k:\n    b: 1\n  # c1\n  # c2\n\n  y: 1\n"),
    ("k:\n  - v\n# c28\n\n  # c1\n...\n", ".", &[], "k:\n  - v\n# c28\n# c1\n"),
    // Three-block dedent onto a `Sequence` frame (`Seq(2)` / `Seq(4)`).
    ("a:\n  - k: 1\n    # t1\n\n    # t2\n\n  # t3\nz: 1\n", ".", &[], "a:\n  - k: 1\n    # t1\n# t2\n\n# t3\n\nz: 1\n"),
    ("a:\n  - k: 1\n    # t1\n\n    # t2\n\n  # t3\n---\nz: 1\n", ".", &[], "a:\n  - k: 1\n    # t1\n# t2\n\n# t3\n---\nz: 1\n"),
    ("a:\r\n  - k: 1\r\n    # t1\r\n    # t2\r\n  # t3\r\n", ".", &[], "a:\n  - k: 1\n    # t1\n# t2\n# t3\n"),
    ("a:\n  b:\n    - k: 1\n      # t1\n\n      # t2\n\n    # t3\nz: 1\n", ".", &[], "a:\n  b:\n    - k: 1\n      # t1\n  # t2\n\n  # t3\nz: 1\n"),
    // Deferred foot with `column < next_column` (col 0/1, adj/blank, flow item drop, col 2 control).
    ("s:\n  - a: 1\n    w:\n      l: x\n      # c1\n\n# c2\n  - b: 2\n    u: 3\n", ".", &[], "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b: 2\n    # c2\n\n    u: 3\n"),
    ("s:\n  - a: 1\n    w:\n      l: x\n      # c1\n\n # c2\n\n  - b: 2\n    u: 3\n", ".", &[], "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b: 2\n    # c2\n\n    u: 3\n"),
    ("s:\n  - a: 1\n    w:\n      l: x\n      # c1\n\n# c2\n\n  - [1, 2]\n", ".", &[], "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - [1, 2]\n"),
    ("s:\n  - a: 1\n    w:\n      l: x\n      # c1\n\n  # c2\n\n  - [1, 2]\n", ".", &[], "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  # c2\n  - [1, 2]\n"),
    ("a:\n  k:\n  - x:\n      b: 1\n      # c1\n\n# c2\n\n  - y: 2\n", ".", &[], "a:\n  k:\n    - x:\n        b: 1\n        # c1\n    - y: 2\n      # c2\n"),
    // Exact `foot_comment` getter assertions.
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n# t3\n", "[(.a.k[0] | foot_comment), ((.a | key) | foot_comment), (. | foot_comment)]", &["-o=json", "-I=0"], "[\"t1\",\"t2\\n\",\"t3\"]\n"),
    ("k:\n  - v\n# c28\n\n  # c1\n", "[((.k | key) | foot_comment), (.k[0] | foot_comment), (. | foot_comment)]", &["-o=json", "-I=0"], "[\"c28\",\"\",\"c1\"]\n"),
    ("k:\r\n  - v\r\n# c28\r\n  # c1\r\n", "[((.k | key) | foot_comment), (.k[0] | foot_comment), (. | foot_comment)]", &["-o=json", "-I=0"], "[\"c28\",\"\",\"c1\\n\"]\n"),
    ("a:\n  k:\n    - x\n    # t1\n\n    # t2\n\n  # t3\nz: 1\n", "[(.a.k[0] | foot_comment), ((.a.k | key) | foot_comment)]", &["-o=json", "-I=0"], "[\"t1\",\"t2\\n\\nt3\"]\n"),
    ("a:\n  k:\n    b: 1\n  # t1\n\n  # t2\nz: 1\n", "[((.a.k | key) | foot_comment), ((.a | key) | foot_comment)]", &["-o=json", "-I=0"], "[\"t1\",\"t2\"]\n"),
    ("a:\n  - k: 1\n    # t1\n\n    # t2\n\n  # t3\n", "[((.a[0].k | key) | foot_comment), ((.a | key) | foot_comment), (. | foot_comment)]", &["-o=json", "-I=0"], "[\"t1\",\"t2\\n\",\"t3\"]\n"),
    ("s:\n  - a: 1\n    w:\n      l: x\n      # c1\n\n# c2\n\n  - b: 2\n    u: 3\n", "[((.s[0].w.l | key) | foot_comment), ((.s[1].b | key) | foot_comment)]", &["-o=json", "-I=0"], "[\"c1\",\"c2\\n\"]\n"),
];

#[test]
fn comment_block_columns_across_routes_5053() -> Result<()> {
    for &(doc, expected, expected_write) in MAP_ROUTE_ROWS {
        for (filter, flags, want) in [
            (".", &[][..], expected),
            (".", &["-P"][..], expected),
            (".w = 9", &[][..], expected_write),
        ] {
            let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
            assert_eq!(
                (stdout.as_str(), code),
                (want, 0),
                "{doc:?} {filter} {flags:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn comment_block_columns_single_routes_and_getters_5053() -> Result<()> {
    for &(doc, filter, flags, expected) in SINGLE_ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{doc:?} {filter} {flags:?}"
        );
    }
    Ok(())
}
