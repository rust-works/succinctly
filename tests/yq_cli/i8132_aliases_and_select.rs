//! #8132: `--eval-all` (and plain) key renames over collection/null value aliases and targets with
//! pure node-local `select(...)` or `.. | select(...)` keep comments, quoting, anchors, and live
//! alias sharing. Kept and JSON oracle rows are captured live from pinned yq v4.53.3; the
//! impure-`select` fallback test pins current fallback behavior where yq keeps comments.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const MAP_ALIAS: &str = "s: &x\n  k: 1 # c\nr: *x\n";
const MAP_ALIAS_Q: &str = "s: &x\n  q: 1 # c\nr: *x\n";
const MAP_ALIAS_2: &str = "s: &x\n  q: 2 # c\nr: *x\n";
const SEQ_ALIAS: &str = "s: &x\n  - \"k\": 1 # c\nr: *x\n";
const FLOW_ALIAS: &str = "s: &x {a: 1} # sc\nr: *x # rc\n";
const NULL_ALIAS: &str = "s: &x ~ # sc\nr: *x # rc\nm:\n  k: 1 # c\n";
const NULL_ALIAS_VIV: &str = "s: &x\n  q: null\nr: *x # rc\nm: # sc\n  k: 1 # c\n";
const COMMA_COPY: &str = "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n";

/// `(filter, input, flags, stdout)`: yq v4.53.3 exits 0 with this output.
#[rustfmt::skip]
const ALIAS_ROWS: &[(&str, &str, &[&str], &str)] = &[
    // Collection mapping aliases: inside anchor, through alias, `|=`, own keys, JSON, and pipes.
    ("(.s.k | key) = \"q\"", MAP_ALIAS, &["ea"], MAP_ALIAS_Q),
    ("(.r.k | key) = \"q\"", MAP_ALIAS, &["ea"], MAP_ALIAS_Q),
    ("(.s.k | key) = \"q\"", MAP_ALIAS, &["ea", "-o=json", "-I=0"], "{\"s\":{\"q\":1},\"r\":{\"q\":1}}\n"),
    ("(.r.k | key) = \"q\"", MAP_ALIAS, &["ea", "-o=json", "-I=0"], "{\"s\":{\"q\":1},\"r\":{\"q\":1}}\n"),
    ("(.s.k | key) |= . + \"_2\"", MAP_ALIAS, &["ea"], "s: &x\n  k_2: 1 # c\nr: *x\n"),
    ("(.r.k | key) |= . + \"_2\"", MAP_ALIAS, &["ea"], "s: &x\n  k_2: 1 # c\nr: *x\n"),
    ("(.s | key) = \"u\"", MAP_ALIAS, &["ea"], "u: &x\n  k: 1 # c\nr: *x\n"),
    ("(.r | key) = \"u\"", MAP_ALIAS, &["ea"], "s: &x\n  k: 1 # c\nu: *x\n"),
    ("(.s.k | key) = \"q\" | .s.q = 2", MAP_ALIAS, &["ea"], MAP_ALIAS_2),
    ("(.r.k | key) = \"q\" | .r.q = 2", MAP_ALIAS, &["ea"], MAP_ALIAS_2),
    ("(.s.k | key) = \"q\" | .r = 5", MAP_ALIAS, &["ea"], "s: &x\n  q: 1 # c\nr: 5\n"),
    ("(.s.k | key) = \"q\" | del(.r.q)", MAP_ALIAS, &["ea"], "s: &x {}\nr: *x\n"),
    ("(.s.k | key) = \"q\" | .r.q", MAP_ALIAS, &["ea", "-o=json", "-I=0"], "1\n"),
    ("(.r.k | key) = \"q\" | .s", MAP_ALIAS, &["ea"], "&x\nq: 1 # c\n"),
    // `WRITE | NAV | WRITE` stays on the list route so collection aliases keep live sharing.
    ("(.r.k | key) = \"q\" | .s | .q = 2", MAP_ALIAS, &["ea", "-o=json", "-I=0"], "{\"q\":2}\n"),
    ("(.s.k | key) = \"q\" | .r | del(.q)", MAP_ALIAS, &["ea", "-o=json", "-I=0"], "{}\n"),
    ("(.r.k | key) = \"q\" | .s | (.q | key) = \"z\"", MAP_ALIAS, &["ea", "-o=json", "-I=0"], "{\"z\":1}\n"),
    // Sequence aliases and key creation inside collection or null aliases.
    ("(.s[0].k | key) = \"q\"", SEQ_ALIAS, &["ea"], "s: &x\n  - \"q\": 1 # c\nr: *x\n"),
    ("(.r[0].k | key) = \"q\"", SEQ_ALIAS, &["ea"], "s: &x\n  - \"q\": 1 # c\nr: *x\n"),
    ("(.s.z | key) = \"q\"", FLOW_ALIAS, &["ea"], "s: &x {a: 1, q: null} # sc\nr: *x # rc\n"),
    ("(.r.z | key) = \"q\"", FLOW_ALIAS, &["ea"], "s: &x {a: 1, q: null} # sc\nr: *x # rc\n"),
    ("(.s.k | key) = \"q\"", NULL_ALIAS, &["ea"], NULL_ALIAS_VIV),
    ("(.r.k | key) = \"q\"", NULL_ALIAS, &["ea"], NULL_ALIAS_VIV),
    // Created key whose string name reads as another type stays quoted on both `ea` and plain `yq`.
    ("(.m.zz | key) = \"01\"", "m:\n  a: 1 # a\n", &["ea"], "m:\n  a: 1 # a\n  \"01\": null\n"),
    ("(.m.zz | key) = \"01\"", "m:\n  a: 1 # a\n", &[], "m:\n  a: 1 # a\n  \"01\": null\n"),
    ("(.m.zz | key) = 1", "m:\n  a: 1 # a\n", &["ea"], "m:\n  a: 1 # a\n  1: null\n"),
    ("(.s.z | key) = \"01\"", "s: {}\n", &["ea"], "s:\n  \"01\": null\n"),
    ("(.m.zz.yy | key) = \"q\"", "m:\n  a: 1 # a\n", &["ea"], "m:\n  a: 1 # a\n  zz:\n    q: null\n"),
];

