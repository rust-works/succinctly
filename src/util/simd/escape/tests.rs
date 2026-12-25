use super::*;

/// Independent scalar reference (kept separate from the module's own `scalar`
/// so a bug in the shared machinery cannot mask itself).
fn reference(bytes: &[u8], start: usize) -> usize {
    for (i, &b) in bytes[start..].iter().enumerate() {
        if b == b'"' || b == b'\\' || b < 0x20 {
            return start + i;
        }
    }
    bytes.len()
}

#[test]
fn basic_quote() {
    assert_eq!(find_json_escape(b"hello\"world", 0), 5);
}

#[test]
fn basic_backslash() {
    assert_eq!(find_json_escape(b"hello\\world", 0), 5);
}

#[test]
fn basic_control() {
    assert_eq!(find_json_escape(b"hello\nworld", 0), 5);
    assert_eq!(find_json_escape(b"hello\tworld", 0), 5);
    assert_eq!(find_json_escape(b"hello\x00world", 0), 5);
}

#[test]
fn none_found_returns_len() {
    let input = b"hello world";
    assert_eq!(find_json_escape(input, 0), input.len());
}

#[test]
fn long_string_simd_path() {
    let mut input = vec![b'a'; 100];
    input[50] = b'"';
    assert_eq!(find_json_escape(&input, 0), 50);
}

#[test]
fn empty_input() {
    assert_eq!(find_json_escape(b"", 0), 0);
}

#[test]
fn start_past_end() {
    let input = b"hello";
    assert_eq!(find_json_escape(input, 10), input.len());
}

#[test]
fn with_offset() {
    let input = b"abc\"def\"ghi";
    assert_eq!(find_json_escape(input, 0), 3);
    assert_eq!(find_json_escape(input, 4), 7);
}

#[test]
fn escape_at_chunk_and_double_chunk_boundary() {
    // Straddle the 16-byte and 32-byte chunk edges.
    for &(size, pos) in &[(32usize, 16usize), (64, 32), (32, 15)] {
        let mut input = vec![b'a'; size];
        input[pos] = if pos == 15 { b'\t' } else { b'"' };
        assert_eq!(find_json_escape(&input, 0), pos);
    }
}

#[test]
fn simd_matches_scalar_including_utf8() {
    let cases: &[&[u8]] = &[
        b"",
        b"\"",
        b"\\",
        b"\n",
        b"\t",
        b"\r",
        b"\x00",
        b"no special chars here",
        b"quote at end\"",
        b"\"quote at start",
        b"has\\backslash",
        b"has both \" and \\ chars",
        b"control\x01char",
        &[b'x'; 100],
        // Non-ASCII: `byte < 0x20` must be an UNSIGNED test; a signed one
        // flags every byte >= 0x80 (#150/#230).
        "love ♥ and peace ☮".as_bytes(),
        "aaaaaaaaaaaaaaaa♥".as_bytes(),
        "日本語のテキストはここにあります".as_bytes(),
        "emoji 😁 in a string long enough for a full chunk".as_bytes(),
    ];
    for &input in cases {
        for start in 0..=input.len() {
            assert_eq!(
                reference(input, start),
                find_json_escape(input, start),
                "mismatch for {input:?} at start {start}"
            );
        }
    }
}

/// Every byte value at every alignment, against the scalar reference.
///
/// The test that would have caught #230: the x86 path once used a *signed*
/// compare for `byte < 0x20`, so bytes >= 0x80 read as negative and were
/// reported as control characters. Sweeping the offset matters as much as the
/// value — SIMD engages only on full 16/32-byte chunks, so a byte is checked
/// by SIMD at some positions and by the scalar tail at others.
#[test]
fn exhaustive_bytes_match_scalar() {
    for byte in 0u8..=255 {
        for pos in 0..40usize {
            let mut input = vec![b'a'; 40];
            input[pos] = byte;
            assert_eq!(
                reference(&input, 0),
                find_json_escape(&input, 0),
                "mismatch for byte {byte:#04x} at offset {pos}"
            );
        }
    }
}

