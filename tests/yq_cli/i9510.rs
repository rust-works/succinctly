//! #9510: a multi-target `=` or `op=` whose later target lies under a node replaced by an earlier
//! target drops that write in alias-bearing documents too, while still re-homing surviving anchors
//! and still raising errors from the detached write. Every expected output (except the succinctly
//! `//=` extension) was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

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

fn check_err(doc: &str, filters: &[&str]) -> Result<()> {
    for filter in filters {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(code, 1, "{filter}: expected error, stdout={stdout:?}");
        assert!(stdout.is_empty(), "{filter}: stdout={stdout:?}");
        assert!(!stderr.is_empty(), "{filter}: empty stderr");
    }
    Ok(())
}

/// Unrelated alias in the document: targets under a replaced node (both on the per-step alias
/// route and on the non-touching main route, with and without RHS re-read) are detached.
#[test]
#[rustfmt::skip]
fn detached_targets_with_unrelated_alias_9510() -> Result<()> {
    let doc = "m: {a: 1}\nx: &x 1\ny: *x\n";
    check(doc, &[
        ("(.m, ., .m) = (. + {})", "{\"m\":{\"m\":{\"a\":1},\"x\":1,\"y\":1},\"x\":1,\"y\":1}\n"),
        ("(.m, ., .m) = (. + {\"q\": 1})", "{\"m\":{\"m\":{\"a\":1},\"x\":1,\"y\":1,\"q\":1},\"x\":1,\"y\":1,\"q\":1}\n"),
        ("(., .m) = (. + {})", "{\"m\":{\"a\":1},\"x\":1,\"y\":1}\n"),
        ("(., .m) = {\"k\": 1}", "{\"k\":1}\n"),
        ("(.m, .m.a) = (. + {})", "{\"m\":{\"m\":{\"a\":1},\"x\":1,\"y\":1},\"x\":1,\"y\":1}\n"),
        ("(.m, .m.a) = {\"a\": 2}", "{\"m\":{\"a\":2},\"x\":1,\"y\":1}\n"),
        ("(.m, .m.a) = 5", "{\"m\":5,\"x\":1,\"y\":1}\n"),
        ("(.m, .m.a) = (.m + {})", "{\"m\":{\"a\":1},\"x\":1,\"y\":1}\n"),
        ("(.m, ., .m) += {\"k\": .m}", "{\"m\":{\"a\":1,\"k\":{\"a\":1}},\"x\":1,\"y\":1,\"k\":{\"a\":1,\"k\":{\"a\":1}}}\n"),
        ("(.m, ., .m) = .m", "{\"a\":1}\n"),
    ])?;
    check("m: {a: 1}\nz: 0\nx: &x 1\ny: *x\n", &[
        ("(.m, ., .m) = (. + {\"q\": 1} | .z = 2)", "{\"m\":{\"m\":{\"a\":1},\"z\":2,\"x\":1,\"y\":1,\"q\":1},\"z\":2,\"x\":1,\"y\":1,\"q\":1}\n"),
    ])?;
    check("m: {a: 1, b: {c: 2}}\nx: &x 1\ny: *x\n", &[
        ("(.m, .m.b) += {\"k\": .m}", "{\"m\":{\"a\":1,\"b\":{\"c\":2},\"k\":{\"a\":1,\"b\":{\"c\":2}}},\"x\":1,\"y\":1}\n"),
        ("(.m.a, .m, .m.a) = {\"a\": .m}", "{\"m\":{\"a\":{\"a\":{\"a\":{\"a\":1,\"b\":{\"c\":2}}},\"b\":{\"c\":2}}},\"x\":1,\"y\":1}\n"),
    ])?;
    check("m: {a: {b: 1}}\nx: &x 1\ny: *x\n", &[
        ("(.m, .m.a, .m.a.b) = (. + {})", "{\"m\":{\"m\":{\"a\":{\"b\":1}},\"x\":1,\"y\":1},\"x\":1,\"y\":1}\n"),
    ])?;
    check("m: [p, q]\no: {\"1\": 5}\nx: &x 1\ny: *x\n", &[
        ("(.m, .m[1]) = .o", "{\"m\":{\"1\":5},\"o\":{\"1\":5},\"x\":1,\"y\":1}\n"),
        ("(.m, ., .m) = (. + {})", "{\"m\":{\"m\":[\"p\",\"q\"],\"o\":{\"1\":5},\"x\":1,\"y\":1},\"o\":{\"1\":5},\"x\":1,\"y\":1}\n"),
    ])?;
    check_err(doc, &["(.m, .m.a) += {\"k\": .m}", "(.m, .m.a) += {\"k\": 1}", "(., .x) += {\"k\": .m}"])
}

