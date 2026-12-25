//! #9174: `sort_keys` alias-key ordering behind leading static navigation, over collected
//! sequences and slices, and through value-alias prefixes (captured from yq v4.53.3; dangling
//! alias keys whose anchors lie outside the result print their text per ADR-0018 rule 4(a)).

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const FLOW: &str = "b: &aa xy\nc: &zz q\ne: {m: 1, *zz : 3, *aa : 2}\n";
const TWO: &str = "b: &aa xy\nc: &zz q\ne: {m: 1, *zz : 3, *aa : 2}\nf: {m: 1, *zz : 3, *aa : 2}\n";
const VA1: &str = "n: &n zz\na: &m {x: {p: 1, *n : 2}}\nb: *m\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn eq(input: &str, filter: &str, expected: &str, args: &[&str]) {
    for f in filter.lines() {
        let (out, code) = run_yq_stdin(f, input, args).unwrap();
        assert_eq!((out.as_str(), code), (expected, 0), "{f} {args:?}");
    }
}

fn run(default_doc: &str, args: &[&str], cases: &[&str]) {
    for case in cases {
        let (doc, rest) = case.split_once(" || ").unwrap_or((default_doc, case));
        let (f, want) = rest.split_once(" => ").unwrap();
        eq(doc, f, want, args);
    }
}