/// The contract callers rely on: the returned index either is the end of
/// input or points at a byte that genuinely needs escaping — never mid-UTF-8.
#[test]
fn never_points_at_a_safe_byte() {
    let inputs: &[&str] = &[
        "love ♥ and peace ☮",
        "aaaaaaaaaaaaaaaa♥bbbbbbbbbbbbbbbb",
        "日本語のテキストはここにあります、もっと長く",
        "emoji 😁 in a string long enough for a full chunk",
        "mixed ♥ with \"quotes\" and \\slashes\\ and \nnewlines",
    ];
    for s in inputs {
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let pos = find_json_escape(bytes, i);
            assert!(pos >= i && pos <= bytes.len(), "out of range for {s:?}");
            if pos == bytes.len() {
                break;
            }
            let b = bytes[pos];
            assert!(
                b == b'"' || b == b'\\' || b < 0x20,
                "index {pos} for {s:?} points at safe byte {b:#04x}"
            );
            i = pos + 1;
        }
    }
}

/// The module-level `scalar` fallback is only reached through the SIMD
/// kernels' short-string path (arch-dependent) or a scalar-only build, so
/// exercise it directly on every target for parity and coverage.
#[test]
fn scalar_fallback_matches_reference() {
    let cases: &[&[u8]] = &[
        b"",
        b"\"",
        b"\\",
        b"\n",
        b"plain text",
        b"quote\"in\\the\tmiddle",
        "caf\u{e9} \u{2665} unicode".as_bytes(),
        &[b'x'; 40],
    ];
    for &input in cases {
        for start in 0..=input.len() {
            assert_eq!(
                reference(input, start),
                super::json_escape::scalar(input, start),
                "scalar mismatch for {input:?} at start {start}"
            );
        }
    }
}

// ------------------------------------------------------------------------
// Per-kernel differential tests (#193): exercise each x86 kernel directly,
// regardless of what the dispatcher would pick, so the SSE2 kernel is tested
// on AVX2 hardware and both are checked against the scalar reference across
// the byte range (the tests that would have caught #150/#230). Gated off under
// `scalar-yaml`, which cfg-excludes the very kernels these tests call.
// ------------------------------------------------------------------------
#[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
mod x86_kernels {
    use super::reference;

    /// AVX2 detection guard; emits a visible `SKIPPED` line when unavailable
    /// so a fully-skipped kernel does not read as green (#193).
    fn has_avx2() -> bool {
        crate::util::simd::note_simd_skip_unless(is_x86_feature_detected!("avx2"), "avx2")
    }

    fn sse2_index(input: &[u8], start: usize) -> usize {
        // SAFETY: SSE2 is the x86_64 baseline.
        unsafe { super::super::json_escape::sse2(input, start) }
            .map_or(input.len(), |off| start + off)
    }

    fn avx2_index(input: &[u8], start: usize) -> usize {
        // SAFETY: gated on runtime AVX2 detection by callers.
        unsafe { super::super::json_escape::avx2(input, start) }
            .map_or(input.len(), |off| start + off)
    }

