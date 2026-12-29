//! #9135: an alias copied through a variable stays an alias, with its comment, when another stage
//! replaces or deletes the alias it was copied from (`.c as $v | .y = $v | del(.c)`). Every expected
//! output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const PLAIN: &str = "b: &b\n  d: 1 # dc\n  e: 2\nc: *b # cc\nc2: *b\n";
const DOC: &str = "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: *b # cc\nc2: *b # c2c\nm:\n  r: 1 # rc\n";
const REAL: &str =
    "x-base: &base\n  image: alpine # img\n  tty: true\nservices:\n  web: *base # front\n  api: *base\n";
const SCALAR: &str = "k: &k 'v' # kc\nl:\n  - *k # l0\n  - &f {a: 1}\nm: *k # mc\ng: *f # gc\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

/// `$v` holds the alias: deleting its key before or after the copy is a rename.
#[test]
#[rustfmt::skip]
fn test_9135_a_renamed_alias_stays_an_alias() -> Result<()> {
    check(DOC, &[
        (".c as $v | .y = $v | del(.c)", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  r: 1 # rc\ny: *b # cc\n"),
        (".c as $v | del(.c) | .y = $v", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  r: 1 # rc\ny: *b # cc\n"),
        (".c as $v | del(.c) | .c = $v", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  r: 1 # rc\nc: *b # cc\n"),
        (".c as $v | del(.c) | .c2 = $v", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc2: *b # cc\nm:\n  r: 1 # rc\n"),
        (".c as $v | del(.c) | (.c2, .y) = $v", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc2: *b # cc\nm:\n  r: 1 # rc\ny: *b # cc\n"),
        (".x = 5 | .c as $v | .y = $v | del(.c)", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  r: 1 # rc\nx: 5\ny: *b # cc\n"),
        (".x = 5 | .c as $v | (.c2, .y) = $v | del(.c)", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc2: *b # cc\nm:\n  r: 1 # rc\nx: 5\ny: *b # cc\n"),
        (".c as $v | .m.n = $v | del(.c, .m.r)", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  n: *b # cc\n"),
        (".c as $v | .y = $v | del(.c, .c2)", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nm:\n  r: 1 # rc\ny: *b # cc\n"),
        (".c as $v | .c2 as $w | .y = $v | .z = $w | del(.c) | del(.c2)", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nm:\n  r: 1 # rc\ny: *b # cc\nz: *b # c2c\n"),
        (".c as $v | .y = $v | del(.c) | .w = .y", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  r: 1 # rc\ny: *b # cc\nw: *b # cc\n"),
        (".c as $v | .y = $v | del(.c) | .y as $u | .w = $u", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  r: 1 # rc\ny: *b # cc\nw: *b # cc\n"),
    ])?;
    check(REAL, &[
        (".services.web as $s | .services.front = $s | del(.services.web)", "x-base: &base\n  image: alpine # img\n  tty: true\nservices:\n  api: *base\n  front: *base # front\n"),
        (".services.web as $s | del(.services.web) | .services.front = $s", "x-base: &base\n  image: alpine # img\n  tty: true\nservices:\n  api: *base\n  front: *base # front\n"),
    ])?;
    check(SCALAR, &[
        (".m as $v | .n = $v | del(.m)", "k: &k 'v' # kc\nl:\n  - *k # l0\n  - &f {a: 1}\ng: *f # gc\nn: *k # mc\n"),
        (".g as $v | del(.g) | .h = $v | .l[0] = 1", "k: &k 'v' # kc\nl:\n  - 1 # l0\n  - &f {a: 1}\nm: *k # mc\nh: *f # gc\n"),
    ])
}

/// A write over the alias that was copied leaves the copy as it is; two aliases can swap.
#[test]
#[rustfmt::skip]
fn test_9135_a_replaced_alias_leaves_its_copies() -> Result<()> {
    check(DOC, &[
        (".x = 5 | .c as $v | .c2 = $v | .c = 7", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: 7 # cc\nc2: *b # cc\nm:\n  r: 1 # rc\nx: 5\n"),
        (r#".x = 5 | .c as $v | .y = $v | .c = "s""#, "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: s # cc\nc2: *b # c2c\nm:\n  r: 1 # rc\nx: 5\ny: *b # cc\n"),
        (".c as $v | .c2 = $v | .c |= 7", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: 7 # cc\nc2: *b # cc\nm:\n  r: 1 # rc\n"),
        (".x = 5 | .c as $v | .c2 = $v | .c = null", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: null # cc\nc2: *b # cc\nm:\n  r: 1 # rc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | (.c, .m.r) = 7", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: 7 # cc\nc2: *b # cc\nm:\n  r: 7 # rc\nx: 5\n"),
        (r#".c as $v | .c = "k" | .c2 = $v"#, "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: k # cc\nc2: *b # cc\nm:\n  r: 1 # rc\n"),
        (".c = 5 | .c2 as $x | .c = $x | .c2 = 8", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: *b # c2c\nc2: 8 # c2c\nm:\n  r: 1 # rc\n"),
        (".c as $v | .c2 as $w | .c = $w | .c2 = $v", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: *b # c2c\nc2: *b # cc\nm:\n  r: 1 # rc\n"),
        (".x = 5 | .c as $v | .c2 as $w | .c = $w | .c2 = $v", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: *b # c2c\nc2: *b # cc\nm:\n  r: 1 # rc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | .c = 7 | .z = .b.d", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc: 7 # cc\nc2: *b # cc\nm:\n  r: 1 # rc\nx: 5\nz: 1 # dc\n"),
        (".b as $x | .c = $x | .c2 = 7", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc:\n  d: 1 # dc\n  e: 2 # ec\nc2: 7 # c2c\nm: # cc\n  r: 1 # rc\n"),
        (".b as $x | .c = $x | del(.c2)", "b: &b\n  d: 1 # dc\n  e: 2 # ec\nc:\n  d: 1 # dc\n  e: 2 # ec\nm: # cc\n  r: 1 # rc\n"),
    ])?;
    check(REAL, &[
        (".services.web as $a | .services.api as $b | .services.web = $b | .services.api = $a", "x-base: &base\n  image: alpine # img\n  tty: true\nservices:\n  web: *base # front\n  api: *base # front\n"),
    ])
}

/// The copy follows its anchor when a write through the group comes before or after.
#[test]
#[rustfmt::skip]
fn test_9135_a_write_through_the_group_reaches_the_copy() -> Result<()> {
    check(DOC, &[
        (".c as $v | .y = $v | del(.c) | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  r: 1 # rc\ny: *b # cc\n"),
        (".c as $v | .y = $v | del(.c) | .y.d = 9", "b: &b\n  d: 9 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  r: 1 # rc\ny: *b # cc\n"),
        (".c as $v | .y = $v | del(.c) | .c2.d |= . + 1", "b: &b\n  d: 2 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  r: 1 # rc\ny: *b # cc\n"),
        (".x = 5 | .c as $v | .y = $v | del(.c) | .c2.d = 9", "b: &b\n  d: 9 # dc\n  e: 2 # ec\nc2: *b # c2c\nm:\n  r: 1 # rc\nx: 5\ny: *b # cc\n"),
        (".x = 5 | .c as $v | .c2 = $v | .b.d = 9 | .c = 7", "b: &b\n  d: 9 # dc\n  e: 2 # ec\nc: 7 # cc\nc2: *b # cc\nm:\n  r: 1 # rc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | .b.d = 9 | del(.c)", "b: &b\n  d: 9 # dc\n  e: 2 # ec\nc2: *b # cc\nm:\n  r: 1 # rc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | del(.b.e) | del(.c)", "b: &b\n  d: 1 # dc\nc2: *b # cc\nm:\n  r: 1 # rc\nx: 5\n"),
        (".x = 5 | .c as $v | .c2 = $v | .c |= 7 | .b.d = 9", "b: &b\n  d: 9 # dc\n  e: 2 # ec\nc: 7 # cc\nc2: *b # cc\nm:\n  r: 1 # rc\nx: 5\n"),
        (".c as $v | .c2 = $v | .c = 7 | .c2.d += 1", "b: &b\n  d: 2 # dc\n  e: 2 # ec\nc: 7 # cc\nc2: *b # cc\nm:\n  r: 1 # rc\n"),
    ])
}

/// The write reaches the anchor through the alias that was put back, however it was taken away.
#[test]
#[rustfmt::skip]
fn test_9135_a_write_below_an_alias_put_back_keeps_it() -> Result<()> {
    check(PLAIN, &[
        (".c as $v | del(.c) | .c = $v | .c.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc2: *b\nc: *b # cc\n"),
        (".c as $v | del(.c) | .c = $v | .c.d += 1", "b: &b\n  d: 2 # dc\n  e: 2\nc2: *b\nc: *b # cc\n"),
        (".c as $v | del(.c) | .c = $v | .c.d |= . + 1", "b: &b\n  d: 2 # dc\n  e: 2\nc2: *b\nc: *b # cc\n"),
        (".c as $v | del(.c) | .c = $v | del(.c.d)", "b: &b\n  e: 2\nc2: *b\nc: *b # cc\n"),
        (".c as $v | del(.c) | .c = $v | with(.c; .d = 9)", "b: &b\n  d: 9 # dc\n  e: 2\nc2: *b\nc: *b # cc\n"),
        (".x = 5 | .c as $v | .c = 5 | .c = $v | .c.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx: 5\n"),
        (".c as $v | .x = 5 | .c = 5 | .c = $v | .c.d = 9", "b: &b\n  d: 9 # dc\n  e: 2\nc: *b # cc\nc2: *b\nx: 5\n"),
        (".c2 as $x | .x = 5 | .c = 5 | .c = $x | .c.e = 4", "b: &b\n  d: 1 # dc\n  e: 4\nc: *b # cc\nc2: *b\nx: 5\n"),
        (".c2 as $x | .x = 5 | .c = 5 | .c = $x | .c2 = 1 | .c.e = 4", "b: &b\n  d: 1 # dc\n  e: 4\nc: *b # cc\nc2: 1\nx: 5\n"),
    ])
}
