//! #9970: a comment on the line of a flow collection's comma that starts a line of its own, after an
//! element that has a line comment already, is a further line of that line comment in yq v4.53.3, not
//! the head comment of the next element.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, flags, expected output from yq v4.53.3)`.
type Row = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static str,
);

#[rustfmt::skip]
const COMMA_LINE: &[Row] = &[
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n, b]\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - - 1\n  - b # l\n  # m\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".", &["-I4"], "z: 0\nv: [[1] # l\n    # m\n, b]\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [[1] # l\n  # m\n, b]\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v", &[], "[[1] # l\n  # m\n, b]\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v[1] = 9", &[], "z: 0\nv: [[1] # l\n  # m\n, 9]\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", "del(.v[1])", &[], "z: 0\nv: [[1] # l\n  # m\n]\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v |= reverse", &[], "z: 0\nv: [b, [1] # l\n  # m\n]\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v[0] | line_comment", &[], "l\nm\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v[1] | head_comment", &[], "\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".", &["-o=json", "-I=0"], "{\"z\":0,\"v\":[[1],\"b\"],\"w\":1}\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".", &[], "z: 0\nv: {a: [1] # l\n  # m\n, b: 2}\nw: 1\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  a:\n    - 1\n  b: 2 # l\n  # m\nw: 1\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".", &["-I4"], "z: 0\nv: {a: [1] # l\n    # m\n, b: 2}\nw: 1\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".zz = 1", &[], "z: 0\nv: {a: [1] # l\n  # m\n, b: 2}\nw: 1\nzz: 1\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".v.a | line_comment", &[], "l\nm\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".v.b | key | head_comment", &[], "\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".", &[], "z: 0\nv: [a, # l\n  # m\n  b]\nw: 1\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - a # l\n  # m\n  - b\nw: 1\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".v[0] | line_comment", &[], "l\nm\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".v[1] | head_comment", &[], "\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", "del(.v[1])", &[], "z: 0\nv: [a, # l\n  # m\n]\nw: 1\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".v |= reverse", &[], "z: 0\nv: [b, a, # l\n  # m\n]\nw: 1\n"),
    ("z: 0\nv: {a: 1 # l\n  , # m\n  b: 2}\n", ".v.a | line_comment", &[], "l\nm\n"),
    ("z: 0\nv: {a: 1 # l\n  , # m\n  b: 2}\n", ".v.b | key | head_comment", &[], "\n"),
    ("z: 0\nv: {a: 1 # l\n  , # m\n  b: 2}\n", ".v.a = 9", &[], "z: 0\nv: {a: 9, # l\n  # m\n  b: 2}\n"),
    ("z: 0\nv: [{k: 1} # l\n  , # m\n  b]\n", ".", &[], "z: 0\nv: [{k: 1} # l\n  # m\n, b]\n"),
    ("z: 0\nv: [[1] # l\n\n  , # m\n  b]\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n, b]\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  # h\n  [2]]\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n,\n  # h\n  [2]]\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  ]\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n]\n"),
    ("z: 0\nv: [[1 # x\n  ] # l\n  , # m\n  b]\n", ".", &[], "z: 0\nv: [[1, # x\n  ] # l\n  # m\n, b]\n"),
    ("z: 0\nv: [[[1] # l\n  , # m\n  2], 3]\n", ".", &[], "z: 0\nv: [[[1] # l\n    # m\n, 2], 3]\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  [2] # n\n  , # o\n  c]\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n, [2] # n\n  # o\n, c]\n"),
    ("z: 0\nv: [[1] # l\n  ,\n  # m\n  b]\n", ".", &[], "z: 0\nv: [[1] # l\n,\n  # m\n  b]\n"),
    ("z: 0\nv: [[1]\n  , # m\n  b]\n", ".", &[], "z: 0\nv: [[1] # m\n, b]\n"),
    ("z: 0\r\nv: [[1] # l\r\n  , # m\r\n  b]\r\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n, b]\n"),
    ("v: [[1] # l\n, # m\nb]\n", ".", &[], "v: [[1] # l\n  # m\n, b]\n"),
    ("z: 0\nv: [a # l\n  , # m\n  # h\n  b]\n", ".v[0] | line_comment", &[], "l\nm\n"),
    ("z: 0\nv: [a # l\n  , # m\n  # h\n  b]\n", ".v[1] | head_comment", &[], "h\n"),
];

#[test]
fn test_comment_on_a_flow_comma_line_joins_the_line_comment_9970() -> Result<()> {
    for (doc, filter, flags, expected) in COMMA_LINE {
        let (output, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(code, 0, "{flags:?} {filter} on {doc:?}");
        assert_eq!(output, *expected, "{flags:?} {filter} on {doc:?}");
    }
    Ok(())
}
