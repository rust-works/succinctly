//! #9310: deleting a mapping's `<<` gives back the mapping's own value for a key it lists before
//! the `<<`, which the merge had overridden.
//!
//! The expected outputs were captured live from the pinned `yq` v4.53.3 binary, except in
//! `not_given_back_yet_9310`, which pins what still differs and says what yq prints.

use anyhow::Result;

use crate::run_yq_stdin;

const FLOW: &str = "a: &x {p: 1, q: 2}\nm: {p: 9, <<: *x, z: 3}\n";
const LIST: &str = "b: &b {env: {A: 1}, t: [1], i: i}\nl:\n  - {n: 0}\n  - {env: {B: 2}, t: [7, 8], <<: *b}\n  - {i: j, <<: *b, k: 0}\n";
const SOURCES: &str = "a: &x {p: 1, q: 2}\ny: &y {p: 3, r: 4}\nm: {p: 9, r: 8, <<: [*x, *y], z: 3}\ni: {p: 9, <<: {p: 2}, k: 0}\nd: {<<: *x, p: 8}\nc: &c {p: 7, <<: *x}\nk: *c\nn: &n {p: 9, <<: *x}\nw: {p: 7, <<: *n}\ne: {p: 1, <<: *x}\n";
const COMMENTS: &str = "a: &x\n  p: 1 # src\n  env: # list\n    A: 1\nm:\n  # head\n  p: \"9\" # own\n  \"env\": # two\n    B: 2\n  <<: *x\n  z: 3\n";

/// Each line of `rows` is a filter, ` => `, and its output with a space for each line break.
fn check(doc: &str, rows: &str) -> Result<()> {
    for row in rows.trim().lines() {
        let (filter, want) = row.trim().split_once(" => ").expect("a row");
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        let out = out.trim_end().replace('\n', " ");
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc}");
    }
    Ok(())
}

/// The routes to the deletion, and what may run around it.
#[test]
fn own_value_comes_back_9310() -> Result<()> {
    check(
        FLOW,
        r#"
        del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3}}
        .m |= del(.["<<"]) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3}}
        with(.m; del(.["<<"])) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3}}
        . |= (.m |= del(.["<<"])) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3}}
        .m | del(.["<<"]) => {"p":9,"z":3}
        del(.m | select(.z == 3) | .["<<"]) => {"a":{"p":1,"q":2},"m":{"p":9,"z":3}}
        del(.m["<<"], .a) => {"m":{"p":9,"z":3}}
        del(.m["<<"], .m.p) => {"a":{"q":2},"m":{"p":9,"z":3}}
        del(.a.p, .m["<<"]) => {"a":{"q":2},"m":{"p":9,"z":3}}
        del(.a) | del(.m["<<"]) => {"m":{"p":9,"z":3}}
        del(.m["<<"]) | .a.p = 7 => {"a":{"p":7,"q":2},"m":{"p":9,"z":3}}
        del(.m["<<"]) | .m.p = 1 => {"a":{"p":1,"q":2},"m":{"p":1,"z":3}}
        del(.m["<<"]) | .m.p += 1 => {"a":{"p":1,"q":2},"m":{"p":10,"z":3}}
        del(.m["<<"]) | .b = 1 => {"a":{"p":1,"q":2},"m":{"p":9,"z":3},"b":1}
        "#,
    )
}

/// A value that the filter wrote before the deletion stands, also one equal to the merged one.
#[test]
fn an_earlier_write_is_not_undone_9310() -> Result<()> {
    check(
        FLOW,
        r#"
        .m += {"p": 1} | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":1,"z":3}}
        .m *= {"p": 1} | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":1,"z":3}}
        .m |= . + {"p": 1} | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":1,"z":3}}
        .m = {"p": 1} | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":1}}
        .m = .a | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":1,"q":2}}
        .a.p = 7 | .m += {"p": 7} | del(.m["<<"]) => {"a":{"p":7,"q":2},"m":{"p":7,"z":3}}
        del(.a) | .m += {"p": 5} | del(.m["<<"]) => {"m":{"p":5,"z":3}}
        .a = 5 | .m.p = 6 | del(.m["<<"]) => {"a":5,"m":{"p":6,"z":3}}
        explode(.) | del(.m["<<"]) => {"a":{"p":1,"q":2},"m":{"p":1,"q":2,"z":3}}
        . * {"m": {"p": 1}} | del(.m["<<"]) | .m.p => 1
        {"m": .a} | del(.m["<<"]) => {"m":{"p":1,"q":2}}
        "#,
    )
}

