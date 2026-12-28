//! #6334: a blank line between the comments inside a multi-line flow collection. go-yaml ends the foot of
//! what precedes there: the comments directly below an element, up to the blank line, are its foot, and
//! the rest head the next element or are the foot of the collection that closes. Every row was captured
//! from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, flags, expected output)`.
type Row = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static str,
);

/// A block under an element with a blank line below it is that element's foot; what follows heads the
/// next element, and a block that a blank line sets off from the element is all head.
#[rustfmt::skip]
const BETWEEN: &[Row] = &[
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n  b]\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".v", &[], "[a,\n  # c\n\n  # d\n  b]\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".", &["-I4"], "z: 0\nv: [a,\n    # c\n\n    # d\n    b]\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - a\n  # c\n\n  # d\n  - b\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".v[1] | head_comment", &[], "d\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".", &["-o=json", "-I=0"], "{\"z\":0,\"v\":[\"a\",\"b\"],\"w\":1}\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a, # l\n  # c1\n  # c2\n\n\n  # d\n\n  # e\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a, # l\n  # c1\n  # c2\n\n  # d\n\n  # e\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n\n  # c\n\n  # d\n\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".v[1] | head_comment", &[], "c\n\nd\n"),
    ("z: 0\nv: [\n  a,\n  # c\n  \t\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  b]\nw: 1\n"),
    ("z: 0\nv: {\n  a: 1, # l\n  # c\n\n  b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1, # l\n  # c\n\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {\n  a: 1, # l\n  # c\n\n  b: 2\n}\nw: 1\n", ".zz = 1", &[], "z: 0\nv: {a: 1, # l\n  # c\n\n  b: 2}\nw: 1\nzz: 1\n"),
    ("z: 0\nv: {\n  a: 1, # l\n  # c\n\n  b: 2\n}\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  a: 1 # l\n  # c\n\n  b: 2\nw: 1\n"),
    ("z: 0\nv: {\n  a: [1],\n  # c\n\n  # d\n  b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: [1],\n  # c\n\n  # d\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {\n  a,\n  # c\n\n  b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: '',\n  # c\n\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: [\n  [1], # l\n  # c\n\n  # d\n  [2]\n]\nw: 1\n", ".", &[], "z: 0\nv: [[1] # l\n  # c\n,\n\n  # d\n  [2]]\nw: 1\n"),
    ("z: 0\nv: [\n  [1], # l\n  # c\n\n  # d\n  [2]\n]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [[1] # l\n  # c\n,\n\n  # d\n  [2]]\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  {k: 1}, # l\n  # c\n\n  {k: 2}\n]\nw: 1\n", ".", &[], "z: 0\nv: [{k: 1,} # l\n  # c\n, {k: 2}]\nw: 1\n"),
    ("z: 0\nv: [\n  [1],\n  # c\n\n  2\n]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - - 1\n  - 2\n  # c\nw: 1\n"),
    ("z: 0\nv: [\n  a: 1,\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [{a: 1,\n    # c\n},\n  # d\n  b]\nw: 1\n"),
    ("z: &z 0\nv: [\n  *z ,\n  # c\n\n  b\n]\nw: 1\n", ".", &[], "z: &z 0\nv: [*z,\n  # c\n\n  b]\nw: 1\n"),
    ("on:\n  push:\n    branches: [\n      main,\n      # old\n\n      # new\n      dev, # d\n    ]\n", ".", &[], "on:\n  push:\n    branches: [main,\n      # old\n\n      # new\n      dev, # d\n    ]\n"),
];

/// Before the closing bracket the block under the last element is its foot and the rest is the
/// collection's, which a mapping's key or the flow collection around it owns.
#[rustfmt::skip]
const CLOSING: &[Row] = &[
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n]\n# d\n\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [a,\n  # c\n]\n# d\n\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - a\n  # c\n# d\n\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n]\nw: 1\n", ".v | key | foot_comment", &[], "d\n"),
    ("z: 0\nv: {\n  a: 1,\n  # c\n\n  # d\n\n  # e\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n}\n# d\n\n# e\n\nw: 1\n"),
    ("z: 0\nv: {\n  a: 1,\n  # c\n\n  # d\n\n  # e\n}\nw: 1\n", ".zz = 1", &[], "z: 0\nv: {a: 1,\n  # c\n}\n# d\n\n# e\n\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  a,\n\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n]\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n\n  # c\n\n  # d\n]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n]\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  a,\n\n  # c\n\n  # d\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n\nd\n"),
    ("- 0\n- [\n    a,\n    # c\n\n    # d\n  ]\n- 2\n", ".", &[], "- 0\n- [a,\n  # c\n]\n# d\n\n- 2\n"),
    ("[\n  a,\n  # c\n\n  # d\n]\n", ".", &[], "[a,\n  # c\n]\n# d\n"),
    ("z: 0\nv: [\n  [\n    a,\n    # c\n\n    # d\n  ],\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [[a,\n    # c\n  ]\n  # d\n, b]\nw: 1\n"),
    ("z: 0\nv: {\n  k: [\n    a,\n    # c\n\n    # d\n  ],\n  m: 1\n}\nw: 1\n", ".", &[], "z: 0\nv: {k: [a,\n    # c\n  ],\n  # d\n\n  m: 1}\nw: 1\n"),
    ("z: 0\nv: {\n  a: ,\n  # c\n\n  # d\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: ''}\n# c\n\n# d\n\nw: 1\n"),
];

