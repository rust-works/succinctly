use super::*;

/// #6349: `build_yq` reads a run of leading `---` markers as one document, as yq's header slurp
/// does; `build` keeps the YAML spec's reading (a null document per marker), and a marker
/// after the first content line or after an empty later document is a document in both.
#[test]
fn test_a_run_of_leading_markers_is_one_document_for_yq_only_6349() {
    for (yaml, yq_docs, spec_docs) in [
        (&b"---\n---\nx\n"[..], 1, 2),
        (b"---\n---\n", 1, 2),
        (b"---\n---\n---\nx\n", 1, 3),
        (b"---\n# c\n---\nx\n", 1, 2),
        (b"---\n--- x\ny\n", 1, 2),
        (b"---\n---\nx\n---\ny\n", 2, 3),
        // Not a leading run: the same in both.
        (b"x\n---\n---\ny\n", 3, 3),
        (b"---\nx\n---\n---\ny\n", 3, 3),
        (b"---\nx\n", 1, 1),
        // A property between the markers is content, though it writes no node.
        (b"---\n&a\n---\nx\n", 2, 2),
        (b"---\n!!str\n---\nx\n", 2, 2),
    ] {
        let count = |index: crate::yaml::YamlIndex| index.document_starts().len();
        assert_eq!(
            count(crate::yaml::YamlIndex::build_yq(yaml).unwrap()),
            yq_docs,
            "build_yq {:?}",
            String::from_utf8_lossy(yaml)
        );
        assert_eq!(
            count(crate::yaml::YamlIndex::build(yaml).unwrap()),
            spec_docs,
            "build {:?}",
            String::from_utf8_lossy(yaml)
        );
    }
}

/// #5357: behind a byte-order mark yq's header slurp finds no head, so no line is "more of the
/// head": a run of leading `---` markers is a null document per marker, as the YAML spec reads
/// it (the document counts of `build`), and the index has no header. A `...` that opens the
/// stream is still the first token go-yaml sees, which has no node to close, so it stays an
/// error; the rest of yq's reading (a tab, a directive without its `---`) is `build_yq`'s.
#[test]
fn test_after_a_bom_the_leading_markers_are_not_a_head_5357() {
    for yaml in [
        &b"---\n---\nx\n"[..],
        b"---\n---\n",
        b"---\n---\n---\nx\n",
        b"---\n# c\n---\nx\n",
        b"---\n--- x\ny\n",
        b"---\nx\n",
        b"x\n---\n---\ny\n",
    ] {
        let docs = |index: crate::yaml::YamlIndex| index.document_starts().len();
        assert_eq!(
            docs(crate::yaml::YamlIndex::build_yq_after_bom(yaml).unwrap()),
            docs(crate::yaml::YamlIndex::build(yaml).unwrap()),
            "{:?}",
            String::from_utf8_lossy(yaml)
        );
    }
    // The head's other rules go with it: `...` after a leading `---` closes an empty document
    // here, where `build_yq` reads the `---` as head and has nothing for `...` to close.
    let yaml = b"---\n...\n---\nx\n";
    let docs = |index: crate::yaml::YamlIndex| index.document_starts().len();
    assert_eq!(
        docs(crate::yaml::YamlIndex::build_yq_after_bom(yaml).unwrap()),
        2
    );
    assert!(crate::yaml::YamlIndex::build_yq(yaml).is_err());
    // Still an error with nothing before it.
    for yaml in [&b"...\n"[..], b"\n...\n", b"# c\n...\n"] {
        assert!(
            crate::yaml::YamlIndex::build_yq_after_bom(yaml).is_err(),
            "{:?}",
            String::from_utf8_lossy(yaml)
        );
    }
}

/// #6369: the eight-bytes-a-step walk stops where the plain skip does, and its flag is exactly
/// whether a NEL, LS or PS lies in the line it passed, under both `HAS_CR` specializations (a
/// CR is a break only under `true`). The pieces are the bytes the word tests could confuse for
/// each other: the lead bytes with and without their continuation, an em dash, and a byte one
/// bit from a break, at every offset in a word and across word ends.
#[test]
fn skip_to_eol_noting_unicode_break_agrees_with_the_plain_skip_6369() {
    fn check<const HAS_CR: bool>(bytes: &[u8], from: usize) {
        let mut plain_pos = from;
        while plain_pos < bytes.len() && !Parser::<HAS_CR>::is_break(bytes[plain_pos]) {
            plain_pos += 1;
        }
        let mut fast = Parser::<HAS_CR>::new(bytes);
        fast.pos = from;
        let mut saw = false;
        fast.skip_to_eol_noting_unicode_break(&mut saw);
        assert_eq!(
            fast.pos, plain_pos,
            "{bytes:?} from {from} (HAS_CR {HAS_CR})"
        );
        let want = (from..plain_pos).any(|i| block_unicode::unicode_break_len(bytes, i) > 0);
        assert_eq!(saw, want, "{bytes:?} from {from} (HAS_CR {HAS_CR})");
    }
    let pieces: [&[u8]; 14] = [
        b"a",
        b"x",
        b" ",
        b"\t",
        b"\n",
        b"\r",
        &[0xC2],
        &[0xC2, 0x85],
        &[0xE2],
        &[0xE2, 0x80],
        &[0xE2, 0x80, 0xA8],
        &[0xE2, 0x80, 0xA9],
        &[0xE2, 0x80, 0x94],
        &[0x8A],
    ];
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut with_break = 0;
    for _ in 0..6000 {
        let mut bytes: Vec<u8> = Vec::new();
        for _ in 0..(next() % 14) {
            // mostly plain text, so each piece lands at every alignment
            if next() % 3 == 0 {
                bytes.extend_from_slice(pieces[(next() % pieces.len() as u64) as usize]);
            } else {
                bytes.push(b'x');
            }
        }
        for from in 0..=bytes.len() {
            check::<true>(&bytes, from);
            // `Parser::<false>` is built for input without a CR or Unicode line break only.
            if !bytes.contains(&b'\r') && !block_unicode::contains_unicode_break(&bytes) {
                check::<false>(&bytes, from);
            }
        }
        with_break +=
            usize::from((0..bytes.len()).any(|i| block_unicode::unicode_break_len(&bytes, i) > 0));
    }
    assert!(with_break > 500, "only {with_break} inputs held a break");
}

/// #6348: a block scalar header holds one chomping character, one digit 1-9, blanks, a comment
/// and the line break. Anything else is refused at the parser, whatever the caller, in every
/// position a block scalar can open: this pins the loop's own one-of-each guards apart from the
/// post-check that backs them.
#[test]
fn test_a_block_scalar_header_with_anything_else_is_refused_6348() {
    for yaml in [
        &b"a: |  x\n  y\n"[..],
        b"a: |x\n  y\n",
        b"a: |--\n  x\n",
        b"a: |-+\n  x\n",
        b"a: |+-\n  x\n",
        b"a: |22\n  x\n",
        b"a: |0\n  x\n",
        b"a: |-1-\n  x\n",
        b"a: |1-1\n  x\n",
        b"a: !!str |  x\n  y\n",
        b"a: &x |  x\n  y\n",
        b"- |  x\n  y\n",
        b"- &a |--\n  y\n",
        b"? |0\n  x\n: 1\n",
        b"|  x\n  y\n",
        b"--- |  x\n  y\n",
        b"a:\n  b: |  q\n    r\n",
    ] {
        assert!(
            crate::yaml::YamlIndex::build(yaml).is_err(),
            "{:?} should be refused",
            String::from_utf8_lossy(yaml)
        );
    }
}

/// #6348: the refusal's controls: indicators in either order, blanks, a tab and a comment (with
/// or without a space before `#`, as yq reads it) before the break all still parse.
#[test]
fn test_a_block_scalar_header_of_indicators_blanks_and_a_comment_still_parses_6348() {
    for yaml in [
        &b"a: |1-\n  x\n"[..],
        b"a: |-1\n  x\n",
        b"a: |+2\n   x\n",
        b"a: |#c\n  x\n",
        b"a: | #c\n  x\n",
        b"a: |\t# c\n  x\n",
        b"a: |  \n  x\n",
        b"a: |\t\n  x\n",
        b"a: !!str |-\n  x\n",
        b"a: &x |#c\n  x\n",
        b"- >+\n  x\n\n",
        b"a: |",
    ] {
        assert!(
            crate::yaml::YamlIndex::build(yaml).is_ok(),
            "{:?} should parse",
            String::from_utf8_lossy(yaml)
        );
    }
}

/// #5062: a `: ` inside a trailing comment does not make a plain scalar a mapping key. yq v4.53.3
/// reads each of these; they were rejected as `key without value`. `a#b: c` (no space before `#`)
/// is still the key `a#b`.
#[test]
fn test_comment_colon_after_a_plain_scalar_is_not_a_key_5062() {
    for yaml in [
        &b"- a # b: c\n"[..],
        b"a # b: c\n",
        b"k:\n  a # b: c\n",
        b"- - a # b: c\n",
        b"- a\t# b: c\n",
        b"- &x a # b: c\n",
        b"- !t a # b: c\n",
        b"? a # b: c\n",
        b"- ubuntu-22.04-arm # TODO: update to 24.04 when https://github.com/x/y solved\n",
    ] {
        assert!(
            build_semi_index(yaml).is_ok(),
            "{:?}",
            String::from_utf8_lossy(yaml)
        );
    }
    let index = crate::yaml::YamlIndex::build(b"- a#b: c\n").unwrap();
    let root = index.root(b"- a#b: c\n");
    let crate::yaml::light::YamlValue::Sequence(docs) = root.value() else {
        panic!("virtual document sequence");
    };
    let (doc, _) = docs.uncons_cursor().unwrap();
    let crate::yaml::light::YamlValue::Sequence(items) = doc.value() else {
        panic!("a sequence document");
    };
    let (item, _) = items.uncons_cursor().unwrap();
    assert!(matches!(
        item.value(),
        crate::yaml::light::YamlValue::Mapping(_)
    ));
}

#[test]
fn test_simple_mapping() {
    let yaml = b"name: Alice";
    let result = build_semi_index(yaml);
    assert!(result.is_ok());
    let index = result.unwrap();
    assert!(index.bp_len > 0);
}

#[test]
fn test_simple_sequence() {
    let yaml = b"- item1\n- item2";
    let result = build_semi_index(yaml);
    assert!(result.is_ok());
}

#[test]
fn test_nested_mapping() {
    let yaml = b"person:\n  name: Alice\n  age: 30";
    let result = build_semi_index(yaml);
    assert!(result.is_ok());
}

#[test]
fn test_double_quoted_string() {
    let yaml = b"name: \"Alice\"";
    let result = build_semi_index(yaml);
    assert!(result.is_ok());
}

#[test]
fn test_single_quoted_string() {
    let yaml = b"name: 'Alice'";
    let result = build_semi_index(yaml);
    assert!(result.is_ok());
}

/// Escape introducer boundary captured against yq v4.53.3 (#3394).
#[test]
fn test_json_strict_escape_byte_matrix_3394() {
    for byte in 0..=u8::MAX {
        // Exercise both quoted mapping keys and values. A raw CR outside
        // the string selects HAS_CR even when the escape byte is not CR.
        for prefix in [b"".as_slice(), b"\r".as_slice()] {
            for (head, tail) in [
                (b"{\"a\":\"x\\".as_slice(), b"y\"}".as_slice()),
                (b"{\"x\\".as_slice(), b"y\":1}".as_slice()),
            ] {
                let mut input = prefix.to_vec();
                input.extend_from_slice(head);
                input.push(byte);
                if byte == b'u' {
                    input.extend_from_slice(b"0061");
                }
                input.extend_from_slice(tail);
                let result = build_semi_index_json_strict(&input);
                let valid = matches!(
                    byte,
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' | b'u'
                );
                if valid {
                    // Decoding/output of accepted escapes is checked by
                    // the CLI regression; here we test the parser boundary.
                    assert!(result.is_ok(), "byte {byte:#04x}: {result:?}");
                } else {
                    assert!(
                        matches!(result, Err(YamlError::UnexpectedCharacter {
                        offset,
                        context: "escape sequence in JSON string",
                        ..
                    }) if offset == prefix.len() + head.len()),
                        "byte {byte:#04x}: {result:?}"
                    );
                }
            }
        }
    }
}

/// #8511: `\u` under `json_strict` (`-p json`) requires four ASCII hex digits in keys and
/// values alike, while keeping UTF-16 surrogates accepted for Go-compatible decoding (#3589).
#[test]
fn test_json_strict_u_escape_hex_digits_8511() {
    for valid in [
        br#"{"a":"\u0041"}"#.as_slice(),
        br#"{"\u0041":1}"#.as_slice(),
        br#"{"a":"\uD800"}"#.as_slice(),
        br#"{"\uD800":1}"#.as_slice(),
        br#"{"a":"\uDC00"}"#.as_slice(),
        br#"{"\uDC00":1}"#.as_slice(),
        br#"{"a":"\uD83D\uDE00"}"#.as_slice(),
        br#"{"\uD83D\uDE00":1}"#.as_slice(),
    ] {
        assert!(
            build_semi_index_json_strict(valid).is_ok(),
            "expected ok for {}",
            core::str::from_utf8(valid).unwrap()
        );
    }
    for invalid in [
        br#"{"a":"\u00zz"}"#.as_slice(),
        br#"{"\u00zz":1}"#.as_slice(),
        br#"{"a":"\u12"}"#.as_slice(),
        br#"{"\u12":1}"#.as_slice(),
        br#"{"\u":1}"#.as_slice(),
        br#"{"\uD83D\u00zz":1}"#.as_slice(),
        br#"{"\uD83D\u12":1}"#.as_slice(),
    ] {
        let err = build_semi_index_json_strict(invalid).unwrap_err();
        assert!(
            matches!(
                err,
                YamlError::UnexpectedCharacter {
                    context: "escape sequence in JSON string",
                    ..
                }
            ),
            "expected JSON escape error for {}, got {err:?}",
            core::str::from_utf8(invalid).unwrap()
        );
    }
}

