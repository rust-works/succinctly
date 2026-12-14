//! #4913: a mapping key that holds U+2028 or U+2029 is no simple key (go-yaml's emitter treats both as a
//! line break), so the streaming route writes it as an explicit `? ` key, as the write route
//! already did: `? 'x\u{2028}  y'`, the break followed by the scalar's indent, and a double-quoted key
//! keeps its quotes and its escape.
//!
//! Every row is captured from yq v4.53.3: the source document, the extra arguments, the filter and
//! the expected output.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const ROWS: &[Row] = &[
    (
        "? 'x\u{2028}y'\n: 1\nb: 2\n",
        &[],
        ".",
        "? 'x\u{2028}  y'\n: 1\nb: 2\n",
    ),
    (
        "b: 2\n? 'x\u{2028}y'\n: 1\n",
        &[],
        ".",
        "b: 2\n? 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "z:\n  ? 'x\u{2028}y'\n  : 1\n",
        &[],
        ".",
        "z:\n  ? 'x\u{2028}    y'\n  : 1\n",
    ),
    (
        "- ? 'x\u{2028}y'\n  : 1\n",
        &[],
        ".",
        "- ? 'x\u{2028}    y'\n  : 1\n",
    ),
    (
        "z:\n  ? 'x\u{2028}y'\n  : 1\n",
        &[],
        ".[]",
        "? 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? 'x\u{2029}y'\n: 1\nb: 2\n",
        &[],
        ".",
        "? 'x\u{2029}  y'\n: 1\nb: 2\n",
    ),
    (
        "b: 2\n? 'x\u{2029}y'\n: 1\n",
        &[],
        ".",
        "b: 2\n? 'x\u{2029}  y'\n: 1\n",
    ),
    (
        "z:\n  ? 'x\u{2029}y'\n  : 1\n",
        &[],
        ".",
        "z:\n  ? 'x\u{2029}    y'\n  : 1\n",
    ),
    (
        "- ? 'x\u{2029}y'\n  : 1\n",
        &[],
        ".",
        "- ? 'x\u{2029}    y'\n  : 1\n",
    ),
    (
        "z:\n  ? 'x\u{2029}y'\n  : 1\n",
        &[],
        ".[]",
        "? 'x\u{2029}  y'\n: 1\n",
    ),
    (
        "? 'x\u{2028}\u{2028}y'\n: 1\n",
        &[],
        ".",
        "? 'x\u{2028}\u{2028}  y'\n: 1\n",
    ),
    ("? '\u{2028}x'\n: 1\n", &[], ".", "? '\u{2028}  x'\n: 1\n"),
    ("? 'x\u{2028}'\n: 1\n", &[], ".", "? 'x\u{2028}'\n: 1\n"),
    (
        "? &k 'x\u{2028}y'\n: 1\n",
        &[],
        ".",
        "? &k 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? !!str 'x\u{2028}y'\n: 1\n",
        &[],
        ".",
        "? !!str 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-I4"],
        ".",
        "? 'x\u{2028}    y'\n: 1\n",
    ),
    (
        "? \"x\u{2028}y\"\n: 1\nb: 2\n",
        &[],
        ".",
        "? \"x\\Ly\"\n: 1\nb: 2\n",
    ),
    (
        "z:\n  ? \"x\u{2028}y\"\n  : 1\n",
        &[],
        ".",
        "z:\n  ? \"x\\Ly\"\n  : 1\n",
    ),
    (
        "- ? \"x\u{2029}y\"\n  : 1\n",
        &[],
        ".",
        "- ? \"x\\Py\"\n  : 1\n",
    ),
    ("? \"x\\u2028y\"\n: 1\n", &[], ".", "? \"x\\Ly\"\n: 1\n"),
    ("'x y': 1\n", &[], ".", "'x y': 1\n"),
];

#[test]
fn a_key_holding_a_unicode_line_separator_is_an_explicit_key_4913() -> Result<()> {
    for (input, extra, filter, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, input, extra)?;
        assert_eq!(code, 0, "{input:?} {extra:?} {filter}");
        assert_eq!(out, *want, "{input:?} {extra:?} {filter}");
    }
    Ok(())
}

