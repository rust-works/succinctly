#![allow(unsafe_code)] // the x86_64 test drives the raw AVX2 kernel directly

use super::{decode_code_point, validate_utf8, validate_utf8_scalar, Utf8Error, Utf8ErrorKind};
use alloc::string::String;
use alloc::vec::Vec;

/// Tiny deterministic xorshift64 RNG — keeps the corpus reproducible without
/// a dev-dependency on `rand`.
struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }
    fn below(&mut self, n: u32) -> u32 {
        self.next_u32() % n
    }
}

/// `len` uniformly random bytes.
fn random_bytes(rng: &mut Rng, len: usize) -> Vec<u8> {
    (0..len).map(|_| (rng.next_u32() & 0xFF) as u8).collect()
}

/// A pseudo-random *valid* UTF-8 buffer of at least `min_len` bytes, mixing
/// all four sequence lengths. `char::from_u32` guarantees validity by
/// rejecting surrogates and out-of-range code points.
fn random_valid_utf8(rng: &mut Rng, min_len: usize) -> Vec<u8> {
    let mut s = String::new();
    while s.len() < min_len {
        let cp = match rng.below(4) {
            0 => rng.below(0x80),
            1 => 0x80 + rng.below(0x800 - 0x80),
            2 => 0x800 + rng.below(0x1_0000 - 0x800),
            _ => 0x1_0000 + rng.below(0x11_0000 - 0x1_0000),
        };
        if let Some(c) = char::from_u32(cp) {
            s.push(c);
        }
    }
    s.into_bytes()
}

/// Portable twin of the AVX2 kernel's *logic*: the identical per-byte
/// predicate (`is_cont` vs `must_cont`, the never-valid bytes, and the E0/
/// ED/F0/F4 special cases), evaluated over positions `0..=len` — where index
/// `len` is the first byte of the kernel's always-run zero-padded tail block,
/// which is what catches end-of-input truncation. Out-of-range indices read
/// as `0`, matching the zero fill.
///
/// Testing this against `core::str::from_utf8` validates the block algorithm
/// on non-x86 hosts; any divergence localized purely to the intrinsics is
/// left for the x86 [`avx2_kernel_matches_std`] leg.
fn avx2_logic_reference(input: &[u8]) -> bool {
    let len = input.len();
    if len == 0 {
        return true;
    }
    let at = |i: isize| -> u8 {
        if i < 0 || i as usize >= len {
            0
        } else {
            input[i as usize]
        }
    };
    for i in 0..=len as isize {
        let c = at(i);
        let p1 = at(i - 1);
        let p2 = at(i - 2);
        let p3 = at(i - 3);
        let is_cont = (c & 0xC0) == 0x80;
        let must_cont = p1 >= 0xC0 || p2 >= 0xE0 || p3 >= 0xF0;
        let err = (is_cont != must_cont)
            || (c & 0xFE) == 0xC0 // 0xC0 / 0xC1 (overlong 2-byte lead)
            || c >= 0xF5 // 0xF5..=0xFF (never a valid lead)
            || (p1 == 0xE0 && c < 0xA0) // overlong 3-byte
            || (p1 == 0xED && c >= 0xA0) // surrogate
            || (p1 == 0xF0 && c < 0x90) // overlong 4-byte
            || (p1 == 0xF4 && c >= 0x90); // above U+10FFFF
        if err {
            return false;
        }
    }
    true
}

