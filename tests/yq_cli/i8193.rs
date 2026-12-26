//! #8193: a merge with the `?` flag (existing keys only) reaches aliases and `<<` merge keys as
//! yq does, in the filter's first write over the document as read, with one target and one right
//! side. An alias node is neither a mapping nor a sequence to yq's merge, so a mapping merged over it
//! (or a sequence under `d`) leaves the empty shell `?` leaves over a scalar, where the merge here
//! walked the anchor's resolved mapping. A key only a `<<` merge brings into a mapping is not one of
//! its keys, so `?` creates none there. Every other shape keeps its earlier answer, which is yq's in
//! the rows pinned below. Every row was captured from yq v4.53.3.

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
    // Under `n` the alias is kept, as before; a scalar or `null` is written over it.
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
        r#".m *=? {"a": {"p": 3}}"#,
        ALIASES,
        "x: &x\n  b: 9\nm:\n  l:\n    - 1\n    - p: *x\n    - *x\n  a:\n    p: 3\n",
    ),
];

/// A merge after an earlier write, or over several targets, keeps its earlier answer: yq merges into copies an earlier write made there, which the document's
/// positions do not follow. These rows are yq's answer too.
#[test]
fn a_later_or_shared_merge_keeps_its_earlier_answer_8193() -> Result<()> {
    for (filter, input, expected) in [
        (
            r#".m.a = {"b": null} | .m *=?d {"a": {"b": {"b": {"c": 2}}}}"#,
            "x: &x !!map {b: null}\nm: {a: *x}\ns: &s !!seq [null]\nn: {q: *s}\n",
            "x: &x !!map {b: null}\nm: {a: {b: {}}}\ns: &s !!seq [null]\nn: {q: *s}\n",
        ),
        (
            r#".m.a = .x | .m *=?d {"a": {"b": {"c": 1}}, "p": {"c": {"d": 3}}}"#,
            "x: &x {b: null}\nm: {a: *x, b: *x}\n",
            "x: &x {b: null}\nm: {a: {b: {}}, b: *x}\n",
        ),
        (
            r#".m.a = .x | .m *=?c {"c": {"b": 5}, "a": {"b": 6}}"#,
            "x: &x {b: null}\nm: {a: *x}\nn: {a: *x}\n",
            "x: &x {b: null}\nm: {a: {b: 6}}\nn: {a: *x}\n",
        ),
        (
            r#".m.a = {"b": null} | (.m, .) *=? {"c": {"b": 5}, "a": {"b": 6}}"#,
            "x: &x {b: null}\nm: {a: *x, b: *x}\n",
            "x: &x {b: null}\nm: {a: {b: 6}, b: *x}\n",
        ),
        (
            r#"(., .m) *=? {"a": {"p": {"b": 1}}}"#,
            "x: &x {b: null}\nm: {a: *x}\nn: {a: *x}\n",
            "x: &x {b: null}\nm: {a: *x}\nn: {a: *x}\n",
        ),
        (
            r#"(., .m) *=? {"q": {"c": 1, "d": {"e": 2}}, "a": {"y": {"c": 3}}}"#,
            "m:\n  p: &x {b: null, c: {d: null}}\n  a: *x\n  q: {r: *x}\nk: {a: *x}\n",
            "m:\n  p: &x {b: null, c: {d: null}}\n  a: *x\n  q: {r: *x}\nk: {a: *x}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} over {input:?}"
        );
    }
    // `-i` writes the same into the file.
    for (filter, input, expected) in [
        (
            r#".m.a = .x | .m *=?d {"a": {"b": {"c": 1}}, "p": {"c": {"d": 3}}}"#,
            "x: &x {b: null}\nm: {a: *x, b: *x}\n",
            "x: &x {b: null}\nm: {a: {b: {}}, b: *x}\n",
        ),
        (
            r#".m.a = {"b": null} | (.m, .k) *=? {"a": {"b": {"c": {"d": 2}}}}"#,
            "l: [&x {b: null}, 2]\nm: {a: *x}\nn: {a: *x, l: [*x]}\n",
            "l: [&x {b: null}, 2]\nm: {a: {b: {}}}\nn: {a: *x, l: [*x]}\nk: {}\n",
        ),
    ] {
        assert_eq!(write_in_place(filter, input)?, expected, "-i {filter}");
    }
    Ok(())
}

/// The file `succinctly yq -i FILTER` leaves, starting from `input`.
fn write_in_place(filter: &str, input: &str) -> Result<String> {
    let mut file = NamedTempFile::new()?;
    write!(file, "{input}")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", filter])
        .arg(file.path())
        .stdin(Stdio::null())
        .output()?;
    assert!(output.status.success(), "-i {filter}");
    Ok(std::fs::read_to_string(file.path())?)
}

/// The edges of where the alias table is read (#8193).
#[test]
fn the_edges_of_the_alias_rule_8193() -> Result<()> {
    for (filter, input, expected) in [
        // A sequence merged over an alias under `d` takes the shell of each item.
        (
            r#".m *=?d {"a": [{"z": 1}]}"#,
            ISSUE,
            "x: &x\n  b: 9\nm:\n  a:\n    - {}\n  k: 1\n",
        ),
        // A key the mapping lacks is not created, beside one that takes the shell.
        (
            r#".m *=? {"zz": 1, "a": {"b": 2}}"#,
            ISSUE,
            "x: &x\n  b: 9\nm:\n  a: {}\n  k: 1\n",
        ),
        // A target the merge creates: the document is no longer the one read, as yq writes too.
        (
            r#".zz *=? {"a": {"b": 1}}"#,
            ISSUE,
            "x: &x\n  b: 9\nm:\n  a: *x\n  k: 1\nzz: {}\n",
        ),
        // `+` with a sequence on an absent key matches yq (`a: {}`); a collision with a
        // non-sequence, non-null key raises below.
        (
            r#".m *=?+ {"a": {"b": 1}, "q": [5]}"#,
            ISSUE,
            "x: &x\n  b: 9\nm:\n  a: {}\n  k: 1\n",
        ),
        // A target that is itself an alias keeps the earlier answer; yq raises
        // `cannot multiply  with !!map`.
        (
            r#".m.a *=? {"b": {"c": 2}}"#,
            ISSUE,
            "x: &x\n  b: 9\nm:\n  a:\n    b: {}\n  k: 1\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} over {input:?}"
        );
    }
    let (stdout, stderr, code) =
        crate::run_yq_stdin_with_stderr(r#".m *=?+ {"a": {"b": 1}, "k": [5]}"#, ISSUE, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    assert!(
        stderr.contains("!!seq (k) cannot be added to a !!int"),
        "{stderr}"
    );
    // A merged member inside a sequence item under `d` is not created either (read as JSON, the
    // merge being printed expanded here).
    let (stdout, code) = run_yq_stdin(
        r#".m *=?d {"l": [{"b": 5, "c": 2}]}"#,
        "x: &x\n  b: 9\nm:\n  l:\n    - <<: *x\n      c: 1\n",
        &["-o", "json", "-I", "0"],
    )?;
    assert_eq!(
        (stdout.as_str(), code),
        ("{\"x\":{\"b\":9},\"m\":{\"l\":[{\"b\":9,\"c\":2}]}}\n", 0)
    );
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
        assert_eq!(write_in_place(filter, input)?, expected, "-i {filter}");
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
