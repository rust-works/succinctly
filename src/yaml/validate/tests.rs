use super::YamlValidationErrorKind::*;
use super::*;

fn kind(input: &[u8]) -> YamlValidationErrorKind {
    validate(input).unwrap_err().kind
}

// ========================================================================
// Accept battery — valid YAML the validator must NOT reject. These include
// the corpus boundary cases that earlier iterations wrongly rejected, so a
// regression fails a *named* test rather than only the corpus scoreboard.
// ========================================================================

#[test]
fn accepts_basic_structures() {
    assert!(validate(b"").is_ok());
    assert!(validate(b"# just a comment\n").is_ok());
    assert!(validate(b"a: 1\nb: 2\n").is_ok());
    assert!(validate(b"- a\n- b\n").is_ok());
    assert!(validate(b"key: \"value\"\n").is_ok());
    assert!(validate(b"key: 'value'\n").is_ok());
    assert!(validate(b"nested:\n  a: 1\n  b: 2\n").is_ok());
}

#[test]
fn accepts_same_indent_sequence_value() {
    // A block sequence value may sit at its mapping key's indentation.
    assert!(validate(b"one:\n- 2\n- 3\nfour: 5\n").is_ok()); // AZ63
                                                             // Widening the 5U3A check to end-of-input (#325) must not swallow these:
                                                             // a `-` not followed by whitespace is an ordinary plain scalar.
    assert!(validate(b"a: -1\n").is_ok());
    assert!(validate(b"a: -1").is_ok());
    assert!(validate(b"a: -x\n").is_ok());
    assert!(validate(b"a:\n  - x\n").is_ok());
    assert!(validate(b"foo:\n- 42\nbar:\n  - 44\n").is_ok()); // RLU9
    assert!(validate(b"nested sequences:\n- - - []\n- - - {}\nkey1: []\nkey2: {}\n").is_ok());
}

#[test]
fn accepts_explicit_keys_and_anchors() {
    assert!(validate(b"? a\n: -\tb\n  -  -\tc\n     - d\n").is_ok()); // A2M4
    assert!(validate(b"---\n?\n- a\n- b\n:\n- c\n- d\n").is_ok()); // 6PBE
    assert!(validate(b"&sequence\n- a\n").is_ok()); // 3R3P
    assert!(validate(b"key1: &a value\nkey2: *a\n").is_ok());
    assert!(validate(b"---\nseq:\n &anchor\n- a\n- b\n").is_ok()); // SKE5
}

/// Issue #404: the unknown-anchor rejection must not take valid input with
/// it. Two ways it could: a `*` that is plain-scalar content rather than an
/// alias, and an anchor whose definition the scanner fails to register.
/// Every case here loads under `yq` v4.53.3 (the goldens' pinned version).
#[test]
fn accepts_resolvable_aliases_and_stars_in_scalars() {
    // A `*` inside a scalar is content: `{"a":"text *star"}`.
    assert!(validate(b"a: text *star\n").is_ok());
    assert!(validate(b"a: rm *.tmp\n").is_ok());
    assert!(validate(b"a: what? *star\n").is_ok());
    // ... including on the continuation line of a multi-line plain scalar,
    // where the `*` opens the line: `{"a":"text *notanalias"}`.
    assert!(validate(b"a: text\n  *notanalias\n").is_ok());
    assert!(validate(b"a:\n  text\n  *notanalias\n").is_ok());
    assert!(validate(b"root\n*notanalias\n").is_ok()); // "root *notanalias"
    assert!(validate(b"a: text &amp more\n").is_ok());
    // An anchor defined before the alias, in each position defining one.
    assert!(validate(b"a: &x 1\nb: *x\n").is_ok());
    assert!(validate(b"- &x 1\n- *x\n").is_ok());
    assert!(validate(b"a: [&x 1, *x]\n").is_ok());
    assert!(validate(b"a: {k: &x 1, j: *x}\n").is_ok());
    assert!(validate(b"? &x k\n: *x\n").is_ok());
    // The name ends at a `: ` value indicator, as the loader's scan does —
    // registering `a:` here would reject the alias below.
    assert!(validate(b"&a: 1\nb: *a\n").is_ok());
    // Anchors carry across documents for `yq` and for the loader, so an
    // alias to an earlier document's anchor is not an unresolved one.
    assert!(validate(b"a: &x 1\n---\nb: *x\n").is_ok());
}

