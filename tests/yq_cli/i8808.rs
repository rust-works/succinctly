//! #8808: trailing content after a multi-line quoted scalar in a block mapping value must be
//! refused, not parsed as a sibling mapping entry. In `parse_block_node` and the deferred-value
//! arm of `parse_mapping_entry`, the quoted-scalar arms called
//! `reject_deeper_line_after_value()` but omitted `reject_content_after_quoted_value()`, leaving
//! the cursor mid-line so the next `parse_document_line` read the trailing text as a new entry.
//! yq v4.53.3 refuses every row below with `mapping values are not allowed in this context`
//! (exit 1); succinctly used to accept them at exit 0. Expectations from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const ARGS: &[&str] = &["-o=json", "-I=0"];

#[test]
fn trailing_content_after_multiline_quoted_value_is_refused_8808() -> Result<()> {
    for doc in [
        // The two reproductions from the issue: plain multi-line double-quoted value followed
        // by `:1: 2` and by `b: 2` on the closing line.
        "outer:\n  \"a\n  z\":1: 2\n",
        "outer:\n  \"a\n  z\"b: 2\n",
        // Escaped line break inside the quoted value.
        "outer:\n  \"a\\\n  z\":1: 2\n",
        // Anchor- and tag-prefixed quoted values.
        "outer:\n  &k \"a\n  z\":1: 2\n",
        "outer:\n  !tag \"a\n  z\"b: 2\n",
        // Single-quoted multi-line value.
        "outer:\n  'a\n  z'b: 2\n",
        // Same defect in a sequence item's value and in a deeper nested mapping.
        "- \"a\n  z\"b: 2\n",
        "a:\n  b:\n    \"x\n    y\"z: 1\n",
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

#[test]
fn well_formed_multiline_quoted_values_stay_accepted_8808() -> Result<()> {
    for (doc, expected) in [
        ("outer:\n  \"a\n  z\"\n", "{\"outer\":\"a z\"}\n"),
        // A comment after the closing quote is legal trailing content.
        ("outer:\n  \"a\n  z\" # hi\n", "{\"outer\":\"a z\"}\n"),
        ("k: 'v'\n", "{\"k\":\"v\"}\n"),
        // An escaped line break folds away inside the value, with no trailing content.
        ("a: \"x\\\n  y\"\n", "{\"a\":\"xy\"}\n"),
    ] {
        let (stdout, code) = run_yq_stdin(".", doc, ARGS)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{doc:?}");
    }
    Ok(())
}
