//! #6838: chained `<<` merges (2-level, 4-level, shadowed, multi-source, standalone alias) across
//! writes, `|=` bodies, YAML folding, and `-o=json` expansion. Captured live from `yq` v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

const CHAIN2: &str = "b: &b {x: 1, y: 2}\nn: &n {<<: *b, m: 1}\nn2: {<<: *n, k: 0}\n";
const CHAIN4: &str =
    "a: &a {x: 1}\nb: &b {<<: *a, y: 2}\nc: &c {<<: *b, z: 3}\nd: &d {<<: *c, w: 4}\ne: {<<: *d, v: 5}\n";
const SHADOW: &str = "b: &b {x: 1, y: 2}\nc: &c {<<: *b, x: 10, m: 1}\nm: {<<: *c, k: 0}\n";
const SHADOW3: &str = "a: &a {x: 1}\nb: &b {<<: *a, x: 2}\nc: &c {<<: *b, x: 3}\nd: {<<: *c}\n";
const MULTI: &str = "a: &a {x: 1}\nb: &b {<<: *a, y: 2}\nc: &c {z: 3}\nd: {<<: [*b, *c], k: 0}\n";
const MID_ONLY: &str = "base: &base {image: nginx}\nmid: &mid {<<: *base}\nweb: {<<: *mid}\n";
const STANDALONE_ALIAS: &str = "a: &a {x: 1}\nb: &b {<<: *a, y: 2}\nc: &c {<<: *b, z: 3}\nd: *c\n";
const EQUAL3: &str = "base: &b {restart: always}\no: &o {restart: always, w: 6}\nmid: &m {<<: *b, q: 2}\ntop: &t {<<: *m, s: 4}\nd: {<<: [*o, *t]}\n";

