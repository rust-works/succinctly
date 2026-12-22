//! #4223: `..` / `...` stop at alias nodes and `<<` merge keys across navigated writes/deletions
//! and cursor-backed owned routes (`to_entries`, slices, collected sequences).
//! Every expected output is live-verified against pinned `yq` v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];
const DOC_MAIN: &str = "anchors:\n  base: &b {p: 1, q: 2}\n  copy: *b\nm:\n  <<: *b\n  r: 3\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((stdout.trim_end(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn write_and_del_through_recursive_descent_stop_at_aliases_and_merges_4223() -> Result<()> {
    let inc = r#"{"anchors":{"base":{"p":2,"q":3},"copy":{"p":2,"q":3}},"m":{"p":2,"q":3,"r":4}}"#;
    #[rustfmt::skip]
    check(JSON, DOC_MAIN, &[
        (r#"(.. | select(tag == "!!int")) |= . + 1"#, inc),
        (r#"(.. | select(tag == "!!int")) += 1"#, inc),
        (r#"del(.. | select(tag == "!!int"))"#, r#"{"anchors":{"base":{},"copy":{}},"m":{}}"#),
        (r#".m | (.. | select(tag == "!!int")) |= . + 10"#, r#"{"p":1,"q":2,"r":13}"#),
        (r#".m | del(.. | select(tag == "!!int"))"#, r#"{"p":1,"q":2}"#),
        (r#".anchors.copy | (.. | select(tag == "!!int")) |= . + 1"#, r#"{"p":1,"q":2}"#),
        (r#".anchors.copy | del(.. | select(tag == "!!int"))"#, r#"{"p":1,"q":2}"#),
        (".anchors.copy | .p = 9", r#"{"p":9,"q":2}"#),
        (r#".anchors.copy | . = {"p": 1, "q": 2} | (.. | select(tag == "!!int")) |= . + 1"#, r#"{"p":2,"q":3}"#),
        (r#".anchors.copy | explode(.) | (.. | select(tag == "!!int")) |= . + 1"#, r#"{"p":2,"q":3}"#),
        (r#"[.. | path | join(".")]"#, r#"["","anchors","anchors.base","anchors.base.p","anchors.base.q","anchors.copy","m","m.<<","m.r"]"#),
        (".m | [..] | length", "3"),
        (".m.p |= . + 1 | [.anchors.base.p, .m.p]", "[2,2]"),
    ])?;
    check(
        &[],
        DOC_MAIN,
        &[(
            r#"(.. | select(tag == "!!int")) |= . + 1"#,
            "anchors:\n  base: &b {p: 2, q: 3}\n  copy: *b\nm:\n  !!merge <<: *b\n  r: 4",
        )],
    )?;

    let ext_single = "x: &a {p: 1, q: 2}\ny:\n  base: *a\n  other: 10\n";
    #[rustfmt::skip]
    check(JSON, ext_single, &[
        (r#".y | (.. | select(tag == "!!int")) |= . + 5"#, r#"{"base":{"p":1,"q":2},"other":15}"#),
        (r#".y | del(.. | select(tag == "!!int"))"#, r#"{"base":{"p":1,"q":2}}"#),
        (r#".y | .base | (.. | select(tag == "!!int")) |= . + 5"#, r#"{"p":1,"q":2}"#),
        (r#".y | del(.other) | (.. | select(tag == "!!int")) |= . + 5"#, r#"{"base":{"p":1,"q":2}}"#),
        (r#".y | .base = {"p": 1, "q": 2} | (.. | select(tag == "!!int")) |= . + 5"#, r#"{"base":{"p":6,"q":7},"other":15}"#),
        (".y | (.base.p, .other) |= . + 5", r#"{"base":{"p":6,"q":2},"other":15}"#),
    ])?;

    let ext_pair = "x: &a {p: 1, q: 2}\ny:\n  base: *a\n  copy: *a\n  other: 10\n";
    #[rustfmt::skip]
    check(JSON, ext_pair, &[
        (r#".y | (.. | select(tag == "!!int")) |= . + 5"#, r#"{"base":{"p":1,"q":2},"copy":{"p":1,"q":2},"other":15}"#),
        (r#".y | del(.. | select(tag == "!!int"))"#, r#"{"base":{"p":1,"q":2},"copy":{"p":1,"q":2}}"#),
    ])?;

    let ext_nested = "i: &i {z: 1}\no: &o {k: *i, n: 2}\ny:\n  base: *o\n  copy: *o\n  other: 10\n";
    let unchanged = r#"{"base":{"k":{"z":1},"n":2},"copy":{"k":{"z":1},"n":2},"other":10}"#;
    #[rustfmt::skip]
    check(JSON, ext_nested, &[
        (r#".y | (.base.k | .. | select(tag == "!!int")) |= . + 5"#, unchanged),
        (r#".y | (.copy.k | .. | select(tag == "!!int")) |= . + 5"#, unchanged),
    ])?;

    let nav_merge = "a: &a {k: 2, p: 3}\nm:\n  <<: *a\n  r: 3\n  z: 10\n";
    #[rustfmt::skip]
    check(JSON, nav_merge, &[
        (r#".m | del(.r) | (.. | select(tag == "!!int")) |= . + 5"#, r#"{"k":2,"p":3,"z":15}"#),
        (r#".m | .k = 20 | (.. | select(tag == "!!int")) |= . + 5"#, r#"{"k":20,"p":3,"r":8,"z":15}"#),
        (r#".m | . = {"k": 20, "p": 3, "z": 10} | (.. | select(tag == "!!int")) |= . + 5"#, r#"{"k":25,"p":8,"z":15}"#),
        (r#".m | explode(.) | (.. | select(tag == "!!int")) |= . + 5"#, r#"{"k":7,"p":8,"r":8,"z":15}"#),
    ])?;

    let local_before = "a: &a {k: 2, p: 3}\nm:\n  k: 10\n  <<: *a\n  r: 4\n";
    let q_nav = r#".m | (.. | select(tag == "!!int")) |= . + 5"#;
    check(JSON, local_before, &[(q_nav, r#"{"k":2,"p":3,"r":9}"#)])?;
    check(SPEC, local_before, &[(q_nav, r#"{"k":15,"p":3,"r":9}"#)])?;

    let nested_merge = "a: &a {k: 2}\nb:\n  m:\n    <<: *a\n    z: 10\n";
    check(
        JSON,
        nested_merge,
        &[(
            r#".b | .m | (.. | select(tag == "!!int")) |= . + 5"#,
            r#"{"k":2,"z":15}"#,
        )],
    )
}

#[test]
fn owned_value_recursive_descent_stops_at_aliases_4223() -> Result<()> {
    #[rustfmt::skip]
    check(JSON, DOC_MAIN, &[
        ("[.anchors | to_entries | .[] | ..] | length", "8"),
        ("[.anchors | to_entries | ..] | length", "9"),
        ("[.anchors | to_entries | .[] | ...] | length", "14"),
        (".anchors | to_entries | [.[] | ..] | length", "8"),
        (".anchors | to_entries | [..] | length", "9"),
        (".anchors | to_entries | map([..] | length)", "[5,3]"),
        (".anchors | to_entries | map_values([..] | length)", "[5,3]"),
        (r#"[.anchors | to_entries | .[] | .. | select(tag == "!!int")] | length"#, "2"),
        ("[.anchors.copy] | [..] | length", "2"),
        ("[[.anchors.copy] | ..] | length", "2"),
        (".anchors.copy as $x | [$x] | [..] | length", "2"),
        (".anchors.copy as $x | [$x | ..] | length", "1"),
    ])?;

    let seq_doc = "a: &a {p: 1, q: 2}\ns:\n  - *a\n  - 9\n";
    #[rustfmt::skip]
    check(JSON, seq_doc, &[
        ("[.s | to_entries | .[] | ..] | length", "6"),
        ("[.s[0:2] | ..] | length", "3"),
        (".s[0:2] | [..] | length", "3"),
    ])?;

    let root_seq = "- &a {p: 1, q: 2}\n- *a\n- 9\n";
    #[rustfmt::skip]
    check(JSON, root_seq, &[
        ("[.[0:2] | ..] | length", "5"),
        ("[.[1:3] | ..] | length", "3"),
    ])?;

    let nested_seq = "a: &a {p: 1, q: 2}\nouter:\n  seq:\n    - *a\n    - 9\n";
    check(
        JSON,
        nested_seq,
        &[("[.outer | to_entries | .[] | ..] | length", "5")],
    )?;

    for filter in [
        r#".anchors | to_entries | [.[] | .. | select(. == 1) | error("boom")]"#,
        r#".anchors | to_entries | [..] | error("stop")"#,
    ] {
        let (_, _, code) = run_yq_stdin_with_stderr(filter, DOC_MAIN, JSON)?;
        assert_ne!(code, 0, "{filter}");
    }
    Ok(())
}
