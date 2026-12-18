//! #8952: a deeper-indented next line after a block-context alias must be refused, not parsed as a
//! nested structure or sibling node (#8941 follow-up). PR #8949 rejected trailing content on the
//! same line after an alias (`b: *x c`), but block-context `parse_alias()` sites still did not
//! call `reject_deeper_line_after_value()` (or set `explicit_key_node_closed = true` in
//! `parse_explicit_key`), so inputs like `a: &x 1\nb: *x\n  c: 2\n` exited 0 where yq v4.53.3
//! refuses the file.
//! Every expectation below was captured live from yq v4.53.3 (`yq -o=json -I=0 .`).

use anyhow::Result;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

const ARGS: &[&str] = &["-o=json", "-I=0"];

#[test]
fn deeper_line_after_block_alias_is_refused_8952() -> Result<()> {
    for doc in [
        // Issue #8952 repro cases.
        "a: &x 1\nb: *x\n  c: 2\n",
        "a: &x 1\nb: *x\n  c\n",
        "- &x 1\n- *x\n  c\n",
        "a: &x 1\nouter:\n  *x\n  z: 1\n",
        "a: &x 1\nouter:\n  *x\n    z\n",
        "a: &x foo\n? *x\n  b\n: 2\n",
        // `parse_mapping_entry` inline alias value (including merge key `<<: *m`).
        "a: &x 1\nb: *x\n  - 2\n",
        "a: &x 1\nb: *x # comment\n  c: 2\n",
        "a: &x 1\nb: *x\n\n  c: 2\n",
        "a: &x 1\nb: *x\n  # comment\n  c: 2\n",
        "a: &x 1\nb: *x\n c\n",
        "a: &x 1\nb: *x\r\n  c: 2\r\n",
        "a: &x 1\nb: *x\u{0085}  c: 2\n",
        "a: &m {k: 1}\nb:\n  <<: *m\n    c: 2\n",
        // `parse_compact_mapping_entry` inline alias value.
        "- &x 1\n- k: *x\n    c: 2\n",
        "- &x 1\n- k: *x\n    c\n",
        "- &x 1\n- k: *x\n   c\n",
        "a: &x 1\n? k: *x\n    c: 2\n: 2\n",
        "a: &x 1\n? k\n: m: *x\n    c: 2\n",
        // `parse_explicit_key` alias as explicit key (inline and bare-`?` own line).
        "a: &x foo\n? *x # comment\n  b\n: 2\n",
        "a: &x foo\n? *x\n\n  b\n: 2\n",
        "a: &x foo\n? *x\n  # comment\n  b\n: 2\n",
        "a: &x foo\n? *x\n  : 2\n",
        "a: &x foo\n? *x\n  :x\n: 2\n",
        "a: &x foo\n? *x\n  - b\n: 2\n",
        "a: &x foo\n? *x\n  k: v\n: 2\n",
        "a: &x foo\nk:\n  ? *x\n    b\n  : 2\n",
        "- &x foo\n- ? *x\n    b\n  : 2\n",
        "a: &x foo\n? *x\r\n  b\r\n: 2\r\n",
        "a: &x foo\n?\n  *x\n  b\n: 2\n",
        "a: &x foo\n?\n  *x\n    b\n: 2\n",
        "a: &x foo\n?\n  *x\n  : 2\n",
        // `parse_explicit_value` alias as explicit value.
        "a: &x 1\n? k\n: *x\n  c: 2\n",
        "a: &x 1\n? k\n: *x\n  c\n",
        "a: &x 1\n? k\n: *x\n  - 2\n",
        "a: &x 1\n? k\n: *x # comment\n  c: 2\n",
        // `parse_value` alias as sequence item value.
        "- &x 1\n- *x\n  c: 2\n",
        "- &x 1\n- *x\n  - 2\n",
        "- &x 1\n- *x # comment\n  c: 2\n",
        "- &x 1\n- *x\r\n  c: 2\r\n",
        "a: &x 1\n? - *x\n    c\n: 2\n",
        "- &x 1\n- - *x\n    c: 2\n",
        "a: &x 1\nb:\n  - *x\n    c: 2\n",
        // `parse_block_node` standalone alias on its own line or at document root.
        "a: &x 1\nouter:\n  *x\n  z\n",
        "a: &x 1\nouter:\n  *x\n  - 2\n",
        "a: &x 1\nouter:\n  *x # comment\n  z: 1\n",
        "- &x 1\n-\n  *x\n  z: 1\n",
        "- &x 1\n-\n  *x\n    z\n",
        "- &x 1\n- k:\n    *x\n    z: 1\n",
        "a: &x 1\n? k\n:\n  *x\n  c: 2\n",
        "a: &x 1\n? k\n:\n  *x\n    c\n",
        // Alias followed by `:` on a later line without `?` (invalid simple key).
        "a: &x foo\n*x\n: 1\n",
        "a: &x foo\nouter:\n  *x\n  : 1\n",
        "- &x foo\n- *x\n  : 1\n",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", doc, ARGS)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{doc:?}: {stderr:?}");
        assert!(
            stderr.contains("YAML parse error"),
            "{doc:?}: expected YAML parse error, got {stderr:?}"
        );
    }
    Ok(())
}

