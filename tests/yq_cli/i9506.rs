//! #9506: a multi-target yq `|=` over targets that alias one node runs its body from the last
//! target to the first (after creating any absent targets in source order), so the first target's
//! write lands last, while `with(...)` keeps first-to-last order. Every expected output was
//! captured from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "t: &t {k: 1}\nu: *t\nv:\n  w: *t\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    check_with(doc, &["-o=json", "-I=0"], rows)
}

fn check_with(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// Issue #9506 repros and position/metadata reads over aliased targets.
#[test]
#[rustfmt::skip]
fn multi_target_alias_position_writes_keep_first_target_9506() -> Result<()> {
    check(DOC, &[
        ("(.u, .v.w) |= (.m = path) | .t.m", "[\"u\"]\n"),
        ("(.u, .v.w) |= (.m = key) | .t.m", "\"u\"\n"),
        ("(.v.w, .u) |= (.m = path) | .t.m", "[\"v\",\"w\"]\n"),
        ("(.u, .t) |= (.z = 1 | .m = path) | .t.m", "[\"u\"]\n"),
        ("(.t, .u) |= (.m = path) | .t.m", "[\"t\"]\n"),
        ("(.u, .v.w) |= (.m = (parent | path)) | .t.m", "[]\n"),
        ("(.v.w, .u) |= (.m = (parent | path)) | .t.m", "[\"v\"]\n"),
        ("(.u, .v.w) |= (.m = (parent | keys)) | .t.m", "[\"t\",\"u\",\"v\"]\n"),
        ("(.v.w, .u) |= (.m = (parent | keys)) | .t.m", "[\"w\"]\n"),
        ("(.u, .v.w) |= (.m = [path, (.k | path)]) | .t.m", "[[\"u\"],[\"t\",\"k\"]]\n"),
        ("(.u, .v.w) |= (.m = line | .c = column) | .t", "{\"k\":1,\"m\":2,\"c\":4}\n"),
        ("(.v.w, .u) |= (.m = line | .c = column) | .t", "{\"k\":1,\"m\":4,\"c\":6}\n"),
        ("(.u, .v.w) |= (.m = (.k | path)) | .t.m", "[\"t\",\"k\"]\n"),
        ("(.u, .v.w) |= (select(key == \"u\") | .m = path) | .t", "{\"k\":1,\"m\":[\"u\"]}\n"),
        ("(.u, .v.w) |= (select(key == \"w\") | .m = path) | .t", "{\"k\":1,\"m\":[\"v\",\"w\"]}\n"),
    ])
}

/// Accumulating and order-sensitive writes confirm last-to-first execution on `|=`.
#[test]
#[rustfmt::skip]
fn multi_target_alias_updates_execute_last_to_first_9506() -> Result<()> {
    check(DOC, &[
        ("(.u, .v.w) |= (.m += [path]) | .t", "{\"k\":1,\"m\":[[\"v\",\"w\"],[\"u\"]]}\n"),
        ("(.u, .v.w) |= (.m += [key]) | .t", "{\"k\":1,\"m\":[\"w\",\"u\"]}\n"),
        ("(.v.w, .u) |= (.m += [key]) | .t", "{\"k\":1,\"m\":[\"u\",\"w\"]}\n"),
        ("(.u, .v.w) |= (.a = key | .b = path) | .t", "{\"k\":1,\"a\":\"u\",\"b\":[\"u\"]}\n"),
        ("(.u, .v.w) |= (.m = .k | .k = key) | .t", "{\"k\":\"u\",\"m\":\"w\"}\n"),
        ("(.v.w, .u) |= (.m = .k | .k = key) | .t", "{\"k\":\"w\",\"m\":\"u\"}\n"),
        ("(.u, .v.w) |= (.k += 1 | .m = [key, .k]) | .t", "{\"k\":3,\"m\":[\"u\",3]}\n"),
        ("(.u, .v.w) |= (.m = [key, .k] | .k += 1) | .t", "{\"k\":3,\"m\":[\"u\",2]}\n"),
        ("(.u, .v.w) |= (.a = 1, .b = path) | .t", "{\"k\":1,\"a\":1,\"b\":[\"u\"]}\n"),
    ])
}

/// Unparenthesized write bodies of `|=` still run last-to-first, while `with(...)` keeps
/// first-to-last order even when its body is parenthesized.
#[test]
#[rustfmt::skip]
fn unparenthesized_update_and_with_order_9506() -> Result<()> {
    check(DOC, &[
        ("(.u, .v.w) |= .m = path | .t.m", "[\"u\"]\n"),
        ("(.u, .v.w) |= .m = key | .t.m", "\"u\"\n"),
        ("(.u, .v.w) |= .m += [key] | .t.m", "[\"w\",\"u\"]\n"),
        ("(.u, .v.w) |= .m += [path] | .t.m", "[[\"v\",\"w\"],[\"u\"]]\n"),
        ("with((.u, .v.w); .m = path) | .t.m", "[\"v\",\"w\"]\n"),
        ("with((.u, .v.w); (.m = path)) | .t.m", "[\"v\",\"w\"]\n"),
        ("with((.u, .v.w); .m = key) | .t.m", "\"w\"\n"),
        ("with((.u, .v.w); .m += [key]) | .t.m", "[\"u\",\"w\"]\n"),
        ("with((.u, .v.w); .m += [path]) | .t.m", "[[\"u\"],[\"v\",\"w\"]]\n"),
        ("with((.u, .v.w); .a = key | .b = path) | .t", "{\"k\":1,\"a\":\"w\",\"b\":[\"v\",\"w\"]}\n"),
        ("with((.u, .v.w); .m = (parent | path)) | .t.m", "[\"v\"]\n"),
        ("with((.u, .v.w); .m = line | .c = column) | .t", "{\"k\":1,\"m\":4,\"c\":6}\n"),
    ])
}

/// Three or more targets and wildcard fan-outs over aliased maps and sequences.
#[test]
#[rustfmt::skip]
fn fanout_and_three_target_alias_order_9506() -> Result<()> {
    check("t: &t {k: 1}\nu: *t\nv:\n  w: *t\nx: *t\n", &[
        ("(.u, .v.w, .x) |= (.m += [key]) | .t.m", "[\"x\",\"w\",\"u\"]\n"),
        ("(.x, .v.w, .u) |= (.m += [key]) | .t.m", "[\"u\",\"w\",\"x\"]\n"),
        ("(.u, .t, .v.w, .x) |= (.m += [key]) | .t.m", "[\"x\",\"w\",\"t\",\"u\"]\n"),
        ("(.t, .u, .v.w, .x) |= (.m = path) | .t.m", "[\"t\"]\n"),
        ("with((.u, .v.w, .x); .m += [key]) | .t.m", "[\"u\",\"w\",\"x\"]\n"),
        ("with((.u, .v.w, .x); .m = path) | .t.m", "[\"x\"]\n"),
        (".[] |= (.m += [key]) | .t.m", "[\"x\",\"u\",\"t\"]\n"),
        (".[] |= (.m = path) | .t.m", "[\"t\"]\n"),
    ])?;
    check("t: &t {k: 1}\na: [*t, *t, *t]\n", &[
        (".a[] |= (.m += [key]) | .t.m", "[2,1,0]\n"),
        (".a[] |= (.m = path) | .t.m", "[\"a\",0]\n"),
        ("(.a[2], .a[0], .a[1]) |= (.m += [key]) | .t.m", "[1,0,2]\n"),
    ])?;
    check("t: &t {k: 1}\nm: {a: *t, b: *t, c: *t}\n", &[
        (".m[] |= (.m += [key]) | .t.m", "[\"c\",\"b\",\"a\"]\n"),
        (".m[] |= (.m = path) | .t.m", "[\"m\",\"a\"]\n"),
    ])
}

/// Absent targets mixed with shared aliases vivify in source order before the reversed body runs
/// (mirroring any vivified anchor slots onto their aliases), and sequence aliases follow the same
/// order rules.
#[test]
#[rustfmt::skip]
fn absent_targets_and_sequence_aliases_9506() -> Result<()> {
    check(DOC, &[
        ("(.u, .m1, .m2, .v.w) |= (.m = path)", "{\"t\":{\"k\":1,\"m\":[\"u\"]},\"u\":{\"k\":1,\"m\":[\"u\"]},\"v\":{\"w\":{\"k\":1,\"m\":[\"u\"]}},\"m1\":{\"m\":[\"m1\"]},\"m2\":{\"m\":[\"m2\"]}}\n"),
        ("(.u, .m1, .m2, .v.w) |= (select(key == \"u\") | .m = path)", "{\"t\":{\"k\":1,\"m\":[\"u\"]},\"u\":{\"k\":1,\"m\":[\"u\"]},\"v\":{\"w\":{\"k\":1,\"m\":[\"u\"]}},\"m1\":null,\"m2\":null}\n"),
        ("(.u, .m1, .m2, .v.w) |= (.m = (parent | keys))", "{\"t\":{\"k\":1,\"m\":[\"t\",\"u\",\"v\",\"m1\",\"m2\"]},\"u\":{\"k\":1,\"m\":[\"t\",\"u\",\"v\",\"m1\",\"m2\"]},\"v\":{\"w\":{\"k\":1,\"m\":[\"t\",\"u\",\"v\",\"m1\",\"m2\"]}},\"m1\":{\"m\":[\"t\",\"u\",\"v\",\"m1\",\"m2\"]},\"m2\":{\"m\":[\"t\",\"u\",\"v\",\"m1\",\"m2\"]}}\n"),
        ("((.a // .u), (.b // .v.w)) |= (.m = path)", "{\"t\":{\"k\":1,\"m\":[\"u\"]},\"u\":{\"k\":1,\"m\":[\"u\"]},\"v\":{\"w\":{\"k\":1,\"m\":[\"u\"]}},\"a\":null,\"b\":null}\n"),
        ("(.u, .v) |= (.m = path)", "{\"t\":{\"k\":1,\"m\":[\"u\"]},\"u\":{\"k\":1,\"m\":[\"u\"]},\"v\":{\"w\":{\"k\":1,\"m\":[\"u\"]},\"m\":[\"v\"]}}\n"),
    ])?;
    check("t: &t {k: 1}\nd: &d {}\nc: *d\na: {x: *t}\nb: {x: *t}\n", &[
        ("(.a, .c.missing, .b) |= (select(has(\"x\")) | .x.m = 1)", "{\"t\":{\"k\":1,\"m\":1},\"d\":{\"missing\":null},\"c\":{\"missing\":null},\"a\":{\"x\":{\"k\":1,\"m\":1}},\"b\":{\"x\":{\"k\":1,\"m\":1}}}\n"),
        ("(.a, .c.missing, .b) |= (select(has(\"x\")) | .x.m += [key])", "{\"t\":{\"k\":1,\"m\":[\"b\",\"a\"]},\"d\":{\"missing\":null},\"c\":{\"missing\":null},\"a\":{\"x\":{\"k\":1,\"m\":[\"b\",\"a\"]}},\"b\":{\"x\":{\"k\":1,\"m\":[\"b\",\"a\"]}}}\n"),
        ("(.a, .d.missing, .b) |= (select(has(\"x\")) | .x.m = 1)", "{\"t\":{\"k\":1,\"m\":1},\"d\":{\"missing\":null},\"c\":{\"missing\":null},\"a\":{\"x\":{\"k\":1,\"m\":1}},\"b\":{\"x\":{\"k\":1,\"m\":1}}}\n"),
        ("(.a, .d.missing, .b) |= (select(has(\"x\")) | .x.m += [key])", "{\"t\":{\"k\":1,\"m\":[\"b\",\"a\"]},\"d\":{\"missing\":null},\"c\":{\"missing\":null},\"a\":{\"x\":{\"k\":1,\"m\":[\"b\",\"a\"]}},\"b\":{\"x\":{\"k\":1,\"m\":[\"b\",\"a\"]}}}\n"),
    ])?;
    check("items: [&t {k: 1}]\nu: *t\nv: *t\n", &[
        ("(.u, .v) |= (.m = path) | .items[0].m", "[\"u\"]\n"),
        ("(.u, .v) |= (.m += [key]) | .items[0].m", "[\"v\",\"u\"]\n"),
    ])?;
    check("t: &t {k: 1}\nu: *t\nv:\n  w: *t\ns: [1, 2]\n", &[
        ("(.s[0:1], .u, .v.w) |= (select(key == \"u\") | .m = path)", "{\"t\":{\"k\":1,\"m\":[\"u\"]},\"u\":{\"k\":1,\"m\":[\"u\"]},\"v\":{\"w\":{\"k\":1,\"m\":[\"u\"]}},\"s\":[1,2]}\n"),
        ("(.s[0:1], .u, .v.w) |= (select(key == \"u\" or key == \"w\") | .m += [key])", "{\"t\":{\"k\":1,\"m\":[\"w\",\"u\"]},\"u\":{\"k\":1,\"m\":[\"w\",\"u\"]},\"v\":{\"w\":{\"k\":1,\"m\":[\"w\",\"u\"]}},\"s\":[1,2]}\n"),
    ])?;
    check("t: &t [0, 1, 2, 3]\nu: *t\nv:\n  w: *t\n", &[
        ("(.u, .v.w) |= (.[0] = path) | .t", "[[\"u\"],1,2,3]\n"),
        ("with((.u, .v.w); .[0] = path) | .t", "[[\"v\",\"w\"],1,2,3]\n"),
        ("(.u, .v.w) |= (.[1] += 10 | .[0] = key) | .t", "[\"u\",21,2,3]\n"),
        ("with((.u, .v.w); .[1] += 10 | .[0] = key) | .t", "[\"w\",21,2,3]\n"),
    ])?;
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr("(.u, .m1[0], .m1.a, .v.w) |= (.m = path)", DOC, &["-o=json", "-I=0"])?;
    assert_eq!(code, 1, "expected vivify error, stdout={stdout:?}");
    assert!(stdout.is_empty(), "stdout={stdout:?}");
    assert!(!stderr.is_empty(), "empty stderr");
    // `--jq-extensions` postfix `?` suppresses the vivify error cleanly.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "((.u, .m1[0], .m1.a, .v.w) |= (.m = path))?",
        DOC,
        &["--jq-extensions", "-o=json", "-I=0"],
    )?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    Ok(())
}

/// YAML output preserves anchors and aliases with the first target's write.
#[test]
fn yaml_output_preserves_aliases_9506() -> Result<()> {
    check_with(
        DOC,
        &["-o=yaml"],
        &[
            (
                "(.u, .v.w) |= (.m = path)",
                "t: &t {k: 1, m: [u]}\nu: *t\nv:\n  w: *t\n",
            ),
            (
                "(.u, .v.w) |= (.m += [key])",
                "t: &t {k: 1, m: [w, u]}\nu: *t\nv:\n  w: *t\n",
            ),
        ],
    )
}
