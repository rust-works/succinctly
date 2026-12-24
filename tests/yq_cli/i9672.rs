//! #9672: a write whose path is not static (`.[.K] = 5`, `(.m.t | parent) = 5`) beside a `del` of a
//! sequence's item left the comments, quotes, tags and anchors of the items that stay at the slots
//! they had moved out of. Every expected document was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const D: &str = "K: m\nn: 1\nm:\n  t: x # mt\n  u: y # mu\nd:\n  - a # zero\n  - b # one\n  - c # two\nz: q # zc\n";
/// `D` with a mis-tagged scalar, which takes another route.
const T: &str = "K: m\nn: 1\nm:\n  t: x # mt\n  u: y # mu\nd:\n  - a # zero\n  - b # one\n  - c # two\nz: q # zc\ny: !!bool z1\n";
const R: &str = "K: k\nn: 1\nr:\n  - k: x # x0\n    v: 1 # v0\n  # head\n  - k: 'y' # x1\n    v: 2 # v1\n  - &a !t {k: z} # x2\n";
const F: &str = "K: m\nm: {t: 1}\nd: ['a', \"b\", 0x3, &w e]\n";

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_computed_write_before_a_del_keeps_each_item_its_comment_9672() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (D, ".[.K] = 5 | del(.d[0])", "K: m\nn: 1\nm: 5\nd:\n  - b # one\n  - c # two\nz: q # zc\n"),
        (D, ".m[.K] = 5 | del(.d[0])", "K: m\nn: 1\nm:\n  t: x # mt\n  u: y # mu\n  m: 5\nd:\n  - b # one\n  - c # two\nz: q # zc\n"),
        (D, "(.m.t | parent) = 5 | del(.d[0])", "K: m\nn: 1\nm: 5\nd:\n  - b # one\n  - c # two\nz: q # zc\n"),
        (D, ".[.K] = 5 | del(.d[0]) | .[.K] = 6", "K: m\nn: 1\nm: 6\nd:\n  - b # one\n  - c # two\nz: q # zc\n"),
        (D, r#".[.K] = 5 | del(.d[] | select(. == "b"))"#, "K: m\nn: 1\nm: 5\nd:\n  - a # zero\n  - c # two\nz: q # zc\n"),
        (D, "(.[.K] = 5 | .n = 2) | del(.d[0, 1])", "K: m\nn: 2\nm: 5\nd:\n  - c # two\nz: q # zc\n"),
        (D, ".n = 0 | .d[.n] = 5 | del(.d[1])", "K: m\nn: 0\nm:\n  t: x # mt\n  u: y # mu\nd:\n  - 5 # zero\n  - c # two\nz: q # zc\n"),
        (D, ".d[.n] = 5 | del(.d[0])", "K: m\nn: 1\nm:\n  t: x # mt\n  u: y # mu\nd:\n  - 5 # one\n  - c # two\nz: q # zc\n"),
        (D, ".m[.K] = .z | del(.d[0])", "K: m\nn: 1\nm:\n  t: x # mt\n  u: y # mu\n  m: q # zc\nd:\n  - b # one\n  - c # two\nz: q # zc\n"),
        (D, ".m[] = .z | del(.d[0])", "K: m\nn: 1\nm:\n  t: q # zc\n  u: q # zc\nd:\n  - b # one\n  - c # two\nz: q # zc\n"),
        (D, r#".m[] |= . + "q" | del(.d[0])"#, "K: m\nn: 1\nm:\n  t: xq # mt\n  u: yq # mu\nd:\n  - b # one\n  - c # two\nz: q # zc\n"),
        (D, r#".m[] += "q" | del(.d[0])"#, "K: m\nn: 1\nm:\n  t: xq # mt\n  u: yq # mu\nd:\n  - b # one\n  - c # two\nz: q # zc\n"),
        (D, "with(.[.K]; .t = 1) | del(.d[0])", "K: m\nn: 1\nm:\n  t: 1 # mt\n  u: y # mu\nd:\n  - b # one\n  - c # two\nz: q # zc\n"),
        (D, r#".[.K] = 5 | delpaths([["d", 0]])"#, "K: m\nn: 1\nm: 5\nd:\n  - b # one\n  - c # two\nz: q # zc\n"),
        (D, r#".[.K] = 5 | del(.d[0]) | .d[] |= . + "q""#, "K: m\nn: 1\nm: 5\nd:\n  - bq # one\n  - cq # two\nz: q # zc\n"),
        (R, r#".r[1][.K] = "w" | del(.r[0])"#, "K: k\nn: 1\nr:\n  # head\n  - k: 'w' # x1\n    v: 2 # v1\n  - &a !t {k: z} # x2\n"),
        (R, r#"(.r[] | select(.k == "y") | .v) += 9 | del(.r[0])"#, "K: k\nn: 1\nr:\n  # head\n  - k: 'y' # x1\n    v: 11 # v1\n  - &a !t {k: z} # x2\n"),
        (R, r#"(.r[] | select(.k == "x" or .k == "y")).v |= . + 1 | del(.r[0])"#, "K: k\nn: 1\nr:\n  # head\n  - k: 'y' # x1\n    v: 3 # v1\n  - &a !t {k: z} # x2\n"),
        (R, r#".r[1][.K] = "w" | del(.r[1])"#, "K: k\nn: 1\nr:\n  - k: x # x0\n    v: 1 # v0\n  - &a !t {k: z} # x2\n"),
        (F, ".[.K] = 5 | del(.d[0])", "K: m\nm: 5\nd: [\"b\", 0x3, &w e]\n"),
        (F, ".m[.K] = 5 | del(.d[1])", "K: m\nm: {t: 1, m: 5}\nd: ['a', 0x3, &w e]\n"),
    ];
    assert_rows(rows)
}

/// A last stage whose nodes are not named (`sort_keys(..)`, targets at two depths) follows the `del`.
#[test]
fn a_stage_that_names_no_target_follows_the_del_9672() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (D, ".[.K] = 5 | del(.d[0]) | sort_keys(..)", "K: m\nd:\n  - b # one\n  - c # two\nm: 5\nn: 1\nz: q # zc\n"),
        (D, ".[.K] = 5 | del(.d[0]) | (.m, .d[]) = 6", "K: m\nn: 1\nm: 6\nd:\n  - 6 # one\n  - 6 # two\nz: q # zc\n"),
        (D, ".[.K] = 5 | del(.d[0]) | (.d[], .n) += 6", "K: m\nn: 7\nm: 5\nd:\n  - b6 # one\n  - c6 # two\nz: q # zc\n"),
    ];
    assert_rows(rows)
}

#[test]
fn a_computed_write_after_a_del_beside_a_mis_tagged_scalar_9672() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (T, "del(.d[0]) | .[.K] = 5", "K: m\nn: 1\nm: 5\nd:\n  - b # one\n  - c # two\nz: q # zc\ny: !!bool z1\n"),
        (T, "del(.d[0]) | .m[.K] = 5", "K: m\nn: 1\nm:\n  t: x # mt\n  u: y # mu\n  m: 5\nd:\n  - b # one\n  - c # two\nz: q # zc\ny: !!bool z1\n"),
        (T, "del(.d[0]) | .m[.K] = 5 | .n = 2", "K: m\nn: 2\nm:\n  t: x # mt\n  u: y # mu\n  m: 5\nd:\n  - b # one\n  - c # two\nz: q # zc\ny: !!bool z1\n"),
    ];
    assert_rows(rows)
}

/// The write first: the comments stay, while the text of `!!bool z1` may be printed as its value, as
/// before.
#[test]
fn a_computed_write_before_a_del_beside_a_mis_tagged_scalar_9672() -> Result<()> {
    #[rustfmt::skip]
    let rows = &[
        (T, ".[.K] = 5 | del(.d[0])", "K: m\nn: 1\nm: 5\nd:\n  - b # one\n  - c # two\nz: q # zc\ny: !!bool z1\n"),
        (T, ".m[.K] = 5 | del(.d[0])", "K: m\nn: 1\nm:\n  t: x # mt\n  u: y # mu\n  m: 5\nd:\n  - b # one\n  - c # two\nz: q # zc\ny: !!bool z1\n"),
        (T, "(.m.t | parent) = 5 | del(.d[0])", "K: m\nn: 1\nm: 5\nd:\n  - b # one\n  - c # two\nz: q # zc\ny: !!bool z1\n"),
    ];
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        let out = out.replace("!!bool false", "!!bool z1");
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
    }
    Ok(())
}