/// Anchor and alias targets: replacing an anchor detaches children under it (reached directly or
/// through its alias), while replacing an alias node leaves writes through the anchor intact.
#[test]
#[rustfmt::skip]
fn anchor_and_alias_targets_9510() -> Result<()> {
    let doc = "a: &a {k: 1}\nb: *a\n";
    check(doc, &[
        ("(.a, .a.k) = {\"k\": 2}", "{\"a\":{\"k\":2},\"b\":{\"k\":2}}\n"),
        ("(.a, .b.k) = {\"k\": 2}", "{\"a\":{\"k\":2},\"b\":{\"k\":2}}\n"),
        ("(.a, .a.k) = {\"k\": 1}", "{\"a\":{\"k\":1},\"b\":{\"k\":1}}\n"),
        ("(.a, .b.k) = (.a + {})", "{\"a\":{\"k\":1},\"b\":{\"k\":1}}\n"),
        ("(.b, .a.k) = {\"k\": 2}", "{\"a\":{\"k\":{\"k\":2}},\"b\":{\"k\":2}}\n"),
        ("(.b, .b.k) = {\"k\": 2}", "{\"a\":{\"k\":{\"k\":2}},\"b\":{\"k\":2}}\n"),
    ])?;
    check_err(doc, &["(.a, .a.k) += {\"q\": 1}", "(.a, .b.k) += {\"q\": 1}"])?;
    check("x: &x {k: 1}\nm: {a: *x}\ny: *x\n", &[
        ("(.m, .m.a) = {\"z\": 2}", "{\"x\":{\"k\":1},\"m\":{\"z\":2},\"y\":{\"k\":1}}\n"),
        ("(.m, .m.a.k) = 9", "{\"x\":{\"k\":9},\"m\":9,\"y\":{\"k\":9}}\n"),
        ("(.m, ., .m) = (. + {})", "{\"x\":{\"k\":1},\"m\":{\"x\":{\"k\":1},\"m\":{\"a\":{\"k\":1}},\"y\":{\"k\":1}},\"y\":{\"k\":1}}\n"),
    ])
}

/// Container holding an anchor referenced outside: siblings under the replaced container are
/// detached while the surviving anchor is still re-homed, including nested detachment under the
/// re-homed anchor, RHS re-read after a re-homed write, and multi-level orphaned writes.
#[test]
#[rustfmt::skip]
fn container_above_surviving_anchor_and_sibling_9510() -> Result<()> {
    let sibling = "m: {a: &x {k: 1}, w: 2}\ny: *x\n";
    check(sibling, &[
        ("(.m, .m.w) = (. + {})", "{\"m\":{\"m\":{\"a\":{\"k\":1},\"w\":2},\"y\":{\"k\":1}},\"y\":{\"k\":1}}\n"),
        ("(.m, .m.w) = {\"z\": 2}", "{\"m\":{\"z\":2},\"y\":{\"k\":1}}\n"),
        ("(.m, .m.w, .m.a.k) = 9", "{\"m\":9,\"y\":{\"k\":9}}\n"),
        ("(.m, .m.a.k, .m.w) = 9", "{\"m\":9,\"y\":{\"k\":9}}\n"),
        ("(.m, ., .m) = (. + {})", "{\"m\":{\"m\":{\"a\":{\"k\":1},\"w\":2},\"y\":{\"k\":1}},\"y\":{\"k\":1}}\n"),
    ])?;
    check_err(sibling, &["(.m, .m.w) += {\"z\": .m}"])?;
    check("m: {a: &x {k: 1}}\ny: *x\nz: 0\n", &[
        ("(.m, .m.a.k, .z) = (.y.k + 1)", "{\"m\":2,\"y\":{\"k\":2},\"z\":3}\n"),
    ])?;
    check("m: {a: &x {b: {c: 1}}}\ny: *x\n", &[
        ("(.m, .m.a.b, .m.a.b.c) = {\"z\": 2}", "{\"m\":{\"z\":2},\"y\":{\"b\":{\"z\":2}}}\n"),
        ("(.m, .m.a.b, .m.a.b.c) = [1]", "{\"m\":[1],\"y\":{\"b\":[1]}}\n"),
    ])?;
    check("m: {a: &x {b: {c: 1}}, w: {d: {e: 2}}}\ny: *x\n", &[
        ("(.m, .m.w, .m.w.d) = [1]", "{\"m\":[1],\"y\":{\"b\":{\"c\":1}}}\n"),
    ])?;
    check("c: {m: &m {a: 1}, w: 2}\ny: *m\n", &[
        ("(.c.w, .c, .c.w) = (. + {})", "{\"c\":{\"c\":{\"m\":{\"a\":1},\"w\":{\"c\":{\"m\":{\"a\":1},\"w\":2},\"y\":{\"a\":1}}},\"y\":{\"a\":1}},\"y\":{\"a\":1}}\n"),
    ])
}

