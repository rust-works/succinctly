//! #8105: under `--eval-all`, yq's `del` resolves its target over every document at once, walks
//! the matches back to front, and stops at the first one with no parent: a document root it matched
//! last is removed and every match before it is kept. `yq ea 'del(.)'` over four documents keeps
//! the first three, where succinctly deleted all of them. Every expected output was captured from
//! yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

/// Four one-key documents.
const FOUR: &str = "a: 1\n---\nb: 2\n---\nc: 3\n---\nd: 4\n";

/// A mapping, a sequence and a string, each in block style.
const MIXED: &str = "a:\n  x: 1\nk: 2\n---\n- 1\n- b: 2\n---\ns\n";

/// (flags, filter, stdin, yq's stdout).
const ROWS: &[(&[&str], &str, &str, &str)] = &[
    // The issue's rows: the last document goes, the ones before it stay.
    (&["ea"], "del(.)", FOUR, "a: 1\n---\nb: 2\n---\nc: 3\n"),
    (&["ea"], "del(..)", FOUR, "a: 1\n---\nb: 2\n---\nc: 3\n"),
    // A group inside a chain is the same chain.
    (
        &["ea"],
        "del(. | (.))",
        FOUR,
        "a: 1\n---\nb: 2\n---\nc: 3\n",
    ),
    (
        &["ea"],
        "del((.) | ..)",
        FOUR,
        "a: 1\n---\nb: 2\n---\nc: 3\n",
    ),
    (&["ea"], "del(((.)))", FOUR, "a: 1\n---\nb: 2\n---\nc: 3\n"),
    (
        &["ea"],
        "del(.)",
        MIXED,
        "a:\n  x: 1\nk: 2\n---\n- 1\n- b: 2\n",
    ),
    (
        &["ea"],
        "del(..)",
        MIXED,
        "a:\n  x: 1\nk: 2\n---\n- 1\n- b: 2\n",
    ),
    (
        &["ea"],
        "del(select(di == 0))",
        FOUR,
        "b: 2\n---\nc: 3\n---\nd: 4\n",
    ),
    // A union is branch-major over the list, so the walk meets its last branch's matches first.
    (&["ea"], "del(., ..)", FOUR, "a: 1\n---\nb: 2\n---\nc: 3\n"),
    (&["ea"], "del(1, .)", FOUR, "a: 1\n---\nb: 2\n---\nc: 3\n"),
    (
        &["ea"],
        "del(null, .)",
        FOUR,
        "a: 1\n---\nb: 2\n---\nc: 3\n",
    ),
    // A literal has no parent either: the walk stops at it and removes no document.
    (&["ea"], "del(., 1)", FOUR, FOUR),
    (&["ea"], "del(\"x\")", FOUR, FOUR),
    // A trailing `---` is an empty document of its own, and the one that goes.
    (
        &["ea"],
        "del(.)",
        "k: 1\n---\nj: 2\n---\n",
        "k: 1\n---\nj: 2\n",
    ),
    // The walk removes every entry of the last document: a union can hold one twice.
    (
        &["ea"],
        "(., select(di == 0)) | del(.)",
        "a: 1\n---\nb: 2\n---\nc: 3\n",
        "b: 2\n---\nc: 3\n",
    ),
    (
        &["ea"],
        "(., ., .) | del(.)",
        "a: 1\n---\nb: 2\n---\nc: 3\n",
        "a: 1\n---\nb: 2\n---\na: 1\n---\nb: 2\n",
    ),
    // The delete hands the rest of the pipe the documents it kept, still the whole list.
    (&["ea"], "del(.) | [.]", FOUR, "- a: 1\n- b: 2\n- c: 3\n"),
    (&["ea"], "del(.) | del(.)", FOUR, "a: 1\n---\nb: 2\n"),
    (&["ea"], "select(di < 2) | del(.)", FOUR, "a: 1\n"),
    (
        &["ea"],
        ".a = 1 | del(.)",
        FOUR,
        "a: 1\n---\nb: 2\na: 1\n---\nc: 3\na: 1\n",
    ),
    // Without `--eval-all` each document is a context of its own, and goes.
    (&[], "del(.)", FOUR, ""),
    (&[], "del(..)", FOUR, ""),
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
    let inputs = files(&["a: 1\n", "b: 2\n"])?;
    let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
    for filter in ["del(.)", "del(..)"] {
        let (out, err, code) = run_yq_files(filter, &paths, &["ea"])?;
        assert_eq!((out.as_str(), code), ("a: 1\n", 0), "{filter}: {err}");
    }
    Ok(())
}

