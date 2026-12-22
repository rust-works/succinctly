//! #9045: a sequence item copied to a mapping value keeps its own head and foot comments on
//! the value node (`value_head`/`value_foot`), without disturbing the target key's comments.
//! Every expected output was captured live from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const SCALARS: &str = "a:\n  # one\n  - 'x' # lx\n  # two\n  - 2\n";
const MAPPINGS: &str = "a:\n  # one\n  - k: 1\n  # foot\n  - k: 2\n";
const FOOT: &str = "a:\n  - x\n  # fx\nb: 1\n";
const BOTH_KEY: &str = "a:\n  # hx\n  - x # lx\n  # fx\n\n  - y\n# hb\nb: 1 # lb\n# fb\n\nd: 9\n";
const ROOT_SEQ: &str = "a:\n  # hx\n  - [1, 2]\n  # fx\n";
const DOC_HEAD_SEQ: &str = "# doc_head\na:\n  # hx\n  - [1, 2]\n  # fx\n";
const DOC_HEAD_SCALAR: &str = "# doc_head\na:\n  # hx\n  - 'x'\n  # fx\n";

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}

fn check_args(rows: &[(&str, &[&str], &str, &str)]) -> Result<()> {
    for &(doc, args, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{args:?} {filter}");
    }
    Ok(())
}

