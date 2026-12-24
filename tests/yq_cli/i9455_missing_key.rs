//! #9455: an update body that reads a missing key through an alias and then asks a `select`. yq adds
//! the key as it reads it, so the anchor and every alias hold it, whatever the `select` answers.
//!
//! Every row is yq v4.53.3's answer, except where a test says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "x: &x {p: 1, q: 2, l: [1]}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\ny: &y {c: *x}\nn: {d: *y}\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_missing_key_read_through_an_alias_is_added_to_the_anchor_9455() -> Result<()> {
    let added = r#"{"x":{"p":1,"q":2,"l":[1],"k":null},"refs":[{"p":1,"q":2,"l":[1],"k":null},{"p":5},{"p":1,"q":2,"l":[1],"k":null}],"m":{"a":{"p":1,"q":2,"l":[1],"k":null},"e":{"p":3}},"y":{"c":{"p":1,"q":2,"l":[1],"k":null}},"n":{"d":{"c":{"p":1,"q":2,"l":[1],"k":null}}}}"#;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m |= (.a.k | select(false))", added),
        (".m |= (.a.k | select(.p == 1 or (.q | not)))", added),
        (".refs[0] |= (.k | select(false))", added),
        (".n |= (.d.c.k | select(false))", added),
        (".n |= (.d.k | select(false))", r#"{"x":{"p":1,"q":2,"l":[1]},"refs":[{"p":1,"q":2,"l":[1]},{"p":5},{"p":1,"q":2,"l":[1]}],"m":{"a":{"p":1,"q":2,"l":[1]},"e":{"p":3}},"y":{"c":{"p":1,"q":2,"l":[1]},"k":null},"n":{"d":{"c":{"p":1,"q":2,"l":[1]},"k":null}}}"#),
        (".m |= (.a.k | select((.p != 1) and . == null))", r#"{"x":{"p":1,"q":2,"l":[1],"k":null},"refs":[{"p":1,"q":2,"l":[1],"k":null},{"p":5},{"p":1,"q":2,"l":[1],"k":null}],"m":null,"y":{"c":{"p":1,"q":2,"l":[1],"k":null}},"n":{"d":{"c":{"p":1,"q":2,"l":[1],"k":null}}}}"#),
        (".m.a |= (.k | select(. == null))", r#"{"x":{"p":1,"q":2,"l":[1],"k":null},"refs":[{"p":1,"q":2,"l":[1],"k":null},{"p":5},{"p":1,"q":2,"l":[1],"k":null}],"m":{"a":null,"e":{"p":3}},"y":{"c":{"p":1,"q":2,"l":[1],"k":null}},"n":{"d":{"c":{"p":1,"q":2,"l":[1],"k":null}}}}"#),
        (".refs[] |= (.k | select(. == null))", r#"{"x":{"p":1,"q":2,"l":[1],"k":null},"refs":[null,null,null],"m":{"a":{"p":1,"q":2,"l":[1],"k":null},"e":{"p":3}},"y":{"c":{"p":1,"q":2,"l":[1],"k":null}},"n":{"d":{"c":{"p":1,"q":2,"l":[1],"k":null}}}}"#),
        (".refs[] |= (.k | select(false)) | .x", r#"{"p":1,"q":2,"l":[1],"k":null}"#),
        (".m |= map_values(.k | select(false)) | .x", r#"{"p":1,"q":2,"l":[1],"k":null}"#),
        (".m |= (.a.k | select(false)) | .refs[0].p = 7 | .x", r#"{"p":7,"q":2,"l":[1],"k":null}"#),
        (".m |= (.a.p = 3 | .a.k | select(false)) | .x", r#"{"p":3,"q":2,"l":[1],"k":null}"#),
        (".m.a.p = 5 | .m |= (.a.k | select(false)) | .x", r#"{"p":5,"q":2,"l":[1],"k":null}"#),
    ];
    check(DOC, rows)
}

#[test]
fn the_aliases_of_the_anchor_that_got_the_key_stay_aliases_9455() -> Result<()> {
    let doc = "x: &x {p: 1, q: 2}\nm: {a: *x}\n";
    for (pass, m) in [("false", "{a: *x}"), ("true", "null")] {
        let out = format!("x: &x {{p: 1, q: 2, k: null}}\nm: {m}\n");
        let filter = format!(".m |= (.a.k | select({pass}))");
        assert_eq!(run_yq_stdin(&filter, doc, &[])?, (out, 0), "{filter}");
    }
    Ok(())
}

/// yq reads without adding keys in a right side, an operand, a condition and a binding's source. A
/// write there that adds none is made in the document as before.
#[test]
fn a_read_only_place_adds_no_key_9455() -> Result<()> {
    let doc = "x: &x {p: 1}\nm: {a: *x}\n";
    let z = |value: &str| format!(r#"{{"x":{{"p":1}},"m":{{"a":{{"p":1}}}},"z":{value}}}"#);
    let (null, one, node) = (z("null"), z("1"), z(r#"{"p":1}"#));
    let (null, one, node) = (null.as_str(), one.as_str(), node.as_str());
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".z = (.m |= (.a.k | select(false)) | .p)", null),
        (".z = (.m |= (.a.k | select(false)) | .x)", node),
        (".z = (.m[] |= (.k | select(false)) | .p)", null),
        (".z = (.m |= map_values(.k | select(false)) | .p)", null),
        (".z = (.m |= (.a |= (.k | select(false))) | .p)", null),
        (".z = (.m |= (.a.p as $v | .a.k | select($v == 2)) | .p)", null),
        (".z = (.m | .a |= (.k | select(false)) | .p)", null),
        (".z = (.m |= (.a.p = 3 | .a.k | select(false)) | .p)", r#"{"x":{"p":3},"m":{"a":{"p":3}},"z":null}"#),
        (".z += (.m |= (.a.k | select(false)) | .x.p)", one),
        ("(.m |= (.a.k | select(false)) | .x.p) as $v | .z = $v", one),
        ("select((.m |= (.a.k | select(false))) | .x.p == 1)", r#"{"x":{"p":1},"m":{"a":{"p":1}}}"#),
        ("(.m |= (.a.k | select(false)) | .x) * {\"r\": 1}", r#"{"p":1,"r":1}"#),
        (".z = (.m |= (.a.p | select(true)) | .p)", r#"{"x":{"p":1},"m":1,"z":null}"#),
    ];
    check(doc, rows)
}

/// The first three rows are yq's answer: the key is there, a scalar has none, and `m.a` is another
/// node. The other bodies are left as they were before #9455: yq adds a key or a list item in each,
/// except under the key that the `<<` brings in, and here nothing is added.
#[test]
fn a_read_that_is_not_one_plain_missing_key_adds_nothing_9455() -> Result<()> {
    let x = r#"{"p":1,"q":2,"l":[1]}"#;
    check(
        DOC,
        &[
            (".m |= (.a.p | select(false)) | .x", x),
            (".m |= (.a.p.k | select(false)) | .x", x),
            (r#".m.a = {"r": 1} | .m |= (.a.k | select(false)) | .x"#, x),
            (".m |= (.a.k[0] | select(false)) | .x", x),
            (".m |= (.a.k? | select(false)) | .x", x),
            (".m |= (.a.k | select(.[0] == 1)) | .x", x),
            (r#".m |= (.a.k | select(has("p"))) | .x"#, x),
            (r#".m |= (.a["r*"] | select(false)) | .x"#, x),
            (r#".m |= (.a["1"] | select(false)) | .x"#, x),
            (".m |= (.a.l[2] | select(false)) | .x", x),
            (".m |= (.a.k.j | select(false)) | .x", x),
            (".m |= (.e.k | select(false)) | .m.e", r#"{"p":3}"#),
            (".refs[] |= (.k | select(false)) | .refs[1]", r#"{"p":5}"#),
        ],
    )?;
    let merged = "b: &b {k: 3}\nx: &x\n  <<: *b\n  p: 1\nm: {a: *x}\n";
    for key in ["j", "k"] {
        let filter = format!(".m |= (.a.{key} | select(false)) | .x");
        check(merged, &[(filter.as_str(), r#"{"k":3,"p":1}"#)])?;
    }
    Ok(())
}

/// Each target of such a body costs a copy of the document, so past 16 the body keeps its run over
/// the copy, where yq adds the key whatever the count.
#[test]
fn an_update_of_many_targets_adds_nothing_9455() -> Result<()> {
    for (n, out) in [(16, r#"{"p":1,"k":null}"#), (17, r#"{"p":1}"#)] {
        let (r, s) = (vec!["*x"; n].join(", "), vec!["{e: *x}"; n].join(", "));
        let doc = format!("x: &x {{p: 1}}\nr: [{r}]\ns: [{s}]\n");
        for (target, body) in [
            (".r[]", ".k | select(false)"),
            (".r", "map_values(.k | select(false))"),
            (".s[]", "map_values(.k | select(false))"),
        ] {
            let filter = format!("{target} |= ({body}) | .x");
            check(&doc, &[(filter.as_str(), out)])?;
        }
    }
    Ok(())
}