/// A comment-only file after the first is no document in yq, so `del(.)` removes `a: 1`; succinctly
/// reads it as a `null` document, and the delete keeps the per-document answer there.
#[test]
fn an_eval_all_delete_before_a_comment_only_file_removes_the_document_8105() -> Result<()> {
    for (contents, filter) in [
        (&["a: 1\n", "# c\n"][..], "del(.)"),
        (&["a: 1\n", "# c\n"][..], ".a = 1 | del(.)"),
        (&["# c\n", "# c\n"][..], ".a = 1 | del(.)"),
    ] {
        let inputs = files(contents)?;
        let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
        let (out, err, code) = run_yq_files(filter, &paths, &["ea"])?;
        assert_eq!((out.as_str(), code), ("", 0), "{filter}: {err}");
    }
    Ok(())
}

/// A known limitation (#8127): a comment-only file between two others is a `null` document here and
/// no document in yq, which prints only `a: 1`; the walk removes the last file's document and keeps
/// that `null`.
#[test]
fn an_eval_all_delete_keeps_a_comment_only_file_between_two_8105() -> Result<()> {
    let inputs = files(&["a: 1\n", "# c\n", "b: 2\n"])?;
    let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
    let (out, err, code) = run_yq_files("del(.)", &paths, &["ea"])?;
    assert_eq!((out.as_str(), code), ("a: 1\n---\nnull\n", 0), "{err}");
    Ok(())
}

/// A rebuilt entry beside the document's own (`sort` makes a new node in yq) keeps the
/// per-document answer rather than guess which entries are the removed node: yq v4.53.3 prints
/// `[2, 1]`, `[4, 3]` and `[1, 2]`; main and this route print nothing. Removing every entry of the
/// last document here would drop `[4, 3]` and keep the rest.
#[test]
fn an_eval_all_delete_beside_a_rebuilt_entry_keeps_the_per_document_answer_8105() -> Result<()> {
    for filter in ["(., sort) | del(.)", "(sort, .) | del(.)"] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "[2, 1]\n---\n[4, 3]\n", &["ea"])?;
        assert_eq!((out.as_str(), code), ("", 0), "{filter}: {err}");
    }
    Ok(())
}

/// `ea -i` writes the one evaluation's documents to the first file and leaves the others alone, as
/// yq does.
#[test]
fn an_eval_all_inplace_delete_writes_the_kept_documents_8105() -> Result<()> {
    for filter in ["del(.)", "del(1, .)"] {
        let inputs = files(&["a: 1\n", "b: 2\na: 3\n", "c: 3\n---\na: 4\n"])?;
        let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
        let (out, err, code) = run_yq_files(filter, &paths, &["ea", "-i"])?;
        assert_eq!((out.as_str(), code), ("", 0), "{filter}: {err}");
        let written: Vec<String> = paths
            .iter()
            .map(std::fs::read_to_string)
            .collect::<std::io::Result<_>>()?;
        assert_eq!(
            written,
            [
                "a: 1\n---\nb: 2\na: 3\n---\nc: 3\n",
                "b: 2\na: 3\n",
                "c: 3\n---\na: 4\n"
            ],
            "{filter}"
        );
    }
    Ok(())
}

/// A known limitation: the kept documents go through the `--eval-all` owned-value route (#4380),
/// which writes no comment, anchor or flow style. yq v4.53.3 writes
/// `# lead\nx: &a {p: 1} # tail\ny: *a\nz: [1, 2]\n` here; the values are the same.
#[test]
fn an_eval_all_inplace_delete_drops_the_kept_presentation_8105() -> Result<()> {
    let inputs = files(&["# lead\nx: &a {p: 1}  # tail\ny: *a\nz: [1, 2]\n---\nq: 1\n"])?;
    let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
    let (out, err, code) = run_yq_files("del(.)", &paths, &["ea", "-i"])?;
    assert_eq!((out.as_str(), code), ("", 0), "{err}");
    assert_eq!(
        std::fs::read_to_string(paths[0])?,
        "x:\n  p: 1\ny:\n  p: 1\nz:\n  - 1\n  - 2\n"
    );
    Ok(())
}

/// A target with a branch that steps down keeps the per-document answer. yq resolves `.[-1]` on
/// the `~` document and fails, so `ea -i` writes nothing; so does succinctly.
#[test]
fn an_eval_all_delete_that_steps_down_keeps_the_per_document_answer_8105() -> Result<()> {
    for (text, filter) in [
        ("k: 1\n---\n~\n", "del(., .[-1])"),
        ("~\n---\nk: 1\n", "del(.[-1], .)"),
    ] {
        let inputs = files(&[text])?;
        let paths: Vec<_> = inputs.iter().map(NamedTempFile::path).collect();
        let (_, err, code) = run_yq_files(filter, &paths, &["ea", "-i"])?;
        assert_eq!(code, 1, "{filter}: {err}");
        assert_eq!(std::fs::read_to_string(paths[0])?, text, "{filter}");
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