/// The block algorithm (portable twin of the AVX2 kernel) agrees with std
/// over a large corpus. Runs on every architecture, so it gates the kernel's
/// *logic* even where AVX2 can't execute.
#[test]
fn avx2_logic_matches_std() {
    let mut rng = Rng(0x5eed_1234_9999_0001);
    for _ in 0..60_000 {
        let len = rng.below(140) as usize;
        let bytes = random_bytes(&mut rng, len);
        assert_eq!(
            avx2_logic_reference(&bytes),
            core::str::from_utf8(&bytes).is_ok(),
            "block logic disagreed with std on {bytes:02x?}"
        );
    }
    for _ in 0..10_000 {
        let min_len = rng.below(300) as usize;
        let mut bytes = random_valid_utf8(&mut rng, min_len);
        if !bytes.is_empty() && rng.below(2) == 0 {
            let i = rng.below(bytes.len() as u32) as usize;
            bytes[i] = (rng.next_u32() & 0xFF) as u8;
        }
        assert_eq!(
            avx2_logic_reference(&bytes),
            core::str::from_utf8(&bytes).is_ok(),
        );
    }
}

/// Block-edge offsets shared by both fixture builders.
///
/// `0..=7` covers every residue mod 8, which is what the broadword scan
/// needs: its ASCII skip can leave `pos` anywhere inside a word, and a bug
/// that only fires at, say, a 3-byte skip would otherwise go unseen. (The
/// original offsets were chosen for the 32-byte AVX2 blocks and hit only
/// residues 0, 1, 6 and 7.) `8..=17` adds a second word plus a guard for a
/// possible future 16-byte block, and the larger values keep the AVX2
/// 32/64-byte edges covered.
const BOUNDARY_OFFSETS: [usize; 26] = [
    0, 1, 2, 3, 4, 5, 6, 7, // every residue mod 8 (broadword word edges)
    8, 9, 10, 11, 12, 13, 14, 15, 16, 17, // second word / 16-byte guard
    29, 30, 31, 32, 33, 62, 63, 64, // AVX2 32/64-byte block edges
];

/// Invalid fixtures: one per error kind, placed at offsets that straddle the
/// 8/16-byte broadword word edges and the 32/64-byte SIMD block edges, and
/// land at end-of-input.
fn invalid_boundary_fixtures() -> Vec<Vec<u8>> {
    let bad_seqs: &[&[u8]] = &[
        &[0x80],                   // stray continuation
        &[0xC0, 0x80],             // overlong 2-byte
        &[0xC1, 0xBF],             // overlong 2-byte
        &[0xE0, 0x80, 0x80],       // overlong 3-byte
        &[0xED, 0xA0, 0x80],       // surrogate U+D800
        &[0xF0, 0x80, 0x80, 0x80], // overlong 4-byte
        &[0xF4, 0x90, 0x80, 0x80], // above U+10FFFF
        &[0xF5],                   // invalid lead
        &[0xFF],                   // invalid lead
        &[0xC2],                   // truncated 2-byte at EOF
        &[0xE0, 0xA0],             // truncated 3-byte at EOF
        &[0xF0, 0x90, 0x80],       // truncated 4-byte at EOF
    ];
    let mut out = Vec::new();
    for seq in bad_seqs {
        for &off in &BOUNDARY_OFFSETS {
            let mut buf: Vec<u8> = core::iter::repeat_n(b'a', off).collect();
            buf.extend_from_slice(seq);
            out.push(buf);
        }
    }
    out
}

/// Valid fixtures: valid multi-byte sequences straddling block edges (guards
/// against false rejects at the cross-block `prev1/prev2/prev3` carry).
fn valid_boundary_fixtures() -> Vec<Vec<u8>> {
    let good_seqs: &[&[u8]] = &[
        "é".as_bytes(),          // 2-byte
        "€".as_bytes(),          // 3-byte
        "😀".as_bytes(),         // 4-byte
        "\u{D7FF}".as_bytes(),   // just below surrogate range (3-byte)
        "\u{10FFFF}".as_bytes(), // maximum code point (4-byte)
    ];
    let mut out = Vec::new();
    for seq in good_seqs {
        for &off in &BOUNDARY_OFFSETS {
            let mut buf: Vec<u8> = core::iter::repeat_n(b'a', off).collect();
            buf.extend_from_slice(seq);
            buf.push(b'z');
            out.push(buf);
        }
    }
    out
}