#[test]
fn test_9045_copied_item_head_and_foot_on_mapping_value() -> Result<()> {
    check(&[
        (SCALARS, ".c = .a[0]", "a:\n  # one\n  - 'x' # lx\n  # two\n  - 2\nc: 'x' # lx\n# one\n"),
        ("a:\n  # one\n  - 'x' # lx\nb: 1\n# hd\nd: 9\n", ".b = .a[0]", "a:\n  # one\n  - 'x' # lx\nb: 'x' # lx\n# hd\nd: 9\n"),
        ("a:\n  # h1\n\n  # h2\n  - x\nm:\n  b: 1\n  d: 9\n", ".m.b = .a[0]", "a:\n  # h1\n\n  # h2\n  - x\nm:\n  b: x\n  # h1\n\n  # h2\n  d: 9\n"),
        (MAPPINGS, ".c = .a[1]", "a:\n  # one\n  - k: 1\n  # foot\n  - k: 2\nc:\n  # foot\n  k: 2\n"),
        ("a:\n  # one\n  - # hk\n    k: 1\n", ".c = .a[0]", "a:\n  # one\n  - # hk\n    k: 1\nc:\n  # hk\n  k: 1\n"),
        ("a:\n  # one\n  - - 1\n    - 2\n", ".c = .a[0]", "a:\n  # one\n  - - 1\n    - 2\nc:\n  # one\n  - 1\n  - 2\n"),
        ("a:\n  # hx\n  - k: 1\nf: {b: 1, d: 2}\n", ".f.b = .a[0]", "a:\n  # hx\n  - k: 1\nf: {b: {\n    # hx\n    k: 1}, d: 2}\n"),
        (FOOT, ".b = .a[0]", "a:\n  - x\n  # fx\nb: x\n# fx\n"),
        ("a:\n  # hx\n  - x\n  # fx\n\n  - y\nm:\n  b: 1\n  d: 9\n", ".m.b = .a[0]", "a:\n  # hx\n  - x\n  # fx\n\n  - y\nm:\n  b: x\n  # fx\n\n  # hx\n  d: 9\n"),
        ("a:\n  # hx\n  - x\n  # fx\n\n  - y\n# hb\nb: 1\n# fb\n\n# hd\nd: 9\n", ".b = .a[0]", "a:\n  # hx\n  - x\n  # fx\n\n  - y\n# hb\nb: x\n# fx\n\n# fb\n\n# hd\nd: 9\n"),
        ("a:\n  # hx\n  - |\n    l1\n    l2\n  # fx\n\n  - y\n", ".c = .a[0]", "a:\n  # hx\n  - |\n    l1\n    l2\n  # fx\n\n  - y\nc: |\n  l1\n  l2\n# fx\n\n# hx\n"),
        ("a:\n  # hx\n  - {k: 1}\n  # fx\n\n  - y\nb: 1\nd: 9\n", ".b = .a[0]", "a:\n  # hx\n  - {k: 1,}\n  # fx\n\n  - y\nb: {\n  # hx\n  k: 1,}\n# fx\n\nd: 9\n"),
        ("a:\n  - {k: 1, # ic\n  }\n  # fx\n\n  - y\n", ".c = .a[0]", "a:\n  - {k: 1, # ic\n}\n  # fx\n\n  - y\nc: {k: 1, # ic\n}\n# fx\n"),
        ("a:\n  # hx\n  - {}\n  # fx\n\n  - y\nb: 1\nd: 9\n", ".b = .a[0]", "a:\n  # hx\n  - {}\n  # fx\n\n  - y\nb: {\n  # hx\n}\n# fx\n\nd: 9\n"),
        ("a:\n  # hx\n  - [1, 2]\n  # fx\n\n  - y\nb: 1\nd: 9\n", ".b = .a[0]", "a:\n  # hx\n  - [1, 2]\n  # fx\n\n  - y\nb: [\n  # hx\n  1, 2]\n# fx\n\nd: 9\n"),
        ("a:\n  # hx\n  - []\n  # fx\n\n  - y\nb: 1\nd: 9\n", ".b = .a[0]", "a:\n  # hx\n  - []\n  # fx\n\n  - y\nb: []\n# fx\n\n# hx\nd: 9\n"),
        ("a:\n  # hx\n  - {k: 1}\n  # fx\n", ".c = .a[0] | .c style=\"\"", "a:\n  # hx\n  - {k: 1,}\n  # fx\nc:\n  # hx\n  k: 1\n\n# fx\n"),
        ("a:\n  # hx\n  - {k: 1}\n  # fx\nb: 1\n# fb\n", ".b = .a[0] | .b style=\"\"", "a:\n  # hx\n  - {k: 1,}\n  # fx\nb:\n  # hx\n  k: 1\n# fb\n\n# fx\n"),
        ("a:\n  # hx\n  - {k: 1}\n  # fx\n# hb\nb: 1\n# fb\n\nd: 9\ne: 10\n", ".b = .a[0] | .b style=\"\"", "a:\n  # hx\n  - {k: 1,}\n  # fx\n# hb\nb:\n  # hx\n  k: 1\n# fb\n\nd: 9\n# fx\n\ne: 10\n"),
        ("a:\n  # hx\n  - {k: 1}\n  # fx\nm:\n  b: 1\n  d: 9\n  e: 10\nz: 0\n", ".m.b = .a[0] | .m.b style=\"\"", "a:\n  # hx\n  - {k: 1,}\n  # fx\nm:\n  b:\n    # hx\n    k: 1\n  d: 9\n  # fx\n\n  e: 10\nz: 0\n"),
        ("a:\n  # hx\n  - {k: 1}\n  # fx\nb: 1\nd:\n  p: 1\ne: 10\n", ".b = .a[0] | .b style=\"\"", "a:\n  # hx\n  - {k: 1,}\n  # fx\nb:\n  # hx\n  k: 1\nd:\n# fx\n  p: 1\ne: 10\n"),
        ("x: &x [1]\na:\n  # ha\n  - *x\n  # fa\n\n  - 2\n", ".c = .a[0]", "x: &x [1]\na:\n  # ha\n  - *x\n  # fa\n\n  - 2\nc: *x\n# fa\n\n# ha\n"),
        (SCALARS, ".c = .a[0] | .a[0] = .c", "a:\n  # one\n  - 'x' # lx\n  # two\n  - 2\nc: 'x' # lx\n# one\n"),
        (MAPPINGS, ".c = .a[1] | .a[1] = .c", "a:\n  # one\n  - k: 1\n  # foot\n  - k: 2\nc:\n  # foot\n  k: 2\n"),
        ("a:\n  - x\n  # fx\n\n  - y\n", ".c = .a[0] | .a[1] = .c", "a:\n  - x\n  # fx\n\n  - x\n  # fx\nc: x\n# fx\n"),
        ("a:\n  # hx\n  - x\n  # fx\n\n  - y\n", ".c = .a[0] | .d = .c", "a:\n  # hx\n  - x\n  # fx\n\n  - y\nc: x\n# fx\n\n# hx\nd: x\n# fx\n\n# hx\n"),
        ("a:\n  # one\n  - x\n  - y\n", ".c = (.a[0], .a[1])", "a:\n  # one\n  - x\n  - y\nc: y\n# one\n"),
        ("a:\n  - 1\n  # last\n  - 2\n  # flast\n", ".c += .a[-1]", "a:\n  - 1\n  # last\n  - 2\n  # flast\nc: 2\n# flast\n\n# last\n"),
        ("a:\n  # hx\n  - [1, 2]\n  # fx\n\n  - y\n", ".c = .a[0] | .c", "# hx\n[1, 2]\n# fx\n"),
        (ROOT_SEQ, ". = .a[0] | . head_comment = \"\"", "[1, 2]\n# fx\n"),
        (ROOT_SEQ, ". = .a[0] | . foot_comment = \"\"", "# hx\n[1, 2]\n"),
        (ROOT_SEQ, ". = .a[0] | . comments = \"\"", "[1, 2]\n"),
        (DOC_HEAD_SEQ, ". = .a[0]", "# doc_head\n# hx\n[1, 2]\n# fx\n"),
        (DOC_HEAD_SEQ, ". = .a[0] | . head_comment = \"\"", "[1, 2]\n# fx\n"),
        (DOC_HEAD_SCALAR, ". = .a[0]", "# doc_head\nx\n"),
        ("a:\n  # hx\n  - x\n  # fx\n", ".c = .a[0] | .c head_comment = \"\"", "a:\n  # hx\n  - x\n  # fx\nc: x\n# fx\n"),
        (BOTH_KEY, ".b = .a[0]", "a:\n  # hx\n  - x # lx\n  # fx\n\n  - y\n# hb\nb: x # lx\n# fx\n\n# fb\n\n# hx\nd: 9\n"),
        (BOTH_KEY, ".b = .a[0] | .b comments = \"\"", "a:\n  # hx\n  - x # lx\n  # fx\n\n  - y\n# hb\nb: x\n# fb\n\nd: 9\n"),
        (BOTH_KEY, ".b = .a[0] | .b head_comment = \"\"", "a:\n  # hx\n  - x # lx\n  # fx\n\n  - y\n# hb\nb: x # lx\n# fx\n\n# fb\n\nd: 9\n"),
        (BOTH_KEY, ".b = .a[0] | .b foot_comment = \"\"", "a:\n  # hx\n  - x # lx\n  # fx\n\n  - y\n# hb\nb: x # lx\n# fb\n\n# hx\nd: 9\n"),
        (FOOT, ".b = .a[0] | .b foot_comment = \"\"", "a:\n  - x\n  # fx\nb: x\n"),
        (BOTH_KEY, ".b = .a[0] | (.b | key) comments = \"\"", "a:\n  # hx\n  - x # lx\n  # fx\n\n  - y\nb: x # lx\n# fx\n\n# hx\nd: 9\n"),
        ("a:\n  # hx\n  - x # lx\n  # fx\n\n  - y\n", ".c = .a[0] | ... comments = \"\"", "a:\n  - x\n  - y\nc: x\n"),
    ])
}