/// `keys` writes such a key as a list item whose scalar continues two columns in, whatever `-I` says.
const KEYS_ROWS: &[Row] = &[
    (
        "? 'x\u{2028}y'\n: 1\nb: 2\n",
        &[],
        "keys",
        "- 'x\u{2028}  y'\n- b\n",
    ),
    (
        "z:\n  ? 'x\u{2028}y'\n  : 1\n",
        &[],
        ".z | keys",
        "- 'x\u{2028}  y'\n",
    ),
    (
        "? 'x\u{2029}y'\n: 1\nb: 2\n",
        &[],
        "keys",
        "- 'x\u{2029}  y'\n- b\n",
    ),
    (
        "z:\n  ? 'x\u{2029}y'\n  : 1\n",
        &[],
        ".z | keys",
        "- 'x\u{2029}  y'\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-I4"],
        "keys",
        "- 'x\u{2028}  y'\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-I1"],
        "keys",
        "- 'x\u{2028}  y'\n",
    ),
    (
        "? 'x\u{2028}\u{2028}y'\n: 1\n",
        &[],
        "keys",
        "- 'x\u{2028}\u{2028}  y'\n",
    ),
    ("? '\u{2028}x'\n: 1\n", &[], "keys", "- '\u{2028}  x'\n"),
    (
        "? &k 'x\u{2028}y'\n: 1\n",
        &[],
        "keys",
        "- &k 'x\u{2028}  y'\n",
    ),
    (
        "? !!str 'x\u{2028}y'\n: 1\n",
        &[],
        "keys",
        "- !!str 'x\u{2028}  y'\n",
    ),
    (
        "? 'a b\u{2028}c d'\n: 1\n",
        &[],
        "keys",
        "- 'a b\u{2028}  c d'\n",
    ),
    (
        "{\"x\\u2028y\": 1, \"b\": 2}",
        &["-p=json"],
        "keys",
        "- 'x\u{2028}  y'\n- b\n",
    ),
    ("? \"x\u{2028}y\"\n: 1\n", &[], "keys", "- \"x\\Ly\"\n"),
    ("? \"x\\u2028y\"\n: 1\n", &[], "keys", "- \"x\\Ly\"\n"),
    (
        "? &k !!str 'x\u{2028}y'\n: 1\n",
        &[],
        "keys",
        "- &k !!str 'x\u{2028}  y'\n",
    ),
];

#[test]
fn keys_writes_a_key_holding_a_unicode_line_separator_as_a_multi_line_item_4913() -> Result<()> {
    for (input, extra, filter, want) in KEYS_ROWS {
        let (out, code) = run_yq_stdin(filter, input, extra)?;
        assert_eq!(code, 0, "{input:?} {extra:?} {filter}");
        assert_eq!(out, *want, "{input:?} {extra:?} {filter}");
    }
    Ok(())
}

