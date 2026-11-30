//! #8013: yq's `omit` on a sequence compares each index with the item's own decimal text
//! (`strconv.Itoa`), so an index spelled any other way (`0x0`, `01`, `-0`, a document's `+1`)
//! removes nothing. Every row is a live yq v4.53.3 capture.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I0"];

#[test]
fn a_filter_literal_index_matches_only_in_plain_decimal_8013() -> Result<()> {
    for (filter, expected) in [
        (".s | omit([0])", "[\"b\",\"c\"]\n"),
        (".s | omit([0x0])", "[\"a\",\"b\",\"c\"]\n"),
        (".s | omit([1, 0x2])", "[\"a\",\"c\"]\n"),
        (".s | omit([01])", "[\"a\",\"b\",\"c\"]\n"),
        (".s | omit([-0, 0])", "[\"b\",\"c\"]\n"),
        (".s | omit([1 + 0])", "[\"a\",\"c\"]\n"),
    ] {
        let got = run_yq_stdin(filter, "s: [a, b, c]\n", JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_document_index_matches_only_in_plain_decimal_8013() -> Result<()> {
    let doc = "s: [a, b, c]\ni: [0x0, 01, +1, 2]\nj: [!foo 1, 0]\n";
    for (filter, expected) in [
        (".i as $i | .s | omit($i)", "[\"a\",\"b\"]\n"),
        // A custom tag on a plain `1` is still an integer to yq, so it removes.
        (".j as $i | .s | omit($i)", "[\"c\"]\n"),
        (".i[0] as $k | .s | omit([$k, 1])", "[\"a\",\"c\"]\n"),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// The YAML route that keeps each kept item's comments (#6906) uses the same rule.
#[test]
fn the_comment_keeping_route_matches_the_same_way_8013() -> Result<()> {
    let doc = "s:\n  - a # ca\n  - b # cb\n  - c\n";
    for (filter, expected) in [
        (".s | omit([0x0])", "- a # ca\n- b # cb\n- c\n"),
        (".s | omit([1, 0x2])", "- a # ca\n- c\n"),
        (".s | omit([01, 2])", "- a # ca\n- b # cb\n"),
        (".s | omit([-0, 0])", "- b # cb\n- c\n"),
        (".s |= omit([0x1])", "s:\n  - a # ca\n  - b # cb\n  - c\n"),
    ] {
        let got = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn in_place_over_several_documents_8013() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    write!(file, "s: [a, b, c] # keep\n---\ns: [x, y]\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", ".s |= omit([0x1, 0])"])
        .arg(file.path())
        .stdin(Stdio::null())
        .output()?;
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "s: [b, c] # keep\n---\ns: [y]\n"
    );
    Ok(())
}

/// A mapping key spelled `0x0` is untouched by this change: a string key still names it.
#[test]
fn a_mapping_is_unchanged_8013() -> Result<()> {
    let got = run_yq_stdin(".m | omit([\"0x0\"])", "m: {0: a, 0x0: c, 01: d}\n", JSON)?;
    assert_eq!(
        got,
        ("{\"0\":\"a\",\"0x0\":\"c\",\"01\":\"d\"}\n".to_string(), 0)
    );
    Ok(())
}
