//! #8132: `--eval-all` key renames with non-string/arithmetic/pure-`|=` right sides, multi-stage
//! pipes combining renames with static navigation, literal writes or `del`, and single-file
//! `ea -i` keep comments, quoting, anchors and scalar aliases through the per-document route.
//! Multi-file `ea -i` stays on the list route and writes all results into the first file.
//! Every kept row is captured from pinned yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const ANCHORED: &str = "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  a: 1 # a\n  b: 2 # b\n";
const TWO_DOCS: &str =
    "m: {a: 1, \"0x1\": 2, b: 3} # c\n---\nm:\n  \"0x1\": x # k\n  a: &y 3 # a\n  b: 4 # b\n";
const SCALAR_ALIAS: &str =
    "s: &x \"v\" # s\nr: *x # r\nm:\n  \"0x1\": five # f\n  a: 1 # a\n  b: 2 # b\n";
const TYPED_DOC: &str = "m:\n  \"2\": quoted # q\n  1: plain # p\n  a: 2 # a\n";

/// `(filter, input, stdout)`: yq v4.53.3 exits 0 with this output.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    // Non-string literals and closed arithmetic on `=`.
    ("(.m.a | key) = 1", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  1: 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = true", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  true: 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = null", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  null: 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = 1.50", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  1.50: 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = -1", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  -1: 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = 0x2", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  0x2: 1 # a\n  b: 2 # b\n"),
    ("(.m[\"0x1\"] | key) = 5", ANCHORED, "m:\n  5: five # f\n  \"01\": &a seven # z\n  a: 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = \"0x\" + \"2\"", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  \"0x2\": 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = 1 + 2", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  3: 1 # a\n  b: 2 # b\n"),
    // Pure `|=` key filters.
    ("(.m[\"0x1\"] | key) |= . + \"_new\"", ANCHORED, "m:\n  \"0x1_new\": five # f\n  \"01\": &a seven # z\n  a: 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) |= . + \"_new\"", TWO_DOCS, "m: {a_new: 1, \"0x1\": 2, b: 3} # c\n---\nm:\n  \"0x1\": x # k\n  a_new: &y 3 # a\n  b: 4 # b\n"),
    ("(.m[] | key) |= \"pre_\" + .", TWO_DOCS, "m: {pre_a: 1, \"pre_0x1\": 2, pre_b: 3} # c\n---\nm:\n  \"pre_0x1\": x # k\n  pre_a: &y 3 # a\n  pre_b: 4 # b\n"),
    ("(.m[] | key) |= . * 2", TYPED_DOC, "m:\n  \"22\": quoted # q\n  2: plain # p\n  aa: 2 # a\n"),
    ("(.m.a | key) |= .", ANCHORED, ANCHORED),
    ("(.m.a | key) |= 7", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  7: 1 # a\n  b: 2 # b\n"),
    // Multi-stage pipes combining renames with writes, `del` and static navigation.
    ("(.m.a | key) = \"x\" | (.m.b | key) = \"y\"", TWO_DOCS, "m: {x: 1, \"0x1\": 2, y: 3} # c\n---\nm:\n  \"0x1\": x # k\n  x: &y 3 # a\n  y: 4 # b\n"),
    ("(.m.a | key) = \"x\" | (.m.x | key) |= . + \"_2\"", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  x_2: 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = \"x\" | .m.x = 9", TWO_DOCS, "m: {x: 9, \"0x1\": 2, b: 3} # c\n---\nm:\n  \"0x1\": x # k\n  x: &y 9 # a\n  b: 4 # b\n"),
    (".m.a = 9 | (.m.a | key) = \"x\"", TWO_DOCS, "m: {x: 9, \"0x1\": 2, b: 3} # c\n---\nm:\n  \"0x1\": x # k\n  x: &y 9 # a\n  b: 4 # b\n"),
    ("(.m.a | key) = \"x\" | .m.x |= 9", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  x: 9 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = \"x\" | .m.x += 1", ANCHORED, "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  x: 2 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = \"x\" | del(.m.b)", TWO_DOCS, "m: {x: 1, \"0x1\": 2} # c\n---\nm:\n  \"0x1\": x # k\n  x: &y 3 # a\n"),
    ("del(.m.b) | (.m.a | key) = \"x\"", TWO_DOCS, "m: {x: 1, \"0x1\": 2} # c\n---\nm:\n  \"0x1\": x # k\n  x: &y 3 # a\n"),
    ("(.m.a | key) = \"x\" | .m", TWO_DOCS, "{x: 1, \"0x1\": 2, b: 3} # c\n---\n\"0x1\": x # k\nx: &y 3 # a\nb: 4 # b\n"),
    (".m | (.a | key) = \"x\"", TWO_DOCS, "{x: 1, \"0x1\": 2, b: 3} # c\n---\n\"0x1\": x # k\nx: &y 3 # a\nb: 4 # b\n"),
    // Pipes and `|=` with scalar aliases.
    ("(.m.a | key) = \"x\" | (.m.b | key) = \"y\"", SCALAR_ALIAS, "s: &x \"v\" # s\nr: *x # r\nm:\n  \"0x1\": five # f\n  x: 1 # a\n  y: 2 # b\n"),
    ("(.m.a | key) = \"x\" | .s = \"w\"", SCALAR_ALIAS, "s: &x \"w\" # s\nr: *x # r\nm:\n  \"0x1\": five # f\n  x: 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = \"x\" | .s += \"w\"", SCALAR_ALIAS, "s: &x \"vw\" # s\nr: *x # r\nm:\n  \"0x1\": five # f\n  x: 1 # a\n  b: 2 # b\n"),
    ("(.m.a | key) = \"x\" | .m.s = \"w\" | .m", "m:\n  s: &x \"v\" # s\n  r: *x # r\n  a: 1 # a\n", "s: &x \"w\" # s\nr: *x # r\nx: 1 # a\n"),
    ("(.m[] | key) |= \"k_\" + .", SCALAR_ALIAS, "s: &x \"v\" # s\nr: *x # r\nm:\n  \"k_0x1\": five # f\n  k_a: 1 # a\n  k_b: 2 # b\n"),
];

#[test]
fn eval_all_key_rename_rhs_and_pipes_keep_presentation_8132() -> Result<()> {
    for &(filter, input, want) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["ea"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter} over {input:?}"
        );
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(.m.a | key) = \"x\" | .s = \"w\" | .r",
        SCALAR_ALIAS,
        &["ea", "-o=json", "-I=0"],
    )?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("\"w\"\n", "", 0));
    Ok(())
}