/// Mappings and lists come back whole, also where the mapping moves in its list.
#[test]
fn own_collections_come_back_in_a_list_9310() -> Result<()> {
    check(
        LIST,
        r#"
        del(.l[]["<<"]) => {"b":{"env":{"A":1},"t":[1],"i":"i"},"l":[{"n":0},{"env":{"B":2},"t":[7,8]},{"i":"j","k":0}]}
        .l[] |= del(.["<<"]) => {"b":{"env":{"A":1},"t":[1],"i":"i"},"l":[{"n":0},{"env":{"B":2},"t":[7,8]},{"i":"j","k":0}]}
        del(.l[0]) | del(.l[0]["<<"]) => {"b":{"env":{"A":1},"t":[1],"i":"i"},"l":[{"env":{"B":2},"t":[7,8]},{"i":"i","env":{"A":1},"t":[1],"k":0}]}
        del(.l[1]["<<"]) | del(.l[0]) => {"b":{"env":{"A":1},"t":[1],"i":"i"},"l":[{"env":{"B":2},"t":[7,8]},{"i":"i","env":{"A":1},"t":[1],"k":0}]}
        del(.l[1].env.A) | del(.l[1]["<<"]) => {"b":{"env":{},"t":[1],"i":"i"},"l":[{"n":0},{"env":{"B":2},"t":[7,8]},{"i":"i","env":{},"t":[1],"k":0}]}
        del(.l[1]["<<"]) | .l[1].env.B = 4 => {"b":{"env":{"A":1},"t":[1],"i":"i"},"l":[{"n":0},{"env":{"B":4},"t":[7,8]},{"i":"i","env":{"A":1},"t":[1],"k":0}]}
        "#,
    )
}

/// Several sources, one written in place, a key after the `<<`, an alias, a merge of a merge, and
/// an own value equal to the merged one, which is no copy of the source.
#[test]
fn several_and_inline_sources_9310() -> Result<()> {
    check(
        SOURCES,
        r#"
        del(.m["<<"]) | .m => {"p":9,"r":8,"z":3}
        del(.y) | del(.m["<<"]) | .m => {"p":9,"r":8,"z":3}
        del(.i["<<"]) | .i => {"p":9,"k":0}
        .i += {"p": 2} | del(.i["<<"]) | .i.p => 2
        del(.d["<<"]) | .d => {"p":8}
        del(.k["<<"]) | .c, .k => {"p":7} {"p":7}
        del(.w["<<"]) | .w => {"p":7}
        del(.e["<<"], .a.p) | .e => {"p":1}
        del(.e["<<"]) | .a.p = 5 | .e => {"p":1}
        "#,
    )
}

/// yq prints `{"p":9,"z":3}` for the first two and `{"p":5}` for the last.
#[test]
fn not_given_back_yet_9310() -> Result<()> {
    check(
        FLOW,
        r#"
        .b = 1 | del(.m["<<"]) | .m => {"p":1,"z":3}
        delpaths([["m", "<<"]]) | .m => {"p":1,"z":3}
        "#,
    )?;
    let shared = "v: &v 5\na: &x {p: 1}\nm: {p: *v, <<: *x}\n";
    check(shared, r#"del(.m["<<"]) | .m => {"p":1}"#)
}

/// The member's own comments, quoting and block style come back with its value, and its key's.
#[test]
fn own_comments_and_style_come_back_9310() -> Result<()> {
    let want = "a: &x\n  p: 1 # src\n  env: # list\n    A: 1\nm:\n  # head\n  p: \"9\" # own\n  \"env\": # two\n    B: 2\n  z: 3\n";
    for filter in [r#"del(.m["<<"])"#, r#".m |= del(.["<<"])"#] {
        assert_eq!(run_yq_stdin(filter, COMMENTS, &[])?, (want.to_string(), 0));
    }
    Ok(())
}
