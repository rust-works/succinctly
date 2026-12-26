//! #9135: multiple group writes, mapping-key `del`, and variable-free `|=` / `with` updates after
//! an `as`-bound alias link or unlinked anchor copy preserve comments and alias links. Every
//! positive expected output was captured live from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const SHORT: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";
const DOC: &str = "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\n";
const DOC_X: &str = "x: 5 # xc\nb: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";
const SEQ: &str = "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n  - *i\n";
const NESTED_MAP: &str = "b: &b\n  d:\n    k: 1 # kc\n  e: 2 # ec\nc: *b # cc\nc2: *b\n";
const NESTED_ALIAS: &str = "k: &k\n  d: 7 # kd\nb: &b\n  d: *k # in\n  e: 2\nc: *b # cc\nc2: *b\n";
const MERGE: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  <<: *b\nc2: *b\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

/// Multiple post-rebind and post-admit group writes, including interleaved disjoint writes,
/// compound `+=`/`-=`, and pristine static non-alias reads.
#[test]
#[rustfmt::skip]
fn test_9135_multi_group_writes_after_unbind() -> Result<()> {
    check(SHORT, &[
        (".b as $x | .c = $x | .b.d = 9 | .b.e = 8", "b: &b\n  d: 9 # dc\n  e: 8\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
        (".b as $x | .c = $x | .b.d = 9 | .c2.e = 8", "b: &b\n  d: 9 # dc\n  e: 8\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
        (".b as $x | .c = $x | .b.d = 9 | .b.d = 10", "b: &b\n  d: 10 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
        (".x = 5 | .b as $x | .c = $x | .b.d = 9 | .b.e = 8", "b: &b\n  d: 9 # dc\n  e: 8\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 5 # cc\n"),
        (".b as $x | .x = 5 | .c = $x | .b.d = 9 | .c2.e = 8", "b: &b\n  d: 9 # dc\n  e: 8\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 5 # cc\n"),
        (".b as $x | .c = $x | .c.d = 9 | .b.d = 8 | .b.e = 7", "b: &b\n  d: 8 # dc\n  e: 7\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\n"),
        (".x = 5 | .c as $v | .c2 = $v | .b.d = 9 | .c2.e = 8", "b: &b\n  d: 9 # dc\n  e: 8\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | .b.d = 9 | .b.d = 10", "b: &b\n  d: 10 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | .b.d = 9 | .x = 6 | .c2.e = 8", "b: &b\n  d: 9 # dc\n  e: 8\nc: *b # cc\nc2: *b # cc\nx: 6\n"),
        (".x = 5 | .c as $v | .c2 = $v | .b.d = 9 | .c2.e += 1", "b: &b\n  d: 9 # dc\n  e: 3\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | .b.d += 1 | .c2.d += 1", "b: &b\n  d: 3 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | (.c2, .y) = $v | .b.d = 9 | .y.e = 8", "b: &b\n  d: 9 # dc\n  e: 8\nc: *b # cc\nc2: *b # cc\nx: 5\ny: *b # cc\n"),
    ])?;
    check(DOC_X, &[
        (".y = 1 | .c as $v | .c2 = $v | .b.d = 9 | .c2.e = .x", "x: 5 # xc\nb: &b\n  d: 9 # dc\n  e: 5 # xc\nc: *b # cc\nc2: *b # cc\ny: 1\n"),
        (".y = 1 | .c as $v | .c2 = $v | .b.d = 9 | .c2.e = .x | .x = 9", "x: 9 # xc\nb: &b\n  d: 9 # dc\n  e: 5 # xc\nc: *b # cc\nc2: *b # cc\ny: 1\n"),
        (".y = 1 | .c as $v | .c2 = $v | .b.d = .x | .c2.e = .x | .x = 9", "x: 9 # xc\nb: &b\n  d: 5 # xc\n  e: 5 # xc\nc: *b # cc\nc2: *b # cc\ny: 1\n"),
    ])?;
    check(SEQ, &[
        (".x = 5 | .l[1] as $v | .l[2] = $v | .l[0].p = 9 | .l[2].q[0] = 8", "l:\n  - &i\n    p: 9 # pc\n    q: [8, 2] # qc\n  - *i\n  - *i\nx: 5\n"),
        (".l[0] as $x | .l[1] = $x | .l[0].p = 9 | .l[2].q[0] = 8", "l:\n  - &i\n    p: 9 # pc\n    q: [8, 2] # qc\n  - p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n"),
    ])
}

/// Non-shifting mapping-key `del(...)` after an admitted alias link or unlinked anchor copy.
#[test]
#[rustfmt::skip]
fn test_9135_mapping_key_del_after_unbind() -> Result<()> {
    check(SHORT, &[
        (".x = 5 | .c as $v | .c2 = $v | del(.b.e)", "b: &b\n  d: 1 # dc\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | del(.c2.e)", "b: &b\n  d: 1 # dc\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | del(.c2.d)", "b: &b\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | del(.b.d, .c2.e)", "b: &b {}\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | del(.b.e) | .c2.d += 1 | .x = 6", "b: &b\n  d: 2 # dc\nc: *b # cc\nc2: *b # cc\nx: 6\n"),
        (".x = 5 | .c as $v | (.c2, .y) = $v | del(.x) | .y.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\ny: *b # cc\n"),
        (".x = 5 | .c as $v | (.c2, .y) = $v | .y.d = 9 | del(.x)", "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\ny: *b # cc\n"),
        (".b as $x | .c = $x | del(.b.e)", "b: &b\n  d: 1 # dc\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
        (".b as $x | .c = $x | del(.c2.e)", "b: &b\n  d: 1 # dc\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
        (".b as $x | .c = $x | del(.b.e) | .b.d = 9 | .c2.f = 3", "b: &b\n  d: 9 # dc\n  f: 3\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
        (".x = 5 | .b as $x | .c = $x | del(.b.e)", "b: &b\n  d: 1 # dc\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 5 # cc\n"),
    ])?;
    check(DOC, &[
        (".b as $x | .c = $x | del(.b.e)", "b: &b\n  d: 1 # dc\nc:\n  d: 1 # dc\n  e: 2 # ec\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".x = 5 | .b as $x | .c = $x | .b.d = 9 | .c2.e |= . + 1 | del(.x)", "b: &b\n  d: 9 # dc\n  e: 3 # ec\nc:\n  d: 1 # dc\n  e: 2 # ec\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
    ])?;
    check(SEQ, &[
        (".x = 5 | .l[1] as $v | .l[2] = $v | .l[0].p = 9 | del(.l[2].q)", "l:\n  - &i\n    p: 9 # pc\n  - *i\n  - *i\nx: 5\n"),
        (".l[0] as $x | .l[1] = $x | .l[0].p = 9 | del(.l[2].q)", "l:\n  - &i\n    p: 9 # pc\n  - p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n"),
    ])
}

/// Variable-free `|=` and `with` updates strictly below an anchor or alias, or at disjoint
/// non-alias positions.
#[test]
#[rustfmt::skip]
fn test_9135_group_updates_after_unbind() -> Result<()> {
    check(SHORT, &[
        (".x = 5 | .c as $v | .c2 = $v | .b.d |= . + 1", "b: &b\n  d: 2 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | .c2.d |= . + 1", "b: &b\n  d: 2 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | (.b.d, .c2.e) |= . + 1", "b: &b\n  d: 2 # dc\n  e: 3\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | .b.d |= . + 1 | .c2.e |= . + 2", "b: &b\n  d: 2 # dc\n  e: 4\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | .b.d |= . + 1 | del(.c2.e) | .x |= . + 1", "b: &b\n  d: 2 # dc\nc: *b # cc\nc2: *b # cc\nx: 6\n"),
        (".x = 5 | .c as $v | (.c2, .y) = $v | del(.x) | .y.d |= . + 1", "b: &b\n  d: 2 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\ny: *b # cc\n"),
        (".x = 5 | .c as $v | .c2 = $v | with(.c2.d; . += 1)", "b: &b\n  d: 2 # dc\n  e: 2\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".b as $x | .c = $x | .b.d |= . + 1", "b: &b\n  d: 2 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
        (".b as $x | .c = $x | with(.b.d; . += 1)", "b: &b\n  d: 2 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
    ])?;
    check(NESTED_MAP, &[
        (".x = 5 | .c as $v | .c2 = $v | with(.c2.d; .k = 9)", "b: &b\n  d:\n    k: 9 # kc\n  e: 2 # ec\nc: *b # cc\nc2: *b # cc\nx: 5\n"),
        (".b as $x | .c = $x | with(.c2.d; .k = 9)", "b: &b\n  d:\n    k: 9 # kc\n  e: 2 # ec\nc:\n  d:\n    k: 1 # kc\n  e: 2 # ec\nc2: *b\n"),
    ])
}

/// Soundness guards: chains that replace/delete an anchor or alias root, shift array items,
/// overwrite a pending copy target, bind before a `del`, or touch nested aliases or `<<` merges
/// fall back conservatively without misattributing comments or aliases.
#[test]
#[rustfmt::skip]
fn test_9135_unbind_more_sound_bailouts() -> Result<()> {
    for (doc, filter, must, forbid) in [
        (SHORT, ".x = 5 | .c as $v | .c2 = $v | del(.c)", "", "c2: *b # cc\n"),
        (SHORT, ".x = 5 | .c as $v | .c2 = $v | del(.b)", "", "c2: *b # cc\n"),
        (SHORT, ".x = 5 | .c as $v | .c2 = $v | .c |= 7", "", "c2: *b # cc\n"),
        (SHORT, r#".x = 5 | .c as $v | .c2 = $v | .c2 |= (. + {"f": 3})"#, "", "c2: *b # cc\n"),
        (SHORT, ".x = 5 | .c as $v | .c2 = $v | with(.c2; .d = 9)", "", "c2: *b # cc\n"),
        (SHORT, ".b as $x | del(.x) | .c = $x | .b.d = 9", "c: *b # cc\n", "c2: *b # cc\n"),
        (DOC_X, ".y = 1 | .c as $v | .c2 = $v | .b.d = .x | .c2.d = 10", "d: 10 # dc\n", "c2: *b # cc\n"),
        (DOC_X, r#".y = 1 | .c as $v | .c2 = $v | .b.d |= eval("parent(2).x = 99 | 2") | .c2.e = .x"#, "x: 99 # xc\n", "c2: *b # cc\n"),
        (DOC_X, r#".x = 5 | .c as $v | .c2 = $v | .b.d |= eval("del(.)")"#, "c: *b # cc\n", "c2: *b # cc\n"),
        ("x: 5 # xc\nb: &b\n  d: [1, 2]\nc: *b # cc\nc2: *b\n", r#".y = 1 | .c as $v | .c2 = $v | .b.d |= {"0": 1} | .c2.d[0] = .x"#, "c: *b # cc\n", "c2: *b # cc\n"),
        ("b: &b\n  d: 1 # dc\nc: *b # cc\nc2: *b\nm:\n  1: a # one\n", r#".x = 5 | .b as $x | del(.m["1"]) | .c = $x | .b.d = 9"#, "c: *b # cc\n", "c2: *b # cc\n"),
        (SEQ, ".x = 5 | .l[1] as $v | .l[2] = $v | del(.l[1])", "p: 'x' # pc\n", ""),
        (SEQ, ".x = 5 | .l[1] as $v | .l[2] = $v | del(.l[0].q[0])", "p: 'x' # pc\n", ""),
        (NESTED_ALIAS, ".x = 5 | .c as $v | .c2 = $v | del(.b.e)", "c2: *b\n", "c2: *b # cc\n"),
        (NESTED_ALIAS, ".x = 5 | .c as $v | .c2 = $v | .b.e |= . + 1", "c2: *b\n", "c2: *b # cc\n"),
        (MERGE, ".x = 5 | .c2 as $v | .y = $v | del(.b.e)", "!!merge <<: *b\n", ""),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}: {out}");
        assert!(must.is_empty() || out.contains(must), "{filter}: {out}");
        assert!(forbid.is_empty() || !out.contains(forbid), "{filter}: {out}");
    }
    Ok(())
}
