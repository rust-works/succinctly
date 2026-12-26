//! #6334: under `-P` (and block-styled sequence items), the foot comment of any non-empty
//! block-collection sequence element — non-last or last — is carried to the next sequence item's
//! dash or scalar line or the next mapping entry line (or flushed at column 0 at EOF). Every row
//! except the two ADR-0018 rule 4(a) read-back rows was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, flags, expected output)`.
type Row = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static str,
);

/// A non-last sequence element's foot comment under `-P` (and `.. style = ""`): a non-empty
/// block-collection element carries its foot to the following item, while a scalar, alias, empty
/// collection, or mapping entry keeps its foot right below itself.
#[rustfmt::skip]
const NON_LAST_FOOT: &[Row] = &[
    ("v: [[a, b\n# f\n,\n# g\n], 2]\n", ".", &["-P"], "v:\n  - - a\n    - b\n  - 2\n  # g\n"),
    ("v: [[a, b\n# f\n,\n# g\n], 2]\nw: 1\n", ".", &["-P"], "v:\n  - - a\n    - b\n  - 2\n  # g\nw: 1\n"),
    ("v: [[a, b\n# f\n,\n# g\n], 2]\n", ".z = 1", &["-P"], "v:\n  - - a\n    - b\n  - 2\n  # g\nz: 1\n"),
    ("v: [[a, b\n# f\n,\n# g\n], 2]\n", ".. style = \"\"", &[], "v:\n  - - a\n    - b\n  - 2\n  # g\n"),
    ("v: [[a, b\n# f\n,\n# g\n], 2, 3]\nw: 1\n", ".", &["-P"], "v:\n  - - a\n    - b\n  - 2\n  # g\n\n  - 3\nw: 1\n"),
    ("v: [{a: 1\n# f\n,\n# g\n}, 2]\nw: 1\n", ".", &["-P"], "v:\n  - a: 1\n  - 2\n  # g\nw: 1\n"),
    ("v: [{a:\n# f\n}, 2]\n", ".", &["-P"], "v:\n  - a:\n  - 2\n  # f\n"),
    ("v: [[a:\n# f\n], 2]\n", ".", &["-P"], "v:\n  - - a:\n  - 2\n  # f\n"),
    ("v: [[a, b\n# f\n,\n# g\n], [2], 3]\n", ".", &["-P"], "v:\n  - - a\n    - b\n  -\n  # g\n    - 2\n  - 3\n"),
    ("v: [[a, b\n# f\n,\n# g\n], {k: 2}, 3]\n", ".", &["-P"], "v:\n  - - a\n    - b\n  -\n  # g\n    k: 2\n  - 3\n"),
    ("v: [[a, b\n# f\n,\n# g\n],\n# h\n 2]\n", ".", &["-P"], "v:\n  - - a\n    - b\n  # h\n  - 2\n  # g\n"),
    ("v: [[a, b\n# f\n,\n# g\n], # c\n 2]\n", ".", &["-P"], "v:\n  - - a\n    - b\n  - 2 # c\n  # g\n"),
    ("v: [[a\n# f1\n,\n# g1\n], [b\n# f2\n,\n# g2\n], 3]\n", ".", &["-P"], "v:\n  - - a\n  -\n  # g1\n    - b\n  - 3\n  # g2\n"),
    ("v: [[a\n# f1\n,\n# g1\n], 2\n# g2\n]\n", ".", &["-P"], "v:\n  - - a\n  - 2\n  # g2\n"),
    ("[[a, b\n# f\n,\n# g\n], 2]\n", ".", &["-P"], "- - a\n  - b\n- 2\n# g\n"),
    ("v: [a, b\n# f\n]\n", ".v += [\"z\"]", &["-P"], "v:\n  - a\n  - b\n  # f\n\n  - z\n"),
    ("v: [x, y\n# f\n]\n", ".v |= reverse", &["-P"], "v:\n  - y\n  # f\n\n  - x\n"),
    ("v: [a, [b]\n# g\n]\n", ".v += [\"c\"]", &["-P"], "v:\n  - a\n  - - b\n  - c\n  # g\n"),
    ("v: [[a]\n# f\n]\n", ".v += [\"b\", \"c\"]", &["-P"], "v:\n  - - a\n  - b\n  # f\n\n  - c\n"),
    ("v: [{a: 1} # c\n# f\n]\n", ".v += [[2]]", &["-P"], "v:\n  - a: 1\n  - # c\n  # f\n    - 2\n"),
    ("v: [{a: 1} # c\n# f\n]\n", ".v += [2, 3]", &["-P"], "v:\n  - a: 1\n  - 2 # c\n  # f\n\n  - 3\n"),
    ("v: [[]\n# g\n]\n", ".v += [2]", &["-P"], "v:\n  - []\n  # g\n\n  - 2\n"),
    ("v: [{}\n# g\n]\n", ".v += [2]", &["-P"], "v:\n  - {}\n  # g\n\n  - 2\n"),
    ("v: [&x 1, *x\n# f\n]\n", ".v += [2]", &["-P"], "v:\n  - &x 1\n  - *x\n  # f\n\n  - 2\n"),
    ("v: {a: [1]\n# f\n}\n", ".v.z = 1", &["-P"], "v:\n  a:\n    - 1\n  # f\n\n  z: 1\n"),
];

