//! #10116: a write that selects nodes by `tag` took a plain timestamp for a `!!str` wherever the
//! document had an alias, so `del(.. | select(tag == "!!str"))` deleted the dates yq keeps, and a
//! selection of `!!timestamp` wrote nothing. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const MAP: &str = "x: &x {t: 2020-01-02, s: v}\ny: *x\nq: w\nt: 2021-01-01\n";
const LIST: &str = "x: &x [2020-01-02, v, 3]\ny: *x\nz: [*x, w, 2021-01-01]\n";
const SCALARS: &str = "a: &d 2020-01-02\nb: *d\nc: &s str\ne: *s\nn: 3\n";
const COMMENTED: &str =
    "x: &x\n  t: 2020-01-02 # when\n  s: v # what\ny: *x\nl:\n  - *x\n  - s\n  - 2021-01-01\n";

/// (filter, stdin, yq's stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    ("del(.. | select(tag == \"!!str\"))", MAP, "x: &x {t: 2020-01-02}\ny: *x\nt: 2021-01-01\n"),
    ("del(.. | select(tag == \"!!timestamp\"))", MAP, "x: &x {s: v}\ny: *x\nq: w\n"),
    ("del(.y[] | select(tag == \"!!str\"))", MAP, "x: &x {t: 2020-01-02}\ny: *x\nq: w\nt: 2021-01-01\n"),
    ("del(.[][] | select(tag != \"!!timestamp\"))", LIST, "x: &x [2020-01-02]\ny: *x\nz: [2021-01-01]\n"),
    ("del(.x[] | select(tag == \"!!str\"))", "x: {a: 2001-12-14, b: s}\ny: &y 1\nz: *y\n", "x: {a: 2001-12-14}\ny: &y 1\nz: *y\n"),
    ("del(.x.k.l[] | select(tag == \"!!timestamp\"))", "d: &d\n  l: [a, 2020-01-02]\nx: {k: *d, s: u}\n", "d: &d\n  l: [a]\nx: {k: *d, s: u}\n"),
    ("del(.. | select(type == \"!!str\" or tag == \"!!int\"))", LIST, "x: &x [2020-01-02]\ny: *x\nz: [*x, 2021-01-01]\n"),
    ("(.. | select(tag == \"!!str\")) = \"Z\"", MAP, "x: &x {t: 2020-01-02, s: Z}\ny: *x\nq: Z\nt: 2021-01-01\n"),
    ("(.[] | select(tag == \"!!timestamp\")) = \"Z\"", SCALARS, "a: &d Z\nb: *d\nc: &s str\ne: *s\nn: 3\n"),
    ("(.[] | select(tag == \"!!str\")) = \"Z\"", SCALARS, "a: &d 2020-01-02\nb: *d\nc: &s Z\ne: *s\nn: 3\n"),
    ("(.x[] | select(tag == \"!!str\")) |= . + \"k\"", MAP, "x: &x {t: 2020-01-02, s: vk}\ny: *x\nq: w\nt: 2021-01-01\n"),
    ("((.x[], .y[]) | select(tag == \"!!str\")) += \"k\"", MAP, "x: &x {t: 2020-01-02, s: vkk}\ny: *x\nq: w\nt: 2021-01-01\n"),
    ("(.y.s | select(tag == \"!!str\")) |= \"Z\"", MAP, "x: &x {t: 2020-01-02, s: Z}\ny: *x\nq: w\nt: 2021-01-01\n"),
    ("(.y.t | select(tag == \"!!str\")) |= \"Z\"", MAP, "x: &x {t: 2020-01-02, s: v}\ny: *x\nq: w\nt: 2021-01-01\n"),
    ("(.. | select(tag == \"!!str\")) style = \"double\"", MAP, "x: &x {t: 2020-01-02, s: \"v\"}\ny: *x\nq: \"w\"\nt: 2021-01-01\n"),
    ("(.. | select(tag == \"!!timestamp\")) line_comment = \"c\"", COMMENTED, "x: &x\n  t: 2020-01-02 # c\n  s: v # what\ny: *x\nl:\n  - *x\n  - s\n  - 2021-01-01 # c\n"),
    ("(.x[] | select(tag == \"!!timestamp\") | key) = \"nn\"", COMMENTED, "x: &x\n  nn: 2020-01-02 # when\n  s: v # what\ny: *x\nl:\n  - *x\n  - s\n  - 2021-01-01\n"),
    ("del(.. | select(tag == \"!!str\"))", COMMENTED, "x: &x\n  t: 2020-01-02 # when\ny: *x\nl:\n  - *x\n  - 2021-01-01\n"),
    ("with(.x; del(.[] | select(tag == \"!!str\")))", MAP, "x: &x {t: 2020-01-02}\ny: *x\nq: w\nt: 2021-01-01\n"),
    (".x |= del(.[] | select(tag == \"!!timestamp\"))", MAP, "x: &x {s: v}\ny: *x\nq: w\nt: 2021-01-01\n"),
    (".new = 1 | del(.. | select(tag == \"!!str\"))", MAP, "x: &x {t: 2020-01-02}\ny: *x\nt: 2021-01-01\nnew: 1\n"),
    (".x |= map(select(tag == \"!!str\"))", LIST, "x: &x [v]\ny: *x\nz: [*x, w, 2021-01-01]\n"),
    (".x |= filter(tag == \"!!timestamp\")", LIST, "x: &x [2020-01-02]\ny: *x\nz: [*x, w, 2021-01-01]\n"),
    (".x |= map(select(tag == \"!!str\") | . + \"k\")", LIST, "x: &x [vk]\ny: *x\nz: [*x, w, 2021-01-01]\n"),
    (".z |= map(select(tag != \"!!timestamp\"))", LIST, "x: &x [2020-01-02, v, 3]\ny: *x\nz: [*x, w]\n"),
    ("(.x, .z) |= map(select(tag == \"!!str\"))", LIST, "x: &x [v]\ny: *x\nz: [w]\n"),
];

