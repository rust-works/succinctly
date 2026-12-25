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
    check(&[], YAML)
}

#[test]
fn metadata_writes_inside_update_bodies_json_9455() -> Result<()> {
    check(&["-o=json", "-I=0"], JSON)
}

/// Shapes where replacing, navigating, or deleting the target would move or drop a metadata write
/// before `meta_apply` runs, or evaluate a `select` against a pre-`tag` value, stay refused.
#[test]
fn moving_or_retyped_meta_update_bodies_stay_refused_9455() -> Result<()> {
    for filter in [
        ".m |= (.a | .p tag = \"!!str\")",
        ".m |= (.a | .p tag = \"!!str\" | .q = 8)",
        ".m |= (.e | .p tag = \"!!str\")",
        ".m |= (.a.p tag = \"!!str\" | .e)",
        ".m |= (.e.p tag = \"!!str\" | .e)",
        ".m |= (.a.p tag = \"!!str\" | del(.))",
        ".m |= (.a.p tag = \"!!str\" | (del(.)))",
        ".m |= (.a.p tag = \"!!str\" | . = 5)",
        ".m |= (.a.p tag = \"!!str\" | .e.q = .a.p)",
        ".m |= (.a.p tag = \"!!str\" | .a.p = 9)",
        ".m |= (.a.p tag = \"!!str\" | .a.p |= . + 1)",
        ".m |= (.a.p style = \"double\" | .e.q = (.a.p | style))",
        ".m |= (.a.p style = \"double\" | (., .e) = 5)",
        ".m |= (.a.p line_comment = \"hi\" | .e.q = (.a.p | line_comment))",
        ".x |= (.p tag = \"!!str\" | del(.))",
        ".refs[] |= (.p | . style = \"double\")",
        ".refs[] |= (select(.p == 1) | .p tag = \"!!str\" | .q = 8)",
        ".refs[] |= (select(.p | tag == \"!!int\") | .p tag = \"!!str\")",
        ".m |= (.a.p tag = \"!!str\" | select(.a.p == \"1\") | .e.p = 9)",
        ".m |= (select(.e.p == 3) | .a.p style = \"double\" | . = 5)",
        ".m |= (select(.e.p == 3) | .a.p style = \"double\" | (. = 5))",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(
            stderr.contains("only supported as a pipe stage"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