/// `(filter, input, flags, stdout)`: `select(...)` and `.. | select(...)` targets keep comments,
/// quoting, anchors and aliases across `ea`, plain `yq`, and multi-document streams.
#[rustfmt::skip]
const SELECT_ROWS: &[(&str, &str, &[&str], &str)] = &[
    ("(.m[] | select(. == 1) | key) = \"x\"", "m:\n  \"0x1\": 1 # f\n  a: 2 # a\n", &["ea"], "m:\n  \"x\": 1 # f\n  a: 2 # a\n"),
    ("(.m[] | select(. == 1) | key) = \"x\"", "m:\n  \"0x1\": 1 # f\n  a: 2 # a\n", &[], "m:\n  \"x\": 1 # f\n  a: 2 # a\n"),
    ("(.m[] | select(. == 1) | key) = \"1\"", "m:\n  a: 1 # a\n  b: 2 # b\n", &["ea"], "m:\n  \"1\": 1 # a\n  b: 2 # b\n"),
    ("(.m[] | select(. == 1) | key) = \"1\"", "m:\n  a: 1 # a\n  b: 2 # b\n", &[], "m:\n  \"1\": 1 # a\n  b: 2 # b\n"),
    ("(.m[] | select(. == 1) | key) |= . + \"_x\"", "m:\n  \"0x1\": 1 # f\n  a: 2 # a\n---\nm:\n  \"0x1\": 2 # f2\n  a: 1 # a2\n", &["ea"], "m:\n  \"0x1_x\": 1 # f\n  a: 2 # a\n---\nm:\n  \"0x1\": 2 # f2\n  a_x: 1 # a2\n"),
    ("(.m[] | select(key == \"0x1\") | key) = \"hex\"", "m:\n  \"0x1\": 1 # f\n  a: 2 # a\n---\nm:\n  \"0x1\": 3 # f2\n  b: 4 # b\n", &["ea"], "m:\n  \"hex\": 1 # f\n  a: 2 # a\n---\nm:\n  \"hex\": 3 # f2\n  b: 4 # b\n"),
    ("(.items[] | select(.val == 2) | .name | key) = \"title\"", "items:\n  - name: a # a1\n    val: 1\n  - \"name\": b # b1\n    val: 2\n---\nitems:\n  - name: c # c1\n    val: 2\n", &["ea"], "items:\n  - name: a # a1\n    val: 1\n  - \"title\": b # b1\n    val: 2\n---\nitems:\n  - title: c # c1\n    val: 2\n"),
    ("(.m[] | select(. > 1 and . < 3) | key) = \"two\"", "m:\n  a: 1 # a\n  b: 2 # b\n  c: 3 # c\n", &["ea"], "m:\n  a: 1 # a\n  two: 2 # b\n  c: 3 # c\n"),
    ("(.m[] | select(. == \"five\" or . == \"six\") | key) |= \"k_\" + .", COMMA_COPY, &["ea"], "m:\n  \"k_0x1\": five # f\n  \"01\": &a seven # z\n  \"k_1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n"),
    ("(.m[] | select(. == 1 | not) | key) = \"other\"", "m:\n  a: 1 # a\n  b: 2 # b\n", &["ea"], "m:\n  a: 1 # a\n  other: 2 # b\n"),
    ("(.m[] | select(length == 2) | key) = \"pair\"", "m:\n  a: [1, 2] # a\n  b: [1] # b\n", &["ea"], "m:\n  pair: [1, 2] # a\n  b: [1] # b\n"),
    ("(.m[] | select(type == \"!!int\") | key) = \"num\"", "m:\n  a: 1 # a\n  b: \"1\" # b\n", &["ea"], "m:\n  num: 1 # a\n  b: \"1\" # b\n"),
    ("(.m[] | select(has(\"x\")) | key) = \"got_x\"", "m:\n  a: {x: 1} # a\n  b: {y: 2} # b\n", &["ea"], "m:\n  got_x: {x: 1} # a\n  b: {y: 2} # b\n"),
    ("(.m[] | select((.a? + 1) == 2) | key) = \"q\"", "m:\n  x: {a: 1} # x\n  y: {a: 2} # y\n", &["ea"], "m:\n  q: {a: 1} # x\n  y: {a: 2} # y\n"),
    ("(.m[] | select(.[0x1] == 1) | key) = \"q\"", "m:\n  x: {\"0x1\": 1} # x\n  y: {\"0x1\": 2} # y\n", &["ea"], "m:\n  q: {\"0x1\": 1} # x\n  y: {\"0x1\": 2} # y\n"),
    ("(.m[] | select(.[0] == 1) | key) = \"q\"", "m:\n  x: [1, 2] # x\n  y: [2, 3] # y\n", &["ea"], "m:\n  q: [1, 2] # x\n  y: [2, 3] # y\n"),
    ("(.m | select(.a) | key) = \"q\"", "m:\n  a: true # t\n---\nm:\n  a: false # f\n", &["ea"], "q:\n  a: true # t\n---\nm:\n  a: false # f\n"),
    ("(.m[] | select(. > 1) | select(. < 3) | key) = \"mid\"", "m:\n  a: 1 # a\n  b: 2 # b\n  c: 3 # c\n", &["ea"], "m:\n  a: 1 # a\n  mid: 2 # b\n  c: 3 # c\n"),
    ("(.m[] | select(. == 1) | key) = \"q\" | .m", "m:\n  \"0x1\": 1 # f\n  b: 2 # b\n", &["ea"], "\"q\": 1 # f\nb: 2 # b\n"),
    ("(.s[] | select(. == 1) | key) = \"q\"", "s: &x\n  \"0x1\": 1 # c\n  b: 2 # b\nr: *x\n", &["ea"], "s: &x\n  \"q\": 1 # c\n  b: 2 # b\nr: *x\n"),
    ("(.r[] | select(. == 1) | key) = \"q\"", "s: &x\n  \"0x1\": 1 # c\n  b: 2 # b\nr: *x\n", &["ea"], "s: &x\n  \"q\": 1 # c\n  b: 2 # b\nr: *x\n"),
    ("(.. | select(key == \"x\") | key) = \"q\"", "1\n---\na:\n  \"x\": 1 # x1\n  y:\n    x: 2 # x2\n", &["ea"], "1\n---\na:\n  \"q\": 1 # x1\n  y:\n    q: 2 # x2\n"),
    ("(.. | select(key == \"x\") | key) = \"q\"", "s: &a\n  \"x\": 1 # x1\nr: *a\n", &["ea"], "s: &a\n  \"q\": 1 # x1\nr: *a\n"),
    ("(.. | select(key == \"x\") | key) |= \"k_\" + .", "a:\n  \"x\": 1 # x1\n  y:\n    x: 2 # x2\n", &["ea"], "a:\n  \"k_x\": 1 # x1\n  y:\n    k_x: 2 # x2\n"),
    ("(.. | select(key == \"x\") | key) = \"q\" | .a.b = 9", "a:\n  \"x\": 1 # x1\n  b: 2 # b\n  y:\n    x: 3 # x2\n", &["ea"], "a:\n  \"q\": 1 # x1\n  b: 9 # b\n  y:\n    q: 3 # x2\n"),
];

