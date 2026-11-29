//! #8071: a copy into a comma of targets, or from a comma on the right, carries the source's
//! comment, quoting and anchors as yq does, in the three shapes #8062 (#8068) left out: a comma
//! nested in the comma, a literal among the targets (which names no path, so yq's write passes over
//! it), and a comma on the right side, where yq writes each result over the last. Every row is a
//! live yq v4.53.3 capture, run over a file, over stdin and with `-i`; `COMMA_COPY` carries anchors
//! and aliases (the alias pass), `PLAIN` is the same document without them.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

const COMMA_COPY: &str = "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n";
const PLAIN: &str = "m:\n  \"0x1\": five # f\n  \"01\": seven # z\n  \"1\": six # s\ns:\n  - first # t0\n  - \"second\" # t1\n";
const STYLES: &str =
    "c: 'old' # cc\ns:\n  - first # t0\n  - \"second\" # t1\nf: {a: 1} # fc\ng: [1, 2]\n";

/// Every row over a file, over stdin and in place, the plain `eval` route, which keeps comments
/// and style.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, input, want) in rows {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (out, code) = run_yq_file(filter, path, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} over {input:?}");
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{filter} over stdin {input:?}"
        );
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-i", filter, path])
            .stdin(Stdio::null())
            .output()?;
        assert!(output.status.success(), "-i {filter}");
        assert_eq!(
            std::fs::read_to_string(path)?,
            *want,
            "-i {filter} over {input:?}"
        );
    }
    Ok(())
}

/// A comma nested in a comma of targets gives every target the source's comment and quoting, as
/// the flat comma does since #8062, with spelled keys or static ones.
#[test]
fn test_nested_comma_of_targets_takes_the_source_8071() -> Result<()> {
    check(&[
        ("(.m[0x1], (.m[01], .m[1])) = .s[0]", COMMA_COPY, "m:\n  \"0x1\": first # t0\n  \"01\": &a first # t0\n  \"1\": first # t0\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n"),
        ("(.m[\"0x1\"], (.m[\"01\"], .m[\"1\"])) = .s[0]", COMMA_COPY, "m:\n  \"0x1\": first # t0\n  \"01\": &a first # t0\n  \"1\": first # t0\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n"),
        ("((.m[0x1], .m[01]), .m[1]) = .s[1]", COMMA_COPY, "m:\n  \"0x1\": \"second\" # t1\n  \"01\": &a \"second\" # t1\n  \"1\": \"second\" # t1\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n"),
        ("(.m[0x1], (.m[01], .m[1])) = .s[0]", PLAIN, "m:\n  \"0x1\": first # t0\n  \"01\": first # t0\n  \"1\": first # t0\ns:\n  - first # t0\n  - \"second\" # t1\n"),
    ])
}

/// A literal among the targets names no path: yq writes the others and passes over it, and each
/// target it writes takes the source's comment.
#[test]
fn test_literal_in_a_comma_of_targets_8071() -> Result<()> {
    check(&[
        ("(.m[0x1], 1) = .s[0]", COMMA_COPY, "m:\n  \"0x1\": first # t0\n  \"01\": &a seven # z\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n"),
        ("(1, .m[01]) = .s[1]", COMMA_COPY, "m:\n  \"0x1\": five # f\n  \"01\": &a \"second\" # t1\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n"),
        ("(.m[\"0x1\"], \"s\") = .s[0]", COMMA_COPY, "m:\n  \"0x1\": first # t0\n  \"01\": &a seven # z\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n"),
        ("(.m[0x1], null) = .s[0]", PLAIN, "m:\n  \"0x1\": first # t0\n  \"01\": seven # z\n  \"1\": six # s\ns:\n  - first # t0\n  - \"second\" # t1\n"),
        ("(.m[\"1\"], (true, .m[\"01\"])) = .s[1]", PLAIN, "m:\n  \"0x1\": five # f\n  \"01\": \"second\" # t1\n  \"1\": \"second\" # t1\ns:\n  - first # t0\n  - \"second\" # t1\n"),
    ])
}