/// Single-file `ea -i` keeps comments, quoting, anchors and scalar aliases; an empty file works
/// as expected and a colliding-key failure (including on a later document) leaves the file intact.
#[test]
fn eval_all_single_file_inplace_key_rename_keeps_presentation_8132() -> Result<()> {
    for &(filter, input, want) in &[
        (
            "(.m[\"0x1\"] | key) = \"q\"",
            SCALAR_ALIAS,
            "s: &x \"v\" # s\nr: *x # r\nm:\n  \"q\": five # f\n  a: 1 # a\n  b: 2 # b\n",
        ),
        (
            "(.m[] | key) |= \"pre_\" + .",
            ANCHORED,
            "m:\n  \"pre_0x1\": five # f\n  \"pre_01\": &a seven # z\n  pre_a: 1 # a\n  pre_b: 2 # b\n",
        ),
        (
            "(.m.a | key) = \"x\" | (.m.b | key) = \"y\"",
            TWO_DOCS,
            "m: {x: 1, \"0x1\": 2, y: 3} # c\n---\nm:\n  \"0x1\": x # k\n  x: &y 3 # a\n  y: 4 # b\n",
        ),
        ("(.m.a | key) = \"q\"", "", "m:\n  q: null\n"),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{input}")?;
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["ea", "-i"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "", 0),
            "{filter}"
        );
        assert_eq!(std::fs::read_to_string(file.path())?, want, "{filter}");
    }
    let mut file = NamedTempFile::new()?;
    write!(file, "{TWO_DOCS}")?;
    let (_, _, code) = run_yq_files("(.m.a | key) = \"b\"", &[file.path()], &["ea", "-i"])?;
    assert_ne!(code, 0);
    assert_eq!(std::fs::read_to_string(file.path())?, TWO_DOCS);
    Ok(())
}

/// Multi-file `ea -i` stays on the list route: all evaluated documents are written into the first
/// file and later files stay untouched.
#[test]
fn eval_all_multi_file_inplace_key_rename_writes_first_file_8132() -> Result<()> {
    let mut first = NamedTempFile::new()?;
    let first_doc = "m:\n  \"0x1\": 1 # c1\n  a: 2 # a1\n";
    let second_doc = "m:\n  \"0x1\": 3 # c2\n  a: 4 # a2\n";
    write!(first, "{first_doc}")?;
    let mut second = NamedTempFile::new()?;
    write!(second, "{second_doc}")?;
    let (stdout, stderr, code) = run_yq_files(
        "(.m.a | key) = \"q\"",
        &[first.path(), second.path()],
        &["ea", "-i"],
    )?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    let written = std::fs::read_to_string(first.path())?;
    assert!(
        written.contains("q: 2") && written.contains("q: 4") && written.contains("---"),
        "{written:?}"
    );
    assert_eq!(std::fs::read_to_string(second.path())?, second_doc);
    Ok(())
}