/// Nothing owns a block under the opening bracket with a blank line below it, and yq drops it; one
/// after a colon is not a foot, and neither is one in a collection that has only read the first line.
#[rustfmt::skip]
const OPENING: &[Row] = &[
    ("z: 0\nv: [\n  # c\n\n  # d\n  a\n]\nw: 1\n", ".", &[], "z: 0\nv: [\n  # d\n  a]\nw: 1\n"),
    ("z: 0\nv: { # o\n  # c\n\n  a: 1\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1}\nw: 1\n"),
    ("z: 0\nv: [\n\n  # c\n\n  # d\n  a\n]\nw: 1\n", ".", &[], "z: 0\nv: [\n  # c\n\n  # d\n  a]\nw: 1\n"),
    ("z: 0\nv: [\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "z: 0\nv: []\n# d\n\nw: 1\n"),
    ("z: 0\nv: [\n  # c\n]\nw: 1\n", ".", &[], "z: 0\nv: []\nw: 1\n"),
    ("z: 0\nv: {\n  a:\n  # c\n\n  # d\n  1, b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n\n  # d\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {\n  a:\n  # c\n\n  # d\n  [1], b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: [\n    # c\n\n    # d\n    1], b: 2}\nw: 1\n"),
    ("z: 0\nv: [\n  a:\n  # c\n\n  # d\n  1, b\n]\nw: 1\n", ".", &[], "z: 0\nv: [{a: 1,\n    # c\n\n    # d\n}, b]\nw: 1\n"),
    ("v: [\n  # c\n\n  # d\n  a\n]\n", ".", &[], "v: [\n  # c\n\n  # d\n  a]\n"),
    ("# h\n---\nv: [a,\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "# h\n---\nv: [a,\n  # c\n\n  # d\n]\nw: 1\n"),
    ("w: 1\n---\nv: [a,\n  # c\n\n  # d\n]\n", ".", &[], "w: 1\n---\nv: [a,\n  # c\n]\n# d\n"),
];

/// A comma on a line of its own, below or between the comments.
#[rustfmt::skip]
const COMMA: &[Row] = &[
    ("z: 0\nv: [\n  a\n  # c\n\n  , b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # c\n\n  , # m\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a, # m\n  # c\n\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # c\n\n  # d\n  ,\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n]\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # c\n\n  ,\n  # d\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n  # d\n]\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # f\n  ,\n  # g\n\n  # h\n]\nw: 1\n", ".", &[], "z: 0\nv: [a]\n# g\n# h\n\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # f\n  ,\n\n  # g\n\n  # h\n]\nw: 1\n", ".", &[], "z: 0\nv: [a]\n# g\n\n# h\n\nw: 1\n"),
];

/// A CRLF after an own-line comment reads as a blank line of its own (#5053).
#[rustfmt::skip]
const CRLF: &[Row] = &[
    ("z: 0\r\nv: [\r\n  a, # l\r\n  # c\r\n  b\r\n]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a, # l\n  # c\n\n  b]\nw: 1\n"),
    ("z: 0\r\nv: [\r\n  a,\r\n  # c\r\n  # d\r\n]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a,\n  # c\n]\n# d\n\nw: 1\n"),
    ("z: 0\r\nv: [\r\n  a,\r\n\r\n  # c\r\n  # d\r\n  b\r\n]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n  b]\nw: 1\n"),
    ("z: 0\r\nv: [\r\n  # c\r\n  a\r\n]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a]\nw: 1\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    for &(doc, filter, flags, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{flags:?} {filter} on {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn test_flow_block_below_an_element_and_a_blank_line_is_its_foot_6334() -> Result<()> {
    check(BETWEEN)
}

#[test]
fn test_flow_comments_left_before_the_bracket_are_the_collections_foot_6334() -> Result<()> {
    check(CLOSING)
}

#[test]
fn test_flow_block_below_an_opening_bracket_or_a_colon_is_no_foot_6334() -> Result<()> {
    check(OPENING)
}

#[test]
fn test_flow_blank_line_around_a_comma_line_6334() -> Result<()> {
    check(COMMA)
}

#[test]
fn test_flow_crlf_after_a_comment_is_a_blank_line_6334() -> Result<()> {
    check(CRLF)
}
