//! #6334: a blank line between the last comment of a multi-line flow collection and its closing bracket.
//! go-yaml keeps it in the comment's text, except where the comment was directly below an element or a
//! comma, whose foot the blank line ends. It shows in `foot_comment`, and between that comment and one
//! below the bracket that joins the same foot. Every row was captured from yq v4.53.3, except that `null`
//! stands where yq writes an untagged empty value in a flow collection as `''` (#8991).

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, flags, expected output)`.
type Row = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static str,
);

/// The comment below the bracket stays a paragraph of its own.
#[rustfmt::skip]
const JOINED: &[Row] = &[
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n\n]\n# e\n\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n]\n# d\n\n# e\n\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n\n]\n# e\n\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [a,\n  # c\n]\n# d\n\n# e\n\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n\n]\n# e\n\nw: 1\n", ".v | key | foot_comment", &[], "d\n\ne\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n\n]\n# e\n\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - a\n  # c\n# d\n\n# e\n\nw: 1\n"),
    ("- 0\n- [\n  a,\n  # c\n\n  # d\n\n]\n# e\n\n- 1\n", ".", &[], "- 0\n- [a,\n  # c\n]\n# d\n\n# e\n\n- 1\n"),
    ("z: 0\n---\n[\n  a,\n  # c\n\n  # d\n\n]\n# e\n", ".", &[], "z: 0\n---\n[a,\n  # c\n]\n# d\n\n# e\n"),
    ("z: 0\nv: [\n  [\n  a,\n  # c\n\n  # d\n\n],\n  # e\n\n  2\n]\nw: 1\n", ".", &[], "z: 0\nv: [[a,\n    # c\n  ]\n  # d\n\n  # e\n, 2]\nw: 1\n"),
    ("z: 0\nv: [\n  [\n  a,\n  # c\n\n  # d\n\n],\n  # e\n\n  2\n]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [[a,\n    # c\n  ]\n  # d\n\n  # e\n, 2]\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  [\n  a,\n  # c\n\n  # d\n\n],\n  # e\n\n  2\n]\nw: 1\n", ".v[0] | foot_comment", &[], "d\n\ne\n"),
    ("z: 0\nv: [\n  [\n  a,\n  # c\n\n  # d\n\n],\n  # e\n\n  2\n]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - - a\n    # c\n  - 2\n  # d\n\n  # e\nw: 1\n"),
    ("z: 0\nv: [\n  [\n  a,\n  # c\n\n  # d\n\n],\n  # e\n\n  2\n]\nw: 1\n", ".", &["-I4"], "z: 0\nv: [[a,\n        # c\n    ]\n    # d\n\n    # e\n, 2]\nw: 1\n"),
    ("z: 0\nv: [\n  [\n  a,\n  # c\n\n  # d\n\n],\n  # e\n\n  2\n]\nw: 1\n", ".v[1] = 9", &[], "z: 0\nv: [[a,\n    # c\n  ]\n  # d\n\n  # e\n, 9]\nw: 1\n"),
    ("z: 0\nv: [\n  [\n  a,\n  # c\n\n  # d\n\n]\n  # e\n]\nw: 1\n", ".", &[], "z: 0\nv: [[a,\n    # c\n  ]\n  # d\n\n  # e\n]\nw: 1\n"),
    ("z: 0\nv: {\n  k: [\n  a,\n  # c\n\n  # d\n\n],\n  # e\n\n  m: 2\n}\nw: 1\n", ".", &[], "z: 0\nv: {k: [a,\n    # c\n  ],\n  # d\n\n  # e\n\n  m: 2}\nw: 1\n"),
    ("z: 0\nv: {\n  k: [\n  a,\n  # c\n\n  # d\n\n],\n  # e\n\n  m: 2\n}\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  k:\n    - a\n    # c\n  # d\n\n  # e\n\n  m: 2\nw: 1\n"),
    ("z: 0\nv: {a:\n  # g\n\n}\n# e\n\nw: 1\n", ".", &[], "z: 0\nv: {a: null}\n# g\n\n# e\n\nw: 1\n"),
    ("z: 0\nv: {a: ,\n  # g\n\n}\n# e\n\nw: 1\n", ".zz = 1", &[], "z: 0\nv: {a: null}\n# g\n\n# e\n\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  # c\n\n  # d\n\n]\n# e\n\nw: 1\n", ".", &[], "z: 0\nv: []\n# d\n\n# e\n\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # f\n  ,\n  # g\n\n  # h\n\n]\n# e\n\nw: 1\n", ".", &[], "z: 0\nv: [a]\n# g\n# h\n\n# e\n\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # f\n  ,\n\n  # g\n\n]\n# e\n\nw: 1\n", ".", &[], "z: 0\nv: [a]\n# g\n\n# e\n\nw: 1\n"),
    ("z: 0\nv: {\n  ? a\n  # c\n\n  # d\n\n}\n# e\n\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n}\n# d\n\n# e\n\nw: 1\n"),
    ("z: 0\r\nv: [{\r\n  # c1\r\n  # c2\r\n  },\r\n  # c3\r\n  b]\r\nw: 1\r\n", ".", &[], "z: 0\nv: [{}\n  # c2\n\n  # c3\n, b]\nw: 1\n"),
    ("z: 0\r\nv: [\r\n  a,\r\n  # c\r\n  # d\r\n]\r\n# e\r\nw: 1\r\n", ".", &[], "z: 0\nv: [a,\n  # c\n]\n# d\n\n# e\n\nw: 1\n"),
];

/// With no blank line there, or one that ended a foot, nothing comes between the comments.
#[rustfmt::skip]
const NOT_SEPARATED: &[Row] = &[
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n]\n# e\n\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n]\n# d\n# e\n\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n]\n# e\n\nw: 1\n", ".v | key | foot_comment", &[], "d\ne\n"),
    ("z: 0\nv: [\n  [\n  a,\n  # c\n\n  # d\n  ],\n  # e\n\n  2]\nw: 1\n", ".", &[], "z: 0\nv: [[a,\n    # c\n  ]\n  # d\n  # e\n, 2]\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # f\n  ,\n  # g\n\n]\n# e\n\nw: 1\n", ".", &[], "z: 0\nv: [a]\n# g\n# e\n\nw: 1\n"),
    ("z: 0\nv: [\n  a\n  # f\n  ,\n  # g\n\n]\nw: 1\n", ".v | key | foot_comment", &[], "g\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n"),
    ("z: 0\nv: [\n  a\n  # c\n\n  ,\n  # d\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\nd\n"),
    ("z: 0\nv: [\n  a\n  # f\n\n  # g\n\n  ,\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "f\n"),
];

/// At the end of a foot the blank line is read by `foot_comment` and not printed.
#[rustfmt::skip]
const TRAILING: &[Row] = &[
    ("z: 0\nv: [\n  a,\n\n  # c\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n\n"),
    ("z: 0\nv: [\n  a,\n\n  # c\n\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n]\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n\n  # c\n\n]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [a,\n  # c\n]\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [\n  a,\n\n  # c\n\n]\nw: 1\n", ".v[1] = 9", &[], "z: 0\nv: [a,\n  # c\n\n  9]\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n\n  # c\n\n]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - a\n  # c\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n\n  # c\n\n]\nw: 1\n", ".", &["-o=xml"], "<z>0</z>\n<v>a</v><!-- c\n-->\n<w>1</w>\n"),
    ("z: 0\nv: {\n  a: 1,\n\n  # c\n\n}\nw: 1\n", ".v.a | key | foot_comment", &[], "c\n\n"),
    ("z: 0\nv: {\n  a: 1,\n\n  # c\n\n}\nw: 1\n", ".v[\"b\"] = 9", &[], "z: 0\nv: {a: 1,\n  # c\n\n  b: 9}\nw: 1\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n\n]\nw: 1\n", ".v | key | foot_comment", &[], "d\n\n"),
    ("z: 0\nv: [\n  a,\n  # c\n\n  # d\n\n]\nw: 1\n", ".", &[], "z: 0\nv: [a,\n  # c\n]\n# d\n\nw: 1\n"),
    ("v: [a,\n\n  # c\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n\n"),
    ("v: [a,\n  # c\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n\n"),
    ("z: 0\r\nv: [\r\n  a,\r\n\r\n  # c\r\n]\r\nw: 1\r\n", ".v[0] | foot_comment", &[], "c\n\n"),
    ("z: 0\nv: [[\n  a,\n  # c\n\n  # d\n\n]]\nw: [1]\n", ".", &["-P"], "z: 0\nv:\n  - - a\n    # c\nw:\n# d\n  - 1\n"),
    ("z: 0\nv: [[\n  a,\n  # c\n\n  # d\n\n]]\nw: {a: 1}\n", ".", &["-P"], "z: 0\nv:\n  - - a\n    # c\nw:\n# d\n  a: 1\n"),
    ("z: 0\nv: [[\n  a,\n  # c\n\n  # d\n\n], [2]]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - - a\n    # c\n  -\n  # d\n    - 2\nw: 1\n"),
    ("z: 0\nv: [[\n  a,\n  # c\n\n  # d\n\n], 2]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - - a\n    # c\n  - 2\n  # d\nw: 1\n"),
];

/// On the document's first line, only a plain scalar that ends the line has its foot ended there.
#[rustfmt::skip]
const FIRST_LINE: &[Row] = &[
    ("v: [b\n  # c\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n"),
    ("v: [b\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "v: [b,\n  # c\n]\n# d\n\nw: 1\n"),
    ("v: {p: &x b c \n  # c\n\n}\nw: 1\n", ".v.p | key | foot_comment", &[], "c\n"),
    ("v: {p: &x b c \n  # c\n\n  # d\n}\nw: 1\n", ".", &[], "v: {p: &x b c,\n  # c\n}\n# d\n\nw: 1\n"),
    ("v: {b\n  # c\n\n}\nw: 1\n", ".v.b | key | foot_comment", &[], "c\n"),
    ("v: {b\n  # c\n\n  # d\n}\nw: 1\n", ".", &[], "v: {b: null,\n  # c\n}\n# d\n\nw: 1\n"),
    ("v: {? b \n  # c\n\n}\nw: 1\n", ".v.b | key | foot_comment", &[], "c\n"),
    ("v: {? b \n  # c\n\n  # d\n}\nw: 1\n", ".", &[], "v: {b: null,\n  # c\n}\n# d\n\nw: 1\n"),
    ("v: [p: b\n  # c\n\n]\nw: 1\n", ".v[0].p | key | foot_comment", &[], "c\n"),
    ("v: [p: b\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "v: [{p: b,\n    # c\n}]\n# d\n\nw: 1\n"),
    ("v: [[b\n  # c\n\n]]\nw: 1\n", ".v[0][0] | foot_comment", &[], "c\n"),
    ("v: [[b\n  # c\n\n  # d\n]]\nw: 1\n", ".", &[], "v: [[b,\n    # c\n  ]\n  # d\n]\nw: 1\n"),
    ("# h\n---\nv: [b\n  # c\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n"),
    ("# h\n---\nv: [b\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "# h\n---\nv: [b,\n  # c\n]\n# d\n\nw: 1\n"),
    ("v: ['b'\n  # c\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n\n"),
    ("v: ['b'\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "v: ['b',\n  # c\n\n  # d\n]\nw: 1\n"),
    ("v: [&x 1, *x\n  # c\n\n]\nw: 1\n", ".v[1] | foot_comment", &[], "c\n\n"),
    ("v: [&x 1, *x\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "v: [&x 1, *x,\n  # c\n\n  # d\n]\nw: 1\n"),
    ("v: [[1]\n  # c\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n\n"),
    ("v: [[1]\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "v: [[1]\n  # c\n\n  # d\n]\nw: 1\n"),
    ("v: [b # l\n  # c\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n\n"),
    ("v: [b # l\n  # c\n\n  # d\n]\nw: 1\n", ".", &[], "v: [b, # l\n  # c\n\n  # d\n]\nw: 1\n"),
    ("v: [b\n  # c\n\n]\nw: 1\n", ".", &["-o=xml"], "<v>b</v><!-- c -->\n<w>1</w>\n"),
    ("v: [b\n  # c\n\n  # d\n]\nw: 1\n", ".zz = 1", &[], "v: [b,\n  # c\n]\n# d\n\nw: 1\nzz: 1\n"),
    ("v: [b\n  # c\n\n  , a]\nw: 1\n", ".", &[], "v: [b,\n  # c\n\n  a]\nw: 1\n"),
    ("v: [b\n\n  # c\n\n]\nw: 1\n", ".v[0] | foot_comment", &[], "c\n\n"),
    ("v: [b\r\n  # c\r\n]\r\nw: 1\r\n", ".v[0] | foot_comment", &[], "c\n"),
    ("v: [b\r\n  # c\r\n  # d\r\n]\r\nw: 1\r\n", ".", &[], "v: [b,\n  # c\n]\n# d\n\nw: 1\n"),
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
fn test_blank_line_before_a_flow_bracket_separates_the_comment_below_it_6334() -> Result<()> {
    check(JOINED)
}

#[test]
fn test_flow_comments_without_that_blank_line_stay_together_6334() -> Result<()> {
    check(NOT_SEPARATED)
}

#[test]
fn test_blank_line_before_a_flow_bracket_is_read_not_printed_6334() -> Result<()> {
    check(TRAILING)
}

#[test]
fn test_flow_comments_below_a_plain_scalar_that_ends_the_first_line_6334() -> Result<()> {
    check(FIRST_LINE)
}
