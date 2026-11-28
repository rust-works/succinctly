//! #8105: under `--eval-all`, yq's `del` resolves its target over every document at once, walks
//! the matches back to front, and stops at the first one with no parent: the last document root it
//! matched is removed and every match before it is kept. `yq ea 'del(.)'` over three documents keeps
//! the first two, where succinctly deleted all of them. Every expected output was captured from yq
//! v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

/// Four one-key documents.
const FOUR: &str = "a: 1\n---\nb: 2\n---\nc: 3\n---\nd: 4\n";

/// A mapping, a sequence holding a mapping, and a string.
const MIXED: &str = "a: {x: 1}\nk: 2\n---\n[1, {b: 2}]\n---\n\"s\"\n";

/// Two flow mappings.
const FLOW: &str = "{a: 1}\n---\n{b: 2}\n";

/// (flags, filter, stdin, yq's stdout).
const ROWS: &[(&[&str], &str, &str, &str)] = &[
    // The issue's rows: the last document goes, the ones before it stay.
    (&["ea"], "del(.)", FLOW, "{a: 1}\n"),
    (&["ea"], "del(..)", FLOW, "{a: 1}\n"),
    (&["ea"], "del(.)", FOUR, "a: 1\n---\nb: 2\n---\nc: 3\n"),
    (&["ea"], "del(..)", FOUR, "a: 1\n---\nb: 2\n---\nc: 3\n"),
    (&["ea"], "del(select(di == 0))", FLOW, "{b: 2}\n"),
    // Matches after the last root in the walk are deleted first; the ones before it are kept.
    (&["ea"], "del(.a, .)", FOUR, "a: 1\n---\nb: 2\n---\nc: 3\n"),
    (&["ea"], "del(., .a)", FOUR, "{}\n---\nb: 2\n---\nc: 3\n"),
    (
        &["ea"],
        "del(.c, ., .a)",
        FOUR,
        "{}\n---\nb: 2\n---\nc: 3\n",
    ),
    (&["ea"], "del(.zz, .)", FOUR, "a: 1\n---\nb: 2\n---\nc: 3\n"),
    (
        &["ea"],
        "del(select(di == 0), .b)",
        FOUR,
        "{}\n---\nc: 3\n---\nd: 4\n",
    ),
    (
        &["ea"],
        "del(.b, select(di == 0))",
        FOUR,
        "b: 2\n---\nc: 3\n---\nd: 4\n",
    ),
    (
        &["ea"],
        "del(select(di == 1), select(di == 2))",
        FOUR,
        "a: 1\n---\nb: 2\n---\nd: 4\n",
    ),
    (
        &["ea"],
        "del(.. | select(tag == \"!!int\"), .)",
        FOUR,
        "a: 1\n---\nb: 2\n---\nc: 3\n",
    ),
    // A selection after `..`: the last document whose root matches goes, and the documents after
    // it lose their matches.
    (
        &["ea"],
        "del(.. | select(tag == \"!!map\"))",
        MIXED,
        "[1]\n---\ns\n",
    ),
    (
        &["ea"],
        "del(.. | select(tag == \"!!seq\"))",
        MIXED,
        "a: {x: 1}\nk: 2\n---\ns\n",
    ),
    (
        &["ea"],
        "del(.. | select(. == 2))",
        FOUR,
        "a: 1\n---\n{}\n---\nc: 3\n---\nd: 4\n",
    ),
    (&["ea"], "del(., .[])", MIXED, "{}\n---\n[]\n"),
    (
        &["ea"],
        "del(.[], .)",
        MIXED,
        "a: {x: 1}\nk: 2\n---\n[1, {b: 2}]\n",
    ),
    // The delete hands the rest of the pipe the documents it kept, still the whole list.
    (&["ea"], "del(.) | [.]", FOUR, "- a: 1\n- b: 2\n- c: 3\n"),
    (&["ea"], "select(di < 2) | del(.)", FOUR, "a: 1\n"),
    // Without `--eval-all` each document is a context of its own, and goes.
    (&[], "del(.)", FOUR, ""),
    (&[], "del(..)", FOUR, ""),
    (&[], "del(., .a)", FOUR, ""),
];