/// Issue #328: every shape the loader now handles must also pass the
/// validator, or `syq --validate` would reject documents `syq` reads fine.
///
/// The validator is a separate pass, so this is not implied by the parser
/// tests; it is asserted here so a later tightening of `scan_anchor` cannot
/// silently take these away.
#[test]
fn accepts_anchored_sequence_items_with_collection_values() {
    assert!(validate(b"list:\n  - &m\n    k: v\n  - *m\n").is_ok());
    assert!(validate(b"items:\n  - &m\n    - a\n    - b\n  - *m\n").is_ok());
    assert!(validate(b"items:\n  - &first {id: 1}\n  - *first\n").is_ok());
    assert!(validate(b"items:\n  - &m [1, 2]\n  - *m\n").is_ok());
    assert!(validate(b"items:\n  - &a k: v\n  - *a\n").is_ok());
    assert!(validate(b"list:\n  - &m # note: here\n    k: v\n  - *m\n").is_ok());
    assert!(validate(b"items:\n  - &m\n  - *m\n").is_ok());
    assert!(validate(b"items:\n  - &m\n").is_ok());
    assert!(validate(b"items:\n  - &m |\n    line\n  - *m\n").is_ok());
    assert!(validate(b"? k\n: - &m\n    a: 1\n").is_ok());
    assert!(validate(b"a: { &e e: f }\nb: *e\n").is_ok());
}

/// Issue #339: every shape the loader now reads as an explicit key at
/// block-sequence-item position must also pass the validator, or
/// `syq --validate` would reject documents `syq` reads fine.
///
/// The validator is a separate pass with its own line classifier, so this
/// is not implied by the parser tests — it is asserted here so a later
/// tightening of `LineKind` detection cannot silently take these away.
#[test]
fn accepts_explicit_keys_as_sequence_items() {
    assert!(validate(b"- ? e\n  : v\n").is_ok());
    assert!(validate(b"- ? e\n").is_ok());
    assert!(validate(b"- ? e\n  : v\n- x\n").is_ok());
    assert!(validate(b"- ? e\n  : v\n  ? f\n  : w\n").is_ok());
    assert!(validate(b"- ? e\n  : v\n  g: h\n").is_ok());
    assert!(validate(b"- ? e\n- ? f\n").is_ok());
    assert!(validate(b"- ?\n    e\n  : v\n").is_ok());
    assert!(validate(b"- ? \"q k\"\n  : v\n").is_ok());
    assert!(validate(b"- ? |\n    lit\n  : v\n").is_ok());
    assert!(validate(b"- ? [1, 2]\n  : v\n").is_ok());
    assert!(validate(b"-   ? e\n    : v\n").is_ok());
    assert!(validate(b"k:\n  - ? e\n    : v\n").is_ok());
    assert!(validate(b"- ? &a e\n  : v\n").is_ok());
    assert!(validate(b"- ? e\n  : &a v\n- *a\n").is_ok());
    assert!(validate(b"? k\n: - ? e\n    : v\n").is_ok());
}

/// Issue #346: the same-line spelling `? k: v`, in which the whole `k: v` is
/// a compact block mapping used as the key, must pass the validator too.
///
/// Same reason as [`accepts_explicit_keys_as_sequence_items`]: the validator
/// has its own `LineKind` classifier and does not inherit the parser fix, so
/// `syq --validate` could reject documents `syq` now reads correctly.
#[test]
fn accepts_an_explicit_key_and_its_value_indicator_on_one_line() {
    assert!(validate(b"? k: v\n").is_ok());
    assert!(validate(b"m:\n  ? k: v\n").is_ok());
    assert!(validate(b"- ? k: v\n").is_ok());
    assert!(validate(b"? k: v\n: w\n").is_ok());
    assert!(validate(b"? k: v\n  j: u\n").is_ok());
    assert!(validate(b"? k: v\nj: u\n").is_ok());
    assert!(validate(b"?   k: v\n    j: u\n: w\n").is_ok());
    assert!(validate(b"? \"a\": v\n").is_ok());
    assert!(validate(b"? 'a': v\n").is_ok());
    assert!(validate(b"? : x\n").is_ok());
    // The value indicator carries the same spelling
    assert!(validate(b"? a\n: b: c\n").is_ok());
    assert!(validate(b"? a: b\n: c: d\n").is_ok());
    // YAML Test Suite case V9D5 - needs the key and value arms together
    assert!(validate(b"- sun: yellow\n- ? earth: blue\n  : moon: white\n").is_ok());
    assert!(validate(b"? - a: b\n: v\n").is_ok());
    assert!(validate(b"- ? k: v\n- z\n").is_ok());
    assert!(validate(b"? k: v\r\n: w\r\n").is_ok());
}

