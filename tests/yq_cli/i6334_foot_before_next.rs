//! #6334: a foot comment of a flow collection's element that is not the last is written after the
//! element's comma, with an empty line before the next element. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, flags, expected output from yq v4.53.3)`.
type Row = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static str,
);

/// Comments after the trailing comma of a collection that is a mapping's or a single pair's value
/// are its key's foot.
#[rustfmt::skip]
const VALUES: &[Row] = &[
    ("v: {k: [a, b\n# f\n,\n# g\n], m: 2}\nw: 1\n", ".", &[], "v: {k: [a, b],\n  # g\n\n  m: 2}\nw: 1\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n], m: 2}\nw: 1\n", ".", &["-P"], "v:\n  k:\n    - a\n    - b\n  # g\n\n  m: 2\nw: 1\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n], m: 2}\nw: 1\n", ".", &["-I4"], "v: {k: [a, b],\n    # g\n\n    m: 2}\nw: 1\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n], m: 2}\nw: 1\n", ".zz = 1", &[], "v: {k: [a, b],\n  # g\n\n  m: 2}\nw: 1\nzz: 1\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n], m: 2}\nw: 1\n", ".v", &[], "{k: [a, b],\n  # g\n\n  m: 2}\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n], m: 2}\nw: 1\n", ".v.k | key | foot_comment", &[], "g\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n], m: 2}\nw: 1\n", ".v.k | foot_comment", &[], "\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n], m: 2}\nw: 1\n", ".", &["-o=json", "-I=0"], "{\"v\":{\"k\":[\"a\",\"b\"],\"m\":2},\"w\":1}\n"),
    ("{k: [a, b\n# f\n,\n# g\n], m: 2}\n", ".", &[], "{k: [a, b],\n  # g\n\n  m: 2}\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n]}\nw: 1\n", ".", &[], "v: {k: [a, b],\n  # g\n}\nw: 1\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n], # c\n m: 2}\n", ".", &[], "v: {k: [a, b] # c\n,\n  # g\n\n  m: 2}\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n],\n# h\n m: 2}\n", ".", &[], "v: {k: [a, b],\n  # g\n\n  # h\n  m: 2}\n"),
    ("v: {j: 0, k: [a, b\n# f\n,\n# g\n# g2\n]\n# z\n}\n", ".", &[], "v: {j: 0, k: [a, b],\n  # g\n  # g2\n  # z\n}\n"),
    ("v: {k: {a: 1\n# f\n,\n# g\n}, m: 2}\n", ".", &[], "v: {k: {a: 1},\n  # g\n\n  m: 2}\n"),
    ("v: {j: {k: [a, b\n# f\n,\n# g\n], n: 1}, m: 1}\n", ".", &[], "v: {j: {k: [a, b],\n    # g\n\n    n: 1}, m: 1}\n"),
    ("v: {k: &x [a, b\n# f\n,\n# g\n], m: *x}\n", ".", &[], "v: {k: &x [a, b],\n  # g\n\n  m: *x}\n"),
    ("v: [k: [a, b\n# f\n,\n# g\n], m]\n", ".", &[], "v: [{k: [a, b],\n    # g\n}, m]\n"),
    ("v: [k: [a, b\n# f\n,\n# g\n], m]\n", ".", &["-P"], "v:\n  - k:\n      - a\n      - b\n    # g\n  - m\n"),
    ("v: [? k : [a, b\n# f\n,\n# g\n], m]\n", ".", &[], "v: [{k: [a, b],\n    # g\n}, m]\n"),
    ("v: {k: [a, b\n# f\n,\n# g\n], m: [1,\n# d\n 2]}\n", ".", &[], "v: {k: [a, b],\n  # g\n\n  m: [1,\n    # d\n    2]}\n"),
];

/// A foot that a write or a style change leaves on an element that is not the last.
#[rustfmt::skip]
const WRITES: &[Row] = &[
    ("v: {a: 1\n# f\n}\n", ".v.z = 1", &[], "v: {a: 1,\n  # f\n\n  z: 1}\n"),
    ("v: {a: 1 # c\n# f\n}\n", ".v.z = 1", &[], "v: {a: 1, # c\n  # f\n\n  z: 1}\n"),
    ("v: {a: [1] # c\n# f\n}\n", ".v.z = 1", &[], "v: {a: [1] # c\n,\n  # f\n\n  z: 1}\n"),
    ("v: [a, b\n# f\n]\n", ".v += [\"z\"]", &[], "v: [a, b,\n  # f\n\n  z]\n"),
    ("v: [a, b # c\n# f1\n# f2\n]\n", ".v += [\"z\"]", &[], "v: [a, b, # c\n  # f1\n  # f2\n\n  z]\n"),
    ("v: [&x 1, *x\n# f\n]\n", ".v += [\"z\"]", &[], "v: [&x 1, *x,\n  # f\n\n  z]\n"),
    ("v: [a, {k: b\n# f\n}, c]\n", ".v[1].z = 2", &[], "v: [a, {k: b,\n    # f\n\n    z: 2}, c]\n"),
    ("v: {z: 1, b: 2\n# f\n}\n", ".v |= sort_keys(.)", &[], "v: {b: 2,\n  # f\n\n  z: 1}\n"),
    ("v: [x, y\n# f\n]\n", ".v |= reverse", &[], "v: [y,\n  # f\n\n  x]\n"),
    ("v: [x, y\n# f\n]\n", ".v | reverse", &[], "[y,\n  # f\n\n  x]\n"),
    ("v:\n  k: 1\n  # g\n\n  m: 2\n", ".v style=\"flow\"", &[], "v: {k: 1,\n  # g\n\n  m: 2}\n"),
    ("v:\n  k:\n    - a\n  # g\n\n  # h\n  m: 2\n", ".v style=\"flow\"", &[], "v: {k: [a],\n  # g\n\n  # h\n  m: 2}\n"),
    ("v:\n  - 1 # c\n  # g\n\n  - 2\n", ".v style=\"flow\"", &[], "v: [1, # c\n  # g\n\n  2]\n"),
    ("v: {a: 1\n# f\n}\n", ". *= {\"v\": {\"q\": 1}}", &[], "v: {a: 1,\n  # f\n\n  q: 1}\n"),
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
fn test_trailing_comma_foot_of_a_flow_value_is_its_keys_6334() -> Result<()> {
    check(VALUES)
}

#[test]
fn test_foot_of_a_flow_element_before_another_is_kept_6334() -> Result<()> {
    check(WRITES)
}