/// Portable oracle: the scalar validator agrees with std on validity for
/// random byte soup (lengths straddle the 32/64-byte SIMD block edges) and
/// for valid UTF-8 with occasional single-byte corruption.
#[test]
fn scalar_matches_std() {
    let mut rng = Rng(0x1234_5678_9abc_def0);
    for _ in 0..20_000 {
        let len = rng.below(80) as usize;
        let bytes = random_bytes(&mut rng, len);
        assert_eq!(
            validate_utf8_scalar(&bytes).is_ok(),
            core::str::from_utf8(&bytes).is_ok(),
            "scalar disagreed with std on {bytes:02x?}"
        );
    }
    for _ in 0..5_000 {
        let min_len = rng.below(200) as usize;
        let mut bytes = random_valid_utf8(&mut rng, min_len);
        if !bytes.is_empty() && rng.below(2) == 0 {
            let i = rng.below(bytes.len() as u32) as usize;
            bytes[i] ^= 0xFF;
        }
        assert_eq!(
            validate_utf8_scalar(&bytes).is_ok(),
            core::str::from_utf8(&bytes).is_ok(),
        );
    }
}

/// #1423 review: `decode_code_point`'s Some/None verdict on a byte
/// buffer must agree with whether `validate_utf8_scalar` accepts that
/// *same* buffer, provided the buffer is exactly one sequence long
/// (its length equals `sequence_length` of its own first byte) — the
/// only case where the two functions are actually answering the same
/// question. A buffer longer than one sequence isn't a fair
/// comparison: `decode_code_point` only ever looks at the first
/// sequence and ignores any bytes after it, while
/// `validate_utf8_scalar` scans the *whole* buffer as a sequence of
/// characters, so extra trailing bytes it happens to reject (or a
/// short lead byte's true `sequence_length` not matching however long
/// the buffer was built to be) would make the two functions disagree
/// for reasons that have nothing to do with either one's own
/// correctness.
///
/// Covers, exhaustively: every one of the 6 invalid-lead-byte values
/// (0x80-0xBF continuation-as-lead, 0xF8-0xFF) as a lone byte; every
/// valid multi-byte lead byte (0xC0-0xDF/0xE0-0xEF/0xF0-0xF7) paired
/// with continuation bytes at their two boundary extremes (0x80/0xBF)
/// in every position -- the overlong/surrogate/out-of-range edge cases
/// this issue is about all live at these extremes, e.g. an overlong
/// 2-byte sequence is exactly `lead in 0xC0..=0xC1` with *any*
/// continuation byte. Plus a random-fuzzing pass with non-boundary
/// continuation bytes (including invalid ones) as a second,
/// independent check.
#[test]
fn decode_code_point_matches_scalar_for_single_sequences() {
    fn check(seq: &[u8]) {
        assert_eq!(
            decode_code_point(seq).is_some(),
            validate_utf8_scalar(seq).is_ok(),
            "decode_code_point/validate_utf8_scalar disagreed on {seq:02x?}"
        );
    }

    // Invalid lead bytes: sequence_length is 0, so a lone byte is
    // already "one full (non-)sequence" for both functions.
    for lead in (0x80u16..=0xBF).chain(0xF8..=0xFF) {
        check(&[lead as u8]);
    }

    let boundary_continuations = [0x80u8, 0xBF];
    for (lead_range, len) in [(0xC0u16..=0xDF, 2), (0xE0..=0xEF, 3), (0xF0..=0xF7, 4)] {
        for lead in lead_range {
            let lead = lead as u8;
            for c1 in boundary_continuations {
                let combos: &[&[u8]] = match len {
                    2 => &[&[lead, c1]],
                    3 => &[&[lead, c1, 0x80], &[lead, c1, 0xBF]],
                    4 => &[
                        &[lead, c1, 0x80, 0x80],
                        &[lead, c1, 0x80, 0xBF],
                        &[lead, c1, 0xBF, 0x80],
                        &[lead, c1, 0xBF, 0xBF],
                    ],
                    _ => unreachable!(),
                };
                for seq in combos {
                    check(seq);
                }
            }
        }
    }

    // Random-fuzzing pass: pick a random lead byte first, then fill
    // exactly its own natural sequence_length with random continuation
    // bytes (which may themselves be invalid) -- so every generated
    // buffer is still a fair one-sequence comparison.
    let mut rng = Rng(0xdec0_de5e_c0de_5eed);
    for _ in 0..20_000 {
        let lead = rng.below(256) as u8;
        let len = super::sequence_length(lead).max(1);
        let mut bytes = alloc::vec![lead];
        bytes.extend((1..len).map(|_| (rng.next_u32() & 0xFF) as u8));
        check(&bytes);
    }
}

