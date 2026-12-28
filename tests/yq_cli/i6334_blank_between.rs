//! #6334: a blank line between the comments inside a multi-line flow collection. go-yaml ends the foot of
//! what precedes there: the comments directly below an element, up to the blank line, are its foot, and
//! the rest head the next element or are the foot of the collection that closes. Every row was captured
//! from yq v4.53.3, except that `null` stands where yq writes an untagged empty value in a flow
//! collection as `''` (#8991, ADR-0018 rule 4(b)).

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
    ("z: 0\nv: {\n  a,\n  # c\n\n  b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n\n  b: 2}\nw: 1\n"),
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
    ("z: 0\nv: {\n  a: ,\n  # c\n\n  # d\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null}\n# c\n\n# d\n\nw: 1\n"),
];

/// `head_comment` of an element leaves out the comments that are the foot of the one before it, or
/// nobody's, and keeps those below the element's own anchor or tag.
#[rustfmt::skip]
const HEAD_GETTER: &[Row] = &[
    ("z: 0\nv: [\n  # c\n\n  # d\n  a\n]\nw: 1\n", ".v[0] | head_comment", &[], "d\n"),
    ("z: 0\nv: [\n  # c\n\n  a\n]\nw: 1\n", ".v[0] | head_comment", &[], "\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  b\n]\nw: 1\n", ".v[1] | head_comment", &[], "\n"),
    ("z: 0\nv: [\n  [1],\n  # c\n\n  # d\n  [2]\n]\nw: 1\n", ".v[1] | head_comment", &[], "d\n"),
    ("z: 0\nv: [\n  [1],\n  # c\n\n  # d\n  [2]\n]\nw: 1\n", ".v[1]", &[], "# d\n[2]\n"),
    ("z: 0\nv: [\n  a: 1,\n  # c\n\n  # d\n  b\n]\nw: 1\n", ".v[1] | head_comment", &[], "d\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n  b\n]\nw: 1\n", "[.v[1]]", &[], "# d\n- b\n"),
    ("z: 0\nv: [a, &x\n  # h\n  b\n]\nw: 1\n", ".v[1] | head_comment", &[], "h\n"),
    ("z: 0\nv: [\n  a,\n  # g\n  &x\n  # h\n  b\n]\nw: 1\n", ".v[1] | head_comment", &[], "g\nh\n"),
];

