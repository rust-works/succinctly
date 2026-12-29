//! #4223: a `..` / `...` write inside `P |= (...)` or `with(P; ...)` stops at `P` itself where that is
//! an alias, instead of changing the anchor's node. Every expected value was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "\
anchors: {base: &b {p: 1, q: 2}, copy: *b}\n\
o: {a: *b, b: {c: *b, d: 5}}\n\
s: [*b, 9, [*b, 7]]\n\
n: &n 2\n\
al: *n\n\
";

/// One target, an alias.
const ONE: &[(&str, &str)] = &[
    (
        r#"with(.anchors.copy; (.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#".anchors.copy |= ((.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#".anchors.copy |= ((.. | select(tag == "!!int")) += 1)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.anchors.copy; (... | select(tag == "!!int")) = 9)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        "with(.anchors.copy; (..) |= 5)",
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":5},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        "with(.anchors.copy; .. = 5)",
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":5},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.anchors.copy; (.. | select(has("p"))) = 5)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.anchors.copy; (.. | select(has("p")) | .p) = 5)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        "with(.anchors.copy; (.. | .p) = 5)",
        r#"{"anchors":{"base":{"p":5,"q":2},"copy":{"p":5,"q":2}},"o":{"a":{"p":5,"q":2},"b":{"c":{"p":5,"q":2},"d":5}},"s":[{"p":5,"q":2},9,[{"p":5,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        "with(.anchors.copy; (.., .p) = 3)",
        r#"{"anchors":{"base":{"p":3,"q":2},"copy":3},"o":{"a":{"p":3,"q":2},"b":{"c":{"p":3,"q":2},"d":5}},"s":[{"p":3,"q":2},9,[{"p":3,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.anchors.copy; (.. | select(tag == "!!int"), .p) = 3)"#,
        r#"{"anchors":{"base":{"p":3,"q":2},"copy":{"p":3,"q":2}},"o":{"a":{"p":3,"q":2},"b":{"c":{"p":3,"q":2},"d":5}},"s":[{"p":3,"q":2},9,[{"p":3,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.anchors.copy; .p = 9 | (.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":9,"q":2},"copy":{"p":9,"q":2}},"o":{"a":{"p":9,"q":2},"b":{"c":{"p":9,"q":2},"d":5}},"s":[{"p":9,"q":2},9,[{"p":9,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.anchors.copy; (.. | select(tag == "!!int")) |= . + 1 | .p = 9)"#,
        r#"{"anchors":{"base":{"p":9,"q":2},"copy":{"p":9,"q":2}},"o":{"a":{"p":9,"q":2},"b":{"c":{"p":9,"q":2},"d":5}},"s":[{"p":9,"q":2},9,[{"p":9,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.anchors.copy; .. = {"p": 3} | .p = 9)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":9}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.anchors.copy; (select(.p == 1) | .. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        "with(.anchors.copy; del(..))",
        r#"{"anchors":{"base":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        "with(.al; (..) |= 5)",
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":5}"#,
    ),
    (
        "with(.al; (.. | select(. == 2)) |= 5)",
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
];

/// Several targets, or a target reached through another update or a navigation.
const MANY: &[(&str, &str)] = &[
    (
        r#".o[] |= ((.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":6}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.o[]; (.. | select(tag == "!!int")) = 7)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":7}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        "with(.o[]; (..) = 7)",
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":7,"b":7},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.s[]; (.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},10,[{"p":1,"q":2},8]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.anchors[]; (.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":2,"q":3},"copy":{"p":2,"q":3}},"o":{"a":{"p":2,"q":3},"b":{"c":{"p":2,"q":3},"d":5}},"s":[{"p":2,"q":3},9,[{"p":2,"q":3},7]],"n":2,"al":2}"#,
    ),
    (
        r#".anchors[] |= ((.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":2,"q":3},"copy":{"p":2,"q":3}},"o":{"a":{"p":2,"q":3},"b":{"c":{"p":2,"q":3},"d":5}},"s":[{"p":2,"q":3},9,[{"p":2,"q":3},7]],"n":2,"al":2}"#,
    ),
    (
        r#".o |= (.a |= ((.. | select(tag == "!!int")) |= . + 1))"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.o; .[] |= ((.. | select(tag == "!!int")) |= . + 1))"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":6}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.s[]; (.. | select(tag == "!!int")) |= . + 1 | (.. | select(tag == "!!int")) |= . * 2)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},20,[{"p":1,"q":2},16]],"n":2,"al":2}"#,
    ),
    (
        r#"with(.anchors[]; (.. | select(has("p")) | .p) = 5)"#,
        r#"{"anchors":{"base":{"p":5,"q":2},"copy":{"p":5,"q":2}},"o":{"a":{"p":5,"q":2},"b":{"c":{"p":5,"q":2},"d":5}},"s":[{"p":5,"q":2},9,[{"p":5,"q":2},7]],"n":2,"al":2}"#,
    ),
    (
        r#"(.s | ..) |= ((.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},11,[{"p":1,"q":2},10]],"n":2,"al":2}"#,
    ),
    (
        r#".o | with(.a; (.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}}"#,
    ),
    (
        r#".o | .[] |= ((.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":6}}"#,
    ),
];