/// The public dispatcher agrees with the scalar validator on validity AND
/// returns a byte-identical `Utf8Error` when both fail (the SIMD path falls
/// back to the scalar validator for diagnostics, so `Result`s must match).
#[test]
fn dispatch_matches_scalar_including_error() {
    let mut rng = Rng(0x0f0f_0f0f_dead_beef);
    for _ in 0..20_000 {
        let len = rng.below(96) as usize;
        let bytes = random_bytes(&mut rng, len);
        assert_eq!(validate_utf8(&bytes), validate_utf8_scalar(&bytes));
    }
}

/// The AVX2 kernel itself agrees with std over a large random corpus and the
/// targeted boundary fixtures — catching both false accepts and false
/// rejects. The whole test skips on the rare non-AVX2 x86 host (a single
/// guard, rather than a per-input check, keeps this coverage-clean).
#[cfg(target_arch = "x86_64")]
#[test]
fn avx2_kernel_matches_std() {
    if !is_x86_feature_detected!("avx2") {
        eprintln!("avx2_kernel_matches_std: AVX2 unavailable, skipping");
        return;
    }
    let check = |bytes: &[u8]| {
        // SAFETY: AVX2 availability was confirmed above.
        let valid = unsafe { super::simd_x86::validate_utf8_avx2_unchecked(bytes) };
        assert_eq!(
            valid,
            core::str::from_utf8(bytes).is_ok(),
            "AVX2 kernel disagreed with std on {bytes:02x?}"
        );
        // If these ever differ, the bug is in the intrinsics, not the logic.
        assert_eq!(
            valid,
            avx2_logic_reference(bytes),
            "AVX2 kernel disagreed with its portable twin on {bytes:02x?}"
        );
    };

    let mut rng = Rng(0xcafe_babe_1337_0042);
    for _ in 0..50_000 {
        let len = rng.below(140) as usize;
        check(&random_bytes(&mut rng, len));
    }
    for _ in 0..10_000 {
        let min_len = rng.below(300) as usize;
        let mut bytes = random_valid_utf8(&mut rng, min_len);
        if !bytes.is_empty() && rng.below(2) == 0 {
            let i = rng.below(bytes.len() as u32) as usize;
            bytes[i] = (rng.next_u32() & 0xFF) as u8;
        }
        check(&bytes);
    }
    for buf in invalid_boundary_fixtures() {
        check(&buf);
    }
    for buf in valid_boundary_fixtures() {
        check(&buf);
    }
}

/// Every error kind, injected at offsets straddling 32/64-byte block edges
/// and at end-of-input, must be rejected by std and the scalar validator.
/// (The AVX2 kernel runs the same fixtures in `avx2_kernel_matches_std`.)
#[test]
fn boundary_error_matrix() {
    for buf in invalid_boundary_fixtures() {
        assert!(
            core::str::from_utf8(&buf).is_err(),
            "fixture should be invalid: {buf:02x?}"
        );
        assert!(validate_utf8_scalar(&buf).is_err(), "scalar: {buf:02x?}");
    }
}

