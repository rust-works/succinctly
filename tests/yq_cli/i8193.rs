//! #8193: a merge with the `?` flag (existing keys only) reaches aliases and `<<` merge keys as
//! yq does. An alias node is neither a mapping nor a sequence to yq's merge, so a mapping merged
//! over it (or a sequence under `d`) leaves the empty shell `?` leaves over a scalar, where the
//! merge here walked the anchor's resolved mapping; under `n`, and under `+` for a sequence, the
//! alias is kept and what lies below it is merged into the anchor's node, which every alias of it
//! shows. A key only a `<<` merge brings into a mapping is not one of its keys, so `?` creates none
//! there. Every row was captured from yq v4.53.3.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_stdin};

const ISSUE: &str = "x: &x\n  b: 9\nm:\n  a: *x\n  k: 1\n";

/// Aliases in a sequence and below a mapping.
const ALIASES: &str = "x: &x\n  b: 9\nm:\n  l:\n    - 1\n    - p: *x\n    - *x\n  a:\n    p: *x\n";

/// The same, and a mapping with a `<<` merge key.
const NODES: &str = "x: &x\n  b: 9\nm:\n  l:\n    - 1\n    - p: *x\n    - *x\n  a:\n    p: *x\n  c:\n    <<: *x\n    d: 1\n";

/// Anchors holding nulls, aliased twice.
const NULLS: &str =
    "x: &x\n  b: null\n  c: {d: 1}\ns: &s [1, null, {z: 0}]\nm:\n  a: *x\n  q: *s\n  r: *s\n";

/// `(filter, input, yq's output)`.
const ROWS: &[(&str, &str, &str)] = &[
    // The issue's row: the alias takes the shell, whatever the anchor's mapping holds.
    (
        r#".m *=? {"a": {"b": {"c": 2}}}"#,
        ISSUE,
        "x: &x\n  b: 9\nm:\n  a: {}\n  k: 1\n",
    ),
    (
        r#".m *=? {"a": {"z": 1}}"#,
        ISSUE,
        "x: &x\n  b: 9\nm:\n  a: {}\n  k: 1\n",
    ),
    (
        r#".m *=? {"a": {}}"#,
        ISSUE,
        "x: &x\n  b: 9\nm:\n  a: {}\n  k: 1\n",
    ),
    (
        r#". *=? {"m": {"a": {"b": 5}, "k": 2}}"#,
        ISSUE,
        "x: &x\n  b: 9\nm:\n  a: {}\n  k: 2\n",
    ),
    // Under `n` the alias is kept; a scalar or a sequence without `d` is written over it.
    (
        r#".m *=?n {"a": {"b": {"c": 2}}}"#,
        ISSUE,
        "x: &x\n  b: 9\nm:\n  a: *x\n  k: 1\n",
    ),
    (
        r#".m *=? {"a": 5}"#,
        ISSUE,
        "x: &x\n  b: 9\nm:\n  a: 5\n  k: 1\n",
    ),
    (
        r#".m *=? {"a": null}"#,
        ISSUE,
        "x: &x\n  b: 9\nm:\n  a: null\n  k: 1\n",
    ),
    // In a sequence under `d`, and below a mapping the merge walks into.
    (
        r#".m *=?d {"l": [5, {"p": {"z": 1}}, {"z": 1}]}"#,
        ALIASES,
        "x: &x\n  b: 9\nm:\n  l:\n    - 5\n    - p: {}\n    - {}\n  a:\n    p: *x\n",
    ),
    (
        r#".m *=?dn {"l": [5, {"p": {"z": 1}}, {"z": 1}]}"#,
        ALIASES,
        "x: &x\n  b: 9\nm:\n  l:\n    - 1\n    - p: *x\n    - *x\n  a:\n    p: *x\n",
    ),
    (
        r#".m *=? {"a": {"p": {"z": 1}}}"#,
        ALIASES,
        "x: &x\n  b: 9\nm:\n  l:\n    - 1\n    - p: *x\n    - *x\n  a:\n    p: {}\n",
    ),
    (
        r#".m *=?+ {"a": {"p": [1]}}"#,
        ALIASES,
        "x: &x\n  b: 9\nm:\n  l:\n    - 1\n    - p: *x\n    - *x\n  a:\n    p: *x\n",
    ),
    (
        r#".m *=? {"a": {"p": 3}}"#,
        ALIASES,
        "x: &x\n  b: 9\nm:\n  l:\n    - 1\n    - p: *x\n    - *x\n  a:\n    p: 3\n",
    ),
    // What lies below a kept alias is merged into the anchor's node.
    (
        r#".m *=?n {"a": {"b": {"c": 2}, "c": {"d": 5, "e": 1}}}"#,
        NULLS,
        "x: &x\n  b: {}\n  c: {d: 1}\ns: &s [1, null, {z: 0}]\nm:\n  a: *x\n  q: *s\n  r: *s\n",
    ),
    (
        r#".m *=?dn {"q": [5, 6, {"z": 1, "y": 1}]}"#,
        NULLS,
        "x: &x\n  b: null\n  c: {d: 1}\ns: &s [1, 6, {z: 0}]\nm:\n  a: *x\n  q: *s\n  r: *s\n",
    ),
    (
        r#".m *=?d+ {"q": [{"z": 1}, 7, {"z": 2}]}"#,
        NULLS,
        "x: &x\n  b: null\n  c: {d: 1}\ns: &s [{}, 7, {z: 2}]\nm:\n  a: *x\n  q: *s\n  r: *s\n",
    ),
    (
        r#".m *=?+ {"q": [5]}"#,
        NULLS,
        "x: &x\n  b: null\n  c: {d: 1}\ns: &s [1, null, {z: 0}]\nm:\n  a: *x\n  q: *s\n  r: *s\n",
    ),
];