/// Rows the cursor does not answer, which run as written and match yq there: an update computed
/// from an alias node, a rename of several keys, a list rewritten through its alias or
/// beside one that keeps an alias, a condition on the node's value, and a document with no timestamp.
#[rustfmt::skip]
const AS_WRITTEN: &[(&str, &str, &str)] = &[
    ("(.l[] | select(.t | tag == \"!!timestamp\")) |= . + \"k\"", COMMENTED, "x: &x\n  t: 2020-01-02 # when\n  s: v # what\ny: *x\nl:\n  - *x\n  - s\n  - 2021-01-01\n"),
    ("(.x[] | select(tag != \"!!str\") | key) = \"nn\"", LIST, "x: &x [2020-01-02, v, 3]\ny: *x\nz: [*x, w, 2021-01-01]\n"),
    ("(.y, .x) |= map(select(.s | tag == \"!!str\"))", COMMENTED, "x: &x []\ny: *x\nl:\n  - *x\n  - s\n  - 2021-01-01\n"),
    ("del(.[][] | select(tag == \"!!str\" and . == \"v\"))", "x: &x {s: v, d: 2020-01-02}\ny: *x\n", "x: &x {d: 2020-01-02}\ny: *x\n"),
    ("(.. | select(tag == \"!!str\")) = \"Z\"", "x: &x {a: s}\ny: *x\n", "x: &x {a: Z}\ny: *x\n"),
    ("(.x, .z) |= map(select(tag != \"!!str\"))", "x: &x [s, 3]\nz: [*x, w, 4]\nd: 2020-01-02\n", "x: &x [3]\nz: [*x, 4]\nd: 2020-01-02\n"),
    ("(.x, .z) |= map(select(tag != \"!!str\"))", "x: &x [s, 3]\nz: [{p: *x}, w, 4]\nd: 2020-01-02\n", "x: &x [3]\nz: [{p: *x}, 4]\nd: 2020-01-02\n"),
];

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, stdin, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, stdin, &[])?;
        assert_eq!(
            (code, out.as_str()),
            (0, *want),
            "{filter} over {stdin:?}: {err}"
        );
    }
    Ok(())
}

#[test]
fn a_tag_selection_in_a_document_with_an_alias_keeps_the_timestamps_10116() -> Result<()> {
    check(ROWS)
}

#[test]
fn a_tag_selection_the_cursor_cannot_write_through_an_alias_runs_as_written_10116() -> Result<()> {
    check(AS_WRITTEN)
}
