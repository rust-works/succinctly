//! #8161: the rest of #8137. A new string key spelled like another type (`"1"`, `"true"`) is
//! quoted, as yq quotes it, where a `*=` writes over a held key or under one, where `+=` appends
//! a construction to a sequence, below a mapping key an integer index names (`.m[1]["1"] = 5`),
//! and in a sequence a text step indexes (`.a["0"] = {"1": 5}`). A key yq prints bare is never
//! quoted: `HELD_ROWS` pins that. Every row (including `LEFT_ROWS`, fixed in #9299) was
//! captured from yq v4.53.3.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_stdin};

/// `(filter, input, yq's output)`: `*=` writes the construction's key over the one the mapping
/// holds, so a held key spelled like another type becomes a string, at every depth of the
/// construction.
const MERGE_ROWS: &[(&str, &str, &str)] = &[
    (".m *= {\"1\": 9}", "m:\n  1: a\n", "m:\n  \"1\": 9\n"),
    (
        ".m *= {\"1\": 9}",
        "m: {1: a, 2: b}\n",
        "m: {\"1\": 9, 2: b}\n",
    ),
    // #6547: of two entries with one text, the last takes the string key.
    (
        ".m *= {\"1\": 9}",
        "m:\n  1: a\n  1: b\n",
        "m:\n  1: a\n  \"1\": 9\n",
    ),
    (".m *=? {\"1\": 9}", "m: {1: a}\n", "m: {\"1\": 9}\n"),
    (".m *=+ {\"1\": 9}", "m: {1: a}\n", "m: {\"1\": 9}\n"),
    (".m *=d {\"1\": 9}", "m: {1: a}\n", "m: {\"1\": 9}\n"),
    (".m *=c {\"1\": 9}", "m: {1: a}\n", "m: {\"1\": 9}\n"),
    (
        ".m *= {\"true\": 9}",
        "m: {true: a}\n",
        "m: {\"true\": 9}\n",
    ),
    (".m *= {\"~\": 9}", "m: {~: a}\n", "m: {\"~\": 9}\n"),
    (".m *= {\"0x1\": 9}", "m: {0x1: a}\n", "m: {\"0x1\": 9}\n"),
    (".m *= {\"1.0\": 9}", "m: {1.0: a}\n", "m: {\"1.0\": 9}\n"),
    (".m *= {\"1\": null}", "m: {1: a}\n", "m: {\"1\": null}\n"),
    (
        ".m *= {\"1\": 9}",
        "m:\n  # h\n  1: a # l\n  # f\n  2: b\n",
        "m:\n  # h\n  \"1\": 9 # l\n  # f\n  2: b\n",
    ),
    (
        ".m *= {\"1\": {\"2\": 9}}",
        "m:\n  1: {x: 1}\n",
        "m:\n  \"1\": {x: 1, \"2\": 9}\n",
    ),
    (
        ".m *= {\"1\": {\"1\": 9}}",
        "m: {1: {1: z}}\n",
        "m: {\"1\": {\"1\": 9}}\n",
    ),
    (
        ".m *= {\"1\": {\"2\": {\"3\": 4, \"5\": 6}}}",
        "m: {1: {2: {3: x}}}\n",
        "m: {\"1\": {\"2\": {\"3\": 4, \"5\": 6}}}\n",
    ),
    (
        ".m *= {\"1\": {}}",
        "m: {1: {x: 1}}\n",
        "m: {\"1\": {x: 1}}\n",
    ),
    (
        ".m *= {\"a\": {\"1\": 9}}",
        "m: {a: {x: 1}}\n",
        "m: {a: {x: 1, \"1\": 9}}\n",
    ),
    (
        ".m *= {\"a\": {\"1\": 9}}",
        "m: {a: {1: z}}\n",
        "m: {a: {\"1\": 9}}\n",
    ),
    (
        ".m *= {\"a\": {\"b\": {\"1\": 9}}}",
        "m: {a: {b: {}}}\n",
        "m: {a: {b: {\"1\": 9}}}\n",
    ),
    (". *= {\"1\": 9}", "1: a\n", "\"1\": 9\n"),
    (". *= {\"m\": {\"1\": 9}}", "m: {1: a}\n", "m: {\"1\": 9}\n"),
    (
        ".m[1] *= {\"1\": 5}",
        "m: {1: {1: a}}\n",
        "m: {1: {\"1\": 5}}\n",
    ),
];

