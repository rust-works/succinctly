//! #9959: `sort_keys(.a), sort_keys(.b)` is one document with both sorts, as yq writes to the
//! document in place and a union holds a node once. Each branch sorted a copy here, both copies were
//! printed, and `-i` wrote both to the file. `map_values`, `setpath` and `delpaths` did the same.
//! Every row is captured from yq v4.53.3.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "b:\n  z: 1\n  a: 2\ne:\n  y: 1\n  c: 2\n";
const BOTH: &str = "b:\n  a: 2\n  z: 1\ne:\n  c: 2\n  y: 1\n";
const COMMENTS: &str =
    "# h\nb: # cb\n  z: 1 # cz\n  # ha\n  a: \"2\"\n\ne: {y: 1, c: 2} # ce\n# f\n";

fn check(input: &str, filter: &str, args: &[&str], expected: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (expected, "", 0),
        "{filter} {input:?} {args:?}"
    );
    Ok(())
}

#[test]
fn a_union_with_sort_keys_is_one_document_9959() -> Result<()> {
    for (filter, expected) in [
        ("sort_keys(.e), sort_keys(.b)", BOTH),
        ("(sort_keys(.e)), (sortKeys(.b))", BOTH),
        ("sort_keys(.b), sort_keys(.e) | .", BOTH),
        (
            "sort_keys(.e), .b.z = 5",
            "b:\n  z: 5\n  a: 2\ne:\n  c: 2\n  y: 1\n",
        ),
        (
            ".b.z = 5, sort_keys(.e)",
            "b:\n  z: 5\n  a: 2\ne:\n  c: 2\n  y: 1\n",
        ),
        ("sort_keys(..), .b.z = 1", BOTH),
        ("sort_keys(..), del(.b)", "e:\n  c: 2\n  y: 1\n"),
        ("sort_keys(.), .", DOC),
        (
            "., sort_keys(.b)",
            "b:\n  a: 2\n  z: 1\ne:\n  y: 1\n  c: 2\n",
        ),
        (
            "sort_keys(.nope), sort_keys(.b)",
            "b:\n  a: 2\n  z: 1\ne:\n  y: 1\n  c: 2\n",
        ),
        ("(sort_keys(.e), sort_keys(.b)) | .b", "a: 2\nz: 1\n"),
        (
            "[sort_keys(.e), sort_keys(.b)]",
            "- b:\n    a: 2\n    z: 1\n  e:\n    c: 2\n    y: 1\n",
        ),
    ] {
        check(DOC, filter, &[], expected)?;
    }
    Ok(())
}

#[test]
fn a_union_with_other_in_place_builtins_is_one_document_9959() -> Result<()> {
    for (filter, expected) in [
        ("map_values(sort_keys(.)), .n = 4", format!("{BOTH}n: 4\n")),
        (".n = 4, map_values(.a)", "b: 2\ne: null\nn: 4\n".into()),
        (
            "setpath([\"b\", \"z\"]; 5), .e.y = 4",
            "b:\n  z: 5\n  a: 2\ne:\n  y: 4\n  c: 2\n".into(),
        ),
        // The second write reads what the first one wrote.
        (
            ".b.z = 7, setpath([\"e\", \"y\"]; .b.z)",
            "b:\n  z: 7\n  a: 2\ne:\n  y: 7\n  c: 2\n".into(),
        ),
        (
            "delpaths([[\"b\", \"z\"]]), delpaths([[\"e\", \"y\"]])",
            "b:\n  a: 2\ne:\n  c: 2\n".into(),
        ),
        ("delpaths([]), sort_keys(..)", BOTH.into()),
    ] {
        check(DOC, filter, &[], &expected)?;
    }
    Ok(())
}

#[test]
fn a_union_with_sort_keys_keeps_the_presentation_9959() -> Result<()> {
    check(
        COMMENTS,
        "sort_keys(.e), sort_keys(.b)",
        &[],
        "# h\nb: # cb\n  # ha\n  a: \"2\"\n  z: 1 # cz\ne: {c: 2, y: 1} # ce\n# f\n",
    )?;
    check(
        "b: &x {z: 1, a: 2}\na: *x\nc: {q: *x, p: 1}\n",
        "sort_keys(.b), sort_keys(.c)",
        &[],
        "b: &x {a: 2, z: 1}\na: *x\nc: {p: 1, q: *x}\n",
    )?;
    // Alias keys go by their anchors' names, as in one `sort_keys` (#9174).
    check(
        "b: &aa xy\nc: &zz q\ne: {m: 1, *zz : 3, *aa : 2}\nf: {p: 1, *zz : 4, *aa : 5}\n",
        "sort_keys(.e), sort_keys(.f)",
        &[],
        "b: &aa xy\nc: &zz q\ne: {*aa: 2, m: 1, *zz: 3}\nf: {*aa: 5, p: 1, *zz: 4}\n",
    )
}

#[test]
fn a_union_with_sort_keys_on_other_routes_9959() -> Result<()> {
    const TWO: &str = "z: 1\na:\n  c: 1\n---\nb: 2\na: 3\n";
    const TWO_SORTED: &str = "a:\n  c: 1\nz: 1\nn: 1\n---\na: 3\nb: 2\nn: 1\n";
    check(TWO, "sort_keys(.), .n = 1", &[], TWO_SORTED)?;
    check(TWO, "sort_keys(.), .n = 1", &["--eval-all"], TWO_SORTED)?;
    check(
        DOC,
        "sort_keys(.e), sort_keys(.b)",
        &["-o=json", "-I=0"],
        "{\"b\":{\"a\":2,\"z\":1},\"e\":{\"c\":2,\"y\":1}}\n",
    )?;
    let (stdout, _stderr, code) =
        run_yq_stdin_with_stderr("sort_keys(.b | error(\"x\")), .e.y = 3", DOC, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    Ok(())
}

/// `-i` wrote both copies to the file, one after the other.
#[test]
fn a_union_with_sort_keys_in_place_9959() -> Result<()> {
    for filter in ["sort_keys(.e), sort_keys(.b)", "sort_keys(..), .b.z = 1"] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{DOC}")?;
        let (_stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        assert_eq!(std::fs::read_to_string(file.path())?, BOTH, "{filter}");
    }
    Ok(())
}

/// Not run in turn: a value beside the document, and a delete of the document itself.
#[test]
fn a_union_of_sort_keys_and_another_branch_keeps_its_outputs_9959() -> Result<()> {
    check("b: 1\na: 2\n", "sort_keys(.), 3", &[], "a: 2\nb: 1\n3\n")?;
    check("b: 1\na: 2\n", "sort_keys(.), del(.)", &[], "a: 2\nb: 1\n")
}
