//! #8803: an implicit mapping key cannot span lines, even through an escaped line break
//! (`"a\<LF>  z": 1`, and likewise CRLF, CR, U+0085 NEL, U+2028 LS, U+2029 PS). yq v4.53.3
//! refuses every such implicit key across block, compact, flow-mapping, and flow-sequence-pair
//! contexts, while continuing to accept explicit `? ` keys, double-quoted values, flow-mapping
//! entries without a `:`, and single-line escape sequences like `"a\nz": 1`.
//!
//! Every row was captured live from pinned yq v4.53.3 (`yq -o=json -I=0 .`).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const ARGS: &[&str] = &["-o=json", "-I=0"];

#[test]
fn implicit_keys_spanning_lines_through_escaped_or_unescaped_breaks_are_refused_8803() -> Result<()>
{
    for doc in [
        // Block mapping implicit keys: escaped line breaks (LF, CRLF, CR, LS, NEL, PS).
        "\"a\\\n  z\": 1\n",
        "\"a\\\r\n  z\": 1\n",
        "\"a\\\r  z\": 1\n",
        "\"a\\\u{2028}  z\": 1\n",
        "\"a\\\u{0085}  z\": 1\n",
        "\"a\\\u{2029}  z\": 1\n",
        "\"a\\\nz\": 1\n",
        "\"a\\\n  z\":\n  1\n",
        "\"a\\\\\n  z\": 1\n",
        "\"a\\\\\\\n  z\": 1\n",
        "\"a\\\n\": 1\n",
        "\"\\\n\": 1\n",
        // Block mapping implicit keys: unescaped line breaks (double-quoted and single-quoted).
        "\"a\n  z\": 1\n",
        "\"a\r\n  z\": 1\n",
        "\"a\r  z\": 1\n",
        "\"a\u{2028}  z\": 1\n",
        "\"a\u{0085}  z\": 1\n",
        "\"a\u{2029}  z\": 1\n",
        "'a\n  z': 1\n",
        "'a\r\n  z': 1\n",
        "'a\u{2028}  z': 1\n",
        "'a\u{0085}  z': 1\n",
        "'a\u{2029}  z': 1\n",
        // Nested block mapping, second entry, and property-prefixed implicit keys.
        "outer:\n  \"a\\\n    z\": 1\n",
        "outer:\n  \"a\\\u{2028}    z\": 1\n",
        "first: 0\n\"a\\\n  z\": 1\n",
        "first: 0\n\"a\\\u{2028}  z\": 1\n",
        "&k \"a\\\n  z\": 1\n",
        "!!str \"a\\\n  z\": 1\n",
        // Compact mapping implicit keys inside sequence items and explicit key/value slots.
        "- \"a\\\n  z\": 1\n",
        "- \"a\\\r\n  z\": 1\n",
        "- \"a\\\r  z\": 1\n",
        "- \"a\\\u{2028}  z\": 1\n",
        "- \"a\\\u{0085}  z\": 1\n",
        "- \"a\\\u{2029}  z\": 1\n",
        "- \"a\n  z\": 1\n",
        "- 'a\n  z': 1\n",
        "- - \"a\\\n    z\": 1\n",
        "- &k \"a\\\n  z\": 1\n",
        "? \"a\\\n  z\": 1\n",
        "? k\n: \"a\\\n  z\": 1\n",
        // Flow mapping implicit keys (escaped and unescaped, all six break forms).
        "{\"a\\\n  z\": 1}\n",
        "{\"a\\\r\n  z\": 1}\n",
        "{\"a\\\r  z\": 1}\n",
        "{\"a\\\u{2028}  z\": 1}\n",
        "{\"a\\\u{0085}  z\": 1}\n",
        "{\"a\\\u{2029}  z\": 1}\n",
        "{\"a\\\n  z\":1}\n",
        "{\"a\\\n  z\":}\n",
        "{\"a\n  z\": 1}\n",
        "{\"a\u{2028}  z\": 1}\n",
        "{\"a\u{0085}  z\": 1}\n",
        "{\"a\u{2029}  z\": 1}\n",
        "{'a\n  z': 1}\n",
        "{'a\u{2028}  z': 1}\n",
        "{'a\u{0085}  z': 1}\n",
        "{'a\u{2029}  z': 1}\n",
        "{&k \"a\\\n  z\": 1}\n",
        // Flow sequence single-pair mappings (escaped and unescaped, all six break forms).
        "[\"a\\\n  z\": 1]\n",
        "[\"a\\\r\n  z\": 1]\n",
        "[\"a\\\r  z\": 1]\n",
        "[\"a\\\u{2028}  z\": 1]\n",
        "[\"a\\\u{0085}  z\": 1]\n",
        "[\"a\\\u{2029}  z\": 1]\n",
        "[\"a\\\n  z\":1]\n",
        "[\"a\\\n  z\":]\n",
        "[\"a\n  z\": 1]\n",
        "['a\n  z': 1]\n",
        "['a\u{2028}  z': 1]\n",
        "['a\u{0085}  z': 1]\n",
        "['a\u{2029}  z': 1]\n",
        "[&k \"a\\\n  z\": 1]\n",
        // Flow-collection implicit keys containing a line break.
        "[\"a\\\n  z\"]: 1\n",
        "[\"a\\\u{2028}  z\"]: 1\n",
        "[\"a\\\u{0085}  z\"]: 1\n",
        "[\"a\\\u{2029}  z\"]: 1\n",
        "[\"a\u{2028}  z\"]: 1\n",
        "[[\"a\\\u{2028}  z\"]: 1]\n",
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
fn explicit_keys_values_and_single_line_escapes_remain_accepted_8803() -> Result<()> {
    for (doc, expected) in [
        // Explicit keys in block and flow contexts may span lines through escaped line breaks.
        ("? \"a\\\n  z\"\n: 1\n", "{\"az\":1}\n"),
        ("? \"a\\\r\n  z\"\r\n: 1\r\n", "{\"az\":1}\n"),
        ("? \"a\\\r  z\"\r: 1\r", "{\"az\":1}\n"),
        ("? \"a\\\u{2028}  z\"\n: 1\n", "{\"az\":1}\n"),
        ("? \"a\\\u{0085}  z\"\n: 1\n", "{\"az\":1}\n"),
        ("? \"a\\\u{2029}  z\"\n: 1\n", "{\"az\":1}\n"),
        ("? \"a\n  z\"\n: 1\n", "{\"a z\":1}\n"),
        ("{? \"a\\\n  z\": 1}\n", "{\"az\":1}\n"),
        ("{? \"a\\\u{2028}  z\": 1}\n", "{\"az\":1}\n"),
        ("{? \"a\\\u{0085}  z\": 1}\n", "{\"az\":1}\n"),
        ("{? \"a\\\u{2029}  z\": 1}\n", "{\"az\":1}\n"),
        ("[? \"a\\\n  z\": 1]\n", "[{\"az\":1}]\n"),
        // Flow mapping entries without a `:` have an implicit null value and may span lines.
        ("{\"a\\\n  z\"}\n", "{\"az\":null}\n"),
        ("{\"a\\\u{2028}  z\"}\n", "{\"az\":null}\n"),
        ("{\"a\\\u{0085}  z\"}\n", "{\"az\":null}\n"),
        ("{\"a\\\u{2029}  z\"}\n", "{\"az\":null}\n"),
        ("{\"a\n  z\"}\n", "{\"a z\":null}\n"),
        // Double-quoted values with escaped line breaks stay accepted everywhere.
        ("a: \"x\\\n  y\"\n", "{\"a\":\"xy\"}\n"),
        ("a: \"x\\\r\n  y\"\n", "{\"a\":\"xy\"}\n"),
        ("a: \"x\\\r  y\"\n", "{\"a\":\"xy\"}\n"),
        ("a: \"x\\\u{2028}  y\"\n", "{\"a\":\"xy\"}\n"),
        ("a: \"x\\\u{0085}  y\"\n", "{\"a\":\"xy\"}\n"),
        ("a: \"x\\\u{2029}  y\"\n", "{\"a\":\"xy\"}\n"),
        ("[\"x\\\n  y\"]\n", "[\"xy\"]\n"),
        ("[\"x\\\u{2028}  y\"]\n", "[\"xy\"]\n"),
        ("[\"x\\\u{0085}  y\"]\n", "[\"xy\"]\n"),
        ("{a: \"x\\\n  y\"}\n", "{\"a\":\"xy\"}\n"),
        ("\"x\\\n  y\"\n", "\"xy\"\n"),
        ("- \"x\\\n  y\"\n", "[\"xy\"]\n"),
        // Double-quoted implicit keys on a single source line stay accepted.
        ("\"a\\nz\": 1\n", "{\"a\\nz\":1}\n"),
        ("\"a\\rz\": 1\n", "{\"a\\rz\":1}\n"),
        ("\"a\\Lz\": 1\n", "{\"a\\u2028z\":1}\n"),
        ("\"a\\Nz\": 1\n", "{\"a\u{0085}z\":1}\n"),
        ("\"a\\Pz\": 1\n", "{\"a\\u2029z\":1}\n"),
        ("\"a\\\\\": 1\n", "{\"a\\\\\":1}\n"),
        ("{\"a\\nz\": 1}\n", "{\"a\\nz\":1}\n"),
        ("{\"a\\\\\": 1}\n", "{\"a\\\\\":1}\n"),
        ("[\"a\\nz\": 1]\n", "[{\"a\\nz\":1}]\n"),
        ("[\"a\\\\\": 1]\n", "[{\"a\\\\\":1}]\n"),
        ("- \"a\\nz\": 1\n", "[{\"a\\nz\":1}]\n"),
        // Non-break UTF-8 sharing lead bytes with NEL/LS/PS (0xC2 / 0xE2) stays accepted.
        (
            "\"a\u{00A9}b\u{2014}c\": 1\n",
            "{\"a\u{00A9}b\u{2014}c\":1}\n",
        ),
        (
            "{\"a\u{00A9}b\u{2014}c\": 1}\n",
            "{\"a\u{00A9}b\u{2014}c\":1}\n",
        ),
        (
            "[\"a\u{00A9}b\u{2014}c\": 1]\n",
            "[{\"a\u{00A9}b\u{2014}c\":1}]\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(".", doc, ARGS)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{doc:?}");
    }
    Ok(())
}