/// Valid multi-byte sequences straddling block edges must be accepted by std
/// and the scalar validator.
#[test]
fn boundary_valid_multibyte() {
    for buf in valid_boundary_fixtures() {
        assert!(core::str::from_utf8(&buf).is_ok());
        assert!(validate_utf8_scalar(&buf).is_ok(), "scalar: {buf:02x?}");
    }
}

/// Invalid fixtures carrying newlines, so the `line`/`column` fields of the
/// reported [`Utf8Error`] — not just its `offset` — are exercised.
///
/// Newlines are placed at strides that straddle the 8-byte word boundary the
/// broadword ASCII fast path steps over, and errors land on the first line,
/// immediately after a newline, and several lines in.
fn newline_error_fixtures() -> Vec<Vec<u8>> {
    let bad_seqs: &[&[u8]] = &[
        &[0x80],                   // stray continuation
        &[0xC0, 0x80],             // overlong 2-byte
        &[0xE0, 0x80, 0x80],       // overlong 3-byte
        &[0xED, 0xA0, 0x80],       // surrogate U+D800
        &[0xF0, 0x80, 0x80, 0x80], // overlong 4-byte
        &[0xF4, 0x90, 0x80, 0x80], // above U+10FFFF
        &[0xFF],                   // invalid lead
        &[0xC2],                   // truncated 2-byte at EOF
        &[0xE0, 0xA0],             // truncated 3-byte at EOF
        &[0xF0, 0x90, 0x80],       // truncated 4-byte at EOF
        &[0xC2, 0x41],             // bad continuation in 2-byte
        &[0xE0, 0xA0, 0x41],       // bad continuation in 3-byte
        &[0xF0, 0x90, 0x80, 0x41], // bad continuation in 4-byte
    ];

    // Prefix shapes, each `n` bytes long, covering: no newline at all; a
    // newline every k bytes (k straddling the 8-byte word); a single newline
    // at the very start; and one immediately before the error.
    let prefix = |n: usize, shape: u8| -> Vec<u8> {
        (0..n)
            .map(|i| match shape {
                0 => b'a',
                1 => {
                    if i % 3 == 2 {
                        b'\n'
                    } else {
                        b'a'
                    }
                }
                2 => {
                    if i % 8 == 7 {
                        b'\n'
                    } else {
                        b'a'
                    }
                }
                3 => {
                    if i == 0 {
                        b'\n'
                    } else {
                        b'a'
                    }
                }
                _ => {
                    if i + 1 == n {
                        b'\n'
                    } else {
                        b'a'
                    }
                }
            })
            .collect()
    };

    let mut out = Vec::new();
    for seq in bad_seqs {
        for n in 0..24usize {
            for shape in 0..5u8 {
                let mut buf = prefix(n, shape);
                buf.extend_from_slice(seq);
                out.push(buf);
            }
        }
        // Multi-byte characters before the error: the derived `line_start`
        // must not be confused by continuation bytes.
        for n in 0..6usize {
            let mut buf = Vec::new();
            for i in 0..n {
                buf.extend_from_slice(if i % 2 == 0 {
                    "日".as_bytes()
                } else {
                    "é\n".as_bytes()
                });
            }
            buf.extend_from_slice(seq);
            out.push(buf);
        }
        // CRLF line endings.
        for n in 0..4usize {
            let mut buf = Vec::new();
            for _ in 0..n {
                buf.extend_from_slice(b"line\r\n");
            }
            buf.extend_from_slice(seq);
            out.push(buf);
        }
    }
    out
}

