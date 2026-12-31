//! #5431: a `del` of array items inside `with` or `|=`, in a document that has an alias elsewhere
//! (`with(.m; del(.arr[0]))` beside `q: &q 1` and `r: *q`). Each item that stays keeps its own
//! comments and quotes, as after `del(.m.arr[0])`. Every row was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const ISSUE: &str = "q: &q 1\nr: *q\nm:\n  arr:\n    - a # ca\n    - b # cb\n    - c # cc\n";
const STYLES: &str = "q: &q 1\nr: *q\nm: # cm\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n";
const ENV: &str = "base: &b {p: 1}\nuse: *b\nenv: # ce\n  - A=1 # a\n  - 'B=2' # b\n  - C=3 # c\n";
const JOBS: &str = "log: &log\n  lv: 1 # lv\nweb:\n  log: *log\n  jobs:\n    - name: a # na\n      v: 1 # va\n    - name: \"b\" # nb\n      v: 0x2 # vb\n    - name: c # nc\n";
const FLOW: &str = "q: &q 1\nr: *q\nm: {arr: [a, \"b\", 'c'], k: 0x1} # f\n";
const BESIDE: &str = "m:\n  ac: &w {z: 1} # w\n  ad: *w # d\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - &n 'c' # cc\n";
const THROUGH: &str = "q: &q # q\n  arr:\n    - a # ca\n    - \"b\" # cb\nr: *q # r\n";
const MULTI: &str = "q: &q 1\nr: *q\nm:\n  arr:\n    - a # ca\n    - 'b' # cb\n---\nq: &q 1\nr: *q\nm:\n  arr:\n    - \"d\" # cd\n    - e # ce\n---\nm: {arr: [x, 'y']} # f\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_scoped_del_beside_an_alias_moves_each_items_comments_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (ISSUE, "with(.m; del(.arr[0]))", "q: &q 1\nr: *q\nm:\n  arr:\n    - b # cb\n    - c # cc\n"),
        (ISSUE, r#"with(.m; del(.arr[] | select(. == "a")))"#, "q: &q 1\nr: *q\nm:\n  arr:\n    - b # cb\n    - c # cc\n"),
        (ISSUE, r#".m |= del(.arr[] | select(. == "a"))"#, "q: &q 1\nr: *q\nm:\n  arr:\n    - b # cb\n    - c # cc\n"),
        (STYLES, "with(.m; del(.arr[0]))", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, ".m |= del(.arr[0])", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, ".m.arr |= del(.[0])", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, "with(.m.arr; del(.[1]))", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    # ha\n    - a # ca\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, r#"with(.m; del(.arr[] | select(. == "a")))"#, "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, r#".m |= del(.arr[] | select(. != "b"))"#, "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, "with(.m; del(.arr[.i]))", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, "with(.m; del(.arr[-1]))", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, ". |= del(.m.arr[0])", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, "with(.; del(.m.arr[0]))", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, r#"with(.m; del(.arr[0]) | .k = "y")"#, "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'y' # ck\n  i: 0\n"),
        (STYLES, r#"with(.m; .k = "y" | del(.arr[0]))"#, "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'y' # ck\n  i: 0\n"),
        (STYLES, r#"with(.m; del(.arr[0]) | .arr[0] = "z")"#, "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"z\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, "with(.m; del(.arr[0]) | del(.arr[0]))", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (STYLES, "with(.m; del(.arr[0])) | .z = 2", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\nz: 2\n"),
        (STYLES, r#".z = 2 | with(.m; del(.arr[] | select(. == "a")))"#, "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\nz: 2\n"),
        (STYLES, "with(.m; del(.arr[0], .k))", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    - \"b\" # cb\n    # hc\n    - 'c' # cc\n  i: 0\n"),
        (STYLES, "with(.m; del(.arr[0,1]))", "q: &q 1\nr: *q\nm: # cm\n  arr:\n    # hc\n    - 'c' # cc\n  k: 'x' # ck\n  i: 0\n"),
        (ENV, ". |= del(.env[0])", "base: &b {p: 1}\nuse: *b\nenv: # ce\n  - 'B=2' # b\n  - C=3 # c\n"),
        (ENV, "with(.; del(.env[0]))", "base: &b {p: 1}\nuse: *b\nenv: # ce\n  - 'B=2' # b\n  - C=3 # c\n"),
        (ENV, r#".env |= del(.[] | select(. == "A=1"))"#, "base: &b {p: 1}\nuse: *b\nenv: # ce\n  - 'B=2' # b\n  - C=3 # c\n"),
        (JOBS, "with(.web; del(.jobs[0]))", "log: &log\n  lv: 1 # lv\nweb:\n  log: *log\n  jobs:\n    - name: \"b\" # nb\n      v: 0x2 # vb\n    - name: c # nc\n"),
        (JOBS, r#".web |= del(.jobs[] | select(.name == "a"))"#, "log: &log\n  lv: 1 # lv\nweb:\n  log: *log\n  jobs:\n    - name: \"b\" # nb\n      v: 0x2 # vb\n    - name: c # nc\n"),
        (JOBS, "with(.web.jobs[1]; del(.v))", "log: &log\n  lv: 1 # lv\nweb:\n  log: *log\n  jobs:\n    - name: a # na\n      v: 1 # va\n    - name: \"b\" # nb\n    - name: c # nc\n"),
        (JOBS, ".web.jobs |= del(.[0])", "log: &log\n  lv: 1 # lv\nweb:\n  log: *log\n  jobs:\n    - name: \"b\" # nb\n      v: 0x2 # vb\n    - name: c # nc\n"),
        (JOBS, "with(.web; del(.jobs[0]) | .jobs[0].v = 7)", "log: &log\n  lv: 1 # lv\nweb:\n  log: *log\n  jobs:\n    - name: \"b\" # nb\n      v: 7 # vb\n    - name: c # nc\n"),
        (JOBS, "with(.web; .jobs[1].v = 7 | del(.jobs[0]))", "log: &log\n  lv: 1 # lv\nweb:\n  log: *log\n  jobs:\n    - name: \"b\" # nb\n      v: 7 # vb\n    - name: c # nc\n"),
        (FLOW, "with(.m; del(.arr[0]))", "q: &q 1\nr: *q\nm: {arr: [\"b\", 'c'], k: 0x1} # f\n"),
        (FLOW, r#".m |= del(.arr[] | select(. == "b"))"#, "q: &q 1\nr: *q\nm: {arr: [a, 'c'], k: 0x1} # f\n"),
        (MULTI, "with(.m; del(.arr[0]))", "q: &q 1\nr: *q\nm:\n  arr:\n    - 'b' # cb\n---\nq: &q 1\nr: *q\nm:\n  arr:\n    - e # ce\n---\nm: {arr: ['y']} # f\n"),
    ];
    assert_rows(rows)
}

/// Where the write reaches a node that an anchor or an alias names, the update is read as written.
#[test]
fn a_scoped_del_that_meets_an_alias_is_left_as_it_was_5431() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (BESIDE, "with(.m; del(.ad))", "m:\n  ac: &w {z: 1} # w\n  arr:\n    # ha\n    - a # ca\n    - \"b\" # cb\n    - &n 'c' # cc\n"),
        (THROUGH, "with(.r; del(.arr[1]))", "q: &q\n  arr: # q\n    - a # ca\nr: *q # r\n"),
        (THROUGH, ".q |= del(.arr[1])", "q: &q\n  arr: # q\n    - a # ca\nr: *q # r\n"),
    ];
    assert_rows(rows)
}