/// `(filter, input, yq's output)`: `+=` takes the new value whole under a held string key, and
/// appends a construction to a sequence as one new element.
const ADD_ROWS: &[(&str, &str, &str)] = &[
    (
        ".m += {\"a\": {\"1\": 9}}",
        "m: {a: {x: 1}}\n",
        "m: {a: {\"1\": 9}}\n",
    ),
    (
        ".m += {\"a\": {\"1\": 9}}",
        "m: {a: {1: z}}\n",
        "m: {a: {\"1\": 9}}\n",
    ),
    (
        ". += {\"m\": {\"a\": {\"1\": 9}}}",
        "m:\n  a: x\n",
        "m:\n  a:\n    \"1\": 9\n",
    ),
    // #6547: the string key is not the integer beside it, whose comment stays with it.
    (".m += {\"1\": 9}", "m: {1: a}\n", "m: {1: a, \"1\": 9}\n"),
    (
        ".m += {\"1\": 9}",
        "m:\n  1: a # c\n",
        "m:\n  1: a # c\n  \"1\": 9\n",
    ),
    (
        ".m += {1: 9}",
        "m:\n  \"1\": a # c\n",
        "m:\n  \"1\": a # c\n  1: 9\n",
    ),
    (".m += {\"1\": 5}", "m: [1]\n", "m: [1, {\"1\": 5}]\n"),
    (
        ".m += {\"1\": 5}",
        "m:\n  - 1\n  - 2\n",
        "m:\n  - 1\n  - 2\n  - \"1\": 5\n",
    ),
    (
        ".m += {\"1\": 5}",
        "m:\n  - 1 # c\n# d\n",
        "m:\n  - 1 # c\n  - \"1\": 5\n# d\n",
    ),
    (". += {\"true\": 5}", "- 1\n", "- 1\n- \"true\": 5\n"),
    (".m += {\"1\": 5}", "m: []\n", "m:\n  - \"1\": 5\n"),
    (
        ".m += {\"1\": 5}",
        "m: [{1: a}]\n",
        "m: [{1: a}, {\"1\": 5}]\n",
    ),
    (
        ".m += {\"1\": {\"2\": 3}, \"a\": true}",
        "m: [1]\n",
        "m: [1, {\"1\": {\"2\": 3}, a: true}]\n",
    ),
    (
        ".a[\"0\"] += {\"1\": 5}",
        "a: [[1], 2]\n",
        "a: [[1, {\"1\": 5}], 2]\n",
    ),
];

/// `(filter, input, yq's output)`: `*=n` writes only what is missing, so a held key keeps its
/// spelling and a new key below it is a string.
const NEW_ONLY_ROWS: &[(&str, &str, &str)] = &[
    (".m *=n {\"1\": 9}", "m: {1: a}\n", "m: {1: a}\n"),
    (".m *=?n {\"1\": 9}", "m: {1: a}\n", "m: {1: a}\n"),
    (
        ".m *=n {\"1\": {\"2\": 9}}",
        "m: {1: {x: 1}}\n",
        "m: {1: {x: 1, \"2\": 9}}\n",
    ),
    (
        ".m *=n {\"1\": {\"2\": 9}, \"3\": 4}",
        "m: {1: {x: 1}}\n",
        "m: {1: {x: 1, \"2\": 9}, \"3\": 4}\n",
    ),
    (
        ".m *=n {\"a\": {\"1\": 9}}",
        "m: {a: {x: 1}}\n",
        "m: {a: {x: 1, \"1\": 9}}\n",
    ),
    (
        ".m *=n {\"a\": {\"1\": 9}}",
        "m: {a: {1: z}}\n",
        "m: {a: {1: z}}\n",
    ),
];

/// `(filter, input, yq's output)`: a path through a mapping key an integer index names. The key
/// below it is a new string; the integer key itself is left as it was.
const INDEX_ROWS: &[(&str, &str, &str)] = &[
    (".m[1][\"1\"] = 5", "m: {1: {}}\n", "m: {1: {\"1\": 5}}\n"),
    (".m[1][\"1\"] |= 5", "m: {1: {}}\n", "m: {1: {\"1\": 5}}\n"),
    (".m[1][\"1\"] += 5", "m: {1: {}}\n", "m: {1: {\"1\": 5}}\n"),
    (".m[1][\"1\"] = 5", "m: {}\n", "m:\n  1:\n    \"1\": 5\n"),
    (".m[1][\"1\"] = 5", "m: {1: {1: a}}\n", "m: {1: {1: 5}}\n"),
    (".m[1] = {\"1\": 5}", "m: {1: {}}\n", "m: {1: {\"1\": 5}}\n"),
    (
        ".m[1] += {\"1\": 5}",
        "m: {1: {}}\n",
        "m: {1: {\"1\": 5}}\n",
    ),
    (
        ".m[1] *= {\"1\": 5}",
        "m: {1: {}}\n",
        "m: {1: {\"1\": 5}}\n",
    ),
    (
        ".m[1].a[\"2\"] = 5",
        "m: {1: {}}\n",
        "m: {1: {a: {\"2\": 5}}}\n",
    ),
    (
        ".m[-1][\"1\"] = 5",
        "m: {-1: {}}\n",
        "m: {-1: {\"1\": 5}}\n",
    ),
    (
        ".m[1][0][\"1\"] = 5",
        "m: {1: [{}]}\n",
        "m: {1: [{\"1\": 5}]}\n",
    ),
    (
        "setpath([\"m\", 1, \"1\"]; 5)",
        "m: {1: {}}\n",
        "m: {1: {\"1\": 5}}\n",
    ),
    (
        ".m[1][\"1\"] = 5",
        "m: {\"1\": {}}\n",
        "m: {\"1\": {\"1\": 5}}\n",
    ),
];

