//! #8809: an unquoted block implicit mapping key cannot contain an internal Unicode line break
//! (U+0085 NEL, U+2028 LS, or U+2029 PS), whether between tokens (`a<LS>b: 1`) or trailing before
//! the colon (`a<LS>: 1`). yq v4.53.3 refuses every such key across block, nested, compact,
//! property-prefixed, explicit-key/value compact, and flow contexts, while continuing to accept
//! leading U+0085 NEL (`\u{0085}k: 1`, #8703), non-break UTF-8 sharing lead bytes `0xC2`/`0xE2`,
//! non-key plain scalars, explicit `? ` keys, and flow mapping entries without `:`.
//!
//! Every row was captured live from pinned yq v4.53.3 (`yq -o=json -I=0 .`).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const ARGS: &[&str] = &["-o=json", "-I=0"];

#[test]
fn unquoted_block_implicit_keys_with_internal_unicode_breaks_are_refused_8809() -> Result<()> {
    for doc in [
        // Top-level unquoted block implicit keys with internal NEL, LS, or PS.
        "a\u{0085}b: 1\n",
        "a\u{2028}b: 1\n",
        "a\u{2029}b: 1\n",
        "a \u{0085} b: 1\n",
        "a \u{2028} b: 1\n",
        "a \u{2029} b: 1\n",
        "a\u{0085}  b: 1\n",
        "a\u{2028}  b: 1\n",
        "a\u{2029}  b: 1\n",
        // Missing trailing newline, colon at EOF, colon+LF, colon+tab, and internal colons.
        "a\u{0085}b: 1",
        "a\u{2028}b: 1",
        "a\u{2029}b: 1",
        "a\u{0085}b:",
        "a\u{2028}b:",
        "a\u{0085}b:\n  1\n",
        "a\u{2028}b:\n  1\n",
        "a\u{2028}b:\t1\n",
        "a:b\u{2028}c: 1\n",
        ":a\u{2028}b: 1\n",
        // Trailing Unicode line break immediately before `:`.
        "a\u{0085}: 1\n",
        "a\u{2028}: 1\n",
        "a\u{2029}: 1\n",
        "a\u{0085} : 1\n",
        "a\u{2028} : 1\n",
        "a\u{2029} : 1\n",
        // Leading Unicode line break immediately before `:` (no key) or tab indentation.
        "\u{0085}: 1\n",
        "\u{2028}: 1\n",
        "\u{2029}: 1\n",
        "\u{0085} : 1\n",
        "\u{0085}\tk: 1\n",
        "\u{2028}\tk: 1\n",
        "a:\n  \u{0085}  \tk: 1\n",
        // Second mapping entry, with or without leading NEL.
        "a: 1\nb\u{0085}c: 2\n",
        "a: 1\nb\u{2028}c: 2\n",
        "a: 1\nb\u{2029}c: 2\n",
        "a: 1\nb\u{2028}  c: 2\n",
        "a: 1\nb\u{2028}: 2\n",
        "a: 1\n\u{0085}b\u{0085}c: 2\n",
        "a: 1\n\u{0085}b\u{2028}c: 2\n",
        // Nested block mapping entries.
        "outer:\n  a\u{0085}  b: 1\n",
        "outer:\n  a\u{2028}  b: 1\n",
        "outer:\n  a\u{2029}  b: 1\n",
        "outer:\n  a\u{2028}: 1\n",
        "outer:\n  \u{0085}  a\u{0085}  b: 1\n",
        // Compact mappings in block sequences.
        "- a\u{0085}b: 1\n",
        "- a\u{2028}b: 1\n",
        "- a\u{2029}b: 1\n",
        "- a\u{0085}  b: 1\n",
        "- a\u{2028}  b: 1\n",
        "- a\u{2029}  b: 1\n",
        "- a: 1\n  b\u{2028}c: 2\n",
        "- a: 1\n  b\u{2028}  c: 2\n",
        // Property-prefixed keys and document start lines.
        "&a k\u{2028}m: 1\n",
        "!!str k\u{0085}m: 1\n",
        "&a k\u{2029}m: 1\n",
        "--- \u{0085}a\u{0085}b: 1\n",
        "--- a\u{2028}b: 1\n",
        "a: 1\n--- a\u{2028}b: 1\n",
        // Compact mappings inside explicit key/value slots.
        "? a\u{0085}  b: 1\n",
        "? a\u{2028}  b: 1\n",
        "? a\u{2029}  b: 1\n",
        "? k\n: a\u{0085}  b: 1\n",
        "? k\n: a\u{2028}  b: 1\n",
        "? k\n: a\u{2029}  b: 1\n",
        "? ? k\n  : a\u{2028}    b: 1\n",
        // Flow mappings and flow sequence single-pair mappings.
        "{a\u{0085}b: 1}\n",
        "{a\u{2028}b: 1}\n",
        "{a\u{2029}b: 1}\n",
        "{a\u{2028}: 1}\n",
        "[a\u{0085}b: 1]\n",
        "[a\u{2028}b: 1]\n",
        "[a\u{2029}b: 1]\n",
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
fn leading_nel_non_key_scalars_explicit_keys_and_non_break_utf8_stay_accepted_8809() -> Result<()> {
    for (doc, expected) in [
        // Leading U+0085 NEL before unquoted keys (#8703) stays accepted.
        ("\u{0085}k: 1\n", "{\"k\":1}\n"),
        ("\u{0085} k: 1\n", "{\"k\":1}\n"),
        ("  \u{0085}k: 1\n", "{\"k\":1}\n"),
        ("  \u{0085}  k: 1\n", "{\"k\":1}\n"),
        ("a: 1\n\u{0085}b: 2\n", "{\"a\":1,\"b\":2}\n"),
        ("a: 1\r\u{0085}b: 2\n", "{\"a\":1,\"b\":2}\n"),
        ("a: 1\r\n\u{0085}b: 2\n", "{\"a\":1,\"b\":2}\n"),
        ("outer:\n  \u{0085}  k: 1\n", "{\"outer\":{\"k\":1}}\n"),
        ("- \u{0085}  k: 1\n", "[{\"k\":1}]\n"),
        ("--- \u{0085}k: 1\n", "{\"k\":1}\n"),
        // Non-break UTF-8 sharing lead bytes with NEL/LS/PS (0xC2 / 0xE2) stays accepted.
        ("a\u{00A9}b\u{2014}c: 1\n", "{\"a\u{00A9}b\u{2014}c\":1}\n"),
        ("a\u{00A0}b: 1\n", "{\"a\u{00A0}b\":1}\n"),
        ("\u{00A9}k: 1\n", "{\"\u{00A9}k\":1}\n"),
        ("\u{2014}k: 1\n", "{\"\u{2014}k\":1}\n"),
        (":foo: 1\n", "{\":foo\":1}\n"),
        // Non-key plain scalars with internal Unicode line breaks stay accepted.
        ("a\u{0085}b\n", "\"a b\"\n"),
        ("a\u{2028}b\n", "\"a\\u2028b\"\n"),
        ("a\u{2029}b\n", "\"a\\u2029b\"\n"),
        ("a\u{2028}b:c\n", "\"a\\u2028b:c\"\n"),
        ("a\u{2028}b # comment: 1\n", "\"a\\u2028b\"\n"),
        ("k: a\u{2028}  b\n", "{\"k\":\"a\\u2028b\"}\n"),
        ("- a\u{2028}  b\n", "[\"a\\u2028b\"]\n"),
        // Explicit `? ` keys with indented continuation across Unicode line breaks stay accepted.
        ("? a\u{0085}  b\n: 1\n", "{\"a b\":1}\n"),
        ("? a\u{2028}  b\n: 1\n", "{\"a\\u2028b\":1}\n"),
        ("? a\u{2029}  b\n: 1\n", "{\"a\\u2029b\":1}\n"),
        // Flow mapping entries without `:` stay accepted.
        ("{a\u{0085}b}\n", "{\"a b\":null}\n"),
        ("{a\u{2028}b}\n", "{\"a\\u2028b\":null}\n"),
        ("{a\u{2029}b}\n", "{\"a\\u2029b\":null}\n"),
    ] {
        let (stdout, code) = run_yq_stdin(".", doc, ARGS)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{doc:?}");
    }
    Ok(())
}
