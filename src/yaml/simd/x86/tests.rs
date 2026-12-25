use super::*;

#[test]
fn test_sse2_find_quote_basic() {
    let input = b"hello\"world";
    unsafe {
        assert_eq!(find_quote_or_escape_sse2(input, 0, input.len()), Some(5));
    }
}

#[test]
fn test_sse2_find_backslash() {
    let input = b"hello\\world";
    unsafe {
        assert_eq!(find_quote_or_escape_sse2(input, 0, input.len()), Some(5));
    }
}

#[test]
fn test_sse2_find_single_quote() {
    let input = b"hello'world";
    unsafe {
        assert_eq!(find_single_quote_sse2(input, 0, input.len()), Some(5));
    }
}

#[test]
fn test_sse2_long_string() {
    let mut input = vec![b'a'; 100];
    input[50] = b'"';
    unsafe {
        assert_eq!(find_quote_or_escape_sse2(&input, 0, input.len()), Some(50));
    }
}

#[test]
fn test_dispatched_find_quote() {
    let input = b"hello\"world";
    assert_eq!(find_quote_or_escape_x86(input, 0, input.len()), Some(5));
}

#[test]
fn test_dispatched_find_single_quote() {
    let input = b"hello'world";
    assert_eq!(find_single_quote_x86(input, 0, input.len()), Some(5));
}

#[test]
fn test_sse2_count_leading_spaces_basic() {
    unsafe {
        assert_eq!(count_leading_spaces_sse2(b"  hello", 0), 2);
        assert_eq!(count_leading_spaces_sse2(b"    world", 0), 4);
        assert_eq!(count_leading_spaces_sse2(b"no spaces", 0), 0);
    }
}

#[test]
fn test_sse2_count_leading_spaces_long() {
    // Test with > 16 bytes to exercise SIMD path
    let mut input = vec![b' '; 50];
    input.extend_from_slice(b"content");
    unsafe {
        assert_eq!(count_leading_spaces_sse2(&input, 0), 50);
    }
}

#[test]
fn test_dispatched_count_leading_spaces() {
    assert_eq!(count_leading_spaces_x86(b"  hello", 0), 2);
    assert_eq!(count_leading_spaces_x86(b"    world", 0), 4);
    assert_eq!(count_leading_spaces_x86(b"no spaces", 0), 0);

    // Test long string
    let mut input = vec![b' '; 50];
    input.extend_from_slice(b"content");
    assert_eq!(count_leading_spaces_x86(&input, 0), 50);
}

// ========================================================================
// Tests for P0 optimizations
// ========================================================================

#[test]
fn test_classify_yaml_chars_basic() {
    // Keep input under 16 bytes for SSE2 test
    let input = b"key: #val-item\nmore";
    let class = classify_yaml_chars::<true>(input, 0).unwrap();

    // Check colon at position 3
    assert_ne!(class.colons & (1 << 3), 0, "Colon not found at position 3");

    // Check space at position 4
    assert_ne!(class.spaces & (1 << 4), 0, "Space not found at position 4");

    // Check hash at position 5
    assert_ne!(class.hash & (1 << 5), 0, "Hash not found at position 5");

    // Check hyphen at position 9
    assert_ne!(
        class.hyphens & (1 << 9),
        0,
        "Hyphen not found at position 9"
    );

    // Check newline at position 14
    assert_ne!(
        class.newlines & (1 << 14),
        0,
        "Newline not found at position 14"
    );
}

#[test]
fn test_classify_yaml_chars_quotes() {
    let input = b"a: \"val\" 'x'end."; // 16 bytes
    let class = classify_yaml_chars::<true>(input, 0).unwrap();

    // Check double quote at position 3
    assert_ne!(
        class.quotes_double & (1 << 3),
        0,
        "Double quote not found at position 3"
    );

    // Check double quote at position 7
    assert_ne!(
        class.quotes_double & (1 << 7),
        0,
        "Double quote not found at position 7"
    );

    // Check single quote at position 9
    assert_ne!(
        class.quotes_single & (1 << 9),
        0,
        "Single quote not found at position 9"
    );

    // Check single quote at position 11
    assert_ne!(
        class.quotes_single & (1 << 11),
        0,
        "Single quote not found at position 11"
    );
}

