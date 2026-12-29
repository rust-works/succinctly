//! #9135: a copy of an anchored node, made through a variable or not, keeps the node's comments
//! when a later write goes below the copy, the anchor or another alias. Every expected output was
//! captured from yq v4.53.3, except those of the last test, which pins recorded limitations.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\n";
const SHORT: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";
const SEQ: &str = "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n  - *i\n";
const MERGE: &str = "b: &b\n  d: 1 # dc\nc:\n  <<: *b\nc2: *b\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

/// The write goes below the copy.
#[test]
#[rustfmt::skip]
fn test_9135_a_copy_keeps_its_comments_past_a_write_below_it() -> Result<()> {
    check(SHORT, &[
        (".c = 5 | .b as $x | .c = $x | .c.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\n"),
        (".c = 5 | .b as $x | .c |= $x | .c.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\n"),
        (".c = 5 | .c = .b | .c.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\n"),
        (".x = .b | .x.d += 1", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx:\n  d: 2 # dc\n  e: 2\n"),
        (".x = .b | .x.d |= 9", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx:\n  d: 9 # dc\n  e: 2\n"),
        (".c = {\"d\": 1} | .c = .b | .c.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\n"),
    ])?;
    check(DOC, &[
        (".y = 1 | .b as $x | .y = $x | .y.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\ny:\n  d: 9 # dc\n  e: 2\n"),
        (".x = .b | .x.d = 9 | .x.e = 8", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 9 # dc\n  e: 8\n"),
        (".x = .m | . | .x.r = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  r: 9 # rc\n"),
        (".x = .b | .x.d = 9 | .c = 4", "b: &b\n  d: 1 # dc\n  e: 2\nc: 4 # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 9 # dc\n  e: 2\n"),
    ])?;
    check(SEQ, &[
        (".l[1] = 5 | .l[0] as $x | .l[1] = $x | .l[1].p = 9", "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - p: 9 # pc\n    q: [1, 2] # qc\n  - *i\n"),
        (".l[1] = 5 | .l[1] = .l[0] | .l[1].q[0] = 9", "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - p: 'x' # pc\n    q: [9, 2] # qc\n  - *i\n"),
    ])?;
    check(MERGE, &[(".x = .b | .x.d = 9", "b: &b\n  d: 1 # dc\nc:\n  !!merge <<: *b\nc2: *b\nx:\n  d: 9 # dc\n")])
}

/// The write goes through the anchor or another alias, after a rebind that made one or more
/// disjoint copies: the comment of the replaced alias is deferred or dropped as yq does.
#[test]
#[rustfmt::skip]
fn test_9135_a_first_copy_drops_the_replaced_alias_comment() -> Result<()> {
    check(SHORT, &[
        (".b as $x | .c = $x | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
        (".b as $x | .c = $x | .c2.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
        (".b as $x | .c |= $x | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\n"),
        (".b as $x | .c = $x | .c.d = 9 | .b.d = 8", "b: &b\n  d: 8 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\n"),
        (".b.d as $x | .c = $x | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc: 1 # dc\nc2: *b\n"),
        (".b as $x | (.c, .c2) = $x | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: # cc\n  d: 1 # dc\n  e: 2\n"),
        (".x = 5 | .b as $x | .c = $x | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 5 # cc\n"),
        (".b as $x | .x = 5 | .c = $x | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 5 # cc\n"),
        (".x = 5 | .b as $x | (.c, .c2) = $x | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: # cc\n  d: 1 # dc\n  e: 2\nx: 5\n"),
        (".b as $x | .x = 5 | .c = $x | .c2.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 5 # cc\n"),
        (".x = 5 | .b as $x | .c |= $x | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 5 # cc\n"),
        (".b as $x | .x = 5 | .c |= $x | .c2.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 5 # cc\n"),
        (".x = 5 | .b as $x | .c = $x | .b.d = 9 | .x = 6", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nx: 6 # cc\n"),
        (".b as $x | (.c, .c2) = $x | .b.d += 1", "b: &b\n  d: 2 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: # cc\n  d: 1 # dc\n  e: 2\n"),
        (".y = 1 | .b as $x | .x = 5 | .c = $x | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\ny: 1 # cc\nx: 5\n"),
        (".y = 1 | .b as $x | .x = 5 | .c = $x | .c2.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\ny: 1 # cc\nx: 5\n"),
    ])?;
    check(DOC, &[
        (".m as $x | .y = $x | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\ny:\n  r: 1 # rc\n"),
        (".b as $x | .c = $x | .m.r = 3 | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 3 # rc\n"),
    ])?;
    check(SEQ, &[
        (".x = 5 | .l[0] as $x | .l[1] = $x | .l[0].p = 9", "l:\n  - &i\n    p: 9 # pc\n    q: [1, 2] # qc\n  - p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\nx: 5\n"),
        (".l[0] as $x | .x = 5 | .l[1] = $x | .l[0].p = 9", "l:\n  - &i\n    p: 9 # pc\n    q: [1, 2] # qc\n  - p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\nx: 5\n"),
        (".l[0] as $x | (.l[1], .l[2]) = $x | .l[0].p = 9", "l:\n  - &i\n    p: 9 # pc\n    q: [1, 2] # qc\n  - p: 'x' # pc\n    q: [1, 2] # qc\n  - p: 'x' # pc\n    q: [1, 2] # qc\n"),
    ])
}

/// Chains that are not followed: the copy loses the comments, and no other node takes them
/// (docs/compliance/yq/limitations.md).
#[test]
#[rustfmt::skip]
fn test_9135_a_copy_in_a_chain_that_is_not_followed_loses_its_comments() -> Result<()> {
    check(SHORT, &[
        (".x = .b | .x.d = 9 | .b.e = 3", "b: &b\n  d: 1 # dc\n  e: 3\nc: *b # cc\nc2: *b\nx:\n  d: 9\n  e: 2\n"),
        (".b as $x | .b.z = $x | .c.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\n  z:\n    d: 1\n    e: 2\nc: *b # cc\nc2: *b\n"),
    ])?;
    check(SEQ, &[
        (".x = .l | .x[0].p = 9", "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n  - *i\nx:\n  - p: 9\n    q:\n      - 1\n      - 2\n  - *i\n  - *i\n"),
        (".x = .l[0] | .x.p = 9 | .l[-1] = 5", "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n  - 5\nx:\n  p: 9\n  q:\n    - 1\n    - 2\n"),
    ])
}