    /// Multibyte UTF-8 cases sized to hit the SSE2 16-byte loop, the AVX2
    /// 32-byte loop, its 16-byte tail, and the scalar tails.
    fn non_ascii_cases() -> Vec<&'static [u8]> {
        vec![
            "café au lait, s'il vous plaît".as_bytes(),
            "love ♥ and peace ☮".as_bytes(), // original #230 repro
            "日本語のテキストはここにあります".as_bytes(),
            "emoji 😁 in a string long enough for a full chunk".as_bytes(),
            "aaaaaaaaaaaaaaaa♥".as_bytes(), // multibyte at the 16-byte boundary
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa😁".as_bytes(), // at the 32-byte boundary
            "mixed \"quote\" and café and \\ backslash".as_bytes(),
            "日本語 with a \n control in the middle of CJK 文字".as_bytes(),
        ]
    }

    #[test]
    fn kernels_match_scalar_non_ascii() {
        let run_avx2 = has_avx2();
        for input in non_ascii_cases() {
            for start in [0usize, 1, 3] {
                assert_eq!(
                    reference(input, start),
                    sse2_index(input, start),
                    "SSE2 mismatch for {input:?} at start {start}"
                );
                if run_avx2 {
                    assert_eq!(
                        reference(input, start),
                        avx2_index(input, start),
                        "AVX2 mismatch for {input:?} at start {start}"
                    );
                }
            }
        }
    }

    #[test]
    fn sse2_exhaustive_bytes_match_scalar() {
        // Two 16-byte SSE2 chunks plus the scalar tail; bytes >= 0x80 are the
        // ones the signed compare misclassified (#150/#230).
        for byte in 0u8..=255 {
            for pos in 0..40 {
                let mut input = [b'a'; 40];
                input[pos] = byte;
                assert_eq!(
                    reference(&input, 0),
                    sse2_index(&input, 0),
                    "SSE2 mismatch for byte 0x{byte:02x} at {pos}"
                );
            }
        }
    }

    #[test]
    fn avx2_exhaustive_bytes_match_scalar() {
        // 56-byte buffer: one 32-byte AVX2 chunk, one 16-byte SSE2 tail, and
        // an 8-byte scalar tail — every internal path of the kernel. Skipped
        // (visibly, via has_avx2) on hardware without AVX2.
        if has_avx2() {
            for byte in 0u8..=255 {
                for pos in 0..56 {
                    let mut input = [b'a'; 56];
                    input[pos] = byte;
                    assert_eq!(
                        reference(&input, 0),
                        avx2_index(&input, 0),
                        "AVX2 mismatch for byte 0x{byte:02x} at {pos}"
                    );
                }
            }
        }
    }

    #[test]
    fn kernels_return_early_when_start_at_or_past_end() {
        // The `start >= len` guard in each kernel is never reached through
        // find() (which guards start earlier); exercise it directly.
        assert_eq!(sse2_index(b"", 0), 0);
        assert_eq!(sse2_index(b"abc", 3), 3);
        assert_eq!(sse2_index(b"abc", 9), 3);
        if has_avx2() {
            assert_eq!(avx2_index(b"", 0), 0);
            assert_eq!(avx2_index(b"abc", 3), 3);
            assert_eq!(avx2_index(b"abc", 9), 3);
        }
    }

    #[test]
    fn dispatch_selects_both_tiers() {
        // Cover both dispatch branches: the SSE2 baseline (always reachable)
        // and the AVX2 tier (when detected). find() only ever picks AVX2 on
        // this runner, so the SSE2-baseline branch needs an explicit call.
        let input = b"a long enough plain string \"with\" some \\ escapes inside";
        let want = reference(input, 0);
        assert_eq!(super::super::json_escape::dispatch(input, 0, false), want);
        if has_avx2() {
            assert_eq!(super::super::json_escape::dispatch(input, 0, true), want);
        }
    }
}

// ------------------------------------------------------------------------
// NEON kernel exhaustive check (#186): every byte at positions covering the
// 16-byte NEON path, the chunk boundary, and the <16-byte scalar remainder.
// ------------------------------------------------------------------------
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
mod neon_kernel {
    use super::reference;

    #[test]
    fn exhaustive_bytes_match_scalar() {
        for b in 0u8..=255 {
            for &pos in &[0usize, 1, 7, 15, 16, 17, 31, 32, 33, 47] {
                let mut input = vec![b'A'; 48];
                input[pos] = b;
                for &start in &[0usize, 3, 16] {
                    assert_eq!(
                        reference(&input, start),
                        super::super::json_escape::neon(&input, start),
                        "NEON mismatch for byte 0x{b:02x} at pos {pos}, start {start}"
                    );
                }
            }
        }
    }

    #[test]
    fn neon_returns_len_when_start_past_end() {
        // The kernel's own `start >= len` guard, not reached through find().
        assert_eq!(super::super::json_escape::neon(b"abc", 9), 3);
    }

    /// The `shrn` nibble mask (#2963) maps lane `i` to nibble `i` and
    /// nothing else: pinned directly, lane by lane, so a lane-order slip
    /// (the narrowing interleaves neighbouring bytes) cannot hide behind
    /// the single-match sweep above, and with two matches per chunk so
    /// `trailing_zeros / 4` is checked to pick the *first* one.
    #[test]
    fn neon_nibble_mask_maps_each_lane_to_its_nibble_2963() {
        use core::arch::aarch64::vld1q_u8;
        for i in 0..16 {
            let mut lanes = [0u8; 16];
            lanes[i] = 0xFF;
            // SAFETY: NEON is mandatory on aarch64; `lanes` is 16 bytes.
            let mask = unsafe { super::super::neon_nibble_mask(vld1q_u8(lanes.as_ptr())) };
            assert_eq!(mask, 0xFu64 << (4 * i), "lane {i}");
            assert_eq!(mask.trailing_zeros() / 4, i as u32, "lane {i}");
            for j in (i + 1)..16 {
                lanes[j] = 0xFF;
                // SAFETY: as above.
                let mask = unsafe { super::super::neon_nibble_mask(vld1q_u8(lanes.as_ptr())) };
                assert_eq!(mask.trailing_zeros() / 4, i as u32, "lanes {i}+{j}");
                lanes[j] = 0;
            }
        }
        // SAFETY: as above.
        assert_eq!(
            unsafe { super::super::neon_nibble_mask(vld1q_u8([0u8; 16].as_ptr())) },
            0
        );
        assert_eq!(
            // SAFETY: as above.
            unsafe { super::super::neon_nibble_mask(vld1q_u8([0xFFu8; 16].as_ptr())) },
            u64::MAX
        );
    }
}

