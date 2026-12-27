//! #9311: an update body that writes through an alias below its target (`.refs |= (.[0].p = 9)` over
//! `refs: [*a, *b]`, or the same body in a `with`) changed that position's copy only. yq writes the
//! anchor's node, so the anchor and every other alias of it follow.
//!
//! Every `-o=json` row is yq v4.53.3's answer.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const SVCS: &str = "common: &c {X: 1, l: [1, 2, 3]}\nsvcs:\n  - n: one\n    env: *c\n  - n: two\n    env: *c\n  - n: three\n    env: {X: 5, l: [7, 8]}\nz: *c\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_body_that_writes_through_an_alias_reaches_its_anchor_9311() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".refs |= (.[0].p = 9)", r#"{"items":[{"p":9,"q":2},{"p":3,"q":4}],"refs":[{"p":9,"q":2},{"p":3,"q":4}],"z":{"p":9,"q":2}}"#),
        ("with(.refs; .[0].p = 9)", r#"{"items":[{"p":9,"q":2},{"p":3,"q":4}],"refs":[{"p":9,"q":2},{"p":3,"q":4}],"z":{"p":9,"q":2}}"#),
        (".refs |= del(.[].p)", r#"{"items":[{"q":2},{"q":4}],"refs":[{"q":2},{"q":4}],"z":{"q":2}}"#),
        (".refs |= (.[].p += 1)", r#"{"items":[{"p":2,"q":2},{"p":4,"q":4}],"refs":[{"p":2,"q":2},{"p":4,"q":4}],"z":{"p":2,"q":2}}"#),
        (".refs |= (.[0].p |= . + 1)", r#"{"items":[{"p":2,"q":2},{"p":3,"q":4}],"refs":[{"p":2,"q":2},{"p":3,"q":4}],"z":{"p":2,"q":2}}"#),
        (".refs |= (.[0].n = 7)", r#"{"items":[{"p":1,"q":2,"n":7},{"p":3,"q":4}],"refs":[{"p":1,"q":2,"n":7},{"p":3,"q":4}],"z":{"p":1,"q":2,"n":7}}"#),
        (".refs |= (.[0].p = .[1].p)", r#"{"items":[{"p":3,"q":2},{"p":3,"q":4}],"refs":[{"p":3,"q":2},{"p":3,"q":4}],"z":{"p":3,"q":2}}"#),
        (".refs |= (.[0] |= (.p = 6))", r#"{"items":[{"p":6,"q":2},{"p":3,"q":4}],"refs":[{"p":6,"q":2},{"p":3,"q":4}],"z":{"p":6,"q":2}}"#),
        (".refs |= (.[0].p = 9, .[1].p = 8)", r#"{"items":[{"p":9,"q":2},{"p":8,"q":4}],"refs":[{"p":9,"q":2},{"p":8,"q":4}],"z":{"p":9,"q":2}}"#),
        (".refs |= (.[0].p = 9 | .[1].p = 8) | .z.p = 77", r#"{"items":[{"p":77,"q":2},{"p":8,"q":4}],"refs":[{"p":77,"q":2},{"p":8,"q":4}],"z":{"p":77,"q":2}}"#),
        ("with(.refs[]; .p = 6)", r#"{"items":[{"p":6,"q":2},{"p":6,"q":4}],"refs":[{"p":6,"q":2},{"p":6,"q":4}],"z":{"p":6,"q":2}}"#),
        (".refs |= (.[2].p = 9)", r#"{"items":[{"p":1,"q":2},{"p":3,"q":4}],"refs":[{"p":1,"q":2},{"p":3,"q":4},{"p":9}],"z":{"p":1,"q":2}}"#),
        (".refs |= (.[].p |= . * 2)", r#"{"items":[{"p":2,"q":2},{"p":6,"q":4}],"refs":[{"p":2,"q":2},{"p":6,"q":4}],"z":{"p":2,"q":2}}"#),
        ("with(.refs; .[].p |= . * 2)", r#"{"items":[{"p":2,"q":2},{"p":6,"q":4}],"refs":[{"p":2,"q":2},{"p":6,"q":4}],"z":{"p":2,"q":2}}"#),
        (".refs |= (.[].p |= . + 1 | .[0].q = 8)", r#"{"items":[{"p":2,"q":8},{"p":4,"q":4}],"refs":[{"p":2,"q":8},{"p":4,"q":4}],"z":{"p":2,"q":8}}"#),
    ];
    check(
        "items: [&a {p: 1, q: 2}, &b {p: 3, q: 4}]\nrefs: [*a, *b]\nz: *a\n",
        rows,
    )?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m |= (.x.p = 9)", r#"{"a":{"p":9,"l":[1,2]},"m":{"x":{"p":9,"l":[1,2]},"y":5,"w":{"p":9,"l":[1,2]}},"z":{"p":9,"l":[1,2]}}"#),
        (".m |= del(.x.p)", r#"{"a":{"l":[1,2]},"m":{"x":{"l":[1,2]},"y":5,"w":{"l":[1,2]}},"z":{"l":[1,2]}}"#),
        (".m |= (.x.p = 9 | .y = 6)", r#"{"a":{"p":9,"l":[1,2]},"m":{"x":{"p":9,"l":[1,2]},"y":6,"w":{"p":9,"l":[1,2]}},"z":{"p":9,"l":[1,2]}}"#),
        (".m |= (.x.p = 9 | .w.q = 8)", r#"{"a":{"p":9,"l":[1,2],"q":8},"m":{"x":{"p":9,"l":[1,2],"q":8},"y":5,"w":{"p":9,"l":[1,2],"q":8}},"z":{"p":9,"l":[1,2],"q":8}}"#),
        (".m |= (.x.l += [3])", r#"{"a":{"p":1,"l":[1,2,3]},"m":{"x":{"p":1,"l":[1,2,3]},"y":5,"w":{"p":1,"l":[1,2,3]}},"z":{"p":1,"l":[1,2,3]}}"#),
        (".m |= del(.x.l[0])", r#"{"a":{"p":1,"l":[2]},"m":{"x":{"p":1,"l":[2]},"y":5,"w":{"p":1,"l":[2]}},"z":{"p":1,"l":[2]}}"#),
        (".m |= (.[].q = 9)", r#"{"a":{"p":1,"l":[1,2],"q":9},"m":{"x":{"p":1,"l":[1,2],"q":9},"y":5,"w":{"p":1,"l":[1,2],"q":9}},"z":{"p":1,"l":[1,2],"q":9}}"#),
        (".m |= (.x.p = .y)", r#"{"a":{"p":5,"l":[1,2]},"m":{"x":{"p":5,"l":[1,2]},"y":5,"w":{"p":5,"l":[1,2]}},"z":{"p":5,"l":[1,2]}}"#),
        ("(.m, .z) |= (.l[0] = 9)", r#"{"a":{"p":1,"l":[9,2]},"m":{"x":{"p":1,"l":[9,2]},"y":5,"w":{"p":1,"l":[9,2]},"l":[9]},"z":{"p":1,"l":[9,2]}}"#),
    ];
    check(
        "a: &a {p: 1, l: [1, 2]}\nm: {x: *a, y: 5, w: *a}\nz: *a\n",
        rows,
    )?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".t |= (.x.n.v = 9)", r#"{"i":{"v":9},"a":{"n":{"v":9},"p":1},"t":{"x":{"n":{"v":9},"p":1},"d":{"v":9}},"z":{"n":{"v":9},"p":1}}"#),
        (".t |= (.x |= (.n |= (.v = 3)))", r#"{"i":{"v":3},"a":{"n":{"v":3},"p":1},"t":{"x":{"n":{"v":3},"p":1},"d":{"v":3}},"z":{"n":{"v":3},"p":1}}"#),
        (".t |= (.x.n.v = 9 | .d.w = 8)", r#"{"i":{"v":9,"w":8},"a":{"n":{"v":9,"w":8},"p":1},"t":{"x":{"n":{"v":9,"w":8},"p":1},"d":{"v":9,"w":8}},"z":{"n":{"v":9,"w":8},"p":1}}"#),
        (".t |= (.x.n = 5 | .d.v = 8)", r#"{"i":{"v":8},"a":{"n":5,"p":1},"t":{"x":{"n":5,"p":1},"d":{"v":8}},"z":{"n":5,"p":1}}"#),
        ("with(.t; .x | .n.v = 4)", r#"{"i":{"v":4},"a":{"n":{"v":4},"p":1},"t":{"x":{"n":{"v":4},"p":1},"d":{"v":4}},"z":{"n":{"v":4},"p":1}}"#),
    ];
    check(
        "i: &i {v: 1}\na: &a {n: *i, p: 1}\nt: {x: *a, d: *i}\nz: *a\n",
        rows,
    )?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".t |= (.y.p = 9)", r#"{"t":{"x":{"p":9},"y":{"p":9}},"z":{"p":9}}"#),
        (".t |= (.[].p += 1)", r#"{"t":{"x":{"p":3},"y":{"p":3}},"z":{"p":3}}"#),
        (".t |= (.y = 5 | .x.p = 3)", r#"{"t":{"x":{"p":3},"y":5},"z":{"p":3}}"#),
        (".t |= (del(.x) | .y.p = 3)", r#"{"t":{"y":{"p":3}},"z":{"p":3}}"#),
    ];
    check("t: {x: &a {p: 1}, y: *a}\nz: *a\n", rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m |= (.x.p = 9 | .o.k = 5)", r#"{"b":{"k":5,"s":{"t":2}},"a":{"p":9},"m":{"x":{"p":9},"o":{"k":5,"s":{"t":2},"own":3}},"z":{"k":5,"s":{"t":2}}}"#),
        (".m |= (.o.s.t = 5 | .x.p = 6)", r#"{"b":{"k":1,"s":{"t":5}},"a":{"p":6},"m":{"x":{"p":6},"o":{"k":1,"s":{"t":5},"own":3}},"z":{"k":1,"s":{"t":5}}}"#),
        (".m |= (.x.p = 9 | .o.own = 5)", r#"{"b":{"k":1,"s":{"t":2}},"a":{"p":9},"m":{"x":{"p":9},"o":{"k":1,"s":{"t":2},"own":5}},"z":{"k":1,"s":{"t":2}}}"#),
    ];
    check(
        "b: &b {k: 1, s: {t: 2}}\na: &a {p: 1}\nm:\n  x: *a\n  o:\n    <<: *b\n    own: 3\nz: *b\n",
        rows,
    )?;
    Ok(())
}

#[test]
fn a_body_write_that_ends_at_an_alias_rebinds_it_9311() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".refs |= (.[0] = 5)", r#"{"items":[{"p":1,"q":2},{"p":3,"q":4}],"refs":[5,{"p":3,"q":4}],"z":{"p":1,"q":2}}"#),
        (".refs |= del(.[0])", r#"{"items":[{"p":1,"q":2},{"p":3,"q":4}],"refs":[{"p":3,"q":4}],"z":{"p":1,"q":2}}"#),
        (".refs |= (.[0].p = 9 | .[0] = 5)", r#"{"items":[{"p":9,"q":2},{"p":3,"q":4}],"refs":[5,{"p":3,"q":4}],"z":{"p":9,"q":2}}"#),
        (".refs |= (.[0] = 5 | .[1].p = 9)", r#"{"items":[{"p":1,"q":2},{"p":9,"q":4}],"refs":[5,{"p":9,"q":4}],"z":{"p":1,"q":2}}"#),
    ];
    check(
        "items: [&a {p: 1, q: 2}, &b {p: 3, q: 4}]\nrefs: [*a, *b]\nz: *a\n",
        rows,
    )?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m |= (.x = 5)", r#"{"a":{"p":1,"l":[1,2]},"m":{"x":5,"y":5,"w":{"p":1,"l":[1,2]}},"z":{"p":1,"l":[1,2]}}"#),
        (".m |= (.x = 5 | .w.p = 8)", r#"{"a":{"p":8,"l":[1,2]},"m":{"x":5,"y":5,"w":{"p":8,"l":[1,2]}},"z":{"p":8,"l":[1,2]}}"#),
        (".m |= (.x.p = 9 | del(.w))", r#"{"a":{"p":9,"l":[1,2]},"m":{"x":{"p":9,"l":[1,2]},"y":5},"z":{"p":9,"l":[1,2]}}"#),
    ];
    check(
        "a: &a {p: 1, l: [1, 2]}\nm: {x: *a, y: 5, w: *a}\nz: *a\n",
        rows,
    )?;
    Ok(())
}

#[test]
fn every_target_of_a_fan_out_adds_its_write_9311() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".svcs[] |= (.env.X += 1)", r#"{"common":{"X":3,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":3,"l":[1,2,3]}},{"n":"two","env":{"X":3,"l":[1,2,3]}},{"n":"three","env":{"X":6,"l":[7,8]}}],"z":{"X":3,"l":[1,2,3]}}"#),
        (".svcs[] |= (.env.X = 9 | .env.Y = 8)", r#"{"common":{"X":9,"l":[1,2,3],"Y":8},"svcs":[{"n":"one","env":{"X":9,"l":[1,2,3],"Y":8}},{"n":"two","env":{"X":9,"l":[1,2,3],"Y":8}},{"n":"three","env":{"X":9,"l":[7,8],"Y":8}}],"z":{"X":9,"l":[1,2,3],"Y":8}}"#),
        (".svcs[] |= (.env.X += 1 | .env.Y = .env.X)", r#"{"common":{"X":3,"l":[1,2,3],"Y":3},"svcs":[{"n":"one","env":{"X":3,"l":[1,2,3],"Y":3}},{"n":"two","env":{"X":3,"l":[1,2,3],"Y":3}},{"n":"three","env":{"X":6,"l":[7,8],"Y":6}}],"z":{"X":3,"l":[1,2,3],"Y":3}}"#),
        (".svcs[] |= del(.env.l[0])", r#"{"common":{"X":1,"l":[3]},"svcs":[{"n":"one","env":{"X":1,"l":[3]}},{"n":"two","env":{"X":1,"l":[3]}},{"n":"three","env":{"X":5,"l":[8]}}],"z":{"X":1,"l":[3]}}"#),
        (".svcs[] |= del(.env.X)", r#"{"common":{"l":[1,2,3]},"svcs":[{"n":"one","env":{"l":[1,2,3]}},{"n":"two","env":{"l":[1,2,3]}},{"n":"three","env":{"l":[7,8]}}],"z":{"l":[1,2,3]}}"#),
        (".svcs[] |= (.env.l[] += 1)", r#"{"common":{"X":1,"l":[3,4,5]},"svcs":[{"n":"one","env":{"X":1,"l":[3,4,5]}},{"n":"two","env":{"X":1,"l":[3,4,5]}},{"n":"three","env":{"X":5,"l":[8,9]}}],"z":{"X":1,"l":[3,4,5]}}"#),
        (".svcs[] |= (.env.l[0] = 9 | del(.env.l[1]))", r#"{"common":{"X":1,"l":[9]},"svcs":[{"n":"one","env":{"X":1,"l":[9]}},{"n":"two","env":{"X":1,"l":[9]}},{"n":"three","env":{"X":5,"l":[9]}}],"z":{"X":1,"l":[9]}}"#),
        (".svcs[] |= ((.env.X, .env.W) = 4)", r#"{"common":{"X":4,"l":[1,2,3],"W":4},"svcs":[{"n":"one","env":{"X":4,"l":[1,2,3],"W":4}},{"n":"two","env":{"X":4,"l":[1,2,3],"W":4}},{"n":"three","env":{"X":4,"l":[7,8],"W":4}}],"z":{"X":4,"l":[1,2,3],"W":4}}"#),
        (r#".svcs[] |= (.n = "z" | .env.X = 3)"#, r#"{"common":{"X":3,"l":[1,2,3]},"svcs":[{"n":"z","env":{"X":3,"l":[1,2,3]}},{"n":"z","env":{"X":3,"l":[1,2,3]}},{"n":"z","env":{"X":3,"l":[7,8]}}],"z":{"X":3,"l":[1,2,3]}}"#),
        (r#".svcs[] |= (.env = {"X": 3})"#, r#"{"common":{"X":1,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":3}},{"n":"two","env":{"X":3}},{"n":"three","env":{"X":3}}],"z":{"X":1,"l":[1,2,3]}}"#),
        (".svcs[] |= (.env.X = 3 | .env = 4)", r#"{"common":{"X":3,"l":[1,2,3]},"svcs":[{"n":"one","env":4},{"n":"two","env":4},{"n":"three","env":4}],"z":{"X":3,"l":[1,2,3]}}"#),
        (".svcs[] |= (.env.X = 1 | .env.X += 1)", r#"{"common":{"X":2,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":2,"l":[1,2,3]}},{"n":"two","env":{"X":2,"l":[1,2,3]}},{"n":"three","env":{"X":2,"l":[7,8]}}],"z":{"X":2,"l":[1,2,3]}}"#),
        (".svcs[] |= (.env |= (.X = 7))", r#"{"common":{"X":7,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":7,"l":[1,2,3]}},{"n":"two","env":{"X":7,"l":[1,2,3]}},{"n":"three","env":{"X":7,"l":[7,8]}}],"z":{"X":7,"l":[1,2,3]}}"#),
        (".svcs[] |= (.env |= (.X = 7) | .n = 1)", r#"{"common":{"X":7,"l":[1,2,3]},"svcs":[{"n":1,"env":{"X":7,"l":[1,2,3]}},{"n":1,"env":{"X":7,"l":[1,2,3]}},{"n":1,"env":{"X":7,"l":[7,8]}}],"z":{"X":7,"l":[1,2,3]}}"#),
        (".svcs[] |= (.nope.q = 1 | .env.X = 2)", r#"{"common":{"X":2,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":2,"l":[1,2,3]},"nope":{"q":1}},{"n":"two","env":{"X":2,"l":[1,2,3]},"nope":{"q":1}},{"n":"three","env":{"X":2,"l":[7,8]},"nope":{"q":1}}],"z":{"X":2,"l":[1,2,3]}}"#),
        ("(.svcs[0], .svcs[2]) |= (.env.X = 9)", r#"{"common":{"X":9,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":9,"l":[1,2,3]}},{"n":"two","env":{"X":9,"l":[1,2,3]}},{"n":"three","env":{"X":9,"l":[7,8]}}],"z":{"X":9,"l":[1,2,3]}}"#),
        ("(.svcs[0], .new) |= (.env.X = 9)", r#"{"common":{"X":9,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":9,"l":[1,2,3]}},{"n":"two","env":{"X":9,"l":[1,2,3]}},{"n":"three","env":{"X":5,"l":[7,8]}}],"z":{"X":9,"l":[1,2,3]},"new":{"env":{"X":9}}}"#),
        (r#"(.. | select(tag == "!!map" and has("env"))) |= (.env.X += 1)"#, r#"{"common":{"X":3,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":3,"l":[1,2,3]}},{"n":"two","env":{"X":3,"l":[1,2,3]}},{"n":"three","env":{"X":6,"l":[7,8]}}],"z":{"X":3,"l":[1,2,3]}}"#),
        (r#""w" as $q | .svcs[] |= (.env.X = $q)"#, r#"{"common":{"X":"w","l":[1,2,3]},"svcs":[{"n":"one","env":{"X":"w","l":[1,2,3]}},{"n":"two","env":{"X":"w","l":[1,2,3]}},{"n":"three","env":{"X":"w","l":[7,8]}}],"z":{"X":"w","l":[1,2,3]}}"#),
        (".common as $q | .svcs[0] |= (.env.X = $q.l[1])", r#"{"common":{"X":2,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":2,"l":[1,2,3]}},{"n":"two","env":{"X":2,"l":[1,2,3]}},{"n":"three","env":{"X":5,"l":[7,8]}}],"z":{"X":2,"l":[1,2,3]}}"#),
        (".common as $q | .svcs[] |= (.env.old = $q)", r#"{"common":{"X":1,"l":[1,2,3],"old":{"X":1,"l":[1,2,3]}},"svcs":[{"n":"one","env":{"X":1,"l":[1,2,3],"old":{"X":1,"l":[1,2,3]}}},{"n":"two","env":{"X":1,"l":[1,2,3],"old":{"X":1,"l":[1,2,3]}}},{"n":"three","env":{"X":5,"l":[7,8],"old":{"X":1,"l":[1,2,3]}}}],"z":{"X":1,"l":[1,2,3],"old":{"X":1,"l":[1,2,3]}}}"#),
        ("with(.svcs[]; .env.X = 9 | .env.Y = .n)", r#"{"common":{"X":9,"l":[1,2,3],"Y":"two"},"svcs":[{"n":"one","env":{"X":9,"l":[1,2,3],"Y":"two"}},{"n":"two","env":{"X":9,"l":[1,2,3],"Y":"two"}},{"n":"three","env":{"X":9,"l":[7,8],"Y":"three"}}],"z":{"X":9,"l":[1,2,3],"Y":"two"}}"#),
        ("(.svcs[2], .svcs[0], .svcs[1]) |= (.env.l[0] = .n)", r#"{"common":{"X":1,"l":["one",2,3]},"svcs":[{"n":"one","env":{"X":1,"l":["one",2,3]}},{"n":"two","env":{"X":1,"l":["one",2,3]}},{"n":"three","env":{"X":5,"l":["three",8]}}],"z":{"X":1,"l":["one",2,3]}}"#),
        (".svcs[] |= (.env.l[] += 1 | .env.X = 2)", r#"{"common":{"X":2,"l":[3,4,5]},"svcs":[{"n":"one","env":{"X":2,"l":[3,4,5]}},{"n":"two","env":{"X":2,"l":[3,4,5]}},{"n":"three","env":{"X":2,"l":[8,9]}}],"z":{"X":2,"l":[3,4,5]}}"#),
        ("with(.svcs[]; .env.l[] += 1 | .env.X += 2)", r#"{"common":{"X":5,"l":[3,4,5]},"svcs":[{"n":"one","env":{"X":5,"l":[3,4,5]}},{"n":"two","env":{"X":5,"l":[3,4,5]}},{"n":"three","env":{"X":7,"l":[8,9]}}],"z":{"X":5,"l":[3,4,5]}}"#),
        (r#".svcs[] |= (.env.m = {"k": 0} | .env.m.k += 1)"#, r#"{"common":{"X":1,"l":[1,2,3],"m":{"k":1}},"svcs":[{"n":"one","env":{"X":1,"l":[1,2,3],"m":{"k":1}}},{"n":"two","env":{"X":1,"l":[1,2,3],"m":{"k":1}}},{"n":"three","env":{"X":5,"l":[7,8],"m":{"k":1}}}],"z":{"X":1,"l":[1,2,3],"m":{"k":1}}}"#),
        (".svcs[] |= (.env.l[0] = 9 | .env.l = [4])", r#"{"common":{"X":1,"l":[4]},"svcs":[{"n":"one","env":{"X":1,"l":[4]}},{"n":"two","env":{"X":1,"l":[4]}},{"n":"three","env":{"X":5,"l":[4]}}],"z":{"X":1,"l":[4]}}"#),
        (".svcs[] |= (.env.X |= . + 1 | .env.l[0] |= . * 2)", r#"{"common":{"X":3,"l":[4,2,3]},"svcs":[{"n":"one","env":{"X":3,"l":[4,2,3]}},{"n":"two","env":{"X":3,"l":[4,2,3]}},{"n":"three","env":{"X":6,"l":[14,8]}}],"z":{"X":3,"l":[4,2,3]}}"#),
    ];
    check(SVCS, rows)?;
    Ok(())
}

#[test]
fn an_update_runs_its_targets_last_first_and_with_first_last_9311() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".t[] |= (.x.p = 5 | .y.p = 6)", r#"{"a":{"p":5},"b":{"p":6},"t":[{"x":{"p":5},"y":{"p":6}},{"x":{"p":6},"y":{"p":5}}],"z":[{"p":5},{"p":6}]}"#),
        ("with(.t[]; .x.p = 5 | .y.p = 6)", r#"{"a":{"p":6},"b":{"p":5},"t":[{"x":{"p":6},"y":{"p":5}},{"x":{"p":5},"y":{"p":6}}],"z":[{"p":6},{"p":5}]}"#),
        (".t[] |= (.x.p = .y.p)", r#"{"a":{"p":1},"b":{"p":1},"t":[{"x":{"p":1},"y":{"p":1}},{"x":{"p":1},"y":{"p":1}}],"z":[{"p":1},{"p":1}]}"#),
        ("with(.t[]; .x.p = .y.p)", r#"{"a":{"p":2},"b":{"p":2},"t":[{"x":{"p":2},"y":{"p":2}},{"x":{"p":2},"y":{"p":2}}],"z":[{"p":2},{"p":2}]}"#),
        (".t[] |= (.x.q = 5 | .y.r = 6)", r#"{"a":{"p":1,"r":6,"q":5},"b":{"p":2,"q":5,"r":6},"t":[{"x":{"p":1,"r":6,"q":5},"y":{"p":2,"q":5,"r":6}},{"x":{"p":2,"q":5,"r":6},"y":{"p":1,"r":6,"q":5}}],"z":[{"p":1,"r":6,"q":5},{"p":2,"q":5,"r":6}]}"#),
        ("with(.t[]; .x.q = 5 | .y.r = 6)", r#"{"a":{"p":1,"q":5,"r":6},"b":{"p":2,"r":6,"q":5},"t":[{"x":{"p":1,"q":5,"r":6},"y":{"p":2,"r":6,"q":5}},{"x":{"p":2,"r":6,"q":5},"y":{"p":1,"q":5,"r":6}}],"z":[{"p":1,"q":5,"r":6},{"p":2,"r":6,"q":5}]}"#),
        (".t[] |= (.x.p = 5 | del(.y.p))", r#"{"a":{"p":5},"b":{},"t":[{"x":{"p":5},"y":{}},{"x":{},"y":{"p":5}}],"z":[{"p":5},{}]}"#),
        (".t[] |= (.x = .y | .x.p = 9)", r#"{"a":{"p":9},"b":{"p":9},"t":[{"x":{"p":9},"y":{"p":9}},{"x":{"p":9},"y":{"p":9}}],"z":[{"p":9},{"p":9}]}"#),
    ];
    check(
        "a: &a {p: 1}\nb: &b {p: 2}\nt:\n  - {x: *a, y: *b}\n  - {x: *b, y: *a}\nz: [*a, *b]\n",
        rows,
    )?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".svcs[] |= (.env.n = .n)", r#"{"common":{"X":1,"l":[1,2,3],"n":"one"},"svcs":[{"n":"one","env":{"X":1,"l":[1,2,3],"n":"one"}},{"n":"two","env":{"X":1,"l":[1,2,3],"n":"one"}},{"n":"three","env":{"X":5,"l":[7,8],"n":"three"}}],"z":{"X":1,"l":[1,2,3],"n":"one"}}"#),
        ("with(.svcs[]; .env.n = .n)", r#"{"common":{"X":1,"l":[1,2,3],"n":"two"},"svcs":[{"n":"one","env":{"X":1,"l":[1,2,3],"n":"two"}},{"n":"two","env":{"X":1,"l":[1,2,3],"n":"two"}},{"n":"three","env":{"X":5,"l":[7,8],"n":"three"}}],"z":{"X":1,"l":[1,2,3],"n":"two"}}"#),
        (".svcs[] |= (.env.X = key)", r#"{"common":{"X":0,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":0,"l":[1,2,3]}},{"n":"two","env":{"X":0,"l":[1,2,3]}},{"n":"three","env":{"X":2,"l":[7,8]}}],"z":{"X":0,"l":[1,2,3]}}"#),
    ];
    check(SVCS, rows)?;
    Ok(())
}

#[test]
fn new_keys_come_in_the_order_the_targets_add_them_9311() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".refs[] |= (.e.new += 1 | .e.aa = null) | .z.p = 77", r#"{"refs":[{"p":77,"n":"a","new":2,"aa":null,"e":{"new":2,"aa":null}},{"p":77,"n":"a","new":2,"aa":null,"e":{"new":2,"aa":null}},{"e":{"p":77,"n":"a","new":2,"aa":null,"e":{"new":2,"aa":null}},"n":"b"},{"e":{"p":77,"n":"a","new":2,"aa":null,"e":{"new":2,"aa":null}},"n":"c"}],"z":{"p":77,"n":"a","new":2,"aa":null,"e":{"new":2,"aa":null}}}"#),
        (".refs[] |= (.e.a = 1 | .e.b = 2)", r#"{"refs":[{"p":1,"n":"a","a":1,"b":2,"e":{"a":1,"b":2}},{"p":1,"n":"a","a":1,"b":2,"e":{"a":1,"b":2}},{"e":{"p":1,"n":"a","a":1,"b":2,"e":{"a":1,"b":2}},"n":"b"},{"e":{"p":1,"n":"a","a":1,"b":2,"e":{"a":1,"b":2}},"n":"c"}],"z":{"p":1,"n":"a","a":1,"b":2,"e":{"a":1,"b":2}}}"#),
    ];
    check(
        "refs: [&x {p: 1, n: a}, *x, {e: *x, n: b}, {e: *x, n: c}]\nz: *x\n",
        rows,
    )?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".t[] |= (.e.a.b = 1 | .f.a.c = 2)", r#"{"x":{"p":1,"a":{"b":1,"c":2}},"y":{"p":2,"a":{"c":2,"b":1}},"t":[{"e":{"p":2,"a":{"c":2,"b":1}},"f":{"p":1,"a":{"b":1,"c":2}}},{"e":{"p":1,"a":{"b":1,"c":2}},"f":{"p":2,"a":{"c":2,"b":1}}}]}"#),
        ("with(.t[]; .e.a.b = 1 | .f.a.c = 2)", r#"{"x":{"p":1,"a":{"c":2,"b":1}},"y":{"p":2,"a":{"b":1,"c":2}},"t":[{"e":{"p":2,"a":{"b":1,"c":2}},"f":{"p":1,"a":{"c":2,"b":1}}},{"e":{"p":1,"a":{"c":2,"b":1}},"f":{"p":2,"a":{"b":1,"c":2}}}]}"#),
        (".t[] |= (.e.b = 1 | .f.c = 2)", r#"{"x":{"p":1,"b":1,"c":2},"y":{"p":2,"c":2,"b":1},"t":[{"e":{"p":2,"c":2,"b":1},"f":{"p":1,"b":1,"c":2}},{"e":{"p":1,"b":1,"c":2},"f":{"p":2,"c":2,"b":1}}]}"#),
        ("with(.t[]; .e.b = 1 | .f.c = 2)", r#"{"x":{"p":1,"c":2,"b":1},"y":{"p":2,"b":1,"c":2},"t":[{"e":{"p":2,"b":1,"c":2},"f":{"p":1,"c":2,"b":1}},{"e":{"p":1,"c":2,"b":1},"f":{"p":2,"b":1,"c":2}}]}"#),
        (".t[] |= (.e.a.b = 1 | .e.a.c = 2)", r#"{"x":{"p":1,"a":{"b":1,"c":2}},"y":{"p":2,"a":{"b":1,"c":2}},"t":[{"e":{"p":2,"a":{"b":1,"c":2}},"f":{"p":1,"a":{"b":1,"c":2}}},{"e":{"p":1,"a":{"b":1,"c":2}},"f":{"p":2,"a":{"b":1,"c":2}}}]}"#),
    ];
    check(
        "x: &x {p: 1}\ny: &y {p: 2}\nt: [{e: *y, f: *x}, {e: *x, f: *y}]\n",
        rows,
    )?;
    Ok(())
}

#[test]
fn a_body_may_copy_what_it_reads_9311() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".refs[] |= (.e.q = .n | .m = .e)", r#"{"x":{"p":1,"q":1},"refs":[{"e":{"p":1,"q":1},"n":1,"m":{"p":1,"q":1}},{"e":{"p":1,"q":1},"n":2,"m":{"p":1,"q":1}},{"e":{"p":1,"q":1},"f":{"p":1,"q":1},"n":3,"m":{"p":1,"q":1}}],"z":{"p":1,"q":1}}"#),
        (r#".refs[] |= (.e.p = {"k": .e.p})"#, r#"{"x":{"p":{"k":{"k":{"k":1}}}},"refs":[{"e":{"p":{"k":{"k":{"k":1}}}},"n":1},{"e":{"p":{"k":{"k":{"k":1}}}},"n":2},{"e":{"p":{"k":{"k":{"k":1}}}},"f":{"p":{"k":{"k":{"k":1}}}},"n":3}],"z":{"p":{"k":{"k":{"k":1}}}}}"#),
        (r#".refs[] |= (.e.p |= {"k": .})"#, r#"{"x":{"p":{"k":{"k":{"k":1}}}},"refs":[{"e":{"p":{"k":{"k":{"k":1}}}},"n":1},{"e":{"p":{"k":{"k":{"k":1}}}},"n":2},{"e":{"p":{"k":{"k":{"k":1}}}},"f":{"p":{"k":{"k":{"k":1}}}},"n":3}],"z":{"p":{"k":{"k":{"k":1}}}}}"#),
        (".refs[] |= (.e.q = (.e.p // 0) + .n)", r#"{"x":{"p":1,"q":2},"refs":[{"e":{"p":1,"q":2},"n":1},{"e":{"p":1,"q":2},"n":2},{"e":{"p":1,"q":2},"f":{"p":1,"q":2},"n":3}],"z":{"p":1,"q":2}}"#),
        (r#".refs[] |= (.e.q = "\(.n)-\(.e.p)")"#, r#"{"x":{"p":1,"q":"1-1"},"refs":[{"e":{"p":1,"q":"1-1"},"n":1},{"e":{"p":1,"q":"1-1"},"n":2},{"e":{"p":1,"q":"1-1"},"f":{"p":1,"q":"1-1"},"n":3}],"z":{"p":1,"q":"1-1"}}"#),
        (".refs[] |= (.e.q = (.n as $v | $v + 1))", r#"{"x":{"p":1,"q":2},"refs":[{"e":{"p":1,"q":2},"n":1},{"e":{"p":1,"q":2},"n":2},{"e":{"p":1,"q":2},"f":{"p":1,"q":2},"n":3}],"z":{"p":1,"q":2}}"#),
        (".refs[] |= (.e.q = (.e.p | length))", r#"{"x":{"p":1,"q":1},"refs":[{"e":{"p":1,"q":1},"n":1},{"e":{"p":1,"q":1},"n":2},{"e":{"p":1,"q":1},"f":{"p":1,"q":1},"n":3}],"z":{"p":1,"q":1}}"#),
        (".refs[] |= (.e.q = key)", r#"{"x":{"p":1,"q":0},"refs":[{"e":{"p":1,"q":0},"n":1},{"e":{"p":1,"q":0},"n":2},{"e":{"p":1,"q":0},"f":{"p":1,"q":0},"n":3}],"z":{"p":1,"q":0}}"#),
        ("with(.refs[]; .e.q = (path | length))", r#"{"x":{"p":1,"q":2},"refs":[{"e":{"p":1,"q":2},"n":1},{"e":{"p":1,"q":2},"n":2},{"e":{"p":1,"q":2},"f":{"p":1,"q":2},"n":3}],"z":{"p":1,"q":2}}"#),
        (".refs[] |= (.e.q = (.e.p | kind))", r#"{"x":{"p":1,"q":"scalar"},"refs":[{"e":{"p":1,"q":"scalar"},"n":1},{"e":{"p":1,"q":"scalar"},"n":2},{"e":{"p":1,"q":"scalar"},"f":{"p":1,"q":"scalar"},"n":3}],"z":{"p":1,"q":"scalar"}}"#),
    ];
    check(
        "x: &x {p: 1}\nrefs: [{e: *x, n: 1}, {e: *x, n: 2}, {e: *x, f: *x, n: 3}]\nz: *x\n",
        rows,
    )?;
    Ok(())
}

#[test]
fn a_condition_decides_per_target_9311() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".svcs[] |= (select(.n == "two") | .env.X = 4)"#, r#"{"common":{"X":4,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":4,"l":[1,2,3]}},{"n":"two","env":{"X":4,"l":[1,2,3]}},{"n":"three","env":{"X":5,"l":[7,8]}}],"z":{"X":4,"l":[1,2,3]}}"#),
        (r#"with(.svcs[]; select(.n == "two") | .env.X = 4)"#, r#"{"common":{"X":4,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":4,"l":[1,2,3]}},{"n":"two","env":{"X":4,"l":[1,2,3]}},{"n":"three","env":{"X":5,"l":[7,8]}}],"z":{"X":4,"l":[1,2,3]}}"#),
        ("with(.svcs[]; select(.env.X == 1) | .env.X += 1)", r#"{"common":{"X":2,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":2,"l":[1,2,3]}},{"n":"two","env":{"X":2,"l":[1,2,3]}},{"n":"three","env":{"X":5,"l":[7,8]}}],"z":{"X":2,"l":[1,2,3]}}"#),
        ("with(.svcs[]; select(key == 1) | .env.X = 4)", r#"{"common":{"X":4,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":4,"l":[1,2,3]}},{"n":"two","env":{"X":4,"l":[1,2,3]}},{"n":"three","env":{"X":5,"l":[7,8]}}],"z":{"X":4,"l":[1,2,3]}}"#),
        ("with(.svcs[0]; select(.env.l[] == 2) | .env.X += 1)", r#"{"common":{"X":2,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":2,"l":[1,2,3]}},{"n":"two","env":{"X":2,"l":[1,2,3]}},{"n":"three","env":{"X":5,"l":[7,8]}}],"z":{"X":2,"l":[1,2,3]}}"#),
        (r#"with(.svcs[]; .n = "k" | select(.env.X == 5) | .env.l[0] = 0)"#, r#"{"common":{"X":1,"l":[1,2,3]},"svcs":[{"n":"k","env":{"X":1,"l":[1,2,3]}},{"n":"k","env":{"X":1,"l":[1,2,3]}},{"n":"k","env":{"X":5,"l":[0,8]}}],"z":{"X":1,"l":[1,2,3]}}"#),
        ("with(.svcs[].env; select(.X == 1) | .X = 4)", r#"{"common":{"X":4,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":4,"l":[1,2,3]}},{"n":"two","env":{"X":4,"l":[1,2,3]}},{"n":"three","env":{"X":5,"l":[7,8]}}],"z":{"X":4,"l":[1,2,3]}}"#),
        ("with(.z; select(.X == 1) | .l[0] = 4)", r#"{"common":{"X":1,"l":[4,2,3]},"svcs":[{"n":"one","env":{"X":1,"l":[4,2,3]}},{"n":"two","env":{"X":1,"l":[4,2,3]}},{"n":"three","env":{"X":5,"l":[7,8]}}],"z":{"X":1,"l":[4,2,3]}}"#),
        (r#"with(.svcs[0]; select(.n == "no") | .env.X = 4)"#, r#"{"common":{"X":1,"l":[1,2,3]},"svcs":[{"n":"one","env":{"X":1,"l":[1,2,3]}},{"n":"two","env":{"X":1,"l":[1,2,3]}},{"n":"three","env":{"X":5,"l":[7,8]}}],"z":{"X":1,"l":[1,2,3]}}"#),
    ];
    check(SVCS, rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".refs[] |= (select(.e.zz | not) | .e.new = 9)", r#"{"x":{"p":1},"refs":[{"e":{"p":1},"n":1},{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[] |= (select(.e.zz | . == null) | .e.new = 9)", r#"{"x":{"p":1},"refs":[{"e":{"p":1},"n":1},{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (r#".refs[] |= (select(.e.zz | tag == "!!null") | .e.new = 9)"#, r#"{"x":{"p":1},"refs":[{"e":{"p":1},"n":1},{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[] |= (select(.e.zz | . != 1) | .e.new = 9)", r#"{"x":{"p":1},"refs":[{"e":{"p":1},"n":1},{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[] |= (select(.zz | not) | .e.new = 9)", r#"{"x":{"p":1},"refs":[{"e":{"p":1},"n":1},{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[] |= (select(.e.zz.y | . == null) | .e.new = 9)", r#"{"x":{"p":1},"refs":[{"e":{"p":1},"n":1},{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[] |= (select(.e | .zz | . == null) | .e.new = 9)", r#"{"x":{"p":1},"refs":[{"e":{"p":1},"n":1},{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[] |= (select(.e.zz == null) | .e.new = 9)", r#"{"x":{"p":1,"new":9},"refs":[{"e":{"p":1,"new":9},"n":1},{"e":{"p":1,"new":9},"n":2},{"e":{"p":1,"new":9},"f":{"p":1,"new":9},"n":3}],"z":{"p":1,"new":9}}"#),
        (".refs[] |= (select(.e.p | . == 1) | .e.new = 9)", r#"{"x":{"p":1,"new":9},"refs":[{"e":{"p":1,"new":9},"n":1},{"e":{"p":1,"new":9},"n":2},{"e":{"p":1,"new":9},"f":{"p":1,"new":9},"n":3}],"z":{"p":1,"new":9}}"#),
        (r#".refs[] |= (select(.zz | key == "zz") | .e.new = 9)"#, r#"{"x":{"p":1},"refs":[{"e":{"p":1},"n":1},{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[] |= (.n = 5 | select(.e.zz | not) | .e.new = 9)", r#"{"x":{"p":1},"refs":[{"e":{"p":1},"n":5},{"e":{"p":1},"n":5},{"e":{"p":1},"f":{"p":1},"n":5}],"z":{"p":1}}"#),
        ("with(.refs[]; select(.zz | not or .n == 1) | .e.new = 9)", r#"{"x":{"p":1,"new":9},"refs":[{"e":{"p":1,"new":9},"n":1},{"e":{"p":1,"new":9},"n":2},{"e":{"p":1,"new":9},"f":{"p":1,"new":9},"n":3}],"z":{"p":1,"new":9}}"#),
        ("with(.refs[]; select((.e.zz | not) or (.n == 1)) | .e.new = 9)", r#"{"x":{"p":1,"new":9},"refs":[{"e":{"p":1,"new":9},"n":1},{"e":{"p":1,"new":9},"n":2},{"e":{"p":1,"new":9},"f":{"p":1,"new":9},"n":3}],"z":{"p":1,"new":9}}"#),
        ("with(.refs[]; select((.e.zz | not) and (.n == 1)) | .e.new = 9)", r#"{"x":{"p":1},"refs":[{"e":{"p":1},"n":1},{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        ("with(.refs[]; select((.e.p | not) or (.n == 1)) | .e.new = 9)", r#"{"x":{"p":1,"new":9},"refs":[{"e":{"p":1,"new":9},"n":1},{"e":{"p":1,"new":9},"n":2},{"e":{"p":1,"new":9},"f":{"p":1,"new":9},"n":3}],"z":{"p":1,"new":9}}"#),
    ];
    check(
        "x: &x {p: 1}\nrefs: [{e: *x, n: 1}, {e: *x, n: 2}, {e: *x, f: *x, n: 3}]\nz: *x\n",
        rows,
    )?;
    Ok(())
}

#[test]
fn a_stage_after_an_absent_key_gives_an_operand_nothing_9311() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".refs[0] |= (.zz | not or .n == 2)", r#"{"x":{"p":1},"refs":[false,{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[0] |= ((.zz | not) or false)", r#"{"x":{"p":1},"refs":[false,{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[0] |= ((.zz | not) and true)", r#"{"x":{"p":1},"refs":[false,{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[0] |= ((.zz | not) == true)", r#"{"x":{"p":1},"refs":[true,{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[0] |= ((.n | not) or false)", r#"{"x":{"p":1},"refs":[false,{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
        (".refs[0] |= ((.n | . == 1) or false)", r#"{"x":{"p":1},"refs":[true,{"e":{"p":1},"n":2},{"e":{"p":1},"f":{"p":1},"n":3}],"z":{"p":1}}"#),
    ];
    check(
        "x: &x {p: 1}\nrefs: [{e: *x, n: 1}, {e: *x, n: 2}, {e: *x, f: *x, n: 3}]\nz: *x\n",
        rows,
    )?;
    Ok(())
}

/// The YAML output keeps the anchors, aliases, styles and comments, as yq's does.
#[test]
fn the_yaml_output_keeps_the_aliases_9311() -> Result<()> {
    for (doc, filter, out) in [
        (
            "items: [&a {p: 1, q: 2}, &b {p: 3, q: 4}]\nrefs: [*a, *b]\nz: *a\n",
            ".refs |= (.[0].p = 9)",
            "items: [&a {p: 9, q: 2}, &b {p: 3, q: 4}]\nrefs: [*a, *b]\nz: *a\n",
        ),
        (
            "common: &c {X: 1, l: [1, 2, 3]}\nsvcs:\n  - n: one\n    env: *c\n  - n: two\n    env: *c\n  - n: three\n    env: {X: 5, l: [7, 8]}\nz: *c\n",
            ".svcs[] |= (.env.X += 1)",
            "common: &c {X: 3, l: [1, 2, 3]}\nsvcs:\n  - n: one\n    env: *c\n  - n: two\n    env: *c\n  - n: three\n    env: {X: 6, l: [7, 8]}\nz: *c\n",
        ),
        (
            "base: &b\n  p: 1 # one\n  \"q\": 'two'\nm:\n  x: *b # via x\n  y: \"5\"\nz: *b # end\n",
            ".m |= (.x.p = 9 | .y = 6)",
            "base: &b\n  p: 9 # one\n  \"q\": 'two'\nm:\n  x: *b # via x\n  y: 6\nz: *b # end\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

/// `//=` is no yq operator (`--jq-extensions`), so these rows are ours alone: it goes through the
/// alias as `=` does, and the last target runs first.
#[test]
fn an_alternative_assignment_reaches_the_anchor_9311() -> Result<()> {
    for (filter, common, third) in [
        (
            ".svcs[] |= (.env.Q //= 9)",
            r#"{"X":1,"l":[1,2,3],"Q":9}"#,
            r#"{"X":5,"l":[7,8],"Q":9}"#,
        ),
        (
            ".svcs[] |= (.env.Q //= .n)",
            r#"{"X":1,"l":[1,2,3],"Q":"two"}"#,
            r#"{"X":5,"l":[7,8],"Q":"three"}"#,
        ),
        (
            ".svcs[] |= (.env.X //= 9)",
            r#"{"X":1,"l":[1,2,3]}"#,
            r#"{"X":5,"l":[7,8]}"#,
        ),
    ] {
        let args = ["--jq-extensions", "-o=json", "-I=0"];
        let (stdout, code) = run_yq_stdin(filter, SVCS, &args)?;
        let expected = format!(
            r#"{{"common":{common},"svcs":[{{"n":"one","env":{common}}},{{"n":"two","env":{common}}},{{"n":"three","env":{third}}}],"z":{common}}}"#
        );
        assert_eq!(
            (stdout.trim_end(), code),
            (expected.as_str(), 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A body that copies a node into itself runs on each target's value (`docs/compliance/yq/limitations.md`):
/// over the document it would add a level per target, each copied to every alias. yq writes `*x`.
#[test]
fn a_body_that_copies_a_node_into_itself_adds_one_level_9311() -> Result<()> {
    let refs = "{e: *x, f: 0}, ".repeat(300);
    let doc = format!("x: &x {{p: 1}}\nw: &w {{in: *x}}\nrefs: [{refs}]\n");
    for body in [
        ".e.prev = .e",
        ".e.prev = .",
        ".e.prev = [{\"k\": .e}]",
        ".e |= (.prev = .)",
        ".e.prev = (. | to_entries)",
        ".f = .e | .e.prev = .f",
        ".f = .e | .g = {\"k\": .f} | .e.prev = .g",
    ] {
        let filter = format!(".refs[] |= ({body})");
        let (stdout, code) = run_yq_stdin(&filter, &doc, &["-o=json", "-I=0"])?;
        assert!(
            stdout.starts_with("{\"x\":{\"p\":1},"),
            "{filter}: {stdout:.200}"
        );
        assert!(
            code == 0 && stdout.len() < 300 * 200,
            "{filter}: {}",
            stdout.len()
        );
    }
    let (out, err, code) = run_yq_stdin_with_stderr(
        ".refs[] |= (.e.prev = (.e | to_entries))",
        &doc,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(
        (out.as_str(), err.trim_end(), code),
        ("", "Error:  has no keys", 1)
    );
    Ok(())
}

/// The same over two targets: each copies the node the next one writes into (#9311). Twelve items
/// took 132 G instructions when the targets were looked at one by one.
#[test]
fn targets_that_copy_two_nodes_into_each_other_add_one_level_9311() -> Result<()> {
    let refs = "{e: *x, f: *y}, {e: *y, f: *x}, ".repeat(150);
    let doc = format!("x: &x {{p: 1}}\ny: &y {{p: 2}}\nrefs: [{refs}]\n");
    for body in [
        ".e.prev = .f",
        ".e.a = .f | .e.b = .f",
        ".e.a = [.f] | .e.b = {\"k\": .f}",
        ".g = .f | .e.prev = .g",
        "(.e, .f) |= (.q = 1) | .e.a.b = .f",
    ] {
        for filter in [
            format!(".refs[] |= ({body})"),
            format!("with(.refs[]; {body})"),
        ] {
            let (stdout, code) = run_yq_stdin(&filter, &doc, &["-o=json", "-I=0"])?;
            assert!(
                stdout.starts_with("{\"x\":{\"p\":1},"),
                "{filter}: {stdout:.200}"
            );
            assert!(
                code == 0 && stdout.len() < 300 * 300,
                "{filter}: {}",
                stdout.len()
            );
        }
    }
    Ok(())
}

/// A `halt` or `halt_error` in a body stops the program as it does where no alias is in the way
/// (`.svcs[2]`).
#[test]
fn a_halt_in_a_body_stops_the_program_9311() -> Result<()> {
    let args = ["--jq-extensions", "-o=json", "-I=0"];
    for (body, exit) in [
        ("(.env.X |= halt_error)", 1),
        ("(.env.X = (.n | halt_error))", 1),
        ("(.env.X |= halt)", 0),
        ("(.env.X = (.n | halt))", 0),
    ] {
        for target in [".svcs[2]", ".svcs[0]", ".svcs[]"] {
            let filter = format!("{target} |= {body}");
            let (stdout, code) = run_yq_stdin(&filter, SVCS, &args)?;
            assert_eq!((stdout.as_str(), code), ("", exit), "{filter}");
        }
    }
    Ok(())
}

/// A body that raises part-way reports its error and writes nothing.
#[test]
fn a_body_that_raises_reports_its_error_9311() -> Result<()> {
    for filter in [
        ".svcs[] |= (.env.X = (.n | error(.)))",
        "with(.svcs[]; .env.X = 9 | .env.l.k = 1)",
    ] {
        let (stdout, code) = run_yq_stdin(filter, SVCS, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}
