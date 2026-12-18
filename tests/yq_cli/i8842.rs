//! Implicit empty-key flow mappings (`{: ...}`) in `succinctly yq` (#8842).
//!
//! Pinned `yq` v4.53.3 (`go-yaml v3`) rejects `{: ...}` at root, in mapping values,
//! and on every line after line 0, and accepts it only on 0-indexed line 0 (after
//! `--header-preprocess`) when preceded by a non-value token (`-`, `[`, `,`, `?`,
//! `&a`, `!t`, or an outer `{`) due to a `go-yaml v3` uninitialized-mark quirk.
//!
//! `succinctly yq` intentionally keeps `#4558`'s uniform rejection of implicit
//! empty-key flow mappings across all lines and containers until `#8838` moves the
//! pinned reference to `yq` v4.54.3 (`go-yaml v4`). Explicit empty keys (`{? : ...}`)
//! and non-first colon-prefixed keys (`{a: 1, :x}`, `{a: 1, :}`) continue to match
//! `yq` v4.53.3.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];
const JSON_NO_HEADER_PREPROCESS: &[&str] = &["--header-preprocess=false", "-o=json", "-I=0"];

fn run(doc: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(".", doc, args)?;
    assert_eq!(code, 0, "{args:?} over {doc:?}: {out}");
    Ok(out)
}

fn assert_rejected(doc: &str, args: &[&str]) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", doc, args)?;
    assert_eq!(
        (stdout.as_str(), code),
        ("", 1),
        "expected exit 1 with empty stdout for {args:?} over {doc:?}, got stderr={stderr:?}"
    );
    assert!(
        stderr.contains("YAML parse error"),
        "expected YAML parse error for {args:?} over {doc:?}, got stderr={stderr:?}"
    );
    Ok(())
}

/// Pins `#4558`/`#8842`'s uniform rejection of implicit empty-key flow mappings
/// across root, mapping-value, line-0 non-value, and line-1+ nested positions.
#[test]
#[allow(clippy::literal_string_with_formatting_args)]
fn implicit_empty_key_flow_mappings_rejected_uniformly_8842() -> Result<()> {
    // Root positions (also rejected by yq v4.53.3).
    for doc in [
        "{: x}\n",
        "{:}\n",
        "{:x}\n",
        "{ : x}\n",
        "{:\"b # c\"}\n",
        "  {: x}\n",
        "---\n{: x}\n",
        "{: x}: 1\n",
    ] {
        assert_rejected(doc, JSON)?;
    }

    // Mapping-value positions (also rejected by yq v4.53.3).
    for doc in [
        "k: {: x}\n",
        "k: {:}\n",
        "k: {:x}\n",
        "k: {:\"b # c\"}\n",
        "{a: {: x}}\n",
        "- {a: 1, b: {: x}}\n",
        "? k\n: {: x}\n",
    ] {
        assert_rejected(doc, JSON)?;
    }

    // Line-0 non-value positions: accepted by yq v4.53.3 only via go-yaml v3's
    // line-0 uninitialized-mark quirk; intentionally rejected uniformly here
    // until #8838 updates the pinned reference to yq v4.54.3.
    for doc in [
        "- {: x}\n",
        "- {:}\n",
        "- {:x}\n",
        "- { : x}\n",
        "- {:\"b # c\"}\n",
        "- {:\"b # c\", a: 1}\n",
        "- {: x}: 1\n",
        "- {:\"b # c\"}: |2-\n    x\n  c: 1\n",
        "- { :\"b # c\"}: |2-\n    x\n  c: 1\n",
        "- [a, {:\"b # c\"}]: |2-\n    x\n  c: 1\n",
        "[{: x}]\n",
        "[{: x}, {: y}]\n",
        "k: [{: x}, {: y}]\n",
        "k: {a: [{: x}]}\n",
        "&a {: x}\n",
        "!t {: x}\n",
        "{{: x}: 1}\n",
        "{a: 1, {: x}: 2}\n",
        "? {: x}\n: 1\n",
        "- ? {: x}\n  : 1\n",
    ] {
        assert_rejected(doc, JSON)?;
    }

    // Line-1+ nested positions (also rejected by yq v4.53.3).
    for doc in [
        "- 1\n- {: x}\n",
        "- {: x}\n- {: y}\n",
        "k:\n  - {: x}\n",
        "[\n  {: x}\n]\n",
        "-\n  {: x}\n",
        "- {\n  : x}\n",
    ] {
        assert_rejected(doc, JSON)?;
    }
    // In a later document, the earlier one is printed first (#8907).
    for later in ["- {: x}\n", "[{: x}]\n", "&a {: x}\n"] {
        let doc = format!("a: 1\n---\n{later}");
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", &doc, JSON)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("{\"a\":1}\n", 1),
            "{doc:?}: {stderr}"
        );
    }

    // Leading blank/comment lines: rejected both with default `--header-preprocess`
    // and with `--header-preprocess=false` (yq v4.53.3 rejects both under
    // `--header-preprocess=false`).
    for doc in ["\n- {: x}\n", "# c\n- {: x}\n"] {
        assert_rejected(doc, JSON)?;
        assert_rejected(doc, JSON_NO_HEADER_PREPROCESS)?;
    }

    Ok(())
}

/// Positive controls captured live from pinned yq v4.53.3: explicit empty keys
/// (`{? : ...}`) and non-first colon-prefixed keys (`{a: 1, :x}`, `{a: 1, :}`)
/// remain accepted and match yq v4.53.3 identically.
#[test]
fn explicit_empty_key_and_later_colon_keys_still_accepted_8842() -> Result<()> {
    for (doc, want) in [
        ("{? : x}\n", "{\"\":\"x\"}\n"),
        ("- {? : x}\n", "[{\"\":\"x\"}]\n"),
        ("k: {? : x}\n", "{\"k\":{\"\":\"x\"}}\n"),
        (
            "- {? : \"b # c\"}: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
        ),
        (
            "- {? :\"b # c\"}: |2-\n    x\n  c: 1\n",
            "[{\"\":\"x\",\"c\":1}]\n",
        ),
        ("{a: 1, :x}\n", "{\"a\":1,\":x\":null}\n"),
        ("- {a: 1, :x}\n", "[{\"a\":1,\":x\":null}]\n"),
        ("- {a: 1, :}\n", "[{\"a\":1,\":\":null}]\n"),
    ] {
        assert_eq!(run(doc, JSON)?, want, "{doc:?}");
    }
    Ok(())
}