/// The scalar validator agrees with the byte-by-byte reference on the *whole*
/// `Result` — `offset`, `line`, `column` and `kind`, not merely validity.
///
/// This is the safety net for deriving `line`/`column` from the error offset
/// instead of tracking them per byte: any drift in either field fails here.
#[test]
fn scalar_matches_reference_including_error() {
    // Widest `line` / `column` an errored fixture reported, asserted at the
    // end so this test can never pass vacuously on all-valid or all-line-1
    // inputs — the very cases that would hide a line-tracking regression.
    let mut max_line = 0usize;
    let mut max_column = 0usize;
    let mut check = |bytes: &[u8]| {
        let actual = validate_utf8_scalar(bytes);
        assert_eq!(
            actual,
            validate_utf8_scalar_reference(bytes),
            "scalar diverged from reference on {bytes:02x?}"
        );
        if let Err(e) = actual {
            max_line = max_line.max(e.line);
            max_column = max_column.max(e.column);
        }
    };

    for buf in newline_error_fixtures() {
        check(&buf);
    }
    for buf in invalid_boundary_fixtures() {
        check(&buf);
    }
    for buf in valid_boundary_fixtures() {
        check(&buf);
    }

    let mut rng = Rng(0xfeed_face_0133_0001);
    for _ in 0..20_000 {
        let len = rng.below(96) as usize;
        check(&random_bytes(&mut rng, len));
    }
    // Byte soup biased towards ASCII and newlines, so long ASCII runs (the
    // broadword fast path) precede the error rather than random high bytes.
    for _ in 0..20_000 {
        let len = rng.below(96) as usize;
        let mut bytes: Vec<u8> = (0..len)
            .map(|_| match rng.below(10) {
                0 => b'\n',
                1 => (rng.next_u32() & 0xFF) as u8,
                _ => b'a' + (rng.below(26) as u8),
            })
            .collect();
        if !bytes.is_empty() && rng.below(2) == 0 {
            let i = rng.below(bytes.len() as u32) as usize;
            bytes[i] = 0x80 | (rng.below(0x80) as u8);
        }
        check(&bytes);
    }
    for _ in 0..5_000 {
        let min_len = rng.below(200) as usize;
        let mut bytes = random_valid_utf8(&mut rng, min_len);
        if !bytes.is_empty() {
            let i = rng.below(bytes.len() as u32) as usize;
            bytes[i] = if rng.below(2) == 0 {
                b'\n'
            } else {
                (rng.next_u32() & 0xFF) as u8
            };
        }
        check(&bytes);
    }

    assert!(
        max_line > 5,
        "fixtures never produced an error past line 5 (max {max_line}); \
             line tracking is not actually being exercised"
    );
    assert!(
        max_column > 5,
        "fixtures never produced an error past column 5 (max {max_column}); \
             column derivation is not actually being exercised"
    );
}