/// In a later document, the earlier one is printed first (#8907). yq prints the alias root too.
#[test]
fn a_deeper_line_after_an_alias_in_a_later_document_8952() -> Result<()> {
    for (doc, want) in [
        ("---\n&x 1\n---\n*x\n  c: 2\n", "1\n"),
        ("a: &x 1\n---\n*x\n  c: 2\n", "{\"a\":1}\n"),
        ("a: &x 1\n--- *x\n  c: 2\n", "{\"a\":1}\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", doc, ARGS)?;
        assert_eq!((stdout.as_str(), code), (want, 1), "{doc:?}: {stderr:?}");
    }
    Ok(())
}

#[test]
fn write_and_inplace_refuse_deeper_line_after_alias_8952() -> Result<()> {
    let doc = "a: &x 1\nb: *x\n  c: 2\n";

    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".z = 2", doc, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr:?}");
    assert!(
        stderr.contains("YAML parse error"),
        "expected YAML parse error, got {stderr:?}"
    );

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("alias-deeper.yaml");
    std::fs::write(&path, doc)?;
    let path_str = path.to_str().expect("tempdir path is valid UTF-8");
    let (stdout, code) = run_yq_file(".z = 2", path_str, &["-i"])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    assert_eq!(std::fs::read_to_string(&path)?, doc);
    Ok(())
}