/// A sequence's last block-collection element's foot comment carried to a following outer sequence
/// item (or outer mapping entry, or column 0 at EOF).
#[rustfmt::skip]
const OUTER_SEQ_CARRIED_FOOT: &[Row] = &[
    ("[[{a: 1} # c\n# f\n], [2]]\n", ".", &["-P"], "- - a: 1\n- # c\n# f\n  - 2\n"),
    ("[[{a: 1}\n# f\n], [2]]\n", ".", &["-P"], "- - a: 1\n-\n# f\n  - 2\n"),
    ("[[{a: 1} # c\n# f\n], [2]]\n", ".. style = \"\"", &[], "- - a: 1\n- # c\n# f\n  - 2\n"),
    ("[[{a: 1} # c\n# f\n], 2]\n", ".", &["-P"], "- - a: 1\n- 2 # c\n# f\n"),
    ("[[{a: 1} # c\n# f\n], 2 # c2\n]\n", ".", &["-P"], "- - a: 1\n- 2 # c2\n# f\n"),
    ("[[{a: 1} # c\n# f\n], {b: 2, d: 3}]\n", ".", &["-P"], "- - a: 1\n- # c\n# f\n  b: 2\n  d: 3\n"),
    ("v: [[{a: 1} # c\n# f\n], [2]]\n", ".", &["-P"], "v:\n  - - a: 1\n  - # c\n  # f\n    - 2\n"),
    ("v: [[{a: 1} # c\n# f\n], [2]]\n", ".z = 1", &["-P"], "v:\n  - - a: 1\n  - # c\n  # f\n    - 2\nz: 1\n"),
    ("v: [[{a: 1} # c\n# f\n], [2]]\n", ".", &["-P", "-I4"], "v:\n    - - a: 1\n    - # c\n    # f\n      - 2\n"),
    ("v: [[{a: 1} # c\n# f\n], 2]\n", ".", &["-P", "-I4"], "v:\n    - - a: 1\n    - 2 # c\n    # f\n"),
    ("v: [[{a: 1} # c\n# f\n], [2]]\n", ".", &["-P", "-c"], "v:\n- - a: 1\n- # c\n# f\n  - 2\n"),
    ("v: [[{a: 1} # c\n# f\n], 2]\nw: 1\n", ".", &["-P", "-c"], "v:\n- - a: 1\n- 2 # c\n# f\n\nw: 1\n"),
    ("[[{a: 1} # c\n# f\n],\n# h_item\n[\n# h_child\n2]]\n", ".", &["-P"], "- - a: 1\n# h_item\n- # c\n# f\n  # h_child\n  - 2\n"),
    ("[[{a: 1} # c\n# f\n], &x [2]]\n", ".", &["-P"], "- - a: 1\n- &x # c\n# f\n  - 2\n"),
    ("[[{a: 1} # c\n# f\n], !T [2]]\n", ".", &["-P"], "- - a: 1\n- !T # c\n# f\n  - 2\n"),
    ("[[{a: 1} # c\n# f\n], &x !T [2]]\n", ".", &["-P"], "- - a: 1\n- &x !T # c\n# f\n  - 2\n"),
    ("[[{a: 1} # c\n], &x [2]]\n", ".", &["-P"], "- - a: 1\n- &x # c\n  - 2\n"),
    ("[[{a: 1}\n# f\n], &x [2]]\n", ".", &["-P"], "- - a: 1\n- &x\n# f\n  - 2\n"),
    ("[[{a: # c1\n, # c2\n}\n# f\n], [2]]\n", ".", &["-P"], "- - a:\n- # c1\n\n# c2\n# f\n  - 2\n"),
    ("v: [[{a: # c1\n, # c2\n}\n  # f\n], [2]]\n", ".", &["-P"], "v:\n  - - a:\n  - # c1\n  # c2\n  # f\n    - 2\n"),
    ("x: &x 5\nv: [[{a: 1} # c\n# f\n], *x]\n", ".", &["-P"], "x: &x 5\nv:\n  - - a: 1\n  - *x # c\n  # f\n"),
    ("[[{a: 1} # c\n# f1\n# f2\n], [2]]\n", ".", &["-P"], "- - a: 1\n- # c\n# f1\n# f2\n  - 2\n"),
    ("[[[1]\n# f\n], [2]]\n", ".", &["-P"], "- - - 1\n-\n# f\n  - 2\n"),
    ("v: [{a: [[1]\n# f\n]}, [2]]\n", ".", &["-P"], "v:\n  - a:\n      - - 1\n  -\n  # f\n    - 2\n"),
    ("v: [{a: [[1]\n# f\n]}, 2]\n", ".", &["-P"], "v:\n  - a:\n      - - 1\n  - 2\n  # f\n"),
    ("[{a: [[1]\n# f\n], b: 2}, {c: 3}]\n", ".", &["-P"], "- a:\n    - - 1\n  b: 2\n  # f\n- c: 3\n"),
    ("[[[a\n# x\n,\n# f1\n]\n# f2\n,\n# f3\n], [2]]\n", ".", &["-P"], "- - - a\n-\n# f3\n  - 2\n"),
    ("[[{a: 1}\n# f0\n], [{b: 2}\n# f1\n], [3]]\n", ".", &["-P"], "- - a: 1\n-\n# f0\n  - b: 2\n-\n# f1\n  - 3\n"),
    ("[[{a: 1}\n# f1\n], [2]\n# f2\n]\n", ".", &["-P"], "- - a: 1\n-\n# f1\n  - 2\n\n# f2\n"),
    ("s:\n  - [1]\n  # f\n\n  - 2\nv:\n  - a: 0\n  - [9]\n", ".v[0].a = .s[0]", &["-P"], "s:\n  - - 1\n  - 2\n  # f\nv:\n  - a:\n      - 1\n  -\n  # f\n    - 9\n"),
    ("s:\n  - {k: 1}\n  # f\na:\n  v: 0\nb: 2\n", ".a.v = .s[0] | .a.v style = \"\"", &[], "s:\n  - {k: 1,}\n  # f\na:\n  v:\n    k: 1\nb: 2\n# f\n"),
    ("s:\n  - {k: 1}\n  # f\na: 0\n", "[(.a = .s[0] | .a)] | .[0].k = 2", &["-P"], "- k: 2\n\n# f\n"),
    ("s:\n  - {k: 1}\n  # f\na: 0\n", "[(.a = .s[0] | .a), 2] | .[1] = 3", &["-P"], "- k: 1\n- 3\n# f\n"),
    ("s:\n  - {k: 1}\n  # f\na: 0\n", "[(.a = .s[0] | .a), [2]] | .[1][0] = 3", &["-P"], "- k: 1\n-\n# f\n  - 3\n"),
    ("s:\n  - {k: 1}\n  # f\na: 0\n", "[(.a = .s[0] | .a)] | .[0].k = 2", &[], "- {k: 2,}\n# f\n"),
    ("a:\n  v: [[1]\n    # f\n  ]\n", ".", &["-P"], "a:\n  v:\n    - - 1\n\n# f\n"),
    ("a:\n  v: [[1]\n    # f\n  ]\n", ".", &["-P", "-I4"], "a:\n    v:\n        - - 1\n\n# f\n"),
    ("v: [{a: [[1]\n# f\n]}]\n", ".", &["-P"], "v:\n  - a:\n      - - 1\n\n# f\n"),
    // ADR-0018 rule 4(a): yq writes `- # c` / `# f` / `[]`, which yq cannot read back.
    ("[[{a: 1} # c\n# f\n], []]\n", ".", &["-P"], "- - a: 1\n- [] # c\n# f\n"),
    ("[[{a: 1}\n# f\n], {}, 3]\n", ".", &["-P"], "- - a: 1\n- {}\n# f\n\n- 3\n"),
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
fn test_pretty_non_last_sequence_element_foot_6334() -> Result<()> {
    check(NON_LAST_FOOT)
}

#[test]
fn test_pretty_carried_foot_to_outer_sequence_item_6334() -> Result<()> {
    check(OUTER_SEQ_CARRIED_FOOT)
}
