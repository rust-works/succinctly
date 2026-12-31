//! #9310: deleting a mapping's `<<` gives back the mapping's own value for a key it lists before
//! the `<<`, which the merge had overridden.
//!
//! Every expected output below was captured live from the pinned `yq` v4.53.3 binary.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

const FLOW: &str = "a: &x {p: 1, q: 2}\nm: {p: 9, <<: *x, z: 3}\n";
const LIST: &str = "b: &b {env: {A: 1}, t: [1], i: i}\nl:\n  - {n: 0}\n  - {env: {B: 2}, t: [7, 8], <<: *b}\n  - {i: j, <<: *b, k: 0}\n";
const SOURCES: &str = "a: &x {p: 1, q: 2}\ny: &y {p: 3, r: 4}\nm: {p: 9, r: 8, <<: [*x, *y], z: 3}\ni: {p: 9, <<: {p: 2}, k: 0}\nd: {<<: *x, p: 8}\nc: &c {p: 7, <<: *x}\nk: *c\n";
const EQUAL: &str = "a: &x {p: 1, q: 2}\nm: {p: 1, <<: *x, z: 3}\n";
const COMMENTS: &str = "a: &x\n  p: 1 # src\n  env: {A: 1}\nm:\n  # head\n  p: \"9\" # own\n  env:\n    B: 2 # two\n  <<: *x\n  z: 3\n";

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} over {doc}");
    }
    Ok(())
}