/// A comma on the right side writes each of its results over the last, so the target ends with
/// the last one's comment and with the quoting or flow style each write in turn leaves (a write of
/// a plain string over a double-quoted one keeps the quotes), and a read of a key the document
/// lacks writes nothing.
#[test]
fn test_comma_on_the_right_side_writes_each_result_in_turn_8071() -> Result<()> {
    check(&[
        (".c = (.s[0], .s[1])", COMMA_COPY, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\nc: \"second\" # t1\n"),
        (".c = (.s[0], .s[1])", PLAIN, "m:\n  \"0x1\": five # f\n  \"01\": seven # z\n  \"1\": six # s\ns:\n  - first # t0\n  - \"second\" # t1\nc: \"second\" # t1\n"),
        (".c = (.s[1], .s[0])", PLAIN, "m:\n  \"0x1\": five # f\n  \"01\": seven # z\n  \"1\": six # s\ns:\n  - first # t0\n  - \"second\" # t1\nc: \"first\" # t0\n"),
        (".c = (.s[0], (.s[1], .m[\"1\"]))", PLAIN, "m:\n  \"0x1\": five # f\n  \"01\": seven # z\n  \"1\": six # s\ns:\n  - first # t0\n  - \"second\" # t1\nc: \"six\" # s\n"),
        (".c = (.s[0], .nope)", PLAIN, "m:\n  \"0x1\": five # f\n  \"01\": seven # z\n  \"1\": six # s\ns:\n  - first # t0\n  - \"second\" # t1\nc: first # t0\n"),
        ("(.c, .d) = (.s[0], .s[1])", PLAIN, "m:\n  \"0x1\": five # f\n  \"01\": seven # z\n  \"1\": six # s\ns:\n  - first # t0\n  - \"second\" # t1\nc: \"second\" # t1\nd: \"second\" # t1\n"),
        (".c = (.s[01], .m[0x1])", PLAIN, "m:\n  \"0x1\": five # f\n  \"01\": seven # z\n  \"1\": six # s\ns:\n  - first # t0\n  - \"second\" # t1\nc: \"five\" # f\n"),
        (".c = (.s[0], .s[1])", STYLES, "c: 'second' # t1\ns:\n  - first # t0\n  - \"second\" # t1\nf: {a: 1} # fc\ng: [1, 2]\n"),
        (".c = (.s[1], .s[0])", STYLES, "c: 'first' # t0\ns:\n  - first # t0\n  - \"second\" # t1\nf: {a: 1} # fc\ng: [1, 2]\n"),
        (".d = (.f, .g)", STYLES, "c: 'old' # cc\ns:\n  - first # t0\n  - \"second\" # t1\nf: {a: 1} # fc\ng: [1, 2]\nd: [1, 2] # fc\n"),
        (".d = (.g, .f)", STYLES, "c: 'old' # cc\ns:\n  - first # t0\n  - \"second\" # t1\nf: {a: 1} # fc\ng: [1, 2]\nd: {a: 1} # fc\n"),
        (".c = (.f, .s[1])", STYLES, "c: \"second\" # t1\ns:\n  - first # t0\n  - \"second\" # t1\nf: {a: 1} # fc\ng: [1, 2]\n"),
    ])
}

/// An index on a mapping names the key of its text, as a spelled key does, so a copy through it
/// lands on that key, alone or in a comma (`.m[1]` is `"1"`, whose own comment yq replaces).
#[test]
fn test_index_on_a_mapping_names_its_key_8071() -> Result<()> {
    check(&[
        (".m[1] = .s[0]", PLAIN, "m:\n  \"0x1\": five # f\n  \"01\": seven # z\n  \"1\": first # t0\ns:\n  - first # t0\n  - \"second\" # t1\n"),
        (".c = .m[1]", PLAIN, "m:\n  \"0x1\": five # f\n  \"01\": seven # z\n  \"1\": six # s\ns:\n  - first # t0\n  - \"second\" # t1\nc: six # s\n"),
        ("(.m[1], .m[\"0x1\"]) = .s[1]", COMMA_COPY, "m:\n  \"0x1\": \"second\" # t1\n  \"01\": &a seven # z\n  \"1\": \"second\" # t1\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n"),
        (".m[1] = .m[01]", COMMA_COPY, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  \"1\": seven # z\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *a\nq: *t\n"),
    ])
}