/// The original byte-at-a-time scalar validator, kept verbatim as the oracle
/// for [`scalar_matches_reference_including_error`]. It tracks `line` and
/// `line_start` incrementally on the hot path; the shipping validator derives
/// them from the error offset instead, and this pins the two to agree.
// STYLE-0005: reference impl kept for correctness comparison
fn validate_utf8_scalar_reference(input: &[u8]) -> Result<(), Utf8Error> {
    let mut pos = 0;
    let mut line = 1;
    let mut line_start = 0;
    let len = input.len();

    while pos < len {
        let byte = input[pos];

        if pos > 0 && input[pos - 1] == b'\n' {
            line += 1;
            line_start = pos;
        }

        let seq_len = match byte {
            0x00..=0x7F => {
                pos += 1;
                continue;
            }
            0x80..=0xBF => {
                return Err(Utf8Error {
                    offset: pos,
                    line,
                    column: pos - line_start + 1,
                    kind: Utf8ErrorKind::InvalidLeadByte,
                });
            }
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            0xF8..=0xFF => {
                return Err(Utf8Error {
                    offset: pos,
                    line,
                    column: pos - line_start + 1,
                    kind: Utf8ErrorKind::InvalidLeadByte,
                });
            }
        };

        if pos + seq_len > len {
            return Err(Utf8Error {
                offset: pos,
                line,
                column: pos - line_start + 1,
                kind: Utf8ErrorKind::TruncatedSequence,
            });
        }

        match seq_len {
            2 => {
                let b1 = input[pos + 1];
                if (b1 & 0xC0) != 0x80 {
                    return Err(Utf8Error {
                        offset: pos + 1,
                        line,
                        column: pos + 1 - line_start + 1,
                        kind: Utf8ErrorKind::InvalidContinuationByte,
                    });
                }
                if byte <= 0xC1 {
                    return Err(Utf8Error {
                        offset: pos,
                        line,
                        column: pos - line_start + 1,
                        kind: Utf8ErrorKind::OverlongEncoding,
                    });
                }
            }
            3 => {
                let b1 = input[pos + 1];
                let b2 = input[pos + 2];
                if (b1 & 0xC0) != 0x80 {
                    return Err(Utf8Error {
                        offset: pos + 1,
                        line,
                        column: pos + 1 - line_start + 1,
                        kind: Utf8ErrorKind::InvalidContinuationByte,
                    });
                }
                if (b2 & 0xC0) != 0x80 {
                    return Err(Utf8Error {
                        offset: pos + 2,
                        line,
                        column: pos + 2 - line_start + 1,
                        kind: Utf8ErrorKind::InvalidContinuationByte,
                    });
                }
                let cp =
                    ((byte as u32 & 0x0F) << 12) | ((b1 as u32 & 0x3F) << 6) | (b2 as u32 & 0x3F);
                if cp < 0x800 {
                    return Err(Utf8Error {
                        offset: pos,
                        line,
                        column: pos - line_start + 1,
                        kind: Utf8ErrorKind::OverlongEncoding,
                    });
                }
                if (0xD800..=0xDFFF).contains(&cp) {
                    return Err(Utf8Error {
                        offset: pos,
                        line,
                        column: pos - line_start + 1,
                        kind: Utf8ErrorKind::SurrogateCodepoint,
                    });
                }
            }
            4 => {
                let b1 = input[pos + 1];
                let b2 = input[pos + 2];
                let b3 = input[pos + 3];
                if (b1 & 0xC0) != 0x80 {
                    return Err(Utf8Error {
                        offset: pos + 1,
                        line,
                        column: pos + 1 - line_start + 1,
                        kind: Utf8ErrorKind::InvalidContinuationByte,
                    });
                }
                if (b2 & 0xC0) != 0x80 {
                    return Err(Utf8Error {
                        offset: pos + 2,
                        line,
                        column: pos + 2 - line_start + 1,
                        kind: Utf8ErrorKind::InvalidContinuationByte,
                    });
                }
                if (b3 & 0xC0) != 0x80 {
                    return Err(Utf8Error {
                        offset: pos + 3,
                        line,
                        column: pos + 3 - line_start + 1,
                        kind: Utf8ErrorKind::InvalidContinuationByte,
                    });
                }
                let cp = ((byte as u32 & 0x07) << 18)
                    | ((b1 as u32 & 0x3F) << 12)
                    | ((b2 as u32 & 0x3F) << 6)
                    | (b3 as u32 & 0x3F);
                if cp < 0x10000 {
                    return Err(Utf8Error {
                        offset: pos,
                        line,
                        column: pos - line_start + 1,
                        kind: Utf8ErrorKind::OverlongEncoding,
                    });
                }
                if cp > 0x10FFFF {
                    return Err(Utf8Error {
                        offset: pos,
                        line,
                        column: pos - line_start + 1,
                        kind: Utf8ErrorKind::OutOfRangeCodepoint,
                    });
                }
            }
            _ => unreachable!(),
        }

        pos += seq_len;
    }

    Ok(())
}

