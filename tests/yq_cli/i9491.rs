//! #9491 (sections 2 and 3): two merge-of-merge shapes left over from #9288.
//!
//! Every `-o=json -I=0` expectation was verified live against pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

fn check_cases(cases: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, out) in cases {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn alias_of_merging_mapping_follows_after_anchor_removed_9491() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | del(.e) | .m.p = 9 | [.m.p, .c[0].p, .c[1].p]", "[9,9,9]"),
        ("del(.a) | del(.e) | .c[1].p = 9 | [.m.p, .c[0].p, .c[1].p]", "[9,9,9]"),
        ("del(.a) | del(.e) | .m.p += 1 | [.m.p, .c[0].p, .c[1].p]", "[2,2,2]"),
        ("del(.a) | del(.e) | del(.m.p) | [.m.p, .c[0].p, .c[1].p]", "[null,null,null]"),
        ("del(.e) | del(.a) | .m.p = 9 | [.m.p, .c[0].p, .c[1].p]", "[9,9,9]"),
        ("del(.a, .e) | .m.p = 9 | [.m.p, .c[0].p, .c[1].p]", "[9,9,9]"),
        ("del(.e) | .m.p = 9 | [.a.p, .m.p, .c[0].p, .c[1].p]", "[9,9,9,9]"),
        ("del(.a) | del(.e) | .c[0].r = 7 | [.m.r, .c[0].r, .c[1].r]", "[7,7,7]"),
        ("del(.e, .c[0]) | .m.p = 9 | [.a.p, .m.p, .c[0].p]", "[9,9,9]"),
    ];
    check(
        "a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nm: {<<: *y}\nc: [*x, *y]\n",
        rows,
    )?;
    #[rustfmt::skip]
    let cases: &[(&str, &str, &str)] = &[
        ("a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nm: {<<: *y}\nc: [*x, *y, *y]\n", "del(.a) | del(.e) | .m.p = 9 | [.m.p, .c[0].p, .c[1].p, .c[2].p]", "[9,9,9,9]"),
        ("a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nm: {<<: *y}\nc: [*x, *y, *y]\n", "del(.a) | del(.e) | del(.c[1]) | .m.p = 9 | [.m.p, .c[0].p, .c[1].p]", "[9,9,9]"),
        ("a: &x {p: 1, q: 2}\nw: &w {e: &y {<<: *x}}\nd: *y\nc: [*x, *w]\n", "del(.a) | del(.w, .d) | .c[1].e.p = 9 | [.c[0].p, .c[1].e.p]", "[9,9]"),
        ("a: &x {p: 1, q: 2}\nw: &w {e: &y {<<: *x}}\nm: {<<: *y}\nc: [*x, *w, *w, *y]\n", "del(.a) | del(.w) | .m.p = 9 | [.m.p, .c[0].p, .c[1].e.p, .c[2].e.p, .c[3].p]", "[9,9,9,9,9]"),
        ("a: &x {p: 1, q: 2}\nw: {e: &y {<<: *x}}\nm: {<<: *y}\nc: [*x, *y]\n", "del(.a) | .w = {} | .m.p = 9 | [.m.p, .c[0].p, .c[1].p]", "[9,9,9]"),
    ];
    check_cases(cases)
}