#[test]
fn test_classify_yaml_chars_backslash() {
    let input = b"text: \"esc\\n\"ok."; // 16 bytes
    let class = classify_yaml_chars::<true>(input, 0).unwrap();

    // Check backslash at position 10
    assert_ne!(
        class.backslashes & (1 << 10),
        0,
        "Backslash not found at position 10"
    );
}

#[test]
fn test_find_newline_basic() {
    let input = b"line1\nline2\nline3";
    assert_eq!(find_newline_x86(input, 0), Some(5));
    assert_eq!(find_newline_x86(input, 6), Some(5)); // 5 bytes from offset 6 = position 11
}

#[test]
fn test_find_newline_long() {
    let mut input = vec![b'x'; 100];
    input[50] = b'\n';
    assert_eq!(find_newline_x86(&input, 0), Some(50));
}

#[test]
fn test_find_newline_not_found() {
    let input = b"no newline here";
    assert_eq!(find_newline_x86(input, 0), None);
}

#[test]
fn test_classify_context_sensitive() {
    // Test ": " pattern (colon followed by space)
    let input = b"key: val t:1:2x."; // 16 bytes
    let class = classify_yaml_chars::<true>(input, 0).unwrap();

    // Colon at position N followed by space at N+1 means:
    // - Colon bit is set at position N
    // - Space bit is set at position N+1
    // - Shift space mask right by 1 to align with colon position
    // - AND with colon mask: colons & (spaces >> 1)
    let colon_space_pattern = class.colons & (class.spaces >> 1);

    // Position 3: colon followed by space at 4 should match
    assert_ne!(
        colon_space_pattern & (1 << 3),
        0,
        "Colon-space pattern not found at position 3"
    );

    // Positions 11, 13: colons not followed by space should not match
    assert_eq!(
        colon_space_pattern & (1 << 11),
        0,
        "False positive: colon-space at position 11"
    );
    assert_eq!(
        colon_space_pattern & (1 << 13),
        0,
        "False positive: colon-space at position 13"
    );
}

#[test]
fn test_classify_hyphen_space_pattern() {
    // Test "- " pattern (hyphen followed by space)
    let input = b"- item\nval-nosp."; // 16 bytes
    let class = classify_yaml_chars::<true>(input, 0).unwrap();

    // Hyphen at position N followed by space at N+1
    let hyphen_space_pattern = class.hyphens & (class.spaces >> 1);

    // Position 0: hyphen followed by space at 1 should match
    assert_ne!(
        hyphen_space_pattern & (1 << 0),
        0,
        "Hyphen-space pattern not found at position 0"
    );

    // Position 11: hyphen not followed by space should not match
    assert_eq!(
        hyphen_space_pattern & (1 << 11),
        0,
        "False positive: hyphen-space at position 11"
    );
}

/// Detection guard for AVX2; emits a visible `SKIPPED` line when
/// unavailable so a fully-skipped kernel doesn't read as green (#193).
fn has_avx2() -> bool {
    crate::util::simd::note_simd_skip_unless(is_x86_feature_detected!("avx2"), "avx2")
}

// ========================================================================
// SUCCINCTLY_SIMD dispatch clamp (#247)
// ========================================================================

/// Contract test for the `SUCCINCTLY_SIMD` clamp, in the spirit of
/// `SUCCINCTLY_EXPECT_SIMD` (#192): when a CI leg sets the variable, the
/// dispatcher must observably honor it, and a typo'd value must fail the
/// leg instead of silently un-clamping the suite. Reads the environment
/// only — never sets it — so it is race-free across test threads.
#[test]
fn test_succinctly_simd_env_contract() {
    let buf = [b'a'; 64];
    let width = classify_yaml_chars::<true>(&buf, 0).unwrap().width;

    match std::env::var("SUCCINCTLY_SIMD") {
        Ok(v) => match crate::util::simd::clamp::parse(&v) {
            Some(true) => {
                assert!(!avx2_enabled(), "SUCCINCTLY_SIMD={v} must clamp dispatch");
                assert_eq!(width, 16, "SUCCINCTLY_SIMD={v} must force 16-byte classify");
            }
            Some(false) => assert_eq!(
                width,
                if is_x86_feature_detected!("avx2") {
                    32
                } else {
                    16
                }
            ),
            None => panic!(
                "SUCCINCTLY_SIMD={v:?} is not a recognized level \
                     (scalar|sse2|sse42|sse4.2|avx2) — fix the caller so the \
                     clamp actually applies"
            ),
        },
        Err(_) => assert_eq!(
            width,
            if is_x86_feature_detected!("avx2") {
                32
            } else {
                16
            },
            "unclamped dispatch must classify at the detected width"
        ),
    }
}

