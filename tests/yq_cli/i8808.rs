//! #8808: a quoted scalar that starts its own line, as a mapping value or a sequence item, must be
//! the last thing on its line, comments aside. In `parse_block_node` and the deferred-value arm of
//! `parse_mapping_entry`, the quoted-scalar arms did not call
//! `reject_content_after_quoted_value()`, leaving the cursor mid-line: the trailing text was
//! silently dropped, or read by the next `parse_document_line` as a new entry.
//! yq v4.53.3 refuses every row of the first test (exit 1); its message differs between shapes
//! (`mapping values are not allowed in this context`, `did not find expected key`,
//! `did not find expected '-' indicator`), so only the refusal is pinned.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const ARGS: &[&str] = &["-o=json", "-I=0"];

#[test]
fn trailing_content_after_quoted_value_on_own_line_is_refused_8808() -> Result<()> {
    for doc in [
        // Single-line values, which used to lose the trailing text (and a write deleted it).
        "outer:\n  \"a\" b\n",
        "outer:\n  \"a\" b: 2\n",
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
        // A deeper nested mapping.
        "a:\n  b:\n    \"x\n    y\"z: 1\n",
        // Single-quoted after a property, and a sequence item whose value is on the next line.
        "outer:\n  &k 'a' b\n",
        "-\n  \"a\" b\n",
        "-\n  'a' b\n",
        // A sequence item on the dash line was already refused: a guard that it stays so.
        "- \"a\n  z\"b: 2\n",
        // An escaped CRLF inside the quotes (moved from #6288's test, which this refusal now
        // reaches first, with yq's own message).
        "m:\n  \"<\\\r\n  <\": 1\n",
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