#[test]
fn test_sort_keys_behind_leading_static_nav_9174() {
    run(
        FLOW,
        &[],
        &[
            ".e | sort_keys(.)\n.e | sort_keys(..)\n.e | sort_keys(.) | explode(.) => {xy: 2, m: 1, q: 3}\n",
            ".e | sort_keys(.) | .z = 1 => {xy: 2, m: 1, q: 3, z: 1}\n",
            ".e | sort_keys(.) | del(.m) | .m = 9 => {xy: 2, q: 3, m: 9}\n",
            ".e | .z = 1 | sort_keys(.) | .y = 2 => {xy: 2, m: 1, z: 1, q: 3, y: 2}\n",
            ".e | explode(.) | sort_keys(.) => {m: 1, q: 3, xy: 2}\n",
            ".nope | sort_keys(.) => null\n",
            "b: &aa xy\nc: &zz q\ne:\n  m: 1\n  *zz : 3\n  *aa : 2\nf: [{m: 1, *aa : 2}]\n || .e | sort_keys(.) => xy: 2\nm: 1\nq: 3\n",
            "b: &aa xy\nc: &zz q\ne:\n  m: 1\n  *zz : 3\n  *aa : 2\nf: [{m: 1, *aa : 2}]\n || .f[0] | sort_keys(.) => {xy: 2, m: 1}\n",
            "b: &aa xy\nc: &zz q\ne:\n  m: 1\n  *zz : 3\n  *aa : 2\nf: [{m: 1, *aa : 2}]\n || .f | sort_keys(..) => [{xy: 2, m: 1}]\n",
            "b: &aa xy\nc: &zz q\ne:\n  m: 1\n  *zz : 3\n  *aa : 2\nf: [{m: 1, *aa : 2}]\n || .f | sort_keys(..) | .[0].z = 1 => [{xy: 2, m: 1, z: 1}]\n",
            "b: &aa xy\nc: &zz q\na:\n  e: {m: 1, *zz : 3, *aa : 2}\n || .a.e | sort_keys(.) => {xy: 2, m: 1, q: 3}\n",
            "b: &aa xy\nc: &zz q\na:\n  e: {m: 1, *zz : 3, *aa : 2}\n || .a | sort_keys(.e) => e: {xy: 2, m: 1, q: 3}\n",
            "e: {b: &aa xy, c: &zz q, sub: {m: 1, *zz : 3, *aa : 2}}\n || .e | sort_keys(.sub)\n.e | sort_keys(..) => {b: &aa xy, c: &zz q, sub: {*aa: 2, m: 1, *zz: 3}}\n",
            "k: &zz a\ne:\n  # hz\n  *zz : 1 # lz\n  # hm\n  m: 2 # lm\n || .e | sort_keys(.) => # hm\nm: 2 # lm\n# hz\na: 1 # lz\n",
            "n: &n zz\na: &m {x: {p: 1, *n : 2}}\nb: *m\n || .b.x | sort_keys(.) => {zz: 2, p: 1}\n",
        ],
    );
    run(
        FLOW,
        JSON,
        &[
            ".e | sort_keys(.)\n.e | sort_keys(..) => {\"xy\":2,\"m\":1,\"q\":3}\n",
            ".e | sort_keys(.) | .z = 1 => {\"xy\":2,\"m\":1,\"q\":3,\"z\":1}\n",
            ".e | explode(.) | sort_keys(.) => {\"m\":1,\"q\":3,\"xy\":2}\n",
            "n: &n zz\na: &m {p: 1, *n : 2}\nb: *m\n || .b | sort_keys(.) => {\"p\":1,\"zz\":2}\n",
            "a: &x {sub: {z: 1, a: 2}}\ne: {u: *x, v: *x}\n || .e | sort_keys(.u.sub) => {\"u\":{\"sub\":{\"a\":2,\"z\":1}},\"v\":{\"sub\":{\"a\":2,\"z\":1}}}\n",
        ],
    );
    let (pr, xm) = ("xy = 2\nm = 1\nq = 3\n", "<xy>2</xy>\n<m>1</m>\n<q>3</q>\n");
    eq(FLOW, ".e | sort_keys(.)", "xy: 2\nm: 1\nq: 3\n", &["-P"]);
    eq(FLOW, ".e | sort_keys(.)", pr, &["-o=props"]);
    eq(FLOW, ".e | sort_keys(.)", xm, &["-o=xml"]);
    let m = ".e | sort_keys(.) | .m line_comment = \"x\"";
    let (out, err, code) = run_yq_stdin_with_stderr(m, FLOW, &[]).unwrap();
    assert_eq!((out.as_str(), code), ("", 1));
    assert!(err.contains("#2679"), "{err}");
    let sh = "a: &x {p: 1}\nk: &aa xy\ne: {u: *x, v: *x, m: 1, *aa : 2}\n";
    let (out, code) = run_yq_stdin(".e | sort_keys(.) | .u.p = 9", sh, JSON).unwrap();
    assert_eq!(code, 0);
    assert!(out.contains("\"u\":{\"p\":9},\"v\":{\"p\":9}"), "{out}");
}

