//! #10148: a write expanded a `<<: *base` whose base holds a nested `<<`, because the merged copy of
//! the nested mapping has no record of that merge and so was taken for a changed one. Every `yq`
//! output was captured live from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];
const PRETTY: &[&str] = &["-P"];
const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec"];

/// The repro of the issue.
#[rustfmt::skip]
const ISSUE: &str = "x-log: &log {driver: json}\nx-base: &base\n  logging:\n    <<: *log\nweb:\n  <<: *base\nz: 1\n";
/// The nested mapping overrides a key it merges.
#[rustfmt::skip]
const OVERRIDE: &str = "log: &log {driver: json, max: 1}\nbase: &base\n  logging:\n    <<: *log\n    max: 2\nweb:\n  <<: *base\nz: 1\n";
/// The override stands before the nested `<<`.
#[rustfmt::skip]
const BEFORE: &str = "log: &log {driver: json, max: 1}\nbase: &base\n  logging:\n    max: 2\n    <<: *log\nweb:\n  <<: *base\nz: 1\n";
/// A nested merge of several sources, and one in a list item, between keys of `web`.
#[rustfmt::skip]
const LISTS: &str = "a: &a {p: 1, q: 1}\nb: &b {q: 2, r: 2}\nbase: &base\n  m:\n    <<: [*a, *b]\n    s: 3 # own\n  l:\n    - <<: *b\n      t: 1\n    - 5\nweb:\n  w: 0\n  <<: *base\n  v: 1\nz: 1\n";
/// `web` merges a mapping that merges the base.
#[rustfmt::skip]
const CHAIN: &str = "log: &log {driver: json}\nbase: &base\n  logging:\n    <<: *log\nmid: &mid\n  <<: *base\n  k: 1\nweb:\n  <<: *mid\n  j: 2\nz: 1\n";
/// The source of the nested merge merges another.
#[rustfmt::skip]
const DEEP: &str = "l0: &l0 {a: 1}\nl1: &l1\n  <<: *l0\n  b: 2\nbase: &base\n  logging:\n    <<: *l1\n    c: 3\nweb:\n  <<: *base\nz: 1\n";
/// That source is the first of two, and the second holds a key of the inner one.
#[rustfmt::skip]
const DEEP_LIST: &str = "l0: &l0 {a: 1}\nl1: &l1\n  <<: *l0\n  b: 2\nx: &x {a: 9}\nbase: &base\n  logging:\n    <<: [*l1, *x]\nweb:\n  <<: *base\nz: 1\n";
/// `web` merges two mappings that hold the same key.
#[rustfmt::skip]
const SOURCES: &str = "a: &a {k: 1}\nb: &b {n: {j: 1}}\nbase: &base\n  n:\n    <<: *a\nweb:\n  <<: [*base, *b]\nz: 1\n";
/// Everything in flow style.
#[rustfmt::skip]
const FLOW: &str = "log: &log {d: 1}\nbase: &base {m: {<<: *log, e: 2}}\nweb: {<<: *base, k: 1}\nz: 1\n";
/// Comments around the nested merge.
#[rustfmt::skip]
const COMMENTS: &str = "log: &log {driver: json}\nbase: &base\n  logging: # lc\n    # head\n    <<: *log # mc\n    # h2\n    x: 1 # xc\nweb:\n  <<: *base\nz: 1\n";
/// The name the nested merge uses is declared again before `web`.
#[rustfmt::skip]
const REDECLARED: &str = "log: &log {d: 1}\nbase: &base\n  m:\n    <<: *log\nlog2: &log {d: 9}\nweb:\n  <<: *base\nz: 1\n";