/// `(filter, input, yq's output)`: a text step that spells an integer names a slot of a sequence
/// the document holds.
const SEQUENCE_ROWS: &[(&str, &str, &str)] = &[
    (".a[\"0\"] = {\"1\": 5}", "a: [1]\n", "a: [{\"1\": 5}]\n"),
    (
        ".a[\"1\"] = {\"1\": 5}",
        "a: [1, 2]\n",
        "a: [1, {\"1\": 5}]\n",
    ),
    (
        ".a[\"-1\"] = {\"1\": 5}",
        "a: [1, 2]\n",
        "a: [1, {\"1\": 5}]\n",
    ),
    (
        ".a[\"1\"] |= {\"1\": 5}",
        "a: [1, 2]\n",
        "a: [1, {\"1\": 5}]\n",
    ),
    (
        ".a[\"3\"] = {\"1\": 5}",
        "a: [1]\n",
        "a: [1, null, null, {\"1\": 5}]\n",
    ),
    (
        ".a.\"1\" = {\"1\": 5}",
        "a: [1, 2]\n",
        "a: [1, {\"1\": 5}]\n",
    ),
    (".a[\"0\"][\"1\"] = 5", "a: [{}]\n", "a: [{\"1\": 5}]\n"),
    (".a[\"0\"][\"1\"] = 5", "a: [{1: x}]\n", "a: [{1: 5}]\n"),
    (
        ".a[\"0\"].b[\"1\"] = 5",
        "a: [{}]\n",
        "a: [{b: {\"1\": 5}}]\n",
    ),
    (
        "setpath([\"a\", \"0\", \"1\"]; 5)",
        "a: [{}]\n",
        "a: [{\"1\": 5}]\n",
    ),
    (
        ".a[\"0\"] = {\"1\": 5}",
        "a: null\n",
        "a:\n  \"0\":\n    \"1\": 5\n",
    ),
    // #8726: `resolve_spelled_steps` parses any yq integer spelling on a sequence (`"01"` -> 1).
    (
        ".a[\"01\"] = {\"1\": 5}",
        "a: [1, 2]\n",
        "a: [1, {\"1\": 5}]\n",
    ),
];

/// `(filter, input, yq's output)`: keys yq prints bare, which stay bare: held keys a write does
/// not re-create, and integer keys a construction or an index makes.
const HELD_ROWS: &[(&str, &str, &str)] = &[
    // `*=?` creates no key under a held null, so there is none to quote (#8183).
    (
        ".m *=? {\"a\": {\"1\": 9}}",
        "m: {a: null}\n",
        "m: {a: {}}\n",
    ),
    (".m *= {\"1\": 9}", "m: {!!str 1: a}\n", "m: {!!str 1: 9}\n"),
    (".m *= {\"1\": 9}", "m: {'1': a}\n", "m: {'1': 9}\n"),
    (".m *=? {\"1\": {\"2\": 9}}", "m: {a: 1}\n", "m: {a: 1}\n"),
    (
        ".m *=n {\"1\": 9, \"x\": 1}",
        "m: {1: a}\n",
        "m: {1: a, x: 1}\n",
    ),
    (".m *= {1: 9}", "m: {1: a}\n", "m: {1: 9}\n"),
    (".m *= {\"a\": 9}", "m: {a: 1, 1: b}\n", "m: {a: 9, 1: b}\n"),
    (".m *= {\"=\": 9}", "m: {=: a}\n", "m: {=: 9}\n"),
    (".m[1] = 5", "m: {1: a}\n", "m: {1: 5}\n"),
    (
        ".m[1][\"1\"] = 5",
        "m: {1: {1: a, 2: b}}\n",
        "m: {1: {1: 5, 2: b}}\n",
    ),
    (
        ".a[1][\"1\"] = 5",
        "a: [{1: x}, {1: y}]\n",
        "a: [{1: x}, {1: 5}]\n",
    ),
    (
        ".a[\"1\"][\"2\"] = 5",
        "a: [{2: x}, {2: y}]\n",
        "a: [{2: x}, {2: 5}]\n",
    ),
];

