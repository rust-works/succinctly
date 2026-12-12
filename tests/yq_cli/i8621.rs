//! A write through a metadata selection to a key that is not there creates the key (#8621). The
//! missing key had an empty `path`, which as a write target is the root: the write replaced the
//! document, and `del()` emptied it. Expected output is from yq v4.53.3.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "z: 0\nm: 2\nx: {p: 1}\ns: [a, {q: 2}]\n";

fn check(filter: &str, expected: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!((out.trim_end(), code), (expected, 0), "{filter}");
    Ok(())
}

#[test]
fn assigning_a_missing_key_creates_it() -> Result<()> {
    let created = r#"{"z":0,"m":2,"x":{"p":1},"s":["a",{"q":2}],"hit":9}"#;
    check("(select(line == 1) | .hit) = 9", created)?;
    check("(select(true) | .hit) |= 9", created)?;
    check("select(true) | .hit = 9", created)?;
    check("with(select(line == 1) | .hit; . = 9)", created)?;
    check(
        "(.x | select(true) | .hit) = 9",
        r#"{"z":0,"m":2,"x":{"p":1,"hit":9},"s":["a",{"q":2}]}"#,
    )?;
    check(
        "(select(line == 1) | .s[-1].hit) = 9",
        r#"{"z":0,"m":2,"x":{"p":1},"s":["a",{"q":2,"hit":9}]}"#,
    )?;
    check(
        r#"(.. | select(kind == "map") | .nokey) = 9"#,
        r#"{"z":0,"m":2,"x":{"p":1,"nokey":9},"s":["a",{"q":2,"nokey":9}],"nokey":9}"#,
    )
}

#[test]
fn deleting_a_missing_key_removes_nothing() -> Result<()> {
    let unchanged = r#"{"z":0,"m":2,"x":{"p":1},"s":["a",{"q":2}]}"#;
    check("del(select(line == 1) | .hit)", unchanged)?;
    check("del(.nokey | select(true))", unchanged)?;
    check(r#"del(.. | select(kind == "map") | .nokey)"#, unchanged)?;
    check(
        r#"del(.. | select(kind == "map") | .x.p)"#,
        r#"{"z":0,"m":2,"x":{},"s":["a",{"q":2}]}"#,
    )
}

/// yq creates `hit` and `m` for these. The selection is of a node that is not there, so there is
/// no path to write to: a refusal, never a replaced document.
#[test]
fn a_selected_missing_node_is_refused() -> Result<()> {
    for filter in [
        r#"(.nokey | select(style == "")) = 9"#,
        "(select(line == 1) | (.hit, .m)) = 9",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert!(err.contains("missing node"), "{filter}: {err}");
    }
    Ok(())
}

/// `..` reports a wrong path for the value of a merge key, so only the paths that name a node are
/// used: nothing is written to the top level.
#[test]
fn a_selection_over_a_merge_key_keeps_its_paths() -> Result<()> {
    let doc = "defaults: &def\n  timeout: 30\nprod:\n  <<: *def\n  host: a\n";
    let (out, code) = run_yq_stdin(
        r#"(.. | select(alias == "def") | .timeout) = 60"#,
        doc,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(
        (out.trim_end(), code),
        (
            r#"{"defaults":{"timeout":60},"prod":{"timeout":60,"host":"a"}}"#,
            0
        )
    );
    // #8623: a selection that reads no node metadata keeps the position of the node it passes on,
    // so the missing key has a path of its own and the write is the one `(.. | .nokey) = 9` makes,
    // which expands the merge key where yq keeps it (with #8482 matching yq's expanded key order:
    // `timeout`, `nokey`, `host`).
    let expanded = "defaults: &def\n  timeout: 30\n  nokey: 9\nprod:\n  timeout: 30\n  nokey: 9\n  host: a\nnokey: 9\n";
    for filter in [
        r#"(.. | select(kind == "map") | .nokey) = 9"#,
        "(.. | .nokey) = 9",
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expanded, 0), "{filter}");
    }
    Ok(())
}

/// A comma with one member that can answer its input does not make a missing key the root.
#[test]
fn a_comma_holding_a_missing_key_never_replaces_the_document() -> Result<()> {
    let target = r#".. | select(kind == "map") | (.nokey, select(false))"#;
    let (out, _, code) = run_yq_stdin_with_stderr(&format!("({target}) = 9"), DOC, &[])?;
    assert_eq!((out.as_str(), code), ("", 1));
    check(
        &format!("del({target})"),
        r#"{"z":0,"m":2,"x":{"p":1},"s":["a",{"q":2}]}"#,
    )
}

/// A comma that mixes a key with the document still writes the document.
#[test]
fn a_comma_that_answers_the_root_is_not_a_missing_node() -> Result<()> {
    check(
        r#"with((., .x) | select(kind == "map"); .t = 1)"#,
        r#"{"z":0,"m":2,"x":{"p":1,"t":1},"s":["a",{"q":2}],"t":1}"#,
    )?;
    check(
        r#"with(((.x | .p), .) | select(kind == "map"); .t = 1)"#,
        r#"{"z":0,"m":2,"x":{"p":1},"s":["a",{"q":2}],"t":1}"#,
    )?;
    check(
        "(select(line == 1) | .hit?) = 9",
        r#"{"z":0,"m":2,"x":{"p":1},"s":["a",{"q":2}],"hit":9}"#,
    )?;
    check(
        r#"((.x, .) | select(kind == "map") | .t) = 1"#,
        r#"{"z":0,"m":2,"x":{"p":1,"t":1},"s":["a",{"q":2}],"t":1}"#,
    )
}

/// Past 32 ways through its commas a target that answers the root is refused (yq writes it).
#[test]
fn a_very_wide_comma_is_refused() -> Result<()> {
    let filter = "((., .m, .m, .m, .m, .m) | (., .x, ., ., ., ., .) | select(line == 1)) = 9";
    let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
    assert_eq!((out.as_str(), code), ("", 1));
    assert!(err.contains("missing node"), "{err}");
    Ok(())
}