#[test]
fn accepts_multiline_and_folded_scalars() {
    assert!(validate(b"a\nb\n c\nd\n\ne\n").is_ok()); // 9YRD plain multiline
    assert!(validate(b"a: b\n c\nd:\n").is_ok()); // A984
                                                  // Root multi-line double-quoted scalar folding at column 0.
    assert!(validate(b"\"folded \nto a space,\nto a line feed\"\n").is_ok());
    assert!(validate(b"key: \"a\n  b\n  c\"\n").is_ok()); // indented continuation
}

#[test]
fn accepts_tabs_as_separation() {
    assert!(validate(b"-\t-1\n").is_ok()); // Y79Y/010: tab before a scalar
    assert!(validate(b"- foo:\t bar\n- - baz\n  -\tbaz\n").is_ok()); // 6BCT
    assert!(validate(b"foo:\n \tbar\n").is_ok()); // DK95/00: tab before scalar value
    assert!(validate(b"\t{}\n").is_ok()); // Q5MG: tab before root node
}

#[test]
fn accepts_directives_and_document_markers() {
    assert!(validate(b"%YAML 1.2\n---\nDocument\n... # Suffix\n").is_ok()); // RTP8
    assert!(validate(b"Document\n---\n# Empty\n...\n%YAML 1.2\n---\nmatches %: 20\n").is_ok()); // 6ZKB
    assert!(validate(b"---\nscalar\n%YAML 1.2\n").is_ok()); // XLQ9: %YAML as scalar content
    assert!(validate(b"%YAML 1.2 # comment\n---\n").is_ok());
}

#[test]
fn accepts_flow_collections() {
    assert!(validate(b"[a, b, c]\n").is_ok());
    assert!(validate(b"[ a, b, c, ]\n").is_ok()); // trailing comma is valid
    assert!(validate(b"{a: 1, b: 2}\n").is_ok());
    assert!(validate(b"flow: [a,\n  b,\n  c]\n").is_ok());
    assert!(validate(b"{\"foo\"\n: \"bar\"}\n").is_ok()); // 4MUZ quoted key over lines
    assert!(validate(b"[-1, -2]\n").is_ok()); // '-' starting a scalar
}

// ========================================================================
// Reject battery — one representative per rule, tagged with its corpus id.
// ========================================================================

#[test]
fn rejects_invalid_escapes() {
    assert!(matches!(
        kind(b"---\n\"\\.\"\n"),
        InvalidEscape { sequence: '.' }
    )); // 55WF
    assert!(matches!(
        kind(b"---\ndouble: \"quoted \\' scalar\"\n"),
        InvalidEscape { sequence: '\'' }
    )); // HRE5
}

#[test]
fn rejects_invalid_escape_decodes_multibyte_char_1422() {
    // The byte after `\` can be the lead byte of a multi-byte UTF-8
    // sequence; the reported `sequence` must be the real character, not
    // a Latin-1 cast of its lead byte (#1422).
    assert!(matches!(
        kind("---\na: \"\\日\"\n".as_bytes()),
        InvalidEscape { sequence: '日' }
    ));
    assert!(matches!(
        kind("---\na: \"\\🎉\"\n".as_bytes()),
        InvalidEscape { sequence: '🎉' }
    ));
}

#[test]
fn accepts_valid_escapes() {
    assert!(validate(b"a: \"tab\\tnl\\n hex \\x41 \\u0041 \\U00000041\"\n").is_ok());
    assert!(validate(b"a: \"q \\\" s \\/ b \\\\ nbsp \\_ next \\N\"\n").is_ok());
}

