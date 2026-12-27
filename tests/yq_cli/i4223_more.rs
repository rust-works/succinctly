//! #4223: `..` / `...` / `recurse` over constructed objects and reordered sequences, plus gated
//! `recurse(.[]?; cond)` write/`del` targets. Live-verified against `yq` v4.53.3 and `jq` 1.7.1.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
const JQ_EXT: &[&str] = &["--jq-extensions", "-o=json", "-I=0"];
const DOC_MAIN: &str = "anchors:\n  base: &b {p: 1, q: 2}\n  copy: *b\nm:\n  <<: *b\n  r: 3\n";
const SEQ_DOC: &str = "anchors:\n  base: &b {p: 1, q: 2}\n  copy: *b\ns:\n  - *b\n  - 9\nc:\n  - \"c\"\n  - *b\nm:\n  - *b\n  - {p: 0}\nd:\n  - *b\n  - *b\n  - 9\nb:\n  - &x 1\n  - *x\n  - 1\nu:\n  - \"alias\\0b\"\n  - *b\n";
const ROOT_SEQ: &str = "- &a {p: 1, q: 2}\n- *a\n- 9\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((stdout.trim_end(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn object_and_reorder_recursive_descent_stop_at_aliases_4223() -> Result<()> {
    check(JSON, DOC_MAIN, &[
        (r#"[{"a": .anchors.copy} | ..] | length"#, "2"),
        (r#"{"a": .anchors} | [..] | length"#, "6"),
        (r#"{"a": .anchors.copy, "b": 1} | [..]"#, r#"[{"a":{"p":1,"q":2},"b":1},{"p":1,"q":2},1]"#),
        (r#"{"a": .anchors.copy, "b": 1} | [...]"#, r#"[{"a":{"p":1,"q":2},"b":1},"a",{"p":1,"q":2},"b",1]"#),
        (r#"[{"a": .anchors.copy} | ...] | length"#, "3"),
        (r#"{"a": .anchors.copy} | .. | kind"#, "\"map\"\n\"alias\""),
        (r#"{"a": .anchors.copy} | (.. | kind) | length"#, "3\n5"),
        (r#"{"a": 1, "a": .anchors.copy} | [.. | kind]"#, r#"["map","alias"]"#),
        (r#"{"a": .anchors.copy, "b": 1, "b": 2} | [.. | kind]"#, r#"["map","alias","scalar"]"#),
        (r#".anchors | {"a": .copy} | [.. | kind]"#, r#"["map","alias"]"#),
        ("[.anchors.copy] | (.. | kind)", "\"seq\"\n\"alias\""),
    ])?;
    check(&[], DOC_MAIN, &[(r#"{"a": 1, "a": .anchors.copy} | [.. | kind]"#, "- map\n- alias")])?;
    check(JSON, SEQ_DOC, &[
        ("[.s | reverse | ..] | length", "3"),
        (".s | reverse | [.. | kind]", r#"["seq","scalar","alias"]"#),
        (".s | reverse | (.. | kind)", "\"seq\"\n\"scalar\"\n\"alias\""),
        (r#".s | reverse | .. | select(tag == "!!int")"#, "9"),
        (".c | sort | [.. | kind]", r#"["seq","alias","scalar"]"#),
        (".m | sort_by(.p) | [.. | kind]", r#"["seq","map","scalar","alias"]"#),
        (".s | unique | [.. | kind]", r#"["seq","alias","scalar"]"#),
        (".s | reverse | [...] | length", "3"),
        (".d | unique | [..] | length", "3"),
        (".b | unique | [.. | kind]", r#"["seq","scalar","alias"]"#),
        (".u | unique | [.. | kind]", r#"["seq","scalar","alias"]"#),
    ])?;
    check(JSON, ROOT_SEQ, &[("reverse | [..] | length", "6"), ("unique | [..] | length", "6")])?;
    check(JQ_EXT, DOC_MAIN, &[
        (r#"{"a": .anchors.copy} | [recurse] | length"#, "2"),
        (r#"{"a": .anchors.copy} | [recurse(.[]?)] | length"#, "2"),
        (r#"{"a": .anchors.copy, "b": 1} | [recurse(.[]?; . != 1)] | length"#, "2"),
        (r#"{"a": .anchors.copy, "b": 1} | [recurse(.[]?; . == 1)] | length"#, "2"),
        (r#"limit(1; {"a": .anchors.copy, "b": 1} | (.. | kind))"#, r#""map""#),
        (r#"[limit(2; {"a": .anchors.copy, "b": 1} | ...)] | length"#, "2"),
    ])?;
    check(JQ_EXT, SEQ_DOC, &[("[limit(2; .s | reverse | ..)] | length", "2")])?;
    for (flags, f) in [(JSON, r#".s | reverse | [.. | error("e")]"#), (JSON, r#".s | map(error("e")) | [..]"#), (JQ_EXT, r#".s | reverse | [recurse(.[]?; error("e"))]"#)] {
        assert_ne!(run_yq_stdin_with_stderr(f, SEQ_DOC, flags)?.2, 0, "{f}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn recurse_cond_write_and_del_stop_at_aliases_and_merges_4223() -> Result<()> {
    let inc = r#"{"anchors":{"base":{"p":2,"q":3},"copy":{"p":2,"q":3}},"m":{"p":2,"q":3,"r":4}}"#;
    check(JQ_EXT, DOC_MAIN, &[
        (r#"(recurse(.[]?; true) | select(tag == "!!int")) |= . + 1"#, inc),
        (r#"(recurse(.[]?; true) | select(tag == "!!int")) = 9"#, r#"{"anchors":{"base":{"p":9,"q":9},"copy":{"p":9,"q":9}},"m":{"p":9,"q":9,"r":9}}"#),
        (r#"(recurse(.[]?; true) | select(tag == "!!int")) |= . + 1 | [.anchors.base.p, .anchors.copy.p]"#, "[2,2]"),
        (r#"del(recurse(.[]?; true) | select(tag == "!!int"))"#, r#"{"anchors":{"base":{},"copy":{}},"m":{}}"#),
        (r#"del(recurse(.[]?; . != 2) | select(tag == "!!int"))"#, r#"{"anchors":{"base":{"q":2},"copy":{"q":2}},"m":{"q":2}}"#),
        (r#".m | (recurse(.[]?; true) | select(tag == "!!int")) |= . + 10"#, r#"{"p":1,"q":2,"r":13}"#),
        (r#".anchors.copy | (recurse(.[]?; true) | select(tag == "!!int")) |= . + 1"#, r#"{"p":1,"q":2}"#),
    ])?;
    check(JQ_EXT, "base: &b {p: 1, q: 2}\ncopy: *b\n", &[(r#"del(recurse(.[]?; tag != "!!map") | select(kind == "alias"))"#, r#"{"base":{"p":1,"q":2}}"#)])?;
    assert_ne!(run_yq_stdin_with_stderr(r#"del(recurse(.[]?; error("e")))"#, DOC_MAIN, JQ_EXT)?.2, 0);
    Ok(())
}