// ------------------------------------------------------------------------
// The `has_cr` precheck (#340).
//
// Both directions of a wrong answer matter, and only one of them is loud.
// Under-reporting (`false` when a `\r` is present) sends a CRLF document down
// the LF-only parser and silently corrupts it — `tests/yaml_crlf_tests.rs` and
// the CRLF/CR reruns in `tests/yq_golden_tests.rs` catch that. Over-reporting
// (`true` for a CR-free document) is *correct* and merely gives up the whole
// optimization, so nothing else in the suite would notice; that is what these
// exact-agreement tests are for.
// ------------------------------------------------------------------------
mod cr_precheck {
    use super::super::contains_cr;

    /// Independent reference, deliberately not `cr_scan::scalar`.
    fn reference(bytes: &[u8]) -> bool {
        bytes.contains(&b'\r')
    }

    #[test]
    fn agrees_with_reference_on_shapes() {
        let cases: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"\r".to_vec(),
            b"\n".to_vec(),
            b"a: 1\n".to_vec(),
            b"a: 1\r\n".to_vec(),
            b"a: 1\rb: 2".to_vec(),
            b"no breaks at all".to_vec(),
            vec![b'a'; 1000],
            // 0x0A and 0x0D differ in one bit; a mask built for the wrong
            // constant would still "find line breaks" and read as working.
            b"lots\nof\nline\nfeeds\nbut\nno\ncarriage\nreturns\n".to_vec(),
        ];
        for input in &cases {
            assert_eq!(
                reference(input),
                contains_cr(input),
                "mismatch for {input:?}"
            );
        }
    }

    /// A `\r` anywhere must be seen, whichever kernel path covers that offset.
    ///
    /// The lengths straddle every boundary in the three kernels: the 64-byte
    /// NEON/SSE2 main loop, the 128-byte AVX2 one, their 16- and 32-byte
    /// secondary loops, and the scalar remainder past both. A `\r` living only
    /// in a tail the main loop does not reach is exactly the miss that would
    /// send a CRLF document down the LF-only parser.
    #[test]
    fn finds_a_cr_at_every_offset_and_length() {
        for len in [
            0usize, 1, 15, 16, 17, 31, 32, 33, 47, 48, 63, 64, 65, 95, 96, 127, 128, 129, 191, 256,
            257,
        ] {
            let clean = vec![b'a'; len];
            assert!(!contains_cr(&clean), "false positive at len {len}");
            for pos in 0..len {
                let mut input = clean.clone();
                input[pos] = b'\r';
                assert!(contains_cr(&input), "missed CR at {pos} of {len}");
            }
        }
    }

    /// No other byte may be mistaken for `\r` — in particular not `\n`.
    #[test]
    fn no_other_byte_reports_as_cr() {
        for byte in 0u8..=255 {
            for pos in [0usize, 15, 16, 31, 32, 40] {
                let mut input = vec![b'a'; 48];
                input[pos] = byte;
                assert_eq!(
                    byte == b'\r',
                    contains_cr(&input),
                    "byte {byte:#04x} at {pos}"
                );
            }
        }
    }

    /// Every kernel directly, not just the one this CPU dispatches to.
    ///
    /// `contains_cr` picks a single backend per machine, so on an AVX2 runner
    /// the SSE2 kernel is never exercised by the tests above and on any x86
    /// box the NEON one is not compiled at all (#193). Sweep each available
    /// kernel over the same offsets the dispatcher test uses.
    #[test]
    fn every_available_kernel_agrees() {
        let lengths = [0usize, 15, 16, 31, 33, 63, 64, 65, 127, 128, 130];

        for len in lengths {
            let clean = vec![b'a'; len];
            let mut inputs = vec![(clean.clone(), false)];
            for pos in 0..len {
                let mut dirty = clean.clone();
                dirty[pos] = b'\r';
                inputs.push((dirty, true));
            }

            for (input, want) in &inputs {
                #[cfg(all(
                    target_arch = "aarch64",
                    not(feature = "broadword-yaml"),
                    not(feature = "scalar-yaml")
                ))]
                {
                    // SAFETY: NEON is mandatory on aarch64.
                    assert_eq!(
                        unsafe { super::super::contains_byte_neon(input, b'\r') },
                        *want,
                        "NEON, len {len}"
                    );
                }
                #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
                {
                    // SAFETY: SSE2 is the x86_64 baseline.
                    assert_eq!(
                        unsafe { super::super::contains_byte_sse2(input, b'\r') },
                        *want,
                        "SSE2, len {len}"
                    );
                    if crate::util::simd::note_simd_skip_unless(
                        is_x86_feature_detected!("avx2"),
                        "avx2",
                    ) {
                        // SAFETY: guarded by runtime detection.
                        assert_eq!(
                            unsafe { super::super::contains_byte_avx2(input, b'\r') },
                            *want,
                            "AVX2, len {len}"
                        );
                    }
                }
                assert_eq!(input.contains(&b'\r'), *want, "scalar, len {len}");
            }
        }
    }

    /// #6214: the same kernels answer for any needle, a tab included, and the
    /// dispatcher agrees with the scalar search at every offset.
    #[test]
    fn contains_byte_finds_a_tab_at_every_offset_6214() {
        // 0xC2 and 0xE2 are the parser's other needles; 0xFF is the high-bit extreme.
        for needle in [b'\t', 0xC2, 0xE2, 0xFF] {
            for len in [
                0usize, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 200,
            ] {
                let clean = vec![b'a'; len];
                assert!(!super::super::contains_byte(&clean, needle), "len {len}");
                for pos in 0..len {
                    let mut dirty = clean.clone();
                    dirty[pos] = needle;
                    assert!(
                        super::super::contains_byte(&dirty, needle),
                        "{needle:#x} at {pos} of {len}"
                    );
                    assert!(
                        !super::super::contains_byte(&dirty, b'\r'),
                        "{needle:#x} is no CR: {pos} of {len}"
                    );
                    #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
                    {
                        // SAFETY: SSE2 is the x86_64 baseline.
                        assert!(
                            unsafe { super::super::contains_byte_sse2(&dirty, needle) },
                            "SSE2 {needle:#x} at {pos} of {len}"
                        );
                    }
                    #[cfg(all(
                        target_arch = "aarch64",
                        not(feature = "broadword-yaml"),
                        not(feature = "scalar-yaml")
                    ))]
                    {
                        // SAFETY: NEON is mandatory on aarch64.
                        assert!(
                            unsafe { super::super::contains_byte_neon(&dirty, needle) },
                            "NEON {needle:#x} at {pos} of {len}"
                        );
                    }
                }
            }
        }
    }

    /// #8804: `prescan_yaml_controls`, `prescan_yaml_cr_tab`, `find_disallowed_c0`, and
    /// `find_nonchar_fffe_ffff` agree with an independent bytewise reference across lengths
    /// 0..=300, every byte value `0x00..=0xFF`, chunk boundaries, CRLF/TAB/emoji/CJK/BOM
    /// shapes, and every available SIMD kernel directly.
    #[test]
    fn prescan_yaml_controls_matches_reference_8804() {
        use super::super::{
            find_disallowed_c0, find_nonchar_fffe_ffff, prescan_yaml_controls, prescan_yaml_cr_tab,
            prescan_yaml_cr_tab_scalar, prescan_yaml_scalar, YamlPrescan,
        };

        fn reference(input: &[u8]) -> YamlPrescan {
            YamlPrescan {
                has_cr: input.contains(&b'\r'),
                has_tab: input.contains(&b'\t'),
                has_non_ascii: input.iter().any(|&b| b >= 0x80),
                has_disallowed_c0: input
                    .iter()
                    .any(|&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r')),
                may_have_fffe_ffff: input.contains(&0xEF),
            }
        }

        #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
        let has_avx2 =
            crate::util::simd::note_simd_skip_unless(is_x86_feature_detected!("avx2"), "avx2");

        let check_all_kernels = |input: &[u8], label: &str| {
            let want = reference(input);
            let want_cr_tab = (want.has_cr, want.has_tab, want.has_non_ascii);
            assert_eq!(prescan_yaml_controls(input), want, "dispatch: {label}");
            assert_eq!(prescan_yaml_scalar(input), want, "scalar: {label}");
            assert_eq!(
                prescan_yaml_cr_tab(input),
                want_cr_tab,
                "cr_tab dispatch: {label}"
            );
            assert_eq!(
                prescan_yaml_cr_tab_scalar(input),
                want_cr_tab,
                "cr_tab scalar: {label}"
            );
            #[cfg(all(
                target_arch = "aarch64",
                not(feature = "broadword-yaml"),
                not(feature = "scalar-yaml")
            ))]
            {
                // SAFETY: NEON is mandatory on aarch64.
                assert_eq!(
                    unsafe { super::super::prescan_yaml_neon(input) },
                    want,
                    "NEON: {label}"
                );
                assert_eq!(
                    unsafe { super::super::prescan_yaml_cr_tab_neon(input) },
                    want_cr_tab,
                    "cr_tab NEON: {label}"
                );
            }
            #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
            {
                // SAFETY: SSE2 is the x86_64 baseline.
                assert_eq!(
                    unsafe { super::super::prescan_yaml_sse2(input) },
                    want,
                    "SSE2: {label}"
                );
                assert_eq!(
                    unsafe { super::super::prescan_yaml_cr_tab_sse2(input) },
                    want_cr_tab,
                    "cr_tab SSE2: {label}"
                );
                if has_avx2 {
                    // SAFETY: guarded by runtime detection.
                    assert_eq!(
                        unsafe { super::super::prescan_yaml_avx2(input) },
                        want,
                        "AVX2: {label}"
                    );
                    assert_eq!(
                        unsafe { super::super::prescan_yaml_cr_tab_avx2(input) },
                        want_cr_tab,
                        "cr_tab AVX2: {label}"
                    );
                }
            }
            let want_c0 = input
                .iter()
                .position(|&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r'))
                .unwrap_or(input.len());
            assert_eq!(find_disallowed_c0(input, 0), want_c0, "find_c0: {label}");
            let want_nonchar = input
                .windows(3)
                .position(|w| matches!(w, [0xEF, 0xBF, 0xBE | 0xBF]));
            assert_eq!(
                find_nonchar_fffe_ffff(input, 0, input.len()),
                want_nonchar,
                "find_nonchar: {label}"
            );
        };

        // Lengths 0..=300: clean ASCII, all-LF, CRLF, tabbed ASCII.
        for len in 0..=300usize {
            check_all_kernels(&vec![b'a'; len], &format!("ascii len={len}"));
            check_all_kernels(&vec![b'\n'; len], &format!("lf len={len}"));
        }
        for len in [
            0usize, 1, 15, 16, 17, 31, 32, 33, 47, 48, 63, 64, 65, 96, 127, 128, 129, 256, 300,
        ] {
            let mut crlf = vec![b'a'; len];
            for chunk in crlf.chunks_mut(10) {
                if chunk.len() >= 2 {
                    chunk[0] = b'\r';
                    chunk[1] = b'\n';
                }
            }
            check_all_kernels(&crlf, &format!("crlf len={len}"));
            let mut tabbed = vec![b'a'; len];
            if !tabbed.is_empty() {
                tabbed[len / 2] = b'\t';
            }
            check_all_kernels(&tabbed, &format!("tabbed len={len}"));
        }

        // Every single byte 0x00..=0xFF at alignments covering 16B/32B/64B/128B chunks & tails
        // (including every byte in 0x10..=0x1F to pin AVX2's `xor 0x10 / min_epu8` path).
        for byte in 0u8..=255 {
            for pos in [
                0usize, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65, 95, 96, 127, 128, 139,
            ] {
                let mut buf = vec![b'a'; 140];
                buf[10] = b'\n';
                buf[pos] = byte;
                check_all_kernels(&buf, &format!("byte={byte:#04x} pos={pos}"));
            }
        }

        // Specific Unicode/byte cases:
        // - Latin, Cyrillic, CJK Unified, emoji -> no `0xEF`, so `may_have_fffe_ffff == false`
        // - CJK fullwidth (EF BC/BD), U+FEFF (EF BB BF), U+FFFD (EF BF BD) -> `0xEF` present
        //   so `may_have_fffe_ffff == true`, `find_nonchar_fffe_ffff == None`
        // - U+FFFE (EF BF BE) / U+FFFF (EF BF BF) across 16B/32B/64B/128B boundaries
        let bom_doc = "\u{FEFF}a: 1\nb: 2\n".repeat(10);
        let cjk_unified = "日本語のテキスト漢字中文テスト\n".repeat(10);
        let cjk_fullwidth = "ａｂｃ：１２３４５６７８９０\n".repeat(10);
        let emoji_doc = "a: 😀🎉🚀🔥💯\n".repeat(20);
        let fffd_doc = "a: \u{FFFD}\n".repeat(20);
        let only_bf = [b'a', 0xBF, b'b', b'\n'].repeat(40);
        let only_ef = [b'a', 0xEF, 0xBB, b'\n'].repeat(40);
        let named_cases: &[(&str, &[u8])] = &[
            ("bom", bom_doc.as_bytes()),
            ("cjk_unified", cjk_unified.as_bytes()),
            ("cjk_fullwidth", cjk_fullwidth.as_bytes()),
            ("emoji", emoji_doc.as_bytes()),
            ("fffd", fffd_doc.as_bytes()),
            ("only_bf", &only_bf),
            ("only_ef", &only_ef),
            ("crlf_clean", b"a: 1\r\nb: 2\r\n"),
            ("tab_clean", b"a:\t1\nb: 2\n"),
            ("crlf_tab_clean", b"a:\t1\r\nb: 2\r\n"),
            ("crlf_soh", b"a: 1\r\nb: \x01\r\n"),
            ("tab_us", b"a:\t1\nb: \x1f\n"),
            ("fffe_before_c0", "a: x\u{fffe}\x01y\n".as_bytes()),
            ("c0_before_fffe", "a: x\x01\u{fffe}y\n".as_bytes()),
            ("double_ef_fffe", b"a: x\xef\xef\xbf\xbey\n"),
            ("double_ef_ffff", b"a: x\xef\xef\xbf\xbfy\n"),
        ];
        for &(name, slice) in named_cases {
            check_all_kernels(slice, name);
        }
        assert!(!prescan_yaml_controls(cjk_unified.as_bytes()).may_have_fffe_ffff);
        assert!(!prescan_yaml_controls(emoji_doc.as_bytes()).may_have_fffe_ffff);
        assert!(!prescan_yaml_controls(&only_bf).may_have_fffe_ffff);
        for benign_ef in [
            bom_doc.as_bytes(),
            cjk_fullwidth.as_bytes(),
            fffd_doc.as_bytes(),
            only_ef.as_slice(),
        ] {
            assert!(prescan_yaml_controls(benign_ef).may_have_fffe_ffff);
            assert_eq!(find_nonchar_fffe_ffff(benign_ef, 0, benign_ef.len()), None);
        }

        // Split U+FFFE / U+FFFF across 16B, 32B, 64B, 128B boundaries.
        for boundary in [16usize, 32, 64, 128] {
            for seq in [&[0xEFu8, 0xBF, 0xBE][..], &[0xEF, 0xBF, 0xBF][..]] {
                for delta in [0usize, 1, 2] {
                    let pos = boundary - delta;
                    let mut buf = vec![b'a'; boundary + 16];
                    buf[pos..pos + 3].copy_from_slice(seq);
                    check_all_kernels(
                        &buf,
                        &format!("split seq={seq:?} boundary={boundary} pos={pos}"),
                    );
                }
            }
        }

        // `find_nonchar_fffe_ffff` respects `start` and `end` bounds.
        let two = "a: \u{fffe} b: \u{ffff}\n".as_bytes();
        assert_eq!(find_nonchar_fffe_ffff(two, 0, two.len()), Some(3));
        assert_eq!(find_nonchar_fffe_ffff(two, 0, 5), None); // `end` cuts off 3rd byte
        assert_eq!(find_nonchar_fffe_ffff(two, 0, 6), Some(3));
        assert_eq!(find_nonchar_fffe_ffff(two, 4, two.len()), Some(10));
        assert_eq!(find_nonchar_fffe_ffff(two, 11, two.len()), None);

        // Multi-class >=128B buffers placing `\t` (bit 0), `\r` (bit 1), a disallowed low C0
        // byte (`0x01`, bit 2), a `0x10..=0x1F` byte (`0x10`), and `0xEF` in distinct lanes
        // across both 2-way ILP accumulators (`acc_*0` and `acc_*1`), pinning horizontal OR
        // reduction on NEON (64B/iter) and AVX2 (128B/iter) directly.
        for &(tab_pos, cr_pos, lo_pos, hi_pos, ef_pos) in &[
            (1usize, 18, 35, 52, 69),
            (3, 36, 70, 104, 130),
            (17, 1, 51, 33, 129),
        ] {
            let mut buf = vec![b'a'; 160];
            buf[tab_pos] = b'\t';
            buf[cr_pos] = b'\r';
            buf[lo_pos] = 0x01;
            check_all_kernels(&buf, "multi_class_lo");
            buf[hi_pos] = 0x10;
            buf[ef_pos] = 0xEF;
            check_all_kernels(&buf, "multi_class_all");
            // Also without disallowed C0 (`\t` + `\r` in distinct lanes -> bit 0 | bit 1).
            let mut cr_tab_only = vec![b'a'; 160];
            cr_tab_only[tab_pos] = b'\t';
            cr_tab_only[cr_pos] = b'\r';
            check_all_kernels(&cr_tab_only, "multi_class_cr_tab");
        }

        // Direct scalar fallback checks for `disallowed_c0` and `byte_ef`.
        let c0_sample = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\x01bbbb\xef\xbf\xbecccc";
        assert_eq!(super::super::disallowed_c0::scalar(c0_sample, 0), 33);
        assert_eq!(super::super::byte_ef::scalar(c0_sample, 0), 38);

        // Cover both tiers of `prescan_yaml_dispatch`, `prescan_yaml_cr_tab_dispatch`,
        // `disallowed_c0::dispatch`, and `byte_ef::dispatch` on x86_64 (even on AVX2 CI).
        #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
        {
            let sample = b"a: 1\r\nb:\t2\nc: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n";
            let want = reference(sample);
            let want_cr_tab = (want.has_cr, want.has_tab, want.has_non_ascii);
            assert_eq!(super::super::prescan_yaml_dispatch(sample, false), want);
            assert_eq!(
                super::super::prescan_yaml_cr_tab_dispatch(sample, false),
                want_cr_tab
            );
            assert_eq!(
                super::super::disallowed_c0::dispatch(c0_sample, 0, false),
                33
            );
            assert_eq!(super::super::byte_ef::dispatch(c0_sample, 0, false), 38);
            if has_avx2 {
                assert_eq!(super::super::prescan_yaml_dispatch(sample, true), want);
                assert_eq!(
                    super::super::prescan_yaml_cr_tab_dispatch(sample, true),
                    want_cr_tab
                );
                assert_eq!(
                    super::super::disallowed_c0::dispatch(c0_sample, 0, true),
                    33
                );
                assert_eq!(super::super::byte_ef::dispatch(c0_sample, 0, true), 38);
            }
        }
    }

    #[test]
    fn find_json_escape_jq_matches_scalar_across_lengths_and_del() {
        let reference = |bytes: &[u8], start: usize| -> usize {
            for (i, &b) in bytes.iter().enumerate().skip(start) {
                if b == b'"' || b == b'\\' || b < 0x20 || b == 0x7F {
                    return i;
                }
            }
            bytes.len()
        };
        for len in [0, 1, 7, 15, 16, 17, 31, 32, 33, 64, 97] {
            let plain = vec![b'a'; len];
            assert_eq!(
                super::super::find_json_escape_jq(&plain, 0),
                len,
                "plain len={len}"
            );
            assert_eq!(
                super::super::find_json_escape_jq(&plain, len + 5),
                len,
                "past-end len={len}"
            );
            for special in [b'"', b'\\', 0x00, 0x08, 0x0C, b'\n', 0x1F, 0x7F] {
                for pos in [0, len / 2, len.saturating_sub(1)] {
                    if pos >= len {
                        continue;
                    }
                    let mut buf = vec![b'x'; len];
                    buf[pos] = special;
                    assert_eq!(
                        super::super::find_json_escape_jq(&buf, 0),
                        reference(&buf, 0),
                        "len={len} pos={pos} special=0x{special:02x}"
                    );
                }
            }
        }
        // Non-ASCII bytes (>= 0x80) must never trigger jq's escape scan.
        let utf8 = "café naïve — emoji 🚀 repeated café naïve — emoji 🚀".as_bytes();
        assert_eq!(super::super::find_json_escape_jq(utf8, 0), utf8.len());
    }
}