#[test]
fn test_9045_copied_item_comments_in_flags_and_formats() -> Result<()> {
    check_args(&[
        (DOC_HEAD_SEQ, &["--header-preprocess=false"], ". = .a[0]", "# hx\n[1, 2]\n# fx\n"),
        (DOC_HEAD_SCALAR, &["--unwrapScalar=false"], ". = .a[0]", "# doc_head\n# hx\n'x'\n# fx\n"),
        ("a:\n  # hx\n  - x\n  # fx\n\n  - y\n", &["--unwrapScalar=false"], ".c = .a[0] | .c", "# hx\nx\n# fx\n"),
        (SCALARS, &["-o=props"], ".c = .a[0]", "# one lx\na.0 = x\n\n# two\na.1 = 2\n\n# one lx\nc = x\n"),
        (MAPPINGS, &["-o=props"], ".c = .a[1]", "a.0.k = 1\na.1.k = 2\nc.k = 2\n"),
        (FOOT, &["-o=props"], ".b = .a[0]", "a.0 = x\nb = x\n"),
        (SCALARS, &["-o=kyaml"], ".c = .a[0]", "{\n  a: [\n    # one\n    \"x\", # lx\n    # two\n    2,\n  ],\n  # one\n  c: \"x\", # lx\n}\n"),
        (MAPPINGS, &["-o=kyaml"], ".c = .a[1]", "{\n  a: [\n    # one\n    {\n      k: 1,\n    },\n    # foot\n    {\n      k: 2,\n    },\n  ],\n  # foot\n  c: {\n    k: 2,\n  },\n}\n"),
        (BOTH_KEY, &["-o=kyaml"], ".b = .a[0]", "{\n  a: [\n    # hx\n    \"x\", # lx\n    # fx\n    \"y\",\n  ],\n  # hb\n  # hx\n  b: \"x\", # lx\n  # fx\n  d: 9,\n}\n"),
        (ROOT_SEQ, &["-o=kyaml"], ". = .a[0]", "# hx\n[\n  1,\n  2,\n]\n# fx\n"),
        (ROOT_SEQ, &["-o=kyaml"], ". = .a[0] | . comments = \"\"", "[\n  1,\n  2,\n]\n"),
        (DOC_HEAD_SEQ, &["-o=kyaml"], ". = .a[0]", "# doc_head\n# hx\n[\n  1,\n  2,\n]\n# fx\n"),
        ("a:\n  # hx\n  - {k: 1}\n  # fx\n\n  - y\n", &["-o=xml"], ".c = .a[0]", "<a><!-- hx -->\n  <k>1</k>\n</a><!-- fx -->\n<a>y</a>\n<c><!-- hx -->\n  <k>1</k>\n</c><!-- fx -->\n"),
        (FOOT, &["-o=xml"], ".b = .a[0]", "<a>x</a><!-- fx -->\n<b>x</b><!-- fx -->\n"),
        ("a:\n  # one\n  - 'x' # lx\n", &["-o=toml"], ".c = .a[0]", "a = [\n  # one\n  \"x\",\n]\n# one\nc = \"x\"  # lx\n"),
    ])
}
