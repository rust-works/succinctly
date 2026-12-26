//! #9174: `sort_keys` alias-key ordering for alternative (`//`) and selecting (`select(...)`)
//! target paths and self-deleting update bodies (captured from yq v4.53.3; dangling alias keys
//! whose anchors lie outside a collected sequence print their text per ADR-0018 rule 4(a)).

use crate::run_yq_stdin;

const TWO: &str = "b: &aa xy\nc: &zz q\ne: {m: 1, *zz : 3, *aa : 2}\nf: {p: 1, *zz : 4, *aa : 5}\n";
const ALT: &str = "b: &aa xy\nc: &zz q\nempty_m: {}\nfalse_v: false\nnull_v: null\nzero_v: 0\ne: {m: 1, *zz : 3, *aa : 2}\nf: {p: 1, *zz : 4, *aa : 5}\n";
const SEL: &str =
    "b: &aa xy\nc: &zz q\ng: [{t: 1, m: 1, *zz : 3, *aa : 2}, {t: 2, p: 1, *zz : 4, *aa : 5}]\n";
const SUB: &str = "b: &aa xy\nc: &zz q\ng: [{t: 1, sub: {m: 1, *zz : 3, *aa : 2}}, {t: 2, sub: {p: 1, *zz : 4, *aa : 5}}]\n";
const VA1: &str = "n: &n zz\na: &m {p: 1, *n : 2}\nb: *m\n";
const VA2: &str = "n: &n zz\na: &m {x: {p: 1, *n : 2}}\nb: *m\n";
const MULTI: &str = "b: &aa xy\nc: &zz q\ne: {m: 1, *zz : 3, *aa : 2}\n---\nb: &aa xy\nc: &zz q\ne: {p: 1, *zz : 4, *aa : 5}\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(default_doc: &str, args: &[&str], cases: &[&str]) {
    for case in cases {
        let (doc, rest) = case.split_once(" || ").unwrap_or((default_doc, case));
        let (f, want) = rest.split_once(" => ").unwrap();
        for line in f.lines() {
            let (out, code) = run_yq_stdin(line, doc, args).unwrap();
            assert_eq!((out.as_str(), code), (want, 0), "{line} {args:?}");
        }
    }
}

#[test]
fn test_sort_keys_alternative_target_paths_9174() {
    run(TWO, &[], &[
        &format!("{ALT} || sort_keys(.missing // .e)\nsort_keys(.false_v // .e)\nsort_keys(.null_v // .e)\nsort_keys(.missing // .false_v // .e)\nsort_keys(.e // .f) => b: &aa xy\nc: &zz q\nempty_m: {{}}\nfalse_v: false\nnull_v: null\nzero_v: 0\ne: {{*aa: 2, m: 1, *zz: 3}}\nf: {{p: 1, *zz: 4, *aa: 5}}\n"),
        &format!("{ALT} || sort_keys(.empty_m // .e)\nsort_keys(.zero_v // .e)\nsort_keys(.missing // .missing2) => b: &aa xy\nc: &zz q\nempty_m: {{}}\nfalse_v: false\nnull_v: null\nzero_v: 0\ne: {{m: 1, *zz: 3, *aa: 2}}\nf: {{p: 1, *zz: 4, *aa: 5}}\n"),
        &format!("{ALT} || sort_keys((.missing // .e), .f) => b: &aa xy\nc: &zz q\nempty_m: {{}}\nfalse_v: false\nnull_v: null\nzero_v: 0\ne: {{*aa: 2, m: 1, *zz: 3}}\nf: {{*aa: 5, p: 1, *zz: 4}}\n"),
        "(.missing // .e) |= sort_keys(.)\nwith(.missing // .e; sort_keys(.)) => b: &aa xy\nc: &zz q\ne: {*aa: 2, m: 1, *zz: 3}\nf: {p: 1, *zz: 4, *aa: 5}\nmissing: null\n",
        "sort_keys(.missing // .e) | .e.z = 1 => b: &aa xy\nc: &zz q\ne: {*aa: 2, m: 1, *zz: 3, z: 1}\nf: {p: 1, *zz: 4, *aa: 5}\n",
        ".d = 1 | sort_keys(.missing // .e) => b: &aa xy\nc: &zz q\ne: {*aa: 2, m: 1, *zz: 3}\nf: {p: 1, *zz: 4, *aa: 5}\nd: 1\n",
        ".d = 1 | sort_keys(.d // .e)\n.d = 1 | sort_keys(.missing // .missing2) => b: &aa xy\nc: &zz q\ne: {m: 1, *zz: 3, *aa: 2}\nf: {p: 1, *zz: 4, *aa: 5}\nd: 1\n",
        "sort_keys(.missing // .e) | explode(.) => b: xy\nc: q\ne: {xy: 2, m: 1, q: 3}\nf: {p: 1, q: 4, xy: 5}\n",
        "explode(.) | sort_keys(.missing // .e) => b: xy\nc: q\ne: {m: 1, q: 3, xy: 2}\nf: {p: 1, q: 4, xy: 5}\n",
        "[.e, .f] | sort_keys(.[0] // .[1]) => - {xy: 2, m: 1, q: 3}\n- {p: 1, q: 4, xy: 5}\n",
    ]);
    run(TWO, JSON, &[
        "sort_keys(.missing // .e)\nsort_keys(.. | select(has(\"m\"))) => {\"b\":\"xy\",\"c\":\"q\",\"e\":{\"xy\":2,\"m\":1,\"q\":3},\"f\":{\"p\":1,\"q\":4,\"xy\":5}}\n",
        "sort_keys(.e // .f) | .e = {\"z\": 1, \"a\": 2} => {\"b\":\"xy\",\"c\":\"q\",\"e\":{\"z\":1,\"a\":2},\"f\":{\"p\":1,\"q\":4,\"xy\":5}}\n",
    ]);
    run(TWO, &["-P"], &["sort_keys(.missing // .e) => b: &aa xy\nc: &zz q\ne:\n  *aa : 2\n  m: 1\n  *zz : 3\nf:\n  p: 1\n  *zz : 4\n  *aa : 5\n"]);
    run(TWO, &["-o=props"], &["sort_keys(.. | select(has(\"m\"))) => b = xy\nc = q\ne.xy = 2\ne.m = 1\ne.q = 3\nf.p = 1\nf.q = 4\nf.xy = 5\n"]);
}