#[test]
fn valid_lines_after_aliases_stay_accepted_8952() -> Result<()> {
    for (doc, expected) in [
        // Deeper-indented comments and blank lines before a sibling key.
        (
            "a: &x 1\nb: *x\n  # comment\n\nc: 2\n",
            "{\"a\":1,\"b\":1,\"c\":2}\n",
        ),
        (
            "a: &x 1\nb: *x # comment\nc: 2\n",
            "{\"a\":1,\"b\":1,\"c\":2}\n",
        ),
        ("a: &x 1\nb: *x\r\nc: 2\r\n", "{\"a\":1,\"b\":1,\"c\":2}\n"),
        // Alias as a mapping key with value on the same line or indented next line.
        ("a: &x foo\n*x: 1\n", "{\"a\":\"foo\",\"foo\":1}\n"),
        (
            "a: &x foo\n*x:\n  nested: 1\n",
            "{\"a\":\"foo\",\"foo\":{\"nested\":1}}\n",
        ),
        (
            "a: &x foo\n*x :\n  nested: 1\n",
            "{\"a\":\"foo\",\"foo\":{\"nested\":1}}\n",
        ),
        // Explicit key alias followed by `:`, comment, or next `?`.
        ("a: &x foo\n? *x\n: 2\n", "{\"a\":\"foo\",\"foo\":2}\n"),
        (
            "a: &x foo\n? *x\n  # comment\n: 2\n",
            "{\"a\":\"foo\",\"foo\":2}\n",
        ),
        (
            "a: &x foo\n? *x\n? b\n: 2\n",
            "{\"a\":\"foo\",\"foo\":null,\"b\":2}\n",
        ),
        ("a: &x foo\n?\n  *x\n: 2\n", "{\"a\":\"foo\",\"foo\":2}\n"),
        (
            "a: &x foo\n?\n  *x\n  # comment\n: 2\n",
            "{\"a\":\"foo\",\"foo\":2}\n",
        ),
        // Explicit value alias followed by sibling `?` or implicit key.
        (
            "a: &x 1\n? k\n: *x\n? b\n: 2\n",
            "{\"a\":1,\"k\":1,\"b\":2}\n",
        ),
        ("a: &x 1\n? k\n: *x\nb: 2\n", "{\"a\":1,\"k\":1,\"b\":2}\n"),
        (
            "a: &x 1\n? k\n:\n  *x\nb: 2\n",
            "{\"a\":1,\"k\":1,\"b\":2}\n",
        ),
        // Indented own-line alias value followed by sibling key or comment.
        (
            "a: &x 1\nouter:\n  *x\nnext: 2\n",
            "{\"a\":1,\"outer\":1,\"next\":2}\n",
        ),
        (
            "a: &x 1\nouter:\n  *x\n  # comment\nnext: 2\n",
            "{\"a\":1,\"outer\":1,\"next\":2}\n",
        ),
        (
            "a: &x 1\nouter:\n  inner:\n    *x\n  next: 2\n",
            "{\"a\":1,\"outer\":{\"inner\":1,\"next\":2}}\n",
        ),
        // Sequence items and compact mappings followed by siblings.
        ("- &x 1\n- *x\n- 2\n", "[1,1,2]\n"),
        ("- &x 1\n-\n  *x\n- 2\n", "[1,1,2]\n"),
        ("- &x 1\n- k: *x\n  m: 2\n", "[1,{\"k\":1,\"m\":2}]\n"),
        ("- &x 1\n- k:\n    *x\n  m: 2\n", "[1,{\"k\":1,\"m\":2}]\n"),
        ("- &x 1\n- - *x\n  - 2\n", "[1,[1,2]]\n"),
        ("a: &x 1\nb:\n  - *x\n  - 2\n", "{\"a\":1,\"b\":[1,2]}\n"),
        // Merge key followed by sibling key.
        (
            "a: &m {k: 1}\nb:\n  <<: *m\n  c: 2\n",
            "{\"a\":{\"k\":1},\"b\":{\"k\":1,\"c\":2}}\n",
        ),
        // Flow contexts remain unaffected.
        (
            "a: &x foo\nb: [*x,\n  2]\n",
            "{\"a\":\"foo\",\"b\":[\"foo\",2]}\n",
        ),
        (
            "a: &x foo\nb: {*x:\n  2}\n",
            "{\"a\":\"foo\",\"b\":{\"foo\":2}}\n",
        ),
        (
            "a: &x foo\nb: {k: *x,\n  m: 2}\n",
            "{\"a\":\"foo\",\"b\":{\"k\":\"foo\",\"m\":2}}\n",
        ),
        // Document markers after an alias or root document alias.
        ("---\n&x 1\n---\n*x\n...\n", "1\n1\n"),
        (
            "a: &x 1\nb: *x\n---\nc: 2\n",
            "{\"a\":1,\"b\":1}\n{\"c\":2}\n",
        ),
        ("a: &x 1\nb: *x\n...\n", "{\"a\":1,\"b\":1}\n"),
    ] {
        let (stdout, code) = run_yq_stdin(".", doc, ARGS)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{doc:?}");
    }
    Ok(())
}
