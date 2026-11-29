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
const STALE: &str = "a: &x 5\nc: *x # cc\n";
const CHAIN: &str = "a: &x 5\nr: *x\nm: [p, q]\no: {\"1\": 5}\n";
const DUP: &str = "m:\n  1: int # i\n  \"1\": str # s\n  01: oct # o\ns:\n  - &t first # t0\n  - \"second\" # t1\nr: *t\n";
const FOLD: &str =
    "f: !foo a # fc\np: b # pc\ni: !!str 5\nn: 7\nq: \"w\"\nfl: [1] # fl\nbl:\n  - 2\n";
const AL: &str = "m: {a: \"z\" # ma\n}\ns:\n  - &t first # t0\nr: *t # rc\n";
const NUL: &str = "a: &x 5 # ax\nb: \"q\" # bc\nr: *x\nc: old # cc\nn: ~ # nc\n";
const MULTI: &str = "a: \"1\" # a1\nb: x # b1\n---\na: 2 # a2\nb: \"y\" # b2\n";
const MAP_OVER_SEQ: &str = "a: &x 5\nm: [p, q]\no: {\"1\": *x}\n";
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

/// A comma with a literal in it leaves alias marks to the alias pass as before #8071: an absent
/// source writes nothing in yq, so the target keeps the alias it holds, and a present source that is
/// no alias replaces it.
#[test]
fn test_literal_comma_target_keeps_a_stale_alias_8071() -> Result<()> {
    check(&[
        ("(.c, 1) = .nope", STALE, "a: &x 5\nc: *x # cc\n"),
        ("(.c, .d) = .nope", STALE, "a: &x 5\nc: *x # cc\nd: null\n"),
        ("(1, .c) = .nope", STALE, "a: &x 5\nc: *x # cc\n"),
        ("(.c, 1) = .a", STALE, "a: &x 5\nc: 5 # cc\n"),
        ("(.c, 1) = 5", STALE, "a: &x 5\nc: 5 # cc\n"),
        ("(.c, 1) = .a + 0", STALE, "a: &x 5\nc: 5 # cc\n"),
    ])
}

/// An index on a mapping in an earlier stage of a chain names no node to the alias pass, which reads
/// the finished document, where a later stage may have put a mapping in place of a sequence.
#[test]
fn test_index_in_an_earlier_stage_names_no_key_to_the_alias_pass_8071() -> Result<()> {
    check(&[(
        ".m[1] = .r | .m = .o",
        CHAIN,
        "a: &x 5\nr: *x\nm: {\"1\": 5}\no: {\"1\": 5}\n",
    )])
}