#[test]
fn test_sort_keys_selecting_paths_and_self_del_9174() {
    run(
        SEL,
        &[],
        &[
            "sort_keys(.g[] | select(.t == 1))\nsort_keys(.g[0] | select(.t == 1))\nsort_keys(.g[] | select(.t == 1) | .)\n(.g[] | select(.t == 1)) |= sort_keys(.)\nwith(.g[] | select(.t == 1); sort_keys(.))\nsort_keys(.. | select(has(\"m\")))\nsort_keys(.. | select(tag == \"!!map\" and has(\"m\"))) => b: &aa xy\nc: &zz q\ng: [{*aa: 2, m: 1, t: 1, *zz: 3}, {t: 2, p: 1, *zz: 4, *aa: 5}]\n",
            "sort_keys(.g[] | select(.t == 2)) => b: &aa xy\nc: &zz q\ng: [{t: 1, m: 1, *zz: 3, *aa: 2}, {*aa: 5, p: 1, t: 2, *zz: 4}]\n",
            "with(.g[] | select(.t == 1); sort_keys(.) | .z = 1) => b: &aa xy\nc: &zz q\ng: [{*aa: 2, m: 1, t: 1, *zz: 3, z: 1}, {t: 2, p: 1, *zz: 4, *aa: 5}]\n",
            "with(.g[] | select(.t == 1); sort_keys(.) | .t = 9)\nwith(.g[] | select(.t == 1); .t = 9 | sort_keys(.))\nsort_keys(.g[] | select(.t == 1)) | .g[0].t = 9\n.g[0].t = 9 | sort_keys(.g[] | select(.t == 9)) => b: &aa xy\nc: &zz q\ng: [{*aa: 2, m: 1, t: 9, *zz: 3}, {t: 2, p: 1, *zz: 4, *aa: 5}]\n",
            "with(.g[]; sort_keys(.) | del(select(.t == 1)))\n.g[] |= (sort_keys(.) | del(select(.t == 1)))\nwith(.g[]; sort_keys(.) | del(. | select(.t == 1))) => b: &aa xy\nc: &zz q\ng: [{*aa: 5, p: 1, t: 2, *zz: 4}]\n",
            "with(.g[0]; sort_keys(.) | del(.)) => b: &aa xy\nc: &zz q\ng: [{t: 2, p: 1, *zz: 4, *aa: 5}]\n",
            "with(.g[]; sort_keys(.) | del(select(.t == 1)) | .a = 1) => b: &aa xy\nc: &zz q\ng: [{p: 1, *zz: 4, t: 2, *aa: 5, a: 1}]\n",
        ],
    );
    run(
        TWO,
        &[],
        &[
            "sort_keys(.[] | select(has(\"m\")))\nsort_keys(.e | select(.m == 1))\nwith(.e; sort_keys(.) | del(select(.m == 9))) => b: &aa xy\nc: &zz q\ne: {*aa: 2, m: 1, *zz: 3}\nf: {p: 1, *zz: 4, *aa: 5}\n",
            "sort_keys(.e | select(.m == 9)) => b: &aa xy\nc: &zz q\ne: {m: 1, *zz: 3, *aa: 2}\nf: {p: 1, *zz: 4, *aa: 5}\n",
            "[.e, .f] | sort_keys(.[] | select(has(\"m\"))) => - {xy: 2, m: 1, q: 3}\n- {p: 1, q: 4, xy: 5}\n",
            "[.b, .c, .e, .f] | sort_keys(.[] | select(has(\"m\"))) => - &aa xy\n- &zz q\n- {*aa: 2, m: 1, *zz: 3}\n- {p: 1, *zz: 4, *aa: 5}\n",
            &format!("{SUB} || with(.g[] | select(.t == 1); sort_keys(.sub)) => b: &aa xy\nc: &zz q\ng: [{{t: 1, sub: {{*aa: 2, m: 1, *zz: 3}}}}, {{t: 2, sub: {{p: 1, *zz: 4, *aa: 5}}}}]\n"),
            "b: &aa xy\nc: &zz q\na: {t: 1, child: {m: 1, *zz : 3, *aa : 2}}\n || with(.. | select(.t == 1); .child.t = 1 | sort_keys(.)) => b: &aa xy\nc: &zz q\na: {child: {m: 1, *zz: 3, *aa: 2, t: 1}, t: 1}\n",
            "n: &n zz\na: &m {k: 1}\ne: {sub: *m, p: 1, *n : 2}\n || .d = 1 | sort_keys(.[] | select(.sub | kind == \"map\")) => n: &n zz\na: &m {k: 1}\ne: {sub: *m, p: 1, *n: 2}\nd: 1\n",
            "n: &n zz\ne: {sub: !custom {k: 1}, p: 1, *n : 2}\n || .d = 1 | sort_keys(.[] | select(.sub | type == \"!!map\")) => n: &n zz\ne: {p: 1, sub: !custom {k: 1}, *n: 2}\nd: 1\n",
            "b: &aa xy\nc: &zz q\nouter: {m: 1, *zz : 3, *aa : 2, child: {*zz : 3, m: 1, *aa : 2}}\n || .d = 1 | sort_keys(.. | select((has(\"child\") | not) or ([.child[]] == [1, 3, 2]))) => b: &aa xy\nc: &zz q\nd: 1\nouter: {m: 1, *zz: 3, *aa: 2, child: {m: 1, *zz: 3, *aa: 2}}\n",
            "b: &aa xy\nc: &zz q\ng: [{m: 1, *zz : 3, *aa : 2}, {p: 1, *zz : 4, *aa : 5}]\n || with(.missing // .g; sort_keys(.[])) => b: &aa xy\nc: &zz q\ng: [{*aa: 2, m: 1, *zz: 3}, {*aa: 5, p: 1, *zz: 4}]\nmissing: null\n",
            "b: &aa xy\nc: &zz q\ng: [{m: 1, *zz : 3, *aa : 2}, {p: 1, *zz : 4, *aa : 5}]\n || .d = 1 | with(.missing // .g; sort_keys(.[])) => b: &aa xy\nc: &zz q\ng: [{*aa: 2, m: 1, *zz: 3}, {*aa: 5, p: 1, *zz: 4}]\nd: 1\nmissing: null\n",
        ],
    );
}