/// #8801: `build_semi_index_yq` rejects bad escapes, while `build_semi_index` (library YAML
/// 1.2) and `build_semi_index_yq_lossy_escapes` (`yq-locate`, #1759) keep accepting them.
#[test]
fn test_yq_escape_check_mode_boundary_8801() {
    let bad = br#""a\qb": 1"#;
    assert!(build_semi_index(bad).is_ok());
    assert!(build_semi_index_yq_lossy_escapes(bad).is_ok());
    assert!(matches!(
        build_semi_index_yq(bad),
        Err(YamlError::UnexpectedCharacter {
            context: "found unknown escape character",
            ..
        })
    ));
    assert!(matches!(
        build_semi_index_yq_no_head(bad),
        Err(YamlError::UnexpectedCharacter {
            context: "found unknown escape character",
            ..
        })
    ));
    // `\'` (#8759) stays accepted in yq mode.
    assert!(build_semi_index_yq(br#""a\'c": 1"#).is_ok());
    // `\/` (#8802) is refused in yq YAML mode, while library YAML 1.2, lossy `yq-locate`,
    // and strict JSON keep accepting it.
    let slash = br#""a\/b": 1"#;
    assert!(build_semi_index(slash).is_ok());
    assert!(build_semi_index_yq_lossy_escapes(slash).is_ok());
    assert!(build_semi_index_json_strict(br#"{"a\/b": 1}"#).is_ok());
    assert!(matches!(
        build_semi_index_yq(slash),
        Err(YamlError::UnexpectedCharacter {
            context: "found unknown escape character",
            ..
        })
    ));
    assert!(matches!(
        build_semi_index_yq_no_head(slash),
        Err(YamlError::UnexpectedCharacter {
            context: "found unknown escape character",
            ..
        })
    ));
}

/// #2778: `json_strict_plain_scalar_ok`'s accept/reject boundary, copied
/// from the issue's pinned matrix (live against Homebrew `yq` v4.53.3 /
/// `goccy/go-json` v0.10.6). Both columns matter equally -- the accepted
/// non-RFC-8259 rows (`01`, `00`, `1.`, `-.5`, `1.e5`, `00e1`) are what
/// makes this "not strict JSON", and every rejected row is a case where
/// real yq's token scanner never reaches `ParseFloat` at all.
#[test]
fn test_json_strict_plain_scalar_ok_matrix() {
    const ACCEPT: &[&str] = &[
        "true",
        "false",
        "null",
        "0",
        "1",
        "01",
        "00",
        "1.",
        "0.",
        "00.5",
        "-01",
        "-.5",
        "-01.50e+01",
        "1.e5",
        "00e1",
        "1e-999",
        "-0",
    ];
    const REJECT: &[&str] = &[
        "a",
        "True",
        "TRUE",
        "Null",
        "NULL",
        "yes",
        "no",
        ".5",
        ".",
        ".e1",
        "+1",
        "1e",
        "0e",
        "1.e",
        "1.5e+",
        "1e+",
        "-",
        "-.",
        "--1",
        "-e1",
        "1-2",
        "1+2",
        "1..2",
        "1e1.5",
        "1e5e5",
        "1.2.3",
        "0x1A",
        "1_000",
        "NaN",
        "Infinity",
        "-Infinity",
        ".inf",
        "~",
        "nul",
        "tru",
        "",
        " ",
        "1 2",
    ];
    for s in ACCEPT {
        assert!(
            json_strict_plain_scalar_ok(s.as_bytes()),
            "{s:?} must be accepted (real yq accepts it)"
        );
    }
    for s in REJECT {
        assert!(
            !json_strict_plain_scalar_ok(s.as_bytes()),
            "{s:?} must be rejected (real yq rejects it)"
        );
    }
}

/// `1e999`/`2e308` overflow to `f64::INFINITY` in Rust rather than
/// erroring the way Go's `strconv.ParseFloat` does with `ErrRange` --
/// `is_finite()` is what turns that back into a rejection. A plain
/// `.parse::<f64>().is_ok()` predicate would wrongly accept both.
#[test]
fn test_json_strict_plain_scalar_ok_rejects_overflow() {
    assert!(!json_strict_plain_scalar_ok(b"1e999"));
    assert!(!json_strict_plain_scalar_ok(b"2e308"));
    // Underflow to zero is a real, finite value in both Go and Rust --
    // accepted by real yq (`[1e-999] -> [0]`), not a rejection case.
    assert!(json_strict_plain_scalar_ok(b"1e-999"));
}

#[test]
fn test_comment() {
    let yaml = b"# This is a comment\nname: Alice";
    let result = build_semi_index(yaml);
    assert!(result.is_ok());
}

#[test]
fn test_inline_comment() {
    let yaml = b"name: Alice # inline comment";
    let result = build_semi_index(yaml);
    assert!(result.is_ok());
}

#[test]
fn test_tab_indentation_error() {
    let yaml = b"name:\n\tvalue";
    let result = build_semi_index(yaml);
    assert!(matches!(result, Err(YamlError::TabIndentation { .. })));
}

/// #1186: unlike the genuine-indentation tab above, a tab that sits
/// between a flow collection's closing delimiter and a trailing
/// comment on the *same* line must not be misread as indentation on a
/// (nonexistent) next line.
#[test]
fn test_tab_before_trailing_comment_after_flow_collection_accepted_1186() {
    let yaml = b"a: [1, 2]\t# trailing comment\n";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "{result:?}");
}

/// #1186 regression guard: a naive fix (widening the general
/// blank/comment-line skip loop, `skip_newlines`, to treat a leading
/// tab like a space unconditionally) broke this unrelated, official
/// YAML Test Suite case (`Y79Y/000`, "Tabs in various contexts") --
/// a block scalar's own content line containing *only* a tab must
/// still be rejected, since a tab is never valid indentation there
/// either. The real fix is scoped to `reject_trailing_flow_content`
/// alone (only reachable after a flow collection's own closing
/// delimiter), which never touches block-scalar content at all.
#[test]
fn test_tab_only_block_scalar_content_line_still_rejected_1186() {
    let yaml = b"foo: |\n\t\nbar: 1\n";
    let result = build_semi_index(yaml);
    assert!(
        matches!(result, Err(YamlError::TabIndentation { .. })),
        "{result:?}"
    );
}

/// #173: a tab following the leading spaces was treated as start-of-content, so
/// this loaded as `{"a":{"\tb":1}}` — the tab folded into the key — instead of
/// being rejected as indentation.
#[test]
fn regression_issue_173_tab_after_spaces_before_a_mapping_key_is_rejected() {
    let err = build_semi_index(b"a:\n \tb: 1\n").unwrap_err();
    assert!(
        matches!(err, YamlError::TabIndentation { line: 2, offset: 4 }),
        "expected the tab at line 2 offset 4, got {err:?}"
    );
}

/// DK95/06. The conformance harness already counted this as rejected because the
/// opt-in validator caught it; after #173 the default loader catches it too.
#[test]
fn regression_issue_173_dk95_06_is_rejected_by_the_loader_not_only_the_validator() {
    let err = build_semi_index(b"foo:\n  a: 1\n  \tb: 2\n").unwrap_err();
    assert!(
        matches!(
            err,
            YamlError::TabIndentation {
                line: 3,
                offset: 14
            }
        ),
        "expected the tab at line 3 offset 14, got {err:?}"
    );
}

/// #410: the comment guard in `parse_unquoted_key` tested only for a preceding
/// space, so `a\t# c: d` loaded the comment text into the key as `{"a\t# c":"d"}`.
/// A tab starts the comment as a space does. Since #5062 the `: ` inside it no longer
/// makes the line a mapping entry at all, so it is the scalar `a`, as in yq v4.53.3
/// (it was rejected as `key without value` until then).
#[test]
fn regression_issue_410_tab_before_hash_starts_a_comment_in_a_key() {
    for yaml in [&b"a\t# c: d\n"[..], b"a # c: d\n"] {
        let index = crate::yaml::YamlIndex::build(yaml).expect("a scalar with a comment");
        let root = index.root(yaml);
        let crate::yaml::light::YamlValue::Sequence(docs) = root.value() else {
            panic!("virtual document sequence");
        };
        let (doc, _) = docs.uncons_cursor().unwrap();
        let crate::yaml::light::YamlValue::String(s) = doc.value() else {
            panic!("expected the scalar `a`, not a mapping");
        };
        assert_eq!(s.as_str().unwrap(), "a");
    }
}

/// #437: `parse_flow_unquoted_key` had no `#` arm at all, so a comment inside
/// a flow-mapping key folded into the key text, unlike its block-key (#410)
/// and flow-value siblings which both treat a whitespace-preceded `#` as a
/// comment. The comment ends the key and runs to the end of the line, so the
/// `}` after it is never read and the mapping is unterminated, as in yq
/// (#6941: it used to be reported as a key without a value, and `{k # c` / `}` is
/// the key `k` with no value).
#[test]
fn regression_issue_437_space_before_hash_starts_a_comment_in_a_flow_key() {
    let err = build_semi_index(b"{a # b: c}\n").unwrap_err();
    assert!(
        matches!(err, YamlError::UnexpectedCharacter { .. }),
        "an unterminated flow mapping, got {err:?}"
    );
}

/// #437: same gap, tab variant.
#[test]
fn regression_issue_437_tab_before_hash_starts_a_comment_in_a_flow_key() {
    let err = build_semi_index(b"{a\t# b: c}\n").unwrap_err();
    assert!(
        matches!(err, YamlError::UnexpectedCharacter { .. }),
        "an unterminated flow mapping, got {err:?}"
    );
}

/// #437: a `#` not preceded by whitespace stays ordinary key content, in flow
/// context exactly as it already does in block context (`a#b: value`).
/// Content is pinned via the CLI in
/// `hash_without_preceding_space_is_flow_key_content` (tests/yq_cli_tests.rs).
#[test]
fn hash_without_preceding_space_in_a_flow_key_still_parses() {
    let result = build_semi_index(b"{a#b: c}\n");
    assert!(
        result.is_ok(),
        "expected a#b to parse as key content: {result:?}"
    );
}

/// #437: the explicit `? key : value` flow form (`parse_explicit_flow_unquoted_key`)
/// has the same shape as the implicit key parser and was missing the same `#` arm.
#[test]
fn regression_issue_437_space_before_hash_starts_a_comment_in_an_explicit_flow_key() {
    let err = build_semi_index(b"{? a # b : c}\n").unwrap_err();
    assert!(
        matches!(err, YamlError::UnexpectedCharacter { .. }),
        "an unterminated flow mapping, got {err:?}"
    );
}

/// A tab before a sequence entry is indentation just as much as one before a
/// key. Starting at offset 0 also exercises the `line_start == 0` arm of
/// `tab_indents_block_structure`.
#[test]
fn tab_after_spaces_before_a_sequence_entry_is_rejected() {
    assert!(matches!(
        build_semi_index(b"  \t- a\n"),
        Err(YamlError::TabIndentation { .. })
    ));
}

/// Q5MG and 6CA3: a root flow node's leading separation may contain tabs. These
/// go through `count_indent`'s column-0 arm and its flow recovery, both of which
/// #173 left untouched — this pins that.
#[test]
fn a_flow_node_after_a_leading_tab_is_still_accepted() {
    assert!(build_semi_index(b"\t{}\n").is_ok());
    assert!(build_semi_index(b"\t[\n\t]\n").is_ok());
}

/// A quoted scalar after the tab is a *node*, so the tab is separation — the `:`
/// inside the quotes is content, not a value indicator. Rejecting these would be
/// a false positive on valid YAML (same production as DK95/00), which is why
/// `line_is_structural` skips quoted spans.
#[test]
fn a_quoted_scalar_after_the_tab_is_not_indentation() {
    assert!(build_semi_index(b"a:\n \t\"x: y\"\n").is_ok());
    assert!(build_semi_index(b"a:\n \t'x: y'\n").is_ok());
    // A quoted *key*, though, is a mapping entry and the tab really is indentation.
    assert!(matches!(
        build_semi_index(b"a:\n \t\"b\": 1\n"),
        Err(YamlError::TabIndentation { .. })
    ));
}

/// `parse_document_line` is not always entered at a line start — the flow scanner
/// stops just past `]`, leaving the cursor mid-line, and the main loop then
/// re-derives an "indent" from there. The tab below is separation in the middle
/// of a line, never indentation, so it must not be reported as such.
#[test]
fn a_mid_line_tab_is_not_reported_as_indentation() {
    // Two root nodes: malformed either way. What matters is *which* complaint.
    assert!(!matches!(
        build_semi_index(b"[1] \tfoo: bar\n"),
        Err(YamlError::TabIndentation { .. })
    ));
}

#[test]
fn test_flow_sequence() {
    let yaml = b"items: [1, 2, 3]";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "Flow sequence should parse: {result:?}");
}

#[test]
fn test_flow_mapping() {
    let yaml = b"person: {name: Alice, age: 30}";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "Flow mapping should parse: {result:?}");
}

#[test]
fn test_flow_nested() {
    let yaml = b"data: {users: [{name: Alice}, {name: Bob}]}";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "Nested flow should parse: {result:?}");
}

#[test]
fn test_flow_with_strings() {
    let yaml = b"items: [\"hello\", 'world', plain]";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "Flow with strings should parse: {result:?}");
}

#[test]
fn test_flow_trailing_comma() {
    let yaml = b"items: [1, 2, 3,]";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Flow with trailing comma should parse: {result:?}"
    );
}

#[test]
fn test_flow_empty_sequence() {
    let yaml = b"items: []";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Empty flow sequence should parse: {result:?}"
    );
}

#[test]
fn test_flow_empty_mapping() {
    let yaml = b"data: {}";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Empty flow mapping should parse: {result:?}"
    );
}

#[test]
fn test_empty_input() {
    let yaml = b"";
    let result = build_semi_index(yaml);
    assert!(matches!(result, Err(YamlError::EmptyInput)));
}

#[test]
fn test_whitespace_only() {
    // Whitespace-only is valid YAML (empty stream)
    let yaml = b"   \n\n  ";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Whitespace-only should parse as empty stream"
    );
}

// =========================================================================
// Block scalar tests (Phase 3)
// =========================================================================

#[test]
fn test_block_literal_basic() {
    let yaml = b"text: |\n  line1\n  line2\n";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "Block literal should parse: {result:?}");
}

#[test]
fn test_block_folded_basic() {
    let yaml = b"text: >\n  line1\n  line2\n";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "Block folded should parse: {result:?}");
}

#[test]
fn test_block_literal_strip() {
    let yaml = b"text: |-\n  content\n";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Block literal strip should parse: {result:?}"
    );
}

#[test]
fn test_block_literal_keep() {
    let yaml = b"text: |+\n  content\n\n\n";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Block literal keep should parse: {result:?}"
    );
}

#[test]
fn test_block_folded_strip() {
    let yaml = b"text: >-\n  content\n";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Block folded strip should parse: {result:?}"
    );
}

#[test]
fn test_block_folded_keep() {
    let yaml = b"text: >+\n  content\n\n";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "Block folded keep should parse: {result:?}");
}

#[test]
fn test_block_explicit_indent() {
    let yaml = b"text: |2\n  content\n";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Block with explicit indent should parse: {result:?}"
    );
}

#[test]
fn test_block_explicit_indent_with_chomping() {
    let yaml = b"text: |2-\n  content\n";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Block with explicit indent and chomping should parse: {result:?}"
    );
}

#[test]
fn test_block_empty() {
    let yaml = b"text: |\nnext: value\n";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Empty block scalar should parse: {result:?}"
    );
}

#[test]
fn test_block_in_sequence() {
    let yaml = b"- |\n  item\n- value\n";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Block scalar in sequence should parse: {result:?}"
    );
}

#[test]
fn test_block_with_nested_indent() {
    let yaml = b"code: |\n  def foo():\n    return 42\n";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Block with nested indent should parse: {result:?}"
    );
}

#[test]
fn test_block_multiple() {
    let yaml = b"one: |\n  first\ntwo: |\n  second\n";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Multiple block scalars should parse: {result:?}"
    );
}

#[test]
fn test_block_with_comment() {
    let yaml = b"text: | # this is a comment\n  content\n";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "Block scalar with comment should parse: {result:?}"
    );
}

// =========================================================================
// Multi-document stream tests (Phase 5)
// =========================================================================

#[test]
fn test_single_document_wrapped() {
    // Single document should be wrapped in virtual root sequence
    let yaml = b"name: Alice";
    let result = build_semi_index(yaml).unwrap();
    // Root is sequence (TY bit 0 = 1)
    assert!(result.ty[0] & 1 == 1, "root should be sequence");
    // At least 2 TY bits (root sequence + document mapping)
    assert!(result.ty_len >= 2, "should have at least 2 containers");
}

#[test]
fn test_explicit_document_start() {
    // Leading `---` should be handled
    let yaml = b"---\nname: Alice";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "explicit document start should parse: {result:?}"
    );
}

#[test]
fn test_two_documents() {
    // Two documents separated by `---`
    let yaml = b"---\nname: Alice\n---\nname: Bob";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "two documents should parse: {result:?}");
}

/// #7234, #7363: the handle (`!`, `!!`, or `!name!`) and prefix a `%TAG` line declares, and
/// none for anything else.
#[test]
fn tag_directive_handle_reads_a_named_handle_and_its_prefix_7234() {
    let some = |line: &[u8]| tag_directive_handle(line);
    assert_eq!(
        some(b"%TAG !e! tag:e.com,2000:\n---"),
        Some(("!e!".to_string(), "tag:e.com,2000:".to_string()))
    );
    assert_eq!(
        some(b"%TAG \t!a-b_1!   p://x/y # c"),
        Some(("!a-b_1!".to_string(), "p://x/y".to_string()))
    );
    assert_eq!(
        some(b"%TAG !e! a%20b"),
        Some(("!e!".to_string(), "a%20b".to_string()))
    );
    assert_eq!(
        some(b"%TAG ! tag:p.com,2000:\n---"),
        Some(("!".to_string(), "tag:p.com,2000:".to_string()))
    );
    assert_eq!(
        some(b"%TAG !! tag:q.com,2000:\n---"),
        Some(("!!".to_string(), "tag:q.com,2000:".to_string()))
    );
    assert_eq!(
        some(b"%TAG ! !my-"),
        Some(("!".to_string(), "!my-".to_string()))
    );
    for not in [
        &b"%TAG ! "[..],
        b"%TAG !! ",
        b"%TAG !e! ",
        b"%TAG !e!tag:x",
        b"%TAG !tag:x",
        b"%TAG !!tag:x",
        b"%TAG !foo tag:x",
        b"%TAG !!! tag:x",
        b"%TAG",
        b"%TAGX !e! x",
        b"%YAML 1.1",
        b"%TAG e! x",
    ] {
        assert_eq!(some(not), None, "{}", String::from_utf8_lossy(not));
    }
}

