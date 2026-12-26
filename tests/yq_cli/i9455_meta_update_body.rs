//! #9455: metadata writes inside `|=` update bodies over aliases and shared nodes.
//!
//! Every expected output was captured from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: &x {p: 1, q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n";

#[rustfmt::skip]
const YAML: &[(&str, &str)] = &[
    (".m |= (.a.p tag = \"!!str\")", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (.a.p tag = \"!!str\" | .e.p = 9)", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 9}}\n"),
    (".refs[] |= (.p tag = \"!!str\" | .q = 8)", "x: &x {p: \"1\", q: 8}\nrefs: [*x, {p: \"5\", q: 8}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".refs[] |= (select(.p == 1) | .p style = \"double\")", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".refs[] |= (select(.p == 1) | .p line_comment = \"hi\")", "x: &x {p: 1, # hi\n  q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".refs[] |= (select(.p == 1) | .p tag = \"!!str\")", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".refs[] |= (select(.p == 1) | .p style = \"double\" | .q = 8)", "x: &x {p: \"1\", q: 8}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".refs[] |= (select(.p == 1) | .p line_comment = \"hi\" | .q = 8)", "x: &x {p: 1, # hi\n  q: 8}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".refs[] |= (select(.p == 1) | .p line_comment = .q)", "x: &x {p: 1, # 2\n  q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (select(.e.p == 3) | .a.p style = \"double\")", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (select(.e.p == 99) | .a.p style = \"double\")", "x: &x {p: 1, q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (select(.e.p == 3) | .a.p tag = \"!!str\")", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (select(.e.p == 3) | .a.p style = \"double\" | .e.p = 9)", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 9}}\n"),
    (".m |= (select(.e.p == 99) | .a.p style = \"double\" | .e.p = 9)", "x: &x {p: 1, q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (.a.p tag = \"!!str\" | select(.e.p == 99))", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (.a.p style = \"double\" | select(.e.p == 99))", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (.a.p style = \"double\" | select(.e.p == 99) | .e.p = 9)", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (.a.p style = \"double\" | select(.e.p == 3) | .e.p = 9)", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 9}}\n"),
    (".m |= (.a.p line_comment = \"hi\" | select(.e.p == 99))", "x: &x {p: 1, # hi\n  q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (.a | .p tag = \"!!str\" | .q = 8)", "x: &x {p: \"1\", q: 8}\nrefs: [*x, {p: 5}, *x]\nm: *x\n"),
    (".m |= (. | .a | .q = 8 | .p style = \"double\")", "x: &x {p: \"1\", q: 8}\nrefs: [*x, {p: 5}, *x]\nm: *x\n"),
    (".m |= (.a | . style = \"flow\" | . tag = \"!!str\")", "x: &x {p: 1, q: 2}\nrefs: [*x, {p: 5}, *x]\nm: *x\n"),
    (".m |= (.a | explode(.))", "x: &x {p: 1, q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {p: 1, q: 2}\n"),
    (".m |= ((.a.p, .e.p) style = \"double\" | .e)", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {p: \"3\"}\n"),
    (".m |= (.a | .p style = \"double\" | .p style = select(false))", "x: &x {p: 1, q: 2}\nrefs: [*x, {p: 5}, *x]\nm: *x\n"),
    (".m |= (select(true, true) | .a.p tag = \"!!str\" | .a.q += 1)", "x: &x {p: \"1\", q: 3}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (select(.e.p == 99) | .e.p as $v | .a.p line_comment = $v)", "x: &x {p: 1, q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (.a.p tag = \"!!str\" | .e.p + 1 | select(false))", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= ((1, 2) as $v | .a.p tag = \"!!str\" | select($v == 1) | .e)", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {p: 3}\n"),
    (".m |= (.missing as $v | .a.p tag = \"!!str\")", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".m |= (.e.p as $v | .a.p tag = \"!!str\" | .a.q + $v)", "x: &x {p: \"1\", q: 2}\nrefs: [*x, {p: 5}, *x]\nm: 5\n"),
    (".x.q = 9 | .m |= (.a | .p tag = \"!!str\")", "x: &x {p: \"1\", q: 9}\nrefs: [*x, {p: 5}, *x]\nm: *x\n"),
    (".m |= (.a.p tag = \"!!str\" | del(.a.p))", "x: &x {q: 2}\nrefs: [*x, {p: 5}, *x]\nm: {a: *x, e: {p: 3}}\n"),
    (".refs |= map(.p tag = \"!!str\" | del(.p))", "x: &x {q: 2}\nrefs: [*x, {}, *x]\nm: {a: *x, e: {p: 3}}\n"),
];

#[rustfmt::skip]
const JSON: &[(&str, &str)] = &[
    (".m |= (.a.p tag = \"!!str\")", "{\"x\":{\"p\":\"1\",\"q\":2},\"refs\":[{\"p\":\"1\",\"q\":2},{\"p\":5},{\"p\":\"1\",\"q\":2}],\"m\":{\"a\":{\"p\":\"1\",\"q\":2},\"e\":{\"p\":3}}}\n"),
    (".m |= (.a.p tag = \"!!str\" | .e.p = 9)", "{\"x\":{\"p\":\"1\",\"q\":2},\"refs\":[{\"p\":\"1\",\"q\":2},{\"p\":5},{\"p\":\"1\",\"q\":2}],\"m\":{\"a\":{\"p\":\"1\",\"q\":2},\"e\":{\"p\":9}}}\n"),
    (".refs[] |= (.p tag = \"!!str\" | .q = 8)", "{\"x\":{\"p\":\"1\",\"q\":8},\"refs\":[{\"p\":\"1\",\"q\":8},{\"p\":\"5\",\"q\":8},{\"p\":\"1\",\"q\":8}],\"m\":{\"a\":{\"p\":\"1\",\"q\":8},\"e\":{\"p\":3}}}\n"),
    (".refs[] |= (select(.p == 1) | .p style = \"double\")", "{\"x\":{\"p\":1,\"q\":2},\"refs\":[{\"p\":1,\"q\":2},{\"p\":5},{\"p\":1,\"q\":2}],\"m\":{\"a\":{\"p\":1,\"q\":2},\"e\":{\"p\":3}}}\n"),
    (".refs[] |= (select(.p == 1) | .p tag = \"!!str\")", "{\"x\":{\"p\":\"1\",\"q\":2},\"refs\":[{\"p\":\"1\",\"q\":2},{\"p\":5},{\"p\":\"1\",\"q\":2}],\"m\":{\"a\":{\"p\":\"1\",\"q\":2},\"e\":{\"p\":3}}}\n"),
    (".refs[] |= (select(.p == 1) | .p style = \"double\" | .q = 8)", "{\"x\":{\"p\":1,\"q\":8},\"refs\":[{\"p\":1,\"q\":8},{\"p\":5},{\"p\":1,\"q\":8}],\"m\":{\"a\":{\"p\":1,\"q\":8},\"e\":{\"p\":3}}}\n"),
    (".m |= (select(.e.p == 3) | .a.p tag = \"!!str\")", "{\"x\":{\"p\":\"1\",\"q\":2},\"refs\":[{\"p\":\"1\",\"q\":2},{\"p\":5},{\"p\":\"1\",\"q\":2}],\"m\":{\"a\":{\"p\":\"1\",\"q\":2},\"e\":{\"p\":3}}}\n"),
    (".m |= (select(.e.p == 3) | .a.p style = \"double\" | .e.p = 9)", "{\"x\":{\"p\":1,\"q\":2},\"refs\":[{\"p\":1,\"q\":2},{\"p\":5},{\"p\":1,\"q\":2}],\"m\":{\"a\":{\"p\":1,\"q\":2},\"e\":{\"p\":9}}}\n"),
    (".m |= (select(.e.p == 99) | .a.p style = \"double\" | .e.p = 9)", "{\"x\":{\"p\":1,\"q\":2},\"refs\":[{\"p\":1,\"q\":2},{\"p\":5},{\"p\":1,\"q\":2}],\"m\":{\"a\":{\"p\":1,\"q\":2},\"e\":{\"p\":3}}}\n"),
    (".m |= (.a.p tag = \"!!str\" | select(.e.p == 99))", "{\"x\":{\"p\":\"1\",\"q\":2},\"refs\":[{\"p\":\"1\",\"q\":2},{\"p\":5},{\"p\":\"1\",\"q\":2}],\"m\":{\"a\":{\"p\":\"1\",\"q\":2},\"e\":{\"p\":3}}}\n"),
    (".m |= (.a.p style = \"double\" | select(.e.p == 3) | .e.p = 9)", "{\"x\":{\"p\":1,\"q\":2},\"refs\":[{\"p\":1,\"q\":2},{\"p\":5},{\"p\":1,\"q\":2}],\"m\":{\"a\":{\"p\":1,\"q\":2},\"e\":{\"p\":9}}}\n"),
    (".m |= (.a.p style = \"double\" | .e.p tag = \"!!str\" | (.a.p | style))", "{\"x\":{\"p\":1,\"q\":2},\"refs\":[{\"p\":1,\"q\":2},{\"p\":5},{\"p\":1,\"q\":2}],\"m\":\"double\"}\n"),
    (".m |= (.a.p style = \"double\" | .a.p style |= \"single\" | (.a.p | style))", "{\"x\":{\"p\":1,\"q\":2},\"refs\":[{\"p\":1,\"q\":2},{\"p\":5},{\"p\":1,\"q\":2}],\"m\":\"single\"}\n"),
    (".m |= (.e.p style = \"double\" | .e | to_yaml)", "{\"x\":{\"p\":1,\"q\":2},\"refs\":[{\"p\":1,\"q\":2},{\"p\":5},{\"p\":1,\"q\":2}],\"m\":\"{p: \\\"3\\\"}\\n\"}\n"),
    (".m |= (.e.p style = \"double\" | .e | tostring)", "{\"x\":{\"p\":1,\"q\":2},\"refs\":[{\"p\":1,\"q\":2},{\"p\":5},{\"p\":1,\"q\":2}],\"m\":\"{p: \\\"3\\\"}\"}\n"),
    (".m |= (.a | .p style = \"double\") | .x.p | style", "\"double\"\n"),
    (".missing |= (.p style = \"double\") | .x | key", "\"x\"\n"),
];

#[rustfmt::skip]
const EXTRA: &[(&str, &str, &str)] = &[
    ("x: &x {p: 1, q: 2}\nsvcs:\n  - {name: s1, env: *x}\n  - {name: s2, env: *x}\n", ".svcs[] |= (.name as $n | .env.p line_comment = $n)", "x: &x {p: 1, # s1\n  q: 2}\nsvcs:\n  - {name: s1, env: *x}\n  - {name: s2, env: *x}\n"),
    ("x: &x {p: 1, q: 2}\nm: {a: {<<: *x, r: 9}, e: {p: 3}}\nother: *x\n", ".m |= (.a | .p tag = \"!!str\")", "x: &x {p: \"1\", q: 2}\nm: {!!merge <<: *x, r: 9}\nother: *x\n"),
    ("x: &x {p: 1, q: 2}\n# head m\nm: {a: *x, e: {p: 3}} # line m\n# foot m\n", ".m |= (.a.p tag = \"!!str\" | .e)", "x: &x {p: \"1\", q: 2}\n# head m\nm: {p: 3} # line m\n# foot m\n"),
    ("x: &x {p: 1, q: 2}\n# head m\nm:\n  a: *x\n  e:\n    p: 3\n", ".m |= (.a.p tag = \"!!str\" | .e.p foot_comment = \"fe\" | .e.p)", "x: &x {p: \"1\", q: 2}\n# head m\nm: 3\n# fe\n"),
];

fn check(flags: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}

#[test]
fn metadata_writes_inside_update_bodies_reach_the_anchor_9455() -> Result<()> {
    check(&[], YAML)?;
    for &(doc, filter, expected) in EXTRA {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}\n{stderr}");
    }
    #[rustfmt::skip]
    let errs = [
        (".m |= (.a | .p style = \"bogus\")", "unknown style bogus"),
        (".m |= (error(\"boom\") as $v | .a.p tag = \"!!str\")", "boom"),
        (".m |= (.a.p tag = \"!!str\" | error(\"boom\"))", "boom"),
    ];
    for (filter, err) in errs {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(stderr.contains(err), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn metadata_writes_inside_update_bodies_json_9455() -> Result<()> {
    check(&["-o=json", "-I=0"], JSON)
}

/// Shapes with self-delete, post-style or context-reading writes, unsupported `as` bindings,
/// stream context, or conflicting target comments/anchors stay refused.
#[test]
fn moving_or_retyped_meta_update_bodies_stay_refused_9455() -> Result<()> {
    #[rustfmt::skip]
    let refused = [
        (DOC, ".m |= (.a.p tag = \"!!str\" | del(.))"),
        (DOC, ".missing |= (.a | .p tag = \"!!str\")"),
        (DOC, "(. | .) |= (.m.a.p tag = \"!!str\")"),
        (DOC, ".m |= (.missing | .p tag = \"!!str\")"),
        (DOC, ".m |= (.a | .p style = \"double\" | .q = 8)"),
        (DOC, ".m |= (.a.p line_comment = \"hi\" | .e.q = (.a.p | line_comment))"),
        (DOC, ".refs[] |= (select(.p == 5) | .p style = \"double\" | .p)"),
        (DOC, ".m |= (.a | map(.p tag = \"!!str\") | .e)"),
        (DOC, ".m |= (select(false) as $v | .a.p tag = \"!!str\")"),
        (DOC, ".m |= (.missing as $v | .a.p line_comment = $v)"),
        (DOC, ".m |= (.a as $v | .a.p = 9 | .a.q tag = \"!!str\" | .e.q = $v.p)"),
        (DOC, ".m |= (.e.p as $v | .a.p tag = \"!!str\" | \"\\($v)\")"),
        (DOC, ".m |= ((.a.p = 9) as $v | .a.p tag = \"!!str\")"),
        (DOC, ".m |= (((1, 2) as $v | .a.p tag = \"!!str\" | .a.q += $v) | .e.p += 1)"),
        (DOC, ".m |= ((1, 2) as $v | .a.p tag = \"!!str\" | (.e.p + $v | select(. == 4)))"),
        (DOC, ".m |= (.e | . style = \"\")"),
        (DOC, "(.m, .x) |= (.p tag = \"!!str\")"),
        ("x: &x {p: 1, q: 2}\nm: &m {a: *x, e: {p: 3}}\nn: *m\n", ".m |= (.a.p tag = \"!!str\" | .e)"),
        ("x: &x {p: 1, q: 2}\nm: {a: *x, e: {p: \"hi\"}}\n", ".m |= ((.e | .p) as $v | .a.p = $v | .a.q tag = \"!!str\")"),
        ("x: &x {p: 1, q: 2}\n# head m\nm:\n  a: *x\n  # head e\n  e:\n    p: 3\n", ".m |= (.a.p tag = \"!!str\" | .e)"),
        ("x: &x {p: 1, q: 2}\nm: {a: *x}\n---\nx: &x {p: 1, q: 2}\nm: {a: *x}\n", ".m |= (.a | .p tag = \"!!str\" | .q = document_index)"),
    ];
    for (doc, filter) in refused {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(
            stderr.contains("only supported as a pipe stage"),
            "{filter}: {stderr}"
        );
    }
    for filter in [
        "debug | .m |= (.a | .p tag = \"!!str\")",
        ".m |= (select(debug | true) | .a | .p tag = \"!!str\")",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["--jq-extensions"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(
            stderr.contains("only supported as a pipe stage"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