/// #3592: a `u`/`U` escape must name a scalar value, not just carry the right
/// number of hex digits. go-yaml (so yq) rejects a surrogate and a `U` above
/// 10FFFF at scan time; the validator used to accept both. The documents are
/// built from a backslash constant, so no escape literal sits in this source.
#[test]
fn rejects_surrogate_and_out_of_range_escapes_3592() {
    const BS: char = '\\';
    let doc = |esc: &str| format!("a: \"{BS}{esc}\"\n").into_bytes();

    for (esc, sequence) in [
        ("ud83d", 'u'),
        ("ude00", 'u'),
        ("uD83D", 'u'),
        ("ud800", 'u'),
        ("udfff", 'u'),
        ("U0000d83d", 'U'),
        ("U0000dfff", 'U'),
        ("U00110000", 'U'),
        ("UFFFFFFFF", 'U'),
    ] {
        assert!(
            matches!(kind(&doc(esc)), InvalidEscape { sequence: s } if s == sequence),
            "escape {esc} should be rejected as InvalidEscape({sequence})"
        );
    }

    // A surrogate pair is two escapes, each rejected: YAML has no pairing.
    let pair = format!("a: \"{BS}ud83d{BS}ude00\"\n").into_bytes();
    assert!(matches!(kind(&pair), InvalidEscape { sequence: 'u' }));

    // The same check applies in a key, a flow sequence and mid-string.
    let key = format!("\"{BS}ud83d\": 1\n");
    assert!(validate(key.as_bytes()).is_err());
    let flow = format!("[\"{BS}ud83d\"]\n");
    assert!(validate(flow.as_bytes()).is_err());
    let mid = format!("a: \"x{BS}ud83dy\"\n");
    assert!(validate(mid.as_bytes()).is_err());
}

/// #3592: the boundaries of the rejected ranges stay accepted -- the last
/// scalar below the surrogates, the first above them, the top of Unicode, a
/// noncharacter, and an astral escape that a naive pair check could confuse.
#[test]
fn accepts_escapes_at_the_surrogate_and_range_boundaries_3592() {
    const BS: char = '\\';
    for esc in [
        "ud7ff",
        "ue000",
        "uffff",
        "ufffe",
        "U0000d7ff",
        "U0000e000",
        "U0010ffff",
        "U0001F600",
        "x41",
        "xFF",
    ] {
        let doc = format!("a: \"{BS}{esc}\"\n");
        assert!(
            validate(doc.as_bytes()).is_ok(),
            "escape {esc} should be accepted"
        );
    }
}

/// #1636: `scan_hex_escape` used to hardcode `sequence: 'x'` regardless
/// of which escape kind (`\x`/`\u`/`\U`) called it, so a bad `\u`/`\U`
/// escape was misreported as `\x`. Only `\x` itself happened to report
/// correctly, by coincidence -- covering all three kinds here so a
/// regression in any one of them fails a named assertion.
#[test]
fn rejects_bad_hex_digit_reports_the_real_escape_kind_1636() {
    assert!(matches!(
        kind(b"---\na: \"\\xZZ\"\n"),
        InvalidEscape { sequence: 'x' }
    ));
    assert!(matches!(
        kind(b"---\na: \"\\uZZZZ\"\n"),
        InvalidEscape { sequence: 'u' }
    ));
    assert!(matches!(
        kind(b"---\na: \"\\UZZZZZZZZ\"\n"),
        InvalidEscape { sequence: 'U' }
    ));
}

#[test]
fn rejects_quoting_and_trailing_content() {
    assert!(matches!(
        kind(b"key: \"unterminated\n"),
        UnclosedQuote { quote: '"' }
    ));
    assert!(matches!(
        kind(b"key1: \"quoted1\"\nkey2: \"quoted2\" trailing content\n"),
        TrailingContentAfterScalar
    )); // Q4CL
    assert!(matches!(kind(b"\"a\nb\": 1\n"), MultilineImplicitKey)); // 7LBH
    assert!(matches!(kind(b"'a\nb': 1\n"), MultilineImplicitKey)); // D49Q
}

#[test]
fn rejects_block_scalar_headers() {
    assert!(matches!(kind(b"--- |0\n"), InvalidBlockScalarIndent)); // 2G84/00
    assert!(matches!(kind(b"--- |10\n"), InvalidBlockScalarIndent)); // 2G84/01
    assert!(matches!(
        kind(b"block: >#comment\n  scalar\n"),
        ContentAfterBlockScalarHeader
    )); // X4QW
    assert!(matches!(
        kind(b"---\nfolded: > first line\n  second line\n"),
        ContentAfterBlockScalarHeader
    )); // S4GJ
}