/// #7234, #8757: a tag written with a declared handle is the tag its prefix makes, with the
/// escapes of both decoded and what go-yaml encodes written encoded; handles without a
/// directive keep their default meaning.
#[test]
fn declared_handles_resolve_per_document_7234() {
    let doc = b"%TAG !e! tag:e.com,2000:\n%TAG !f! a%20b:\n---\na: !e!x 1\nb: !e!a%20b 2\n\
            c: !!str 3\nd: !f!x 4\ne: !e!p!q 5\n";
    let index = build_semi_index_yq(doc).unwrap();
    let tags: Vec<&str> = index.tags.values().map(String::as_str).collect();
    assert_eq!(
        tags,
        [
            "!<tag:e.com,2000:x>",
            "!<tag:e.com,2000:a%20b>",
            "!!str",
            "!<a%20b:x>",
            "!<tag:e.com,2000:p%21q>"
        ]
    );
}

/// #7363: `%TAG !` and `%TAG !!` resolve the primary and secondary handles per document,
/// leaving bare `!` (non-specific) and verbatim `!<...>` untouched, and resetting at the
/// next document boundary.
#[test]
fn primary_and_secondary_tag_handles_resolve_per_document_7363() {
    let doc = b"%TAG !! tag:q.com,2000:\n---\n\
            a: !!str 2\nb: !!foo 1\nc: !!a%20b 3\nd: !!a!b 4\ne: !!!x 5\n\
            f: !local 6\ng: ! 7\nh: !<tag:yaml.org,2002:str> 8\n\
            ---\n\
            a: !!str 2\n\
            ...\n\
            %TAG ! tag:p.com,2000:\n---\n\
            a: !x 1\nb: !str 2\nc: !a/b!c 3\nd: ! 4\ne: !!str 5\nf: !<!bar> 6\ng: !<foo> 7\n\
            ...\n\
            %TAG ! tag:yaml.org,2002:\n---\n\
            a: !str 2\nb: !int \"3\"\nc: !s%74r 4\nd: ! 5\n\
            ...\n\
            %TAG ! !my-\n%TAG !! !\n---\n\
            a: !x 1\nb: !!str 2\n";
    let index = build_semi_index_yq(doc).unwrap();
    let tags: Vec<&str> = index.tags.values().map(String::as_str).collect();
    assert_eq!(
        tags,
        [
            "!<tag:q.com,2000:str>",
            "!<tag:q.com,2000:foo>",
            "!<tag:q.com,2000:a%20b>",
            "!<tag:q.com,2000:a%21b>",
            "!<tag:q.com,2000:%21x>",
            "!local",
            "!",
            "!!str",
            "!!str",
            "!<tag:p.com,2000:x>",
            "!<tag:p.com,2000:str>",
            "!<tag:p.com,2000:a/b%21c>",
            "!",
            "!!str",
            "!bar",
            "!<foo>",
            "!!str",
            "!!int",
            "!!str",
            "!",
            "!my-x",
            "!str",
        ]
    );
}

/// #7363: a malformed escape under a declared `!` or `!!` handle is refused in yq mode and
/// kept as written in library mode, matching named handles (#8757).
#[test]
fn yq_mode_refuses_a_bad_escape_under_redefined_primary_or_secondary_handle_7363() {
    for (directive, tag) in [
        ("%TAG ! tag:p.com,2000:", "!a%zz"),
        ("%TAG !! tag:q.com,2000:", "!!a%FF"),
    ] {
        let doc = alloc::format!("{directive}\n---\na: {tag} 1\n");
        assert!(
            matches!(
                build_semi_index_yq(doc.as_bytes()),
                Err(YamlError::InvalidTag { .. })
            ),
            "{doc:?}"
        );
        let index = build_semi_index(doc.as_bytes()).unwrap();
        let tags: Vec<&str> = index.tags.values().map(String::as_str).collect();
        assert_eq!(tags, [tag]);
    }
}

/// #8757: an escape go-yaml refuses in a resolved tag is refused in yq mode, where keeping the
/// handle would write a tag whose directive is gone; the loader keeps its text.
#[test]
fn yq_mode_refuses_a_bad_escape_under_a_declared_handle_8757() {
    for (suffix, reason) in [
        ("a%zz", "did not find URI escaped octet"),
        ("a%4", "did not find URI escaped octet"),
        ("a%C3b", "did not find URI escaped octet"),
        ("a%FF", "found an incorrect leading UTF-8 octet"),
        ("a%80", "found an incorrect leading UTF-8 octet"),
        ("a%C3%41", "found an incorrect trailing UTF-8 octet"),
    ] {
        let doc = alloc::format!("%TAG !e! t:\n---\na: !e!{suffix} 1\n");
        let err = build_semi_index_yq(doc.as_bytes()).unwrap_err();
        assert!(
            matches!(err, YamlError::InvalidTag { reason: r, .. } if r == reason),
            "{suffix}: {err:?}"
        );
        let index = build_semi_index(doc.as_bytes()).unwrap();
        let tags: Vec<&str> = index.tags.values().map(String::as_str).collect();
        assert_eq!(tags, [alloc::format!("!e!{suffix}")]);
    }
}

/// #8757: each resolved URI is spelled by what it starts with.
#[test]
fn a_resolved_tag_uri_is_spelled_without_a_directive_8757() {
    for (uri, spelled) in [
        (&b"tag:yaml.org,2002:str"[..], "!!str"),
        (b"!!str", "!!str"),
        (b"!local", "!local"),
        (b"!!", "!%21"),
        (b"!a!b,c[d]", "!a%21b%2Cc%5Bd%5D"),
        (b"x:a,[]{}!#%", "!<x:a,[]%7B%7D%21%23%25>"),
        (b"-_;/?:@&=+$.~*'()", "!<-_;/?:@&=+$.~*'()>"),
        (b"x:\xc3\xa9 \n\x00", "!<x:%C3%A9%20%0A%00>"),
    ] {
        assert_eq!(spell_resolved_tag(uri), spelled, "{uri:?}");
    }
}

/// #8680: go-yaml refuses a handle with no suffix and a named handle the document's own
/// directives did not declare; the loader outside yq mode accepts both, as before.
#[test]
fn yq_mode_refuses_an_undeclared_or_bare_tag_handle_8680() {
    for (doc, reason) in [
        (&b"a: !f!x 1\n"[..], "found undefined tag handle"),
        (
            b"%TAG !e! t:\n---\na: 1\n---\n!e!x v\n",
            "found undefined tag handle",
        ),
        (b"a: !! 1\n", "did not find expected tag URI"),
        (
            b"%TAG !e! t:\n---\na: !e! 1\n",
            "did not find expected tag URI",
        ),
    ] {
        let shown = String::from_utf8_lossy(doc);
        let err = build_semi_index_yq(doc).unwrap_err();
        assert!(
            matches!(err, YamlError::InvalidTag { reason: r, .. } if r == reason),
            "{shown:?}: {err:?}"
        );
        assert!(build_semi_index(doc).is_ok(), "{shown:?}");
    }
}

#[test]
fn test_document_end_marker() {
    // Document end marker `...` followed by new document
    let yaml = b"---\nname: Alice\n...\n---\nname: Bob";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "document with end marker should parse: {result:?}"
    );
}

#[test]
fn test_document_end_at_eof() {
    // Document end marker at EOF
    let yaml = b"name: Alice\n...";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "document end at EOF should parse: {result:?}"
    );
}

#[test]
fn test_mixed_document_types() {
    // First document is sequence, second is mapping
    let yaml = b"---\n- item1\n- item2\n---\nkey: value";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "mixed document types should parse: {result:?}"
    );
}

#[test]
fn test_empty_between_markers() {
    // Empty content between document markers
    let yaml = b"---\n---\nname: Alice";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "empty document should parse: {result:?}");
}

#[test]
fn test_document_marker_in_flow() {
    // `---` inside a quoted string should not be treated as marker
    let yaml = b"text: \"---\"";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "quoted document marker should parse: {result:?}"
    );
}

#[test]
fn test_three_documents() {
    let yaml = b"---\na: 1\n---\nb: 2\n---\nc: 3";
    let result = build_semi_index(yaml);
    assert!(result.is_ok(), "three documents should parse: {result:?}");
}

// =========================================================================
// Directive tests (#225)
// =========================================================================

/// Collects one JSON string per document via the same `uncons_cursor` /
/// `to_json` path `tests/yaml_test_suite.rs` and `succinctly yq -o json`
/// both use, so these tests exercise the real read path rather than just
/// `build_semi_index(..).is_ok()`.
fn documents(yaml: &[u8]) -> Vec<String> {
    use crate::yaml::{YamlIndex, YamlValue};

    let index = YamlIndex::build(yaml).expect("parse failed");
    let root = index.root(yaml);
    let mut docs = Vec::new();
    match root.value() {
        YamlValue::Sequence(mut elements) => {
            while let Some((cursor, rest)) = elements.uncons_cursor() {
                docs.push(cursor.to_json());
                elements = rest;
            }
        }
        _ => docs.push(root.to_json_document()),
    }
    docs
}

#[test]
fn test_yaml_directive_before_single_document() {
    // 27NA: a `%YAML` directive must not absorb the following `---`.
    let docs = documents(b"%YAML 1.2\n--- text\n");
    assert_eq!(docs, vec!["\"text\""]);
}

#[test]
fn test_reserved_directive_ignored() {
    // 2LFX/6LVF: an unknown directive is dropped, not emitted as content.
    let docs = documents(
        b"%FOO  bar baz # Should be ignored\n              # with a warning.\n---\n\"foo\"\n",
    );
    assert_eq!(docs, vec!["\"foo\""]);
}

#[test]
fn test_document_root_scalar_does_not_swallow_next_marker() {
    // A bare scalar with no explicit leading `---` (an implicit first
    // document) used to fold a following `---`/`...` into itself as
    // content, the same underlying gap directives exposed (#225):
    //     $ printf 'Document\n---\nname: Bob\n' | succinctly yq '.'
    //     "Document --- name"      # expected: "Document", then {"name": "Bob"}
    let docs = documents(b"Document\n---\nname: Bob\n");
    assert_eq!(docs, vec!["\"Document\"", "{\"name\":\"Bob\"}"]);
}

#[test]
fn yq_mode_refuses_a_block_scalar_opening_on_a_flow_indicator_8905() {
    for c in [",", "]", "}"] {
        // Every block position a plain scalar can start in: yq v4.53.3 refuses each.
        for form in [
            "@x\n",
            "@\n",
            "  @x\n",
            "# c\n@x\n",
            "---\n@x\n",
            "--- @x\n",
            "a: 1\n---\n@x\n",
            "a: @x\n",
            "a:\t@x\n",
            "a:\n  @x\n",
            "- @x\n",
            "-\n  @x\n",
            "- - @x\n",
            "- a: @x\n",
            "@x: 1\n",
            "a:\n  @x: 1\n",
            "- @x: 1\n",
            "a: 1\n@x: 2\n",
            "? @x\n",
            "? a\n: @x\n",
            "&a @x\n",
            "!!str @x\n",
            "a: &a @x\n",
            "a: !!str @x\n",
            "a: &a\n  @x\n",
        ] {
            let bad = form.replace('@', c);
            assert!(build_semi_index_yq(bad.as_bytes()).is_err(), "{bad:?}");
        }
        // Inside a scalar, on a line that continues one, quoted or in a block scalar it is
        // content, as in yq.
        for form in [
            "a: x@y\n",
            "a: x\n  @y\n",
            "x\n@y\n",
            "- x\n  @y\n",
            "\"@x\"\n",
            "'@x': 1\n",
            "a: |\n  @x\n",
            "a: -@x\n",
        ] {
            let good = form.replace('@', c);
            assert!(build_semi_index_yq(good.as_bytes()).is_ok(), "{good:?}");
        }
    }
    // Flow context is untouched: there the three end an entry.
    for good in [&b"{a: }\n"[..], b"{a: , b: 1}\n", b"[a, ]\n", b"{a: 1, }\n"] {
        assert!(build_semi_index_yq(good).is_ok(), "{good:?}");
    }
    // The library loader keeps reading these as text.
    for kept in [&b",x\n"[..], b"a: ]x\n", b"- }x\n"] {
        assert!(build_semi_index(kept).is_ok(), "{kept:?}");
    }
}

#[test]
fn yq_mode_refuses_a_directive_go_yaml_refuses_6412() {
    // The library loader skips them all; the yq build refuses what go-yaml's scanner does.
    for bad in [
        &b"%FOO\n---\na: 1\n"[..],
        b"%\n---\na: 1\n",
        b"%TAG\n---\na: 1\n",
        b"%TAG ! x: y\n---\na: 1\n",
        b"%TAG ! x:\n%TAG ! y:\n---\na: 1\n",
        b"%YAM\n---\na: 1\n",
    ] {
        assert!(build_semi_index(bad).is_ok(), "{bad:?}");
        assert!(build_semi_index_yq(bad).is_err(), "{bad:?}");
    }
    for good in [
        &b"%TAG ! x:\n---\na: 1\n"[..],
        b"%TAG !e! x # c\n%TAG !! y\n---\na: 1\n",
        b"%YAMLL 1.2\n---\na: 1\n",
    ] {
        assert!(build_semi_index_yq(good).is_ok(), "{good:?}");
    }
}

#[test]
fn yq_mode_checks_a_yaml_directive_go_yaml_sees_and_a_directive_ends_a_document_6419() {
    // After a `...` or another directive a `%YAML` is go-yaml's: `1.1` alone, once.
    for bad in [
        &b"a: 1\n...\n%YAML 1.2\n---\nb: 1\n"[..],
        b"a: 1\n...\n%YAML 1.1\n%YAML 1.1\n---\nb: 1\n",
        b"a: 1\n...\n%YAML 1.1 x\n---\nb: 1\n",
        b"%TAG ! x:\n%YAML 1.2\n---\na: 1\n",
        b"a: 1\n...\n%TAG !e! w\n",
    ] {
        assert!(build_semi_index(bad).is_ok(), "{bad:?}");
        assert!(build_semi_index_yq(bad).is_err(), "{bad:?}");
    }
    // In the head, before any other directive, the lines are yq's header.
    assert!(build_semi_index_yq(b"%YAML 1.2\n%YAML 9.9\n---\na: 1\n").is_ok());
    // A directive after content ends the document, and a `---` follows.
    for ok in [
        &b"a: 1\n%TAG !e! w\n---\nb: 2\n"[..],
        b"!!str\n%TAG !e! w\n---\nb: 2\n",
        b"a: |\n  x\n%YAML 1.1\n---\nb: 2\n",
        b"---\n%TAG !e! w\n---\nb: 2\n",
    ] {
        assert!(build_semi_index_yq(ok).is_ok(), "{ok:?}");
    }
    for bad in [&b"a: 1\n%TAG !e! w\n"[..], b"a: 1\n%TAG !e! w\nb: 2\n"] {
        assert!(build_semi_index_yq(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn test_misspelled_directive_name_still_skipped() {
    // MUS6/05, MUS6/06: the loader never inspects the directive name, so
    // `%YAM`/`%YAMLL` are skipped exactly like a well-formed `%YAML`.
    assert_eq!(documents(b"%YAM 1.1\n---\n"), vec!["null"]);
    assert_eq!(documents(b"%YAMLL 1.1\n---\n"), vec!["null"]);
}

#[test]
fn test_directive_recurs_after_document_end() {
    // 6ZKB: an implicit first document, an explicit empty second document,
    // and a directive recurring before the third document's `---` - all in
    // one stream.
    let yaml = b"Document\n---\n# Empty\n...\n%YAML 1.2\n---\nmatches %: 20\n";
    assert_eq!(
        documents(yaml),
        vec!["\"Document\"", "null", "{\"matches %\":20}"]
    );
}

#[test]
fn test_explicit_document_start_with_no_content_is_null() {
    // An explicit `---` always starts a document, even with nothing
    // before EOF or the next marker (MUS6/02-06's shape, minus the
    // directive).
    assert_eq!(documents(b"---\n"), vec!["null"]);
}

#[test]
fn test_bare_end_marker_with_nothing_before_it_is_empty_stream() {
    // HWV9/QT73: an end marker with no preceding `---` and no content
    // never started a document, so it must not synthesize a phantom one.
    assert_eq!(documents(b"...\n"), Vec::<String>::new());
    assert_eq!(documents(b"# comment\n...\n"), Vec::<String>::new());
}

#[test]
fn test_question_mark_in_value() {
    // Question mark should be allowed in plain scalar values
    let yaml = b"- a?string";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "question mark in value should parse: {result:?}"
    );
}

#[test]
fn test_question_mark_in_key() {
    // Question mark should be allowed in plain scalar keys
    let yaml = b"key?: value";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "question mark in key should parse: {result:?}"
    );
}

#[test]
fn test_question_mark_in_flow_key() {
    // Question mark in flow mapping key
    let yaml = b"{key?: value}";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "question mark in flow key should parse: {result:?}"
    );
}

#[test]
fn test_question_mark_in_flow_value() {
    // Question mark in flow mapping value
    let yaml = b"{key: value?}";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "question mark in flow value should parse: {result:?}"
    );
}