#[test]
fn an_eval_all_delete_removes_only_the_last_matched_document_8105() -> Result<()> {
    for (flags, filter, stdin, want) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, stdin, flags)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{flags:?} {filter:?} over {stdin:?}: {err}"
        );
    }
    Ok(())
}

fn files(contents: &[&str]) -> Result<Vec<NamedTempFile>> {
    contents
        .iter()
        .map(|text| {
            let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
            file.write_all(text.as_bytes())?;
            Ok(file)
        })
        .collect()
}

/// The documents of every file are one list: the last file's document goes.
#[test]
fn an_eval_all_delete_across_files_keeps_the_first_8105() -> Result<()> {
    let inputs = files(&["{a: 1}\n", "{b: 2}\n"])?;
    let paths: Vec<_> = inputs.iter().map(|f| f.path()).collect();
    for filter in ["del(.)", "del(..)"] {
        let (out, err, code) = run_yq_files(filter, &paths, &["ea"])?;
        assert_eq!((out.as_str(), code), ("{a: 1}\n", 0), "{filter}: {err}");
    }
    Ok(())
}

/// `ea -i` writes the one evaluation's documents to the first file and leaves the others alone, as
/// yq does.
#[test]
fn an_eval_all_inplace_delete_writes_the_kept_documents_8105() -> Result<()> {
    for (filter, want) in [
        ("del(.)", "{a: 1}\n---\nb: 2\na: 3\n---\nc: 3\n"),
        ("del(., .a)", "{}\n---\nb: 2\n---\nc: 3\n"),
        ("del(.b, .)", "{a: 1}\n---\nb: 2\na: 3\n---\nc: 3\n"),
    ] {
        let inputs = files(&["{a: 1}\n", "b: 2\na: 3\n", "c: 3\n---\na: 4\n"])?;
        let paths: Vec<_> = inputs.iter().map(|f| f.path()).collect();
        let (out, err, code) = run_yq_files(filter, &paths, &["ea", "-i"])?;
        assert_eq!((out.as_str(), code), ("", 0), "{filter}: {err}");
        let written: Vec<String> = paths
            .iter()
            .map(std::fs::read_to_string)
            .collect::<std::io::Result<_>>()?;
        assert_eq!(
            written,
            [want, "b: 2\na: 3\n", "c: 3\n---\na: 4\n"],
            "{filter}"
        );
    }
    Ok(())
}

/// A root-matching target whose matches the delete cannot place in yq's walk (`.a // .` reads the
/// whole list in yq, which then keeps every document but the first's `a`) is refused where answering
/// it document by document would remove several documents. One that removes none keeps the
/// per-document answer (`$x` is a copy of the document in yq, which keeps it).
#[test]
fn an_eval_all_delete_it_cannot_place_is_refused_8105() -> Result<()> {
    for filter in ["del(.a // .)", "del(first(..))"] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, FOUR, &["ea"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains("#8105"), "{filter}: {err}");
    }
    for filter in ["del(. as $x | $x)", "del(.a, . as $x | $x)"] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, FOUR, &["ea"])?;
        assert_eq!((out.as_str(), code), (FOUR, 0), "{filter}: {err}");
    }
    Ok(())
}

/// jq mode has no context list: `del(.)` is `null` per input, as in jq 1.7.1.
#[test]
fn jq_del_of_the_input_is_unchanged_8105() -> Result<()> {
    let (out, err, code) = run_jq_stdin_with_stderr("del(.)", "{\"a\":1}\n{\"b\":2}\n", &["-c"])?;
    assert_eq!((out.as_str(), code), ("null\nnull\n", 0), "{err}");
    Ok(())
}