#[test]
fn test_sort_keys_dynamic_targets_aliases_and_multidoc_9174() {
    run(
        VA1,
        &[],
        &[
            "sort_keys(.. | select(has(\"p\")))\nsort_keys(.missing // .a) => n: &n zz\na: &m {*n: 2, p: 1}\nb: *m\n",
            "sort_keys(.b | select(has(\"p\")))\nsort_keys(.missing // .b) => n: &n zz\na: &m {p: 1, *n: 2}\nb: *m\n",
            &format!("{VA2} || sort_keys(.b.x | select(has(\"p\")))\nsort_keys(.missing // .b.x) => n: &n zz\na: &m {{x: {{*n: 2, p: 1}}}}\nb: *m\n"),
            &format!("{VA2} || with(.missing // .b; sort_keys(.x)) => n: &n zz\na: &m {{x: {{*n: 2, p: 1}}}}\nb: *m\nmissing: null\n"),
            &format!("{VA2} || with(.missing // .b; sort_keys(.)) => n: &n zz\na: &m {{x: {{p: 1, *n: 2}}}}\nb: *m\nmissing: null\n"),
            &format!("{MULTI} || sort_keys(.missing // .e) => b: &aa xy\nc: &zz q\ne: {{*aa: 2, m: 1, *zz: 3}}\n---\nb: &aa xy\nc: &zz q\ne: {{*aa: 5, p: 1, *zz: 4}}\n"),
            &format!("{MULTI} || sort_keys(.. | select(has(\"m\"))) => b: &aa xy\nc: &zz q\ne: {{*aa: 2, m: 1, *zz: 3}}\n---\nb: &aa xy\nc: &zz q\ne: {{p: 1, *zz: 4, *aa: 5}}\n"),
        ],
    );
}