#[test]
fn accepts_valid_block_scalars() {
    assert!(validate(b"a: |\n  text\n  more\n").is_ok());
    assert!(validate(b"a: >2-\n  folded\n").is_ok());
    assert!(validate(b"a: | # comment\n  text\nb: c\n").is_ok());
}

#[test]
fn rejects_flow_wellformedness() {
    assert!(matches!(kind(b"---\n[ , a, b, c ]\n"), UnexpectedFlowComma)); // 9MAG
    assert!(matches!(
        kind(b"---\n[ a, b, c, , ]\n"),
        UnexpectedFlowComma
    )); // CTN5
    assert!(matches!(
        kind(b"---\n[ a, b, c ] ]\n"),
        UnbalancedFlow { found: ']' }
    )); // 4H7K
    assert!(matches!(
        kind(b"---\n[ a, b, c,#invalid\n]\n"),
        CommentNotSeparated
    )); // CVW2
    assert!(matches!(
        kind(b"[-]\n"),
        UnexpectedCharacter { found: '-', .. }
    )); // YJV2
    assert!(matches!(kind(b"[ a, b"), UnclosedFlow { bracket: '[' }));
}

/// #1636 review: `check_after_top_level_flow` hardcoded `found: ']'`
/// for *any* disallowed trailing content after *any* top-level flow
/// collection closes -- the same "hardcoded literal instead of the
/// actual character" bug #1636 fixed for `InvalidEscape`, found a
/// second time in this file during that fix's own review. The
/// pre-existing `rejects_flow_wellformedness` case (4H7K) never
/// caught this because its trailing content coincidentally *was* `]`.
#[test]
fn rejects_unbalanced_flow_reports_the_real_trailing_byte_1636() {
    assert!(matches!(kind(b"[a, b] x\n"), UnbalancedFlow { found: 'x' }));
    // The shared call site fires for `{...}` too, not just `[...]` --
    // confirmed live to previously report `found: ']'` even though no
    // `]` appears anywhere in this input.
    assert!(matches!(kind(b"{a: 1} x\n"), UnbalancedFlow { found: 'x' }));
}

#[test]
fn rejects_nested_mapping_keys() {
    assert!(matches!(kind(b"a: b: c: d\n"), NestedMappingKey)); // ZCZ6
    assert!(matches!(kind(b"---\na: 'b': c\n"), NestedMappingKey)); // ZL4Z
}

#[test]
fn rejects_bad_indentation() {
    assert!(matches!(
        kind(b"map:\n  key1: \"quoted1\"\n key2: \"bad indentation\"\n"),
        BadIndentation
    )); // N4JP
    assert!(matches!(
        kind(b"key:\n  ok: 1\n wrong: 2\n"),
        BadIndentation
    )); // DMG6
    assert!(matches!(
        kind(b"key:\n - bar\n - baz\n invalid\n"),
        BadIndentation
    )); // 6S55
    assert!(matches!(
        kind(b"---\nquoted: \"a\nb\nc\"\n"),
        BadIndentation
    )); // QB6E
}

#[test]
fn rejects_second_root_node() {
    assert!(matches!(kind(b"foo:\n  bar\ninvalid\n"), TrailingContent)); // 236B
    assert!(matches!(
        kind(b"- item1\n- item2\ninvalid: x\n"),
        TrailingContent
    )); // BD7L
    assert!(matches!(
        kind(b"- item1\n- item2\ninvalid\n"),
        TrailingContent
    )); // TD5N
    assert!(matches!(kind(b"a\nb: 1\nc\n d: 1\n"), TrailingContent)); // G7JE
    assert!(matches!(kind(b"key: - a\n     - b\n"), TrailingContent)); // 5U3A
    assert!(matches!(kind(b"a: - x\n"), TrailingContent)); // 5U3A, single line
    assert!(matches!(kind(b"a: -\n"), TrailingContent)); // bare `-` as value
    assert!(matches!(kind(b"a: -"), TrailingContent)); // ...and at end of input (#325)
    assert!(matches!(
        kind(b"word1  # comment\nword2\n"),
        TrailingContent
    )); // BS4K

    // #382: line_kind used to scan straight through this quoted scalar's
    // own line break (absorbed inside what it wrongly treated as a fresh
    // reopened quote on line 2), landing on line 3's `c:` and reporting
    // Map for line 1 — silently accepting an incompatible second root.
    assert!(matches!(
        kind(b"\"line one\n line two\"\nc: d\n"),
        TrailingContent
    ));
    assert!(matches!(
        kind(b"'line one\n line two'\nc: d\n"),
        TrailingContent
    ));
}

