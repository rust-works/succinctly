//! #2651: expanded alias nodes preserve target style and explicit tag while keeping the alias's
//! own line comment; sound aliases keep `*name`. Rows verified live against pinned yq v4.53.3;
//! dangling `*name` rows expand cleanly under ADR-0018 rule 4(a) and round-trip via `-o=json`.

use anyhow::Result;

use crate::run_yq_stdin;

const BOUND: &str = "a: \"1\" # keep\nb: &anc [1, 2]\nc: *anc\n";
const SCALAR: &str = "a: \"1\"\nb: &s \"hi\"\nc: *s\n";
const FLOW: &str = "a: &x {p: 1} # ac\nb: *x # bc\n";
const DQUOTE: &str = "a: &s \"q\" # ac\nb: *s # bc\n";
const ATAG: &str = "a: &x !!str 1\nb: *x\n";

#[test]
fn alias_target_presentation_and_soundness_2651() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &[&str], &str)] = &[
        (BOUND, ".c as $x | [$x]", &[], "- [1, 2]\n"),
        (BOUND, "[.c]", &[], "- [1, 2]\n"),
        (BOUND, ".c as $x | {\"k\": $x}", &[], "k: [1, 2]\n"),
        (BOUND, ".c as $x | .a = $x", &[], "a: [1, 2] # keep\nb: &anc [1, 2]\nc: *anc\n"),
        (BOUND, "[.c, .b]", &[], "- [1, 2]\n- &anc [1, 2]\n"),
        (BOUND, "[.b, .c]", &[], "- &anc [1, 2]\n- *anc\n"),
        (BOUND, ".b as $x | .c as $y | [$x, $y]", &[], "- &anc [1, 2]\n- *anc\n"),
        (SCALAR, ".c as $x | [$x]", &[], "- \"hi\"\n"),
        (SCALAR, ".c as $x | {\"k\": $x}", &[], "k: \"hi\"\n"),
        (SCALAR, ".c as $x | .a = $x", &[], "a: \"hi\"\nb: &s \"hi\"\nc: *s\n"),
        ("a: \"1\"\nb: &p 2\nc: *p\n", ".c as $x | .a = $x", &[], "a: 2\nb: &p 2\nc: *p\n"),
        ("a: \"1\"\nb: &t !!str 1\nc: *t\n", ".c as $x | [$x]", &[], "- !!str 1\n"),
        ("a: \"1\"\nb: &t !!str 1\nc: *t\n", ".c as $x | {\"k\": $x}", &[], "k: !!str 1\n"),
        ("a: \"1\"\nb: &m {x: 1}\nc: *m\n", ".c as $x | [$x]", &[], "- {x: 1}\n"),
        ("a: \"1\"\nb: &m {x: 1}\nc: *m\n", ".c as $x | {\"k\": $x}", &[], "k: {x: 1}\n"),
        (FLOW, "explode(.)", &[], "a: {p: 1} # ac\nb: {p: 1} # bc\n"),
        (FLOW, "explode(.b)", &[], "a: &x {p: 1} # ac\nb: {p: 1} # bc\n"),
        (FLOW, "explode(.a)", &[], "a: {p: 1} # ac\nb: {p: 1} # bc\n"),
        (DQUOTE, "explode(.)", &[], "a: \"q\" # ac\nb: \"q\" # bc\n"),
        (DQUOTE, "explode(.b)", &[], "a: &s \"q\" # ac\nb: \"q\" # bc\n"),
        ("a: &s 'q'\nb: *s\n", "explode(.b)", &[], "a: &s 'q'\nb: 'q'\n"),
        ("a: &s |\n  hi\nb: *s\n", "explode(.b)", &[], "a: &s |\n  hi\nb: |\n  hi\n"),
        (ATAG, "explode(.)", &[], "a: !!str 1\nb: !!str 1\n"),
        (ATAG, "explode(.b)", &[], "a: &x !!str 1\nb: !!str 1\n"),
        (ATAG, "explode(.a)", &[], "a: !!str 1\nb: !!str 1\n"),
        ("a: &x !foo {p: 1}\nb: *x\n", "explode(.b)", &[], "a: &x !foo {p: 1}\nb: !foo {p: 1}\n"),
        (FLOW, "(.. | select(kind != \"alias\")) anchor = \"\"", &[], "a: {p: 1} # ac\nb: {p: 1} # bc\n"),
        (DQUOTE, "(.. | select(kind != \"alias\")) anchor = \"\"", &[], "a: \"q\" # ac\nb: \"q\" # bc\n"),
        (ATAG, "(.. | select(kind != \"alias\")) anchor = \"\"", &[], "a: !!str 1\nb: !!str 1\n"),
        (FLOW, ".. anchor = \"\"", &[], "a: {p: 1} # ac\nb: {p: 1} # bc\n"),
        ("a: &x {p: 1}\nb: *x\n", "explode(.a)", &["-P"], "a:\n  p: 1\nb:\n  p: 1\n"),
        (DQUOTE, "explode(.a)", &["-P"], "a: q # ac\nb: q # bc\n"),
        (ATAG, "explode(.a)", &["-P"], "a: \"1\"\nb: \"1\"\n"),
        ("a: &s \"yes\"\nb: *s\n", "explode(.a)", &["-P"], "a: \"yes\"\nb: \"yes\"\n"),
        ("a: &e {} # ec\nb: *e\n", "del(.a)", &["-P"], "b: {}\n"),
        // Blocker 1 regressions: mutated/overwritten aliases never keep stale tag or style.
        (ATAG, ".a = 5 | explode(.b)", &[], "a: &x 5\nb: 5\n"),
        (ATAG, ".a = 5 | del(.a)", &[], "b: 5\n"),
        ("a: &x {p: 1}\nb: *x\n", ".b |= 5", &[], "a: &x {p: 1}\nb: 5\n"),
        ("a: &s \"hi\"\nb: *s\n", ".b |= \"plain\"", &[], "a: &s \"hi\"\nb: plain\n"),
        ("a: &x {p: 1}\nb: *x\n", ".b |= {\"k\": 2}", &[], "a: &x {p: 1}\nb:\n  k: 2\n"),
        ("a: &x !!str 1\nb: *x\nc: 0\nx: 9\n", "(.b, .c) = .x", &[], "a: &x !!str 1\nb: 9\nc: 9\nx: 9\n"),
        ("a: &x {p: 1}\nb: *x\n", ".b = 5", &[], "a: &x {p: 1}\nb: 5\n"),
        ("a: &x 1\nb: *x\n", ".b = 5", &[], "a: &x 1\nb: 5\n"),
        ("a: &x !!int 1\nb: *x\n", "del(.a)", &[], "b: !!int 1\n"),
        ("a: &x 1\nb: 1\n", ".b alias = \"missing\"", &[], "a: &x 1\nb: 1\n"),
    ];
    for (input, filter, args, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} {args:?}");
        let (_, rc) = run_yq_stdin(".", &out, &["-o=json", "-I=0"])?;
        assert_eq!(rc, 0, "{filter} output must parse back: {out:?}");
    }
    Ok(())
}