/// `<<` merge mappings: own children under a replaced merging mapping are detached while merged
/// keys still redirect to the merge source.
#[test]
#[rustfmt::skip]
fn merge_mapping_targets_9510() -> Result<()> {
    let doc = "x: &x {k: 1}\nm: {<<: *x, z: 2}\n";
    check(doc, &[
        ("(.m, ., .m) = (. + {})", "{\"x\":{\"k\":1},\"m\":{\"x\":{\"k\":1},\"m\":{\"k\":1,\"z\":2}}}\n"),
        ("(.m, .m.z) = (. + {\"q\": 1})", "{\"x\":{\"k\":1},\"m\":{\"x\":{\"k\":1},\"m\":{\"k\":1,\"z\":2},\"q\":1}}\n"),
        ("(.m, .m.z) = {\"z\": 9}", "{\"x\":{\"k\":1},\"m\":{\"z\":9}}\n"),
        ("(.m, .m.z, .m.k) = 9", "{\"x\":{\"k\":9},\"m\":9}\n"),
        ("(., .m) = (. + {})", "{\"x\":{\"k\":1},\"m\":{\"k\":1,\"z\":2}}\n"),
    ])?;
    check_err(doc, &["(.m, .m.z) += {\"q\": .m}"])
}

/// Alternative assign `//=` (succinctly extension): a truthy outer target leaves its value
/// unchanged and must not detach a falsy inner target.
#[test]
#[rustfmt::skip]
fn alternative_assign_does_not_detach_on_truthy_ancestor_9510() -> Result<()> {
    let doc = "m: {a: null}\nx: &x 1\ny: *x\n";
    check_with(doc, &["--jq-extensions", "-o=json", "-I=0"], &[
        ("(., .m.a) //= 5", "{\"m\":{\"a\":5},\"x\":1,\"y\":1}\n"),
        ("(.m, .m.a) //= (. + {})", "{\"m\":{\"a\":{\"m\":{\"a\":null},\"x\":1,\"y\":1}},\"x\":1,\"y\":1}\n"),
    ])
}

/// YAML output of a multi-target write with an unrelated alias is valid and round-trips to the
/// exact value.
#[test]
fn yaml_output_round_trips_9510() -> Result<()> {
    let doc = "m: {a: 1}\nx: &x 1\ny: *x\n";
    let (yaml_out, stderr, code) =
        run_yq_stdin_with_stderr("(.m, ., .m) = (. + {})", doc, &["-o=yaml"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    let (json_out, rt_err, rt_code) =
        run_yq_stdin_with_stderr(".", &yaml_out, &["-o=json", "-I=0"])?;
    assert_eq!(
        (json_out.as_str(), rt_err.as_str(), rt_code),
        (
            "{\"m\":{\"m\":{\"a\":1},\"x\":1,\"y\":1},\"x\":1,\"y\":1}\n",
            "",
            0
        )
    );
    Ok(())
}