/// #382: `line_kind`'s quote arms used to trigger on *any* `"`/`'` byte,
/// unlike `line_is_structural`'s `after_separation` gating — so a quote
/// glued to preceding scalar content was misread as opening a span,
/// swallowing the line's real `:` and wrongly rejecting the entry after it.
#[test]
fn accepts_a_glued_quote_before_the_real_value_indicator() {
    assert!(validate(b"foo'bar: baz\nqux: quux\n").is_ok());
    assert!(validate(b"foo\"bar: baz\nqux: quux\n").is_ok());
}

#[test]
fn rejects_tabs_in_indentation() {
    assert!(matches!(kind(b"-\t-\n"), TabInIndentation)); // Y79Y/004
    assert!(matches!(kind(b"?\tkey:\n"), TabInIndentation)); // Y79Y/008
    assert!(matches!(
        kind(b"foo:\n  a: 1\n  \tb: 2\n"),
        TabInIndentation
    )); // DK95/06
}

#[test]
fn rejects_anchor_placement() {
    assert!(matches!(
        kind(b"key1: &a value\nkey2: &b *a\n"),
        AnchorOnAlias
    )); // SR86
    assert!(matches!(
        kind(b"&anchor - sequence entry\n"),
        MisplacedAnchor
    )); // SY6V

    // #452: `scan_flow`'s `&` arm (shared by `[...]` and `{...}`) had no
    // placement check — it recorded the anchor and read a following
    // `*alias` as an ordinary reference, which also passed the unrelated
    // #404 unknown-anchor check since the anchor was just registered into
    // scope.
    assert!(matches!(kind(b"[&a *a]\n"), AnchorOnAlias));
    assert!(matches!(kind(b"{k: &a *a}\n"), AnchorOnAlias));
}

/// #452: unlike block's `scan_anchor`, which skips only same-line
/// spaces/tabs before this check, flow's equivalent runs after
/// `skip_flow_ws`, which also crosses line breaks and comments — so an
/// anchor and alias split across either still decorate the same node and
/// must still be rejected, with the error still pointing at the `*`.
#[test]
fn rejects_anchor_on_alias_across_flow_separation() {
    for input in [&b"[&a\n*a]\n"[..], b"[&a # note\n*a]\n"] {
        let err = validate(input).unwrap_err();
        let shown = String::from_utf8_lossy(input);
        assert!(
            matches!(err.kind, AnchorOnAlias),
            "{shown:?}: {:?}",
            err.kind
        );
        assert_eq!(
            input.get(err.position.offset),
            Some(&b'*'),
            "{shown:?}: error should point at the alias sigil, not {:?}",
            err.position
        );
    }
}

/// Issue #404: an alias naming an anchor that is not in scope. `yq` v4.53.3
/// rejects every case below with `unknown anchor 'nope' referenced`, and
/// `yaml validate` is documented as the yq-conformance gate, so accepting
/// them left a CI check green on input `yq` refuses.
///
/// Table-driven over the positions an alias can occupy — a value, a
/// sequence item, an explicit key, an implicit key, and both flow
/// collections — because they reach the check through different scanners
/// (`scan_content_tokens` and `scan_flow`), and a position added later that
/// forgets to check fails here. The position is asserted too: reporting
/// some other plausible offset would still pass a kind-only assertion.
#[test]
fn rejects_alias_to_unknown_anchor() {
    for input in [
        &b"a: *nope\n"[..],
        b"- *nope\n",
        b"? *nope\n: v\n",
        b"*nope: v\n",
        b"a: [*nope]\n",
        b"a: {k: *nope}\n",
        b"[*nope]\n",
        b"a: &x 1\nb: [1, *nope]\n",
    ] {
        let err = validate(input).unwrap_err();
        let shown = String::from_utf8_lossy(input);
        assert!(
            matches!(&err.kind, UnknownAnchor { name } if name == "nope"),
            "{shown:?}: {:?}",
            err.kind
        );
        assert_eq!(
            input.get(err.position.offset),
            Some(&b'*'),
            "{shown:?}: error should point at the alias sigil, not {:?}",
            err.position
        );
    }
    // A forward reference: the anchor exists, but not yet. YAML 1.2 §7.1
    // requires an alias to name a *previous* anchor.
    assert!(matches!(
        kind(b"a: *x\nb: &x 5\n"),
        UnknownAnchor { name } if name == "x"
    ));
}