/// `-P` (and DOM writes) over an anchored or tagged U+2028/U+2029 separator key keeps the anchor
/// and tag and quotes the scalar with its continuation indent, matching yq v4.53.3.
const PRETTY_ROWS: &[Row] = &[
    // Anchored, tagged, and anchored+tagged single-quoted U+2028/U+2029 keys under `-P`.
    (
        "? &k 'x\u{2028}y'\n: 1\n",
        &["-P"],
        ".",
        "? &k 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? &k 'x\u{2029}y'\n: 1\n",
        &["-P"],
        ".",
        "? &k 'x\u{2029}  y'\n: 1\n",
    ),
    (
        "? !t 'x\u{2028}y'\n: 1\n",
        &["-P"],
        ".",
        "? !t 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? !!str 'x\u{2028}y'\n: 1\n",
        &["-P"],
        ".",
        "? 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? &k !t 'x\u{2028}y'\n: 1\n",
        &["-P"],
        ".",
        "? &k !t 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? &k !!str 'x\u{2028}y'\n: 1\n",
        &["-P"],
        ".",
        "? &k 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? !t 'x\u{2029}y'\n: 1\n",
        &["-P"],
        ".",
        "? !t 'x\u{2029}  y'\n: 1\n",
    ),
    (
        "? &k !t 'x\u{2029}y'\n: 1\n",
        &["-P"],
        ".",
        "? &k !t 'x\u{2029}  y'\n: 1\n",
    ),
    // Double-quoted keys under `-P`.
    (
        "? &k \"x\u{2028}y\"\n: 1\n",
        &["-P"],
        ".",
        "? &k 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? !t \"x\u{2028}y\"\n: 1\n",
        &["-P"],
        ".",
        "? !t 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? &k !t \"x\u{2028}y\"\n: 1\n",
        &["-P"],
        ".",
        "? &k !t 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? &k \"x\\u2028y\"\n: 1\n",
        &["-P"],
        ".",
        "? &k 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? &k \"x\u{2029}y\"\n: 1\n",
        &["-P"],
        ".",
        "? &k 'x\u{2029}  y'\n: 1\n",
    ),
    (
        "? &k \"x\\u2028 y\"\n: 1\n",
        &["-P"],
        ".",
        "? &k \"x\\L y\"\n: 1\n",
    ),
    (
        "? &k \"x\u{2028}\\ty\"\n: 1\n",
        &["-P"],
        ".",
        "? &k \"x\\L\\ty\"\n: 1\n",
    ),
    // Nested and sequence-item mappings under `-P`.
    (
        "z:\n  ? &k 'x\u{2028}y'\n  : 1\n",
        &["-P"],
        ".",
        "z:\n  ? &k 'x\u{2028}    y'\n  : 1\n",
    ),
    (
        "z:\n  ? &k !t 'x\u{2029}y'\n  : 1\n",
        &["-P"],
        ".",
        "z:\n  ? &k !t 'x\u{2029}    y'\n  : 1\n",
    ),
    (
        "- ? &k 'x\u{2028}y'\n  : 1\n",
        &["-P"],
        ".",
        "- ? &k 'x\u{2028}    y'\n  : 1\n",
    ),
    (
        "- ? &k 'x\u{2029}y'\n  : 1\n",
        &["-P"],
        ".",
        "- ? &k 'x\u{2029}    y'\n  : 1\n",
    ),
    // Indent widths under `-P`.
    (
        "? &k 'x\u{2028}y'\n: 1\n",
        &["-P", "-I4"],
        ".",
        "? &k 'x\u{2028}    y'\n: 1\n",
    ),
    (
        "z:\n  ? &k 'x\u{2028}y'\n  : 1\n",
        &["-P", "-I4"],
        ".",
        "z:\n    ? &k 'x\u{2028}        y'\n    : 1\n",
    ),
    (
        "- ? &k 'x\u{2028}y'\n  : 1\n",
        &["-P", "-I4"],
        ".",
        "- ? &k 'x\u{2028}    y'\n  : 1\n",
    ),
    (
        "? &k 'x\u{2028}y'\n: 1\n",
        &["-P", "-I1"],
        ".",
        "? &k 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "? &k 'x\u{2028}y'\n: 1\n",
        &["-P", "-I3"],
        ".",
        "? &k 'x\u{2028}   y'\n: 1\n",
    ),
    (
        "- ? &k 'x\u{2028}y'\n  : 1\n",
        &["-P", "-I3"],
        ".",
        "- ? &k 'x\u{2028}   y'\n  : 1\n",
    ),
    // Separator positions, embedded quotes, siblings, flow source.
    (
        "? &k 'x\u{2028}\u{2028}y'\n: 1\n",
        &["-P"],
        ".",
        "? &k 'x\u{2028}\u{2028}  y'\n: 1\n",
    ),
    (
        "? &k '\u{2028}x'\n: 1\n",
        &["-P"],
        ".",
        "? &k '\u{2028}  x'\n: 1\n",
    ),
    (
        "? &k 'x\u{2028}'\n: 1\n",
        &["-P"],
        ".",
        "? &k 'x\u{2028}'\n: 1\n",
    ),
    (
        "? &k 'x''\u{2028}y'\n: 1\n",
        &["-P"],
        ".",
        "? &k 'x''\u{2028}  y'\n: 1\n",
    ),
    (
        "? &k \"x\u{2028}y'z\"\n: 1\n",
        &["-P"],
        ".",
        "? &k 'x\u{2028}  y''z'\n: 1\n",
    ),
    (
        "b: 2\n? &k 'x\u{2028}y'\n: 1\n",
        &["-P"],
        ".",
        "b: 2\n? &k 'x\u{2028}  y'\n: 1\n",
    ),
    (
        "{? &k 'x\u{2028}y': 1}\n",
        &["-P"],
        ".",
        "? &k 'x\u{2028}  y'\n: 1\n",
    ),
    // Writes with and without `-P`.
    (
        "? &k 'x\u{2028}y'\n: 1\n",
        &["-P"],
        ".z = 2",
        "? &k 'x\u{2028}  y'\n: 1\nz: 2\n",
    ),
    (
        "? &k \"x\u{2028}y\"\n: 1\n",
        &["-P"],
        ".z = 2",
        "? &k 'x\u{2028}  y'\n: 1\nz: 2\n",
    ),
    (
        "z:\n  ? &k 'x\u{2028}y'\n  : 1\n",
        &["-P"],
        ".w = 2",
        "z:\n  ? &k 'x\u{2028}    y'\n  : 1\nw: 2\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        ".z = 2",
        "? 'x\u{2028}  y'\n: 1\nz: 2\n",
    ),
    (
        "? &k 'x\u{2028}y'\n: 1\n",
        &[],
        ".z = 2",
        "? &k 'x\u{2028}  y'\n: 1\nz: 2\n",
    ),
    (
        "? !t 'x\u{2028}y'\n: 1\n",
        &[],
        ".z = 2",
        "? !t 'x\u{2028}  y'\n: 1\nz: 2\n",
    ),
    (
        "? &k !!str 'x\u{2028}y'\n: 1\n",
        &[],
        ".z = 2",
        "? &k !!str 'x\u{2028}  y'\n: 1\nz: 2\n",
    ),
    (
        "? &k \"x\u{2028}y\"\n: 1\n",
        &[],
        ".z = 2",
        "? &k \"x\\Ly\"\n: 1\nz: 2\n",
    ),
    (
        "? &k 'x\u{2028}y'\n: *k\n",
        &["-P"],
        ".",
        "? &k 'x\u{2028}  y'\n: *k\n",
    ),
    (
        "? &k 'x\u{2028}y'\n: *k\n",
        &[],
        ".z = 2",
        "? &k 'x\u{2028}  y'\n: *k\nz: 2\n",
    ),
    // Anchored/tagged keys holding LF/NEL/CR under `-P`.
    (
        "? &k \"x\\ny\"\n: 1\n",
        &["-P"],
        ".",
        "? &k |-\n  x\n  y\n: 1\n",
    ),
    (
        "? !t \"x\\ny\"\n: 1\n",
        &["-P"],
        ".",
        "? !t |-\n  x\n  y\n: 1\n",
    ),
    (
        "? &k \" x\\ny\"\n: 1\n",
        &["-P"],
        ".",
        "? &k |2-\n   x\n  y\n: 1\n",
    ),
    (
        "? &k \" x\\ny\"\n: 1\n",
        &["-P", "-I4"],
        ".",
        "? &k |4-\n     x\n    y\n: 1\n",
    ),
    (
        "? &k \"x\\Ny\"\n: 1\n",
        &["-P"],
        ".",
        "? &k \"x\\Ny\"\n: 1\n",
    ),
    (
        "? &k \"x\\ry\"\n: 1\n",
        &["-P"],
        ".",
        "? &k \"x\\ry\"\n: 1\n",
    ),
    // Non-separator anchored keys stay unchanged under `-P`.
    ("&k 'foo': 1\n", &["-P"], ".", "&k foo: 1\n"),
    ("&k \"foo\": 1\n", &["-P"], ".", "&k foo: 1\n"),
    ("? &k 'foo'\n: 1\n", &["-P"], ".", "&k foo: 1\n"),
    ("&k 'x y': 1\n", &["-P"], ".", "&k x y: 1\n"),
    ("&k 'a: b': 1\n", &["-P"], ".", "&k 'a: b': 1\n"),
];

