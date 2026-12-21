//! #8132: under `--eval-all` a key rename (`(.m["0x1"] | key) = "q"`) ran on the owned-value
//! route, which keeps no `CommentTree`, so the document lost its comments, quoting and anchors,
//! and a quoted key such as `"0x1"` came out bare, reading back as an integer. A lone rename to a
//! string literal is now answered a document at a time where no source has an alias. Every row is
//! captured from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

/// The `COMMA_COPY` fixture of #8062 without its aliases: comments, quoted keys and anchors.
const ANCHORED: &str = "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\n";

/// Two documents, one with a flow mapping and a line comment.
const TWO_DOCS: &str = "m: {a: 1, \"0x1\": 2} # c\n---\nm:\n  \"0x1\": x # k\n  b: &y 3\n";

/// `(filter, input, flags, stdout)`: yq exits 0 with this output.
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    (
        "(.m[\"0x1\"] | key) = \"q\"",
        ANCHORED,
        &["ea"],
        "m:\n  \"q\": five # f\n  \"01\": &a seven # z\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\n",
    ),
    (
        "(.m[0x1] | key) = \"q\"",
        ANCHORED,
        &["ea"],
        "m:\n  \"q\": five # f\n  \"01\": &a seven # z\n  \"1\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\n",
    ),
    (
        "(.m[\"1\"] | key) |= \"true\"",
        ANCHORED,
        &["ea"],
        "m:\n  \"0x1\": five # f\n  \"01\": &a seven # z\n  \"true\": six # s\ns:\n  - &t first # t0\n  - \"second\" # t1\n",
    ),
    (
        "(.m[\"0x1\"] | key) = \"0x2\"",
        TWO_DOCS,
        &["ea"],
        "m: {a: 1, \"0x2\": 2} # c\n---\nm:\n  \"0x2\": x # k\n  b: &y 3\n",
    ),
    (
        "(.m[\"0x1\"] | key) = \"0x2\"",
        TWO_DOCS,
        &["ea", "-o=json", "-I=0"],
        "{\"m\":{\"a\":1,\"0x2\":2}}\n{\"m\":{\"0x2\":\"x\",\"b\":3}}\n",
    ),
    // An empty list keeps the owned-value route, which already matched yq.
    ("(.m.a | key) = \"q\"", "", &["ea"], "m:\n  q: null\n"),
];

#[test]
fn eval_all_key_rename_keeps_presentation_8132() -> Result<()> {
    for &(filter, input, flags, want) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter} {flags:?} over {input:?}"
        );
    }
    Ok(())
}

/// Each file's documents keep their own style: the flow mapping, the head comment and the
/// single-quoted key.
#[test]
fn eval_all_key_rename_over_two_files_8132() -> Result<()> {
    let mut first = NamedTempFile::new()?;
    writeln!(first, "m: {{\"0x1\": 2}} # c")?;
    let mut second = NamedTempFile::new()?;
    writeln!(second, "# top\nm:\n  'true': 1")?;
    let (stdout, stderr, code) = run_yq_files(
        "(.m[] | key) = \"1\"",
        &[first.path(), second.path()],
        &["ea"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("m: {\"1\": 2} # c\n---\n# top\nm:\n  '1': 1\n", "", 0)
    );
    Ok(())
}

/// A source with an alias keeps the owned-value route (renaming a key inside an anchored node
/// would leave the alias's copy unrenamed on the document route), so its presentation is still
/// lost, where yq keeps it (`"q": five # f`, `r: *a`).
#[test]
fn eval_all_key_rename_over_an_alias_keeps_the_list_route_8132() -> Result<()> {
    let input = format!("{ANCHORED}r: *a\nq: *t\n");
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr("(.m[\"0x1\"] | key) = \"q\"", &input, &["ea"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "m:\n  q: five\n  01: seven\n  \"1\": six\ns:\n  - first\n  - second\nr: seven\nq: first\n",
            "",
            0
        )
    );
    Ok(())
}

/// A tagged key keeps its tag on the document route, its new name quoted where yq writes it plain
/// (`!foo 7: 3`): yq reads both back as the `!foo` key `7`. `ea -i` keeps the owned-value route and
/// its earlier output, which drops the tag (#8212).
#[test]
fn eval_all_key_rename_of_a_tagged_key_8132() -> Result<()> {
    let filter = r#"(.u | key) = "7""#;
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "!foo u: 3\n", &["ea"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("!foo \"7\": 3\n", "", 0)
    );
    let mut file = NamedTempFile::new()?;
    writeln!(file, "!foo u: 3")?;
    let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["ea", "-i"])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    assert_eq!(std::fs::read_to_string(file.path())?, "\"7\": 3\n");
    Ok(())
}