#[test]
fn test_question_marks_full() {
    // Full JR7V test case - question marks in various contexts
    let yaml = b"- a?string\n- another ? string\n- key: value?\n- [a?string]\n- [another ? string]\n- {key: value? }\n- {key: value?}\n- {key?: value }";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "question marks test should parse: {result:?}"
    );
}

#[test]
fn test_compact_mapping_in_sequence() {
    // This is `- key: value` - a compact mapping within a sequence item
    let yaml = b"- key: value";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "compact mapping in sequence should parse: {result:?}"
    );
}

#[test]
fn test_flow_mapping_in_sequence() {
    // Flow mapping inside sequence item with various spacing patterns
    let yaml = b"- { one : two , three: four , }\n- {five: six,seven : eight}";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "flow mapping in sequence should parse: {result:?}"
    );
}

#[test]
fn test_double_colon_plain_scalar() {
    // ::vector is a plain scalar, not a mapping entry
    let yaml = b"- ::vector";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "double colon plain scalar should parse: {result:?}"
    );
}

#[test]
fn test_quoted_key_mapping() {
    // Quoted keys with special characters
    let yaml = b"\"foo\": bar\n'single': value";
    let result = build_semi_index(yaml);
    assert!(
        result.is_ok(),
        "quoted key mapping should parse: {result:?}"
    );
}

/// #2886: `,` cannot start a flow node, so a flow collection with a stray
/// comma (no entry before it) is an error in YAML input, as in go-yaml
/// (`did not find expected node content`) -- not an empty-string key or a
/// null element. A trailing comma stays legal.
#[test]
fn test_flow_stray_comma_rejected_2886() {
    for yaml in [
        "{,}",
        "{,a: 1}",
        "{a: 1,,b: 2}",
        "{a: 1, , }",
        "x: {,}",
        "[,]",
        "[,1]",
        "[1,,2]",
        "[1, , ]",
        "x: [,]",
        "- {a: [,]}",
    ] {
        assert!(
            build_semi_index(yaml.as_bytes()).is_err(),
            "{yaml:?} should be rejected"
        );
    }
    for yaml in [
        "{a: 1,}",
        "{a: 1, b: 2,}",
        "[1,]",
        "[1, 2, ]",
        "{}",
        "[]",
        "{a, b}",
        "[a, b]",
        "{ a: 1 , b: 2 }",
    ] {
        assert!(
            build_semi_index(yaml.as_bytes()).is_ok(),
            "{yaml:?} should still parse"
        );
    }
}

#[test]
fn test_empty_key_in_flow_sequence() {
    // CFD4: [ : empty key ] is valid YAML 1.2, and real yq rejects it ("did not find expected
    // node content"), so `succinctly yq` follows yq (#4558). A `:` glued to its text is an item.
    let yaml = b"- [ : empty key ]";
    let result = build_semi_index(yaml);
    assert!(
        result.is_err(),
        "an empty key in a flow sequence is rejected, as yq does: {result:?}"
    );
    assert!(build_semi_index(b"- [:x]").is_ok());
    assert!(build_semi_index(b"- [:]").is_ok());
}

#[test]
fn test_explicit_empty_key() {
    // Test: `?\n: value` should parse as {null: "value"}
    use crate::jq::document::DocumentValue;
    use crate::jq::eval_generic::to_owned;
    use crate::yaml::light::YamlValue;
    use crate::yaml::YamlIndex;

    let yaml = b"?\n: value\n";
    let index = YamlIndex::build(yaml).expect("parse failed");

    // Debug: print BP structure
    eprintln!("BP len: {}", index.bp().len());
    for i in 0..index.bp().len() {
        let is_open = index.bp().is_open(i);
        eprintln!("BP {}: {}", i, if is_open { "OPEN" } else { "CLOSE" });
    }

    // Get the first document
    let doc_cursor = index.root(yaml).first_child().expect("no document");
    eprintln!("Doc value: {:?}", doc_cursor.value());

    // Check that it's a mapping
    match doc_cursor.value() {
        YamlValue::Mapping(fields) => {
            let mut count = 0;
            for field in fields {
                let key_val = field.key();
                eprintln!("Field: key={:?}, value={:?}", key_val, field.value());
                // Test as_str on the key
                eprintln!("  key.as_str() = {:?}", key_val.as_str());
                eprintln!("  key.is_null() = {:?}", key_val.is_null());
                count += 1;
            }
            eprintln!("Field count: {count}");
            assert!(
                count > 0,
                "mapping should have at least one field, but has {count}"
            );

            // Now test to_owned conversion
            eprintln!("\n=== Testing to_owned conversion ===");
            let owned = to_owned::<crate::jq::YqSemantics, _>(&doc_cursor.value());
            eprintln!("to_owned result: {owned:?}");
        }
        other => panic!("expected mapping, got {other:?}"),
    }
}

// #152: pathological nesting must return an error, not abort the process
// with a stack overflow. The passing of these tests is itself the proof
// (an overflow would kill the test harness).

#[test]
fn test_deep_flow_sequence_errors_instead_of_aborting() {
    let yaml = format!("a: {}{}", "[".repeat(20_000), "]".repeat(20_000));
    let result = build_semi_index(yaml.as_bytes());
    assert!(matches!(result, Err(YamlError::NestingTooDeep { .. })));
}

#[test]
fn test_deep_flow_mapping_errors_instead_of_aborting() {
    let yaml = "{".repeat(20_000);
    let result = build_semi_index(yaml.as_bytes());
    assert!(matches!(result, Err(YamlError::NestingTooDeep { .. })));
}

#[test]
fn test_deep_alternating_flow_errors_instead_of_aborting() {
    let yaml = "[{".repeat(10_000);
    let result = build_semi_index(yaml.as_bytes());
    assert!(matches!(result, Err(YamlError::NestingTooDeep { .. })));
}

#[test]
fn test_deep_inline_sequence_items_error_instead_of_aborting() {
    let yaml = format!("{}x", "- ".repeat(20_000));
    let result = build_semi_index(yaml.as_bytes());
    assert!(matches!(result, Err(YamlError::NestingTooDeep { .. })));
}

#[test]
fn test_nesting_at_cap_parses() {
    let yaml = format!(
        "a: {}{}",
        "[".repeat(MAX_NESTING_DEPTH),
        "]".repeat(MAX_NESTING_DEPTH)
    );
    assert!(build_semi_index(yaml.as_bytes()).is_ok());
}

#[test]
fn test_nesting_one_past_cap_errors() {
    let yaml = format!(
        "a: {}{}",
        "[".repeat(MAX_NESTING_DEPTH + 1),
        "]".repeat(MAX_NESTING_DEPTH + 1)
    );
    let result = build_semi_index(yaml.as_bytes());
    // The 129th `[` sits after the 3-byte `a: ` prefix and 128 accepted `[`s.
    assert!(matches!(
        result,
        Err(YamlError::NestingTooDeep { offset, limit })
            if limit == MAX_NESTING_DEPTH && offset == 3 + MAX_NESTING_DEPTH
    ));
}

#[test]
fn test_nesting_too_deep_display() {
    let err = YamlError::NestingTooDeep {
        offset: 131,
        limit: 128,
    };
    assert_eq!(
        err.to_string(),
        "nesting depth exceeds limit of 128 at offset 131"
    );
}
/// The other #106 guard: [`Parser::is_ws_break_or_eoi`] is the parser's
/// spelling of the terminator set [`super::super::is_seq_indicator_next`]
/// gives the reader (#332), and the two are pinned by this test rather than
/// by the compiler — see the doc comment for why the parser cannot just call
/// it. Exhaustive over every byte plus end of input, so a divergence in the
/// acceptance set cannot hide in an untested byte.
///
/// `Parser::<true>` is the unconditional rule and must match the reader
/// outright. `Parser::<false>` is the #340 specialization, and the only
/// licence it has is to drop `\r` — a document the precheck routed there
/// contains none, so the answer is unobservable. Pinning both directions
/// keeps the gate from quietly widening into some other byte.
#[test]
fn is_ws_break_or_eoi_agrees_with_is_seq_indicator_next() {
    for next in (0..=u8::MAX).map(Some).chain(core::iter::once(None)) {
        let reader = crate::yaml::is_seq_indicator_next(next);

        assert_eq!(
            Parser::<true>::is_ws_break_or_eoi(next),
            reader,
            "{next:?}: parser and reader disagree on the indicator terminator set"
        );
        assert_eq!(
            Parser::<false>::is_ws_break_or_eoi(next),
            reader && next != Some(b'\r'),
            "{next:?}: the HAS_CR gate changed something other than the `\\r` arm"
        );
    }
}

/// The #106 guard: `skip_line_break` is the one place in the crate that
/// restates [`line_break_len`] instead of calling it, for the measured
/// reason on its doc comment. A restated predicate diverges silently, so
/// pin the two together over every break form and every position — the
/// widths must agree byte for byte.
#[test]
fn skip_line_break_agrees_with_line_break_len() {
    // CR- and Unicode-break-bearing inputs only reach the `HAS_CR == true` parser, which is
    // what `build_semi_index`'s precheck guarantees.
    skip_line_break_agrees::<true>(&[
        b"a\r\nb\rc\nd",
        b"\r\n",
        b"\n\r",
        b"\r\r\n",
        b"\n\n",
        b"a\r",
        b"a\n",
        "a\u{0085}b\u{2028}c\u{2029}d".as_bytes(),
        "\u{0085}\u{2028}\u{2029}".as_bytes(),
        "a\u{00A9}b\u{2014}c".as_bytes(),
        b"x",
        b"",
    ]);
    // The #340 specialization has to hold the same property against its own
    // narrowed `break_len_at`, or its `skip_line_break` fast path would be a
    // third spelling rather than a second one.
    skip_line_break_agrees::<false>(&[
        b"a\nb\nc",
        b"\n\n",
        b"a\n",
        b"\n",
        "a\u{00A9}b\u{2014}c\n".as_bytes(),
        b"x",
        b"",
    ]);
}

/// Shared body of the #106 guard, over both `HAS_CR` monomorphizations.
///
/// Under `HAS_CR` the expected width is tied to [`block_unicode::any_break_len`] itself, so
/// the hand-rolled `skip_line_break`, the `break_len_at` dispatcher, and the
/// shared definition are all pinned to each other.
fn skip_line_break_agrees<const HAS_CR: bool>(inputs: &[&[u8]]) {
    for input in inputs {
        for pos in 0..=input.len() {
            let want = Parser::<HAS_CR>::new(input).break_len_at(pos);
            if HAS_CR {
                assert_eq!(
                    want,
                    block_unicode::any_break_len(input, pos),
                    "{input:?} @ {pos}: break_len_at and any_break_len disagree"
                );
            }
            let mut parser = Parser::<HAS_CR>::new(input);
            parser.pos = pos;
            parser.skip_line_break();
            assert_eq!(
                parser.pos - pos,
                want,
                "{input:?} @ {pos} (HAS_CR={HAS_CR}): \
                     skip_line_break and break_len_at disagree"
            );
        }
    }
}

/// `skip_line_break` consumes exactly one break, never half of a CRLF and
/// never a byte when the cursor is not on one.
#[test]
fn skip_line_break_consumes_exactly_one_break() {
    let mut parser = Parser::<true>::new(b"\r\n\r\nx");
    parser.skip_line_break();
    assert_eq!(parser.pos, 2, "first CRLF consumed whole");
    parser.skip_line_break();
    assert_eq!(parser.pos, 4, "second CRLF consumed whole");
    parser.skip_line_break();
    assert_eq!(parser.pos, 4, "`x` is not a break, so nothing moves");

    let mut lone = Parser::<true>::new(b"\r\rx");
    lone.skip_line_break();
    assert_eq!(lone.pos, 1, "a lone CR is a complete break");
    assert!(lone.at_break());
    lone.skip_line_break();
    assert_eq!(lone.pos, 2);
    assert!(!lone.at_break());
}

/// `current_line` counts breaks, and a CRLF is one of them — not two.
#[test]
fn current_line_counts_a_crlf_once() {
    // b"a\r\nb\r\nc"
    //   0 1 2 3 4 5 6
    let mut parser = Parser::<true>::new(b"a\r\nb\r\nc");
    assert_eq!(parser.current_line(), 1);
    parser.pos = 3;
    assert_eq!(parser.current_line(), 2, "`b` is on line 2");
    // Sitting on the LF of the second CRLF is still line 2: that CR's
    // partner lies past the counted prefix and must not read as a lone CR.
    parser.pos = 5;
    assert_eq!(
        parser.current_line(),
        2,
        "the LF of a CRLF is not a new line"
    );
    parser.pos = 6;
    assert_eq!(parser.current_line(), 3, "`c` is on line 3");

    let mut lone = Parser::<true>::new(b"a\rb\rc");
    lone.pos = 4;
    assert_eq!(lone.current_line(), 3, "lone CRs each start a line");
}

