//! #5003: `pick(...)` keeps what the document wrote about the nodes it keeps: their trailing
//! comments, flow style, quoting, anchors, tags and block-scalar header comments, their keys' own
//! quoting, and the document's head comment, as yq's does. The pick copies the document's nodes,
//! so nothing is reconstructed from the values.
//!
//! Every output is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// (document, filter, extra arguments, `yq` output).
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"a\"])", &[], "# head\na: x # ac\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"a\"])", &["-P"], "# head\na: x # ac\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"b\"])", &[], "# head\n# between\n\"b\": &anc [1, 2] # bc\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"b\"])", &["-P"], "# head\n# between\nb: &anc\n  - 1\n  - 2\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"c\"])", &[], "# head\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"c\"])", &["-P"], "# head\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"f\"])", &[], "# head\nf: | # fh\n  text\n# end\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"f\"])", &["-P"], "# head\nf: | # fh\n  text\n# end\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"f\",\"a\"])", &[], "# head\nf: | # fh\n  text\n# end\n\na: x # ac\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"f\",\"a\"])", &["-P"], "# head\nf: | # fh\n  text\n# end\n\na: x # ac\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"c\",\"a\"])", &[], "# head\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\na: x # ac\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"c\",\"a\"])", &["-P"], "# head\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\na: x # ac\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"other\"])", &[], "# head\n{}\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"other\"])", &["-P"], "# head\n{}\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"zz\"])", &[], "# head\n{}\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([\"zz\"])", &["-P"], "# head\n{}\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([])", &[], "# head\n{}\n"),
    ("# head\na: x # ac\n# between\n\"b\": &anc [1, 2] # bc\nc:\n  d: 1 # dc\n  e: 2\n  # foot-e\nf: |  # fh\n  text\n# end\n", "pick([])", &["-P"], "# head\n{}\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"a\"])", &[], "a: {x: 1, y: 2} # fc\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"a\"])", &["-P"], "a:\n  x: 1\n  y: 2\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"b\"])", &[], "b: [1, 2]\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"b\"])", &["-P"], "b:\n  - 1\n  - 2\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"c\"])", &[], "c: &k {z: 1}\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"c\"])", &["-P"], "c: &k\n  z: 1\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"f\"])", &[], "{}\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"f\"])", &["-P"], "{}\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"f\",\"a\"])", &[], "a: {x: 1, y: 2} # fc\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"f\",\"a\"])", &["-P"], "a:\n  x: 1\n  y: 2\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"c\",\"a\"])", &[], "c: &k {z: 1}\na: {x: 1, y: 2} # fc\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"c\",\"a\"])", &["-P"], "c: &k\n  z: 1\na:\n  x: 1\n  y: 2\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"other\"])", &[], "{}\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"other\"])", &["-P"], "{}\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"zz\"])", &[], "{}\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([\"zz\"])", &["-P"], "{}\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([])", &[], "{}\n"),
    ("a: {x: 1, y: 2} # fc\nb: [1, 2]\nc: &k {z: 1}\nd: *k\n", "pick([])", &["-P"], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"a\"])", &[], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"a\"])", &["-P"], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"b\"])", &[], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"b\"])", &["-P"], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"c\"])", &[], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"c\"])", &["-P"], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"f\"])", &[], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"f\"])", &["-P"], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"f\",\"a\"])", &[], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"f\",\"a\"])", &["-P"], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"c\",\"a\"])", &[], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"c\",\"a\"])", &["-P"], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"other\"])", &[], "other: !foo bar # t\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"other\"])", &["-P"], "other: !foo bar # t\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"zz\"])", &[], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([\"zz\"])", &["-P"], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([])", &[], "{}\n"),
    ("items:\n  - n: 1 # one\n    m: 2\n  - n: 3\nother: !foo bar # t\n", "pick([])", &["-P"], "{}\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"a\"])", &[], "a: # kc\n  x: 1\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"a\"])", &["-P"], "a: # kc\n  x: 1\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"b\"])", &[], "b: 2\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"b\"])", &["-P"], "b: 2\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"c\"])", &[], "{}\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"c\"])", &["-P"], "{}\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"f\"])", &[], "{}\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"f\"])", &["-P"], "{}\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"f\",\"a\"])", &[], "a: # kc\n  x: 1\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"f\",\"a\"])", &["-P"], "a: # kc\n  x: 1\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"c\",\"a\"])", &[], "a: # kc\n  x: 1\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"c\",\"a\"])", &["-P"], "a: # kc\n  x: 1\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"other\"])", &[], "{}\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"other\"])", &["-P"], "{}\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"zz\"])", &[], "{}\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([\"zz\"])", &["-P"], "{}\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([])", &[], "{}\n"),
    ("a: # kc\n  x: 1\nb: 2\n", "pick([])", &["-P"], "{}\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"a\"])", &[], "'a': !!str 1\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"a\"])", &["-P"], "a: \"1\"\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"b\"])", &[], "b: 2\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"b\"])", &["-P"], "b: 2\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"c\"])", &[], "c: !foo\n  d: 1\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"c\"])", &["-P"], "c: !foo\n  d: 1\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"f\"])", &[], "{}\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"f\"])", &["-P"], "{}\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"f\",\"a\"])", &[], "'a': !!str 1\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"f\",\"a\"])", &["-P"], "a: \"1\"\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"c\",\"a\"])", &[], "c: !foo\n  d: 1\n'a': !!str 1\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"c\",\"a\"])", &["-P"], "c: !foo\n  d: 1\na: \"1\"\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"other\"])", &[], "{}\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"other\"])", &["-P"], "{}\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"zz\"])", &[], "{}\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([\"zz\"])", &["-P"], "{}\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([])", &[], "{}\n"),
    ("'a': !!str 1\n? b\n: 2\nc: !foo\n  d: 1\n", "pick([])", &["-P"], "{}\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"a\"])", &[], "a: 1\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"a\"])", &["-P"], "a: 1\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"b\"])", &[], "b: 2\n# trailing\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"b\"])", &["-P"], "b: 2\n# trailing\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"c\"])", &[], "{}\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"c\"])", &["-P"], "{}\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"f\"])", &[], "{}\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"f\"])", &["-P"], "{}\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"f\",\"a\"])", &[], "a: 1\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"f\",\"a\"])", &["-P"], "a: 1\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"c\",\"a\"])", &[], "a: 1\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"c\",\"a\"])", &["-P"], "a: 1\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"other\"])", &[], "{}\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"other\"])", &["-P"], "{}\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"zz\"])", &[], "{}\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([\"zz\"])", &["-P"], "{}\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([])", &[], "{}\n"),
    ("a: 1\nb: 2\n# trailing\n", "pick([])", &["-P"], "{}\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"a\"])", &[], "a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"a\"])", &["-P"], "a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"b\"])", &[], "{}\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"b\"])", &["-P"], "{}\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"c\"])", &[], "{}\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"c\"])", &["-P"], "{}\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"f\"])", &[], "f: 4\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"f\"])", &["-P"], "f: 4\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"f\",\"a\"])", &[], "f: 4\na:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"f\",\"a\"])", &["-P"], "f: 4\na:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"c\",\"a\"])", &[], "a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"c\",\"a\"])", &["-P"], "a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"other\"])", &[], "{}\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"other\"])", &["-P"], "{}\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"zz\"])", &[], "{}\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([\"zz\"])", &["-P"], "{}\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([])", &[], "{}\n"),
    ("a:\n  b:\n    c: 1 # cc\n    d: 2\n  e: 3\nf: 4\n", "pick([])", &["-P"], "{}\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"a\"])", &[], "a: 1\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"a\"])", &["-P"], "a: 1\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"b\"])", &[], "b: 2\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"b\"])", &["-P"], "b: 2\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"c\"])", &[], "c: 3\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"c\"])", &["-P"], "c: 3\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"f\"])", &[], "{}\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"f\"])", &["-P"], "{}\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"f\",\"a\"])", &[], "a: 1\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"f\",\"a\"])", &["-P"], "a: 1\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"c\",\"a\"])", &[], "c: 3\na: 1\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"c\",\"a\"])", &["-P"], "c: 3\na: 1\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"other\"])", &[], "{}\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"other\"])", &["-P"], "{}\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"zz\"])", &[], "{}\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([\"zz\"])", &["-P"], "{}\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([])", &[], "{}\n"),
    ("a: 1\nb: 2\nc: 3\n", "pick([])", &["-P"], "{}\n"),
    ("- a: 1 # x\n  b: 2\n- a: 3 # z\n  b: 4\n", "pick([0])", &[], "- a: 1 # x\n  b: 2\n"),
    ("- a: 1 # x\n  b: 2\n- a: 3 # z\n  b: 4\n", "pick([0])", &["-P"], "- a: 1 # x\n  b: 2\n"),
    ("- a: 1 # x\n  b: 2\n- a: 3 # z\n  b: 4\n", "pick([1])", &[], "- a: 3 # z\n  b: 4\n"),
    ("- a: 1 # x\n  b: 2\n- a: 3 # z\n  b: 4\n", "pick([1])", &["-P"], "- a: 3 # z\n  b: 4\n"),
    ("- a: 1 # x\n  b: 2\n- a: 3 # z\n  b: 4\n", "pick([1,0])", &[], "- a: 3 # z\n  b: 4\n- a: 1 # x\n  b: 2\n"),
    ("- a: 1 # x\n  b: 2\n- a: 3 # z\n  b: 4\n", "pick([1,0])", &["-P"], "- a: 3 # z\n  b: 4\n- a: 1 # x\n  b: 2\n"),
    ("- a: 1 # x\n  b: 2\n- a: 3 # z\n  b: 4\n", "pick([5])", &[], "[]\n"),
    ("- a: 1 # x\n  b: 2\n- a: 3 # z\n  b: 4\n", "pick([5])", &["-P"], "[]\n"),
    ("- a: 1 # x\n  b: 2\n- a: 3 # z\n  b: 4\n", "pick([])", &[], "[]\n"),
    ("- a: 1 # x\n  b: 2\n- a: 3 # z\n  b: 4\n", "pick([])", &["-P"], "[]\n"),
    ("- 1 # x\n- 1 # y\n- 2\n", "pick([0])", &[], "- 1 # x\n"),
    ("- 1 # x\n- 1 # y\n- 2\n", "pick([0])", &["-P"], "- 1 # x\n"),
    ("- 1 # x\n- 1 # y\n- 2\n", "pick([1])", &[], "- 1 # y\n"),
    ("- 1 # x\n- 1 # y\n- 2\n", "pick([1])", &["-P"], "- 1 # y\n"),
    ("- 1 # x\n- 1 # y\n- 2\n", "pick([2,0])", &[], "- 2\n- 1 # x\n"),
    ("- 1 # x\n- 1 # y\n- 2\n", "pick([2,0])", &["-P"], "- 2\n- 1 # x\n"),
    ("- 1 # x\n- 1 # y\n- 2\n", "pick([2])", &[], "- 2\n"),
    ("- 1 # x\n- 1 # y\n- 2\n", "pick([2])", &["-P"], "- 2\n"),
    ("[a, b, c] # t\n", "pick([0])", &[], "[a] # t\n"),
    ("[a, b, c] # t\n", "pick([0])", &["-P"], "- a\n"),
    ("[a, b, c] # t\n", "pick([2,0])", &[], "[c, a] # t\n"),
    ("[a, b, c] # t\n", "pick([2,0])", &["-P"], "- c\n- a\n"),
    ("[a, b, c] # t\n", "pick([1,1])", &[], "[b, b] # t\n"),
    ("[a, b, c] # t\n", "pick([1,1])", &["-P"], "- b\n- b\n"),
    ("---\n# h\na: 1\nb:\n  x: 1\n", "pick([\"a\"])", &[], "---\n# h\na: 1\n"),
    ("---\n# h\na: 1\nb:\n  x: 1\n", "pick([\"a\"])", &["-P"], "---\n# h\na: 1\n"),
];

#[test]
fn test_5003_a_pick_keeps_the_presentation_of_what_it_keeps() -> Result<()> {
    for (input, filter, args, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(code, 0, "{filter} {args:?} on {input:?}");
        assert_eq!(&out, want, "{filter} {args:?} on {input:?}");
    }
    Ok(())
}

/// The value is the same with or without the presentation.
#[test]
fn test_5003_b_json_output_is_unchanged() -> Result<()> {
    let (out, code) = run_yq_stdin("pick([\"a\"])", "a: x # ac\nb: 2\n", &["-o=json", "-I=0"])?;
    assert_eq!((out.as_str(), code), ("{\"a\":\"x\"}\n", 0));
    Ok(())
}

/// Shapes where this tool still differs from yq, pinned so a change is seen
/// (`docs/compliance/yq/limitations.md`): a key listed twice is printed twice as in yq (#8262), but
/// without the comments yq keeps on both.
#[test]
fn test_5003_c_recorded_differences() -> Result<()> {
    for (input, filter, want) in [
        ("a: 1 # x\nb: 2\n", "pick([\"a\", \"a\"])", "a: 1\na: 1\n"),
        (
            "x: &x {k: 1}\nc:\n  <<: *x\n  z: 2\n",
            "pick([\"c\"])",
            "c:\n  k: 1\n  z: 2\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(code, 0, "{filter} on {input:?}");
        assert_eq!(out, want, "{filter} on {input:?}");
    }
    Ok(())
}

/// Past 1 MiB the whole-document replay is skipped (so document-level `# head` and key quoting are
/// not replayed), while O(1) ADR-0030 source handles still preserve each kept value's presentation
/// (`# ac`) without converting the whole document.
#[test]
fn test_5003_d_a_document_past_the_replay_bound_keeps_value_presentation_without_full_replay(
) -> Result<()> {
    let padding = "pad: xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n"
        .repeat(13_000);
    let input = format!("# head\n\"a\": x # ac\n{padding}");
    assert!(input.len() > 1 << 20);
    let (out, code) = run_yq_stdin("pick([\"a\"])", &input, &[])?;
    assert_eq!((out.as_str(), code), ("a: x # ac\n", 0));
    let small = format!(
        "# head\n\"a\": x # ac\n{}",
        &padding[..padding.len() / 13_000 * 10]
    );
    let (out, code) = run_yq_stdin("pick([\"a\"])", &small, &[])?;
    assert_eq!((out.as_str(), code), ("# head\n\"a\": x # ac\n", 0));
    Ok(())
}

const DOC: &str = "a: | # c\n  x\nb: 2\n";
const DOC_NESTED: &str = "a:\n  x: | # c\n    hi\nb: 2\n";
const SEQ: &str = "- | # c1\n  x\n- |+ # c2\n  y\n\n";

/// #5003: `pick(...)` and `omit(...)` inside larger filters (array/object constructions, variable
/// bindings, pipes, `map`, `--eval-all`, chained picks across the reindex bridge, assignments, and
/// updates) preserve block-scalar header comments and node presentation, as do the original #5003
/// variable, `*d`, slice, and root shapes. Every output is captured live from yq v4.53.3.
#[rustfmt::skip]
const NESTED_ROWS: &[(&str, &str, &[&str], &str)] = &[
    // Core #5003 nested pick on mapping with block-scalar header comment.
    (DOC, "[pick([\"a\"])]", &[], "- a: | # c\n    x\n"),
    (DOC, "{\"k\": pick([\"a\"])}", &[], "k:\n  a: | # c\n    x\n"),
    (DOC, "pick([\"a\"]) as $p | [$p]", &[], "- a: | # c\n    x\n"),
    (DOC, "pick([\"a\"]) as $p | {\"z\": $p}", &[], "z:\n  a: | # c\n    x\n"),
    (DOC, "[pick([\"a\"])] | .[0]", &[], "a: | # c\n  x\n"),
    (DOC_NESTED, "[pick([\"a\"]) | .a]", &[], "- x: | # c\n    hi\n"),
    (DOC_NESTED, "pick([\"a\"]) | [.a]", &[], "- x: | # c\n    hi\n"),
    (DOC_NESTED, "[pick([\"a\"])] | [.[0].a]", &[], "- x: | # c\n    hi\n"),
    (DOC, "[pick([\"a\"]) | to_entries]", &[], "- - key: a\n    value: | # c\n      x\n"),
    (DOC, "pick([\"a\"]) | with_entries(.)", &[], "a: | # c\n  x\n"),
    (DOC, "[pick([\"b\"])]", &[], "- b: 2\n"),
    (DOC, "[pick([])]", &[], "- {}\n"),
    (DOC, "[pick([\"z\", \"a\"])]", &[], "- a: | # c\n    x\n"),
    (DOC, "[select(.b == 2) | pick([\"a\"])]", &[], "- a: | # c\n    x\n"),
    (DOC, "[omit([\"b\"])]", &[], "- a: | # c\n    x\n"),
    (DOC, "[pick([\"a\"])]", &["-P"], "- a: | # c\n    x\n"),
    (DOC, "[pick([\"a\"])]", &["-o=json", "-I=0"], "[{\"a\":\"x\\n\"}]\n"),
    (DOC, "[pick([\"a\"])]", &["ea"], "- a: | # c\n    x\n"),
    // Multiple block-scalar styles, commas, nested mapping, `map(pick(...))`, anchors & tags.
    ("a: | # c1\n  x\nb: >- # c2\n  y\nc: |+ # c3\n  z\n\nd: 4\n", "[pick([\"c\", \"b\", \"a\"])]", &[], "- c: |+ # c3\n    z\n\n  b: >- # c2\n    y\n  a: | # c1\n    x\n"),
    ("a: | # c1\n  x\nb: |- # c2\n  y\n", "pick([\"a\"]), pick([\"b\"])", &[], "a: | # c1\n  x\nb: |- # c2\n  y\n"),
    ("outer:\n  a: | # c\n    x\n  b: 2\n", "[.outer | pick([\"a\"])]", &[], "- a: | # c\n    x\n"),
    ("- a: | # c1\n    x\n  b: 1\n- a: >- # c2\n    y\n  b: 2\n", "map(pick([\"a\"]))", &[], "- a: | # c1\n    x\n- a: >- # c2\n    y\n"),
    ("a: &anc !foo | # c\n  x\nb: *anc\n", "[pick([\"a\", \"b\"])]", &[], "- a: &anc !foo | # c\n    x\n  b: *anc\n"),
    // Chained `pick` and `omit` across the reindex bridge (leading/trailing/none/present handles).
    ("a: | # c\n  x\nb: 2\nc: 3\n", "pick([\"a\", \"b\"]) | [pick([\"a\"])]", &[], "- a: | # c\n    x\n"),
    (DOC, "{\"z\": 1, \"a\": .a} | [pick([\"z\", \"a\"])]", &[], "- z: 1\n  a: | # c\n    x\n"),
    (DOC, "{\"a\": .a, \"z\": 1} | [pick([\"a\", \"z\"])]", &[], "- a: | # c\n    x\n  z: 1\n"),
    ("a: 1\nb: 2\n", "{\"z\": 1} | [pick([\"z\"])]", &[], "- z: 1\n"),
    ("a: | # c\n  x\nb: 2\nc: 3\n", "omit([\"c\"]) | [omit([\"b\"])]", &[], "- a: | # c\n    x\n"),
    (DOC, "[pick([\"a\", \"a\"])]", &["-o=json", "-I=0"], "[{\"a\":\"x\\n\",\"a\":\"x\\n\"}]\n"),
    // Sequence `pick` and `omit` inside constructions, with literal, lazy, cursor, and bridged inputs.
    (SEQ, "[pick([0])]", &[], "- - | # c1\n    x\n"),
    (SEQ, "[pick([1, 0])]", &[], "- - |+ # c2\n    y\n\n  - | # c1\n    x\n"),
    (SEQ, "{\"s\": pick([0])}", &[], "s:\n  - | # c1\n    x\n"),
    (SEQ, "[pick([(length - 1)])]", &[], "- - |+ # c2\n    y\n\n"),
    ("- [1]\n- | # c1\n  x\n", "[pick(.[0])]", &[], "- - | # c1\n    x\n"),
    ("- | # c1\n  x\n", "[pick(1)]", &[], "- []\n"),
    ("- | # c1\n  x\n", "[pick(select(false))]", &[], "- []\n"),
    (SEQ, "pick([0, 1]) | [pick([1])]", &[], "- - |+ # c2\n    y\n\n"),
    (SEQ, "pick([0, 1]) | [omit([0])]", &[], "- - |+ # c2\n    y\n\n"),
    (SEQ, "[omit([0])]", &[], "- - |+ # c2\n    y\n\n"),
    ("- x\n- y\n", "[pick([file_index])]", &[], "- - x\n"),
    // Assignments and updates with `pick`.
    (DOC, ".b = pick([\"a\"])", &[], "a: | # c\n  x\nb:\n  a: | # c\n    x\n"),
    ("# head\n\"a\": | # c\n  x\nb: 2\n", ".c = pick([\"a\"])", &[], "# head\n\"a\": | # c\n  x\nb: 2\nc:\n  \"a\": | # c\n    x\n"),
    ("# head\na: | # c\n  x\nb: 2\n", ".c = [pick([\"a\"])]", &[], "# head\na: | # c\n  x\nb: 2\nc:\n  - a: | # c\n      x\n"),
    ("---\n# head\na: | # c\n  x\nb: 2\n", ".c = [pick([\"a\"])]", &[], "---\n# head\na: | # c\n  x\nb: 2\nc:\n  - a: | # c\n      x\n"),
    ("---\n# head\na: | # c\n  x\nb: 2\n", ".c = {\"k\": pick([\"a\"])}", &[], "---\n# head\na: | # c\n  x\nb: 2\nc:\n  k:\n    a: | # c\n      x\n"),
    ("m:\n  a: | # c\n    x\n  b: 2\n", ".n = (.m | pick([\"a\"]))", &[], "m:\n  a: | # c\n    x\n  b: 2\nn:\n  a: | # c\n    x\n"),
    ("a:\n  - | # c1\n    x\n  - |+ # c2\n    y\n\n", ".b = (.a | pick([1]))", &[], "a:\n  - | # c1\n    x\n  - |+ # c2\n    y\n\nb:\n  - |+ # c2\n    y\n\n"),
    ("m:\n  a: 1\n  b: | # c\n    x\n", ".m |= pick([\"b\"])", &[], "m:\n  b: | # c\n    x\n"),
    ("m:\n  - y\n  - | # c\n    x\n", ".m |= pick([1])", &[], "m:\n  - | # c\n    x\n"),
    ("# head\na: | # c\n  x\nb: 2\n", ". |= pick([\"a\"])", &[], "# head\na: | # c\n  x\n"),
    ("m: {a: 1, b: 2} # mc\n", ".m |= pick([\"b\"])", &[], "m: {b: 2} # mc\n"),
    // Original #5003 rows (variable copy, `*d` recursive merge, slice, root block scalar).
    ("a: | # c\n  x\n", ". as $v | {\"z\": $v}", &[], "z:\n  a: | # c\n    x\n"),
    ("a: | # c\n  x\nb: 1\n", ". *d {\"a\": \"n\"}", &[], "a: |- # c\n  n\nb: 1\n"),
    ("- | # c\n  x\n- y\n", ".[0:1]", &[], "- | # c\n  x\n"),
    ("| # c\n  x\n", "[.]", &[], "- | # c\n  x\n"),
];

#[test]
fn test_5003_e_nested_pick_and_block_header_comments_keep_presentation() -> Result<()> {
    for (input, filter, args, want) in NESTED_ROWS {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(code, 0, "{filter} {args:?} on {input:?}");
        assert_eq!(&out, want, "{filter} {args:?} on {input:?}");
    }
    // Long plain sequence (> PER_NODE_PRESENTATION_MAX) takes the unstamped fast path.
    let plain_seq = "- x\n".repeat(70);
    let want_plain = format!("- - x\n{}", "  - x\n".repeat(69));
    let (out, code) = run_yq_stdin("[omit([99])]", &plain_seq, &[])?;
    assert_eq!((out.as_str(), code), (want_plain.as_str(), 0));
    // Scalar and unexploded-alias `pick` still refuse in YAML mode (fallback to bridge).
    for (input, filter) in [
        ("5\n", "pick([\"a\"])"),
        ("a: &a [1, 2]\nb: *a\n", "[.b | pick([0])]"),
    ] {
        let (_, code) = run_yq_stdin(filter, input, &[])?;
        assert_ne!(code, 0, "{filter} on {input:?}");
    }
    Ok(())
}