/// `(filter, input, output here)`: a document with an alias or a merge key, where a key of the
/// mapping can be one the document does not write there: an alias used as a key reads as its
/// anchor's text, and a merge key's members read as the mapping's own. yq matches neither, and
/// leaves the integer keys below them bare, so nothing #8161 added is marked in such a document.
const ALIAS_ROWS: &[(&str, &str, &str)] = &[
    (
        ".m *= {\"1\": {\"1\": 9}}",
        "a: &k 1\nm: {*k : {1: z}}\n",
        "a: &k 1\nm: {*k: {\"1\": 9}}\n",
    ),
    (
        ".m[1] *= {\"1\": 9}",
        "a: &k 1\nm: {*k : {1: z}}\n",
        "a: &k 1\nm: {*k: {\"1\": 9}}\n",
    ),
    (
        ".m[1] = {\"1\": 5}",
        "a: &k 1\nm: {*k : {1: z}}\n",
        "a: &k 1\nm: {*k: {\"1\": 5}}\n",
    ),
    (
        ".m[\"1\"] *= {\"1\": 9}",
        "a: &k 1\nm: {*k : {1: z}}\n",
        "a: &k 1\nm: {*k: {\"1\": 9}}\n",
    ),
    (
        ".m *=? {\"1\": {\"1\": 9}}",
        "a: &k 1\nm: {*k : {1: z}}\n",
        "a: &k 1\nm: {*k: {\"1\": 9}}\n",
    ),
    (
        ".m *=d {\"1\": {\"1\": 9}}",
        "a: &k 1\nm: {*k : {1: z}}\n",
        "a: &k 1\nm: {*k: {\"1\": 9}}\n",
    ),
    (
        ".m *=+ {\"1\": {\"1\": 9}}",
        "a: &k 1\nm: {*k : {1: z}}\n",
        "a: &k 1\nm: {*k: {\"1\": 9}}\n",
    ),
    (
        ".m *=c {\"1\": {\"1\": 9}}",
        "a: &k 1\nm: {*k : {1: z}}\n",
        "a: &k 1\nm: {*k: {\"1\": 9}}\n",
    ),
    (
        ".m *= {\"b\": {\"1\": 9}}",
        "a: &k b\nm: {*k : {1: z}}\n",
        "a: &k b\nm: {*k: {\"1\": 9}}\n",
    ),
    // #8193: a key only the merge brings in is not one `?` merges into (yq keeps `a` and
    // `!!merge <<: *x`, #8721).
    (
        ".m *=? {\"1\": {}}",
        "x: &x {1: a}\nm: {<<: *x, 3: c}\n",
        "x: &x {1: a}\nm: {!!merge <<: *x, 3: c}\n",
    ),
    // #8193: inline `<<: {...}` members are inherited, so `*=` appends the new string key last
    // and `*=?` leaves the inherited member untouched.
    (
        ".m *= {\"1\": {\"1\": 9}}",
        "m: {<<: {1: {1: a}}, 3: c}\n",
        "m: {3: c, \"1\": {\"1\": 9}}\n",
    ),
    (
        ".m *=? {\"1\": {\"1\": 9}}",
        "m: {<<: {1: {1: a}}, 3: c}\n",
        "m: {1: {1: a}, 3: c}\n",
    ),
    (
        ".m *= {\"1\": {\"1\": 9}}",
        "m: {<<: [{1: {1: a}}], 3: c}\n",
        "m: {3: c, \"1\": {\"1\": 9}}\n",
    ),
];

/// `(filter, input, yq's output)`: keys the tree marks nothing for, quoted because the mapping notes
/// that they are strings (#6547).
const NOTED_ROWS: &[(&str, &str, &str)] = &[
    (
        ".m += {\"a\": {\"1\": 9}}",
        "m:\n  a: 1\n  a: {1: x}\n",
        "m:\n  a:\n    \"1\": 9\n  a: {1: x}\n",
    ),
    (".m += [{\"1\": 5}]", "m: [1]\n", "m: [1, {\"1\": 5}]\n"),
    (
        ".m += {\"1\": {\"2\": 9}}",
        "m: {1: {x: 1}}\n",
        "m: {1: {x: 1}, \"1\": {\"2\": 9}}\n",
    ),
    (
        "setpath([\"m\", 1, \"1\"]; 5)",
        "m: {}\n",
        "m:\n  \"1\":\n    \"1\": 5\n",
    ),
];

