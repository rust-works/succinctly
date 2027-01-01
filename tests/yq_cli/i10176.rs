//! #10176: clearing the comments under a path (`with(.x; ... comments="")`) clears those of the keys
//! below it too. Every expected output was captured live from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "# top\nx: # lx\n  # one\n  a: 1 # two\n  # fa\n\n  # three\n  b:\n    # c\n    - 1 # d\n    # e\n    - k: 1 # f\n      # g\n      l: 2\n# wy\ny: 1 # yl\n# end\n";
const ALIAS: &str = "a: &k\n  # hp\n  p: 1 # lp\nx:\n  # hb\n  b: *k # lb\n  # hc\n  c:\n    # hd\n    d: 3 # ld\n# hz\nz: *k # lz\n";
const MERGE: &str = "a: &k\n  # hp\n  p: 1 # lp\nx:\n  <<: *k\n  # hc\n  c: 3 # lc\n";
const SEQ: &str =
    "# hx\nx:\n  # one\n  - 1 # two\n  # three\n  - a: 1\n# hy\ny:\n  # four\n  b: 2\n";
const DOCS: &str = "x:\n  # one\n  a: 1\n---\nx:\n  # two\n  a: 2\n";

#[rustfmt::skip]
const CASES: &[(&str, &str, &str)] = &[
    (DOC, "with(.x; ... comments=\"\")", "# top\nx: # lx\n  a: 1\n  b:\n    - 1\n    - k: 1\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, "(.x | ...) comments=\"\"", "# top\nx: # lx\n  a: 1\n  b:\n    - 1\n    - k: 1\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, "with(.x; ... head_comment=\"\")", "# top\nx: # lx\n  a: 1 # two\n  # fa\n\n  b:\n    - 1 # d\n    - k: 1 # f\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, "(.x | ...) head_comment=\"\"", "# top\nx: # lx\n  a: 1 # two\n  # fa\n\n  b:\n    - 1 # d\n    - k: 1 # f\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, "with(.x; ... line_comment=\"\")", "# top\nx: # lx\n  # one\n  a: 1\n  # fa\n\n  # three\n  b:\n    # c\n    - 1\n    # e\n    - k: 1\n      # g\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, "(.x | ...) line_comment=\"\"", "# top\nx: # lx\n  # one\n  a: 1\n  # fa\n\n  # three\n  b:\n    # c\n    - 1\n    # e\n    - k: 1\n      # g\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, "with(.x; ... foot_comment=\"\")", "# top\nx: # lx\n  # one\n  a: 1 # two\n  # three\n  b:\n    # c\n    - 1 # d\n    # e\n    - k: 1 # f\n      # g\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, "(.x | ...) foot_comment=\"\"", "# top\nx: # lx\n  # one\n  a: 1 # two\n  # three\n  b:\n    # c\n    - 1 # d\n    # e\n    - k: 1 # f\n      # g\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, ".x |= (... comments=\"\")", "# top\nx: # lx\n  a: 1\n  b:\n    - 1\n    - k: 1\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, "(.x | ... | .) comments |= \"\"", "# top\nx: # lx\n  a: 1\n  b:\n    - 1\n    - k: 1\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, "(.y, (.x | ...)) comments=\"\"", "# top\nx: # lx\n  a: 1\n  b:\n    - 1\n    - k: 1\n      l: 2\n# wy\ny: 1\n# end\n"),
    (DOC, "((.y | key), (.x | ...)) comments=\"\"", "# top\nx: # lx\n  a: 1\n  b:\n    - 1\n    - k: 1\n      l: 2\ny: 1 # yl\n"),
    (DOC, "(.x.b[] | ...) comments=\"\"", "# top\nx: # lx\n  # one\n  a: 1 # two\n  # fa\n\n  # three\n  b:\n    - 1\n    - k: 1\n      l: 2\n# wy\ny: 1 # yl\n# end\n"),
    (DOC, "(.y | ...) comments=\"\"", "# top\nx: # lx\n  # one\n  a: 1 # two\n  # fa\n\n  # three\n  b:\n    # c\n    - 1 # d\n    # e\n    - k: 1 # f\n      # g\n      l: 2\n# wy\ny: 1\n# end\n"),
    (DOC, "(. | ...) comments=\"\"", "x:\n  a: 1\n  b:\n    - 1\n    - k: 1\n      l: 2\ny: 1\n"),
    (DOC, "(...) head_comment=\"\"", "x: # lx\n  a: 1 # two\n  # fa\n\n  b:\n    - 1 # d\n    - k: 1 # f\n      l: 2\ny: 1 # yl\n# end\n"),
    (SEQ, "with(.x; ... comments=\"\")", "# hx\nx:\n  - 1\n  - a: 1\n# hy\ny:\n  # four\n  b: 2\n"),
    (SEQ, "(.[] | ...) comments=\"\"", "# hx\nx:\n  - 1\n  - a: 1\n# hy\ny:\n  b: 2\n"),
    (SEQ, "(.x, .y | ...) comments=\"\"", "# hx\nx:\n  # one\n  - 1 # two\n  # three\n  - a: 1\n# hy\ny:\n  b: 2\n"),
    (SEQ, "((.x, .y) | ...) comments=\"\"", "# hx\nx:\n  - 1\n  - a: 1\n# hy\ny:\n  b: 2\n"),
    (DOCS, "with(.x; ... comments=\"\")", "x:\n  a: 1\n---\nx:\n  a: 2\n"),
    (ALIAS, "with(.x; ... comments=\"\")", "a: &k\n  # hp\n  p: 1 # lp\nx:\n  b: *k\n  c:\n    d: 3\n# hz\nz: *k # lz\n"),
    (ALIAS, "(.x.b | ...) comments=\"\"", "a: &k\n  # hp\n  p: 1 # lp\nx:\n  # hb\n  b: *k\n  # hc\n  c:\n    # hd\n    d: 3 # ld\n# hz\nz: *k # lz\n"),
    (ALIAS, "(.x | ...) head_comment=\"\"", "a: &k\n  # hp\n  p: 1 # lp\nx:\n  b: *k # lb\n  c:\n    d: 3 # ld\n# hz\nz: *k # lz\n"),
    (ALIAS, "(.a | ...) comments=\"\"", "a: &k\n  p: 1\nx:\n  # hb\n  b: *k # lb\n  # hc\n  c:\n    # hd\n    d: 3 # ld\n# hz\nz: *k # lz\n"),
    (ALIAS, "(.z | ...) comments=\"\"", "a: &k\n  # hp\n  p: 1 # lp\nx:\n  # hb\n  b: *k # lb\n  # hc\n  c:\n    # hd\n    d: 3 # ld\n# hz\nz: *k\n"),
    (ALIAS, "... comments=\"\"", "a: &k\n  p: 1\nx:\n  b: *k\n  c:\n    d: 3\nz: *k\n"),
    (MERGE, "with(.x; ... comments=\"\")", "a: &k\n  # hp\n  p: 1 # lp\nx:\n  !!merge <<: *k\n  c: 3\n"),
    (MERGE, "(.a | ...) comments=\"\"", "a: &k\n  p: 1\nx:\n  !!merge <<: *k\n  # hc\n  c: 3 # lc\n"),
];

#[test]
fn test_clearing_comments_under_a_path_clears_its_keys_10176() -> Result<()> {
    for (input, filter, expected) in CASES {
        let (output, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((output.as_str(), code), (*expected, 0), "{filter}\n{input}");
    }
    Ok(())
}