/// The right side's fold carries tags, flow style, aliases and anchors as each write in turn leaves
/// them: a custom tag stays once written (`c: !foo b # pc`), a core tag goes with a change of type
/// (`c: 7`), a flow target keeps its flow and its comment under a block read, and an alias read
/// last is an alias (`c: *t # rc`) while an anchored target keeps its anchor.
#[test]
fn test_comma_on_the_right_side_folds_tags_flow_and_aliases_8071() -> Result<()> {
    check(&[
        (".c = (.f, .p)", FOLD, "f: !foo a # fc\np: b # pc\ni: !!str 5\nn: 7\nq: \"w\"\nfl: [1] # fl\nbl:\n  - 2\nc: !foo b # pc\n"),
        (".c = (.p, .f)", FOLD, "f: !foo a # fc\np: b # pc\ni: !!str 5\nn: 7\nq: \"w\"\nfl: [1] # fl\nbl:\n  - 2\nc: !foo a # fc\n"),
        (".c = (.i, .n)", FOLD, "f: !foo a # fc\np: b # pc\ni: !!str 5\nn: 7\nq: \"w\"\nfl: [1] # fl\nbl:\n  - 2\nc: 7\n"),
        (".c = (.n, .i)", FOLD, "f: !foo a # fc\np: b # pc\ni: !!str 5\nn: 7\nq: \"w\"\nfl: [1] # fl\nbl:\n  - 2\nc: !!str 5\n"),
        (".c = (.q, .n)", FOLD, "f: !foo a # fc\np: b # pc\ni: !!str 5\nn: 7\nq: \"w\"\nfl: [1] # fl\nbl:\n  - 2\nc: 7\n"),
        (".c = (.fl, .bl)", FOLD, "f: !foo a # fc\np: b # pc\ni: !!str 5\nn: 7\nq: \"w\"\nfl: [1] # fl\nbl:\n  - 2\nc: [2] # fl\n"),
        (".c = (.bl, .fl)", FOLD, "f: !foo a # fc\np: b # pc\ni: !!str 5\nn: 7\nq: \"w\"\nfl: [1] # fl\nbl:\n  - 2\nc: [1] # fl\n"),
        (".c = (.fl, .p)", FOLD, "f: !foo a # fc\np: b # pc\ni: !!str 5\nn: 7\nq: \"w\"\nfl: [1] # fl\nbl:\n  - 2\nc: b # pc\n"),
        (".c = (.m.a, .r)", AL, "m: {a: \"z\", # ma\n}\ns:\n  - &t first # t0\nr: *t # rc\nc: *t # rc\n"),
        (".c = (.r, .m.a)", AL, "m: {a: \"z\", # ma\n}\ns:\n  - &t first # t0\nr: *t # rc\nc: \"z\" # ma\n"),
        (".s[0] = (.r, .m.a)", AL, "m: {a: \"z\", # ma\n}\ns:\n  - &t \"z\" # ma\nr: *t # rc\n"),
        (".c = (.b, .r)", NUL, "a: &x 5 # ax\nb: \"q\" # bc\nr: *x\nc: *x # bc\nn: ~ # nc\n"),
        (".c = (.b, .a)", NUL, "a: &x 5 # ax\nb: \"q\" # bc\nr: *x\nc: 5 # ax\nn: ~ # nc\n"),
    ])
}

/// With a mapping that has both an integer key `1` and a string key `"1"`, `.m[1]` names the string
/// key, as in yq: the write lands on `"1"` alone and the read copies `"1"`'s node. The comment of
/// the integer key's value is a separate loss, on main too, so the rows check the lines the copy
/// owns.
#[test]
fn test_index_on_a_mapping_with_an_integer_key_8071() -> Result<()> {
    let (out, code) = run_yq_stdin(".m[1] = .s[0]", DUP, &[])?;
    assert_eq!(code, 0);
    assert!(out.contains("\n  1: int"), "{out}");
    assert!(out.contains("\n  \"1\": first # t0\n"), "{out}");
    assert!(out.contains("\n  01: oct # o\n"), "{out}");
    let (out, code) = run_yq_stdin(".c = .m[1]", DUP, &[])?;
    assert_eq!(code, 0);
    assert!(out.contains("\n  \"1\": str # s\n"), "{out}");
    assert!(out.ends_with("\nc: str # s\n"), "{out}");
    Ok(())
}

/// Over several documents `-e` folds each document's own reads. `ea` gives the values yq gives
/// (yq reads the last document's `b` into both), on the owned-value route, which keeps no comment
/// or quoting (#8132).
#[test]
fn test_comma_on_the_right_side_over_several_documents_8071() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    file.write_all(MULTI.as_bytes())?;
    let path = file.path().to_str().expect("utf-8 temp path");
    let (out, code) = run_yq_file(".c = (.a, .b)", path, &["e"])?;
    assert_eq!(
        (out.as_str(), code),
        ("a: \"1\" # a1\nb: x # b1\nc: \"x\" # b1\n---\na: 2 # a2\nb: \"y\" # b2\nc: \"y\" # b2\n", 0)
    );
    let (out, code) = run_yq_file(".c = (.a, .b)", path, &["ea"])?;
    assert_eq!(
        (out.as_str(), code),
        ("a: \"1\"\nb: x\nc: y\n---\na: 2\nb: y\nc: y\n", 0)
    );
    Ok(())
}

/// An index on a mapping names its key for the comment copy only: the alias pass reads the target
/// against the finished document as before #8071, so a write that turns `m` into a mapping keeps
/// the alias the copied mapping holds.
#[test]
fn test_index_on_a_mapping_leaves_alias_marks_as_they_were_8071() -> Result<()> {
    check(&[(
        "(.m, .m[1]) = .o",
        MAP_OVER_SEQ,
        "a: &x 5\nm: {\"1\": *x}\no: {\"1\": *x}\n",
    )])
}