/// `(filter, input, yq's output)`: held keys with an anchor or core tag that `*=` overwrites
/// (previously kept on the left key, fixed in #9299).
const LEFT_ROWS: &[(&str, &str, &str)] = &[
    (
        ".m *= {\"a\": {\"1\": 9}}",
        "m: {&k a: {x: 1}}\n",
        "m: {a: {x: 1, \"1\": 9}}\n",
    ),
    (".m *= {\"1\": 9}", "m: {&k 1: a}\n", "m: {\"1\": 9}\n"),
    (".m *= {\"1\": 9}", "m: {!!int 1: a}\n", "m: {\"1\": 9}\n"),
];

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, input, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_merge_writes_its_keys_as_strings_8161() -> Result<()> {
    assert_rows(MERGE_ROWS)
}

#[test]
fn an_added_key_is_a_string_8161() -> Result<()> {
    assert_rows(ADD_ROWS)
}

#[test]
fn a_new_only_merge_quotes_what_it_adds_8161() -> Result<()> {
    assert_rows(NEW_ONLY_ROWS)
}

#[test]
fn a_key_below_an_integer_key_is_a_string_8161() -> Result<()> {
    assert_rows(INDEX_ROWS)
}

#[test]
fn a_key_in_a_slot_a_text_step_names_is_a_string_8161() -> Result<()> {
    assert_rows(SEQUENCE_ROWS)
}

#[test]
fn a_key_yq_prints_bare_stays_bare_8161() -> Result<()> {
    assert_rows(HELD_ROWS)
}

#[test]
fn an_alias_or_merge_key_document_is_marked_as_before_8161() -> Result<()> {
    assert_rows(ALIAS_ROWS)
}

#[test]
fn the_rows_left_bare_are_unchanged_8161() -> Result<()> {
    assert_rows(LEFT_ROWS)?;
    assert_rows(NOTED_ROWS)
}

/// `-i` writes the same bytes into the file, `ea` does for a path write (a construction under `ea`
/// takes another route, as before), and the written key reads back as a string while an integer key
/// left alone reads back as one.
#[test]
fn the_other_routes_and_the_read_back_8161() -> Result<()> {
    for (filter, input, expected) in [
        (
            r#".m *= {"1": 9}"#,
            "m:\n  1: a\n  2: b\n",
            "m:\n  \"1\": 9\n  2: b\n",
        ),
        (
            r#".m += {"1": 5}"#,
            "m:\n  - 2: a\n",
            "m:\n  - 2: a\n  - \"1\": 5\n",
        ),
        (
            r#".m[1]["1"] = 5"#,
            "m:\n  1:\n    x: 1\n",
            "m:\n  1:\n    x: 1\n    \"1\": 5\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{input}")?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-i", filter])
            .arg(file.path())
            .stdin(Stdio::null())
            .output()?;
        assert!(output.status.success(), "-i {filter}");
        assert_eq!(
            std::fs::read_to_string(file.path())?,
            expected,
            "-i {filter}"
        );
    }
    let (stdout, code) = run_yq_stdin(r#".m[1]["1"] = 5"#, "m:\n  1:\n    x: 1\n", &["ea"])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("m:\n  1:\n    x: 1\n    \"1\": 5\n", 0),
        "ea"
    );
    // Mappings have no `-`, so such a write still fails.
    let (stdout, code) = run_yq_stdin(r#".m -= {"1": 9}"#, "m: {1: a}\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "-=");
    let (written, code) = run_yq_stdin(r#".m *= {"1": 9}"#, "m: {1: a, 2: b}\n", &[])?;
    assert_eq!(code, 0);
    let (types, code) = run_yq_stdin(".m | keys | map(type)", &written, &[])?;
    assert_eq!(
        (types.as_str(), code),
        ("- '!!str'\n- '!!int'\n", 0),
        "{written}"
    );
    Ok(())
}

/// `succinctly jq` is unchanged: its keys are always strings, and JSON prints them quoted.
#[test]
fn jq_is_unchanged_8161() -> Result<()> {
    for (filter, expected) in [
        (r#".m *= {"1": 9}"#, "{\"m\":{\"1\":9}}\n"),
        (r#".m += {"1": 9}"#, "{\"m\":{\"1\":9}}\n"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, r#"{"m": {"1": 1}}"#, &["-c"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