#[rustfmt::skip]
const JSON_ROWS: &[(&str, &str, &str)] = &[
    (CHAIN2, ".n.w = 7 | .n2.w = 8", r#"{"b":{"x":1,"y":2},"n":{"x":1,"y":2,"m":1,"w":8},"n2":{"x":1,"y":2,"m":1,"w":8,"k":0}}"#),
    (CHAIN2, ".b.w = 7 | .n2.w = 8", r#"{"b":{"x":1,"y":2,"w":8},"n":{"x":1,"y":2,"w":8,"m":1},"n2":{"x":1,"y":2,"w":8,"m":1,"k":0}}"#),
    (CHAIN2, ".n2.w = 7 | .n.w = 8", r#"{"b":{"x":1,"y":2},"n":{"x":1,"y":2,"m":1,"w":8},"n2":{"x":1,"y":2,"m":1,"k":0,"w":7}}"#),
    (CHAIN2, "del(.n.x) | .n2", r#"{"<<":{"y":2},"m":1,"k":0}"#),
    (CHAIN2, ".n2 |= (del(.x) | .x = 5)", r#"{"b":{"y":2},"n":{"y":2,"m":1},"n2":{"y":2,"m":1,"k":0,"x":5}}"#),
    (CHAIN2, "(.n2, .n) |= (.m += .y)", r#"{"b":{"x":1,"y":2},"n":{"x":1,"y":2,"m":5},"n2":{"x":1,"y":2,"m":5,"k":0}}"#),
    (CHAIN2, ".n2 |= (select(.x == 1) | .m = 9)", r#"{"b":{"x":1,"y":2},"n":{"x":1,"y":2,"m":9},"n2":{"x":1,"y":2,"m":9,"k":0}}"#),
    (CHAIN2, ".n |= (del(.x) | .x = 5)", r#"{"b":{"y":2},"n":{"y":2,"m":1,"x":5},"n2":{"y":2,"m":1,"x":5,"k":0}}"#),
    (MID_ONLY, ".mid.new = 1 | .web.new", "1"),
    (CHAIN4, ".e.x = 9 | .e.w = 7", r#"{"a":{"x":9},"b":{"x":9,"y":2},"c":{"x":9,"y":2,"z":3},"d":{"x":9,"y":2,"z":3,"w":7},"e":{"x":9,"y":2,"z":3,"w":7,"v":5}}"#),
    (CHAIN4, ".a.q = 8 | .e.q = 9", r#"{"a":{"x":1,"q":9},"b":{"x":1,"q":9,"y":2},"c":{"x":1,"q":9,"y":2,"z":3},"d":{"x":1,"q":9,"y":2,"z":3,"w":4},"e":{"x":1,"q":9,"y":2,"z":3,"w":4,"v":5}}"#),
    (CHAIN4, "del(.d)", r#"{"a":{"x":1},"b":{"x":1,"y":2},"c":{"x":1,"y":2,"z":3},"e":{"<<":{"x":1,"y":2,"z":3},"w":4,"v":5}}"#),
    (CHAIN4, "del(.b, .d)", r#"{"a":{"x":1},"c":{"<<":{"x":1},"y":2,"z":3},"e":{"<<":{"<<":{"x":1},"y":2,"z":3},"w":4,"v":5}}"#),
    (CHAIN4, "del(.a)", r#"{"b":{"x":1,"y":2},"c":{"x":1,"y":2,"z":3},"d":{"x":1,"y":2,"z":3,"w":4},"e":{"x":1,"y":2,"z":3,"w":4,"v":5}}"#),
    (CHAIN4, ".e", r#"{"<<":{"<<":{"<<":{"x":1},"y":2},"z":3},"w":4,"v":5}"#),
    (CHAIN4, ".e |= (del(.x) | .x = 5)", r#"{"a":{},"b":{"y":2},"c":{"y":2,"z":3},"d":{"y":2,"z":3,"w":4},"e":{"y":2,"z":3,"w":4,"v":5,"x":5}}"#),
    (SHADOW, ".m |= (del(.x) | .x = 5)", r#"{"b":{"x":5,"y":2},"c":{"x":5,"y":2,"m":1},"m":{"x":5,"y":2,"m":1,"k":0}}"#),
    (SHADOW3, ".d |= (del(.x) | .x = 9)", r#"{"a":{"x":1},"b":{"x":9},"c":{"x":9},"d":{"x":9}}"#),
    (SHADOW3, "del(.d.x) | del(.d.x) | .d.x = 9", r#"{"a":{"x":9},"b":{"x":9},"c":{"x":9},"d":{"x":9}}"#),
    (MULTI, ".b.q = 7 | .c.q = 8", r#"{"a":{"x":1},"b":{"x":1,"y":2,"q":7},"c":{"z":3,"q":8},"d":{"z":3,"q":7,"x":1,"y":2,"k":0}}"#),
    (MULTI, ".a.q = 7 | .d.q = 9", r#"{"a":{"x":1,"q":9},"b":{"x":1,"q":9,"y":2},"c":{"z":3},"d":{"z":3,"x":1,"q":9,"y":2,"k":0}}"#),
    (STANDALONE_ALIAS, "del(.b)", r#"{"a":{"x":1},"c":{"<<":{"x":1},"y":2,"z":3},"d":{"<<":{"x":1},"y":2,"z":3}}"#),
    (STANDALONE_ALIAS, ".a.x = 9", r#"{"a":{"x":9},"b":{"x":9,"y":2},"c":{"x":9,"y":2,"z":3},"d":{"x":9,"y":2,"z":3}}"#),
    (EQUAL3, r#".top.z = 1 | .d.restart = "never" | [.base.restart, .o.restart, .d.restart]"#, r#"["never","always","never"]"#),
];

#[rustfmt::skip]
const YAML_ROWS: &[(&str, &str, &str)] = &[
    (CHAIN2, ".n2.w = 7 | .n.w = 8", "b: &b {x: 1, y: 2}\nn: &n {!!merge <<: *b, m: 1, w: 8}\nn2: {!!merge <<: *n, k: 0, w: 7}\n"),
    (MID_ONLY, ".mid.new = 1", "base: &base {image: nginx}\nmid: &mid {!!merge <<: *base, new: 1}\nweb: {!!merge <<: *mid}\n"),
    (CHAIN4, ".b.q = 8", "a: &a {x: 1}\nb: &b {!!merge <<: *a, y: 2, q: 8}\nc: &c {!!merge <<: *b, z: 3}\nd: &d {!!merge <<: *c, w: 4}\ne: {!!merge <<: *d, v: 5}\n"),
    (MULTI, ".b.q = 7", "a: &a {x: 1}\nb: &b {!!merge <<: *a, y: 2, q: 7}\nc: &c {z: 3}\nd: {!!merge <<: [*b, *c], k: 0}\n"),
];

#[rustfmt::skip]
const ROUNDTRIP_ROWS: &[(&str, &str, &str)] = &[
    (SHADOW, ".m |= (del(.x) | .x = 5)", r#"{"b":{"x":5,"y":2},"c":{"x":5,"y":2,"m":1},"m":{"x":5,"y":2,"m":1,"k":0}}"#),
    (SHADOW3, ".d |= (del(.x) | .x = 9)", r#"{"a":{"x":1},"b":{"x":9},"c":{"x":9},"d":{"x":9}}"#),
];

#[test]
fn test_chained_merge_writes_bodies_yaml_and_json_6838() -> Result<()> {
    for (doc, filter, want) in JSON_ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*want, 0), "{filter}");
    }
    for (doc, filter, want) in YAML_ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{filter}");
    }
    for (doc, filter, want_json) in ROUNDTRIP_ROWS {
        let (yaml, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        let (back, back_code) = run_yq_stdin(".", &yaml, JSON)?;
        assert_eq!((back.trim_end(), back_code), (*want_json, 0), "{yaml}");
    }
    Ok(())
}