/// The routes to the deletion, and writes and deletions around it.
#[test]
fn own_value_comes_back_9310() -> Result<()> {
    check(
        FLOW,
        JSON,
        &[
            (
                r#"del(.m["<<"])"#,
                "{\"a\":{\"p\":1,\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
            ),
            (r#"del(.m["<<"]) | .m.p"#, "9\n"),
            (
                r#"delpaths([["m", "<<"]])"#,
                "{\"a\":{\"p\":1,\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
            ),
            (
                r#".m |= del(.["<<"])"#,
                "{\"a\":{\"p\":1,\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
            ),
            (
                r#"with(.m; del(.["<<"]))"#,
                "{\"a\":{\"p\":1,\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
            ),
            (
                r#". |= (.m |= del(.["<<"]))"#,
                "{\"a\":{\"p\":1,\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
            ),
            (r#".m | del(.["<<"])"#, "{\"p\":9,\"z\":3}\n"),
            (r#".b = (.m | del(.["<<"])) | .b"#, "{\"p\":9,\"z\":3}\n"),
            (r#"del(.m["<<"], .a)"#, "{\"m\":{\"p\":9,\"z\":3}}\n"),
            (
                r#"del(.m["<<"], .m.p)"#,
                "{\"a\":{\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
            ),
            (
                r#"del(.a.p, .m["<<"])"#,
                "{\"a\":{\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
            ),
            (r#"del(.a) | del(.m["<<"])"#, "{\"m\":{\"p\":9,\"z\":3}}\n"),
            (
                r#".m.p = 5 | del(.m["<<"])"#,
                "{\"a\":{\"p\":5,\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
            ),
            (
                r#".a.p = 5 | del(.m["<<"])"#,
                "{\"a\":{\"p\":5,\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
            ),
            (
                r#".m[] |= . + 1 | del(.m["<<"])"#,
                "{\"a\":{\"p\":2,\"q\":3},\"m\":{\"p\":9,\"z\":4}}\n",
            ),
            (
                r#"del(.m["<<"]) | .a.p = 7"#,
                "{\"a\":{\"p\":7,\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
            ),
            (
                r#"del(.m["<<"]) | .m.p = 1"#,
                "{\"a\":{\"p\":1,\"q\":2},\"m\":{\"p\":1,\"z\":3}}\n",
            ),
            (
                r#"del(.m["<<"]) | .m.p += 1"#,
                "{\"a\":{\"p\":1,\"q\":2},\"m\":{\"p\":10,\"z\":3}}\n",
            ),
            (
                r#"explode(.) | del(.m["<<"])"#,
                "{\"a\":{\"p\":1,\"q\":2},\"m\":{\"p\":1,\"q\":2,\"z\":3}}\n",
            ),
            (
                r#".m = {"p": 1} | del(.m["<<"])"#,
                "{\"a\":{\"p\":1,\"q\":2},\"m\":{\"p\":1}}\n",
            ),
        ],
    )
}

/// Mappings and lists come back whole, also where the mapping moves in its list.
#[test]
fn own_collections_come_back_in_a_list_9310() -> Result<()> {
    check(LIST, JSON, &[
        (r#"del(.l[]["<<"])"#, "{\"b\":{\"env\":{\"A\":1},\"t\":[1],\"i\":\"i\"},\"l\":[{\"n\":0},{\"env\":{\"B\":2},\"t\":[7,8]},{\"i\":\"j\",\"k\":0}]}\n"),
        (r#".l[] |= del(.["<<"])"#, "{\"b\":{\"env\":{\"A\":1},\"t\":[1],\"i\":\"i\"},\"l\":[{\"n\":0},{\"env\":{\"B\":2},\"t\":[7,8]},{\"i\":\"j\",\"k\":0}]}\n"),
        (r#"del(.l[0], .l[1]["<<"])"#, "{\"b\":{\"env\":{\"A\":1},\"t\":[1],\"i\":\"i\"},\"l\":[{\"env\":{\"B\":2},\"t\":[7,8]},{\"i\":\"i\",\"env\":{\"A\":1},\"t\":[1],\"k\":0}]}\n"),
        (r#"del(.l[0]) | del(.l[0]["<<"])"#, "{\"b\":{\"env\":{\"A\":1},\"t\":[1],\"i\":\"i\"},\"l\":[{\"env\":{\"B\":2},\"t\":[7,8]},{\"i\":\"i\",\"env\":{\"A\":1},\"t\":[1],\"k\":0}]}\n"),
        (r#"del(.l[1]["<<"]) | del(.l[0])"#, "{\"b\":{\"env\":{\"A\":1},\"t\":[1],\"i\":\"i\"},\"l\":[{\"env\":{\"B\":2},\"t\":[7,8]},{\"i\":\"i\",\"env\":{\"A\":1},\"t\":[1],\"k\":0}]}\n"),
        (r#".l[1].env.C = 3 | del(.l[1]["<<"])"#, "{\"b\":{\"env\":{\"A\":1,\"C\":3},\"t\":[1],\"i\":\"i\"},\"l\":[{\"n\":0},{\"env\":{\"B\":2},\"t\":[7,8]},{\"i\":\"i\",\"env\":{\"A\":1,\"C\":3},\"t\":[1],\"k\":0}]}\n"),
        (r#"del(.l[1]["<<"]) | .l[1].env.B = 4"#, "{\"b\":{\"env\":{\"A\":1},\"t\":[1],\"i\":\"i\"},\"l\":[{\"n\":0},{\"env\":{\"B\":4},\"t\":[7,8]},{\"i\":\"i\",\"env\":{\"A\":1},\"t\":[1],\"k\":0}]}\n"),
    ])
}

/// Several sources, one written in place, a key listed after the `<<`, and an alias.
#[test]
fn several_and_inline_sources_9310() -> Result<()> {
    check(
        SOURCES,
        JSON,
        &[
            (r#"del(.m["<<"]) | .m"#, "{\"p\":9,\"r\":8,\"z\":3}\n"),
            (
                r#"del(.y) | del(.m["<<"]) | .m"#,
                "{\"p\":9,\"r\":8,\"z\":3}\n",
            ),
            (r#"del(.i["<<"]) | .i"#, "{\"p\":9,\"k\":0}\n"),
            (r#"del(.d["<<"]) | .d"#, "{\"p\":8}\n"),
            (r#"del(.c["<<"]) | [.c, .k]"#, "[{\"p\":7},{\"p\":7}]\n"),
            (r#"del(.k["<<"]) | [.c, .k]"#, "[{\"p\":7},{\"p\":7}]\n"),
        ],
    )
}

/// An own value equal to the merged one is no copy of the source.
#[test]
fn an_equal_own_value_stays_9310() -> Result<()> {
    check(
        EQUAL,
        JSON,
        &[
            (
                r#"del(.m["<<"], .a.p)"#,
                "{\"a\":{\"q\":2},\"m\":{\"p\":1,\"z\":3}}\n",
            ),
            (
                r#"del(.m["<<"]) | .a.p = 5"#,
                "{\"a\":{\"p\":5,\"q\":2},\"m\":{\"p\":1,\"z\":3}}\n",
            ),
        ],
    )
}

/// With the spec flag the own value was never overridden.
#[test]
fn spec_mode_is_unchanged_9310() -> Result<()> {
    check(
        FLOW,
        &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"],
        &[(
            r#"del(.m["<<"])"#,
            "{\"a\":{\"p\":1,\"q\":2},\"m\":{\"p\":9,\"z\":3}}\n",
        )],
    )
}

/// YAML output.
#[test]
fn yaml_output_9310() -> Result<()> {
    check(
        FLOW,
        &[],
        &[(r#"del(.m["<<"])"#, "a: &x {p: 1, q: 2}\nm: {p: 9, z: 3}\n")],
    )
}

/// The member's own comments, quoting and block style come back with its value.
#[test]
fn own_comments_and_style_come_back_9310() -> Result<()> {
    check(COMMENTS, &[], &[
        (r#"del(.m["<<"])"#, "a: &x\n  p: 1 # src\n  env: {A: 1}\nm:\n  # head\n  p: \"9\" # own\n  env:\n    B: 2 # two\n  z: 3\n"),
        (r#"del(.m["<<"], .a)"#, "m:\n  # head\n  p: \"9\" # own\n  env:\n    B: 2 # two\n  z: 3\n"),
        (r#"del(.a) | del(.m["<<"])"#, "m:\n  # head\n  p: \"9\" # own\n  env:\n    B: 2 # two\n  z: 3\n"),
        (r#".m |= del(.["<<"])"#, "a: &x\n  p: 1 # src\n  env: {A: 1}\nm:\n  # head\n  p: \"9\" # own\n  env:\n    B: 2 # two\n  z: 3\n"),
    ])
}

/// A value that is an alias, or holds an anchor, is not given back yet: yq prints `{"p":5}` here.
#[test]
fn a_shared_own_value_is_left_merged_9310() -> Result<()> {
    let doc = "v: &v 5\na: &x {p: 1}\nm: {p: *v, <<: *x}\n";
    check(doc, JSON, &[(r#"del(.m["<<"]) | .m"#, "{\"p\":1}\n")])
}