/// The broadword kernel agrees with std over a large corpus.
///
/// The counterpart of [`avx2_kernel_matches_std`], but unguarded by any
/// `cfg` — the broadword scan is portable, so this gates it on every
/// architecture. It drives the raw `bool` kernels rather than the public
/// wrappers so that a false *reject* is caught too: the wrappers mask those
/// by falling back to the scalar validator, which would then return `Ok`
/// and hide the disagreement.
#[test]
fn broadword_kernel_matches_std() {
    let mut rng = Rng(0xb70a_d000_d1a5_0007);
    let check = |bytes: &[u8]| {
        let expected = core::str::from_utf8(bytes).is_ok();
        assert_eq!(
            super::broadword::accepts(bytes),
            expected,
            "broadword kernel disagreed with std on {bytes:02x?}"
        );
    };

    for _ in 0..50_000 {
        let len = rng.below(140) as usize;
        check(&random_bytes(&mut rng, len));
    }
    for _ in 0..10_000 {
        let min_len = rng.below(300) as usize;
        let mut bytes = random_valid_utf8(&mut rng, min_len);
        if !bytes.is_empty() && rng.below(2) == 0 {
            let i = rng.below(bytes.len() as u32) as usize;
            bytes[i] = (rng.next_u32() & 0xFF) as u8;
        }
        check(&bytes);
    }
    for buf in invalid_boundary_fixtures() {
        check(&buf);
    }
    for buf in valid_boundary_fixtures() {
        check(&buf);
    }
}

/// Every input of length 0, 1 or 2 — all 65,793 of them — validates the same
/// as std.
///
/// Exhaustive rather than random, and short enough that the main loop never
/// runs, so it pins the sub-word tail path on its own.
#[test]
fn broadword_exhaustive_short_inputs() {
    let check = |bytes: &[u8]| {
        let expected = core::str::from_utf8(bytes).is_ok();
        assert_eq!(super::broadword::accepts(bytes), expected, "{bytes:02x?}");
    };

    check(&[]);
    for a in 0..=255u8 {
        check(&[a]);
        for b in 0..=255u8 {
            check(&[a, b]);
        }
    }
}

/// Sequences cut off at end-of-input are rejected at every distance from a
/// word boundary.
///
/// Truncation is the one condition the main loop cannot see coming — it is
/// detected by running out of bytes mid-sequence, or by the tail loop ending
/// in a non-ground state — so it is checked at every `len % 8`.
#[test]
fn broadword_truncation_at_word_boundaries() {
    let truncated: &[&[u8]] = &[
        &[0xC2],             // 2-byte lead, no continuation
        &[0xE0, 0xA0],       // 3-byte, one continuation short
        &[0xF0, 0x90, 0x80], // 4-byte, one continuation short
        &[0xF1],             // 4-byte lead, three continuations short
    ];
    for seq in truncated {
        for pad in 0..=17usize {
            let mut buf: Vec<u8> = core::iter::repeat_n(b'a', pad).collect();
            buf.extend_from_slice(seq);
            assert!(
                core::str::from_utf8(&buf).is_err(),
                "fixture should be invalid: {buf:02x?}"
            );
            assert!(!super::broadword::accepts(&buf), "{buf:02x?}");
        }
    }
}

/// The broadword wrapper returns byte-identical `Utf8Error`s to the scalar
/// validator — offset, line, column and kind.
///
/// True by construction today, since it delegates to
/// [`validate_utf8_scalar`] on rejection. The test exists so that any later
/// attempt to build errors inside the kernel fails loudly rather than
/// silently shifting a reported line or column.
#[test]
fn broadword_matches_scalar_including_error() {
    let mut rng = Rng(0xb70a_d000_e770_0011);
    for _ in 0..20_000 {
        let len = rng.below(96) as usize;
        let bytes = random_bytes(&mut rng, len);
        let expected = validate_utf8_scalar(&bytes);
        assert_eq!(
            super::validate_utf8_broadword(&bytes),
            expected,
            "broadword differed from scalar on {bytes:02x?}"
        );
    }
}