/// The two `HAS_CR` monomorphizations must agree on every CR-free document.
///
/// This is the test that pins the #340 gating. `HAS_CR == true` is the #324
/// parser verbatim, so it is the oracle here; `HAS_CR == false` is the
/// specialization, and the only way it can be wrong is by gating a site whose
/// `\r` arm was doing something *other* than handling a carriage return.
/// Nothing else in the suite would catch that: `tests/yaml_crlf_tests.rs` and
/// the CRLF reruns in `tests/yq_golden_tests.rs` exercise inputs that all
/// contain a `\r`, which is precisely the set that takes the `true` path.
#[test]
fn both_monomorphizations_agree_on_cr_free_input() {
    // 4096 `a`s, so the plain-scalar case clears the 32-byte SIMD classifier
    // threshold by a wide margin rather than only just.
    let long_scalar = format!("long: {}\n", "a".repeat(4096));
    let cases: &[&str] = &[
        "",
        "\n",
        "name: Alice\nage: 30\n",
        "person:\n  name: Alice\n  address:\n    city: Sydney\n",
        "- one\n- two\n- three\n",
        "- - nested\n  - items\n",
        "quoted: \"has: colon\"\nsingle: 'and ''escaped'' quotes'\n",
        "flow_map: {a: 1, b: 2}\nflow_seq: [1, 2, [3, 4]]\n",
        "literal: |\n  line one\n  line two\nfolded: >\n  folded one\n\n  folded two\n",
        "? explicit key\n: explicit value\n",
        "base: &anchor\n  a: 1\nderived: *anchor\n",
        "---\ndoc: one\n---\ndoc: two\n...\n",
        "# leading comment\nkey: value # trailing comment\n\n\nafter: blanks\n",
        "empty:\nnull_value: ~\nbool: true\nnum: 1.5\n",
        "url: http://example.com/path\ntime: 12:30:00\n",
        "  indented_root: value\n",
        "no trailing newline: here",
        "plain\nmultiline\nscalar\n",
        "outer:\n- a\n- b\n",
        "utf8: \u{00A9}\u{00A0}\u{2014}\u{2026}\n\u{00A9}k: 1\n\u{2014}m: 2\n",
        &long_scalar,
    ];

    for case in cases {
        let input = case.as_bytes();
        assert!(!input.contains(&b'\r'), "fixture must be CR-free: {case:?}");

        let with = Parser::<true>::new(input).parse();
        let without = Parser::<false>::new(input).parse();

        match (with, without) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.ib, b.ib, "ib differs for {case:?}");
                assert_eq!(a.bp, b.bp, "bp differs for {case:?}");
                assert_eq!(a.ty, b.ty, "ty differs for {case:?}");
                assert_eq!(
                    a.bp_to_text, b.bp_to_text,
                    "bp_to_text differs for {case:?}"
                );
                assert_eq!(
                    a.bp_to_text_end, b.bp_to_text_end,
                    "bp_to_text_end differs for {case:?}"
                );
                assert_eq!(
                    a.containers, b.containers,
                    "containers differs for {case:?}"
                );
                assert_eq!(a.ib_len, b.ib_len, "ib_len differs for {case:?}");
                assert_eq!(a.bp_len, b.bp_len, "bp_len differs for {case:?}");
                assert_eq!(a.ty_len, b.ty_len, "ty_len differs for {case:?}");
                assert_eq!(a.anchors, b.anchors, "anchors differ for {case:?}");
                assert_eq!(a.aliases, b.aliases, "aliases differ for {case:?}");
            }
            (Err(a), Err(b)) => {
                assert_eq!(a.to_string(), b.to_string(), "errors differ for {case:?}");
            }
            (a, b) => panic!("acceptance differs for {case:?}: {a:?} vs {b:?}"),
        }
    }
}

/// A verbatim tag (`!<...>`) that hits whitespace before its closing `>`
/// is malformed - `scan_tag_extent` bails out at the space rather than
/// treating it as part of the tag, and `parse_tag` turns that into
/// `InvalidTag`.
#[test]
fn verbatim_tag_unterminated_before_whitespace_is_invalid_tag() {
    let err = build_semi_index(b"a: !<foo bar\n").unwrap_err();
    assert!(
        matches!(
            err,
            YamlError::InvalidTag {
                offset: 3,
                reason: "unterminated verbatim tag (missing closing '>')",
            }
        ),
        "expected InvalidTag at offset 3, got {err:?}"
    );
}

/// Same malformed-verbatim-tag case, but the input ends before the
/// closing `>` is ever found - `scan_tag_extent`'s scan loop must reject
/// end-of-input the same way it rejects whitespace, not run off the end
/// of the buffer.
#[test]
fn verbatim_tag_unterminated_at_eof_is_invalid_tag() {
    let err = build_semi_index(b"a: !<foo").unwrap_err();
    assert!(
        matches!(
            err,
            YamlError::InvalidTag {
                offset: 3,
                reason: "unterminated verbatim tag (missing closing '>')",
            }
        ),
        "expected InvalidTag at offset 3, got {err:?}"
    );
}

/// A multi-line plain scalar must stop folding when the next line is a
/// lone `: ` (explicit-key value indicator), rather than swallowing it as
/// scalar content - the guard in
/// `parse_unquoted_value_with_indent_impl` that checks
/// `next_char == b':' && is_ws_break_or_eoi(..)` alongside
/// `indent_allows_continuation`.
///
/// The extra indentation on both lines matters for actually exercising
/// that guard: `indent_allows_continuation` only becomes `true` (and the
/// `&&`-chain only reaches the colon check) when the next line is
/// indented *past* the key's `start_indent` (here, past the mapping's
/// indent of 0) - a bare `"? a\n: 1\n"` never reaches the check at all,
/// since `next_indent (0) > start_indent (0)` is already false and the
/// rest of the condition short-circuits. `"  : 1"` is still less
/// indented than the key `a` itself (column 4), matching the YAML-1.2
/// corpus shape (id `35KP`, "Tags for Root Objects") that used to
/// exercise this before this PR's tag-support change routed that corpus
/// case through a different path (#224).
///
/// #1010: this `:` (column 2) doesn't actually align with its own `?`
/// (column 0) either, which real yq rejects ("did not find expected
/// key") -- confirmed live. Before #1010's fix, `parse_explicit_value`
/// had no alignment check at all, so this silently resolved to `{"a":1}`
/// once the guard above stopped the scalar from swallowing `: 1`; the
/// guard's own job (stopping the scalar there rather than absorbing the
/// line as text) is unchanged and still exercised here, but the
/// now-separated `: 1` line is correctly rejected instead of silently
/// accepted.
#[test]
fn multiline_plain_scalar_stops_before_explicit_value_indicator() {
    let yaml: &[u8] = b"?   a\n  : 1\n";
    let err = crate::yaml::YamlIndex::build(yaml).unwrap_err();
    assert!(
        matches!(err, YamlError::InconsistentIndentation { line: 2, .. }),
        "explicit key 'a's scalar must stop before ': 1' (not swallow it into the key text), \
             and the resulting misaligned ':' must then be rejected, not silently paired with 'a'; got {err:?}"
    );
}

/// `parse_value`'s `Some(b'-') if is_ws_break_or_eoi(..)` arm — an
/// inline-sequence-item fallback for a `-` that reaches `parse_value`
/// itself rather than being intercepted by a caller's own copy of the
/// same check — is still reachable after this PR replaced single
/// `parse_anchor()` calls with looping `parse_node_properties()` calls in
/// both `parse_value` and `parse_sequence_item_inner`.
///
/// That refactor *does* make the arm dead for the scenario the arm's own
/// comment names (`- &a &b - x`, a sequence item): `parse_sequence_item_inner`
/// now consumes *both* leading anchors in one loop and its own `Some(b'-')`
/// check (just above the property loop's result) catches the inner dash
/// directly, never delegating to `parse_value` at all - confirmed by
/// coverage (`- &a &b - x\n` alone does not hit this arm).
///
/// It stays reachable through a different caller: `parse_explicit_key`'s
/// "sequence as key" arm (`? - ...`) skips only the *first* `-` and then
/// calls `parse_value` unconditionally for whatever follows, with no
/// dash-precheck of its own (unlike `parse_sequence_item_inner` and
/// `parse_mapping_entry`). A second `-` there - anchored or not - lands
/// on this exact arm. Confirmed via `cargo llvm-cov`: this input hits
/// parser.rs:2741-2742, `"- &a &b - x\n"` alone does not.
#[test]
fn explicit_key_double_anchored_nested_dash_reaches_parse_value_dash_arm() {
    let yaml: &[u8] = b"? - &a &b - x\n: v\n";
    let index = crate::yaml::YamlIndex::build(yaml).expect("should parse");
    let root = index.root(yaml);
    let doc0 = match root.value() {
        crate::yaml::YamlValue::Sequence(mut docs) => docs.next().expect("one document"),
        other => panic!("expected root sequence, got {other:?}"),
    };
    let fields = match doc0 {
        crate::yaml::YamlValue::Mapping(fields) => fields,
        other => panic!("expected mapping, got {other:?}"),
    };
    let (field, rest) = fields.uncons().expect("mapping has one field");
    assert!(rest.is_empty(), "mapping must have exactly one field");

    // Key: a sequence (from `? - ...`) whose single element is itself a
    // sequence (the nested `- x`, opened by this PR's arm) containing "x".
    match field.key() {
        crate::yaml::YamlValue::Sequence(mut outer) => {
            let inner = outer.next().expect("outer sequence has one element");
            assert!(
                outer.next().is_none(),
                "outer sequence has only one element"
            );
            match inner {
                crate::yaml::YamlValue::Sequence(mut inner_seq) => {
                    let x = inner_seq.next().expect("inner sequence has one element");
                    assert!(
                        inner_seq.next().is_none(),
                        "inner sequence has only one element"
                    );
                    match x {
                        crate::yaml::YamlValue::String(s) => {
                            assert_eq!(s.as_str().unwrap(), "x");
                        }
                        other => panic!("expected string 'x', got {other:?}"),
                    }
                }
                other => panic!("expected nested sequence key, got {other:?}"),
            }
        }
        other => panic!("expected sequence key, got {other:?}"),
    }

    // Value: the explicit value `v` on the following line.
    match field.value_cursor().value() {
        crate::yaml::YamlValue::String(s) => assert_eq!(s.as_str().unwrap(), "v"),
        other => panic!("expected string 'v' value, got {other:?}"),
    }
}

/// The #106 guard for #1079's fast path: [`Parser::next_line_settles_value_is_null`]
/// restates part of [`Parser::following_value_is_null`]'s answer with its own
/// byte scan rather than calling it, for the measured performance reason on
/// its own doc comment. Its doc comment argues the two cannot disagree, by
/// inspection; this pins that claim the way `skip_line_break_agrees` pins
/// `skip_line_break` against `break_len_at` -- whenever the fast path
/// commits to an answer (`Some`), the full lookahead must agree. A `None`
/// makes no claim and is not checked here; the caller falls back to the
/// full lookahead in that case regardless.
#[test]
fn next_line_settles_value_is_null_agrees_with_following_value_is_null() {
    let cases: &[(&[u8], usize)] = &[
        (b"x", 1),        // no trailing break at all (last line, EOF)
        (b"x\n", 1),      // break then immediate EOF
        (b"x\n  y\n", 1), // deeper indent: value continues
        (b"x\n  y\n", 2), // same indent: value settles null
        (b"x\n  y\n", 3), // shallower-than-content indent
        (b"x\ny\n", 0),   // next line at indent 0
        (b"x\ny\n", 1),   // dedent past indent 1
        (b"x\n    deep\n", 0),
        (b"x\n    deep\n", 4),
        (b"x\n    deep\n", 5),
        // A block scalar header at the indent is the value, not a null (#6390).
        (b"x\n  |\n    t\n", 2),
        (b"x\n  >\n    t\n", 2),
        (b"x\n  |\n    t\n", 3),
        (b"x\n  |\n    t\n", 1),
    ];
    for &(input, indent) in cases {
        // `self.pos` must sit on the current line's own break, per both
        // functions' contracts -- that's `x`'s length here in every case.
        let pos = input
            .iter()
            .position(|&b| is_line_break(b))
            .unwrap_or(input.len());

        let fast = {
            let mut p = Parser::<false>::new(input);
            p.pos = pos;
            p.next_line_settles_value_is_null(indent)
        };
        if let Some(fast) = fast {
            let mut full = Parser::<false>::new(input);
            full.pos = pos;
            let slow = full.following_value_is_null(indent);
            assert_eq!(
                fast, slow,
                "{input:?} @ pos {pos}, indent {indent}: fast path and full \
                     lookahead disagree"
            );
            assert_eq!(full.pos, pos, "following_value_is_null must restore pos");
        }
    }

    // The CRLF-carrying `HAS_CR == true` monomorphization has its own `\r`
    // arm in the fast path (`next_line_settles_value_is_null` steps over
    // `\r\n` as one break); pin it the same way.
    let crlf_cases: &[(&[u8], usize)] = &[
        (b"x\r\n  y\r\n", 1),
        (b"x\r\n  y\r\n", 2),
        (b"x\r\ny\r\n", 0),
    ];
    for &(input, indent) in crlf_cases {
        let pos = input
            .iter()
            .position(|&b| is_line_break(b))
            .unwrap_or(input.len());
        let fast = {
            let mut p = Parser::<true>::new(input);
            p.pos = pos;
            p.next_line_settles_value_is_null(indent)
        };
        if let Some(fast) = fast {
            let mut full = Parser::<true>::new(input);
            full.pos = pos;
            let slow = full.following_value_is_null(indent);
            assert_eq!(
                fast, slow,
                "{input:?} @ pos {pos}, indent {indent}: fast path and full \
                     lookahead disagree (CRLF)"
            );
        }
    }
}

/// #6390: every lookahead that tells a null value from one on the next line reads a block scalar
/// header at the owner's indent as the value, and one above or below it as it reads any other
/// line: the full lookahead, the one that makes an exception for a sequence at the owner's
/// indent, and the fast path for a bare dash. They share `Parser::header_at_indent`, and this
/// pins that none of them has its own copy of the answer.
#[test]
fn every_lookahead_reads_a_block_scalar_header_at_the_owners_indent_as_a_value_6390() {
    for header in ["|", ">", "|-", ">+"] {
        for (indent, header_indent, null) in [
            (2usize, 2usize, false), // at the owner's indent: its value
            (2, 4, false),           // deeper: its value, as it always was
            (2, 0, true),            // shallower: the owner's value is absent
        ] {
            let input = format!(
                "x\n{}{header}\n{}t\n",
                " ".repeat(header_indent),
                " ".repeat(header_indent + 2)
            );
            let input = input.as_bytes();
            let pos = 1; // on `x`'s own break
            let parser = || {
                let mut p = Parser::<false>::new(input);
                p.pos = pos;
                p
            };
            assert_eq!(
                parser().following_value_is_null(indent),
                null,
                "{input:?} {indent}"
            );
            assert_eq!(
                parser().following_value_is_null_unless_sequence_at(indent),
                null,
                "{input:?} {indent}"
            );
            assert_eq!(
                parser().next_line_settles_value_is_null(indent),
                Some(null),
                "{input:?} {indent}"
            );
        }
    }
    // A plain line at the owner's indent is still a null, and the pos is restored.
    let mut p = Parser::<false>::new(b"x\ny\n");
    p.pos = 1;
    assert!(p.following_value_is_null(0));
    assert!(p.following_value_is_null_unless_sequence_at(0));
    assert_eq!(p.pos, 1);
}

/// #4081: the flow-sequence lookahead that decides whether an entry is an
/// implicit single-pair mapping skips node properties -- an anchor, an alias,
/// and a tag in either order -- and decides on what follows them. A tag
/// before a flow collection is a tagged element (`!Foo {a: 1}`), not a pair
/// whose key is `!Foo {a`.
#[test]
fn flow_pair_lookahead_skips_node_properties_4081() {
    // (entry text starting at the element, is it an implicit pair?)
    for (entry, is_pair) in [
        ("!Foo {a: 1}]", false),
        ("!Foo [a: 1]]", false),
        ("&x !Foo {a: 1}]", false),
        ("!Foo &x {a: 1}]", false),
        ("!<tag:x,y> {a: 1}]", false),
        ("!!str {a: 1}]", false),
        ("!Foo a]", false),
        ("{a: 1}]", false),
        ("!Foo k: v]", true),
        ("!Foo \"k\": v]", true),
        ("&x !Foo k: v]", true),
        ("!Foo &x k: v]", true),
        ("!Foo {a: 1}: v]", true),
        ("!Foo {a: 1} : v]", true),
        ("{a: 1} : v]", true),
        ("[a]\t: v]", true),
        ("{a: 1} x]", false),
        ("!Foo [a]: v]", true),
        ("&x k: v]", true),
        ("*x: v]", true),
        ("k: v]", true),
    ] {
        let parser = Parser::<false>::new(entry.as_bytes());
        assert_eq!(parser.looks_like_flow_mapping_entry(), is_pair, "{entry:?}");
    }
    // An unterminated verbatim tag is the real parse's to report.
    let parser = Parser::<false>::new(b"!<tag:x {a: 1}]");
    assert!(!parser.looks_like_flow_mapping_entry());
    // And the documents parse end to end.
    for doc in [
        "a: [!Foo {a: 1}]\n",
        "[x, !Foo {a: 1}]\n",
        "a: [!!str null, !Foo {a: 1}]\n",
        "[&x !Foo {a: 1}, *x]\n",
    ] {
        assert!(
            crate::yaml::YamlIndex::build(doc.as_bytes()).is_ok(),
            "{doc:?}"
        );
    }
}