/// All nine mask channels of a `YamlCharClass`, paired with names for
/// assertion messages.
///
/// `carriage_returns` was missing here until #185, so the channel #324 added
/// to the live terminator mask was the one channel the sweep below never
/// checked.
fn classify_channels(class: &YamlCharClass) -> [(u32, &'static str); 9] {
    [
        (class.newlines, "newlines"),
        (class.carriage_returns, "carriage_returns"),
        (class.colons, "colons"),
        (class.hyphens, "hyphens"),
        (class.spaces, "spaces"),
        (class.quotes_double, "quotes_double"),
        (class.quotes_single, "quotes_single"),
        (class.backslashes, "backslashes"),
        (class.hash, "hash"),
    ]
}

/// `HAS_CR` must zero the `\r` channel and change *nothing* else (#340).
///
/// Both halves matter. If the const failed to suppress the CR mask, the
/// optimization would be a no-op that still measured as a win by accident;
/// if it perturbed another channel, `skip_unquoted_simd` would start skipping
/// over colons or hashes and the parse would silently change shape.
#[test]
fn test_classify_has_cr_gate_only_affects_the_cr_channel() {
    // Every structural byte present at once, plus a `\r` at 1, 10, and 24 so
    // every tested offset's minimum (16-byte SSE2) window contains one: [0,
    // 16), [4, 20), and [16, 32) respectively. A single `\r` cannot satisfy
    // all three — those windows don't share a common byte.
    let input = b"a\rb\nc:d-e \r\"g'h\\i#jklmno\rqrstuvwxyz0123456789";
    for &offset in &[0usize, 4, 16] {
        let with = classify_yaml_chars::<true>(input, offset).unwrap();
        let without = classify_yaml_chars::<false>(input, offset).unwrap();

        assert_eq!(without.carriage_returns, 0, "CR mask must vanish @{offset}");
        assert_ne!(
            with.carriage_returns, 0,
            "fixture must actually contain a CR in the chunk @{offset}"
        );
        assert_eq!(with.width, without.width, "width must not change @{offset}");
        // carriage_returns is excluded: it is the one channel the gate is
        // *supposed* to change, already pinned by the two assertions above.
        for ((a, name), (b, _)) in classify_channels(&with)
            .iter()
            .zip(classify_channels(&without).iter())
            .filter(|((_, name), _)| *name != "carriage_returns")
        {
            assert_eq!(a, b, "{name} channel changed under HAS_CR=false @{offset}");
        }
    }
}

/// Per-kernel differential sweep for the classify path (#247, option 2 of
/// the issue): a lone structural byte at every position 0..40 of an
/// otherwise-inert buffer, asserted against both kernels directly. The
/// 16..31 window is exactly where the length-derived skip width swallowed
/// terminators after a 16-byte SSE2 classify (#231).
#[test]
fn test_classify_kernels_differential_terminator_sweep() {
    // Second field indexes into `classify_channels`; keep the two in step.
    let structural: [(u8, usize); 9] = [
        (b'\n', 0),
        (b'\r', 1),
        (b':', 2),
        (b'-', 3),
        (b' ', 4),
        (b'"', 5),
        (b'\'', 6),
        (b'\\', 7),
        (b'#', 8),
    ];
    let run_avx2 = has_avx2();

    for &(byte, channel) in &structural {
        for pos in 0..40usize {
            let mut buf = [b'a'; 48];
            buf[pos] = byte;

            // SSE2 kernel at offset 0: sees bytes 0..16 only.
            let sse2 = unsafe { classify_yaml_chars_sse2::<true>(&buf, 0) };
            assert_eq!(sse2.width, 16, "SSE2 must report a 16-byte width");
            for (i, (mask, name)) in classify_channels(&sse2).iter().enumerate() {
                let expected = if i == channel && pos < 16 {
                    1u32 << pos
                } else {
                    0
                };
                assert_eq!(
                    *mask, expected,
                    "SSE2@0 {name} mask for 0x{byte:02x} at {pos}"
                );
            }

            // SSE2 kernel at offset 16: covers the #231 window 16..31.
            let sse2_hi = unsafe { classify_yaml_chars_sse2::<true>(&buf, 16) };
            for (i, (mask, name)) in classify_channels(&sse2_hi).iter().enumerate() {
                let expected = if i == channel && (16..32).contains(&pos) {
                    1u32 << (pos - 16)
                } else {
                    0
                };
                assert_eq!(
                    *mask, expected,
                    "SSE2@16 {name} mask for 0x{byte:02x} at {pos}"
                );
            }

            if run_avx2 {
                let avx2 = unsafe { classify_yaml_chars_avx2::<true>(&buf, 0) };
                assert_eq!(avx2.width, 32, "AVX2 must report a 32-byte width");
                let sse2_lo = classify_channels(&sse2);
                for (i, (mask, name)) in classify_channels(&avx2).iter().enumerate() {
                    let expected = if i == channel && pos < 32 {
                        1u32 << pos
                    } else {
                        0
                    };
                    assert_eq!(
                        *mask, expected,
                        "AVX2 {name} mask for 0x{byte:02x} at {pos}"
                    );
                    assert_eq!(
                        *mask & 0xFFFF,
                        sse2_lo[i].0,
                        "AVX2 low 16 bits must equal SSE2 ({name}, 0x{byte:02x} at {pos})"
                    );
                }
            }
        }
    }
}

/// `plain_scalar_terminators` is the mask the *live* `skip_unquoted_simd`
/// runs on ([`crate::yaml::parser`]), so it is the copy that matters and the
/// one nothing tested before #185. Asserted per byte rather than as an OR of
/// the channel fields, which would restate the implementation: a channel
/// added to or dropped from the set changes which bytes stop the skip, and
/// that is what this pins.
///
/// The twin of this test for the broadword widths is
/// `plain_scalar_terminators_stop_at_structure_but_not_at_spaces` in
/// `yaml::simd::broadword`; the two sets must stay identical because the
/// parser's byte loop is shared.
#[test]
fn plain_scalar_terminators_is_exactly_line_break_colon_hash() {
    // A terminator must be a superset of what the byte loop breaks on, and
    // must exclude space — a plain scalar may contain one (`key: hello
    // world`), so stopping there only shortens the skip.
    let terminating = *b"\n\r:#";
    let passing = *b" \t-\"'\\a0";

    for byte in terminating.into_iter().chain(passing) {
        let mut buf = [b'a'; 48];
        buf[3] = byte;
        let class = classify_yaml_chars::<true>(&buf, 0).expect("48 bytes available");
        let stops = class.plain_scalar_terminators::<true>() & (1 << 3) != 0;

        assert_eq!(
            stops,
            terminating.contains(&byte),
            "0x{byte:02x} ({:?}) must {} a plain scalar",
            byte as char,
            if terminating.contains(&byte) {
                "terminate"
            } else {
                "not terminate"
            }
        );
    }

    // An inert chunk sets nothing, so the mask is not simply always hot.
    let inert = [b'a'; 48];
    let class = classify_yaml_chars::<true>(&inert, 0).expect("48 bytes available");
    assert_eq!(class.plain_scalar_terminators::<true>(), 0);
}

/// The `HAS_CR == false` specialization drops `\r` from the terminator set —
/// the whole point of the const (#340). Sound only because the parser reaches
/// this arm only for documents with no `\r` in them at all, so pin the
/// remaining three bytes too: the gate must remove the CR arm and nothing
/// else.
#[test]
fn plain_scalar_terminators_without_cr_drops_only_the_cr_arm() {
    for (byte, stops_ungated) in [(b'\n', true), (b'\r', true), (b':', true), (b'#', true)] {
        let mut buf = [b'a'; 48];
        buf[3] = byte;
        let class = classify_yaml_chars::<false>(&buf, 0).expect("48 bytes available");

        assert_eq!(
            class.plain_scalar_terminators::<false>() & (1 << 3) != 0,
            stops_ungated && byte != b'\r',
            "0x{byte:02x} ({:?}) under HAS_CR == false",
            byte as char
        );
    }
}

// ========================================================================
// parse_anchor_name AVX2/scalar differential tests (#404 follow-up)
// ========================================================================

/// The AVX2 kernel used to treat every `:` as an unconditional terminator
/// (missing the "only when followed by whitespace" rule the doc comment
/// itself described), shrinking a name like `:@*!$"<foo>` to empty. Confirmed
/// against the YAML Test Suite's W5VH case ("Allowed characters in alias"),
/// which the strict validator's alias-scope check (#404) turned into a
/// spurious `unknown anchor` rejection on x86_64 only — `parse_anchor_name`
/// is shared with the loader (`src/yaml/parser.rs`), so this also risked
/// silently breaking real anchor resolution on x86_64 hardware, just never
/// observed because typical anchor names don't contain a bare `:`.
///
/// Differential against [`parse_anchor_name_scalar`] — the reference both
/// this kernel and [`super::neon::parse_anchor_name_neon`] are meant to
/// match — over every placement class the colon rule must distinguish:
/// colon-then-whitespace (terminates before the colon), colon-then-name-char
/// (colon is content, scan continues), a colon run before whitespace, and
/// colon-then-flow-indicator (the colon rule only checks for whitespace, so
/// the flow indicator terminates and the colon stays in the name). Buffers
/// are 64 bytes so every case is reached through the 32-byte AVX2 loop
/// rather than its scalar tail, including a colon placed as the last byte of
/// the first chunk so the next-byte lookahead crosses the chunk boundary.
#[test]
fn test_parse_anchor_name_avx2_matches_scalar_around_colons() {
    if !has_avx2() {
        return;
    }

    let case = |input: &[u8], start: usize| {
        let scalar = parse_anchor_name_scalar(input, start);
        let avx2 = unsafe { parse_anchor_name_avx2(input, start) };
        assert_eq!(
            avx2,
            scalar,
            "AVX2/scalar mismatch for {:?} from {start}",
            String::from_utf8_lossy(input)
        );
        avx2
    };

    // The exact W5VH name, embedded so the colon lands inside the first
    // 32-byte AVX2 chunk: `:@*!$"<foo>` followed by `: ` (colon-space,
    // terminates before the colon) then filler.
    let mut buf = b":@*!$\"<foo>: ".to_vec();
    buf.extend(core::iter::repeat_n(b'a', 64 - buf.len()));
    assert_eq!(case(&buf, 0), 11, "name must stop before the `: ` pair");

    // A colon immediately followed by whitespace at the very start.
    let mut buf = b": ".to_vec();
    buf.extend(core::iter::repeat_n(b'a', 62));
    assert_eq!(
        case(&buf, 0),
        0,
        "empty name: `:` is followed by whitespace"
    );

    // A colon followed by a non-whitespace name character: content, not a
    // terminator; the scan continues to the real terminator (a space).
    let mut buf = b"a:b c".to_vec();
    buf.extend(core::iter::repeat_n(b'a', 59));
    assert_eq!(case(&buf, 0), 3, "`a:b` is all name; stops at the space");

    // A run of colons before the whitespace that actually terminates.
    let mut buf = b"foo::: bar".to_vec();
    buf.extend(core::iter::repeat_n(b'a', 54));
    assert_eq!(case(&buf, 0), 5, "stops at the colon adjacent to the space");

    // A colon followed by a flow indicator: the colon rule only checks for
    // whitespace, so the colon is content and the flow indicator (not the
    // colon) is the terminator.
    for term in *b",]}" {
        let mut buf = vec![b'a', b':'];
        buf.push(term);
        buf.extend(core::iter::repeat_n(b'a', 61));
        assert_eq!(
            case(&buf, 0),
            2,
            "colon before {:?} is content; {:?} terminates",
            term as char,
            term as char
        );
    }

    // A colon as the last byte of the first 32-byte chunk, with the
    // terminating whitespace as the first byte of the next chunk — the
    // next-byte check must read across the chunk boundary correctly.
    let mut buf = vec![b'a'; 31];
    buf.push(b':');
    buf.push(b' ');
    buf.extend(core::iter::repeat_n(b'a', 32));
    assert_eq!(case(&buf, 0), 31, "boundary-crossing colon-space");

    // The same shape, but the colon is not followed by whitespace across
    // the boundary: it stays content and scanning continues past it.
    let mut buf = vec![b'a'; 31];
    buf.push(b':');
    buf.push(b'b');
    buf.push(b' ');
    buf.extend(core::iter::repeat_n(b'a', 31));
    assert_eq!(case(&buf, 0), 33, "boundary-crossing colon-then-name-char");
}