#[test]
fn pretty_print_keeps_quotes_on_anchored_and_tagged_separator_keys_4913() -> Result<()> {
    for (input, extra, filter, want) in PRETTY_ROWS {
        let (out, code) = run_yq_stdin(filter, input, extra)?;
        assert_eq!(code, 0, "{input:?} {extra:?} {filter}");
        assert_eq!(out, *want, "{input:?} {extra:?} {filter}");
    }
    Ok(())
}

/// `keys | . style="flow"` (and flow-styled sequences holding U+2028/U+2029) writes the flow list
/// with go-yaml's continuation indent, keeping key quoting, anchors and tags.
const KEYS_FLOW_ROWS: &[Row] = &[
    // Basic single-quoted U+2028/U+2029 keys.
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "['x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\nb: 2\n",
        &[],
        "keys | . style=\"flow\"",
        "['x\u{2028}    y', b]\n",
    ),
    (
        "b: 2\n? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[b, 'x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2029}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "['x\u{2029}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n? 'a\u{2029}b'\n: 2\n",
        &[],
        "keys | . style=\"flow\"",
        "['x\u{2028}    y', 'a\u{2029}    b']\n",
    ),
    // Indent widths.
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-I1"],
        "keys | . style=\"flow\"",
        "['x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-I3"],
        "keys | . style=\"flow\"",
        "['x\u{2028}      y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-I4"],
        "keys | . style=\"flow\"",
        "['x\u{2028}        y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-I0"],
        "keys | . style=\"flow\"",
        "['x\u{2028}        y']\n",
    ),
    // Edge positions and quotes.
    (
        "? 'x\u{2028}\u{2028}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "['x\u{2028}\u{2028}    y']\n",
    ),
    (
        "? '\u{2028}x'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "['\u{2028}    x']\n",
    ),
    (
        "? 'x\u{2028}'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "['x\u{2028}']\n",
    ),
    (
        "? 'x''\u{2028}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "['x''\u{2028}    y']\n",
    ),
    (
        "? ''\n: 1\n? 'x\u{2028}y'\n: 2\n",
        &[],
        "keys | . style=\"flow\"",
        "['', 'x\u{2028}    y']\n",
    ),
    // Anchors and tags.
    (
        "? &k 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[&k 'x\u{2028}    y']\n",
    ),
    (
        "? !!str 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[!!str 'x\u{2028}    y']\n",
    ),
    (
        "? !t 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[!t 'x\u{2028}    y']\n",
    ),
    (
        "? &k !!str 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[&k !!str 'x\u{2028}    y']\n",
    ),
    (
        "? &k !t 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[&k !t 'x\u{2028}    y']\n",
    ),
    (
        "? &k 'x\u{2028}y'\n: *k\n",
        &[],
        "keys | . style=\"flow\"",
        "[&k 'x\u{2028}    y']\n",
    ),
    // Double-quoted keys.
    (
        "? \"x\u{2028}y\"\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[\"x\\Ly\"]\n",
    ),
    (
        "? \"x\\u2028y\"\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[\"x\\Ly\"]\n",
    ),
    (
        "? \"x\u{2029}y\"\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[\"x\\Py\"]\n",
    ),
    (
        "? &k \"x\u{2028}y\"\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[&k \"x\\Ly\"]\n",
    ),
    (
        "? \"x\\u2028 y\"\n: 1\n",
        &[],
        "keys | . style=\"flow\"",
        "[\"x\\L y\"]\n",
    ),
    // Nested navigation, `-P`, `-p=json`, `-o=json`, flow source.
    (
        "z:\n  ? 'x\u{2028}y'\n  : 1\n",
        &[],
        ".z | keys | . style=\"flow\"",
        "['x\u{2028}    y']\n",
    ),
    (
        "a:\n  b:\n    ? 'x\u{2028}y'\n    : 1\n",
        &[],
        ".a.b | keys | . style=\"flow\"",
        "['x\u{2028}    y']\n",
    ),
    (
        "z:\n  ? 'x\u{2028}y'\n  : 1\n",
        &["-I4"],
        ".z | keys | . style=\"flow\"",
        "['x\u{2028}        y']\n",
    ),
    (
        "z:\n  ? 'x\u{2028}y'\n  : 1\n",
        &["-P"],
        ".z | keys | . style=\"flow\"",
        "- 'x\u{2028}  y'\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-P"],
        "keys | . style=\"flow\"",
        "- 'x\u{2028}  y'\n",
    ),
    (
        "{\"x\\u2028y\": 1, \"b\": 2}",
        &["-p=json"],
        "keys | . style=\"flow\"",
        "['x\u{2028}    y', b]\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\nb: 2\n",
        &["-o=json", "-I0"],
        "keys | . style=\"flow\"",
        "[\"x\\u2028y\",\"b\"]\n",
    ),
    (
        "{? 'x\u{2028}y': 1, b: 2}\n",
        &[],
        "keys | . style=\"flow\"",
        "['x\u{2028}    y', b]\n",
    ),
    (
        "{? x\u{2028}y: 1, b: 2}\n",
        &[],
        "keys | . style=\"flow\"",
        "['x\u{2028}    y', b]\n",
    ),
    // Multi-stage metadata writes after `keys`.
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . | . style=\"flow\"",
        "['x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | .[] style=\"double\" | . style=\"flow\"",
        "[\"x\\Ly\"]\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | .[] style=\"\" | . style=\"flow\"",
        "['x\u{2028}    y']\n",
    ),
    (
        "? !!str 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | .[] style=\"\" | . style=\"flow\"",
        "['x\u{2028}    y']\n",
    ),
    (
        "? !t 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | .[] style=\"\" | . style=\"flow\"",
        "[!t 'x\u{2028}    y']\n",
    ),
    (
        "? \"x\\u2028 y\"\n: 1\n",
        &[],
        "keys | .[] style=\"\" | . style=\"flow\"",
        "[\"x\\L y\"]\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | .[] style=\"tagged\" | . style=\"flow\"",
        "[!!str 'x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . tag=\"!foo\" | . style=\"flow\"",
        "!foo ['x\u{2028}    y']\n",
    ),
    (
        "a: 1\nb: 2\n",
        &[],
        "keys | . style=\"flow\" | . line_comment=\"hi\"",
        "[a, b] # hi\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . style=\"flow\" | . line_comment=\"hi\"",
        "['x\u{2028}    y'] # hi\n",
    ),
    (
        "a: 1\nb: 2\n",
        &[],
        "keys | . line_comment=\"hi\"",
        "- a\n- b\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | . line_comment=\"hi\"",
        "- 'x\u{2028}  y'\n",
    ),
    (
        "a: 1\nb: 2\n",
        &["-P"],
        "keys | . style=\"flow\" | . line_comment=\"hi\"",
        "- a\n- b\n",
    ),
    // Out-of-bounds target padding after `keys`.
    (
        "a: 1\n",
        &[],
        "keys | .[2] style=\"double\"",
        "- a\n- null\n- \"null\"\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | .[2] style=\"double\"",
        "- 'x\u{2028}  y'\n- null\n- \"null\"\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys | .[2] style=\"double\" | . style=\"flow\"",
        "['x\u{2028}    y', null, \"null\"]\n",
    ),
    (
        "a: 1\n",
        &[],
        "keys | .[2] style=\"single\" | . style=\"flow\"",
        "[a, null, 'null']\n",
    ),
    (
        "a: 1\n",
        &[],
        "keys | .[2] line_comment=\"hi\"",
        "- a\n- null\n- null # hi\n",
    ),
    (
        "a: 1\n",
        &[],
        "keys | .[2] line_comment=\"hi\" | . style=\"flow\"",
        "[a, null, null, # hi\n]\n",
    ),
    // Leading `.` before `keys`.
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        ". | keys | . style=\"flow\"",
        "['x\u{2028}    y']\n",
    ),
    (
        "z:\n  ? 'x\u{2028}y'\n  : 1\n",
        &[],
        ". | .z | keys | . style=\"flow\"",
        "['x\u{2028}    y']\n",
    ),
    // Typed, merge, duplicate, empty, and sequence keys.
    (
        "1: a\ntrue: b\n~: c\n? 'x\u{2028}y'\n: d\n",
        &[],
        "keys | . style=\"flow\"",
        "[1, true, ~, 'x\u{2028}    y']\n",
    ),
    (
        "0x1f: a\n~: c\n? 'x\u{2028}y'\n: d\n",
        &[],
        "keys | . style=\"flow\"",
        "[0x1f, ~, 'x\u{2028}    y']\n",
    ),
    (
        "a: &x\n  k: 1\n<<: *x\n? 'x\u{2028}y'\n: 2\n",
        &[],
        "keys | . style=\"flow\"",
        "[a, !!merge <<, 'x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n? 'x\u{2028}y'\n: 2\n",
        &[],
        "keys | . style=\"flow\"",
        "['x\u{2028}    y', 'x\u{2028}    y']\n",
    ),
    ("{}\n", &[], "keys | . style=\"flow\"", "[]\n"),
    ("- a\n- b\n", &[], "keys | . style=\"flow\"", "[0, 1]\n"),
    // Constructions and bound assignment.
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "[keys]",
        "- - 'x\u{2028}    y'\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "[keys | . style=\"flow\"]",
        "- ['x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "[keys | (.) style=\"flow\"]",
        "- ['x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "[keys | . style=(\"flow\")]",
        "- ['x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-I4"],
        "[keys | . style=\"flow\"]",
        "- ['x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-P"],
        "[keys | . style=\"flow\"]",
        "- - 'x\u{2028}    y'\n",
    ),
    (
        "a:\n  ? 'x\u{2028}y'\n  : 1\n",
        &[],
        "[.a | keys | . style=\"flow\"]",
        "- ['x\u{2028}    y']\n",
    ),
    (
        "a:\n  ? 'x\u{2028}y'\n  : 1\n",
        &[],
        "[(.a | keys) | . style=\"flow\"]",
        "- ['x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "{\"k\": (keys | . style=\"flow\")}",
        "k: ['x\u{2028}    y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &["-I4"],
        "{\"k\": (keys | . style=\"flow\")}",
        "k: ['x\u{2028}        y']\n",
    ),
    (
        "? 'x\u{2028}y'\n: 1\n",
        &[],
        "keys as $ks | .k = $ks | .k style=\"flow\"",
        "? 'x\u{2028}  y'\n: 1\nk: ['x\u{2028}    y']\n",
    ),
    (
        "a:\n  ? 'x\u{2028}y'\n  : 1\n",
        &[],
        "(.a | keys) as $ks | .a.k = $ks | .a.k style=\"flow\"",
        "a:\n  ? 'x\u{2028}    y'\n  : 1\n  k: ['x\u{2028}      y']\n",
    ),
    (
        "a:\n  ? 'x\u{2028}y'\n  : 1\n",
        &["-I4"],
        "(.a | keys) as $ks | .a.k = $ks | .a.k style=\"flow\"",
        "a:\n    ? 'x\u{2028}        y'\n    : 1\n    k: ['x\u{2028}            y']\n",
    ),
    // Other sequences holding U+2028/U+2029 with `style="flow"` or `style="tagged"`.
    (
        "- 'x\u{2028}y'\n",
        &[],
        ". style=\"flow\"",
        "['x\u{2028}    y']\n",
    ),
    (
        "- 'x\u{2028}y'\n- b\n",
        &[],
        ". style=\"flow\"",
        "['x\u{2028}    y', b]\n",
    ),
    (
        "- 'x\u{2028}y'\n",
        &["-I4"],
        ". style=\"flow\"",
        "['x\u{2028}        y']\n",
    ),
    (
        "a:\n  - 'x\u{2028}y'\n",
        &[],
        ".a style=\"flow\"",
        "a: ['x\u{2028}    y']\n",
    ),
    (
        "a:\n  - 'x\u{2028}y'\n",
        &["-I4"],
        ".a style=\"flow\"",
        "a: ['x\u{2028}        y']\n",
    ),
    (
        "- !t 'x\u{2028}y'\n",
        &[],
        ".[] style=\"\" | . style=\"flow\"",
        "[!t 'x\u{2028}    y']\n",
    ),
    (
        "- 'x\u{2028}y'\n",
        &[],
        ".[0] style=\"tagged\" | . style=\"flow\"",
        "[!!str 'x\u{2028}    y']\n",
    ),
    (
        "- 'x\u{2028}y'\n",
        &[],
        ".[0] style=\"tagged\"",
        "- !!str 'x\u{2028}  y'\n",
    ),
    // Tagged sequence items holding U+2028 under `-I4` (block and flow).
    (
        "- !t 'x\u{2028}y'\n",
        &["-I4"],
        ".",
        "- !t 'x\u{2028}  y'\n",
    ),
    (
        "- !t 'x\u{2028}y'\n",
        &["-I4", "-P"],
        ".",
        "- !t 'x\u{2028}  y'\n",
    ),
    (
        "a:\n  - !t 'x\u{2028}y'\n",
        &["-I4"],
        ".",
        "a:\n    - !t 'x\u{2028}      y'\n",
    ),
    (
        "a:\n  - !t 'x\u{2028}y'\n",
        &["-I4", "-P"],
        ".",
        "a:\n    - !t 'x\u{2028}      y'\n",
    ),
    (
        "- !t 'x\u{2028}y'\n",
        &["-I4"],
        ".[] style=\"\"",
        "- !t 'x\u{2028}  y'\n",
    ),
    (
        "- !t 'x\u{2028}y'\n",
        &["-I4"],
        ".[] style=\"\" | . style=\"flow\"",
        "[!t 'x\u{2028}        y']\n",
    ),
    (
        "- 'x\u{2028}y'\n",
        &["-I4"],
        ".[0] style=\"tagged\"",
        "- !!str 'x\u{2028}  y'\n",
    ),
    (
        "- 'x\u{2028}y'\n",
        &["-I4"],
        ".[0] style=\"tagged\" | . style=\"flow\"",
        "[!!str 'x\u{2028}        y']\n",
    ),
    (
        "a:\n  - 'x\u{2028}y'\n",
        &["-I4"],
        ".a[0] style=\"tagged\"",
        "a:\n    - !!str 'x\u{2028}      y'\n",
    ),
    (
        "a:\n  - 'x\u{2028}y'\n",
        &["-I4"],
        ".a[0] style=\"tagged\" | .a style=\"flow\"",
        "a: [!!str 'x\u{2028}        y']\n",
    ),
];

#[test]
fn keys_flow_writes_separator_keys_with_flow_indent_4913() -> Result<()> {
    for (input, extra, filter, want) in KEYS_FLOW_ROWS {
        let (out, code) = run_yq_stdin(filter, input, extra)?;
        assert_eq!(code, 0, "{input:?} {extra:?} {filter}");
        assert_eq!(out, *want, "{input:?} {extra:?} {filter}");
    }
    Ok(())
}

#[test]
fn keys_flow_reports_invalid_style_and_scalar_input_errors_4913() -> Result<()> {
    let (out, err, code) =
        run_yq_stdin_with_stderr("keys | . style=\"bogus\"", "? 'x\u{2028}y'\n: 1\n", &[])?;
    assert_eq!((out.as_str(), code), ("", 1), "stderr: {err}");
    assert!(err.contains("unknown style bogus"), "stderr: {err}");

    for (input, filter, needle) in [
        ("42\n", "keys | . style=\"flow\"", ""),
        ("a: 1\n", "keys | .b style=\"flow\"", ""),
        ("a: 1\n", "keys | (error(\"boom\")) style=\"flow\"", "boom"),
        ("{,}\n", "keys | . style=\"flow\"", ""),
        ("[,]\n", "keys | . style=\"flow\"", ""),
        (
            "? 'x\u{2028}y'\n: 1\n",
            "keys | (.[] | select(style == \"single\")) style=\"double\"",
            "#4913",
        ),
        (
            "? 'x\u{2028}y'\n: 1\n",
            "keys | .[0] line_comment |= style",
            "#4913",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{input:?} {filter}: {err}");
        assert!(!err.is_empty(), "{input:?} {filter}: expected stderr");
        if !needle.is_empty() {
            assert!(
                err.contains(needle),
                "{input:?} {filter}: expected {needle:?} in {err:?}"
            );
        }
    }
    Ok(())
}
