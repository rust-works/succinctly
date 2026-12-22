//! #9392: below a document's root, a pipe (parenthesised or not) whose stage re-emits over an
//! empty list must give the re-emitted node an empty position of its own (`path` -> `[]`, `key` /
//! `parent` -> nothing, `line` / `column` / `document_index` / `file_index` -> `0`, `filename` ->
//! `""`) rather than inheriting the enclosing node's position or skipping the empty-list stages
//! altogether. Also covers dotless `[0]` after an empty re-emitted collect on a write's right side
//! (`with(.n; . = ...)`), and deeply nested parenthesised pipes staying linear.
//!
//! Every expected output was captured live from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "10: {a: 1}\nk: a\nx: {a: s}\n";

fn assert_rows(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

/// Parenthesised empty-list re-emits below a document's root keep an empty position of their own,
/// while non-empty matches and bound document-node variables keep their real positions.
#[rustfmt::skip]
const BELOW_ROOT_PAREN: &[(&str, &str)] = &[
    (".x | select((.zz | [.]) | path)", "{\"a\":\"s\"}\n"),
    (".x | select((.zz | [.]) | key)", ""),
    (".x | select((.zz | [.]) | parent)", ""),
    (".k | (.zz | [.]) | path", "[]\n"),
    (".k | (.zz | [.]) | key", ""),
    (".k | (.zz | [.]) | parent", ""),
    (".k | (.zz | [.]) | line", "0\n"),
    (".k | (.zz | [.]) | column", "0\n"),
    (".k | [(.zz | [.]) | path]", "[[]]\n"),
    (".k | [(.zz | [.]) | key]", "[]\n"),
    (".k | [(.zz | [.]) | parent]", "[]\n"),
    (".k | (((.zz | [.]) | key) // \"n\")", "\"n\"\n"),
    (".x | (.a | select(. == \"zz\") | [.]) | path", "[]\n"),
    (".x | (.a | select(. == \"zz\") | [.]) | key", ""),
    (".x | (.a | select(. == \"zz\") | [.]) | parent", ""),
    (".x | (.a | select(. == \"zz\") | [.]) | .[0] | path", "[0]\n"),
    (".x | (.a | select(. == \"zz\") | [.]) | .[0] | key", "0\n"),
    (".x | (.a | select(. == \"zz\") | [.]) | .[0] | parent", "[null]\n"),
    (".x | (.a | select(. == \"zz\") | 1) | path", "[]\n"),
    (".x | (.a | select(. == \"zz\") | 1) | key", ""),
    (".x | (.a | select(. == \"zz\") | 1) | parent", ""),
    (".x | (.a | select(. == \"s\") | [.]) | path", "[\"x\",\"a\"]\n"),
    (".x | (.a | select(. == \"s\") | [.]) | key", "\"a\"\n"),
    (".x | (.a | select(. == \"s\") | [.]) | parent", "{\"a\":\"s\"}\n"),
    (".x as $x | .k | (.zz | [.]) | $x | path", "[\"x\"]\n"),
    (".x as $x | .k | (.zz | [.]) | $x | key", "\"x\"\n"),
    (".x as $v | .k | [(.zz[] | $v) | key]", "[\"x\"]\n"),
    (".x as $v | .k | [(.zz[] | $v) | path]", "[[\"x\"]]\n"),
    (".x as $v | .zz | [(.yy[] | $v) | key]", "[\"x\"]\n"),
    (".x as $v | .zz | [(.yy[] | $v) | path]", "[[\"x\"]]\n"),
];

/// Unparenthesised empty-list re-emits below a document's root give the same empty position.
#[rustfmt::skip]
const BELOW_ROOT_FLAT: &[(&str, &str)] = &[
    (".x | select(.zz | [.] | path)", "{\"a\":\"s\"}\n"),
    (".x | select(.zz | [.] | key)", ""),
    (".x | select(.zz | [.] | parent)", ""),
    (".k | select(.zz | [.] | key)", ""),
    (".k | [.zz | [.] | key]", "[]\n"),
    (".k | [.zz | [.] | path]", "[[]]\n"),
    (".k | [.zz | [.] | parent]", "[]\n"),
    (".k | .zz | [.] | path", "[]\n"),
    (".k | .zz | [.] | key", ""),
    (".k | .zz | [.] | parent", ""),
];

#[test]
fn below_root_reemit_uses_empty_position_9392() -> Result<()> {
    assert_rows(DOC, BELOW_ROOT_PAREN)?;
    assert_rows(DOC, BELOW_ROOT_FLAT)
}

#[test]
fn below_root_parent_does_not_inherit_enclosing_list_9392() -> Result<()> {
    let input = "l: [1, {a: 1}]\n";
    assert_rows(
        input,
        &[
            (".l[1] | [(.zz[] | [.]) | parent | .a]", "[]\n"),
            (".l[1] | select((.zz[] | [.]) | parent | .a)", ""),
            (".l[1] | [.zz[] | [.] | parent | .a]", "[]\n"),
            (".l[1] | select(.zz[] | [.] | parent | .a)", ""),
        ],
    )
}

#[test]
fn below_root_reemit_detaches_document_and_file_origin_9392() -> Result<()> {
    let multi = "---\nx: {a: 1}\n---\nx: {a: 2}\n";
    assert_rows(
        multi,
        &[
            (".x | (.zz[] | [.]) | document_index", "0\n0\n"),
            (".x | .zz[] | [.] | document_index", "0\n0\n"),
            (".x | (select(.a == 2) | [.]) | document_index", "0\n1\n"),
            (".x | (.zz[] | [.]) | file_index", "0\n0\n"),
        ],
    )?;

    let mut file = NamedTempFile::new()?;
    write!(file, "{multi}")?;
    for (filter, expected) in [
        (".x | (.zz[] | [.]) | filename", "\"\"\n\"\"\n"),
        (".x | (.zz[] | [.]) | file_index", "0\n0\n"),
        (".x | (.zz[] | [.]) | document_index", "0\n0\n"),
    ] {
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn errors_in_below_root_empty_stages_still_raise_under_position_9392() -> Result<()> {
    for filter in [
        ".x | ((.zz[] | error(\"boom\")) | path)",
        ".x | ((.zz[] | [.]) | error(\"boom\")) | path",
        ".x | (.a | select(. == \"zz\") | error(\"boom\")) | path",
        ".x | select((.zz | error(\"boom\")) | path)",
        ".x | [(.zz[] | error(\"boom\")) | key]",
        ".x | [.zz[] | error(\"boom\") | key]",
        ".zz | [(.yy[] | error(\"boom\")) | key]",
        ".zz.qq | [(.yy[] | error(\"boom\")) | key]",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains("Error: boom"), "{filter}: {stderr}");
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".l[0:1] | [(.[] | select(. == 9) | error(\"boom\")) | key]",
        "l: [1, 2]\n",
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 1), "slice: {stderr}");
    assert!(stderr.contains("Error: boom"), "slice: {stderr}");
    Ok(())
}

#[rustfmt::skip]
const WITH_EMPTY: &[(&str, &str)] = &[
    ("with(.n; . = (((.zz as $k | .k | select(line > 1)) | [.][0]) | path))", "{\"n\":{\"k\":\"a\"}}\n"),
    ("with(.n; . = (((.zz as $k | .k | select(line > 1)) | [.]) | path))", "{\"n\":[]}\n"),
    ("with(.n; . = (((.zz as $k | .k | select(line > 1)) | [.]) | key))", "{\"n\":{\"k\":\"a\"}}\n"),
    ("with(.n; . = ((select(false), select(false)) | [.][0] | path))", "{\"n\":{\"k\":\"a\"}}\n"),
    ("with(.n; . = (((select(false) | [.][0]) | 3) | path))", "{\"n\":[]}\n"),
    ("with(.n; . = (select(false) | (1 as $x | [$x])[0] | path))", "{\"n\":{\"k\":\"a\"}}\n"),
];

#[rustfmt::skip]
const BELOW_ROOT_LINE: &[(&str, &str)] = &[
    (".n | (((.zz as $k | .k | select(line > 1)) | [.][0]) | path)", "[\"n\",\"k\",0]\n"),
    (".n | (((.zz as $k | .k | select(line > 1)) | [.]) | path)", "[\"n\",\"k\"]\n"),
];

/// On a write's right side (`with(.n; . = ...)`), a dotless `[0]` after an empty re-emitted
/// collect splats into nothing rather than indexing `[]`, while `[.]` without `[0]` writes `[]`.
#[test]
fn with_assign_rhs_dotless_index_and_path_9392() -> Result<()> {
    assert_rows("n: {k: a}\n", WITH_EMPTY)?;
    assert_rows("a: 1\nn:\n  k: a\n", BELOW_ROOT_LINE)
}

/// Errors or fallible expressions in an `as`-binding source before a dotless `[0]` must still
/// raise on both read-side pipes and write right-hand sides.
#[test]
fn errors_in_as_binding_source_before_dotless_index_still_raise_9392() -> Result<()> {
    let input = "n: {k: a}\n";
    for filter in [
        "select(false) | (error(\"boom\") as $x | [$x])[0]",
        "select(false) | (error(\"boom\") as $x | 1)[0]",
        "1 as $x | select(false) | (error(\"boom\") as $x | [$x])[0]",
        "with(.n; . = (select(false) | (error(\"boom\") as $x | [$x])[0]))",
        "with(.n; . = (select(false) | (error(\"boom\") as $x | [$x])[0] | path))",
        "with(.n; . = (select(false) | (error(\"boom\") as $x | 1)[0]))",
        "1 as $x | with(.n; . = (select(false) | (error(\"boom\") as $x | [$x])[0]))",
        "with(.n; . = ((select(false), select(false)) | (error(\"boom\") as $x | [$x])[0]))",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains("Error: boom"), "{filter}: {stderr}");
    }
    for filter in [
        "select(false) | ((1 - \"a\") as $x | [$x])[0]",
        "with(.n; . = (select(false) | ((1 - \"a\") as $x | [$x])[0]))",
        "with(.n; . = (select(false) | ((1 - \"a\") as $x | [$x])[0] | path))",
        "with(.n; . = (select(false) | ((1 % 0) as $x | [$x])[0]))",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}

/// Deeply nested parenthesised pipes under `path`/`key` decline inner re-emits so evaluation
/// stays linear instead of doubling at every level.
#[test]
fn deeply_nested_parens_stay_linear_9392() -> Result<()> {
    let mut nested_key_root = String::from(".zz[] | [.]");
    let mut nested_key_below = String::from(".zz | [.]");
    let mut nested_id_below = String::from(".zz | [.]");
    let mut nested_id_root = String::from(".x.* | select(. == \"zz\") | [.]");
    for _ in 0..25 {
        nested_key_root = format!("({nested_key_root}) | key");
        nested_key_below = format!("({nested_key_below}) | key");
        nested_id_below = format!("({nested_id_below}) | .");
        nested_id_root = format!("({nested_id_root}) | .");
    }
    let below_key = format!(".k | {nested_key_below}");
    let below_select_path = format!(".x | select(({nested_id_below}) | path)");
    let root_path = format!("({nested_id_root}) | path");

    assert_rows(
        DOC,
        &[
            (&nested_key_root, ""),
            (&below_key, ""),
            (&below_select_path, "{\"a\":\"s\"}\n"),
            (&root_path, "[]\n"),
        ],
    )
}

#[rustfmt::skip]
const DEFERRED_ROWS: &[(&str, &str)] = &[
    (". as $d | select(false) | {\"k\": $d}", "{\"k\":{\"a\":1,\"b\":2,\"x\":{\"a\":\"s\"}}}\n"),
    (". as $d | .[] | select(false) | {\"k\": $d}", "{\"k\":{\"a\":1,\"b\":2,\"x\":{\"a\":\"s\"}}}\n"),
    (".x | . as $d | select(false) | {\"k\": $d} | path", "[]\n"),
    (".x | . as $d | select(false) | {\"k\": $d} | key", ""),
    (".x | (. as $d | select(false) | {\"k\": $d}) | path", "[]\n"),
    (".x | (. as $d | select(false) | $d) | path", "[\"x\"]\n"),
    (".x | (. as $d | select(false) | [$d]) | path", "[]\n"),
];

/// Deferred variable bindings (`#3856`) inside an empty-context re-emit still resolve against the
/// document cursor while keeping empty-position and bound-variable semantics below the root.
#[test]
fn deferred_binding_in_empty_context_reemit_resolves_9392() -> Result<()> {
    assert_rows("a: 1\nb: 2\nx: {a: s}\n", DEFERRED_ROWS)?;
    // Empty-context re-emits containing `as` bindings keep each bound value's real position
    // instead of fabricating index `0` from the synthetic source collector (#9409, #9392).
    assert_rows(
        "[]\n",
        &[
            (
                ".[] | ((1 | select(false)) as $v | ($v, (1 | path)))",
                "[]\n",
            ),
            (".[] | ((1 | select(false)) as $v | (1 | path))", "[]\n"),
            (".[] | (({\"a\": 1} | .a) as $v | $v | path)", "[\"a\"]\n"),
        ],
    )
}