/// #4851: a tag, or an anchor, given to a node on one line cannot be given again on a later
/// line of its own (real yq: `did not find expected key` / `'-' indicator`), whether the
/// first sits on the owner's line or on a properties-only line, and across blank lines,
/// comments and CRLF breaks. A tag with an anchor, in either order, and two nodes with one
/// property each are fine.
#[test]
fn own_line_properties_repeating_a_kind_are_refused_4851() {
    for doc in [
        "a:\n  !!str\n  !!int\nb: 1\n",
        "a:\n  !!str\n    !!int\n    v\n",
        "a:\n  &x\n  &y\n  v\n",
        "a: !!str\n  !!int\nb: 1\n",
        "a: &x\n  &y\nb: 1\n",
        "a: !!map # c\n  !!str\n",
        "k: &x !!map\n  &y\n  b: 1\n",
        "- !x &y\n  !z\n  v\n",
        "- !!str\n  !!int\n- 2\n",
        "-\n  !!str\n  !!int\n  v\n",
        "- - &x\n    &y\n    b: 1\n",
        "a:\n  !!str\n\n  !!int\nb: 1\n",
        "a:\n  !!str\n  # c\n  !!int\nb: 1\n",
        "a:\n  !!str\r\n  !!int\r\nb: 1\r\n",
        "a:\n  !!str # c\n  !!int\nb: 1\n",
    ] {
        let err = crate::yaml::YamlIndex::build(doc.as_bytes()).unwrap_err();
        assert!(
            matches!(err, YamlError::InconsistentIndentation { .. }),
            "{doc:?}: {err:?}"
        );
    }
    for doc in [
        "a:\n  !!str\n  &x\nb: 1\n",
        "a:\n  &x\n  !!str\n  v\nb: 1\n",
        "a: !!map\n  &x\n  b: 1\n",
        "a: &x\n  !!map\n  b: 1\n",
        "a:\n  !!str\nb:\n  !!str\n",
        "a: !!str\n  x\nb: !!str\n  y\n",
        "- !!str\n- !!int\n",
        "x: 1\n  !!str\n",
        "\"a b\": !!str\n  &x\n  v\n",
        "a:\n  !!str # c\n  v\nb: 1\n",
        "\"a: !x\":\n  !!str\n  v\n",
        "'k: &a':\n  &b\n  v\n",
        "- \"a: &x\":\n    &y\n    v\n",
    ] {
        assert!(
            crate::yaml::YamlIndex::build(doc.as_bytes()).is_ok(),
            "{doc:?}"
        );
    }
}

