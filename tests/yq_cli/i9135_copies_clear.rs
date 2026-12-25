//! #9135: copies clear of aliases keep their comments across compound (`+=`, `-=`, `*=`),
//! update (`|=`, `with`), `del`, direct/container alias replacement, chained copies, and documents
//! with untouched `<<` merges. Positive outputs were captured live from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\n";
const SEQ: &str = "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n  - *i\n";
const MERGE: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  <<: *b\nc2: *b\n";
const MERGE_ONLY: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  <<: *b\n";
const LIST_MERGE: &str = "a: &a\n  d: 1 # dc\n  e: 2\nl: &l [*a]\nm:\n  <<: *l\n  k: 3\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

/// Compound (`+=`, `-=`, `*=`), update (`|=`, `with`), and `del` writes below or on a copy keep
/// the copied node's comments.
#[test]
#[rustfmt::skip]
fn test_9135_copies_clear_compound_update_and_del() -> Result<()> {
    check(DOC, &[
        (".x = .b | .x.d += 1 | .x.e = 8", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 2 # dc\n  e: 8\n"),
        (".x = .b | (.x.d, .x.e) = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 9 # dc\n  e: 9\n"),
        (".x = .b | .x += {\"f\": 3}", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 1 # dc\n  e: 2\n  f: 3\n"),
        (".x = .b | .x.d += .m.r", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 2 # dc\n  e: 2\n"),
        (".x = .b | .x.d -= .m.r", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 0 # dc\n  e: 2\n"),
        (".x = .b | .x.z += .m | .x.z.r = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 1 # dc\n  e: 2\n  z:\n    r: 9 # rc\n"),
        (".x = .b | .x.d -= 1 | .x.e = 8", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 0 # dc\n  e: 8\n"),
        (".x = .b | .x.d -= 1 | .x.e = .m.r", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 0 # dc\n  e: 1 # rc\n"),
        (".x = .b | .x.d -= 1 | .", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 0 # dc\n  e: 2\n"),
        (".x = .b | .x.d *= 2", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 2 # dc\n  e: 2\n"),
        (".x = .b | .x.d *= .m.r", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 1 # dc\n  e: 2\n"),
        (".x = .b | .x *= {\"f\": 3}", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 1 # dc\n  e: 2\n  f: 3\n"),
        (".x = .b | .x.d |= . + 1 | .x.e = 8", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 2 # dc\n  e: 8\n"),
        (".x = .b | .x |= (.d = 9 | .e = 8)", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 9 # dc\n  e: 8\n"),
        (".x = .b | with(.x; .d += 1)", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 2 # dc\n  e: 2\n"),
        (".x = .b | del(.x.e)", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 1 # dc\n"),
        (".x = .b | with(.x.e; del(.))", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 1 # dc\n"),
    ])?;
    check(SEQ, &[
        (".x = .l[0] | .x.q += [3]", "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n  - *i\nx:\n  p: 'x' # pc\n  q: [1, 2, 3] # qc\n"),
        (".x = .l[0] | .x.p += \"y\"", "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n  - *i\nx:\n  p: 'xy' # pc\n  q: [1, 2] # qc\n"),
        (".x = .l[0] | del(.x.q[0])", "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n  - *i\nx:\n  p: 'x' # pc\n  q: [2] # qc\n"),
        (".x = .l[0] | del(.x.q[])", "l:\n  - &i\n    p: 'x' # pc\n    q: [1, 2] # qc\n  - *i\n  - *i\nx:\n  p: 'x' # pc\n  q: [] # qc\n"),
    ])
}

/// Replacing an alias directly with a copy or a closed literal, `as` chains with updates/compound/
/// `del` writes below the copy, and multiple or chained copies.
#[test]
#[rustfmt::skip]
fn test_9135_copies_clear_alias_replace_as_and_multi_copy() -> Result<()> {
    check(DOC, &[
        (".c = .b | .c.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".c = .b | .c.d += 1", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 2 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".c = .b | .x = .c | .x.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 1 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 1 # rc\nx:\n  d: 9 # dc\n  e: 2\n"),
        (".c = .b | .c2 = .b | .c.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: # cc\n  d: 1 # dc\n  e: 2\nm:\n  r: 1 # rc\n"),
        (".c |= 5 | .b as $x | .c = $x | .c.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".c = 5 | .b as $x | .c = $x | .c.d += 1", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 2 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".c = 5 | .b as $x | .c = $x | .c.d -= 1", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 0 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".c = 5 | .b as $x | .c = $x | .c.d |= 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".c = 5 | .b as $x | .c = $x | .c.d |= . + 1", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 2 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".c = 5 | .b as $x | .c = $x | with(.c; .d = 9)", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 9 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".c = 5 | .b as $x | .c = $x | del(.c.e)", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 1 # dc\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".c = 5 | .b as $x | .c = $x | .c.d += .m.r", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  d: 2 # dc\n  e: 2\nc2: *b\nm: # cc\n  r: 1 # rc\n"),
        (".x = .b | .y = .b | .x.d = 9 | .y.e = 8", "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\nm:\n  r: 1 # rc\nx:\n  d: 9 # dc\n  e: 2\ny:\n  d: 1 # dc\n  e: 8\n"),
        (".x = .b | .x.d = 9 | .c = {\"z\": 1}", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  z: 1\nc2: *b\nm: # cc\n  r: 1 # rc\nx:\n  d: 9 # dc\n  e: 2\n"),
    ])
}

/// Documents with untouched `<<` merges (with or without standalone aliases, and with `<<: *list`).
#[test]
#[rustfmt::skip]
fn test_9135_copies_clear_with_untouched_merges() -> Result<()> {
    check(MERGE, &[
        (".x = .b | .x.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  !!merge <<: *b\nc2: *b\nx:\n  d: 9 # dc\n  e: 2\n"),
        (".x = .b | .x.d += 1", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  !!merge <<: *b\nc2: *b\nx:\n  d: 2 # dc\n  e: 2\n"),
        (".c2 = 5 | .c2 = .b | .c2.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  !!merge <<: *b\nc2:\n  d: 9 # dc\n  e: 2\n"),
    ])?;
    check(MERGE_ONLY, &[
        (".x = .b | .x.d = 9", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  !!merge <<: *b\nx:\n  d: 9 # dc\n  e: 2\n"),
        (".x = .b | del(.x.e)", "b: &b\n  d: 1 # dc\n  e: 2\nc:\n  !!merge <<: *b\nx:\n  d: 1 # dc\n"),
    ])?;
    // Note: succinctly preserves plain `<<: *l` for list-alias merges (without adding `!!merge`);
    // the copied `x.d` preserves `# dc`.
    check(LIST_MERGE, &[
        (".x = .a | .x.d = 9", "a: &a\n  d: 1 # dc\n  e: 2\nl: &l [*a]\nm:\n  <<: *l\n  k: 3\nx:\n  d: 9 # dc\n  e: 2\n"),
    ])
}

/// Chains that touch an anchor, live alias, `<<` merge, shifting `del`, or update escape bail out
/// soundly without misattributing comments.
#[test]
fn test_9135_copies_clear_sound_bailouts() -> Result<()> {
    for filter in [
        ".x = .b | .x.d = 9 | .c.e = 3",
        ".x = .b | .x.d += 1 | .b.e += 1",
        ".x += .b | .x.d = 9",
        ".x = .b | .x.d -= 1 | .b.e = 8",
        ".x = .b | .x.d -= 1 | .x.e = .c",
        ".x = .b | .x.d -= 1 | .x.e = (.m.r + 1)",
        ".x = .b | .x.d = 9 | .b.e -= 1",
        ".x = .b | .x.d *= .b.e",
        ".x = .b | .b.e |= . + 1 | .x.d = 9",
        ".x = .b | .x.d |= (. + (parent | .e))",
        ".x = .b | .x.d = 9 | sort_keys(..)",
        ".x = 5 | .c as $v | .c2 = $v | .c2.d |= . + 1",
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert!(out.contains("c: *b # cc\n"), "{filter}: {out}");
    }
    let (out, code) = run_yq_stdin("(.c, .c.d) = {\"d\": 9} | .x = .b | .x.e -= 1", DOC, &[])?;
    assert_eq!(code, 0);
    assert!(out.contains("c2: *b\n"), "{out}");
    assert!(out.contains("b: &b\n  d:\n    d: 9\n"), "{out}");
    for filter in [
        ".x = .l[0] | .x.p = 9 | del(.l[2])",
        ".x = .l[0] | .x.p = 9 | del(.l[1], .l[2])",
    ] {
        let (out, code) = run_yq_stdin(filter, SEQ, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert!(out.contains("p: 'x' # pc\n"), "{filter}: {out}");
        assert!(out.contains("x:\n  p: 9\n"), "{filter}: {out}");
    }
    for filter in [".x = .c | .x.d = 9", ".x = .b | .x.d = 9 | .c.d = 3"] {
        let (out, code) = run_yq_stdin(filter, MERGE, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert!(out.contains("c:\n  !!merge <<: *b\n"), "{filter}: {out}");
    }
    Ok(())
}
