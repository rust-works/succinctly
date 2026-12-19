//! #9287: one `del` of several keys through an alias (`del(.n.a, .n.ab)` where `n: *x`) left a
//! later stage reading the keys it had removed, because only a `del` of one static path kept the
//! alias table. Every row is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "m: &x {a: 1, ab: 2, b: 3}\nn: *x\nk: {n: *x}\nl: [*x]\nz: 1\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_a_later_stage_reads_the_del_of_a_list_through_an_alias_9287() -> Result<()> {
    check(&[
        ("del(.n.a, .n.ab) | .m | length", "1\n"),
        ("del(.n[\"a\", \"ab\"]) | .m | length", "1\n"),
        ("del(.n | (.a, .ab)) | .m | length", "1\n"),
        ("del(.l[0].a, .k.n.ab) | .m | length", "1\n"),
        ("del(.n.a, .z) | .m | length", "2\n"),
        ("del(.n.a, .n.ab) | [(.m | length), .m.b]", "- 1\n- 3\n"),
        ("del(.n[\"a\", \"ab\"]) | .m", "&x {b: 3}\n"),
    ])
}

/// With no later stage the delete itself was already right.
#[test]
fn test_a_del_of_a_list_through_an_alias_keeps_the_alias_9287() -> Result<()> {
    check(&[(
        "del(.n.a, .n.ab)",
        "m: &x {b: 3}\nn: *x\nk: {n: *x}\nl: [*x]\nz: 1\n",
    )])
}

/// A list naming an alias itself (`k`) keeps the route that records the write before it.
#[test]
fn test_a_del_of_a_list_naming_an_alias_keeps_an_earlier_write_9287() -> Result<()> {
    let doc = "m: &x {a: 1, b: 2}\nn: *x\nk: *x\nz: 1\n";
    for (filter, want) in [
        (".n.a = 9 | del(.k, .z) | [.m.a]", "[9]\n"),
        (".n.a = 9 | del(.[\"k\", \"z\"]) | [.m.a]", "[9]\n"),
        (".m = {\"a\": 7} | del(.k, .z) | [.n.a]", "[7]\n"),
        (
            ".m.a = 9 | del(.n, .z) | {\"r\": .k}",
            "{\"r\":{\"a\":9,\"b\":2}}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}
