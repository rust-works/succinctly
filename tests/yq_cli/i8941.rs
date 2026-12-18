//! #8941: trailing content after an alias on the same line must be refused, not dropped or read as
//! a new node. None of the block-context `parse_alias()` arms called
//! `reject_content_after_inline_value()`, so inputs like `a: &x 1\nb: *x c\n` exited 0 and a write
//! (including `-i`) silently removed `c` from the document.
//! yq v4.53.3 refuses every row of the first test (exit 1); its error wording varies by enclosing
//! block (`did not find expected key`, `mapping values are not allowed in this context`,
//! `did not find expected '-' indicator`, `did not find expected <document start>`), so only the
//! refusal and empty stdout are pinned. Every expectation below was captured live from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

const ARGS: &[&str] = &["-o=json", "-I=0"];

#[test]
fn trailing_content_after_alias_is_refused_8941() -> Result<()> {
    for doc in [
        // `parse_mapping_entry` inline alias value.
        "a: &x 1\nb: *x c\n",
        "a: &x 1\nb: *x c: 2\n",
        "a: &x 1\nb: *x: 2\n",
        "a: &x 1\nb: *x : 2\n",
        "a: &x 1\nb: *x, 2\n",
        "a: &x 1\nb: *x[1]\n",
        "a: &x 1\nb: *x\tc\n",
        "a: &x 1\nb: *x c\r\n",
        "a: &x 1\nb: *x c",
        "a: &x {k: 1}\nb:\n  <<: *x c\n",
        // `parse_compact_mapping_entry` inline alias value.
        "- &x 1\n- k: *x b\n",
        "a: &x 1\n? k: *x b\n: 2\n",
        "a: &x 1\n? k\n: m: *x b\n",
        // `parse_explicit_key` alias as explicit key.
        "a: &x foo\n? *x b\n: 2\n",
        "- &x foo\n- ? *x b\n  : 2\n",
        // `parse_explicit_value` alias as explicit value.
        "a: &x 1\n? k\n: *x b\n",
        // `parse_value` alias as sequence item value.
        "- &x 1\n- *x b\n",
        "a: &x foo\n? - *x b\n: 2\n",
        // `parse_block_node` standalone alias on its own line or at document root.
        "a: &x 1\nouter:\n  *x b\n",
        "a: &x 1\nouter:\n  *x b\n  z: 1\n",
        "a: &x 1\nouter:\n  *x \"b\"\n",
        "a: &x 1\nouter:\n  *x [1]\n",
        "a: &x 1\nouter:\n  *x *x\n",
        "- &x 1\n-\n  *x b\n",
        "- &x 1\n- k:\n    *x b\n",
        "a: &x 1\n? k\n:\n  *x b\n",
        // Property before alias (rejected via `PropertyOnAlias` in `parse_alias`).
        "a: &x 1\nb: &y *x c\n",
        "a: &x 1\nb: !!str *x c\n",
        "a: &x 1\nb:\n  &y *x c\n",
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
fn trailing_content_after_an_alias_in_a_later_document_8941() -> Result<()> {
    for doc in ["a: &x 1\n---\n*x b\n", "a: &x 1\n--- *x b\n"] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", doc, ARGS)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("{\"a\":1}\n", 1),
            "{doc:?}: {stderr:?}"
        );
    }
    Ok(())
}

#[test]
fn write_and_inplace_refuse_trailing_content_after_alias_8941() -> Result<()> {
    let doc = "a: &x 1\nb: *x c\n";

    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".z = 2", doc, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr:?}");
    assert!(
        stderr.contains("YAML parse error"),
        "expected YAML parse error, got {stderr:?}"
    );

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("alias-trailing.yaml");
    std::fs::write(&path, doc)?;
    let path_str = path.to_str().expect("tempdir path is valid UTF-8");
    let (stdout, code) = run_yq_file(".z = 2", path_str, &["-i"])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    assert_eq!(std::fs::read_to_string(&path)?, doc);
    Ok(())
}

#[test]
fn well_formed_aliases_stay_accepted_8941() -> Result<()> {
    for (doc, expected) in [
        // Trailing comments and whitespace (spaces, tabs, CRLF, EOF, Unicode break).
        ("a: &x 1\nb: *x # comment\n", "{\"a\":1,\"b\":1}\n"),
        ("a: &x 1\nb: *x\t# comment\n", "{\"a\":1,\"b\":1}\n"),
        ("a: &x 1\nb: *x   \t \r\n", "{\"a\":1,\"b\":1}\n"),
        ("a: &x 1\nb: *x", "{\"a\":1,\"b\":1}\n"),
        (
            "a: &x 1\nb: *x\u{0085}c: 2\n",
            "{\"a\":1,\"b\":1,\"c\":2}\n",
        ),
        ("a: &x#y 1\nb: *x#y # comment\n", "{\"a\":1,\"b\":1}\n"),
        // Alias as mapping key (direct, spaced colon, sequence compact mapping, nested, explicit).
        ("a: &x foo\n*x: 2\n", "{\"a\":\"foo\",\"foo\":2}\n"),
        ("a: &x foo\n*x : 2\n", "{\"a\":\"foo\",\"foo\":2}\n"),
        ("- &x foo\n- *x: 2\n", "[\"foo\",{\"foo\":2}]\n"),
        ("- &x foo\n- *x : 2\n", "[\"foo\",{\"foo\":2}]\n"),
        (
            "a: &x foo\nouter:\n  *x: 2\n",
            "{\"a\":\"foo\",\"outer\":{\"foo\":2}}\n",
        ),
        ("a: &x foo\n? *x\n: 2\n", "{\"a\":\"foo\",\"foo\":2}\n"),
        (
            "a: &x foo\n? *x # comment\n: 2\n",
            "{\"a\":\"foo\",\"foo\":2}\n",
        ),
        // Trailing comments across explicit value, own-line value, sequence, compact mapping.
        ("a: &x 1\n? k\n: *x # comment\n", "{\"a\":1,\"k\":1}\n"),
        (
            "a: &x 1\nouter:\n  *x # comment\n",
            "{\"a\":1,\"outer\":1}\n",
        ),
        ("- &x 1\n- *x # comment\n", "[1,1]\n"),
        ("- &x 1\n-\n  *x # comment\n", "[1,1]\n"),
        ("- &x 1\n- k: *x # comment\n", "[1,{\"k\":1}]\n"),
        // Flow collections remain unaffected.
        (
            "a: &x foo\nb: [*x, *x]\nc: {k: *x, *x: 2}\n",
            "{\"a\":\"foo\",\"b\":[\"foo\",\"foo\"],\"c\":{\"k\":\"foo\",\"foo\":2}}\n",
        ),
        // Document markers after an alias or before a root alias.
        (
            "a: &x 1\nb: *x\n---\nc: 2\n",
            "{\"a\":1,\"b\":1}\n{\"c\":2}\n",
        ),
        ("a: &x 1\nb: *x\n...\n", "{\"a\":1,\"b\":1}\n"),
        ("a: &x 1\n---\n*x # comment\n", "{\"a\":1}\n1\n"),
        ("a: &x 1\n--- *x # comment\n", "{\"a\":1}\n1\n"),
    ] {
        let (stdout, code) = run_yq_stdin(".", doc, ARGS)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{doc:?}");
    }
    Ok(())
}