/// With a `<<` in the document, which keeps these writes on the evaluated document.
const MERGED: &[(&str, &str)] = &[
    (
        r#"with(.anchors.copy; (.. | select(tag == "!!int")) = 9)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2,"m":{"p":1,"q":2,"r":3}}"#,
    ),
    (
        r#".anchors.copy |= ((.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2,"m":{"p":1,"q":2,"r":3}}"#,
    ),
    (
        r#"with(.o[]; (.. | select(tag == "!!int")) = 7)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":7}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2,"m":{"p":1,"q":2,"r":3}}"#,
    ),
    (
        r#"with(.s[]; (.. | select(tag == "!!int")) |= . + 1)"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},10,[{"p":1,"q":2},8]],"n":2,"al":2,"m":{"p":1,"q":2,"r":3}}"#,
    ),
    (
        r#"with(.anchors.copy; del(.. | select(tag == "!!map")))"#,
        r#"{"anchors":{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}},"o":{"a":{"p":1,"q":2},"b":{"c":{"p":1,"q":2},"d":5}},"s":[{"p":1,"q":2},9,[{"p":1,"q":2},7]],"n":2,"al":2,"m":{"p":1,"q":2,"r":3}}"#,
    ),
];

const LINKED: &str = "\
base: &b {p: 1, q: 2}\n\
r: &r {log: none}\n\
l: [{name: x, r: *r}, {name: y, r: *r}, *b, 3]\n\
";

/// A body with a `del` over several targets, which runs over each target's value.
const WITH_DEL: &[(&str, &str)] = &[
    (
        r#"with(.l[]; .r.log = .name | del(.. | select(. == "zz")))"#,
        r#"{"base":{"p":1,"q":2,"r":{"log":null}},"r":{"log":"y"},"l":[{"name":"x","r":{"log":"y"}},{"name":"y","r":{"log":"y"}},{"p":1,"q":2,"r":{"log":null}},3]}"#,
    ),
    (
        r#".l[0, 1] |= (.r.log = .name | del(.. | select(. == "zz")))"#,
        r#"{"base":{"p":1,"q":2},"r":{"log":"x"},"l":[{"name":"x","r":{"log":"x"}},{"name":"y","r":{"log":"x"}},{"p":1,"q":2},3]}"#,
    ),
    (
        r#"(.l | ..) |= del(.. | select(kind == "alias"))"#,
        r#"{"base":{"p":1,"q":2},"r":{"log":"none"},"l":[{"name":"x"},{"name":"y"},3]}"#,
    ),
];

fn check(doc: &str, flags: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((stdout.trim_end(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn descent_in_the_body_of_an_update_of_an_alias_stops_there_4223() -> Result<()> {
    check(DOC, &["-o=json", "-I=0"], ONE)?;
    let merging = format!("{DOC}m: {{<<: *b, r: 3}}\n");
    check(&merging, &["-o=json", "-I=0"], MERGED)
}

#[test]
fn descent_in_the_body_of_an_update_of_several_nodes_stops_at_the_aliases_4223() -> Result<()> {
    check(DOC, &["-o=json", "-I=0"], MANY)?;
    // The aliases and the anchor stay in the YAML.
    let rows = &[
        (
            r#".o[] |= ((.. | select(tag == "!!int")) |= . + 1)"#,
            "anchors: {base: &b {p: 1, q: 2}, copy: *b}\no: {a: *b, b: {c: *b, d: 6}}\ns: [*b, 9, [*b, 7]]\nn: &n 2\nal: *n",
        ),
        (
            "with(.anchors.copy; .. = 5)",
            "anchors: {base: &b {p: 1, q: 2}, copy: 5}\no: {a: *b, b: {c: *b, d: 5}}\ns: [*b, 9, [*b, 7]]\nn: &n 2\nal: *n",
        ),
    ];
    check(DOC, &[], rows)
}

#[test]
fn deletes_in_the_body_of_an_update_of_several_nodes_keep_their_order_4223() -> Result<()> {
    check(LINKED, &["-o=json", "-I=0"], WITH_DEL)
}