#[test]
fn test_sort_keys_over_collected_sequences_and_slices_9174() {
    run(
        TWO,
        &[],
        &[
            "[.e] | sort_keys(..)\n[.e] | sort_keys(.[0])\n[.e] | .[0] |= sort_keys(.)\n[.e] | sort_keys(..) | explode(.) => - {xy: 2, m: 1, q: 3}\n",
            "[.e, .f] | sort_keys(..) => - {xy: 2, m: 1, q: 3}\n- {xy: 2, m: 1, q: 3}\n",
            "[.e, .f] | sort_keys(.[0]) => - {xy: 2, m: 1, q: 3}\n- {m: 1, q: 3, xy: 2}\n",
            "[.e] | sort_keys(..) | .[0].z = 1 => - {xy: 2, m: 1, q: 3, z: 1}\n",
            "[.e] | sort_keys(.[0]) | del(.[0].m) | .[0].m = 9 => - {xy: 2, q: 3, m: 9}\n",
            "[.e] | explode(.) | sort_keys(..) => - {m: 1, q: 3, xy: 2}\n",
            "[.e] | sort_keys(..) | .[0] => {xy: 2, m: 1, q: 3}\n",
            "[.b, .c, .e] | sort_keys(.[2]) => - &aa xy\n- &zz q\n- {*aa: 2, m: 1, *zz: 3}\n",
            "b: &aa xy\nc: &zz q\ng: [{m: 1, *zz : 3, *aa : 2}, {m: 1, *zz : 3, *aa : 2}]\n || .g[0:] | sort_keys(..)\n[.g[]] | sort_keys(..) => - {xy: 2, m: 1, q: 3}\n- {xy: 2, m: 1, q: 3}\n",
            "b: &aa xy\nc: &zz q\ng: [{m: 1, *zz : 3, *aa : 2}, {m: 1, *zz : 3, *aa : 2}]\n || .g[1:] | sort_keys(..) => - {xy: 2, m: 1, q: 3}\n",
        ],
    );
    run(
        TWO,
        JSON,
        &[
            "[.e] | sort_keys(..) => [{\"xy\":2,\"m\":1,\"q\":3}]\n",
            "[.e, .f] | sort_keys(.[0]) => [{\"xy\":2,\"m\":1,\"q\":3},{\"m\":1,\"q\":3,\"xy\":2}]\n",
            "[.e] | sort_keys(..) | .[0].z = 1 => [{\"xy\":2,\"m\":1,\"q\":3,\"z\":1}]\n",
            "[.e] | sort_keys(..) | .[0] => {\"xy\":2,\"m\":1,\"q\":3}\n",
        ],
    );
    let (po, pr) = ("- xy: 2\n  m: 1\n  q: 3\n", "0.xy = 2\n0.m = 1\n0.q = 3\n");
    eq(TWO, "[.e] | sort_keys(..)", po, &["-P"]);
    eq(TWO, "[.e] | sort_keys(..)", pr, &["-o=props"]);
}

