//! #9970: comments between a `:` and its scalar value in a flow mapping, comments around the `:` of
//! an explicit key there, and a comment below a first entry whose value spans several lines.
//! Every row was captured from yq v4.53.3, except that `null` stands where yq writes an untagged
//! empty value in a flow collection as `''` (#8991).

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, flags, expected output)`.
type Row = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static str,
);

/// They are the head comment of the value, printed above the next entry unless that has one of its
/// own, or below the foot of the last entry.
#[rustfmt::skip]
const SCALAR_VALUE: &[Row] = &[
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  b: 2}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # d\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  b: 2}\nw: 1\n", ".v.a | head_comment", &[], "c\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  b: 2}\nw: 1\n", ".v.b | key | head_comment", &[], "d\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  b: 2}\nw: 1\n", ".v.b = 9", &[], "z: 0\nv: {a: 1,\n  # d\n  b: 9}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  b: 2}\nw: 1\n", "del(.v.b)", &[], "z: 0\nv: {a: 1,\n  # c\n}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  b: 2}\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  a: 1\n  # d\n  b: 2\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1, # l\n  b: 2}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1, # l\n  # c\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1, # l\n  b: 2}\nw: 1\n", ".v.a | head_comment", &[], "c\n"),
    ("z: 0\nv: {a:\n  # c\n  1, # l\n  b: 2}\nw: 1\n", ".v.b | key | head_comment", &[], "\n"),
    ("z: 0\nv: {a:\n  # c\n  1, # l\n  b: 2}\nw: 1\n", ".v.n = 5", &[], "z: 0\nv: {a: 1, # l\n  # c\n  b: 2, n: 5}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1, # l\n  b: 2}\nw: 1\n", "del(.v.a)", &[], "z: 0\nv: {b: 2}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1, # l\n  b: 2}\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  a: 1 # l\n  # c\n  b: 2\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n\n  b: 2}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # d\n\n  # c\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n\n  b: 2}\nw: 1\n", ".v.a | key | foot_comment", &[], "d\n"),
    ("z: 0\nv: {a:\n  # c\n  1\n  # y\n\n  , # l\n  # d\n  b: 2}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1, # l\n  # y\n\n  # d\n  b: 2}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1\n  # y\n  ,\n  # d\n  }\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n}\n# d\n\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  }\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # d\n\n  # c\n}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  }\nw: 1\n", ".v.a | key | foot_comment", &[], "d\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  }\nw: 1\n", ".v.n = 5", &[], "z: 0\nv: {a: 1,\n  # d\n\n  # c\n  n: 5}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  }\nw: 1\n", ".v.a = 5", &[], "z: 0\nv: {a: 5,\n  # d\n\n  # c\n}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n  # d\n  }\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  a: 1\n  # d\n\n  # c\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n  1,\n\n  # d\n\n  }\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # d\n\n  # c\n}\nw: 1\n"),
    ("z: 0\nv: {a:\n  # c\n\n  # C\n  \"s\", # l\n  # d\n\n  # D\n  }\nw: 1\n", ".", &[], "z: 0\nv: {a: \"s\", # l\n  # d\n\n  # c\n\n  # C\n}\n# D\n\nw: 1\n"),
    ("z: 0\nv: {k: {a:\n  # c\n  1,\n  # d\n  }, m: [{b:\n  # e\n  x,\n  # f\n  n: 2}]}\nw: 1\n", ".", &[], "z: 0\nv: {k: {a: 1,\n    # d\n\n    # c\n}, m: [{b: x,\n      # f\n      n: 2}]}\nw: 1\n"),
    ("z: &q 0\nv: {a:\n  # c\n  *q,\n  # d\n\n  b: 2}\n", ".", &[], "z: &q 0\nv: {a: *q,\n  # d\n\n  # c\n  b: 2}\n"),
    ("z: &q 0\nv: {a:\n  # c\n  *q,\n  # d\n\n  b: 2}\n", ".v.b = 9", &[], "z: &q 0\nv: {a: *q,\n  # d\n\n  # c\n  b: 9}\n"),
    ("v: {a:\n  # c\n  1,\n  # d\n  b: 2}\n", ".", &[], "v: {a: 1,\n  # d\n  b: 2}\n"),
    ("v: {a:\n  # c\n  1,\n  # d\n  b: 2}\n", ".v.a = 5", &[], "v: {a: 5,\n  # d\n  b: 2}\n"),
    ("z: 0\nv: {? a\n  # c\n\n  :\n  # d\n  1}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n\n  # d\n}\nw: 1\n"),
    ("z: 0\nv: {? a\n  # c\n\n  :\n  # d\n  1}\nw: 1\n", ".v.a | key | foot_comment", &[], "c\n"),
    ("z: 0\nv: {? a\n  # c\n\n  # d\n  :\n  # e\n  1,\n  b: 2}\nw: 1\n", ".", &[], "z: 0\nv: {a: 1,\n  # c\n\n  # d\n  # e\n  b: 2}\nw: 1\n"),
];

/// Before the `:` of an empty value that ends the mapping they are dropped.
#[rustfmt::skip]
const EMPTY_VALUE: &[Row] = &[
    ("z: 0\nv: {? a\n  # c\n\n  # d\n  :\n  }\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n}\nw: 1\n"),
    ("z: 0\nv: {? a\n  # c\n\n  # d\n  :\n  }\nw: 1\n", ".zz = 1", &[], "z: 0\nv: {a: null,\n  # c\n}\nw: 1\nzz: 1\n"),
    ("z: 0\nv: {? a\n  # c\n  :\n  # d\n  }\nw: 1\n", ".", &[], "z: 0\nv: {a: null}\n# d\n\nw: 1\n"),
    ("z: 0\nv: {? a\n  # c\n  :\n  , b: 2}\nw: 1\n", ".", &[], "z: 0\nv: {a: null,\n  # c\n  b: 2}\nw: 1\n"),
];

/// A comment directly below a first entry is its foot when the entry ends below the first line.
#[rustfmt::skip]
const FIRST_ENTRY: &[Row] = &[
    ("m: {a: 1, # x\n  # hb\n  b: [1, # i\n    2], # j\n  c: 3}\n# end\n", ".zz = 1", &[], "m: {a: 1, # x\n  # hb\n  b: [1, # i\n    2] # j\n, c: 3}\n# end\n\nzz: 1\n"),
    ("m: {a: 1, # x\n  # hb\n  b: [1, # i\n    2], # j\n  c: 3}\n# end\n", ".", &[], "m: {a: 1, # x\n  # hb\n  b: [1, # i\n    2] # j\n, c: 3}\n# end\n"),
    ("m: {a: 1, # x\n  # hb\n  b: [1, # i\n    2], # j\n  c: 3}\n# end\n", ".m | key | foot_comment", &[], "end\n"),
    ("m: {a: 1, # x\n  # hb\n  b: [1, # i\n    2], # j\n  c: 3}\n# end\n", ". | foot_comment", &[], "\n"),
    ("m: {a: 1, c: 3}\n# end\n", ".zz = 1", &[], "m: {a: 1, c: 3}\nzz: 1\n# end\n"),
    ("m: [1,\n  2] # c\n# e\n# f\n", ".zz = 1", &[], "m: [1, 2] # c\n# e\n# f\n\nzz: 1\n"),
    ("m: [1,\n  2]\n# f\n\nw: 1\n", ".", &[], "m: [1, 2]\n# f\n\nw: 1\n"),
    ("m: [1,\n  2]\n# f\n\nw: 1\n", ".zz = 1", &[], "m: [1, 2]\n# f\n\nw: 1\nzz: 1\n"),
    ("m: [1,\n  2]\n# f\n\nw: 1\n", ".w | key | head_comment", &[], "\n"),
    ("m: [1, 2]\n\n# f\n\nw: 1\n", ".", &[], "m: [1, 2]\n# f\nw: 1\n"),
    ("m: [1,\n  2]\n  # e\n\n# f\n\nw: 1\n", ".", &[], "m: [1, 2]\n# e\n\n# f\nw: 1\n"),
    ("- \"a\n  b\"\n# f\n\n- 1\n", ".", &[], "- \"a b\"\n# f\n\n- 1\n"),
    ("- \"a\n  b\"\n# f\n\n- 1\n", ".[0] | foot_comment", &[], "f\n"),
    ("- k: [1,\n    2] # c\n  # f\n", ".", &[], "- k: [1, 2] # c\n  # f\n"),
    ("- k: [1,\n    2] # c\n  # f\n", ".[0].k | key | foot_comment", &[], "f\n"),
    ("m: | # c\n  b\n# end\n", ".zz = 1", &[], "m: | # c\n  b\n# end\n\nzz: 1\n"),
    ("m: 5 # c\n# end\n", ".zz = 1", &[], "m: 5 # c\nzz: 1\n# end\n"),
    ("# h\nm: 'a\n  b'\n# end\n", ".zz = 1", &[], "# h\nm: 'a b'\n# end\n\nzz: 1\n"),
    ("---\nm: [1,\n  2]\n# end\n", ".zz = 1", &[], "---\nm: [1, 2]\n# end\n\nzz: 1\n"),
];

/// Above the alias of a merge key they are held for the next entry, which a write keeps.
#[rustfmt::skip]
const MERGE_KEY: &[Row] = &[
    ("b: &b {p: 1}\nv: {<<:\n  # c\n  *b, q: 2}\n", ".", &[], "b: &b {p: 1}\nv: {!!merge <<: *b,\n  # c\n  q: 2}\n"),
    ("b: &b {p: 1}\nv: {<<:\n  # c\n  *b, q: 2}\n", ".w = 7", &[], "b: &b {p: 1}\nv: {!!merge <<: *b,\n  # c\n  q: 2}\nw: 7\n"),
    ("b: &b {p: 1}\nv: {<<:\n  # c\n  *b, q: 2}\n", ".v.q = 9", &[], "b: &b {p: 1}\nv: {!!merge <<: *b,\n  # c\n  q: 9}\n"),
    ("b: &b {p: 1}\nv: {<<:\n  # c\n  *b, q: 2}\n", ".v.n = 9", &[], "b: &b {p: 1}\nv: {!!merge <<: *b,\n  # c\n  q: 2, n: 9}\n"),
    ("b: &b {p: 1}\nv: {<<:\n  # c\n  *b, q: 2}\n", ".w = 7", &["-P"], "b: &b\n  p: 1\nv:\n  !!merge <<: *b\n  # c\n  q: 2\nw: 7\n"),
    ("b: &b {p: 1}\nv: {q: 2, <<:\n  # c\n  *b}\n", ".", &[], "b: &b {p: 1}\nv: {q: 2, !!merge <<: *b,\n  # c\n}\n"),
    ("b: &b {p: 1}\nv: {q: 2, <<:\n  # c\n  *b}\n", ".w = 7", &[], "b: &b {p: 1}\nv: {q: 2, !!merge <<: *b,\n  # c\n}\nw: 7\n"),
    ("b: &b {p: 1}\nv: {!!merge <<:\n  # c\n  *b, q: 2}\n", ".w = 7", &[], "b: &b {p: 1}\nv: {!!merge <<: *b,\n  # c\n  q: 2}\nw: 7\n"),
    ("b: &b {p: 1}\nv: {? <<\n  :\n  # c\n  *b, q: 2}\n", ".w = 7", &[], "b: &b {p: 1}\nv: {!!merge <<: *b,\n  # c\n  q: 2}\nw: 7\n"),
    // A member merged from the anchor brings its value's comment along.
    ("b: &b {p:\n    # c\n    1, r: 2}\nv: {<<: *b, q: 2}\n", "explode(.)", &[], "b: {p: 1,\n  # c\n  r: 2}\nv: {p: 1,\n  # c\n  r: 2, q: 2}\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    for (doc, filter, flags, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{flags:?} {filter} on {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn test_flow_comments_before_a_scalar_value_9970() -> Result<()> {
    check(SCALAR_VALUE)
}

#[test]
fn test_flow_comments_before_a_merge_alias_9970() -> Result<()> {
    check(MERGE_KEY)
}

#[test]
fn test_flow_comments_before_the_colon_of_an_empty_value_9970() -> Result<()> {
    check(EMPTY_VALUE)
}

#[test]
fn test_comment_below_a_first_entry_of_several_lines_9970() -> Result<()> {
    check(FIRST_ENTRY)
}