#[test]
fn rejects_document_and_directive_errors() {
    assert!(matches!(
        kind(b"---\nkey: value\n... invalid\n"),
        ContentAfterDocumentEnd
    )); // 3HFZ
    assert!(matches!(kind(b"%YAML 1.2\n"), MisplacedDirective)); // 9MMA
    assert!(matches!(kind(b"%YAML 1.2\n...\n"), MisplacedDirective)); // B63P
    assert!(matches!(kind(b"%YAML 1.2 foo\n---\n"), InvalidDirective)); // H7TQ
    assert!(matches!(kind(b"%YAML 1.1#...\n---\n"), InvalidDirective)); // MUS6/00
    assert!(matches!(
        kind(b"%YAML 1.2\n%YAML 1.2\n---\n"),
        DuplicateYamlDirective
    )); // SF5V
    assert!(matches!(
        kind(b"---\n\"\n---\n\"\n"),
        DocumentMarkerInScalar
    )); // 5TRB
}

// ========================================================================
// Positions, nesting cap, and Display.
// ========================================================================

#[test]
fn reports_error_position() {
    let err = validate(b"a: 1\nb: c: d\n").unwrap_err();
    assert_eq!(err.position.line, 2);
}

#[test]
fn deep_flow_nesting_errors_instead_of_overflowing() {
    let input = "[".repeat(20_000);
    assert!(matches!(
        validate(input.as_bytes()).unwrap_err().kind,
        NestingTooDeep { .. }
    ));
}

#[test]
fn deep_block_nesting_errors_instead_of_overflowing() {
    // Each level indents one more space and opens a mapping.
    let mut input = String::new();
    for i in 0..20_000 {
        for _ in 0..i {
            input.push(' ');
        }
        input.push_str("k:\n");
    }
    assert!(matches!(
        validate(input.as_bytes()).unwrap_err().kind,
        NestingTooDeep { .. }
    ));
}

#[test]
fn error_display_is_nonempty_for_all_kinds() {
    let kinds = [
        InvalidEscape { sequence: 'q' },
        UnclosedQuote { quote: '"' },
        TrailingContentAfterScalar,
        MultilineImplicitKey,
        InvalidBlockScalarIndent,
        ContentAfterBlockScalarHeader,
        CommentNotSeparated,
        UnexpectedFlowComma,
        MissingFlowSeparator,
        UnclosedFlow { bracket: '[' },
        UnbalancedFlow { found: ']' },
        BadIndentation,
        TrailingContent,
        NestedMappingKey,
        TabInIndentation,
        AnchorOnAlias,
        MisplacedAnchor,
        UnknownAnchor {
            name: "nope".into(),
        },
        ContentAfterDocumentEnd,
        MisplacedDirective,
        InvalidDirective,
        DuplicateYamlDirective,
        DocumentMarkerInScalar,
        UnexpectedCharacter {
            expected: "x",
            found: 'y',
        },
        UnexpectedEof { expected: "x" },
        InvalidUtf8 {
            reason: "invalid UTF-8 lead byte",
        },
        NestingTooDeep { limit: 128 },
    ];
    for k in &kinds {
        assert!(!k.to_string().is_empty(), "{:?}", k.to_string());
    }
    // Full error Display includes the position.
    let err = YamlValidationError {
        kind: NestedMappingKey,
        position: Position {
            offset: 3,
            line: 1,
            column: 4,
        },
    };
    assert!(err.to_string().contains("line 1"));
}

// ========================================================================
// line_is_structural vs. line_kind agreement (#382): both skip a quoted
// span via the shared quoted_span_end/after_separation, but ask different
// questions of a fresh line — pin every named point of agreement and every
// deliberate divergence, not a flat invariant (see
// tests/yaml_tab_indentation_tests.rs for why a table, not an assertion).
// ========================================================================

/// `line_kind` classifies from `self.offset`; this positions a validator
/// there directly, without driving `scan_line`'s whole state machine.
fn line_kind_at(text: &[u8], offset: usize) -> LineKind {
    let mut v = Validator::new(text);
    v.offset = offset;
    v.line_kind()
}