#[test]
fn eval_all_key_rename_collection_null_aliases_and_select_8132() -> Result<()> {
    for &(filter, input, flags, want) in ALIAS_ROWS.iter().chain(SELECT_ROWS) {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter} {flags:?} over {input:?}"
        );
    }
    Ok(())
}

/// Two files and single-file `ea -i` keep presentation with `select(...)` and collection aliases;
/// an impure `select(...)` with a variable binding stays on the fallback route without error.
#[test]
fn eval_all_key_rename_select_and_aliases_files_and_inplace_8132() -> Result<()> {
    let mut first = NamedTempFile::new()?;
    write!(first, "m:\n  \"0x1\": 1 # c1\n  a: 2 # a1\n")?;
    let mut second = NamedTempFile::new()?;
    write!(second, "# top\nm:\n  a: 1 # a2\n  \"true\": 2 # t2\n")?;
    let (stdout, stderr, code) = run_yq_files(
        "(.m[] | select(. == 1) | key) |= \"k_\" + .",
        &[first.path(), second.path()],
        &["ea"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "m:\n  \"k_0x1\": 1 # c1\n  a: 2 # a1\n---\n# top\nm:\n  k_a: 1 # a2\n  \"true\": 2 # t2\n",
            "",
            0
        )
    );
    for &(filter, input, want) in &[
        ("(.r.k | key) = \"q\"", MAP_ALIAS, MAP_ALIAS_Q),
        (
            "(.m[] | select(. == 1) | key) = \"1\"",
            "m:\n  a: 1 # a\n  b: 2 # b\n",
            "m:\n  \"1\": 1 # a\n  b: 2 # b\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{input}")?;
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["ea", "-i"])?;
        assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
        assert_eq!(std::fs::read_to_string(file.path())?, want, "{filter}");
    }
    // Impure `select` with a variable declines the pure-select replay on both `ea` and plain `yq`,
    // where yq v4.53.3 keeps both comments: `ea` stays on the owned-value route (dropping all
    // comments) and plain `yq` reconciles only untouched keys (keeping `# b`, dropping `# a`).
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(.m[] | select(1 as $v | . == $v) | key) = \"q\"",
        "m:\n  a: 1 # a\n  b: 2 # b\n",
        &["ea"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("m:\n  q: 1\n  b: 2\n", "", 0)
    );
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(.m[] | select(1 as $v | . == $v) | key) = \"q\"",
        "m:\n  a: 1 # a\n  b: 2 # b\n",
        &[],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("m:\n  q: 1\n  b: 2 # b\n", "", 0)
    );
    Ok(())
}
