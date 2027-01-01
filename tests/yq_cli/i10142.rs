//! #10142: `explode` behind a static navigation in a document that holds an alias
//! (`.d | explode(.)`), which was refused. Every row was captured from yq v4.53.3, except those of
//! [`RESOLVED`].

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

/// `(document, flags, filter, expected output)`.
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const ISSUE: &str = "a: &x {p: 1}\nd: {q: *x}\n";

/// Two nodes that are an alias themselves, one of them a scalar.
const ALIAS: &str = "a: &x {p: {k: 1}}\nb: *x\nn: &n \"1\"\ns: *n\n";

/// A merge, comments beside anchors and aliases, and both collection styles.
const BLOCK: &str = "# top\na: &x\n  p: 1 # one\n  q: \"s\"\nb: # lb\n  <<: *x\n  z: 2\nc:\n  - *x\n  - 7\nd:\n  i: *x # ix\n  j: {m: *x}\n";

/// A merge source that merges another.
const NESTED: &str = "z: &z {p: 0}\na: &x {p: 1, <<: *z}\nd: {<<: *x}\n";

/// Two merge sources with the same key, in one `<<`, and in two.
const LIST: &str = "y: &y {p: 0}\na: &x {p: 1}\nd: {<<: [*y, *x]}\n";
const TWO_KEYS: &str = "y: &y {p: 0}\na: &x {p: 1}\nd: {<<: *y, <<: *x}\n";

/// A merge source whose merge key is one by its tag alone.
const TAGGED: &str = "z: &z {p: 0}\na: &x {p: 1, !!merge m: *z}\nd: {<<: *x}\n";

#[rustfmt::skip]
const AS_YQ: &[Row] = &[
    (ISSUE, &[], ".d | explode(.)", "{q: {p: 1}}\n"),
    (ISSUE, &["-P"], ".d | explode(.)", "q:\n  p: 1\n"),
    (ISSUE, &["-o=json", "-I=0"], ".d | explode(.)", "{\"q\":{\"p\":1}}\n"),
    (ISSUE, &[], ".d | explode(.q)", "{q: {p: 1}}\n"),
    (ISSUE, &[], ".d | explode(.) | .q", "{p: 1}\n"),
    (ISSUE, &[], ".d | explode(.q) | .q.p", "1\n"),
    (ISSUE, &[], ".d.q | explode(.)", "{p: 1}\n"),
    (ISSUE, &[], ".a | explode(.)", "{p: 1}\n"),
    (ISSUE, &[], ".d? | explode(.)", "{q: {p: 1}}\n"),
    (ISSUE, &[], ".[\"d\"] | explode(.)", "{q: {p: 1}}\n"),
    (ALIAS, &[], ".b | explode(.)", "{p: {k: 1}}\n"),
    (ALIAS, &[], ".b | explode(.) | .p", "{k: 1}\n"),
    (ALIAS, &[], ".b.p | explode(.)", "{k: 1}\n"),
    (ALIAS, &[], ".b.p.k | explode(.)", "1\n"),
    (ALIAS, &[], ".s | explode(.)", "1\n"),
    (BLOCK, &[], ".b | explode(.)", "p: 1 # one\nq: \"s\"\nz: 2\n"),
    (BLOCK, &[], ".b.p | explode(.)", "1\n"),
    (BLOCK, &[], ".c | explode(.)", "- p: 1 # one\n  q: \"s\"\n- 7\n"),
    (BLOCK, &[], ".c[0] | explode(.)", "p: 1 # one\nq: \"s\"\n"),
    (BLOCK, &[], ".c | explode(.[0])", "- p: 1 # one\n  q: \"s\"\n- 7\n"),
    (BLOCK, &[], ".d | explode(.)", "i:\n  p: 1 # one\n  q: \"s\"\nj: {m: {p: 1, # one\n    q: \"s\"}}\n"),
    (BLOCK, &[], ".d | explode(.) | .j", "{m: {p: 1, # one\n    q: \"s\"}}\n"),
    (BLOCK, &[], ".d.i | explode(.)", "p: 1 # one\nq: \"s\"\n"),
    ("a: &x {p: 1}\nd: {q: *x}\n---\nd: {q: 2}\n---\na: &x 3\nd: [*x]\n", &[], ".d | explode(.)", "{q: {p: 1}}\n---\n{q: 2}\n---\n[3]\n"),
    ("- &x {p: 1}\n- # dash\n  k: *x\n", &[], ".[1] | explode(.)", "# dash\nk: {p: 1}\n"),
];

/// Written as the values they stand for where yq leaves an alias or an anchor (`limitations.md`):
/// `{k: &w 1, l: *w}`, `{q: *x, r: {p: 1}}` and `*x`, whose node has the `n` that the path made.
/// The last is `{k: 1}` in yq, which drops what a merge written in place holds.
#[rustfmt::skip]
const RESOLVED: &[Row] = &[
    ("a: &x {k: &w 1, l: *w}\nb: *x\n", &[], ".b | explode(.)", "{k: 1, l: 1}\n"),
    ("a: &x {p: 1}\nd: {q: *x, r: *x}\n", &[], ".d | explode(.r)", "{q: {p: 1}, r: {p: 1}}\n"),
    ("a: &x {p: 1}\nb: *x\n", &[], ".b | explode(.n)", "{p: 1, n: null}\n"),
    ("a: &x {p: 1}\nd: {k: 1, <<: {r: *x}}\n", &[], ".d | explode(.)", "{k: 1, r: {p: 1}}\n"),
];

#[test]
fn explode_behind_a_static_navigation_10142() -> Result<()> {
    for (input, flags, filter, want) in AS_YQ.iter().chain(RESOLVED) {
        let (out, code) = run_yq_stdin(filter, input, flags)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{flags:?} {filter} over {input:?}"
        );
    }
    Ok(())
}

/// Still refused: a navigation that is no path to one existing node, one through a `<<` key, and
/// one that a stage other than a static navigation follows. So is a document with a mapping that
/// merges several sources or one that merges itself, whose merged member is not one value in yq:
/// `.d.p | explode(.)` is `0` over `NESTED` and `TAGGED`, where `.d | explode(.) | .p` prints `1`
/// and then `0`, and over `LIST` the two are `1` and `0`.
#[test]
fn explode_behind_another_navigation_is_still_refused_10142() -> Result<()> {
    for (input, filter) in [
        (ISSUE, ".d[] | explode(.)"),
        (ISSUE, ".zz | explode(.)"),
        (ISSUE, ".d | explode(.) | .q = 5"),
        ("a: &x {p: 1}\nb: {<<: *x}\n", ".b[\"<<\"] | explode(.)"),
        (NESTED, ".d.p | explode(.)"),
        (NESTED, ".d | explode(.)"),
        (NESTED, ".d | explode(.) | .p"),
        (LIST, ".d.p | explode(.)"),
        (LIST, ".d | explode(.p) | .p"),
        (TWO_KEYS, ".d.p | explode(.)"),
        (TAGGED, ".d.p | explode(.)"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains("#2679"), "{filter}: {err}");
    }
    Ok(())
}