/// #4947: a block scalar header on a line of its own below a key that carries node
/// properties after its colon is that key's value, so the text under it is not a key and the
/// next sibling stays one.
#[test]
fn own_line_block_scalar_header_below_a_key_with_properties_4947() {
    for (doc, json) in [
        ("a: &x\n  |\n  text\nb: 1\n", r#"{"a":"text\n","b":1}"#),
        ("a: !!str\n  >\n  text\nb: 1\n", r#"{"a":"text\n","b":1}"#),
        (
            "a: !!str &x\n  |-\n  text\n  more\nb: 1\n",
            r#"{"a":"text\nmore","b":1}"#,
        ),
        (
            "k:\n  a: &x\n    |\n    text\n  b: 1\nc: 2\n",
            r#"{"k":{"a":"text\n","b":1},"c":2}"#,
        ),
    ] {
        let docs = documents(doc.as_bytes());
        assert_eq!(docs.len(), 1, "{doc:?}");
        assert_eq!(docs[0].replace(' ', ""), json, "{doc:?}");
    }
}

#[test]
fn a_verbatim_tag_is_spelled_as_yq_spells_it_7139() {
    for (verbatim, spelled) in [
        ("!<tag:yaml.org,2002:str>", "!!str"),
        ("!<tag:yaml.org,2002:binary>", "!!binary"),
        ("!<!foo>", "!foo"),
        ("!<!a.b-c>", "!a.b-c"),
        // Left as written: no name, a `!` inside, a flow indicator, an escape, another
        // namespace, a shorthand.
        ("!<tag:yaml.org,2002:>", "!<tag:yaml.org,2002:>"),
        ("!<!>", "!<!>"),
        ("!<!!str>", "!<!!str>"),
        ("!<!e!foo>", "!<!e!foo>"),
        ("!<!a,b>", "!<!a,b>"),
        ("!<tag:yaml.org,2002:str,x>", "!<tag:yaml.org,2002:str,x>"),
        ("!<tag:yaml.org,2002:a%20b>", "!<tag:yaml.org,2002:a%20b>"),
        ("!<foo>", "!<foo>"),
        ("!<tag:example.com,2000:t>", "!<tag:example.com,2000:t>"),
        ("!!str", "!!str"),
        ("!foo", "!foo"),
        ("!", "!"),
    ] {
        assert_eq!(yq_tag_spelling(verbatim), spelled, "{verbatim}");
    }
}

/// #8803: an implicit key cannot span lines, whether through an unescaped or an escaped line
/// break (LF, CR, CRLF, U+0085 NEL, U+2028 LS, or U+2029 PS). Single-line escapes (`\n`,
/// `\L`, `\\`), explicit `? ` keys, and double-quoted values stay accepted.
#[test]
fn implicit_key_spanning_lines_through_escaped_or_unicode_break_is_refused_8803() {
    for input in [
        "\"a\\\n  z\": 1\n",
        "\"a\\\r\n  z\": 1\n",
        "\"a\\\r  z\": 1\n",
        "\"a\\\u{2028}  z\": 1\n",
        "\"a\\\u{0085}  z\": 1\n",
        "\"a\\\u{2029}  z\": 1\n",
        "\"a\n  z\": 1\n",
        "\"a\u{2028}  z\": 1\n",
        "\"a\u{0085}  z\": 1\n",
        "\"a\u{2029}  z\": 1\n",
        "'a\n  z': 1\n",
        "'a\u{2028}  z': 1\n",
        "'a\u{0085}  z': 1\n",
        "'a\u{2029}  z': 1\n",
        "\"a\\\\\n  z\": 1\n",
        "\"a\\\\\\\n  z\": 1\n",
        "\"a\\",
    ] {
        assert!(
            !Parser::<true>::new(input.as_bytes()).looks_like_mapping_entry(),
            "HAS_CR=true looks_like_mapping_entry({input:?})"
        );
        if !input.contains('\r') && !block_unicode::contains_unicode_break(input.as_bytes()) {
            assert!(
                !Parser::<false>::new(input.as_bytes()).looks_like_mapping_entry(),
                "HAS_CR=false looks_like_mapping_entry({input:?})"
            );
        }
    }

    for input in [
        "\"a\\nz\": 1\n",
        "\"a\\Lz\": 1\n",
        "\"a\\\\\": 1\n",
        "\"a\u{00A9}b\u{2014}c\": 1\n",
    ] {
        assert!(
            Parser::<false>::new(input.as_bytes()).looks_like_mapping_entry(),
            "looks_like_mapping_entry({input:?})"
        );
        assert!(
            Parser::<true>::new(input.as_bytes()).looks_like_mapping_entry(),
            "HAS_CR=true looks_like_mapping_entry({input:?})"
        );
    }

    for input in [
        "[\"a\\\n  z\"]: 1\n",
        "[\"a\\\u{2028}  z\"]: 1\n",
        "[\"a\\\u{0085}  z\"]: 1\n",
        "[\"a\\\u{2029}  z\"]: 1\n",
        "[\"a\u{2028}  z\"]: 1\n",
        "[a\u{2028}  z]: 1\n",
        "{\"a\\\n  z\"}: 1\n",
    ] {
        if !block_unicode::contains_unicode_break(input.as_bytes()) {
            assert!(
                !Parser::<false>::new(input.as_bytes()).looks_like_flow_keyed_mapping_entry(),
                "looks_like_flow_keyed_mapping_entry({input:?})"
            );
        }
        assert!(
            !Parser::<true>::new(input.as_bytes()).looks_like_flow_keyed_mapping_entry(),
            "HAS_CR=true looks_like_flow_keyed_mapping_entry({input:?})"
        );
    }
    for input in ["[\"a\\\r  z\"]: 1\n", "[\"a\\\r\n  z\"]: 1\n"] {
        assert!(
            !Parser::<true>::new(input.as_bytes()).looks_like_flow_keyed_mapping_entry(),
            "HAS_CR=true looks_like_flow_keyed_mapping_entry({input:?})"
        );
    }
    for input in [
        "[\"a\\nz\"]: 1\n",
        "[\"a\u{00A9}b\u{2014}c\"]: 1\n",
        "{\"a\\nz\"}: 1\n",
    ] {
        assert!(
            Parser::<false>::new(input.as_bytes()).looks_like_flow_keyed_mapping_entry(),
            "looks_like_flow_keyed_mapping_entry({input:?})"
        );
    }

    for doc in [
        "\"a\\\n  z\": 1\n",
        "\"a\\\r\n  z\": 1\n",
        "\"a\\\r  z\": 1\n",
        "\"a\\\u{2028}  z\": 1\n",
        "\"a\\\u{0085}  z\": 1\n",
        "\"a\\\u{2029}  z\": 1\n",
        "\"a\\\"\n  z\": 1\n",
        "- \"a\\\n  z\": 1\n",
        "- \"a\\\u{2028}  z\": 1\n",
        "- \"a\\\u{0085}  z\": 1\n",
        "{\"a\\\n  z\": 1}\n",
        "{\"a\\\u{2028}  z\": 1}\n",
        "{\"a\\\u{0085}  z\": 1}\n",
        "{\"a\\\u{2029}  z\": 1}\n",
        "[\"a\\\n  z\": 1]\n",
        "[\"a\\\u{2028}  z\": 1]\n",
        "[\"a\\\u{0085}  z\": 1]\n",
        "[\"a\\\u{2029}  z\": 1]\n",
        "? [\"a\\\n  z\"]: 1\n",
        "? [\"a\\\u{2028}  z\"]: 1\n",
        "? {\"a\\\n  z\"}: 1\n",
    ] {
        assert!(
            crate::yaml::YamlIndex::build(doc.as_bytes()).is_err(),
            "expected error for {doc:?}"
        );
    }

    for doc in [
        "? \"a\\\n  z\"\n: 1\n",
        "? \"a\\\u{2028}  z\"\n: 1\n",
        "{? \"a\\\n  z\": 1}\n",
        "{? \"a\\\u{2028}  z\": 1}\n",
        "{\"a\\\n  z\"}\n",
        "{\"a\\\u{2028}  z\"}\n",
        "a: \"x\\\n  y\"\n",
        "a: \"x\\\u{2028}  y\"\n",
        "[\"x\\\n  y\"]\n",
        "\"a\\nz\": 1\n",
        "{\"a\\nz\": 1}\n",
        "[\"a\\nz\": 1]\n",
        "{\"a\u{00A9}b\u{2014}c\": 1}\n",
    ] {
        assert!(
            crate::yaml::YamlIndex::build(doc.as_bytes()).is_ok(),
            "expected ok for {doc:?}"
        );
    }
}

/// #8804: yq mode rejects all C0 control bytes other than TAB, LF, CR (plus U+FFFE and
/// U+FFFF) across every scalar style, mapping key, flow collection, and comment, while
/// accepting TAB, LF, CR, DEL (0x7F), C1 codepoints (U+0080..=U+009F), U+FEFF, U+FFFD,
/// U+FDD0, and U+1FFFE, and leaving `YamlIndex::build` (YAML 1.2), `build_json_sourced`,
/// `build_yq_lossy_escapes`, and `build_yq_allow_controls` permissive.
#[test]
fn yq_mode_rejects_disallowed_control_characters_8804() {
    use crate::yaml::YamlIndex;

    let make_contexts = |payload: &[u8]| -> Vec<(&'static str, Vec<u8>, usize)> {
        let wrap = |prefix: &[u8], suffix: &[u8]| {
            let mut v = Vec::with_capacity(prefix.len() + payload.len() + suffix.len());
            v.extend_from_slice(prefix);
            v.extend_from_slice(payload);
            v.extend_from_slice(suffix);
            (v, prefix.len())
        };
        let specs: [(&'static str, &[u8], &[u8]); 11] = [
            ("dq_val", b"a: \"x", b"y\"\n"),
            ("sq_val", b"a: 'x", b"y'\n"),
            ("plain_val", b"a: x", b"y\n"),
            ("lit_block", b"a: |\n  x", b"y\n"),
            ("fold_block", b"a: >\n  x", b"y\n"),
            ("plain_key", b"k", b"y: 1\n"),
            ("dq_key", b"\"k", b"y\": 1\n"),
            ("sq_key", b"'k", b"y': 1\n"),
            ("comment", b"a: 1 # x", b"y\n"),
            ("flow_seq", b"[x", b"y]\n"),
            ("flow_map", b"{a: x", b"y}\n"),
        ];
        specs
            .into_iter()
            .map(|(name, pre, suf)| {
                let (buf, off) = wrap(pre, suf);
                (name, buf, off)
            })
            .collect()
    };

    // Every disallowed C0 byte (0x00..=0x1F except TAB, LF, CR) is rejected everywhere.
    for byte in 0x00u8..=0x1F {
        if matches!(byte, b'\t' | b'\n' | b'\r') {
            continue;
        }
        for (ctx, doc, expected_off) in make_contexts(&[byte]) {
            let err = YamlIndex::build_yq(&doc).unwrap_err();
            assert_eq!(
                err,
                YamlError::ControlCharacter {
                    offset: expected_off
                },
                "byte {byte:#04x} in {ctx}"
            );
        }
    }

    // U+FFFE and U+FFFF are rejected with the same error across every context.
    for ch in ['\u{FFFE}', '\u{FFFF}'] {
        let mut buf = [0u8; 4];
        let encoded = ch.encode_utf8(&mut buf).as_bytes();
        for (ctx, doc, expected_off) in make_contexts(encoded) {
            let err = YamlIndex::build_yq(&doc).unwrap_err();
            assert_eq!(
                err,
                YamlError::ControlCharacter {
                    offset: expected_off
                },
                "U+{:04X} in {ctx}",
                ch as u32
            );
        }
    }

    // Earliest offset wins when both a C0 byte and U+FFFE/U+FFFF are present.
    assert_eq!(
        YamlIndex::build_yq("a: x\u{fffe}\x01y\n".as_bytes()).unwrap_err(),
        YamlError::ControlCharacter { offset: 4 }
    );
    assert_eq!(
        YamlIndex::build_yq("a: x\x01\u{fffe}y\n".as_bytes()).unwrap_err(),
        YamlError::ControlCharacter { offset: 4 }
    );

    // Accepted bytes: TAB, LF, CR, DEL (0x7F), C1 (U+0080..=U+009F), U+FEFF, U+FFFD,
    // U+FDD0, U+1FFFE, and escaped `\x01` / `\u0001`.
    for (ctx, doc, _) in make_contexts(b"\t") {
        assert!(YamlIndex::build_yq(&doc).is_ok(), "TAB in {ctx}");
    }
    for (ctx, doc, _) in make_contexts(b"\x7F") {
        assert!(YamlIndex::build_yq(&doc).is_ok(), "DEL in {ctx}");
    }
    for cp in 0x80u32..=0x9F {
        let ch = char::from_u32(cp).unwrap();
        let mut buf = [0u8; 4];
        let encoded = ch.encode_utf8(&mut buf).as_bytes();
        if cp == 0x85 {
            let mut doc = Vec::from(&b"a: \"x"[..]);
            doc.extend_from_slice(encoded);
            doc.extend_from_slice(b"y\"\n");
            assert!(YamlIndex::build_yq(&doc).is_ok(), "U+0085 NEL in dq_val");
        } else {
            for (ctx, doc, _) in make_contexts(encoded) {
                assert!(YamlIndex::build_yq(&doc).is_ok(), "U+{cp:04X} in {ctx}");
            }
        }
    }
    for doc in [
        "a: \"x\u{FEFF}y\"\n",
        "a: \"x\u{FFFD}y\"\n",
        "a: \"ａｂｃ：１２３\"\n",
        "a: \"x\u{FDD0}y\"\n",
        "a: \"x\u{1FFFE}y\"\n",
        "a: \"x\\x01y\"\n",
        "a: \"x\\u0001y\"\n",
        "a: \"x\ny\"\n",
        "a: \"x\ry\"\n",
        "a: 1\r\nb: 2\r\n",
    ] {
        assert!(
            YamlIndex::build_yq(doc.as_bytes()).is_ok(),
            "expected ok for {doc:?}"
        );
    }
    // Benign `0xEF` (CJK fullwidth `EF BC 81`) before a real `U+FFFE` or C0 still reports the
    // exact offending offset.
    assert_eq!(
        YamlIndex::build_yq("a: \"！\u{fffe}\"\n".as_bytes()).unwrap_err(),
        YamlError::ControlCharacter { offset: 7 }
    );
    assert_eq!(
        YamlIndex::build_yq("a: \"！\x01\"\n".as_bytes()).unwrap_err(),
        YamlError::ControlCharacter { offset: 7 }
    );

    // Slurped header accepted by `build_yq`, rejected by `build_yq_after_bom` and
    // `build_yq_controls_no_head`, and accepted by `build_yq_allow_controls` /
    // `build_yq_lossy_escapes` / library `build`.
    let header_cases: &[(&[u8], usize)] = &[
        (b"# \x01\na: 1\n", 2),
        (b"---\n# \x01\na: 1\n", 6),
        (b"# \x01\n", 2),
    ];
    for &(doc, expected_off) in header_cases {
        assert!(YamlIndex::build_yq(doc).is_ok(), "build_yq({doc:?})");
        assert_eq!(
            YamlIndex::build_yq_after_bom(doc).unwrap_err(),
            YamlError::ControlCharacter {
                offset: expected_off
            },
            "build_yq_after_bom({doc:?})"
        );
        assert_eq!(
            YamlIndex::build_yq_controls_no_head(doc).unwrap_err(),
            YamlError::ControlCharacter {
                offset: expected_off
            },
            "build_yq_controls_no_head({doc:?})"
        );
    }
    // Header C0/U+FFFE followed by body C0/U+FFFE reports the body offset (same- and
    // cross-kind pairs).
    assert_eq!(
        YamlIndex::build_yq(b"# \x01\na: \x02\n").unwrap_err(),
        YamlError::ControlCharacter { offset: 7 }
    );
    assert_eq!(
        YamlIndex::build_yq("# \x01\na: \u{fffe}\n".as_bytes()).unwrap_err(),
        YamlError::ControlCharacter { offset: 7 }
    );
    assert_eq!(
        YamlIndex::build_yq("# \u{fffe}\na: \x01\n".as_bytes()).unwrap_err(),
        YamlError::ControlCharacter { offset: 9 }
    );

    // Opt-outs: library `build`, `build_json_sourced`, `build_yq_lossy_escapes`, and
    // `build_yq_allow_controls` do not reject control bytes.
    assert!(YamlIndex::build(b"a: \"x\x01y\"\n").is_ok());
    assert!(YamlIndex::build_json_sourced(b"{\"a\":\"x\x01y\"}\n").is_ok());
    assert!(YamlIndex::build_yq_lossy_escapes(b"a: \"x\x01y\"\n").is_ok());
    assert!(YamlIndex::build_yq_allow_controls(b"a: 1\n# hi\x01\nb: 2\n", false).is_ok());
    assert!(YamlIndex::build_yq_allow_controls(b"# hi\x01\nb: 2\n", true).is_ok());
}

/// #8809: an unquoted block implicit mapping key cannot contain an internal Unicode line break
/// (U+0085 NEL, U+2028 LS, or U+2029 PS), while leading NEL (`\u{0085}k: 1`, #8703), non-break
/// UTF-8 sharing lead bytes `0xC2`/`0xE2`, explicit `? ` keys, and non-key plain scalars stay
/// accepted.
#[test]
fn unquoted_implicit_key_with_internal_unicode_break_is_refused_8809() {
    for input in [
        "a\u{0085}b: 1\n",
        "a\u{2028}b: 1\n",
        "a\u{2029}b: 1\n",
        "a \u{0085} b: 1\n",
        "a \u{2028} b: 1\n",
        "a \u{2029} b: 1\n",
        "a\u{0085}: 1\n",
        "a\u{2028}: 1\n",
        "a\u{2029}: 1\n",
        "a:b\u{2028}c: 1\n",
        ":a\u{2028}b: 1\n",
        "\u{0085}: 1\n",
        "\u{2028}: 1\n",
        "\u{2029}: 1\n",
        "\u{0085} : 1\n",
        "\u{0085}\tk: 1\n",
        "\u{2028}\tk: 1\n",
        "\u{0085}a\u{0085}b: 1\n",
        "\u{0085}  a\u{2028}  b: 1\n",
    ] {
        assert!(
            !Parser::<true>::new(input.as_bytes()).looks_like_mapping_entry(),
            "HAS_CR=true looks_like_mapping_entry({input:?})"
        );
    }

    for input in [
        "\u{0085}k: 1\n",
        "\u{0085} k: 1\n",
        "\u{0085}  k: 1\n",
        "a\u{00A9}b\u{2014}c: 1\n",
        "a\u{00A0}b: 1\n",
        "\u{00A9}k: 1\n",
        "\u{2014}k: 1\n",
        ":foo: 1\n",
    ] {
        if !block_unicode::contains_unicode_break(input.as_bytes()) {
            assert!(
                Parser::<false>::new(input.as_bytes()).looks_like_mapping_entry(),
                "HAS_CR=false looks_like_mapping_entry({input:?})"
            );
        }
        assert!(
            Parser::<true>::new(input.as_bytes()).looks_like_mapping_entry(),
            "HAS_CR=true looks_like_mapping_entry({input:?})"
        );
    }

    for doc in [
        "a\u{0085}b: 1\n",
        "a\u{2028}b: 1\n",
        "a\u{2029}b: 1\n",
        "a\u{2028}: 1\n",
        "a\u{0085} : 1\n",
        "outer:\n  a\u{2028}  b: 1\n",
        "- a\u{2028}b: 1\n",
        "- a\u{0085}  b: 1\n",
        "&a k\u{2028}m: 1\n",
        "!!str k\u{0085}m: 1\n",
        "? a\u{2028}  b: 1\n",
        "? k\n: a\u{2028}  b: 1\n",
        "? ? k\n  : a\u{2028}    b: 1\n",
    ] {
        assert!(
            crate::yaml::YamlIndex::build(doc.as_bytes()).is_err(),
            "expected error for {doc:?}"
        );
    }

    for doc in [
        "\u{0085}k: 1\n",
        "a: 1\n\u{0085}b: 2\n",
        "a\u{00A9}b\u{2014}c: 1\n",
        "a\u{2028}b\n",
        "k: a\u{2028}  b\n",
        "- a\u{2028}  b\n",
        "? a\u{2028}  b\n: 1\n",
    ] {
        assert!(
            crate::yaml::YamlIndex::build(doc.as_bytes()).is_ok(),
            "expected ok for {doc:?}"
        );
    }
}

/// #8817: block-level and flow-level Unicode line breaks (U+0085 NEL, U+2028 LS, U+2029 PS)
/// are treated uniformly as physical line breaks in YAML while remaining rejected in strict
/// JSON mode (`build_json_sourced`).
#[test]
fn block_unicode_line_breaks_parser_invariants_8817() {
    use crate::yaml::YamlIndex;

    for brk in ["\u{0085}", "\u{2028}", "\u{2029}"] {
        for doc in [
            format!("{brk}k: 1\n"),
            format!("{brk}{brk}k: 1\n"),
            format!("{brk}# comment: 1\n"),
            format!("{brk}\"a: b\"\n"),
            format!("{brk}{{a: 1}}\n"),
            format!("{brk}\nk: 1\n"),
            format!("a: 1\n{brk}\nb: 2\n"),
            format!("a: 1\n--- {brk}k: 1\n"),
            format!("a: 1{brk}b: 2\n"),
            format!("outer:\n  a: 1{brk}b: 2\n"),
            format!("a:{brk}b: 1\n"),
            format!("? k\n: a{brk}b: 1\n"),
            format!("!!str{brk}k: 1\n"),
            format!("&a{brk}k: 1\n"),
            format!("{{{brk}k: 1}}\n"),
            format!("[{brk}k: 1]\n"),
            format!("- 1{brk}- 2\n"),
            format!("k: &a 1{brk}m: *a{brk}n: 2\n"),
            format!("%TAG !e! tag:example.com,2000:{brk}---{brk}!e!foo{brk}a: 1\n"),
            format!("---\n{brk}---\na: 1\n"),
        ] {
            assert!(
                YamlIndex::build_yq(doc.as_bytes()).is_ok(),
                "expected ok for {doc:?}"
            );
        }
        assert!(
            build_semi_index_yq_no_head(format!("%YAML 1.1{brk}---{brk}a: 1\n").as_bytes()).is_ok(),
            "no-head %YAML 1.1 with {brk:?}"
        );
        assert!(
            build_semi_index_yq_no_head(format!("%YAML 1.2{brk}---{brk}a: 1\n").as_bytes())
                .is_err(),
            "no-head %YAML 1.2 must be rejected with {brk:?}"
        );

        // Duplicate properties across a Unicode line break are refused just like across `\n`.
        assert!(
            YamlIndex::build_yq(format!("k: !!str{brk}  !!str x\n").as_bytes()).is_err(),
            "duplicate tag across {brk:?}"
        );
        assert!(
            YamlIndex::build_yq(format!("k: &a{brk}  &b x\n").as_bytes()).is_err(),
            "duplicate anchor across {brk:?}"
        );

        // Strict JSON mode rejects raw Unicode line breaks outside strings, both with and
        // without CRLF (`HAS_CR == true` with `has_unicode_break == false`).
        for json_doc in [
            format!("{{{brk}\"a\": 1}}\n"),
            format!("{brk}{{\"a\": 1}}\n"),
            format!("{{\r\n{brk}\"a\": 1}}\r\n"),
        ] {
            assert!(
                YamlIndex::build_json_sourced(json_doc.as_bytes()).is_err(),
                "json_strict must reject {json_doc:?}"
            );
        }
    }

    // `truncate_name_at_unicode_break` trims at the first Unicode break and also strips any
    // trailing `:` left immediately before the break (matching `scan_anchor_name_end`).
    let mut p = Parser::<true>::new("foo:\u{2028}bar".as_bytes());
    assert_eq!(p.truncate_name_at_unicode_break(0, 10), 3);
    p = Parser::<true>::new("foo\u{0085}bar".as_bytes());
    assert_eq!(p.truncate_name_at_unicode_break(0, 8), 3);
    p = Parser::<true>::new("foo\u{00A9}bar".as_bytes());
    assert_eq!(p.truncate_name_at_unicode_break(0, 8), 8);

    // `Parser::<false>` (no CR, no Unicode break) and `Parser::<true>` agree on Unicode-break
    // free UTF-8 input carrying 0xC2/0xE2 lead bytes.
    let utf8_no_break = "a\u{00A9}: x\u{2014}y\nb: [1, 2]\n".as_bytes();
    let idx_yq = build_semi_index(utf8_no_break).unwrap();
    let mut p_true = Parser::<true>::new(utf8_no_break);
    p_true.has_unicode_break = true;
    let idx_slow = p_true.parse().unwrap();
    assert_eq!(idx_yq.ib, idx_slow.ib);
    assert_eq!(idx_yq.bp, idx_slow.bp);
}

#[test]
fn split_trailing_properties_and_owner_indent_8822() {
    // 1. Multi-word plain keys ending with `&...:` or `!...:`.
    assert_eq!(
        split_trailing_properties(b"a &b:"),
        (&b"a &b:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"hello !:"),
        (&b"hello !:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"a !tag:"),
        (&b"a !tag:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"a &b !c:"),
        (&b"a &b !c:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"a !t1: &x"),
        (&b"a !t1:"[..], &b"&x"[..])
    );
    assert_eq!(
        split_trailing_properties(b"a !t1: !t2:"),
        (&b"a !t1:"[..], &b"!t2:"[..])
    );
    assert_eq!(
        split_trailing_properties(b"a !t1: &x !t2:"),
        (&b"a !t1:"[..], &b"&x !t2:"[..])
    );
    assert_eq!(
        split_trailing_properties(b"a &b: !tag:"),
        (&b"a &b:"[..], &b"!tag:"[..])
    );
    assert_eq!(block_line_owner_indent(0, b"- a &b: "), 2);
    assert_eq!(block_line_owner_indent(0, b"- hello !: "), 2);
    assert_eq!(block_line_owner_indent(2, b": a &b: "), 4);

    // 2. Colon-ending tag properties vs anchored/tagged empty keys.
    assert!(only_node_properties(b"!tag:"));
    assert!(only_node_properties(b"!!str:"));
    assert!(only_node_properties(b"&a !tag: # c"));
    assert!(!only_node_properties(b"&a:"));
    assert!(!only_node_properties(b"!<tag:yaml.org,2002:str>:"));
    assert!(!only_node_properties(b"!tag :"));
    assert_eq!(
        split_trailing_properties(b"!tag:"),
        (&b""[..], &b"!tag:"[..])
    );
    assert_eq!(
        split_trailing_properties(b"!!str:"),
        (&b""[..], &b"!!str:"[..])
    );
    assert_eq!(
        split_trailing_properties(b"&a !tag:"),
        (&b""[..], &b"&a !tag:"[..])
    );
    assert_eq!(
        split_trailing_properties(b"!tag: &a"),
        (&b""[..], &b"!tag: &a"[..])
    );
    assert_eq!(
        split_trailing_properties(b"- !tag:"),
        (&b"-"[..], &b"!tag:"[..])
    );
    assert_eq!(split_trailing_properties(b"&a:"), (&b"&a:"[..], &b""[..]));
    assert_eq!(
        split_trailing_properties(b"!t &b:"),
        (&b"!t &b:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"!tag :"),
        (&b"!tag :"[..], &b""[..])
    );
    assert_eq!(block_line_owner_indent(0, b"- !tag: "), 0);
    assert_eq!(block_line_owner_indent(0, b"- !!str: "), 0);
    assert_eq!(block_line_owner_indent(0, b"- &a !tag: "), 0);
    assert_eq!(block_line_owner_indent(0, b"- !tag: &a "), 0);
    assert_eq!(block_line_owner_indent(0, b"- &a: "), 2);
    assert_eq!(block_line_owner_indent(0, b"- !tag : "), 2);
    assert_eq!(block_line_owner_indent(0, b"- ? !tag:"), 2);
    assert_eq!(block_line_owner_indent(0, b"- ? !tag: "), 2);

    // 3. Flow-collection keys containing quoted `#`, while keeping mid-word `'` plain.
    assert_eq!(
        split_trailing_properties(b"[\"a # b\"]: "),
        (&b"[\"a # b\"]:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"{\"x # y\": 1}: "),
        (&b"{\"x # y\": 1}:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"['it''s # ok']: "),
        (&b"['it''s # ok']:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"[1,\"a # b\"]: "),
        (&b"[1,\"a # b\"]:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"{\"a\":\"b # c\"}: "),
        (&b"{\"a\":\"b # c\"}:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"{:\"b # c\"}: "),
        (&b"{:\"b # c\"}:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"{ :\"b # c\"}: "),
        (&b"{ :\"b # c\"}:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"[a, {:\"b # c\"}]: "),
        (&b"[a, {:\"b # c\"}]:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"{? :\"b # c\"}: "),
        (&b"{? :\"b # c\"}:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"[foo:'bar]: # comment"),
        (&b"[foo:'bar]:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"[foo?:'bar]: # comment"),
        (&b"[foo?:'bar]:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"a [\"b # c\"]:"),
        (&b"a [\"b"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"a {\"b # c\": 1}:"),
        (&b"a {\"b"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"&k [\"a # b\"]: "),
        (&b"&k [\"a # b\"]:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"!t: [\"a # b\"]: "),
        (&b"!t: [\"a # b\"]:"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"{a: &x"),
        (&b"{a: &x"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"\"a &x"),
        (&b"\"a &x"[..], &b""[..])
    );
    assert_eq!(
        split_trailing_properties(b"it's # comment:"),
        (&b"it's"[..], &b""[..])
    );
    assert_eq!(block_line_owner_indent(0, b"- [\"a # b\"]: "), 2);
    assert_eq!(block_line_owner_indent(0, b"- {\"x # y\": 1}: "), 2);
    assert_eq!(block_line_owner_indent(0, b"- {:\"b # c\"}: "), 2);
    assert_eq!(block_line_owner_indent(0, b"- a [\"b # c\"]:"), 0);

    // 4. Leading `--- ` offset ahead of `-` and `?`.
    assert_eq!(leading_marker_offset(b"--- - a:"), 4);
    assert_eq!(leading_marker_offset(b"--- - ?"), 4);
    assert_eq!(leading_marker_offset(b"---  - a:"), 5);
    assert_eq!(leading_marker_offset(b"--- -"), 4);
    assert_eq!(leading_marker_offset(b"--- ? ?"), 4);
    assert_eq!(leading_marker_offset(b"--- a:"), 0);
    assert_eq!(leading_marker_offset(b"--- -a:"), 0);
    assert_eq!(leading_marker_offset(b"  ---"), 0);

    // 5. Full parse of properties-only lines under explicit `?` and `--- -` shapes.
    for doc in [
        "- ?\n    &a\n    |2-\n     x\n  : 1\n",
        "- ?\n    !t\n    |2-\n     x\n  : 1\n",
        "- ?\n    &a !t\n    |2-\n     x\n  : 1\n",
        "- ?\n    &a\n    !t\n    |2-\n     x\n  : *a\n",
        "?\n  &a\n  |2-\n   x\n: *a\n",
        "- ?\n    &a\n    k\n  : *a\n",
        "- ?\n    &a\n  : *a\n",
        "--- - a:\n    |2-\n     x\n",
        "--- - ?\n  |2-\n     x\n  : 1\n",
    ] {
        assert!(
            crate::yaml::YamlIndex::build_yq(doc.as_bytes()).is_ok(),
            "expected build_yq ok for {doc:?}"
        );
    }
    for bad in [
        "- ?\n    &a\n    &b\n    |2-\n     x\n  : 1\n",
        "- ?\n    !t1\n    !t2\n    |2-\n     x\n  : 1\n",
        "- ?\n    &a &b\n    |2-\n     x\n  : 1\n",
        "- ?\n    !t1 !t2\n    |2-\n     x\n  : 1\n",
        "- ? &a\n    &b\n    k\n  : 1\n",
        "- ? &a &b\n    k\n  : 1\n",
        "- ? !t1 !t2\n    k\n  : 1\n",
        "- ? !t1\n    !t2 k\n  : 1\n",
        "a:\n  &a &b\n  |2-\n   x\n",
        "a:\n  !t1 !t2\n  |2-\n   x\n",
    ] {
        assert!(
            crate::yaml::YamlIndex::build_yq(bad.as_bytes()).is_err(),
            "expected build_yq err for {bad:?}"
        );
    }
}

/// #6355: a block sequence opening on its parent mapping key's line (`a: - x`, `- a: - x`,
/// `a: -`, etc.) is refused in every `yq_mode` build (`block sequence entries are not allowed
/// in this context`) while the library loader (`YamlIndex::build`) keeps #325's reading.
#[test]
fn yq_mode_refuses_inline_block_sequence_on_key_line_6355() {
    const CTX: &str = "block sequence entries are not allowed in this context";

    for doc in [
        &b"a: - x\n"[..],
        b"key: - a\n     - b\n",
        b"- a: - x\n",
        b"- a: - x\n     - y\n",
        b"a: &x - y\n",
        b"a: !!seq - y\n",
        b"a: - - x\n",
        b"a: - k: v\n",
        b"&k a: - x\n",
        b"a: &k b\n*k: - x\n",
        b"? a: - x\n: v\n",
        b"? k\n: a: - x\n",
        b"? - a: - x\n: v\n",
        b"? k\n: - a: - x\n",
        b"a: -\n",
        b"a: -",
        b"- a: -\n",
        b"\"a\": - x\n",
        b"'a': - x\n",
        b"[a]: - x\n",
        b"{a: 1}: - x\n",
    ] {
        // Library loader preserves #325's lenient reading.
        assert!(
            crate::yaml::YamlIndex::build(doc).is_ok(),
            "library build should accept {doc:?}"
        );

        // Every `yq_mode` entry point (including `build_yq_lossy_escapes` for `yq-locate`)
        // refuses inline block sequences with the exact go-yaml context.
        for (name, res) in [
            ("build_yq", crate::yaml::YamlIndex::build_yq(doc)),
            (
                "build_yq_after_bom",
                crate::yaml::YamlIndex::build_yq_after_bom(doc),
            ),
            (
                "build_yq_lossy_escapes",
                crate::yaml::YamlIndex::build_yq_lossy_escapes(doc),
            ),
            (
                "build_yq_controls_no_head",
                crate::yaml::YamlIndex::build_yq_controls_no_head(doc),
            ),
            (
                "build_yq_allow_controls",
                crate::yaml::YamlIndex::build_yq_allow_controls(doc, false),
            ),
        ] {
            assert!(
                matches!(
                    res,
                    Err(YamlError::UnexpectedCharacter { context: CTX, .. })
                ),
                "{name}({doc:?}) => {res:?}"
            );
        }
    }

    // Misaligned / marker-line forms also fail in `build_yq` with the same context.
    for doc in [&b"a: - x\n  - y\n"[..], b"a: -\n  x\n", b"--- a: - x\n"] {
        let res = crate::yaml::YamlIndex::build_yq(doc);
        assert!(
            matches!(
                res,
                Err(YamlError::UnexpectedCharacter { context: CTX, .. })
            ),
            "build_yq({doc:?}) => {res:?}"
        );
    }

    // Accepted in both library and `yq_mode` builds: nested sequence `- - x`, explicit value
    // `: - x`, explicit sequence key `? - x`, plain scalars starting with `-` (`a: -x`), and
    // next-line block sequences.
    for doc in [
        &b"- - x\n"[..],
        b"- - - x\n",
        b"? k\n: - x\n",
        b"? k\n: - x\n  - y\n",
        b"? - x\n",
        b"? - x\n: v\n",
        b"- ? - x\n",
        b"? - - x\n: v\n",
        b"a: -x\n",
        b"a: -1\n",
        b"a: \"-\"\n",
        b"a:\n  - x\n",
        b"a:\n- x\n",
        b"a: &x\n  - y\n",
        b"a: !!seq\n  - y\n",
        b"- a:\n  - x\n",
    ] {
        assert!(
            crate::yaml::YamlIndex::build(doc).is_ok(),
            "library build should accept {doc:?}"
        );
        assert!(
            crate::yaml::YamlIndex::build_yq(doc).is_ok(),
            "build_yq should accept {doc:?}"
        );
    }
}

/// #7174: in `yq_mode`, a `?` followed by a blank, line break (ASCII or Unicode), or EOI
/// ends a flow plain scalar (matching go-yaml's `yaml_parser_scan_plain_scalar` for
/// `flow_level > 0`), so the enclosing flow container rejects the unexpected `?`. The library
/// loader (`YamlIndex::build`) keeps YAML 1.2's reading (`JR7V`).
#[test]
#[allow(clippy::literal_string_with_formatting_args)] // YAML flow mapping `{a:?}`, not a format string
fn yq_mode_ends_flow_plain_scalar_at_question_blank_7174() {
    const SEQ_CTX: &str = "expected ',' or ']' in flow sequence";
    const MAP_VAL_CTX: &str = "expected ',' or '}' in flow mapping";
    const MAP_KEY_CTX: &str = "expected ':', ',' or '}' after key in flow mapping";

    for (doc, expected_ctx) in [
        // Flow sequence values and implicit/explicit entries
        ("[where? what?]\n", SEQ_CTX),
        ("[a ? b]\n", SEQ_CTX),
        ("[a? , c]\n", SEQ_CTX),
        ("[a? b]\n", SEQ_CTX),
        ("[a?\tb]\n", SEQ_CTX),
        ("[a?\n  b]\n", SEQ_CTX),
        ("[a?\r\n  b]\n", SEQ_CTX),
        ("[a?\r  b]\n", SEQ_CTX),
        ("[a?\u{0085}b]\n", SEQ_CTX),
        ("[a?\u{2028}b]\n", SEQ_CTX),
        ("[a?\u{2029}b]\n", SEQ_CTX),
        ("[a?\n]\n", SEQ_CTX),
        ("[a? # comment\n]\n", SEQ_CTX),
        ("[a? ]\n", SEQ_CTX),
        ("[a?\t]\n", SEQ_CTX),
        ("[a: b? c]\n", SEQ_CTX),
        ("[a? b: 1]\n", SEQ_CTX),
        ("[a? : 1]\n", SEQ_CTX),
        ("[? a? b]\n", SEQ_CTX),
        ("[? a ? b]\n", SEQ_CTX),
        ("[? a : b? c]\n", SEQ_CTX),
        ("[&a ? b]\n", SEQ_CTX),
        ("[!!str ? b]\n", SEQ_CTX),
        ("[a\n ? b]\n", SEQ_CTX),
        ("[a\n\n? b]\n", SEQ_CTX),
        ("[[a? b]]\n", SEQ_CTX),
        ("{k: [a? b]}\n", SEQ_CTX),
        ("[a? b]: 1\n", SEQ_CTX),
        // Flow mapping values
        ("{a: b? c}\n", MAP_VAL_CTX),
        ("{a: b? }\n", MAP_VAL_CTX),
        ("{a: b? , c: d}\n", MAP_VAL_CTX),
        ("{a: &x ? b}\n", MAP_VAL_CTX),
        ("[{a: b? c}]\n", MAP_VAL_CTX),
        // Flow mapping keys (implicit and explicit)
        ("{a? b: 1}\n", MAP_KEY_CTX),
        ("{a ? b: 1}\n", MAP_KEY_CTX),
        ("{a? , b: 1}\n", MAP_KEY_CTX),
        ("{a? : 1}\n", MAP_KEY_CTX),
        ("{a? }\n", MAP_KEY_CTX),
        ("{a ? }\n", MAP_KEY_CTX),
        ("{&a ? b: 1}\n", MAP_KEY_CTX),
        ("{!!str ? b: 1}\n", MAP_KEY_CTX),
        ("{a\n ? b}\n", MAP_KEY_CTX),
        ("{? a? b: 1}\n", MAP_KEY_CTX),
        ("{? a? : 1}\n", MAP_KEY_CTX),
        ("{? a? }\n", MAP_KEY_CTX),
        ("{? a ? b: 1}\n", MAP_KEY_CTX),
        ("{? a\n ? b}\n", MAP_KEY_CTX),
        ("{a? b: 1}: 2\n", MAP_KEY_CTX),
    ] {
        let bytes = doc.as_bytes();
        // Library loader (`!yq_mode`) preserves YAML 1.2 acceptance.
        assert!(
            crate::yaml::YamlIndex::build(bytes).is_ok(),
            "library build should accept {doc:?}"
        );

        // Every `yq_mode` entry point (including `build_yq_lossy_escapes` for `yq-locate`)
        // refuses the flow plain `?` + blank/break.
        for (name, res) in [
            ("build_yq", crate::yaml::YamlIndex::build_yq(bytes)),
            (
                "build_yq_after_bom",
                crate::yaml::YamlIndex::build_yq_after_bom(bytes),
            ),
            (
                "build_yq_lossy_escapes",
                crate::yaml::YamlIndex::build_yq_lossy_escapes(bytes),
            ),
            (
                "build_yq_controls_no_head",
                crate::yaml::YamlIndex::build_yq_controls_no_head(bytes),
            ),
            (
                "build_yq_allow_controls",
                crate::yaml::YamlIndex::build_yq_allow_controls(bytes, false),
            ),
        ] {
            assert!(
                matches!(
                    res,
                    Err(YamlError::UnexpectedCharacter {
                        char: '?',
                        context,
                        ..
                    }) if context == expected_ctx
                ),
                "{name}({doc:?}) => {res:?}, expected ctx {expected_ctx:?}"
            );
        }
    }

    // Full JR7V corpus document stays accepted by the library loader and refused by `build_yq`.
    let jr7v = b"- a?string\n- another ? string\n- key: value?\n- [a?string]\n- [another ? string]\n- {key: value? }\n- {key: value?}\n- {key?: value }\n";
    assert!(crate::yaml::YamlIndex::build(jr7v).is_ok());
    assert!(matches!(
        crate::yaml::YamlIndex::build_yq(jr7v),
        Err(YamlError::UnexpectedCharacter {
            char: '?',
            context: SEQ_CTX,
            ..
        })
    ));

    // Unclosed flow containers ending in `?` at EOI (and nested `? ? `) also stop at `?` in
    // `yq_mode`.
    for (doc, expected_ctx) in [
        ("[a?", SEQ_CTX),
        ("{a: b?", MAP_VAL_CTX),
        ("{a?", MAP_KEY_CTX),
        ("{? a?", MAP_KEY_CTX),
        ("{? ? a}", MAP_KEY_CTX),
        ("{? ? }", MAP_KEY_CTX),
        ("[? ? a]", SEQ_CTX),
    ] {
        let res = crate::yaml::YamlIndex::build_yq(doc.as_bytes());
        assert!(
            matches!(
                res,
                Err(YamlError::UnexpectedCharacter {
                    char: '?',
                    context,
                    ..
                }) if context == expected_ctx
            ),
            "build_yq({doc:?}) => {res:?}, expected ctx {expected_ctx:?}"
        );
    }

    // JSON-strict accepts quoted `?` strings and refuses unquoted flow plain scalars.
    assert!(crate::yaml::YamlIndex::build_json_sourced(b"[\"where? what?\"]\n").is_ok());
    assert!(crate::yaml::YamlIndex::build_json_sourced(b"[where? what?]\n").is_err());

    // Accepted in both library and `yq_mode` builds: `?` not followed by blank/break/EOI,
    // explicit `? ` keys, quoted scalars in flow collections, and block plain scalars.
    for doc in [
        "[a?]\n",
        "[a?, c]\n",
        "[x ?y]\n",
        "[? a]\n",
        "[?]\n",
        "[? a: b]\n",
        "[a, ? b]\n",
        "[a: b?]\n",
        "[a: b?, c]\n",
        "[a?: b]\n",
        "[a?:]\n",
        "[a ?]\n",
        "[a ?, b]\n",
        "[a ?: b]\n",
        "[a?#comment]\n",
        "[a ?#comment]\n",
        "[a?\u{00a0}b]\n",
        "[a\n ?]\n",
        "[a\n ?b]\n",
        "[[a?]]\n",
        "{a?: 1}\n",
        "{a?: 1, b: 2}\n",
        "{a?:1}\n",
        "{a?:}\n",
        "{a:?}\n",
        "{? a: b}\n",
        "{? a?}\n",
        "{? a?: 1}\n",
        "{? }\n",
        "{? : b}\n",
        "{a: b?}\n",
        "{a: b?, c: d}\n",
        "{a?}\n",
        "{a?, b: 1}\n",
        "{a ?}\n",
        "{a ?: b}\n",
        "[\"where? what?\"]\n",
        "['a ? b']\n",
        "a: where? what?\n",
        "- a ? b\n",
        "a? b: 1\n",
        "a ? b: 1\n",
        "a? : 1\n",
        "where? what?\n",
        "where?\nwhat?\n",
        "a: hello\n  ? world\n",
    ] {
        let bytes = doc.as_bytes();
        assert!(
            crate::yaml::YamlIndex::build(bytes).is_ok(),
            "library build should accept {doc:?}"
        );
        assert!(
            crate::yaml::YamlIndex::build_yq(bytes).is_ok(),
            "build_yq should accept {doc:?}"
        );
    }
}