/// A blank line straight after a plain scalar, whose own scan reads it.
#[rustfmt::skip]
const AFTER_PLAIN: &[Row] = &[
    ("z: 0\nv: [\n  a\n\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n]\nw: 1\n"),
    ("z: 0\nv: [\n  a\n\n  # c\n\n  , b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n  b]\nw: 1\n"),
    ("z: 0\nv: {\n  a: 1\n\n  # c\n\n  # d\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n\n  # d\n}\nw: 1\n"),
    ("z: 0\nv: {\n  ? a\n\n  # c\n\n  # d\n  : 1\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n\n  # d\n}\nw: 1\n"),
    ("z: 0\nv: [\n  ? a\n\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "z: 0\nv: [{a: null,\n    # c\n\n    # d\n}]\nw: 1\n"),
    ("z: 0\nv: [\n  'a'\n\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "z: 0\nv: ['a',\n  # c\n\n  # d\n]\nw: 1\n"),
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
    ("z: 0\nv: [\n  a\n  # c\n  ,\n\n  # d\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n  # d\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # c\n  ,\n\n  # d\n  b\n]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [a,\n  # c\n  # d\n  b]\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  a\n  # c\n  ,\n\n  # d\n  b\n]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - a\n  # c\n  # d\n  - b\nw: 1\n"),
    ("z: 0\nv: {\n  a: 1\n  # c\n  ,\n\n  # d\n  b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n  # d\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {\n  a: 1\n  # c\n  ,\n\n  # d\n  b: 2\n}\nw: 1\n", ".zz = 1", &[], "z: 0\nv: {a: 1,\n  # c\n  # d\n  b: 2}\nw: 1\nzz: 1\n"),
    ("z: 0\nv: {\n  a: 1\n  # c\n  ,\n\n  # d\n  b: 2\n}\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  a: 1\n  # c\n  # d\n  b: 2\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # c\n  ,\n\n  # d\n  b\n]\nw: 1\n", ".v[1] | head_comment", &[], "c\nd\n"),
    ("z: 0\nv: [\n  a\n\n  # c\n\n  ,\n  # d\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a\n\n  # c\n\n  ,\n  # d\n  b\n]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n  b]\nw: 1\nzz: 1\n"),
    ("z: 0\nv: {\n  a: 1\n\n  # c\n\n  ,\n  # d\n  b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n\n  # d\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {\n  a: 1\n\n  # c\n\n  ,\n  # d\n  b: 2\n}\nw: 1\n", ".zz = 1", &[], "z: 0\nv: {a: 1,\n  # c\n\n  # d\n  b: 2}\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  a\n  # c\n\n  ,\n\n  # d\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # c\n  ,\n\n  # d\n\n  # e\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n  # d\n\n  # e\n  b]\nw: 1\n"),
];

/// A comment on the line of a comma below an element's foot joins that element's line comment.
#[rustfmt::skip]
const COMMA_LINE: &[Row] = &[
    ("z: 0\nv: [\n  a # l\n  # c\n\n  , # m\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a, # l\n  # m\n  # c\n\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a # l\n  # c\n\n  , # m\n  b\n]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [a, # l\n  # m\n  # c\n\n  b]\nw: 1\nzz: 1\n"),
    ("z: 0\nv: {\n  a: 1 # l\n  # c\n\n  , # m\n  b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1, # l\n  # m\n  # c\n\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {\n  a: 1 # l\n  # c\n\n  , # m\n  b: 2\n}\nw: 1\n", ".zz = 1", &[], "z: 0\nv: {a: 1, # l\n  # m\n  # c\n\n  b: 2}\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  a # l\n  # c\n\n  , # m\n]\nw: 1\n", ".", &[], "z: 0\nv: [a, # l\n  # m\n  # c\n]\nw: 1\n"),
    ("z: 0\nv: {\n  a: 1 # l\n  # c\n\n  , # m\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1, # l\n  # m\n  # c\n}\nw: 1\n"),
    ("z: 0\nv: [\n  a # l\n  # c\n\n  , # m\n\n  # n\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a, # l\n  # m\n  # c\n\n  # n\n  b]\nw: 1\n"),
    ("z: 0\nv: [\n  a: 1 # l\n  # c\n\n  , # m\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [{a: 1, # l\n    # m\n    # c\n}, b]\nw: 1\n"),
    ("z: 0\nv: [\n  [1] # l\n  # c\n\n  , # m\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n  # c\n, b]\nw: 1\n"),
    ("z: 0\nv: {\n  a # l\n  # c\n\n  , # m\n  b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null, # l\n  # m\n  # c\n\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: [\n  a # l\n  # c\n\n  # d\n  , # m\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a, # l\n  # c\n\n  # d\n  b, # m\n]\nw: 1\n"),
    ("z: 0\nv: [\n  a # l\n\n  # c\n\n  , # m\n  b\n]\nw: 1\n", ".", &[], "z: 0\nv: [a, # l\n  # c\n  b, # m\n]\nw: 1\n"),
];

/// A key with no value, and an explicit key, take the comments directly below them the same way.
#[rustfmt::skip]
const KEYS: &[Row] = &[
    ("z: 0\nv: {\n  a\n  # c\n\n  # d\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n}\n# d\n\nw: 1\n"),
    ("z: 0\nv: {\n  a\n  # c\n\n  # d\n}\nw: 1\n", ".zz = 1", &[], "z: 0\nv: {a: null,\n  # c\n}\n# d\n\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  ? a\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "z: 0\nv: [{a: null,\n    # c\n}]\n# d\n\nw: 1\n"),
    ("z: 0\nv: [\n  ? a\n  # c\n\n  # d\n]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [{a: null,\n    # c\n}]\n# d\n\nw: 1\nzz: 1\n"),
    ("z: 0\nv: {\n  a\n  # c\n\n  , b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {\n  a # l\n  # c\n\n  # d\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null, # l\n  # c\n}\n# d\n\nw: 1\n"),
    ("z: 0\nv: {\n  a\n\n  # c\n\n  # d\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n\n  # d\n}\nw: 1\n"),
    ("z: 0\nv: {\n  a\n  # c\n\n  # d\n  ,\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n}\nw: 1\n"),
    ("z: 0\nv: {\n  ? a\n  # c\n\n  # d\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n}\n# d\n\nw: 1\n"),
    ("z: 0\nv: {\n  ? a\n  # c\n\n  # d\n  , b\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n\n  # d\n  b: null}\nw: 1\n"),
    ("z: 0\nv: [\n  ? a\n  # c\n\n  # d\n  , b\n]\nw: 1\n", ".", &[], "z: 0\nv: [{a: null,\n    # c\n},\n  # d\n  b]\nw: 1\n"),
    ("z: 0\nv: {\n  ? a\n  # c\n\n  # d\n  : 1\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n\n  # d\n}\nw: 1\n"),
    ("z: 0\nv: {\n  ? a\n  # c\n\n  : 1, b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {\n  ? a\n  # c\n\n  # d\n  : [1], b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: [\n    # d\n    1],\n  # c\n\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {\n  ? a\n  # c\n\n  # d\n  : , b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n\n  # d\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: [\n  ? a\n  # c\n\n  # d\n  : 1, b\n]\nw: 1\n", ".", &[], "z: 0\nv: [{a: 1,\n    # c\n\n    # d\n}, b]\nw: 1\n"),
    ("z: 0\nv: {\n  ? a\n  # c\n  :\n\n  # d\n  1, b: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n  # d\n  b: 2}\nw: 1\n"),
];

/// A CRLF after an own-line comment reads as a blank line of its own (#5053).
#[rustfmt::skip]
const CRLF: &[Row] = &[
    ("z: 0\r\nv: [\r\n  a, # l\r\n  # c\r\n  b\r\n]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a, # l\n  # c\n\n  b]\nw: 1\n"),
    ("z: 0\r\nv: [\r\n  a,\r\n  # c\r\n  # d\r\n]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a,\n  # c\n]\n# d\n\nw: 1\n"),
    ("z: 0\r\nv: [\r\n  a,\r\n\r\n  # c\r\n  # d\r\n  b\r\n]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a,\n  # c\n\n  # d\n  b]\nw: 1\n"),
    ("z: 0\r\nv: [\r\n  # c\r\n  a\r\n]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a]\nw: 1\n"),
    ("z: 0\r\nv: {\r\n  k0\r\n  # c1\r\n  # c2\r\n  # c3\r\n}\r\nw: 1\r\n", ".", &[], "z: 0\nv: {k0: null,\n  # c1\n}\n# c2\n\n# c3\n\nw: 1\n"),
    ("z: 0\r\nv: {\r\n  ? k0\r\n  # c1\r\n  # c2\r\n  : 1\r\n}\r\nw: 1\r\n", ".", &[], "z: 0\nv: {k0: 1,\n  # c1\n\n  # c2\n}\nw: 1\n"),
    ("z: 0\r\nv: [\r\n  a # l\r\n  # c\r\n  , # m\r\n  b\r\n]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a, # l\n  # m\n  # c\n\n  b]\nw: 1\n"),
    ("z: 0\r\nv: [\r\n  a\r\n  # c\r\n  ,\r\n  # d\r\n  b\r\n]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a,\n  # c\n  # d\n\n  b]\nw: 1\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    let mut wrong = String::new();
    for &(doc, filter, flags, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        if (stdout.as_str(), code) != (expected, 0) {
            wrong += &format!(
                "\n{flags:?} {filter} on {doc:?}\n  got {stdout:?} ({code})\n want {expected:?}"
            );
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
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
fn test_flow_element_head_comment_leaves_out_the_foot_above_it_6334() -> Result<()> {
    check(HEAD_GETTER)
}

#[test]
fn test_flow_blank_line_after_a_plain_scalar_is_not_lost_6334() -> Result<()> {
    check(AFTER_PLAIN)
}

#[test]
fn test_flow_comment_on_a_comma_line_below_a_foot_is_a_line_comment_6334() -> Result<()> {
    check(COMMA_LINE)
}

#[test]
fn test_flow_key_without_a_value_or_explicit_takes_its_foot_6334() -> Result<()> {
    check(KEYS)
}

#[test]
fn test_flow_crlf_after_a_comment_is_a_blank_line_6334() -> Result<()> {
    check(CRLF)
}