struct QuoteScanAgreement {
    yaml: &'static [u8],
    structural: bool,
    kind: LineKind,
    why: &'static str,
}

const QUOTE_SCAN_AGREEMENT: &[QuoteScanAgreement] = &[
    // ---- Agree: ordinary one-line shapes. ------------------------------
    QuoteScanAgreement {
        yaml: b"a: 1\n",
        structural: true,
        kind: LineKind::Map,
        why: "plain one-line entry",
    },
    QuoteScanAgreement {
        yaml: b"- a\n",
        structural: true,
        kind: LineKind::Seq,
        why: "plain sequence entry",
    },
    QuoteScanAgreement {
        yaml: b"a\n",
        structural: false,
        kind: LineKind::Scalar,
        why: "plain scalar, no indicator",
    },
    QuoteScanAgreement {
        yaml: b"\"b\": 1\n",
        structural: true,
        kind: LineKind::Map,
        why: "quoted key",
    },
    QuoteScanAgreement {
        yaml: b"'b': 1\n",
        structural: true,
        kind: LineKind::Map,
        why: "single-quoted key",
    },
    QuoteScanAgreement {
        yaml: b"\"x: y\"\n",
        structural: false,
        kind: LineKind::Scalar,
        why: "`:` inside a quoted scalar is content, not a key",
    },
    QuoteScanAgreement {
        yaml: b"foo\"bar: baz\n",
        structural: true,
        kind: LineKind::Map,
        why: "a quote glued to content is not a delimiter (#382 gating fix)",
    },
    QuoteScanAgreement {
        yaml: b"foo'bar: baz\n",
        structural: true,
        kind: LineKind::Map,
        why: "single-quoted analogue of the row above",
    },
    // ---- Agree, now that #382 fixed the cross-line fold. ---------------
    QuoteScanAgreement {
        yaml: b"\"a\n b\": v\n",
        structural: false,
        kind: LineKind::Map,
        why: "multi-line quoted key: a node to line_is_structural (stops \
                  at the break) but a Map to line_kind, which now correctly \
                  follows the close (#382)",
    },
    QuoteScanAgreement {
        yaml: b"'a\n b': v\n",
        structural: false,
        kind: LineKind::Map,
        why: "single-quoted analogue",
    },
    QuoteScanAgreement {
        yaml: b"\"a\n b\"\n",
        structural: false,
        kind: LineKind::Scalar,
        why: "multi-line quoted scalar with no following `:`",
    },
    QuoteScanAgreement {
        yaml: b"\"ab",
        structural: false,
        kind: LineKind::Scalar,
        why: "unterminated quote, no close anywhere in the input: both \
                  scans give up and treat the line as a non-structural \
                  scalar rather than hunting past end of input",
    },
    // ---- Named, legitimate divergences (#382 leaves these alone). ------
    QuoteScanAgreement {
        yaml: b"{a: 1}\n",
        structural: false,
        kind: LineKind::Map,
        why: "flow mapping: not structural to line_is_structural (a tab \
                  before it is legal separation, Q5MG/6CA3), but line_kind \
                  has no flow-node early return and reports Map",
    },
    QuoteScanAgreement {
        yaml: b"? k\n",
        structural: false,
        kind: LineKind::Map,
        why: "leading `?`: line_kind recognizes it directly; \
                  line_is_structural only recognizes `-`, so a leading `?` \
                  falls through to its `:` scan and finds none here",
    },
];

#[test]
fn line_is_structural_and_line_kind_agree_except_where_named() {
    let mut wrong = Vec::new();
    for row in QUOTE_SCAN_AGREEMENT {
        let text = String::from_utf8_lossy(row.yaml);
        let structural = crate::yaml::line_is_structural(row.yaml, 0);
        let actual_kind = line_kind_at(row.yaml, 0);
        if structural != row.structural {
            wrong.push(format!(
                "  {text:?}: line_is_structural = {structural}, expected {} — {}",
                row.structural, row.why
            ));
        }
        if actual_kind != row.kind {
            wrong.push(format!(
                "  {text:?}: line_kind = {actual_kind:?}, expected {:?} — {}",
                row.kind, row.why
            ));
        }
    }
    assert!(wrong.is_empty(), "verdicts changed:\n{}", wrong.join("\n"));
}
