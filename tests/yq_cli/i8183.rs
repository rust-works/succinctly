//! #8183: a merge with the `?` flag (existing keys only) whose right side holds a mapping where the
//! left one holds a null, a scalar or a sequence gives that position an empty mapping, as yq does: it
//! turns the node into a mapping and then creates none of the right side's keys in it. Under `d` a
//! sequence's items go to new indices, which `?` does not block, each kept the same way. Every row
//! was captured from yq v4.53.3.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_stdin};

/// `(filter, input, yq's output)`.
const ROWS: &[(&str, &str, &str)] = &[
    (
        ".m *=? {\"a\": {\"1\": 9}}",
        "m: {a: null}\n",
        "m: {a: {}}\n",
    ),
    (".m *=? {\"a\": {\"1\": 9}}", "m: {a: 1}\n", "m: {a: {}}\n"),
    (
        ".m *=? {\"a\": {\"1\": 9}}",
        "m: {a: [x]}\n",
        "m: {a: {}}\n",
    ),
    (".m *? {\"a\": {\"b\": 1}}", "m: {a: \"s\"}\n", "{a: {}}\n"),
    (".m *? {\"a\": {}}", "m: {a: 5}\n", "{a: {}}\n"),
    (
        ". *? {\"m\": {\"a\": {\"1\": 9}}}",
        "m: {a: 1}\n",
        "m: {a: {}}\n",
    ),
    (
        ".m *? {\"a\": {\"b\": {\"c\": 2}}}",
        "m: {a: {b: [1]}}\n",
        "{a: {b: {}}}\n",
    ),
    (
        ".m *? {\"a\": {\"b\": 1}, \"b\": {\"c\": 1}}",
        "m: {a: null, b: 1}\n",
        "{a: {}, b: {}}\n",
    ),
    // Every other flag beside `?` gives the same empty mapping, but `n` over a value that is there.
    // With two flags the merge keeps no flow style, so these rows read block documents.
    (".m *?d {\"a\": {\"1\": 9}}", "m:\n  a: 1\n", "a: {}\n"),
    (".m *?+ {\"a\": {\"1\": 9}}", "m:\n  a: [x]\n", "a: {}\n"),
    (".m *?c {\"a\": {\"1\": 9}}", "m:\n  a: null\n", "a: {}\n"),
    (".m *?n {\"a\": {\"b\": 1}}", "m:\n  a: null\n", "a: {}\n"),
    (".m *?n {\"a\": {\"1\": 9}}", "m:\n  a: 1\n", "a: 1\n"),
    // Under `d` a sequence's items are written the same way, at an index held or added.
    (
        ".m *?d {\"a\": [{\"b\": 1}]}",
        "m:\n  a: 5\n",
        "a:\n  - {}\n",
    ),
    (
        ".m *?d {\"a\": [{\"b\": 1}]}",
        "m:\n  a:\n    - 5\n",
        "a:\n  - {}\n",
    ),
    (
        ".m *?d {\"a\": [{\"b\": 1}]}",
        "m:\n  a: []\n",
        "a:\n  - {}\n",
    ),
    (
        ".m *?d {\"a\": [5, {\"b\": 1}]}",
        "m:\n  a:\n    - 5\n",
        "a:\n  - 5\n  - {}\n",
    ),
    (
        ".m *?d {\"a\": [1, 2]}",
        "m:\n  a: 5\n",
        "a:\n  - 1\n  - 2\n",
    ),
    // A scalar or a sequence (without `d`) is written as it is, as before.
    (".m *? {\"a\": 5}", "m: {a: [x]}\n", "{a: 5}\n"),
    (
        ".m *? {\"a\": [{\"b\": 1}]}",
        "m: {a: [5]}\n",
        "{a: [{b: 1}]}\n",
    ),
    // Without `?` the keys are created, as before.
    (
        ".m * {\"a\": {\"1\": 9}}",
        "m: {a: 1}\n",
        "{a: {\"1\": 9}}\n",
    ),
];

#[test]
fn an_existing_keys_merge_leaves_an_empty_mapping_8183() -> Result<()> {
    for (filter, input, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

/// `-i` writes the same bytes into the file, in a block document and in each document of a stream.
#[test]
fn the_file_gets_the_empty_mapping_8183() -> Result<()> {
    for (filter, input, expected) in [
        (
            r#".m *=? {"a": {"1": 9}}"#,
            "m:\n  a: 1\n  k: 1 # c\n",
            "m:\n  a: {}\n  k: 1 # c\n",
        ),
        (
            r#".m *=? {"a": {"1": 9}}"#,
            "m: {a: null}\n---\nm: {a: [x]}\n",
            "m: {a: {}}\n---\nm: {a: {}}\n",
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
    Ok(())
}

/// `succinctly jq` has no merge flags, and its object multiply is unchanged.
#[test]
fn jq_is_unchanged_8183() -> Result<()> {
    let (stdout, code) = run_jq_stdin(r#".m * {"a": {"1": 9}}"#, r#"{"m": {"a": 1}}"#, &["-c"])?;
    assert_eq!((stdout.as_str(), code), ("{\"a\":{\"1\":9}}\n", 0));
    Ok(())
}
