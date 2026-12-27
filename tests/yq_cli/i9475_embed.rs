//! #9475 follow-up: embedded missing-key/list-padding metadata targets, multi-write embedded RHS,
//! navigated metadata writes, and disjoint-list non-fixed targets (live-verified on yq v4.53.3).

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

type Rows = &'static [(&'static str, &'static str)];
type ExtraCase = (&'static str, &'static [&'static str], Rows);

const DOC: &str = "n: 5\ns: [4, 6]\nm: {p: 1, q: [2]}\n";
const BLOCK_SEQ: &str = "s:\n  - 4\n  - 6\nn: 5\n";
const BLOCK_MAP: &str = "m:\n  p: 1\n  q: [2]\nn: 5\n";
const TWO_LISTS: &str = "s:\n  - 4\n  - 6\nt:\n  - 1\n  - 2\n";
const ITEMS_MAP: &str = "a:\n  - m:\n      p: 1\n      q: [2]\n  - m:\n      p: 3\n      q: [4]\n";

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[rustfmt::skip]
const EMBED_MISSING_AND_MULTI: Rows = &[
    (r#"select(.zz line_comment = (.s[0] = 9 | "c"))"#, "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"select(.zz style = (.s[0] = 9 | "double"))"#, "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    ("select(.zz line_comment = (.s[0] = 9))", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    ("select(.zz line_comment = (.s[0] = 9 | .n))", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"(.zz line_comment = (.s[0] = 9 | "c")) as $x | ."#, "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"(.zz line_comment = (.s[0] = 9 | "c") | true) and has("zz")"#, "false"),
    (r#"[((.zz line_comment = (.s[0] = 9 | "c") | .n) + .s[0]), .]"#, "- 14\n- n: 5\n  s: [9, 6]\n  m: {p: 1, q: [2]}"),
    (r#"[((.zz line_comment = (.s[0] = 9 | "c") | .n) != 4), .]"#, "- true\n- n: 5\n  s: [9, 6]\n  m: {p: 1, q: [2]}"),
    (r#".x = (.zz line_comment = (.s[0] = 9 | "c") | .s[0])"#, "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}\nx: 9"),
    (r#"[.zz line_comment = (.s[0] = 9 | "c")]"#, "- n: 5\n  s: [9, 6]\n  m: {p: 1, q: [2]}\n  zz: null # c"),
    (r#"{"a": .m, "b": (.zz line_comment = (.s[0] = 9 | "c") | .zz)}"#, "a: {p: 1, q: [2]}\nb: null # c"),
    (r#"((.zz line_comment = (.s[0] = 9 | "c") | .n) == 5), ."#, "true\nn: 5\ns: [9, 6]\nm: {p: 1, q: [2]}\nzz: null # c"),
    (r#"select(.n line_comment = ((.s[0] = 9 | "a") + (.m.p = 8 | "b")))"#, "n: 5 # ab\ns: [9, 6]\nm: {p: 8, q: [2]}"),
    ("select(.n line_comment = ((.s[0] = 9 | .s[0]) + (.s[0] += 1 | .s[0])))", "n: 5 # 20\ns: [10, 6]\nm: {p: 1, q: [2]}"),
    (r#"select(.zz line_comment = ((.s[0] = 9 | "a") + (.m.p = 8 | "b")))"#, "n: 5\ns: [9, 6]\nm: {p: 8, q: [2]}"),
    (r#"{"k": (.n style = (.s[0] = 9 | "double"))}"#, "k:\n  n: \"5\"\n  s: [9, 6]\n  m: {p: 1, q: [2]}"),
    (r#"(.n style = (.s[0] = 9 | "double")) as $x | $x"#, "n: \"5\"\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"(.n style = (.s[0] = 9 | "double")), .s[0]"#, "n: \"5\"\ns: [9, 6]\nm: {p: 1, q: [2]}\n9"),
    (r#"{"k": (.n anchor = (.s[0] = 9 | "a"))}"#, "k:\n  n: &a 5\n  s: [9, 6]\n  m: {p: 1, q: [2]}"),
];

#[rustfmt::skip]
const EXTRA: &[ExtraCase] = &[
    (BLOCK_SEQ, &[], &[
        (r#"select(.s[5] line_comment = (.s[0] = 9 | "c"))"#, "s:\n  - 9\n  - 6\n  - null\n  - null\n  - null\n  - null # c\nn: 5"),
        (r#"[.s[5] line_comment = (.s[0] = 9 | "c")]"#, "- s:\n    - 9\n    - 6\n    - null\n    - null\n    - null\n    - null # c\n  n: 5"),
    ]),
    (TWO_LISTS, &[], &[
        (r#".s[] line_comment = (.t[3] = 1 | "c")"#, "s:\n  - 4 # c\n  - 6 # c\nt:\n  - 1\n  - 2\n  - null\n  - 1"),
        (r#".s[-1] line_comment = (del(.t[0]) | "c")"#, "s:\n  - 4\n  - 6 # c\nt:\n  - 2"),
        (r#".s[5] line_comment = (.t[-1] = 0 | "c")"#, "s:\n  - 4\n  - 6\n  - null\n  - null\n  - null\n  - null # c\nt:\n  - 1\n  - 0"),
    ]),
    (BLOCK_MAP, &["-o=json", "-I=0"], &[
        (r#".m | .p tag = (.q[0] = 9 | "!!str") | parent"#, r#"{"m":{"p":"1","q":[9]},"n":5}"#),
        (r#".m | .p style = (.q[0] = 9 | "double") | parent"#, r#"{"m":{"p":1,"q":[9]},"n":5}"#),
        (r#".m | .p line_comment = (.q[0] = 9 | "c") | parent | .m.q"#, "[9]"),
    ]),
    (ITEMS_MAP, &[], &[
        (r#".a | map(.m | .p tag = (.q[0] = 9 | "!!str"))"#, "- p: \"1\"\n  q: [9]\n- p: \"3\"\n  q: [9]"),
        (r#"[.a[] | .m.p line_comment = (.m.q[0] = 9 | "c")]"#, "- m:\n    p: 1 # c\n    q: [9]\n- m:\n    p: 3 # c\n    q: [9]"),
    ]),
    (ITEMS_MAP, &["-o=json", "-I=0"], &[("[.a[] | .m.p line_comment = (.m.q[0] = 9 | .m.q[0])] | .[0].m.q", "[2]")]),
    ("a:\n  m:\n    p: 1\n    q: [2]\n  n: 5\n", &[], &[(r#".a.m | .p line_comment = (.q[0] = 9 | "c") | parent(2)"#, "a:\n  m:\n    p: 1 # c\n    q: [9]\n  n: 5")]),
    ("s: &a [4, 6]\nt: *a\nn: 5\n", &["-o=json", "-I=0"], &[(r#"[.s[-1], (.t[5] line_comment = (.n = 9 | "c") | .n)]"#, "[6,5]")]),
    (DOC, &["-P"], &[(r#"{"k": (.n style = (.s[0] = 9 | "double"))}"#, "k:\n  n: 5\n  s:\n    - 9\n    - 6\n  m:\n    p: 1\n    q:\n      - 2")]),
];

#[rustfmt::skip]
const NAV_AND_GUARDS: (Rows, Rows) = (
    &[
        (r#"select(.m | .p line_comment = (.q[0] = 9 | "c"))"#, "m:\n  p: 1 # c\n  q: [9]\nn: 5"),
        (r#"select(.m | .p tag = (.q[0] = 9 | "!!str") | .p == "1")"#, "m:\n  p: \"1\"\n  q: [9]\nn: 5"),
        ("select(.m | .p line_comment = (.q[0] = 9 | .q[0]))", "m:\n  p: 1 # 9\n  q: [9]\nn: 5"),
        ("select(.m | .p line_comment = (.q[0] = 9))", "m:\n  p: 1\n  q: [9]\nn: 5"),
        (r#"select(.m | .p line_comment = (.q[0] = 9 | "c") | (.p | line_comment) == "c")"#, "m:\n  p: 1 # c\n  q: [9]\nn: 5"),
        (r#"[.m | .zz line_comment = (.q[0] = 9 | "c")]"#, "- p: 1\n  q: [9]\n  zz: null # c"),
        (r#".m | .p line_comment = (.q[0] = 9 | "c") | parent"#, "m:\n  p: 1 # c\n  q: [9]\nn: 5"),
        (r#".m | .p style = (.q[0] = 9 | "double") | parent"#, "m:\n  p: \"1\"\n  q: [9]\nn: 5"),
        (r#".m | .p head_comment = (.q[0] = 9 | "c") | parent"#, "m:\n  p: 1\n  # c\n  q: [9]\nn: 5"),
        (r#".m | [.p line_comment = (.q[0] = 9 | "c")]"#, "- p: 1 # c\n  q: [9]"),
    ],
    &[
        (r#"{"a": .s, "b": (.s[5] line_comment = (.s[0] = 9 | "c") | .n)}"#, r#"{"a":[4,6],"b":5}"#),
        (r#"[.s[-1], (.s[5] line_comment = (.s[0] = 9 | "c") | .n)]"#, "[6,5]"),
        (r#"select(.s[5].zz line_comment = (.s[0] = 9 | "c")) | .s"#, "[4,6]"),
        ("select(.zz line_comment = (.s[0] = 9 | .s[5])) | .s", "[4,6]"),
        (r#"select(.n line_comment = ((.s[0] = 9 | "a") + (del(.n) | "b"))) | .s"#, "[4,6]"),
        (r#"select(.n line_comment = ({"a": (.s[0] = 9 | .s[0]), "b": (.s[0] += 1 | .s[0])} | .a)) | .s"#, "[4,6]"),
        (r#"select(.n line_comment = (.x = (.s[0] = 9 | 1) | "c")) | .s"#, "[4,6]"),
        (r#"select(.zz | .p line_comment = (.q[0] = 9 | "c"))"#, ""),
        ("select(.m | .p line_comment = (.q[0] = 9 | (parent | .n))) | .m.q", "[2]"),
    ],
);

#[rustfmt::skip]
const ERRORS: Rows = &[
    (r#"select(.zz style = (.s[0] = 9 | "bogus"))"#, "unknown style bogus"),
    ("select(.zz line_comment = (.s[0] = 9 | .s.bad))", "cannot index array"),
];

#[test]
fn embedded_nav_missing_and_soundness_guards() -> Result<()> {
    check(DOC, &[], EMBED_MISSING_AND_MULTI)?;
    check(BLOCK_MAP, &[], NAV_AND_GUARDS.0)?;
    check(DOC, &["-o=json", "-I=0"], NAV_AND_GUARDS.1)?;
    for &(doc, args, rows) in EXTRA {
        check(doc, args, rows)?;
    }
    for &(flt, needle) in ERRORS {
        let (_, stderr, code) = run_yq_stdin_with_stderr(flt, DOC, &[])?;
        assert!(code != 0 && stderr.contains(needle), "{flt}: {stderr}");
    }
    let (jq_in, jq_flt) = (r#"{"n":5,"s":[4,6]}"#, "select((.s[0] = 9 | true))");
    let (out, code) = run_jq_stdin(jq_flt, jq_in, &["-c"])?;
    assert_eq!((out.trim_end(), code), (jq_in, 0));
    Ok(())
}