#[test]
fn replaced_source_that_itself_merges_resyncs_9491() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".e = {"p": 6} | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{"p":9},"m":{"p":9},"c":{"p":1,"q":2}}"#),
        (r#".e = {"p": 6} | .a.p = 9"#, r#"{"a":{"p":9,"q":2},"e":{"p":6},"m":{"p":6},"c":{"p":9,"q":2}}"#),
        (r#".e = {"q": 6} | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{"q":6},"m":{"q":6,"p":9},"c":{"p":1,"q":2}}"#),
        (r#".e = {"p": 1, "q": 2} | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{"p":9,"q":2},"m":{"p":9,"q":2},"c":{"p":1,"q":2}}"#),
        (r#".e |= {"p": 6} | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{"p":9},"m":{"p":9},"c":{"p":1,"q":2}}"#),
        (r#".e = {} | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{},"m":{"p":9},"c":{"p":1,"q":2}}"#),
        (r#".e = {"p": 6} | del(.m.p)"#, r#"{"a":{"p":1,"q":2},"e":{},"m":{},"c":{"p":1,"q":2}}"#),
        (r#"del(.e["<<"]) | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{},"m":{"p":9},"c":{"p":1,"q":2}}"#),
        (r#"del(.a) | .e = {"p": 6} | .m.p = 9"#, r#"{"e":{"p":9},"m":{"p":9},"c":{"p":1,"q":2}}"#),
        (r#".e = .e | .m.p = 9"#, r#"{"a":{"p":9,"q":2},"e":{"p":9,"q":2},"m":{"p":9,"q":2},"c":{"p":9,"q":2}}"#),
    ];
    check(
        "a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nm: {<<: *y}\nc: *x\n",
        rows,
    )?;
    #[rustfmt::skip]
    let cases: &[(&str, &str, &str)] = &[
        ("a: &x {p: 1, q: 2}\ne: &y {<<: *x, r: 3}\nm: {p: 100, <<: *y, k: 4}\nc: *x\n", r#".e = {"q": 6} | .m.q = 9"#, r#"{"a":{"p":1,"q":2},"e":{"q":9},"m":{"p":100,"q":9,"k":4},"c":{"p":1,"q":2}}"#),
        ("a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nf: &z {<<: *y}\nm: {<<: *z}\n", r#".e = {"p": 6} | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{"p":9},"f":{"p":9},"m":{"p":9}}"#),
        ("a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nf: &z {<<: *y}\nm: {<<: *z}\n", r#"del(.e["<<"]) | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{},"f":{},"m":{"p":9}}"#),
        ("a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nz: &z {p: 10, s: 20}\nm: {<<: [*y, *z]}\n", r#".e = {"p": 6} | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{"p":6},"z":{"p":9,"s":20},"m":{"p":6,"s":20}}"#),
        ("a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nz: &z {p: 10, s: 20}\nm: {<<: [*y, *z]}\n", r#".e = {"q": 6} | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{"q":6},"z":{"p":9,"s":20},"m":{"p":9,"s":20,"q":6}}"#),
        ("a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nz: &z {s: 20}\nm: {<<: [*y, *z]}\n", r#"del(.z) | .e = {"p": 6} | .m.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{"p":9},"m":{"s":20,"p":9}}"#),
        ("a: &x {p: 1, q: 2}\ne1: &y1 {<<: *x}\ne2: &y2 {<<: *x}\nm: {<<: [*y1, *y2]}\n", r#".e1 = {"p": 6} | .m.p = 9"#, r#"{"a":{"p":9,"q":2},"e1":{"p":6},"e2":{"p":9,"q":2},"m":{"p":6,"q":2}}"#),
        ("a: &x {p: 1, q: 2}\ne1: &y1 {<<: *x}\ne2: &y2 {<<: *x}\nm: {<<: [*y1, *y2]}\n", r#".e1 = {"r": 6} | .e2 = {"s": 7} | .m.s = 9"#, r#"{"a":{"p":1,"q":2},"e1":{"r":6},"e2":{"s":9},"m":{"s":9,"r":6}}"#),
        ("a: &x {p: 1, q: 2}\nb: &b {u: 10}\ne1: &y1 {<<: *x}\ne2: &y2 {<<: *b}\nf2: &z2 {<<: *y2}\nm: {<<: [*y1, *z2]}\n", r#".e1 = {"r": 6} | .b.u = 99"#, r#"{"a":{"p":1,"q":2},"b":{"u":99},"e1":{"r":6},"e2":{"u":99},"f2":{"u":99},"m":{"u":99,"r":6}}"#),
        ("a: &x {p: 1, q: 2}\nb: &b {u: 10}\ne1: &y1 {<<: *x}\ne2: &y2 {<<: *b}\nf2: &z2 {<<: *y2}\nm: {<<: [*y1, *z2]}\n", r#".e1 = {"u": 6} | .b.u = 99"#, r#"{"a":{"p":1,"q":2},"b":{"u":99},"e1":{"u":6},"e2":{"u":99},"f2":{"u":99},"m":{"u":6}}"#),
        ("a: &x {p: 1, q: 2}\nb: &b {u: 10}\ne1: &y1 {<<: *x}\ne2: &y2 {<<: *b}\nf2: &z2 {<<: *y2}\nm: {<<: [*y1, *z2]}\n", r#".e1 = {"r": 6} | .m.r = 9"#, r#"{"a":{"p":1,"q":2},"b":{"u":10},"e1":{"r":9},"e2":{"u":10},"f2":{"u":10},"m":{"u":10,"r":9}}"#),
        ("a: &x {p: 1, q: 2}\ne1: &y1 {<<: *x}\ne2: &y2 {<<: *x}\nm: {<<: *y2}\n", r#".e1 = {"p": 6} | .m.p = 9"#, r#"{"a":{"p":9,"q":2},"e1":{"p":6},"e2":{"p":9,"q":2},"m":{"p":9,"q":2}}"#),
        ("a: &x {p: 1, q: 2}\ne1: &y1 {<<: *x}\ne2: &y2 {<<: *x}\nm: {<<: *y2}\n", r#".e1 = {"p": 6} | .e2 = {"q": 7} | .m.q = 9"#, r#"{"a":{"p":1,"q":2},"e1":{"p":6},"e2":{"q":9},"m":{"q":9}}"#),
        ("a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nm: &m {<<: *y}\nd: *m\n", r#".e = {"p": 6} | .d.p = 9"#, r#"{"a":{"p":1,"q":2},"e":{"p":9},"m":{"p":9},"d":{"p":9}}"#),
    ];
    check_cases(cases)
}