/// (flags, document, filter, stdout): as yq writes it.
#[rustfmt::skip]
const ROWS: &[(&[&str], &str, &str, &str)] = &[
    (&[], ISSUE, ".z = 2", "x-log: &log {driver: json}\nx-base: &base\n  logging:\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\nz: 2\n"),
    (PRETTY, ISSUE, ".", "x-log: &log\n  driver: json\nx-base: &base\n  logging:\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\nz: 1\n"),
    (SPEC, ISSUE, ".z = 2", "x-log: &log {driver: json}\nx-base: &base\n  logging:\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\nz: 2\n"),
    (&[], ISSUE, r#".x-log.driver = "x""#, "x-log: &log {driver: x}\nx-base: &base\n  logging:\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\nz: 1\n"),
    (&[], ISSUE, ".x-log.n = 1", "x-log: &log {driver: json, n: 1}\nx-base: &base\n  logging:\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\nz: 1\n"),
    (&[], ISSUE, r#".x-base.logging.driver = "x""#, "x-log: &log {driver: x}\nx-base: &base\n  logging:\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\nz: 1\n"),
    (&[], ISSUE, ".x-base.logging.n = 1", "x-log: &log {driver: json}\nx-base: &base\n  logging:\n    !!merge <<: *log\n    n: 1\nweb:\n  !!merge <<: *base\nz: 1\n"),
    (&[], ISSUE, r#".web.logging.driver = "x""#, "x-log: &log {driver: x}\nx-base: &base\n  logging:\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\nz: 1\n"),
    (&[], ISSUE, ".web.logging.n = 1", "x-log: &log {driver: json}\nx-base: &base\n  logging:\n    !!merge <<: *log\n    n: 1\nweb:\n  !!merge <<: *base\nz: 1\n"),
    (&[], ISSUE, ".z = 2 | .web.q = 1", "x-log: &log {driver: json}\nx-base: &base\n  logging:\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\n  q: 1\nz: 2\n"),
    (&[], ISSUE, r#".web.logging line_comment = "c""#, "x-log: &log {driver: json}\nx-base: &base\n  logging:\n    !!merge <<: *log\nweb: # c\n  !!merge <<: *base\nz: 1\n"),
    (&[], OVERRIDE, ".z = 2", "log: &log {driver: json, max: 1}\nbase: &base\n  logging:\n    !!merge <<: *log\n    max: 2\nweb:\n  !!merge <<: *base\nz: 2\n"),
    (SPEC, OVERRIDE, ".z = 2", "log: &log {driver: json, max: 1}\nbase: &base\n  logging:\n    !!merge <<: *log\n    max: 2\nweb:\n  !!merge <<: *base\nz: 2\n"),
    (SPEC, BEFORE, ".z = 2", "log: &log {driver: json, max: 1}\nbase: &base\n  logging:\n    max: 2\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\nz: 2\n"),
    (&[], LISTS, ".z = 2", "a: &a {p: 1, q: 1}\nb: &b {q: 2, r: 2}\nbase: &base\n  m:\n    !!merge <<: [*a, *b]\n    s: 3 # own\n  l:\n    - !!merge <<: *b\n      t: 1\n    - 5\nweb:\n  w: 0\n  !!merge <<: *base\n  v: 1\nz: 2\n"),
    (SPEC, LISTS, ".z = 2", "a: &a {p: 1, q: 1}\nb: &b {q: 2, r: 2}\nbase: &base\n  m:\n    !!merge <<: [*a, *b]\n    s: 3 # own\n  l:\n    - !!merge <<: *b\n      t: 1\n    - 5\nweb:\n  w: 0\n  !!merge <<: *base\n  v: 1\nz: 2\n"),
    (&[], LISTS, ".web.l[0].t = 9", "a: &a {p: 1, q: 1}\nb: &b {q: 2, r: 2}\nbase: &base\n  m:\n    !!merge <<: [*a, *b]\n    s: 3 # own\n  l:\n    - !!merge <<: *b\n      t: 9\n    - 5\nweb:\n  w: 0\n  !!merge <<: *base\n  v: 1\nz: 1\n"),
    (&[], LISTS, ".b.r = 9", "a: &a {p: 1, q: 1}\nb: &b {q: 2, r: 9}\nbase: &base\n  m:\n    !!merge <<: [*a, *b]\n    s: 3 # own\n  l:\n    - !!merge <<: *b\n      t: 1\n    - 5\nweb:\n  w: 0\n  !!merge <<: *base\n  v: 1\nz: 1\n"),
    (&[], CHAIN, ".z = 2", "log: &log {driver: json}\nbase: &base\n  logging:\n    !!merge <<: *log\nmid: &mid\n  !!merge <<: *base\n  k: 1\nweb:\n  !!merge <<: *mid\n  j: 2\nz: 2\n"),
    (&[], CHAIN, r#".log.driver = "x""#, "log: &log {driver: x}\nbase: &base\n  logging:\n    !!merge <<: *log\nmid: &mid\n  !!merge <<: *base\n  k: 1\nweb:\n  !!merge <<: *mid\n  j: 2\nz: 1\n"),
    (&[], DEEP, ".z = 2", "l0: &l0 {a: 1}\nl1: &l1\n  !!merge <<: *l0\n  b: 2\nbase: &base\n  logging:\n    !!merge <<: *l1\n    c: 3\nweb:\n  !!merge <<: *base\nz: 2\n"),
    (&[], DEEP, ".l0.a = 9", "l0: &l0 {a: 9}\nl1: &l1\n  !!merge <<: *l0\n  b: 2\nbase: &base\n  logging:\n    !!merge <<: *l1\n    c: 3\nweb:\n  !!merge <<: *base\nz: 1\n"),
    (&[], DEEP_LIST, ".z = 2", "l0: &l0 {a: 1}\nl1: &l1\n  !!merge <<: *l0\n  b: 2\nx: &x {a: 9}\nbase: &base\n  logging:\n    !!merge <<: [*l1, *x]\nweb:\n  !!merge <<: *base\nz: 2\n"),
    (&[], SOURCES, ".z = 2", "a: &a {k: 1}\nb: &b {n: {j: 1}}\nbase: &base\n  n:\n    !!merge <<: *a\nweb:\n  !!merge <<: [*base, *b]\nz: 2\n"),
    (&[], FLOW, ".z = 2", "log: &log {d: 1}\nbase: &base {m: {!!merge <<: *log, e: 2}}\nweb: {!!merge <<: *base, k: 1}\nz: 2\n"),
    (&[], COMMENTS, ".z = 2", "log: &log {driver: json}\nbase: &base\n  logging: # lc\n    # head\n    !!merge <<: *log # mc\n    # h2\n    x: 1 # xc\nweb:\n  !!merge <<: *base\nz: 2\n"),
    (&[], REDECLARED, ".z = 2", "log: &log {d: 1}\nbase: &base\n  m:\n    !!merge <<: *log\nlog2: &log {d: 9}\nweb:\n  !!merge <<: *base\nz: 2\n"),
];

#[test]
fn test_a_merge_of_a_base_that_holds_a_merge_stays_10148() -> Result<()> {
    for (flags, document, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*want, 0),
            "{flags:?} {filter} on {document}"
        );
    }
    Ok(())
}

/// What is written reads back as the values the filter gives, under the same merge order.
#[test]
fn test_the_kept_merge_reads_back_10148() -> Result<()> {
    for (flags, document, filter, _) in ROWS {
        // `-o=json` after a write lists the copied inner `<<` here; the test below looks keys up.
        if [DEEP, DEEP_LIST].contains(document) {
            continue;
        }
        let (yaml, _) = run_yq_stdin(filter, document, flags)?;
        let json_flags: Vec<&str> = JSON.iter().chain(*flags).copied().collect();
        let (direct, code) = run_yq_stdin(filter, document, &json_flags)?;
        assert_eq!(code, 0, "{filter}");
        let (read_back, code) = run_yq_stdin(".", &yaml, &json_flags)?;
        assert_eq!((read_back, code), (direct, 0), "{filter} on {document}");
    }
    Ok(())
}

/// A key that only the inner source holds, or that two sources hold, is found as before the write.
#[test]
fn test_a_key_of_an_inner_source_reads_back_10148() -> Result<()> {
    for (document, lookup, want) in [
        (DEEP, ".web.logging.a", "1\n"),
        (DEEP, ".web.logging.c", "3\n"),
        (DEEP_LIST, ".web.logging.a", "9\n"),
    ] {
        let direct = run_yq_stdin(&format!(".z = 2 | {lookup}"), document, &[])?;
        assert_eq!(direct, (want.to_string(), 0), "{lookup} on {document}");
        let (yaml, _) = run_yq_stdin(".z = 2", document, &[])?;
        let read_back = run_yq_stdin(lookup, &yaml, &[])?;
        assert_eq!(read_back, (want.to_string(), 0), "{lookup} on {yaml}");
    }
    Ok(())
}

/// (document, filter, yq's stdout, ours): a `<<` is still written as its keys where the text would
/// not read back (the anchor is gone, or sorted below its alias), and where a style is set on the
/// merged mapping, which only the source's node takes.
#[rustfmt::skip]
const EXPANDED: &[(&str, &str, &str, &str)] = &[
    (ISSUE, "del(.x-log)", "x-base: &base\n  logging:\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\nz: 1\n", "x-base: &base\n  logging:\n    driver: json\nweb:\n  !!merge <<: *base\nz: 1\n"),
    (ISSUE, "del(.x-base)", "x-log: &log {driver: json}\nweb:\n  !!merge <<: *base\nz: 1\n", "x-log: &log {driver: json}\nweb:\n  logging:\n    driver: json\nz: 1\n"),
    (ISSUE, r#".web.logging style = "flow""#, "x-log: &log {driver: json}\nx-base: &base\n  logging: {!!merge <<: *log}\nweb:\n  !!merge <<: *base\nz: 1\n", "x-log: &log {driver: json}\nx-base: &base\n  logging: {!!merge <<: *log}\nweb:\n  logging:\n    driver: json\nz: 1\n"),
    (BEFORE, ".z = 2", "log: &log {driver: json, max: 1}\nbase: &base\n  logging:\n    max: 2\n    !!merge <<: *log\nweb:\n  !!merge <<: *base\nz: 2\n", "log: &log {driver: json, max: 1}\nbase: &base\n  logging:\n    max: 1\n    driver: json\nweb:\n  !!merge <<: *base\nz: 2\n"),
    ("log: &log {d: 1}\nbase: &base\n  m:\n    <<: *log\n    a: 1\nweb:\n  <<: *base\nz: 1\n", "sort_keys(..)", "base: &base\n  m:\n    !!merge <<: *log\n    a: 1\nlog: &log {d: 1}\nweb:\n  !!merge <<: *base\nz: 1\n", "base: &base\n  m:\n    a: 1\n    d: 1\nlog: &log {d: 1}\nweb:\n  !!merge <<: *base\nz: 1\n"),
];

#[test]
fn test_the_merges_still_written_as_keys_10148() -> Result<()> {
    for (document, filter, yq, ours) in EXPANDED {
        let (stdout, code) = run_yq_stdin(filter, document, &[])?;
        assert_eq!((stdout.as_str(), code), (*ours, 0), "{filter}");
        assert_ne!(ours, yq, "{filter} now matches yq: move the row to ROWS");
    }
    Ok(())
}
