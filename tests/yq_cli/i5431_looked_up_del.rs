//! #5431: a `del` whose path has to be looked up printed the items after the deleted one with their
//! neighbours' comments and quotes: one that selects by `key` inside `with` or `|=`
//! (`.m |= del(.arr[] | select(key == 0))`), and, in a document with an alias, one at a computed index
//! behind a write or behind a write to selected nodes (`.z = 2 | del(.d[.n])`). Every row was
//! captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const PLAIN: &str = "m:\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n";
const ALIAS: &str = "q: &q 1\nr: *q\nm:\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n";
const DOC: &str = "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  # ha\n  - a # ca\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\n";
const KEYS: &str = "a: &w {z: 1} # w\nb: *w # d\nm:\n  arr:\n    - a # ca\n    - \"b\" # cb\n    - &n 'c' # cc\n  s:\n    - p # cp\n    - 'r' # cr\n";
const SHARED: &str = "a: &x {k: 1} # a\nb: *x # b\ns: # cs\n  - !foo \"p\" # cp\n  - q # cq\nd:\n  - \"u\" # cu\n  - v # cv\n  - 'w' # cw\n";
const ITEMS: &str = "- &x {k: 1} # a\n- *x # b\n- \"u\" # cu\n- v # cv\n- 'w' # cw\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        if (out.as_str(), code) != (expected, 0) {
            wrong.push(format!("{filter} ({code})\n{out}--- yq\n{expected}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_scoped_del_by_key_moves_each_items_comments_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (PLAIN, ".m |= del(.arr[] | select(key == 0))", "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.m; del(.arr[] | select(key == 0)) | .k = 5)", "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 5 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.m; .k = 5 | del(.arr[] | select(key == 0)))", "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 5 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.m; del(.arr[0]) | del(.arr[] | select(key == 0)))", "m:\n  arr:\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.l[]; del(.v[] | select(key == 0)))", "m:\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - \"b\" # b0\n  - v: # v1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, ".l |= map(del(.v[] | select(key == 0)) | .w = 1)", "m:\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - \"b\" # b0\n    w: 1\n  - v: # v1\n      - 'd' # d1\n    w: 1\nn: 1 # cn\n"),
        (PLAIN, ".l |= map(del(.v[] | select(key == 0)))", "m:\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - \"b\" # b0\n  - v: # v1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.m; del(.arr[] | select((key % 2) == 0)))", "m:\n  arr:\n    - \"b\" # cb\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.m; del(.arr[] | select(key == 0), .k))", "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, ".n = 3 | .m |= del(.arr[] | select(key == 0))", "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 3 # cn\n"),
        (PLAIN, r#"with(.m; del(.arr[] | select(key == 0)) | .arr[0] = "z")"#, "m:\n  arr:\n    - \"z\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, r#"with(.m; del(.arr[] | select(key == 0)) | .arr += ["z"])"#, "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n    - z\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, r#"with(.m; .arr += ["z"] | del(.arr[] | select(key == 0)))"#, "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n    - z\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, ".m |= del(.o.x[] | select(key == 0))", "m:\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [\"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.m; del((.arr, .o.x)[] | select(key == 0)))", "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [\"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, r#"with(.m; del((.arr, .o.x)[] | select(. == "a")))"#, "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.m; del((.arr, .o.x)[0]))", "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [\"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, r#"with(.m; del(.arr[] | select(key == "0")))"#, "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, r#"with(.m; del(.arr[] | select(key == 0 and . == "a")))"#, "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.m; with(.arr; del(.[] | select(key == 0))))", "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, r#"(.l[] | select(.v[0] == "a")) |= del(.v[] | select(key == 0))"#, "m:\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.m; .arr |= del(.[] | select(key == 0)) | .k = 2)", "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 2 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.m; del(.k) | del(.arr[] | select(key == 0)))", "m:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (PLAIN, "with(.; del(.l[] | select(key == 0) | .v[0]))", "m:\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (ALIAS, ".m |= del(.arr[] | select(key == 0))", "q: &q 1\nr: *q\nm:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (ALIAS, "with(.m; del(.arr[] | select(key == 0)) | .k = 5)", "q: &q 1\nr: *q\nm:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 5 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (ALIAS, "with(.m; del(.arr[0]) | del(.arr[] | select(key == 0)))", "q: &q 1\nr: *q\nm:\n  arr:\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (ALIAS, "with(.l[]; del(.v[] | select(key == 0)))", "q: &q 1\nr: *q\nm:\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - \"b\" # b0\n  - v: # v1\n      - 'd' # d1\nn: 1 # cn\n"),
        (ALIAS, "with(.m; del(.arr[] | select((key % 2) == 0)))", "q: &q 1\nr: *q\nm:\n  arr:\n    - \"b\" # cb\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (ALIAS, r#"with(.m; del(.arr[] | select(key == 0)) | .arr[0] = "z")"#, "q: &q 1\nr: *q\nm:\n  arr:\n    - \"z\" # cb\n    - 'c' # cc\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
        (ALIAS, r#"with(.m; del(.arr[] | select(key == 0)) | .arr += ["z"])"#, "q: &q 1\nr: *q\nm:\n  arr:\n    - \"b\" # cb\n    - 'c' # cc\n    - z\n  o: # co\n    x: [p, \"q\", 'r'] # cx\n    y: 2 # cy\n  k: 1 # ck\nl:\n  - v: # v0\n      - a # a0\n      - \"b\" # b0\n  - v: # v1\n      - c # c1\n      - 'd' # d1\nn: 1 # cn\n"),
    ];
    assert_rows(rows)
}

#[test]
fn a_looked_up_del_behind_a_write_beside_an_alias_moves_each_items_comments_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (DOC, ".z = 2 | del(.d[.n])", "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\nz: 2\n"),
        (DOC, ".n = 1 | del(.d[.n])", "x: &x 1\nn: 1\ns: # cs\n  i: 1\nd:\n  # ha\n  - a # ca\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\n"),
        (DOC, ".n += 1 | del(.d[.n])", "x: &x 1\nn: 1\ns: # cs\n  i: 1\nd:\n  # ha\n  - a # ca\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\n"),
        (DOC, ".z = 2 | del(.d[.s.i])", "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  # ha\n  - a # ca\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\nz: 2\n"),
        (DOC, ".z = 2 | del(.d | .[length - 2])", "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  # ha\n  - a # ca\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\nz: 2\n"),
        (DOC, ".z = 2 | del(.d[.n], .n)", "x: &x 1\ns: # cs\n  i: 1\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\nz: 2\n"),
        (DOC, r#".z = 2 | del(.d[.n]) | .d[0] = "w""#, "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  - \"w\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\nz: 2\n"),
        (DOC, r#".d[1] = "w" | del(.d[.n])"#, "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  - \"w\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\n"),
        (DOC, "del(.d[0]) | del(.d[.n])", "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\n"),
        (DOC, r#".d += ["q"] | del(.d[.n])"#, "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\n  - q\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\n"),
        (DOC, ".d |= reverse | del(.d[.n])", "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  - \"b\" # cb\n  # ha\n  - a # ca\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\n"),
        (DOC, ".z = 2 | del(.jobs[.n])", "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  # ha\n  - a # ca\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\nz: 2\n"),
        (DOC, r#".z = 2 | del(.d[0] | select(. == "a"))"#, "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\nz: 2\n"),
        (DOC, r#"(.jobs[] | select(.name == "b") | .v) = 7 | del(.jobs[0])"#, "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  # ha\n  - a # ca\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: \"b\" # nb\n    v: 7 # vb\n  - name: c # nc\ne: *x\n"),
        (DOC, r#"(.jobs[] | select(.name == "b") | .v) |= 7 | del(.jobs[0])"#, "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  # ha\n  - a # ca\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: \"b\" # nb\n    v: 7 # vb\n  - name: c # nc\ne: *x\n"),
        (DOC, r#"(.jobs[] | select(.name == "b") | .name) = "q" | del(.jobs[0])"#, "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  # ha\n  - a # ca\n  - \"b\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: \"q\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\n"),
        (DOC, r#"(.d[] | select(. == "b")) = "w" | del(.d[0])"#, "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  - \"w\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\n"),
        (DOC, r#"(.d[] | select(. == "b")) = "w""#, "x: &x 1\nn: 0\ns: # cs\n  i: 1\nd:\n  # ha\n  - a # ca\n  - \"w\" # cb\n  # hc\n  - 'c' # cc\njobs:\n  - name: a # na\n    v: 1 # va\n  - name: \"b\" # nb\n    v: 0x2 # vb\n  - name: c # nc\ne: *x\n"),
    ];
    assert_rows(rows)
}

/// Where a write or a `del` meets an anchor or an alias, the pipe is read as it was before.
#[test]
fn writes_that_meet_an_alias_are_left_as_they_were_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (KEYS, ".a.z = 0 | del(.b)", "a: &w {z: 0} # w\nm:\n  arr:\n    - a # ca\n    - \"b\" # cb\n    - &n 'c' # cc\n  s:\n    - p # cp\n    - 'r' # cr\n"),
        (KEYS, r#".b.z = 0 | del(.m.s[] | select(. == "p"))"#, "a: &w {z: 0} # w\nb: *w # d\nm:\n  arr:\n    - a # ca\n    - \"b\" # cb\n    - &n 'c' # cc\n  s:\n    - 'r' # cr\n"),
        (KEYS, ".z = 1 | del(.m.arr[2])", "a: &w {z: 1} # w\nb: *w # d\nm:\n  arr:\n    - a # ca\n    - \"b\" # cb\n  s:\n    - p # cp\n    - 'r' # cr\nz: 1\n"),
        (KEYS, "(.. | select(. == 1)) = 5 | del(.m.s)", "a: &w {z: 5} # w\nb: *w # d\nm:\n  arr:\n    - a # ca\n    - \"b\" # cb\n    - &n 'c' # cc\n"),
        (KEYS, "(.b | select(.z == 1) | .z) = 5", "a: &w {z: 5} # w\nb: *w # d\nm:\n  arr:\n    - a # ca\n    - \"b\" # cb\n    - &n 'c' # cc\n  s:\n    - p # cp\n    - 'r' # cr\n"),
    ];
    assert_rows(rows)
}

/// A condition behind a write reads what that write changed through an alias, and names nodes by it.
#[test]
fn a_condition_that_reads_through_an_alias_names_no_stale_node_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (SHARED, r#".a.k = 2 | (select(.b.k == 1) | .s) = {"n": 1}"#, "a: &x {k: 2} # a\nb: *x # b\ns: # cs\n  - !foo \"p\" # cp\n  - q # cq\nd:\n  - \"u\" # cu\n  - v # cv\n  - 'w' # cw\n"),
        (SHARED, r#".a.k = 2 | (select(.b.k == 1) | .s[0]) = "z""#, "a: &x {k: 2} # a\nb: *x # b\ns: # cs\n  - !foo \"p\" # cp\n  - q # cq\nd:\n  - \"u\" # cu\n  - v # cv\n  - 'w' # cw\n"),
        (SHARED, r#".a.k = 2 | (select(.b.k == 2) | .d) = "z""#, "a: &x {k: 2} # a\nb: *x # b\ns: # cs\n  - !foo \"p\" # cp\n  - q # cq\nd: z\n"),
        (SHARED, r#".b.k = 2 | (select(.a.k == 1) | .s) = "z""#, "a: &x {k: 2} # a\nb: *x # b\ns: # cs\n  - !foo \"p\" # cp\n  - q # cq\nd:\n  - \"u\" # cu\n  - v # cv\n  - 'w' # cw\n"),
        (SHARED, ".a.k = 2 | del(select(.b.k == 1) | .s)", "a: &x {k: 2} # a\nb: *x # b\ns: # cs\n  - !foo \"p\" # cp\n  - q # cq\nd:\n  - \"u\" # cu\n  - v # cv\n  - 'w' # cw\n"),
        (SHARED, ".a.k = 2 | del(select(.b.k == 2) | .s)", "a: &x {k: 2} # a\nb: *x # b\nd:\n  - \"u\" # cu\n  - v # cv\n  - 'w' # cw\n"),
        (SHARED, r#".a.k = 2 | del(.d[] | select(. == "u"))"#, "a: &x {k: 2} # a\nb: *x # b\ns: # cs\n  - !foo \"p\" # cp\n  - q # cq\nd:\n  - v # cv\n  - 'w' # cw\n"),
        (SHARED, r#".z = 2 | (.d[] | select(. == "v")) = "z" | del(.d[0])"#, "a: &x {k: 1} # a\nb: *x # b\ns: # cs\n  - !foo \"p\" # cp\n  - q # cq\nd:\n  - z # cv\n  - 'w' # cw\nz: 2\n"),
        (ITEMS, r#".[0].k = 2 | del(.[] | select(. == "u"))"#, "- &x {k: 2} # a\n- *x # b\n- v # cv\n- 'w' # cw\n"),
    ];
    assert_rows(rows)
}
