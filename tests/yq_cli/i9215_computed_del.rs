//! #9215: a `del` at a computed index (`del(.d[.n])`) printed the items after the deleted one with the
//! comment, quotes, anchor and tag of the slot they moved into. Every row was captured from yq v4.53.3.
use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - 'c' # cc\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n";
const TAGGED: &str = "n: 0\nd: [!!null a, null, !!null b, !!bool c]\nz: !!null z1\n";
const HEADS: &str = "# top\n\nn: 1\nd:\n  # h0\n  - x: 1 # x1\n    y: 2\n  # h1\n  - x: 3 # x3\n  # h2\n  - &a !foo {x: 5} # x5\nz: 1\n";
const ITEMS: &str = "d:\n  - {v: a, k: [1], i: 0} # ca\n  - {v: b, k: [2], i: 0} # cb\n  - {v: c, k: [1], i: 0} # cc\n  - {v: d, k: [3], i: 0} # cd\n";

#[test]
fn a_del_at_a_computed_index_keeps_each_items_presentation_9215() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, "del(.d[.n])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[.neg - 1])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[.ix[]])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  # hb\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[.n - 1])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  # hb\n  - \"b\" # cb\n  - 'c' # cc\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[.d | length - 2])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d | .[length - 2])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[.n], .d[0])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - 'c' # cc\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[.n], .d[1])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.n, .d[.n])", "neg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.m[.s], .d[.n])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n"),
        (DOC, "del(.a.l[.n])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - 'c' # cc\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[.n]?)", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, ".n = 2 | del(.d[.n]) | .z = 1", "n: 2 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\nz: 1\n"),
        (DOC, ".n += 1 | del(.d[.n], .d[0])", "n: 2 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  # hb\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[0]) | del(.d[.n])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  # hb\n  - \"b\" # cb\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[.n]) | .d[0] = \"w\"", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - w # ca\n  - 'c' # cc\n  - &x !foo {t: e} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[.n]) | .d", "- a # ca\n- 'c' # cc\n- &x !foo {t: e} # ce\n"),
        (DOC, "del(.d[.n + 9])", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - 'c' # cc\n  - &x !foo {t: e} # ce\n  - null\n  - null\n  - null\n  - null\n  - null\n  - null\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (DOC, "del(.d[.n + 2].t)", "n: 1 # cn\nneg: -1\nix: [0, 2]\ns: k1\nd:\n  - a # ca\n  # hb\n  - \"b\" # cb\n  - 'c' # cc\n  - &x !foo {} # ce\na:\n  n: 0\n  l:\n    - p # cp\n    - \"q\" # cq\nm:\n  k0: 1 # c0\n  k1: 2 # c1\n"),
        (TAGGED, "del(.d[.n])", "n: 0\nd: [null, !!null b, !!bool c]\nz: !!null z1\n"),
        (TAGGED, "del(.d[.n + 1], .z)", "n: 0\nd: [!!null a, !!null b, !!bool c]\n"),
        (TAGGED, ".n += 1 | del(.d[.n])", "n: 1\nd: [!!null a, !!null b, !!bool c]\nz: !!null z1\n"),
        (HEADS, "del(.d[.n])", "# top\n\nn: 1\nd:\n  # h0\n  - x: 1 # x1\n    y: 2\n  # h2\n  - &a !foo {x: 5} # x5\nz: 1\n"),
        (HEADS, "del(.d[.n - 1])", "# top\n\nn: 1\nd:\n  # h1\n  - x: 3 # x3\n  # h2\n  - &a !foo {x: 5} # x5\nz: 1\n"),
        (HEADS, "del(.d[.n - 1].x, .d[.n])", "# top\n\nn: 1\nd:\n  # h0\n  - y: 2\n  # h2\n  - &a !foo {x: 5} # x5\nz: 1\n"),
        (HEADS, ".n = 0 | del(.d[.n]) | .z = 2", "# top\n\nn: 0\nd:\n  # h1\n  - x: 3 # x3\n  # h2\n  - &a !foo {x: 5} # x5\nz: 2\n"),
        (ITEMS, ".d += [{\"v\":\"z\",\"k\":[1],\"i\":0}] | del(.d[-1] | select(.k[.i] == 1))", "d:\n  - {v: a, k: [1], i: 0} # ca\n  - {v: b, k: [2], i: 0} # cb\n  - {v: c, k: [1], i: 0} # cc\n  - {v: d, k: [3], i: 0} # cd\n"),
    ];
    for &(doc, filter, expected) in rows {
        let res = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            res,
            (expected.into(), String::new(), 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}
