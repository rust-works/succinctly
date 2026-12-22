//! #9458 (part 1): writes to merged members after merge-list edits (outputs from yq v4.53.3).
use crate::run_yq_stdin_with_stderr;
use anyhow::Result;
const DOC: &str = "d: &d {a: 1, ac: 2}\ne: &e {a: 10, ae: 3}\nf: &f {a: 20, af: 4}\nn: &n [*d, *e]\nm: &m {<<: *n, own: 7}\nw: &w {<<: [*d, *e], own: 7}\nwc: *w\ns: {<<: *d, own: 7}\n";
const DOC_W: &str = "d: &d {a: 1, ac: 2}\ne: &e {a: 10, ae: 3}\nf: &f {a: 20, af: 4}\nw: &w {<<: [*d, *e], own: 7}\nwc: *w\ns: {<<: *d, own: 7}\n";
const J: &[&str] = &["-o=json", "-I=0"];
const SJ: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];
#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    (DOC_W, r#"del(.w["<<"][0]) | .w.ac = 4"#, &[], "d: &d {a: 1, ac: 2}\ne: &e {a: 10, ae: 3}\nf: &f {a: 20, af: 4}\nw: &w {!!merge <<: [*e], own: 7, ac: 4}\nwc: *w\ns: {!!merge <<: *d, own: 7}\n"),
    (DOC_W, r#"del(.w["<<"][-1], .wc["<<"][1]) | .w.a = 4"#, &[], "d: &d {a: 4, ac: 2}\ne: &e {a: 10, ae: 3}\nf: &f {a: 20, af: 4}\nw: &w {!!merge <<: [*d], own: 7}\nwc: *w\ns: {!!merge <<: *d, own: 7}\n"),
    (DOC_W, r#"del(.w["<<"][0], .w["<<"][1]) | .w.a = 4"#, &[], "d: &d {a: 1, ac: 2}\ne: &e {a: 10, ae: 3}\nf: &f {a: 20, af: 4}\nw: &w {!!merge <<: [], own: 7, a: 4}\nwc: *w\ns: {!!merge <<: *d, own: 7}\n"),
    (DOC, r#"del(.w["<<"][0]) | .w.a = 4 | [.d, .e, .w]"#, SJ, "[{\"a\":1,\"ac\":2},{\"a\":4,\"ae\":3},{\"a\":4,\"ae\":3,\"own\":7}]\n"),
    (DOC_W, r#"del(.w["<<"], .w["<<"][0]) | .w.a = 4"#, &[], "d: &d {a: 1, ac: 2}\ne: &e {a: 10, ae: 3}\nf: &f {a: 20, af: 4}\nw: &w {own: 7, a: 4}\nwc: *w\ns: {!!merge <<: *d, own: 7}\n"),
    (DOC_W, r#".w["<<"] = [] | .w.a = 4"#, &[], "d: &d {a: 1, ac: 2}\ne: &e {a: 10, ae: 3}\nf: &f {a: 20, af: 4}\nw: &w {!!merge <<: [], own: 7, a: 4}\nwc: *w\ns: {!!merge <<: *d, own: 7}\n"),
    ("d: &d {a: 1}\ne: &e {a: 10}\nw:\n  <<:\n    - *d\n    - *e\n  own: 7\n", r#".w["<<"] = [] | .w.a = 4"#, &[], "d: &d {a: 1}\ne: &e {a: 10}\nw:\n  !!merge <<: []\n  own: 7\n  a: 4\n"),
    (DOC, r#".w["<<"] = 5 | .w.a = 4 | [.d, .e, .w.a]"#, J, "[{\"a\":1,\"ac\":2},{\"a\":10,\"ae\":3},4]\n"),
    (DOC, r#"del(.s["<<"][0]) | .s.a = 4 | [.d, .s]"#, J, "[{\"a\":4,\"ac\":2},{\"a\":4,\"ac\":2,\"own\":7}]\n"),
    (DOC, "del(.n[0]) | .m.ac = 4 | [.d, .e, .n, .m.ac]", J, "[{\"a\":1,\"ac\":2},{\"a\":10,\"ae\":3},[{\"a\":10,\"ae\":3}],4]\n"),
    (DOC, "del(.n[0]) | .m.a = 4 | [.d, .e, .n, .m]", SJ, "[{\"a\":1,\"ac\":2},{\"a\":4,\"ae\":3},[{\"a\":4,\"ae\":3}],{\"a\":4,\"ae\":3,\"own\":7}]\n"),
    (DOC, ".n = [] | .m.a = 4 | [.d, .e, .n, .m.a]", J, "[{\"a\":1,\"ac\":2},{\"a\":10,\"ae\":3},[],4]\n"),
    (DOC, ".n = [] | .m.a = 4 | [.d, .e, .m]", SJ, "[{\"a\":1,\"ac\":2},{\"a\":10,\"ae\":3},{\"own\":7,\"a\":4}]\n"),
    (DOC, ".n[0] = 5 | .m.a = 4 | [.d, .e, .m.a]", J, "[{\"a\":1,\"ac\":2},{\"a\":10,\"ae\":3},4]\n"),
    (DOC, ".n[0] = 5 | .m.a = 4 | [.d, .e, .m.a]", SJ, "[{\"a\":1,\"ac\":2},{\"a\":4,\"ae\":3},4]\n"),
    (DOC, ".n = .d | .m.a = 4 | [.d, .n]", J, "[{\"a\":1,\"ac\":2},{\"a\":4,\"ac\":2}]\n"),
    (DOC, r#"del(.w["<<"][5]) | .w.a = 4 | [.d.a, .e.a]"#, J, "[1,4]\n"),
    (DOC, r#"del(.d) | del(.w["<<"][0]) | del(.f) | .w.a = 4 | [.e.a, .w.a]"#, J, "[4,4]\n"),
    ("d: &d {a: 1}\nn: &n []\nm: {<<: *n, own: 7}\n", ".n = [.d] | .m.a = 4 | [.d.a, .n[0].a]", J, "[1,4]\n"),
    ("d: &d {a: 1, ac: 2}\ne: &e {a: 10, ae: 3}\narr: [{own: 7, <<: [*d, *e]}]\n", r#"del(.arr[0]["<<"][0]) | .arr[0].ac = 4"#, &[], "d: &d {a: 1, ac: 2}\ne: &e {a: 10, ae: 3}\narr: [{own: 7, !!merge <<: [*e], ac: 4}]\n"),
    ("b: &b {a: 1}\nm: {<<: *b, \"<<\": 5}\n", ".m.a = 4 | [.b.a, .m.a]", J, "[4,4]\n"),
    (DOC, "del(.n) | .m.a = 4 | [.d, .e]", J, "[{\"a\":1,\"ac\":2},{\"a\":4,\"ae\":3}]\n"),
];
#[test]
fn writes_follow_updated_merge_list_9458() -> Result<()> {
    for &(doc, filter, args, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    }
    let r = run_yq_stdin_with_stderr(r#"del(.w["<<"][-9])"#, DOC, &[])?;
    assert_eq!(r.2, 1);
    Ok(())
}
