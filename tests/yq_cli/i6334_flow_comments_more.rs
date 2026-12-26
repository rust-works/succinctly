//! #6334: further flow-collection comment cases matching yq v4.53.3:
//! - trailing-comma foot of a collection used as an explicit flow key,
//! - own-line foot after an empty value that ends a flow mapping or single-pair flow sequence,
//! - own-line comments between a flow sequence single pair's `:` and its value,
//! - keeping both a deferred comment and the next scalar's own comment, and keeping multiple
//!   deferred comments in a row,
//! - keeping deferred comments ahead of a comment after a closing bracket, and
//! - placing keyless flow-entry comments and deferred comments before a mapping key onto the key.
//!
//! #8991: where yq writes an untagged empty value inside a flow collection as `''`, rows here
//! expect `null` (ADR-0018 rule 4(b)).

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, flags, expected output from yq v4.53.3)`.
type Row = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static str,
);

/// Comments after the trailing comma of a collection that is an explicit flow key become that
/// entry's foot.
#[rustfmt::skip]
const EXPLICIT_KEY_FOOT: &[Row] = &[
    ("v: {? [a, b\n# f\n,\n# g\n] : 1, m: 1}\n", ".", &[], "v: {? [a, b] : 1,\n  # g\n\n  m: 1}\n"),
    ("v: {? [a, b\n# f\n,\n# g\n] : 1, m: 1}\n", ".zz = 1", &[], "v: {? [a, b] : 1,\n  # g\n\n  m: 1}\nzz: 1\n"),
    ("v: {? [a, b\n# f\n,\n# g\n] : 1, m: 1}\n", ".", &["-P"], "v:\n  ? - a\n    - b\n  : 1\n  # g\n\n  m: 1\n"),
    ("v: {? [a, b\n# f\n,\n# g\n] : 1, m: 1}\n", ".", &["-I4"], "v: {? [a, b] : 1,\n    # g\n\n    m: 1}\n"),
    ("v: {? [a, b\n# f\n,\n# g\n] : 1, m: 1}\n", ".v", &[], "{? [a, b] : 1,\n  # g\n\n  m: 1}\n"),
    ("v: {? [a, b\n# f\n,\n# g\n] : 1, m: 1}\n", "[.. | key | foot_comment]", &[], "- \"\"\n- g\n- \"\"\n"),
    ("v: {? [a, b\n# f\n,\n# g\n] : 1, m: 1}\n", ".", &["-o=json", "-I=0"], "{\"v\":{\"\":1,\"m\":1}}\n"),
    ("v: {? [a, b\n# f\n,\n# g\n] : 1}\n", ".", &[], "v: {? [a, b] : 1,\n  # g\n}\n"),
    ("v: {? {a: 1\n# f\n,\n# g\n} : 1, m: 1}\n", ".", &[], "v: {? {a: 1} : 1,\n  # g\n\n  m: 1}\n"),
    ("v: {? [a, b\n# f\n,\n# g\n], m: 1}\n", ".", &[], "v: {? [a, b] : null,\n  # g\n\n  m: 1}\n"),
    ("v: {[a, b\n# f\n,\n# g\n], m: 1}\n", "[.. | key | foot_comment]", &[], "- \"\"\n- g\n- \"\"\n"),
    ("v: {? &x [a, b\n# f\n,\n# g\n] : 1, m: *x}\n", ".", &[], "v: {? &x [a, b] : 1,\n  # g\n\n  m: *x}\n"),
    ("v: {? [a, b\n# f\n,\n# g\n] : 1, # c\n m: 1}\n", ".", &[], "v: {? [a, b] : 1, # c\n  # g\n\n  m: 1}\n"),
    ("v: {? [a, b\n# f\n,\n# g\n] : 1,\n# h\n m: 1}\n", ".", &[], "v: {? [a, b] : 1,\n  # g\n\n  # h\n  m: 1}\n"),
    ("v: {? [a, b\n# f\n,\n# g\n] : \n# h\n 1, m: 1}\n", ".", &[], "v: {? [a, b] : 1,\n  # g\n\n  # h\n  m: 1}\n"),
    ("v: [? [a, b\n# f\n,\n# g\n] : 1, m]\n", ".", &[], "v: [{? [a, b] : 1,\n    # g\n}, m]\n"),
    ("v: [? [a, b\n# f\n,\n# g\n] : 1, m]\n", ".zz = 1", &[], "v: [{? [a, b] : 1,\n    # g\n}, m]\nzz: 1\n"),
    ("v: [? [a, b\n# f\n,\n# g\n] : 1, m]\n", ".", &["-P"], "v:\n  - ? - a\n      - b\n    : 1\n    # g\n  - m\n"),
    ("v: [? [a, b\n# f\n,\n# g\n] : 1, m]\n", ".", &["-I4"], "v: [{? [a, b] : 1,\n        # g\n}, m]\n"),
];

/// Own-line comments after an empty value that ends a flow mapping or single-pair flow sequence
/// become the closing collection's foot (its key's foot in a mapping).
#[rustfmt::skip]
const EMPTY_VALUE_END_FOOT: &[Row] = &[
    ("v: {a:\n# f\n}\nw: 1\n", ".", &[], "v: {a: null}\n# f\n\nw: 1\n"),
    ("v: {a:\n# f\n}\nw: 1\n", ".zz = 1", &[], "v: {a: null}\n# f\n\nw: 1\nzz: 1\n"),
    ("v: {a:\n# f\n}\nw: 1\n", ".", &["-P"], "v:\n  a:\n# f\n\nw: 1\n"),
    ("v: {a:\n# f\n}\nw: 1\n", ".", &["-I4"], "v: {a: null}\n# f\n\nw: 1\n"),
    ("v: {a:\n# f\n}\nw: 1\n", ".v", &[], "{a: null}\n"),
    ("v: {a:\n# f\n}\nw: 1\n", ".v | key | foot_comment", &[], "f\n"),
    ("v: {a:\n# f\n}\nw: 1\n", ".v.a | key | foot_comment", &[], "\n"),
    ("v: {a: , \n# f\n}\nw: 1\n", ".", &[], "v: {a: null}\n# f\n\nw: 1\n"),
    ("v: {a:\n# f\n}\n", ".", &[], "v: {a: null}\n# f\n"),
    ("v: {a: 1, b:\n# f\n}\nw: 1\n", ".", &[], "v: {a: 1, b: null}\n# f\n\nw: 1\n"),
    ("v: {a: # c\n# f\n}\nw: 1\n", ".", &[], "v: {a: null} # c\n# f\n\nw: 1\n"),
    ("v: {a: # c\n# f\n}\nw: 1\n", ".", &["-P"], "v:\n  a:\n# f\n\nw: 1 # c\n"),
    ("v: {a: , # c\n# f\n}\nw: 1\n", ".", &[], "v: {a: null} # c\n# f\n\nw: 1\n"),
    ("v: {a: , # c\n# f\n}\nw: 1\n", ".", &["-P"], "v:\n  a:\n# f\n\nw: 1 # c\n"),
    ("v: [{a:\n# f\n}, 2]\n", ".", &[], "v: [{a: null,}\n  # f\n, 2]\n"),
    ("v: [{a:\n# f\n}, 2]\n", ".zz = 1", &[], "v: [{a: null,}\n  # f\n, 2]\nzz: 1\n"),
    ("v: {k: {a:\n# f\n}, m: 2}\n", ".", &[], "v: {k: {a: null},\n  # f\n\n  m: 2}\n"),
    ("v: {k: {a:\n# f\n}, m: 2}\n", ".", &["-P"], "v:\n  k:\n    a:\n  # f\n\n  m: 2\n"),
    ("v: {? {a:\n# f\n} : 1, m: 2}\n", ".", &[], "v: {? {a: null} : 1,\n  # f\n\n  m: 2}\n"),
    ("- {a:\n# f\n}\n- 2\n", ".", &[], "- {a: null,}\n# f\n\n- 2\n"),
    ("{a:\n# f\n}\n", ".", &[], "{a: null}\n# f\n"),
    ("v: {a\n# f\n}\nw: 1\n", ".", &[], "v: {a: null,\n  # f\n}\nw: 1\n"),
    ("v: {a: null\n# f\n}\nw: 1\n", ".", &[], "v: {a: null,\n  # f\n}\nw: 1\n"),
    ("v: [1, a:\n# f\n]\nw: 1\n", ".", &[], "v: [1, {a: null}]\n# f\n\nw: 1\n"),
    ("v: [1, a:\n# f\n]\nw: 1\n", ".", &["-P"], "v:\n  - 1\n  - a:\n# f\n\nw: 1\n"),
    ("v: [1, a:\n# f\n]\nw: 1\n", ".v | key | foot_comment", &[], "f\n"),
    ("v: [a: ,\n # f\n ]\nw: 1\n", ".", &[], "v: [{a: null}]\n# f\n\nw: 1\n"),
    ("v: [a: , # c\n # f\n ]\nw: 1\n", ".", &[], "v: [{a: null}] # c\n# f\n\nw: 1\n"),
    ("v: [[a:\n # f\n ], 2]\n", ".", &[], "v: [[{a: null}]\n  # f\n, 2]\n"),
    ("v: {k: [a:\n # f\n ], m: 2}\n", ".", &[], "v: {k: [{a: null}],\n  # f\n\n  m: 2}\n"),
    ("v: [? a\n# f\n]\nw: 1\n", ".", &[], "v: [{a: null,\n    # f\n}]\nw: 1\n"),
];

/// Own-line comments between a single pair's `:` and its value in a flow sequence.
#[rustfmt::skip]
const SINGLE_PAIR_COLON_COMMENTS: &[Row] = &[
    ("v: [a:\n # x\n 1, b]\n", ".", &[], "v: [{a: 1,\n    # x\n}, b]\n"),
    ("v: [a:\n # x\n 1, b]\n", ".z = 1", &[], "v: [{a: 1,\n    # x\n}, b]\nz: 1\n"),
    ("v: [a:\n # x\n 1, b]\n", ".", &["-P"], "v:\n  - a: 1\n    # x\n  - b\n"),
    ("v: [a:\n # x\n 1, b]\n", ".", &["-I4"], "v: [{a: 1,\n        # x\n}, b]\n"),
    ("v: [a:\n # x\n 1, b]\n", ".v[0]", &[], "{a: 1,\n  # x\n}\n"),
    ("v: [a:\n # x\n 1, b]\n", ".v[0].a = 2", &[], "v: [{a: 2,\n    # x\n}, b]\n"),
    ("v: [a:\n # x\n 1]\n", ".", &[], "v: [{a: 1,\n    # x\n}]\n"),
    ("v: [a:\n # x\n # y\n 1, b]\n", ".", &[], "v: [{a: 1,\n    # x\n    # y\n}, b]\n"),
    ("v: [? a :\n # x\n 1, b]\n", ".", &[], "v: [{a: 1,\n    # x\n}, b]\n"),
    ("v: [\n # h\n a:\n # x\n 1, b]\n", ".", &[], "v: [{\n    # h\n    a: 1,\n    # x\n}, b]\n"),
    ("v: [\n # h\n a:\n # x\n 1, b]\n", ".", &["-P"], "v:\n  - # h\n    a: 1\n    # x\n  - b\n"),
    ("v: [a:\n # x\n 1 # l\n , b]\n", ".", &[], "v: [{a: 1, # l\n    # x\n}, b]\n"),
    ("v: [a:\n # x\n 1, # l\n b]\n", ".", &[], "v: [{a: 1, # l\n    # x\n}, b]\n"),
    ("v: [a:\n # x\n 1, # l\n b]\n", ".", &["-P"], "v:\n  - a: 1 # l\n    # x\n  - b\n"),
    ("v: [a: # x\n # y\n 1, b]\n", ".", &[], "v: [{a: 1, # x\n    # y\n}, b]\n"),
    ("v: [a:\n # x\n [1, 2], b]\n", ".", &[], "v: [{a: [\n      # x\n      1, 2]}, b]\n"),
    ("v: [a:\n # x\n [1, 2], b]\n", ".z = 1", &[], "v: [{a: [\n      # x\n      1, 2]}, b]\nz: 1\n"),
    ("v: [a:\n # x\n [1, 2], b]\n", ".", &["-P"], "v:\n  - a:\n      # x\n      - 1\n      - 2\n  - b\n"),
    ("v: [a:\n # x\n [1, 2], b]\n", ".", &["-I4"], "v: [{a: [\n            # x\n            1, 2]}, b]\n"),
    ("v: [a:\n # x\n {c: 1}, b]\n", ".", &[], "v: [{a: {\n      # x\n      c: 1}}, b]\n"),
    ("v: [a:\n # x\n {c: 1}, b]\n", ".", &["-P"], "v:\n  - a:\n      # x\n      c: 1\n  - b\n"),
    ("v: [a: # x\n # y\n [1, 2], b]\n", ".", &[], "v: [{a: [\n      # y\n      1, 2]}, b]\n"),
    ("v: [a:\n # x\n 1\n # z\n , b]\n", ".", &[], "v: [{a: 1,\n    # x\n},\n  # z\n  b]\n"),
    ("v: [a:\n # x\n 1\n # z\n , # l\n b]\n", ".", &[], "v: [{a: 1,\n    # x\n},\n  # z\n  b, # l\n]\n"),
    ("v: [a:\n # x\n , b]\n", ".", &[], "v: [{a: null},\n  # x\n  b]\n"),
    ("v: [a:\n # x\n , b]\n", ".", &["-P"], "v:\n  - a:\n  # x\n  - b\n"),
    ("v: [a:\n # x\n , # c\n b]\n", ".", &[], "v: [{a: null},\n  # x\n  b, # c\n]\n"),
    ("v: [a:\n # x\n ]\n", ".", &[], "v: [{a: null}]\n# x\n"),
    ("v: [a:\n # x\n ]\nw: 1\n", ".", &["-P"], "v:\n  - a:\n# x\n\nw: 1\n"),
];

/// Keeping both a deferred comment and a scalar's own comment, and keeping multiple deferred
/// comments in a row.
#[rustfmt::skip]
const DEFERRED_AND_MULTI: &[Row] = &[
    ("v: [a\n# c1\n, # c2\nb # c3\n, c]\n", ".", &[], "v: [a,\n  # c1\n  b, # c2\n  # c3\n  c]\n"),
    ("v: [a\n# c1\n, # c2\nb # c3\n, c]\n", ".zz = 1", &[], "v: [a,\n  # c1\n  b, # c2\n  # c3\n  c]\nzz: 1\n"),
    ("v: [a\n# c1\n, # c2\nb # c3\n, c]\n", ".", &["-P"], "v:\n  - a\n  # c1\n  - b # c2\n  # c3\n  - c\n"),
    ("v: [a\n# c1\n, # c2\nb # c3\n, c]\n", ".", &["-I4"], "v: [a,\n    # c1\n    b, # c2\n    # c3\n    c]\n"),
    ("v: [a\n# c1\n, # c2\nb # c3\n, c]\n", ".v[1] | line_comment", &[], "c2\nc3\n"),
    ("v: [a\n# c1\n, # c2\nb, # c3\nc]\n", ".", &[], "v: [a,\n  # c1\n  b, # c2\n  # c3\n  c]\n"),
    ("v: [a\n# c1\n, # c2\nb # c3\n, # c4\nc]\n", ".", &[], "v: [a,\n  # c1\n  b, # c2\n  # c3\n  # c4\n  c]\n"),
    ("v: [a: , # c\n b # e\n, d]\n", ".", &[], "v: [{a: null}, b, # c\n  # e\n  d]\n"),
    ("v: [a: , # c\n b # e\n, d]\n", ".zz = 1", &[], "v: [{a: null}, b, # c\n  # e\n  d]\nzz: 1\n"),
    ("v: [a: , # c\n b # e\n, d]\n", ".", &["-P"], "v:\n  - a:\n  - b # c\n  # e\n  - d\n"),
    ("v: [a: , # c\n b # e\n, d]\n", ".v[1] | line_comment", &[], "c\ne\n"),
    ("v: [a: , # c\n b, # e\n d]\n", ".", &[], "v: [{a: null}, b, # c\n  # e\n  d]\n"),
    ("v: {a: # c\n 2 # e\n, d: 3}\n", ".", &[], "v: {a: 2, # c\n  # e\n  d: 3}\n"),
    ("v: {a: # c\n 2 # e\n, d: 3}\n", ".zz = 1", &[], "v: {a: 2, # c\n  # e\n  d: 3}\nzz: 1\n"),
    ("v: {a: # c\n 2 # e\n, d: 3}\n", ".", &["-P"], "v:\n  a: 2 # c\n  # e\n  d: 3\n"),
    ("v: {a: # c\n 2 # e\n, d: 3}\n", ".v.a | line_comment", &[], "c\ne\n"),
    ("v: [a: # c\n 2 # e\n, d]\n", ".", &[], "v: [{a: 2, # c\n    # e\n}, d]\n"),
    ("v: [a: # c\n 2 # e\n, d]\n", ".", &["-P"], "v:\n  - a: 2 # c\n    # e\n  - d\n"),
    ("v: [[a: , # c\n], # e\n 2]\n", ".", &[], "v: [[{a: null}] # c\n  # e\n, 2]\n"),
    ("v: {a: [b: , # c\n], # e\n d: 1}\n", ".", &[], "v: {a: [{b: null}] # c\n  # e\n, d: 1}\n"),
    ("v: {a: , # c\n b, # e\n d: 1}\n", ".", &[], "v: {a: null, b: null, # c\n  # e\n  d: 1}\n"),
    ("v: {a: # c1\n, # c2\nb: 2}\n", ".", &[], "v: {a: null, b: 2, # c1\n  # c2\n}\n"),
    ("v: {a: # c1\n, # c2\nb: 2}\n", ".zz = 1", &[], "v: {a: null, b: 2, # c1\n  # c2\n}\nzz: 1\n"),
    ("v: {a: # c1\n, # c2\nb: 2}\n", ".", &["-P"], "v:\n  a:\n  b: 2 # c1\n  # c2\n"),
    ("v: {a: # c1\n, # c2\nb: 2}\n", ".", &["-I4"], "v: {a: null, b: 2, # c1\n    # c2\n}\n"),
    ("v: {a: # c1\n, # c2\nb: 2 # c3\n, d: 3}\n", ".", &[], "v: {a: null, b: 2, # c3\n  d: 3}\n"),
    ("v: {a: # c1\n, # c2\nb: # c3\n2, d: 3}\n", ".", &[], "v: {a: null, b: 2, # c3\n  d: 3}\n"),
    ("v: {a: # c1\n, # c2\nb: , # c3\nd: 4}\n", ".", &[], "v: {a: null, b: null, # c1\n  # c2\n  d: 4, # c3\n}\n"),
    ("v: {a: , # c1\nb: # c2\n, # c3\nd: 3}\n", ".", &[], "v: {a: null, b: null, # c1\n  d: 3, # c2\n  # c3\n}\n"),
    ("v: [a: # c1\n, # c2\nb]\n", ".", &[], "v: [{a: null}, b, # c1\n  # c2\n]\n"),
    ("v: [a: # c1\n, # c2\nb # c3\n, c]\n", ".", &[], "v: [{a: null}, b, # c1\n  # c2\n  # c3\n  c]\n"),
    ("v: [a: # c1\n, # c2\nb: 2]\n", ".", &[], "v: [{a: null}, {b: 2, # c1\n    # c2\n}]\n"),
    ("v: [a: # c1\n, # c2\nb: 2]\n", ".", &["-P"], "v:\n  - a:\n  - b: 2 # c1\n    # c2\n"),
    ("v: [[a: # c1\n, # c2\n], 2]\n", ".", &[], "v: [[{a: null}] # c1\n  # c2\n, 2]\n"),
    ("v: {a: # c1\n, # c2\n}\nw: 1\n", ".", &[], "v: {a: null} # c1\n\n# c2\nw: 1\n"),
    ("v: {a: # c1\n, # c2\n}\nw: 1\n", ".zz = 1", &[], "v: {a: null} # c1\n\n# c2\nw: 1\nzz: 1\n"),
    ("v: {a: # c1\n, # c2\n}\nw: 1\n", ".", &["-P"], "v:\n  a:\nw: 1 # c1\n\n# c2\n"),
    ("v: {a: # c1\n, # c2\n}\nw: 1\n", ".v", &[], "{a: null} # c1\n\n# c2\n"),
    ("v: {a: # c1\n, # c2\n}\nw: 1\n", "[.v]", &[], "- {a: null} # c1\n\n# c2\n"),
    ("v: [a\n# c1\n, # c2\nb # c3\n, c]\n", "[.v[1]]", &[], "# c1\n- b # c2\n\n# c3\n"),
    ("v: {a: # c1\n, # c2\n}\nw: 1\n", ".v | line_comment", &[], "c1\nc2\n"),
    ("a:\n  v: {x: # c1\n, # c2\n}\n  w: 1\n", ".", &[], "a:\n  v: {x: null} # c1\n  # c2\n  w: 1\n"),
    ("a:\n  v: {x: # c1\n, # c2\n}\n  w: 1\n", ".zz = 1", &[], "a:\n  v: {x: null} # c1\n  # c2\n  w: 1\nzz: 1\n"),
    ("- {a: # c1\n, # c2\n}\n- 2\n", ".", &[], "- {a: null} # c1\n\n# c2\n- 2\n"),
    ("a:\n  - {x: # c1\n, # c2\n}\n  - 2\n", ".", &[], "a:\n  - {x: null} # c1\n  # c2\n  - 2\n"),
    ("{a: # c1\n, # c2\n}\n", ".", &[], "{a: null} # c1\n\n# c2\n"),
];

/// Deferred comments kept ahead of a comment after a closing bracket, keyless flow-entry comments
/// on the key, and deferred comments held on the next mapping key rather than its value.
#[rustfmt::skip]
const CLOSING_AND_KEY_COMMENTS: &[Row] = &[
    // Deferred comment on a closing collection ahead of a comment after the closing bracket.
    ("v: {a: , # c\n  } # e\n", ".", &[], "v: {a: null} # c\n\n# e\n"),
    ("v: {a: , # c\n  } # e\n", ".zz = 1", &[], "v: {a: null} # c\n\n# e\nzz: 1\n"),
    ("v: {a: , # c\n  } # e\n", ".", &["-P"], "v:\n  a:\n"),
    ("v: {a: , # c\n  } # e\n", ".v", &[], "{a: null} # c\n\n# e\n"),
    ("v: {a: , # c\n  } # e\n", "[.v]", &[], "- {a: null} # c\n\n# e\n"),
    ("v: {a: , # c\n  } # e\n", ".v | line_comment", &[], "c\ne\n"),
    ("v: {a: , # c\n  } # e\n", ".", &["-o=json", "-I=0"], "{\"v\":{\"a\":null}}\n"),
    ("v: {a: , # c\n  } # e\nw: 1\n", ".", &[], "v: {a: null} # c\n\n# e\nw: 1\n"),
    ("v: {a: , # c\n  } # e\nw: 1\n", ".", &["-P"], "v:\n  a:\nw: 1 # c\n\n# e\n"),
    ("a:\n  v: {x: , # c\n  } # e\n  w: 1\n", ".", &[], "a:\n  v: {x: null} # c\n  # e\n  w: 1\n"),
    ("v: [a: , # c\n  ] # e\n", ".zz = 1", &[], "v: [{a: null}] # c\n\n# e\nzz: 1\n"),
    ("v: [a: , # c\n  ] # e\n", ".v | line_comment", &[], "c\ne\n"),
    ("v: [a\n# c1\n, # c2\n] # e\nw: 1\n", ".", &[], "v: [a] # c2\n\n# e\nw: 1\n"),
    ("v: [a\n# c1\n, # c2\n] # e\nw: 1\n", ".v | line_comment", &[], "c2\ne\n"),
    ("v: {a: # c1\n, # c2\n} # e\nw: 1\n", ".", &[], "v: {a: null} # c1\n\n# c2\n# e\nw: 1\n"),
    ("v: [[a: , # c\n] # e\n, 2]\n", ".", &[], "v: [[{a: null}] # c\n  # e\n, 2]\n"),
    ("v: {k: {a: , # c\n} # e\n, m: 1}\n", ".", &[], "v: {k: {a: null} # c\n  # e\n, m: 1}\n"),
    ("v: [a, b\n# f\n, # c\n# g\n] # end\nw: 1\n", ".", &[], "v: [a, b] # c\n\n# end\n# g\n\nw: 1\n"),
    ("- {a: , # c\n} # e\n- 2\n", ".", &[], "- {a: null} # c\n\n# e\n- 2\n"),
    // Keyless flow mapping / single-pair entries and explicit keys with line comments.
    ("v: {a # c\n, b}\n", ".", &[], "v: {a: null, # c\n  b: null}\n"),
    ("v: {a # c\n, b}\n", ".zz = 1", &[], "v: {a: null, # c\n  b: null}\nzz: 1\n"),
    ("v: {a # c\n, b}\n", ".", &["-P"], "v:\n  a: # c\n  b:\n"),
    ("v: {a # c\n, b}\n", ".v", &[], "{a: null, # c\n  b: null}\n"),
    ("v: {a # c\n, b}\n", ".v.a | key | line_comment", &[], "c\n"),
    ("v: {a # c\n, b}\n", ".v.a | line_comment", &[], "\n"),
    ("v: {a # c\n, b}\n", ".", &["-o=json", "-I=0"], "{\"v\":{\"a\":null,\"b\":null}}\n"),
    ("v: {a # c1\n, # c2\nb}\n", ".", &[], "v: {a: null, # c1\n  # c2\n  b: null}\n"),
    ("v: {a # c1\n, # c2\nb}\n", ".zz = 1", &[], "v: {a: null, # c1\n  # c2\n  b: null}\nzz: 1\n"),
    ("v: {a # c1\n, # c2\nb}\n", ".", &["-P"], "v:\n  a: # c1\n  # c2\n  b:\n"),
    ("v: {a # c1\n, # c2\nb}\n", ".", &["-I4"], "v: {a: null, # c1\n    # c2\n    b: null}\n"),
    ("v: {a # c1\n, # c2\nb}\n", ".v.a | key | line_comment", &[], "c1\nc2\n"),
    ("v: {a # c1\n, # c2\nb}\n", ".v.a | line_comment", &[], "\n"),
    ("v: {a # c1\n, # c2\nb}\n", ".v.a = 9", &[], "v: {a: 9, # c1\n  # c2\n  b: null}\n"),
    ("v: {a # c1\n, # c2\nb}\n", ".v.a = 9", &["-P"], "v:\n  a: 9 # c1\n  # c2\n  b:\n"),
    ("v: {a # c\n}\n", ".", &[], "v: {a: null, # c\n}\n"),
    ("v: {a\n, # c2\nb}\n", ".", &[], "v: {a: null, # c2\n  b: null}\n"),
    ("v: {a\n, # c2\nb}\n", ".v.a | key | line_comment", &[], "c2\n"),
    ("v: {a, # c\nb}\n", ".v.a | key | line_comment", &[], "c\n"),
    ("v: {a, # c\nb}\n", ".v.a | line_comment", &[], "\n"),
    ("v: {\"a\" # c1\n, # c2\nb}\n", ".", &[], "v: {\"a\": null, # c1\n  # c2\n  b: null}\n"),
    ("v: {a # c1\n  # c2\n, # c3\nb}\n", ".", &[], "v: {a: null, # c1\n  # c2\n  b: null, # c3\n}\n"),
    ("v: [? a # c\n, b]\n", ".", &[], "v: [{a: null, # c\n}, b]\n"),
    ("v: [? a # c1\n, # c2\nb]\n", ".", &[], "v: [{a: null, # c1\n    # c2\n}, b]\n"),
    ("v: [? a # c1\n, # c2\nb]\n", ".zz = 1", &[], "v: [{a: null, # c1\n    # c2\n}, b]\nzz: 1\n"),
    ("v: [? a # c1\n, # c2\nb]\n", ".", &["-P"], "v:\n  - a: # c1\n    # c2\n  - b\n"),
    ("v: [? a # c1\n, # c2\nb]\n", ".v[0].a | key | line_comment", &[], "c1\nc2\n"),
    ("v: {? a # c\n: 1, b: 2}\n", ".", &[], "v: {a: 1, # c\n  b: 2}\n"),
    ("v: {? a # c\n: 1, b: 2}\n", ".zz = 1", &[], "v: {a: 1, # c\n  b: 2}\nzz: 1\n"),
    ("v: {? a # c1\n: 1 # c2\n, b: 2}\n", ".", &["-P"], "v:\n  a: 1 # c2\n  b: 2 # c1\n"),
    // Deferred comment held on the next mapping key rather than its value.
    ("v: {a: , # c\n  b: 2}\n", ".v.b | key | line_comment", &[], "c\n"),
    ("v: {a: , # c\n  b: 2}\n", ".v.b | line_comment", &[], "\n"),
    ("v: {a: , # c\n  b: 2}\n", "[.. | line_comment]", &[], "- \"\"\n- \"\"\n- \"\"\n- \"\"\n"),
    ("v: {a: , # c\n  b: 2}\n", "{\"k\": .v.b}", &[], "k: 2\n"),
    ("v: {a: , # c\n  b: 2}\n", "[.v[]]", &[], "-\n- 2\n"),
    ("v: {a: , # c\n  b: 2}\n", ".zz = 1", &[], "v: {a: null, b: 2, # c\n}\nzz: 1\n"),
    ("v: {a: , # c\n  b: 2}\n", ".v.b = 9", &[], "v: {a: null, b: 9, # c\n}\n"),
    ("v: {a: , # c\n  b: 2}\n", "del(.v.b)", &[], "v: {a: null}\n"),
    ("v: {a: , # c\n  b: 2 # e\n  , d: 3}\n", ".", &[], "v: {a: null, b: 2, # e\n  d: 3}\n"),
    ("v: {a: , # c\n  b: 2 # e\n  , d: 3}\n", ".", &["-P"], "v:\n  a:\n  b: 2 # e\n  d: 3 # c\n"),
    ("v: {a: , # c\n  b: 2 # e\n  }\n", ".v.b | key | line_comment", &[], "c\n"),
    ("v: {a: , # c\n  b: 2 # e\n  }\n", ".v.b | line_comment", &[], "e\n"),
    ("v: {a: , # c\n  b: 2\n  , # e\n  d: 3}\n", ".", &["-P"], "v:\n  a:\n  b: 2 # e\n  d: 3 # c\n"),
    ("v: {a: # c1\n, # c2\nb: 2 # c3\n, d: 3}\n", ".", &["-P"], "v:\n  a:\n  b: 2 # c3\n  d: 3 # c1\n  # c2\n"),
    ("x: &z 5\nv: {a: , # c\n  b: *z}\n", ".", &[], "x: &z 5\nv: {a: null, b: *z, # c\n}\n"),
    ("x: &z 5\nv: {a: , # c\n  b: *z}\n", ".zz = 1", &[], "x: &z 5\nv: {a: null, b: *z, # c\n}\nzz: 1\n"),
    ("x: &z 5\nv: {a: , # c\n  b: *z}\n", ".", &["-P"], "x: &z 5\nv:\n  a:\n  b: *z\n"),
    ("x: &z 5\nv: {a: , # c\n  b: *z, d: 2}\n", ".", &["-P"], "x: &z 5\nv:\n  a:\n  b: *z\n  d: 2 # c\n"),
    ("x: &z [1]\nv: {a: , # c\n  b: *z}\n", ".", &[], "x: &z [1]\nv: {a: null, b: *z, # c\n}\n"),
    ("x: &z [1]\nv: {a: , # c\n  b: *z}\n", ".", &["-P"], "x: &z\n  - 1\nv:\n  a:\n  b: *z\n"),
    // Flow omits a key's comment before a collection value (ADR-0018 rule 4(a)); -P keeps it.
    ("v: {a: , # c\n  b: [1], d: 2}\n", ".", &[], "v: {a: null, b: [1], d: 2}\n"),
    ("v: {a: , # c\n  b: [1], d: 2}\n", ".zz = 1", &[], "v: {a: null, b: [1], d: 2}\nzz: 1\n"),
    ("v: {a: , # c\n  b: [1], d: 2}\n", ".", &["-P"], "v:\n  a:\n  b: # c\n    - 1\n  d: 2\n"),
    ("v: {a: , # c\n  b: [1] # e\n  , d: 2}\n", ".", &["-P"], "v:\n  a:\n  b: # c\n    - 1\n  d: 2 # e\n"),
    ("v: {a: , # c\n  b: [1]}\n", ".v.b | key | line_comment", &[], "c\n"),
    ("v: {a: , # c\n  b: , d: 2}\n", ".v.b | key | line_comment", &[], "c\n"),
    ("v: {a: , # c\n  b: , d: 2}\n", ".v.b | line_comment", &[], "\n"),
    ("v: {a: , # c\n  b # e\n  , d: 1}\n", ".", &[], "v: {a: null, b: null, # c\n  # e\n  d: 1}\n"),
    ("v: {a: , # c\n  b # e\n  , d: 1}\n", ".v.b | key | line_comment", &[], "c\ne\n"),
    ("v: [a: , # c\n  b: 2]\n", ".v[1].b | key | line_comment", &[], "c\n"),
    ("v: [a: , # c\n  b: 2]\n", ".v[1].b | line_comment", &[], "\n"),
    ("v: [a: , # c\n  ? b : 1]\n", ".", &[], "v: [{a: null}, {b: 1, # c\n}]\n"),
    ("v: [a: , # c\n  ? b : 1]\n", ".", &["-P"], "v:\n  - a:\n  - b: 1 # c\n"),
    ("v: [a: , # c\n  ? b]\n", ".", &[], "v: [{a: null}, {b: null, # c\n}]\n"),
    ("v: {? [x]\n, # kc\nd: 2}\n", ".", &[], "v: {? [x] : null, d: 2}\n"),
    ("v: {? [x]\n, # kc\nd: 2}\n", ".zz = 1", &[], "v: {? [x] : null, d: 2}\nzz: 1\n"),
    ("x: &z 5\nv: [a: , # c\n  b: *z, d: 2]\n", ".", &["-P"], "x: &z 5\nv:\n  - a:\n  - b: *z\n  - d: 2 # c\n"),
    ("v: {a: , # c\n  ? }\n", ".", &[], "v: {a: null, '': null} # c\n"),
    ("v: {a: , # c\n  ? , b: 1}\n", ".", &[], "v: {a: null, '': null, b: 1, # c\n}\n"),
    ("v: {a: , # c\n  ? : 1}\n", ".", &[], "v: {a: null, '': 1, # c\n}\n"),
    ("v: {a: , # c\n  ? [x] : 1, d: 2}\n", ".", &[], "v: {a: null, ? [x] : 1, d: 2}\n"),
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
fn test_explicit_flow_key_trailing_comma_foot_6334() -> Result<()> {
    check(EXPLICIT_KEY_FOOT)
}

#[test]
fn test_empty_value_ending_flow_collection_foot_6334() -> Result<()> {
    check(EMPTY_VALUE_END_FOOT)
}

#[test]
fn test_single_pair_colon_own_line_comments_6334() -> Result<()> {
    check(SINGLE_PAIR_COLON_COMMENTS)
}

#[test]
fn test_deferred_and_multi_line_flow_comments_6334() -> Result<()> {
    check(DEFERRED_AND_MULTI)
}

#[test]
fn test_closing_and_key_flow_comments_6334() -> Result<()> {
    check(CLOSING_AND_KEY_COMMENTS)
}