/// yq merges into a copy of each target, whose aliases still name the nodes they named: a write
/// through a kept alias reaches an anchor outside the target, the target itself included, and
/// none below it or below a target written before (that one is printed as the copy).
#[test]
fn a_write_through_reaches_an_anchor_outside_the_targets_8193() -> Result<()> {
    let outside = "x: &x\n  b: null\nm:\n  a: *x\n";
    let below = "m:\n  p: &x\n    b: null\nk:\n  a: *x\n";
    let kinds = "x: &x\n  b: 9\ns: &s [1, 2]\nm:\n  q: *s\n";
    for (filter, input, expected) in [
        (
            r#".[] *=?n {"a": {"b": 1}}"#,
            outside,
            "x: &x\n  b: 1\nm:\n  a: *x\n",
        ),
        (
            r#". *=?n {"m": {"a": {"b": 1}}}"#,
            outside,
            "x: &x\n  b: null\nm:\n  a: *x\n",
        ),
        (
            r#".[] *=?n {"a": {"b": 1}}"#,
            below,
            "m:\n  p: &x\n    b: null\nk:\n  a: *x\n",
        ),
        (
            r#"(.k, .m) *=?n {"a": {"b": 1}}"#,
            below,
            "m:\n  p: &x\n    b: 1\nk:\n  a: *x\n",
        ),
        (
            r#". *=?dn {"m": {"q": [{"z": 1}, 7, {"z": 2}]}}"#,
            kinds,
            "x: &x\n  b: 9\ns: &s [1, 2]\nm:\n  q: *s\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn an_alias_takes_the_shell_of_an_existing_keys_merge_8193() -> Result<()> {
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

/// A key only the `<<` merge brings in is not created; an overriding key is merged. Read as JSON,
/// since the mapping is printed with its merge expanded here (and as the whole document: a read
/// stage after the write installs no alias table, so it keeps the earlier answer).
#[test]
fn a_merged_member_is_no_key_of_the_mapping_8193() -> Result<()> {
    let both = "x: &x\n  b: 9\ny: &y\n  b: 8\n  p: 1\nm:\n  <<: [*x, *y]\n  p: 2\n";
    for (filter, input, expected) in [
        (
            r#".m *=? {"a": {"p": {"z": 1}}, "c": {"b": {"z": 1}, "d": 2}}"#,
            NODES,
            "{\"x\":{\"b\":9},\"m\":{\"l\":[1,{\"p\":{\"b\":9}},{\"b\":9}],\"a\":{\"p\":{}},\"c\":{\"b\":9,\"d\":2}}}\n",
        ),
        (
            r#".m *=?n {"c": {"b": null, "d": 2}}"#,
            NODES,
            "{\"x\":{\"b\":9},\"m\":{\"l\":[1,{\"p\":{\"b\":9}},{\"b\":9}],\"a\":{\"p\":{\"b\":9}},\"c\":{\"b\":9,\"d\":1}}}\n",
        ),
        (
            r#". *=? {"m": {"b": {"z": 1}, "p": {"z": 1}}}"#,
            both,
            "{\"x\":{\"b\":9},\"y\":{\"b\":8,\"p\":1},\"m\":{\"b\":9,\"p\":{}}}\n",
        ),
        (
            r#".m *=?c {"b": 1, "p": 3}"#,
            both,
            "{\"x\":{\"b\":9},\"y\":{\"b\":8,\"p\":1},\"m\":{\"b\":9,\"p\":3}}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &["-o", "json", "-I", "0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

/// `-i` writes the same bytes into the file, in each document of a stream.
#[test]
fn the_file_gets_the_shell_8193() -> Result<()> {
    for (filter, input, expected) in [
        (
            r#".m *=? {"a": {"b": {"c": 2}}}"#,
            "x: &x\n  b: 9 # nine\nm:\n  a: *x # alias\n  k: 1\n",
            "x: &x\n  b: 9 # nine\nm:\n  a: {} # alias\n  k: 1\n",
        ),
        (
            r#".m *=? {"a": {"z": 1}}"#,
            "x: &x\n  b: 9\nm:\n  a: *x\n---\ny: &y {b: 1}\nm:\n  a: *y\n  k: 2\n",
            "x: &x\n  b: 9\nm:\n  a: {}\n---\ny: &y {b: 1}\nm:\n  a: {}\n  k: 2\n",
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
fn jq_is_unchanged_8193() -> Result<()> {
    let (stdout, code) = run_jq_stdin(
        r#".m * {"a": {"z": 1}}"#,
        r#"{"m": {"a": {"b": 9}}}"#,
        &["-c"],
    )?;
    assert_eq!((stdout.as_str(), code), ("{\"a\":{\"b\":9,\"z\":1}}\n", 0));
    Ok(())
}