#[test]
fn test_sort_keys_through_value_alias_prefix_9174() {
    run(
        VA1,
        &[],
        &[
            "sort_keys(.b.x)\n.b.x |= sort_keys(.)\nwith(.b.x; sort_keys(.))\nwith(.b; sort_keys(.x))\n.b |= sort_keys(.x)\nwith(.b; .x |= sort_keys(.)) => n: &n zz\na: &m {x: {*n: 2, p: 1}}\nb: *m\n",
            "sort_keys(.b.x) | .b.x.z = 1\nsort_keys(.b.x) | .a.x.z = 1\nsort_keys(.a.x) | .b.x.z = 1\nwith(.b.x; sort_keys(.) | .z = 1) => n: &n zz\na: &m {x: {*n: 2, p: 1, z: 1}}\nb: *m\n",
            "with(.b.x; .z = 1 | sort_keys(.) | .y = 2)\n.b.x.z = 1 | sort_keys(.b.x) | .a.x.y = 2 => n: &n zz\na: &m {x: {*n: 2, p: 1, z: 1, y: 2}}\nb: *m\n",
            "sort_keys(.b.x) | del(.b.x.p) | .b.x.p = 9\nsort_keys(.a.x) | del(.b.x.p) | .a.x.p = 9 => n: &n zz\na: &m {x: {*n: 2, p: 9}}\nb: *m\n",
            "sort_keys(.a.x) | .a.x.c = 1 | sort_keys(.b.x) | .b.x.y = 2 => n: &n zz\na: &m {x: {c: 1, *n: 2, p: 1, y: 2}}\nb: *m\n",
            "sort_keys(.b.x) | explode(.) => n: zz\na: {x: {zz: 2, p: 1}}\nb: {x: {zz: 2, p: 1}}\n",
            "explode(.) | sort_keys(.b.x) => n: zz\na: {x: {p: 1, zz: 2}}\nb: {x: {p: 1, zz: 2}}\n",
            "sort_keys(.b.x) | .b = 5 => n: &n zz\na: &m {x: {*n: 2, p: 1}}\nb: 5\n",
            ".b = {\"x\": {\"p\": 1, \"zz\": 2}} | sort_keys(.b.x) => n: &n zz\na: &m {x: {p: 1, *n: 2}}\nb:\n  x:\n    p: 1\n    zz: 2\n",
            "sort_keys(.b.x) | .b = {\"x\": {\"p\": 1, \"zz\": 2}} | del(.b.x.p) | .a.x.z = 1 => n: &n zz\na: &m {x: {*n: 2, p: 1, z: 1}}\nb:\n  x:\n    zz: 2\n",
            "sort_keys(.b.x) | .a.x = {\"p\": 1, \"zz\": 2} => n: &n zz\na: &m {x: {p: 1, zz: 2}}\nb: *m\n",
            "n: &n zz\na: &m {x: {p: 1, *n : 2}}\nb: *m\nc: *m\n || sort_keys(.b.x) => n: &n zz\na: &m {x: {*n: 2, p: 1}}\nb: *m\nc: *m\n",
            "n: &n zz\na: &m1 {y: {p: 1, *n : 2}}\nb: &m2 {x: *m1}\nc: *m2\n || sort_keys(.c.x.y) => n: &n zz\na: &m1 {y: {*n: 2, p: 1}}\nb: &m2 {x: *m1}\nc: *m2\n",
            "n: &n zz\na: &m1 {y: {p: 1, *n : 2}}\nb: &m2 {x: *m1}\nc: *m2\n || .c.x = {\"y\": {\"p\": 1, \"zz\": 2}} | sort_keys(.b.x.y) => n: &n zz\na: &m1 {y: {p: 1, *n: 2}}\nb: &m2 {x: {y: {p: 1, zz: 2}}}\nc: *m2\n",
            "n: &n zz\na: &m1 {p: 1, *n : 2}\nb: &m2 {x: *m1}\nc: *m2\n || sort_keys(.c.x) => n: &n zz\na: &m1 {p: 1, *n: 2}\nb: &m2 {x: *m1}\nc: *m2\n",
            "n: &n zz\na: &m [{p: 1, *n : 2}]\nb: *m\n || sort_keys(.b[0])\nsort_keys(.b[])\nsort_keys(.b[-1]) => n: &n zz\na: &m [{*n: 2, p: 1}]\nb: *m\n",
            "n: &n zz\na: &m {x: {p: 1, *n : 2}}\nl: [*m]\n || sort_keys(.l[0].x) => n: &n zz\na: &m {x: {*n: 2, p: 1}}\nl: [*m]\n",
            "n: &n zz\na: &m {x: {p: 1, *n : 2}}\nl: [*m, {x: {p: 1, zz: 2}}]\n || del(.l[0]) | sort_keys(.l[0].x) => n: &n zz\na: &m {x: {p: 1, *n: 2}}\nl: [{x: {p: 1, zz: 2}}]\n",
            "n: &n zz\na: &m {x: {p: 1, *n : 2}, y: {p: 1, *n : 2}}\nb: *m\n || sort_keys(.b.x) | with(.b; .x = .y)\nsort_keys(.a.x) | .b |= (.x = .y) => n: &n zz\na: &m {x: {p: 1, *n: 2}, y: {p: 1, *n: 2}}\nb: *m\n",
            "with(.b; .x.c = 1) | sort_keys(.a.x) | .a.x.y = 2 => n: &n zz\na: &m {x: {c: 1, p: 1, *n: 2, y: 2}}\nb: *m\n",
        ],
    );
    let vj = "{\"n\":\"zz\",\"a\":{\"x\":{\"zz\":2,\"p\":1}},\"b\":{\"x\":{\"zz\":2,\"p\":1}}}\n";
    let vp = "n = zz\na.x.zz = 2\na.x.p = 1\nb.x.zz = 2\nb.x.p = 1\n";
    eq(VA1, "sort_keys(.b.x)", vj, JSON);
    eq(VA1, "sort_keys(.b.x)", vp, &["-o=props"]);
}
