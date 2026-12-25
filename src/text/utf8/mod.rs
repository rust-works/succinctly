//! UTF-8 validation with detailed error reporting.
//!
//! This module provides UTF-8 validation that reports:
//! - The exact byte offset of the error
//! - The line number (1-indexed)
//! - The column number (1-indexed, in bytes)
//! - The specific type of UTF-8 violation
//!
//! ## UTF-8 Encoding Rules
//!
//! UTF-8 is a variable-width encoding that uses 1-4 bytes per character:
//!
//! | Bytes | First byte    | Continuation bytes | Code point range     |
//! |-------|---------------|-------------------|----------------------|
//! | 1     | `0xxxxxxx`    | -                 | U+0000 - U+007F      |
//! | 2     | `110xxxxx`    | `10xxxxxx`        | U+0080 - U+07FF      |
//! | 3     | `1110xxxx`    | `10xxxxxx` × 2    | U+0800 - U+FFFF      |
//! | 4     | `11110xxx`    | `10xxxxxx` × 3    | U+10000 - U+10FFFF   |
//!
//! ## Validation Checks
//!
//! The validator checks for:
//! 1. **Invalid lead bytes**: Bytes 0x80-0xBF appearing where a lead byte is expected
//! 2. **Invalid continuation bytes**: Non-continuation bytes where continuation expected
//! 3. **Overlong encodings**: Using more bytes than necessary (security vulnerability)
//! 4. **Surrogate code points**: U+D800-U+DFFF (reserved for UTF-16)
//! 5. **Out of range**: Code points above U+10FFFF
//! 6. **Truncated sequences**: Multi-byte sequence cut off at end of input

use alloc::string::String;

use crate::util::broadword::{H8, L8};

/// Error information for UTF-8 validation failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Utf8Error {
    /// The byte offset where the error occurred (0-indexed).
    pub offset: usize,
    /// The line number where the error occurred (1-indexed).
    pub line: usize,
    /// The column (byte position within the line, 1-indexed).
    pub column: usize,
    /// The kind of UTF-8 error.
    pub kind: Utf8ErrorKind,
}

impl core::fmt::Display for Utf8Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "{} at byte {}, line {}, column {}",
            self.kind, self.offset, self.line, self.column
        )
    }
}

/// The specific type of UTF-8 validation error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Utf8ErrorKind {
    /// A byte in the range 0x80-0xBF appeared where a lead byte was expected.
    /// These bytes are only valid as continuation bytes.
    InvalidLeadByte,

    /// A byte outside the range 0x80-0xBF appeared where a continuation byte was expected.
    InvalidContinuationByte,

    /// A character was encoded using more bytes than necessary.
    /// For example, encoding ASCII 'A' (U+0041) as `C0 81` instead of `41`.
    /// This is a security vulnerability as it can bypass validation filters.
    OverlongEncoding,

    /// A surrogate code point (U+D800-U+DFFF) was encoded.
    /// These are reserved for UTF-16 surrogate pairs and invalid in UTF-8.
    SurrogateCodepoint,

    /// A code point above U+10FFFF was encoded.
    /// Unicode only defines code points up to U+10FFFF.
    OutOfRangeCodepoint,

    /// A multi-byte sequence was truncated at the end of input.
    TruncatedSequence,
}

impl Utf8ErrorKind {
    /// The human-readable reason, as a `&'static str`.
    ///
    /// Split out of [`Display`](core::fmt::Display) (which now defers to it)
    /// so a caller needing the text without allocating shares one definition
    /// with the formatter -- same shape as `JsonError::message` and
    /// `YamlStringError::message`.
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidLeadByte => "invalid UTF-8 lead byte",
            Self::InvalidContinuationByte => "invalid UTF-8 continuation byte",
            Self::OverlongEncoding => "overlong UTF-8 encoding",
            Self::SurrogateCodepoint => "surrogate code point in UTF-8",
            Self::OutOfRangeCodepoint => "code point above U+10FFFF",
            Self::TruncatedSequence => "truncated UTF-8 sequence",
        }
    }
}

impl core::fmt::Display for Utf8ErrorKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message())
    }
}

/// Validate that the input is valid UTF-8.
///
/// Returns `Ok(())` if the input is valid UTF-8, or an `Err(Utf8Error)` with
/// detailed information about the first validation error.
///
/// # Examples
///
/// ```
/// use succinctly::text::utf8::validate_utf8;
///
/// // Valid ASCII
/// assert!(validate_utf8(b"Hello, world!").is_ok());
///
/// // Valid multi-byte UTF-8
/// assert!(validate_utf8("日本語".as_bytes()).is_ok());
/// assert!(validate_utf8("émoji: 🎉".as_bytes()).is_ok());
///
/// // Invalid: bare continuation byte
/// assert!(validate_utf8(&[0x80]).is_err());
///
/// // Invalid: truncated sequence
/// assert!(validate_utf8(&[0xC2]).is_err());
/// ```
#[inline]
pub fn validate_utf8(input: &[u8]) -> Result<(), Utf8Error> {
    // On x86_64 with runtime feature detection available (std or test), prefer
    // the AVX2 fast path. Everywhere else — aarch64, wasm, riscv, and any
    // `no_std` build — use the scalar validator, which already skips ASCII
    // runs eight bytes at a time (#133). `validate_utf8_broadword` is available
    // separately for callers who know their input is ASCII-dominant: measured
    // against the current scalar validator it wins clearly on long ASCII runs
    // but loses geometric mean across realistic mixed content, so it is not
    // the default — see docs/benchmarks/utf8-validate.md#engine-comparison-134.
    #[cfg(all(target_arch = "x86_64", any(test, feature = "std")))]
    {
        validate_utf8_simd(input)
    }
    #[cfg(not(all(target_arch = "x86_64", any(test, feature = "std"))))]
    {
        validate_utf8_scalar(input)
    }
}

/// The bytes [`is_utf8`] reads for one piece: a 128 KiB piece stays in L2 for its validation.
const UTF8_PIECE: usize = 128 * 1024;

/// Whether `text` is UTF-8, as [`validate_utf8`] answers, for the jq reading routes' whole-text
/// checks.
///
/// Each piece of the text is read once for its largest byte
/// (`util::simd::max_byte::max_byte`): under 0x80 is ASCII, which is UTF-8 with no further
/// check, and only a piece with a byte past 0x7F is validated, while it is still in the cache. On
/// ASCII text that costs less than [`validate_utf8`] itself. #7437 found it as a NUL scan's other
/// half (`scan_utf8_and_nul`): plain `validate_utf8` in its place read +1.7-2.9% wall clock on
/// whole-file `-c .` rows of 10 and 100 MB on a Ryzen 9 7950X (#7966, 25 interleaved reps).
///
/// The pieces are cut before a byte that is not a continuation byte, so no character is cut: a
/// UTF-8 text cut there is pieces that are each UTF-8, and a text that is not leaves a piece that is
/// not (a sequence cut short ends the piece before it, and a stray continuation byte stays in one).
#[must_use]
pub fn is_utf8(text: &[u8]) -> bool {
    is_utf8_in(text, UTF8_PIECE)
}

/// [`is_utf8`] with pieces of about `piece` bytes.
fn is_utf8_in(text: &[u8], piece: usize) -> bool {
    let mut at = 0;
    while at < text.len() {
        let mut end = (at + piece).min(text.len());
        // On to the end of the character `end` is inside of, three bytes at most: a fourth
        // continuation byte in a row is no character's, and the piece after it is not UTF-8.
        let ceiling = (end + 3).min(text.len());
        while end < ceiling && text[end] & 0xC0 == 0x80 {
            end += 1;
        }
        let bytes = &text[at..end];
        if crate::util::simd::max_byte::max_byte(bytes) >= 0x80 && validate_utf8(bytes).is_err() {
            return false;
        }
        at = end;
    }
    true
}

#[cfg(test)]
mod is_utf8_tests {
    use super::*;
    use alloc::vec::Vec;

    /// Every piece size answers as a validation of the whole text does, on texts of one- to
    /// four-byte characters (so pieces end inside each) and with a byte that breaks the UTF-8 at
    /// every offset (ported from #7437's scan test).
    #[test]
    fn is_utf8_answers_as_a_validation_of_the_whole_text_does_7966() {
        let chars: [&[u8]; 6] = [
            b"a",
            b"{\"k\":1}",
            "\u{e9}".as_bytes(),
            "\u{20ac}".as_bytes(),
            "\u{1f600}".as_bytes(),
            b" \n",
        ];
        let mut seed: u32 = 7966;
        let mut next = move |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 8) as usize % n
        };
        let whole = |text: &[u8]| core::str::from_utf8(text).is_ok();
        for round in 0..400 {
            let mut text = Vec::new();
            while text.len() < 40 + round % 60 {
                text.extend_from_slice(chars[next(chars.len())]);
            }
            for piece in [1, 2, 3, 4, 5, 7, 16, 32, 64] {
                assert_eq!(
                    is_utf8_in(&text, piece),
                    whole(&text),
                    "{text:?} piece {piece}"
                );
                for at in 0..text.len() {
                    for bad in [0x80, 0xC3, 0xF0, 0xFF] {
                        let mut one = text.clone();
                        one[at] = bad;
                        assert_eq!(
                            is_utf8_in(&one, piece),
                            whole(&one),
                            "{one:?} piece {piece}"
                        );
                    }
                }
            }
        }
        // The default piece size, with the bad byte at each piece edge.
        let len = 3 * UTF8_PIECE + 64;
        let ascii: Vec<u8> = (0..len).map(|i| b'a' + (i % 26) as u8).collect();
        assert!(is_utf8(&ascii));
        for edge in [UTF8_PIECE, 2 * UTF8_PIECE, 3 * UTF8_PIECE] {
            for at in [edge - 1, edge, edge + 1] {
                let mut one = ascii.clone();
                one[at] = 0xFF;
                assert!(!is_utf8(&one), "0xFF at {at}");
                let mut two = ascii.clone();
                two[at..at + 2].copy_from_slice("\u{e9}".as_bytes());
                assert!(is_utf8(&two), "é at {at}");
            }
        }
        assert!(is_utf8(b""));
    }
}

/// Which RFC 3629 / Unicode bound (if any) a decoded code point violates for
/// its sequence length -- shared by [`validate_utf8_scalar`] (whole-buffer
/// scan, needs to report *which* rule failed) and
/// [`decode_code_point`](crate::text::utf8::decode_code_point)
/// (single-sequence decode, only needs pass/fail), so the actual bounds
/// (0x80/0x800/0x10000/0x10FFFF/0xD800..=0xDFFF) live in exactly one place
/// rather than silently drifting between the two, as `decode_code_point`
/// once did (#1423, found and fixed after `decode_code_point` had already
/// drifted from this function once).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodePointBoundsViolation {
    Overlong,
    Surrogate,
    OutOfRange,
}

impl From<CodePointBoundsViolation> for Utf8ErrorKind {
    fn from(violation: CodePointBoundsViolation) -> Self {
        match violation {
            CodePointBoundsViolation::Overlong => Self::OverlongEncoding,
            CodePointBoundsViolation::Surrogate => Self::SurrogateCodepoint,
            CodePointBoundsViolation::OutOfRange => Self::OutOfRangeCodepoint,
        }
    }
}

/// Check a decoded code point (from a `len`-byte sequence, `len` in
/// `2..=4`; a 1-byte/ASCII sequence needs no check and isn't a valid input
/// here) against the bound(s) that apply at that length. `None` means the
/// code point is valid.
fn code_point_bounds_violation(cp: u32, len: usize) -> Option<CodePointBoundsViolation> {
    match len {
        2 if cp < 0x80 => Some(CodePointBoundsViolation::Overlong),
        3 if cp < 0x800 => Some(CodePointBoundsViolation::Overlong),
        3 if (0xD800..=0xDFFF).contains(&cp) => Some(CodePointBoundsViolation::Surrogate),
        4 if cp < 0x10000 => Some(CodePointBoundsViolation::Overlong),
        4 if cp > 0x10FFFF => Some(CodePointBoundsViolation::OutOfRange),
        _ => None,
    }
}

/// Whether `lead_byte` (a `2`/`3`/`4`-byte lead per [`sequence_length`]) can
/// *never* pass [`code_point_bounds_violation`], regardless of which
/// continuation bytes follow it -- i.e. RFC 3629 doesn't list it as a valid
/// lead byte at any length. `0xC0`/`0xC1` always decode to `cp < 0x80`
/// (their maximum, with continuation `0xBF`, is `0x7F`); `0xF5`-`0xF7`
/// always decode to `cp > 0x10FFFF` (their minimum, with continuation
/// `0x80`, is `0x140000`). Every other 2/3/4-byte lead (`0xC2`-`0xDF`,
/// `0xE0`-`0xEF`, `0xF0`-`0xF4`) has at least one continuation-byte choice
/// that decodes in range.
///
/// A genuine, standalone classification of `lead_byte` alone -- no
/// precondition on having already seen (or counted) any continuation
/// bytes. [`substitute_invalid_utf8_jq_style`] relies on that: jq treats
/// `0xC0`/`0xC1`/`0xF5`-`0xF7` as a one-byte error unconditionally, even
/// when there isn't enough remaining input to know what the continuation
/// bytes *would* have been (`\xf5\x80` at end-of-input is 2 separate
/// one-byte errors in jq, not one 2-of-4-bytes-present truncated
/// sequence) -- so this must be checked, and answer correctly, before any
/// continuation-byte counting or truncation check runs, not only after a
/// bounds violation is otherwise confirmed. Exists as one named function,
/// rather than an independent byte-range literal at each call site, so it
/// can't silently drift from `code_point_bounds_violation`'s own bounds
/// (see that function's doc comment and #1423 for a case where exactly
/// that happened between two different functions).
#[inline]
fn is_never_valid_lead_byte(lead_byte: u8, seq_len: usize) -> bool {
    match seq_len {
        2 => matches!(lead_byte, 0xC0 | 0xC1),
        4 => lead_byte >= 0xF5,
        _ => false, // seq_len == 3 (0xE0-0xEF): always a valid lead
    }
}

/// Validate UTF-8 using a portable scalar algorithm with a broadword (SWAR)
/// ASCII fast path.
///
/// This is the only validation path on non-x86_64 targets, in `no_std` builds,
/// on x86_64 CPUs without AVX2, and behind the CLI's `--no-simd`; on AVX2 hosts
/// it also backs [`validate_utf8`]'s error reporting.
///
/// Runs of ASCII are skipped eight bytes at a time via `skip_ascii`, while
/// multi-byte sequences are validated one character at a time. Errors carry the
/// exact byte offset, line number, and column position, derived from the offset
/// by `line_and_column` once an error is found — see its docs for why keeping
/// that state off the hot path is exact rather than approximate.
pub fn validate_utf8_scalar(input: &[u8]) -> Result<(), Utf8Error> {
    let mut pos = 0;
    let len = input.len();

    while pos < len {
        let byte = input[pos];

        // Determine sequence length from lead byte
        let seq_len = match byte {
            // ASCII: 0x00-0x7F (single byte). Skip the whole run at once.
            0x00..=0x7F => {
                pos = skip_ascii(input, pos + 1);
                continue;
            }
            // Continuation bytes appearing as lead: invalid
            0x80..=0xBF => {
                return Err(err_at(input, pos, Utf8ErrorKind::InvalidLeadByte));
            }
            // 2-byte sequence: 0xC0-0xDF
            0xC0..=0xDF => 2,
            // 3-byte sequence: 0xE0-0xEF
            0xE0..=0xEF => 3,
            // 4-byte sequence: 0xF0-0xF7
            0xF0..=0xF7 => 4,
            // Invalid lead bytes: 0xF8-0xFF
            0xF8..=0xFF => {
                return Err(err_at(input, pos, Utf8ErrorKind::InvalidLeadByte));
            }
        };

        // Check for truncation
        if pos + seq_len > len {
            return Err(err_at(input, pos, Utf8ErrorKind::TruncatedSequence));
        }

        // Validate continuation bytes and decode code point
        match seq_len {
            2 => {
                let b1 = input[pos + 1];
                if !is_continuation_byte(b1) {
                    return Err(err_at(
                        input,
                        pos + 1,
                        Utf8ErrorKind::InvalidContinuationByte,
                    ));
                }

                let cp = ((byte as u32 & 0x1F) << 6) | (b1 as u32 & 0x3F);
                if let Some(violation) = code_point_bounds_violation(cp, 2) {
                    return Err(err_at(input, pos, violation.into()));
                }
            }
            3 => {
                let b1 = input[pos + 1];
                let b2 = input[pos + 2];

                if !is_continuation_byte(b1) {
                    return Err(err_at(
                        input,
                        pos + 1,
                        Utf8ErrorKind::InvalidContinuationByte,
                    ));
                }
                if !is_continuation_byte(b2) {
                    return Err(err_at(
                        input,
                        pos + 2,
                        Utf8ErrorKind::InvalidContinuationByte,
                    ));
                }

                let cp =
                    ((byte as u32 & 0x0F) << 12) | ((b1 as u32 & 0x3F) << 6) | (b2 as u32 & 0x3F);
                if let Some(violation) = code_point_bounds_violation(cp, 3) {
                    return Err(err_at(input, pos, violation.into()));
                }
            }
            4 => {
                let b1 = input[pos + 1];
                let b2 = input[pos + 2];
                let b3 = input[pos + 3];

                if !is_continuation_byte(b1) {
                    return Err(err_at(
                        input,
                        pos + 1,
                        Utf8ErrorKind::InvalidContinuationByte,
                    ));
                }
                if !is_continuation_byte(b2) {
                    return Err(err_at(
                        input,
                        pos + 2,
                        Utf8ErrorKind::InvalidContinuationByte,
                    ));
                }
                if !is_continuation_byte(b3) {
                    return Err(err_at(
                        input,
                        pos + 3,
                        Utf8ErrorKind::InvalidContinuationByte,
                    ));
                }

                let cp = ((byte as u32 & 0x07) << 18)
                    | ((b1 as u32 & 0x3F) << 12)
                    | ((b2 as u32 & 0x3F) << 6)
                    | (b3 as u32 & 0x3F);
                if let Some(violation) = code_point_bounds_violation(cp, 4) {
                    return Err(err_at(input, pos, violation.into()));
                }
            }
            _ => unreachable!(),
        }

        pos += seq_len;
    }

    Ok(())
}

/// Advance past a run of ASCII bytes starting at `pos`, eight at a time.
///
/// Returns the index of the first non-ASCII byte at or after `pos`, or
/// `input.len()` if the rest of the input is ASCII.
///
/// A byte is ASCII exactly when its high bit is clear, so a whole 8-byte word is
/// ASCII iff `word & H8 == 0` — one load, one AND and one test per eight bytes
/// instead of per byte. When the word does contain a non-ASCII byte, its index
/// is `trailing_zeros() / 8`: `from_le_bytes` maps byte *k* to bits *8k..8k+7*
/// on every host, so this is endian-independent.
///
/// The caller only reaches this from the ASCII arm of the lead-byte dispatch, so
/// multi-byte-heavy input never executes the word loop at all.
///
/// `#[inline(never)]` is deliberate and measured. Inlining the word loop into the
/// dispatch bloats the enclosing loop body and costs multi-byte-heavy input
/// 5-12%: on an M4 Pro over three repetitions, the inlined form ranged from
/// -10.6% to +11.8% against the byte-at-a-time baseline (regressing pure emoji in
/// three of four runs), while keeping it out of line was faster on all twelve
/// (benchmark, repetition) pairs, median -13.0%. The call is amortised over a
/// whole ASCII run, so the ASCII path gives up under 1% for it.
#[inline(never)]
fn skip_ascii(input: &[u8], mut pos: usize) -> usize {
    let len = input.len();

    while pos + 8 <= len {
        let word = u64::from_le_bytes(input[pos..pos + 8].try_into().unwrap());
        let non_ascii = word & H8;
        if non_ascii != 0 {
            return pos + (non_ascii.trailing_zeros() as usize >> 3);
        }
        pos += 8;
    }

    // Fewer than 8 bytes left: finish byte-at-a-time.
    while pos < len && input[pos] < 0x80 {
        pos += 1;
    }
    pos
}

/// Build a [`Utf8Error`] for `offset`, resolving its line and column.
///
/// Marked `#[cold]` so the optimizer lays this out away from the validation loop
/// and keeps `line`/`column` bookkeeping out of the hot path entirely.
#[cold]
#[inline(never)]
fn err_at(input: &[u8], offset: usize, kind: Utf8ErrorKind) -> Utf8Error {
    let (line, column) = line_and_column(input, offset);
    Utf8Error {
        offset,
        line,
        column,
        kind,
    }
}

/// The 1-indexed line and column (in bytes) of `offset` within `input`.
///
/// Called only when validation has already failed, so this single backward-
/// looking scan replaces per-byte `line`/`line_start` bookkeeping in the hot
/// loop. That substitution is exact, not approximate:
///
/// - The line of `offset` is `1 + (newlines in input[..offset])`, because `\n` is
///   a one-byte character and so is always counted exactly once.
/// - Errors reported at `pos + k` inside a multi-byte sequence still resolve to
///   the same line as the sequence start `pos`: `input[pos]` is a lead byte
///   (`>= 0xC0`) and `input[pos + 1..pos + k]` have already been checked as
///   continuation bytes (`0x80..=0xBF`), so no `\n` can occur between them.
///
/// Newlines are located eight bytes at a time by XORing against a broadcast `\n`
/// — turning every match into a zero byte — and then applying an exact broadword
/// zero-byte test.
fn line_and_column(input: &[u8], offset: usize) -> (usize, usize) {
    /// `\n` broadcast to all eight byte lanes.
    const NEWLINES: u64 = L8.wrapping_mul(b'\n' as u64);
    /// The low seven bits of each byte lane (the complement of [`H8`]).
    const LOW7: u64 = !H8;

    let prefix = &input[..offset];
    let mut line = 1;
    let mut line_start = 0;
    let mut pos = 0;

    while pos + 8 <= prefix.len() {
        let word = u64::from_le_bytes(prefix[pos..pos + 8].try_into().unwrap());
        let zeros = word ^ NEWLINES;

        // Exact per-byte zero test: `(b & 0x7F) + 0x7F` sets a byte's high bit
        // iff its low seven bits are non-zero, and OR-ing `b` back in covers the
        // high bit, so the negation leaves a set high bit exactly where a byte
        // was zero. Because `(b & 0x7F) + 0x7F <= 0xFE`, no carry escapes a lane.
        //
        // The cheaper `(x - L8) & !x & H8` form is *not* usable here: it answers
        // "does this word contain a zero byte?" correctly, but borrow
        // propagation also flags the byte following a zero byte when that byte
        // is 0x01 — i.e. a `\n` followed by `\v` — which would over-count lines.
        let mask = !((zeros & LOW7).wrapping_add(LOW7) | zeros) & H8;

        if mask != 0 {
            // Exactly one bit is set per newline byte, so popcount is the count;
            // the highest set bit locates the last newline in the word.
            line += mask.count_ones() as usize;
            line_start = pos + (63 - mask.leading_zeros() as usize) / 8 + 1;
        }
        pos += 8;
    }

    for (i, &byte) in prefix[pos..].iter().enumerate() {
        if byte == b'\n' {
            line += 1;
            line_start = pos + i + 1;
        }
    }

    (line, offset - line_start + 1)
}

/// Check if a byte is a valid UTF-8 continuation byte (0x80-0xBF).
#[inline(always)]
fn is_continuation_byte(byte: u8) -> bool {
    (byte & 0xC0) == 0x80
}

/// Validate UTF-8 using AVX2 SIMD, falling back to the scalar validator for the
/// precise [`Utf8Error`] (and on CPUs without AVX2).
///
/// The AVX2 kernel only decides *validity* (a fast accept scan); it never
/// pinpoints errors. On any detected error — or when AVX2 is unavailable — this
/// re-runs [`validate_utf8_scalar`], so callers get byte-identical diagnostics
/// regardless of which path ran. Available on `x86_64` when runtime feature
/// detection is usable (the `std` feature, or under test).
#[cfg(all(target_arch = "x86_64", any(test, feature = "std")))]
pub use self::simd_x86::validate_utf8_simd;

#[cfg(all(target_arch = "x86_64", any(test, feature = "std")))]
mod simd_x86;

mod broadword;

pub use self::broadword::validate_utf8_broadword;

/// Get the expected sequence length from a lead byte.
/// Returns 0 for invalid lead bytes (continuation bytes or 0xF8+).
#[inline]
pub fn sequence_length(lead_byte: u8) -> usize {
    match lead_byte {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 0, // Invalid lead byte
    }
}

/// Decode a UTF-8 code point from a byte slice.
///
/// Returns `None` if the input is empty or contains an invalid sequence --
/// including an overlong encoding (a code point spelled with more bytes
/// than RFC 3629 requires), a surrogate-range code point (U+D800-U+DFFF,
/// reserved for UTF-16 and never valid in UTF-8), or a 4-byte sequence
/// decoding past Unicode's own maximum (U+10FFFF). Shares
/// `code_point_bounds_violation` with [`validate_utf8_scalar`]'s own
/// byte-scan path, so these bounds live in exactly one place rather than
/// silently drifting between the two, which is how this function ended up
/// missing them in the first place (#1423).
///
/// On success, returns the decoded code point and the number of bytes consumed.
///
/// # Examples
///
/// ```
/// use succinctly::text::utf8::decode_code_point;
///
/// // ASCII
/// assert_eq!(decode_code_point(b"A"), Some(('A' as u32, 1)));
///
/// // Multi-byte
/// assert_eq!(decode_code_point("日".as_bytes()), Some((0x65E5, 3)));
///
/// // Empty input
/// assert_eq!(decode_code_point(b""), None);
///
/// // Overlong 2-byte encoding of U+0000 -- rejected, not decoded as NUL
/// assert_eq!(decode_code_point(&[0xC0, 0x80]), None);
///
/// // Surrogate code point (U+D800) -- rejected
/// assert_eq!(decode_code_point(&[0xED, 0xA0, 0x80]), None);
/// ```
pub fn decode_code_point(input: &[u8]) -> Option<(u32, usize)> {
    if input.is_empty() {
        return None;
    }

    let lead = input[0];
    let len = sequence_length(lead);

    if len == 0 || input.len() < len {
        return None;
    }

    let cp = match len {
        1 => lead as u32,
        2 => {
            let b1 = input[1];
            if !is_continuation_byte(b1) {
                return None;
            }
            ((lead as u32 & 0x1F) << 6) | (b1 as u32 & 0x3F)
        }
        3 => {
            let b1 = input[1];
            let b2 = input[2];
            if !is_continuation_byte(b1) || !is_continuation_byte(b2) {
                return None;
            }
            ((lead as u32 & 0x0F) << 12) | ((b1 as u32 & 0x3F) << 6) | (b2 as u32 & 0x3F)
        }
        4 => {
            let b1 = input[1];
            let b2 = input[2];
            let b3 = input[3];
            if !is_continuation_byte(b1) || !is_continuation_byte(b2) || !is_continuation_byte(b3) {
                return None;
            }
            ((lead as u32 & 0x07) << 18)
                | ((b1 as u32 & 0x3F) << 12)
                | ((b2 as u32 & 0x3F) << 6)
                | (b3 as u32 & 0x3F)
        }
        _ => return None,
    };

    if code_point_bounds_violation(cp, len).is_some() {
        return None;
    }

    Some((cp, len))
}

/// Decode the character at `offset` in `bytes` for embedding in an error message.
///
/// Three-way fallback (settled by #1187 for `yaml/parser.rs`'s
/// `err_unexpected_char`, generalized here so `yaml/validate.rs` and
/// `json/validate.rs` can share it instead of each re-deriving their own):
/// a byte that starts a valid, complete UTF-8 sequence decodes to its real
/// character; a byte that's present but doesn't decode (a bare continuation
/// byte, an invalid lead byte, or a sequence truncated before `bytes` ends)
/// falls back to a Latin-1 cast of that one byte, not `'\0'` -- a NUL would
/// silently misrepresent a present-but-malformed byte as absent; only a
/// fully out-of-bounds `offset` (true EOF) is `'\0'`.
///
/// # Examples
///
/// ```
/// use succinctly::text::utf8::decode_char_at;
///
/// // ASCII
/// assert_eq!(decode_char_at(b"abc", 1), 'b');
///
/// // Multi-byte
/// assert_eq!(decode_char_at("a日b".as_bytes(), 1), '日');
///
/// // Truncated/invalid sequence -- Latin-1 fallback on the lead byte
/// assert_eq!(decode_char_at(&[0x41, 0xE6], 1), 0xE6 as char);
///
/// // Past the end of input -- true EOF
/// assert_eq!(decode_char_at(b"abc", 3), '\0');
/// ```
pub fn decode_char_at(bytes: &[u8], offset: usize) -> char {
    match bytes.get(offset) {
        None => '\0',
        Some(&byte) => bytes
            .get(offset..)
            .and_then(decode_code_point)
            .and_then(|(cp, _len)| char::from_u32(cp))
            .unwrap_or(byte as char),
    }
}

/// Encode a Unicode code point as UTF-8.
///
/// Returns `None` if the code point is invalid (surrogate or > U+10FFFF).
/// On success, returns the UTF-8 bytes and the number of bytes used.
///
/// # Examples
///
/// ```
/// use succinctly::text::utf8::encode_code_point;
///
/// // ASCII
/// let (bytes, len) = encode_code_point(0x41).unwrap();
/// assert_eq!(&bytes[..len], b"A");
///
/// // 2-byte character (é)
/// let (bytes, len) = encode_code_point(0xE9).unwrap();
/// assert_eq!(&bytes[..len], "é".as_bytes());
///
/// // 4-byte character (🎉)
/// let (bytes, len) = encode_code_point(0x1F389).unwrap();
/// assert_eq!(&bytes[..len], "🎉".as_bytes());
///
/// // Invalid: surrogate
/// assert!(encode_code_point(0xD800).is_none());
///
/// // Invalid: out of range
/// assert!(encode_code_point(0x110000).is_none());
/// ```
pub fn encode_code_point(cp: u32) -> Option<([u8; 4], usize)> {
    // Reject surrogates and out-of-range
    if (0xD800..=0xDFFF).contains(&cp) || cp > 0x10FFFF {
        return None;
    }

    let mut buf = [0u8; 4];

    let len = if cp < 0x80 {
        buf[0] = cp as u8;
        1
    } else if cp < 0x800 {
        buf[0] = 0xC0 | ((cp >> 6) as u8);
        buf[1] = 0x80 | ((cp & 0x3F) as u8);
        2
    } else if cp < 0x10000 {
        buf[0] = 0xE0 | ((cp >> 12) as u8);
        buf[1] = 0x80 | (((cp >> 6) & 0x3F) as u8);
        buf[2] = 0x80 | ((cp & 0x3F) as u8);
        3
    } else {
        buf[0] = 0xF0 | ((cp >> 18) as u8);
        buf[1] = 0x80 | (((cp >> 12) & 0x3F) as u8);
        buf[2] = 0x80 | (((cp >> 6) & 0x3F) as u8);
        buf[3] = 0x80 | ((cp & 0x3F) as u8);
        4
    };

    Some((buf, len))
}

/// Format a byte as a human-readable string for error messages.
pub fn format_byte(byte: u8) -> String {
    if byte.is_ascii_graphic() || byte == b' ' {
        alloc::format!("0x{:02X} ({:?})", byte, byte as char)
    } else {
        alloc::format!("0x{byte:02X}")
    }
}

/// Lossily decode `input` as UTF-8, substituting invalid sequences with
/// U+FFFD using jq 1.7.1's own maximal-subpart rule rather than
/// `String::from_utf8_lossy`'s WHATWG rule (#1617).
///
/// The two rules agree on every `Utf8ErrorKind` except a bounds violation
/// (overlong/surrogate/out-of-range) on a *structurally valid* 3- or
/// 4-byte lead byte -- one that RFC 3629 lists as legitimate (`0xE0`-`0xEF`,
/// `0xF0`-`0xF4`), just with a narrowed continuation-byte range. There, jq
/// consumes the whole sequence as one unit (one U+FFFD); WHATWG's maximal
/// subpart restarts after just the lead byte (one U+FFFD per byte), since
/// the sequence's *decoded value*, not its shape, is what's wrong. A bounds
/// violation on a lead RFC 3629 never lists as valid at any length
/// (`0xC0`/`0xC1`, `0xF5`-`0xF7`) is not included in that collapse -- those
/// can never decode in range regardless of continuation bytes, so jq (like
/// WHATWG) treats the lead byte alone as immediately invalid, same as any
/// other bad lead. Live-verified against the pinned jq 1.7.1 binary for
/// every kind, including the case #1617's own issue didn't test
/// (`0xF5`-`0xF7`, which reports the identical `Utf8ErrorKind` as the
/// collapsing `0xF0`-`0xF4` case and would be wrongly collapsed by a rule
/// keyed on the error kind alone).
///
/// The "agree on every other kind" claim above has one more exception,
/// fixed by #1717: for `InvalidContinuationByte`, when `seq_len` bytes
/// are not all physically present from the lead's own position onward
/// (`len - pos < seq_len`) -- whether because `input` genuinely ends
/// early, or because one of the bytes that *is* present fails the
/// continuation check -- real jq collapses the *entire* remaining tail
/// into one U+FFFD, dropping every byte in it, rather than keeping and
/// rescanning whatever came after the invalid one. This function now
/// replicates that (see `invalid_subpart_end`'s own doc comment for the
/// exact condition and a live-verified byte-shape matrix). Likely an
/// off-by-one in jq's own end-of-buffer lookahead rather than a designed
/// rule -- reproduced bug-for-bug per ADR-0018 rule 4, not "fixed" into
/// the more sensible WHATWG-consistent shape.
///
/// This function's own fix is granularity-independent -- it only cares
/// about how many bytes remain in `input` from the lead's own position --
/// so *what a caller passes as `input` is what decides where the quirk
/// fires*. Real jq's own condition is scoped to each JSON string's own
/// decoded bytes (document mode, inside `jv_string_sized`) or to each line
/// (raw-input mode, confirmed live: `printf 'a\xe1\x41\n' | jq -R '.'`
/// drops the byte even though it's followed by the file's own trailing
/// newline). Neither is "the whole buffer's own end" in a realistic
/// multi-field document or multi-line file, and jq's trigger is not rare
/// at all -- it fires on *any* string/line ending in the right byte shape,
/// however much more content follows in the rest of the file -- so a
/// whole-file caller would essentially never reproduce it.
///
/// Every caller is therefore scoped the way jq scopes it:
/// `@base64d`/`@urid` are already handed one decoded string (#1719),
/// `jq_runner/input_reader.rs`'s `--raw-input` decode splits on `\n` first (#1742),
/// and JSON document input goes through
/// [`substitute_invalid_utf8_jq_document`](crate::jq::utf8_document::substitute_invalid_utf8_jq_document),
/// which segments the document and calls this function once per JSON
/// string (#1743). `--raw-input --slurp` is the one caller that stays
/// whole-buffer, because real jq is whole-buffer there too: the entire
/// input is a single string, so the buffer's own end genuinely *is* that
/// string's end. See `docs/compliance/jq/limitations.md` for the
/// live-verified detail.
///
/// A single left-to-right scan, not a loop over [`validate_utf8`]: that
/// function's AVX2 path has no early exit (it scans every 32-byte block of
/// its input before checking for an error at all, since its job is a
/// whole-buffer accept/reject decision, not locating the first error
/// cheaply), so calling it repeatedly on a shrinking suffix to find one
/// error at a time is O(n) *per call*, and a dense run of single-byte
/// errors (e.g. a binary file with no real UTF-8 in it) drove that into
/// O(n^2) overall in an earlier version of this function -- found by
/// review before it shipped. This mirrors [`validate_utf8_scalar`]'s own
/// dispatch instead (lead-byte-driven, ASCII-skipped via the same
/// broadword `skip_ascii` helper), continuing past an error rather than
/// returning on the first one.
///
/// # Examples
///
/// ```
/// use succinctly::text::utf8::substitute_invalid_utf8_jq_style;
///
/// // Overlong 3-byte sequence: one U+FFFD for the whole sequence, not one per byte.
/// assert_eq!(substitute_invalid_utf8_jq_style(&[0xE0, 0x80, 0x80]), "\u{FFFD}");
///
/// // Already-agreeing case (invalid lead byte): unchanged from WHATWG's rule.
/// assert_eq!(substitute_invalid_utf8_jq_style(&[0xFF, 0xFE]), "\u{FFFD}\u{FFFD}");
/// ```
pub fn substitute_invalid_utf8_jq_style(input: &[u8]) -> String {
    substitute_invalid_utf8_jq_style_observed(input, |_, _, _| {})
}

/// [`substitute_invalid_utf8_jq_style`], telling `on_run` where each replacement came from
/// (#5975): `on_run(start, end, at)` means `input[start..end]` became one U+FFFD that starts at
/// byte `at` of the result.
///
/// The runs arrive in order, and `end - start` is not always the three bytes of the U+FFFD: a
/// lone invalid byte is one, and the drop quirk above makes a run of the whole tail.
///
/// # Examples
///
/// ```
/// use succinctly::text::utf8::substitute_invalid_utf8_jq_style_observed;
///
/// let mut runs = Vec::new();
/// let text = substitute_invalid_utf8_jq_style_observed(b"a\xffb", |start, end, at| {
///     runs.push((start, end, at));
/// });
/// assert_eq!(text, "a\u{FFFD}b");
/// assert_eq!(runs, [(1, 2, 1)]);
/// ```
pub fn substitute_invalid_utf8_jq_style_observed(
    input: &[u8],
    mut on_run: impl FnMut(usize, usize, usize),
) -> String {
    let len = input.len();
    let mut out = String::with_capacity(len);
    let mut pos = 0;
    // `input[run_start..pos]` is confirmed valid UTF-8 not yet flushed to
    // `out`.
    let mut run_start = 0;

    while pos < len {
        let byte = input[pos];

        if byte < 0x80 {
            pos = skip_ascii(input, pos + 1);
            continue;
        }

        match invalid_subpart_end(input, pos, len) {
            Some(resume_at) => {
                out.push_str(
                    core::str::from_utf8(&input[run_start..pos]).expect("already validated"),
                );
                on_run(pos, resume_at, out.len());
                out.push('\u{FFFD}');
                pos = resume_at;
                run_start = pos;
            }
            // A fully valid `sequence_length(byte)`-byte sequence,
            // confirmed by `invalid_subpart_end` -- stays part of the
            // current run.
            None => pos += sequence_length(byte),
        }
    }

    out.push_str(core::str::from_utf8(&input[run_start..pos]).expect("already validated"));
    out
}

/// Replace every invalid byte of `input` with one U+FFFD (#1616).
///
/// That is Go's count -- a `utf8.DecodeRune` loop consumes one byte per
/// `RuneError` -- which is what real yq's JSON reader applies to a string
/// holding a stray byte.
///
/// Neither [`substitute_invalid_utf8_jq_style`] nor
/// `String::from_utf8_lossy` gives this count: both collapse a truncated
/// multi-byte sequence into one replacement (the WHATWG maximal-subpart
/// rule), where Go emits one per byte. `\xE4\xBD` followed by `y` is one
/// U+FFFD there and two here; `\xF0\x9F\x98` is one there and three here.
///
/// Returns raw bytes rather than a `String`: the caller is a byte stream
/// that has not been decoded yet, and valid input comes back unchanged.
///
/// # Examples
///
/// ```
/// use succinctly::text::utf8::substitute_invalid_utf8_per_byte;
///
/// assert_eq!(substitute_invalid_utf8_per_byte(b"x\xE4y"), "x\u{FFFD}y".as_bytes());
/// // A truncated 3-byte sequence is two bad bytes, so two replacements.
/// assert_eq!(
///     substitute_invalid_utf8_per_byte(b"\xE4\xBDy"),
///     "\u{FFFD}\u{FFFD}y".as_bytes()
/// );
/// // So is a sequence cut off by the end of the input: each remaining byte is bad.
/// assert_eq!(
///     substitute_invalid_utf8_per_byte(b"ab\xF0\x9F\x98"),
///     "ab\u{FFFD}\u{FFFD}\u{FFFD}".as_bytes()
/// );
/// // A surrogate's three bytes are three bad bytes (`ED` rejects `A0`).
/// assert_eq!(
///     substitute_invalid_utf8_per_byte(b"\xED\xA0\x80"),
///     "\u{FFFD}\u{FFFD}\u{FFFD}".as_bytes()
/// );
/// // Valid input, multi-byte included, is untouched.
/// assert_eq!(substitute_invalid_utf8_per_byte("h\u{e9}llo".as_bytes()), "h\u{e9}llo".as_bytes());
/// ```
pub fn substitute_invalid_utf8_per_byte(input: &[u8]) -> alloc::vec::Vec<u8> {
    // `Utf8Error` carries the two facts a byte-wise scan needs.
    const REPLACEMENT: &[u8] = "\u{FFFD}".as_bytes();
    let mut out = alloc::vec::Vec::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        match core::str::from_utf8(rest) {
            Ok(_) => {
                out.extend_from_slice(rest);
                break;
            }
            Err(err) => {
                let (valid, after) = rest.split_at(err.valid_up_to());
                out.extend_from_slice(valid);
                // `None` means the input ends inside a multi-byte sequence:
                // every remaining byte is part of it, so each is replaced.
                let bad = err.error_len().unwrap_or(after.len());
                for _ in 0..bad {
                    out.extend_from_slice(REPLACEMENT);
                }
                rest = &after[bad..];
            }
        }
    }
    out
}

/// The end of the invalid maximal subpart starting at `input[pos]` (which
/// is not ASCII -- callers skip that case via [`skip_ascii`] before
/// reaching here), or `None` if `input[pos]` instead leads a fully valid
/// [`sequence_length`]-byte sequence. Each of the four `Some` cases below
/// is a distinct, mutually exclusive reason a byte can't be part of one --
/// see [`substitute_invalid_utf8_jq_style`]'s own doc comment for which
/// jq/WHATWG rule each one implements.
#[inline]
fn invalid_subpart_end(input: &[u8], pos: usize, len: usize) -> Option<usize> {
    let byte = input[pos];
    let seq_len = sequence_length(byte);

    if seq_len == 0 {
        // A stray continuation byte (0x80-0xBF) or a lead RFC 3629 never
        // lists as valid at any length (0xF8-0xFF): one byte, no sequence
        // in progress.
        return Some(pos + 1);
    }

    if is_never_valid_lead_byte(byte, seq_len) {
        // 0xC0/0xC1 or 0xF5-0xF7: can never decode in range regardless of
        // what follows, so -- like any other bad lead -- this is a single
        // byte, checked before even counting continuation bytes or
        // comparing against remaining length. Must run before the
        // truncation check below: review found live against jq that
        // `\xf5\x80` at end-of-input is 2 one-byte errors, not one
        // "2-of-4-bytes-present" truncated subpart -- jq never tries to
        // accumulate continuations for a lead that could never succeed.
        return Some(pos + 1);
    }

    // #1617/#1717, unified: real jq's rule is not "was every available byte
    // a valid continuation" -- it's simpler than that. jq first checks
    // whether `seq_len` bytes are even physically present from `pos`
    // onward at all. If not, it can never complete this sequence no matter
    // what those bytes contain, so it collapses the *entire* remaining
    // tail into one U+FFFD unconditionally -- even when one of the
    // available bytes would, on its own, have been a perfectly good ASCII
    // character to keep and rescan. Only once `seq_len` bytes are actually
    // present does jq bother validating each continuation byte
    // individually and doing WHATWG-style rescan-at-the-bad-byte.
    //
    // This one condition subsumes what used to be two separate branches
    // here (a "ran out of bytes, every byte present was a good
    // continuation" case, and a narrower "shortfall >= 2 AND at the
    // absolute last byte" special case for #1717): both turned out to be
    // instances of the same simpler rule. The previous, narrower #1717
    // condition undercounted -- live-verified against jq 1.7.1, which
    // also collapses `[0xF0, b'A', b'B']` (a 4-byte lead, one invalid
    // continuation, *one* byte of headroom before end-of-input) to a
    // single U+FFFD, which `rescan_pos == len - 1` alone does not catch
    // (`rescan_pos` there is `len - 2`, not `len - 1`).
    if len - pos < seq_len {
        return Some(len);
    }

    // `seq_len` bytes are confirmed present; find the first one (if any)
    // that isn't a valid continuation byte. Safe to index unconditionally
    // for `i` in `1..seq_len`: the check above guarantees `pos + seq_len
    // - 1 <= len - 1`.
    for i in 1..seq_len {
        if !is_continuation_byte(input[pos + i]) {
            // WHATWG-style: the subpart is the lead plus whatever
            // continuations came before this one; the offending byte
            // itself is rescanned next iteration, not skipped.
            return Some(pos + i);
        }
    }

    // Every continuation byte already confirmed present and well-formed
    // above -- the only way `decode_code_point` can still return `None`
    // here is a bounds violation on a structurally valid lead
    // (`0xE0`-`0xEF`/`0xF0`-`0xF4`; a never-valid lead already returned
    // above), which collapses the whole sequence into one U+FFFD.
    // Sharing the decode (rather than re-deriving the same per-length
    // bit-packing arithmetic inline) keeps it in exactly two places in
    // the file (`validate_utf8_scalar`'s own unrolled arms, which need
    // their per-byte error offsets and so can't easily call out to
    // this), not three -- see `code_point_bounds_violation`'s own doc
    // comment and #1423 for a case where a third independent copy of
    // this exact arithmetic drifted silently.
    if decode_code_point(&input[pos..]).is_some() {
        None
    } else {
        Some(pos + seq_len)
    }
}

#[cfg(test)]
mod tests;

/// Differential tests: every validation path must agree with the standard
/// library (`core::str::from_utf8`) on validity. The AVX2 kernel was written
/// from first principles, so this is its correctness gate — a false accept (the
/// only unsafe failure mode) surfaces here as a disagreement with std.
#[cfg(test)]
#[path = "validate_utf8_differential_tests/tests.rs"]
mod validate_utf8_differential_tests;

/// Regression tests for #1617: `substitute_invalid_utf8_jq_style` must match
/// jq 1.7.1's own maximal-subpart rule, not `String::from_utf8_lossy`'s
/// WHATWG rule. Every expected value below was live-verified against the
/// pinned `/usr/bin/jq` 1.7.1 binary (see the issue for the full table).
#[cfg(test)]
mod substitute_invalid_utf8_jq_style_tests {
    use super::*;

    /// Regression test for a critical bug review found: the truncation
    /// check (`pos + seq_len > len`) fired on remaining *byte count*
    /// alone, before ever checking whether the bytes that *are* present
    /// validate as continuation bytes. When a genuinely-invalid
    /// continuation byte happened to fall near the end of `input` --
    /// short of `seq_len` total remaining bytes, but not because input
    /// ran out -- the old code misclassified it as truncation and
    /// swallowed the *whole* remaining tail into one U+FFFD by the wrong
    /// mechanism (a truncation collapse, not a rescanned-byte decision).
    ///
    /// The four assertions below all happen to land in #1717's own
    /// drop-the-whole-tail territory (`len - pos < seq_len`) -- confirmed
    /// live against jq 1.7.1 -- so their *answer* now agrees with a
    /// one-U+FFFD collapse too. That is not a coincidence this test stops
    /// distinguishing: it still exercises the original bug's actual
    /// failure mode, because the old truncation-misclassification bug did
    /// not require end-of-input at all, and would have collapsed these
    /// same vectors even with trailing content following (see
    /// `keeps_and_rescans_once_seq_len_bytes_are_present`, which pins
    /// exactly that: trailing content is kept, not swallowed, once enough
    /// bytes are present for the full sequence).
    #[test]
    fn invalid_continuation_boundary_detection_matches_jq_near_eof() {
        // #1717: whenever fewer than `seq_len` bytes remain from the lead
        // onward, jq (and now this function) collapses the whole tail
        // rather than keeping and rescanning whatever's left -- see the
        // dedicated `drops_the_whole_tail_when_fewer_than_seq_len_bytes_remain_from_the_lead`
        // test below for the isolated case-by-case breakdown.
        assert_eq!(substitute_invalid_utf8_jq_style(&[0xE1, b'A']), "\u{FFFD}");
        assert_eq!(substitute_invalid_utf8_jq_style(&[0xF0, b'A']), "\u{FFFD}");
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF0, 0x90, b'A']),
            "\u{FFFD}"
        );
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[b'X', 0xE1, b'A']),
            "X\u{FFFD}"
        );
        // Genuine truncation (every available byte IS a valid
        // continuation, there just aren't enough of them) must still
        // collapse to one U+FFFD, not regress to per-byte. Same
        // `len - pos < seq_len` condition #1717 fixed above -- there's no
        // separate "ran out of bytes" branch left to distinguish it from,
        // just a different reason the condition happens to hold.
        assert_eq!(substitute_invalid_utf8_jq_style(&[0xE1, 0x80]), "\u{FFFD}");
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF0, 0x90, 0x80]),
            "\u{FFFD}"
        );
    }

    /// Regression test for a second bug review found on top of the first:
    /// a never-valid lead byte (`0xC0`/`0xC1`/`0xF5`-`0xF7`) with fewer
    /// than `seq_len` bytes remaining was *also* misrouted into the
    /// truncation branch, collapsing the whole tail into one U+FFFD --
    /// but jq treats these leads as a one-byte error unconditionally, per
    /// byte, regardless of how much input remains (it never attempts to
    /// accumulate continuations for a lead that could never succeed).
    /// Live-verified against the pinned jq 1.7.1 binary: `\xf5\x80` at
    /// end-of-input is 2 separate U+FFFD, not 1.
    #[test]
    fn never_valid_lead_stays_per_byte_even_when_truncated() {
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF5, 0x80]),
            "\u{FFFD}\u{FFFD}"
        );
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF5, 0x80, 0x80]),
            "\u{FFFD}\u{FFFD}\u{FFFD}"
        );
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF6, 0x80, 0x80]),
            "\u{FFFD}\u{FFFD}\u{FFFD}"
        );
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF5, 0xF6, 0xF7]),
            "\u{FFFD}\u{FFFD}\u{FFFD}"
        );
        assert_eq!(substitute_invalid_utf8_jq_style(&[0xC0]), "\u{FFFD}");
    }

    #[test]
    fn valid_input_is_unchanged() {
        assert_eq!(substitute_invalid_utf8_jq_style(b"hello"), "hello");
        assert_eq!(
            substitute_invalid_utf8_jq_style("日本語".as_bytes()),
            "日本語"
        );
        assert_eq!(substitute_invalid_utf8_jq_style(b""), "");
    }

    #[test]
    fn invalid_lead_byte_is_one_fffd_per_byte() {
        // Already agreed with jq before #1617; must stay unchanged.
        assert_eq!(substitute_invalid_utf8_jq_style(&[0xFF]), "\u{FFFD}");
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xFF, 0xFE]),
            "\u{FFFD}\u{FFFD}"
        );
        assert_eq!(substitute_invalid_utf8_jq_style(&[0x80]), "\u{FFFD}");
    }

    #[test]
    fn truncated_sequences_collapse_to_one_fffd() {
        // Already agreed with jq before #1617; must stay unchanged.
        assert_eq!(substitute_invalid_utf8_jq_style(&[0xC2]), "\u{FFFD}");
        assert_eq!(substitute_invalid_utf8_jq_style(&[0xE1, 0x80]), "\u{FFFD}");
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF0, 0x90, 0x80]),
            "\u{FFFD}"
        );
    }

    #[test]
    fn two_byte_overlong_c0_c1_is_one_fffd_per_byte() {
        // 0xC0/0xC1 can never produce a valid (non-overlong) 2-byte
        // sequence at any continuation value -- jq treats the lead byte
        // itself as immediately invalid, same as any other never-valid
        // lead, not as "collapse the whole sequence" (unlike 3-/4-byte
        // overlong on an otherwise-valid lead). Already agreed with jq
        // before #1617; must stay unchanged.
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xC0, 0xAF]),
            "\u{FFFD}\u{FFFD}"
        );
    }

    #[test]
    fn three_byte_overlong_collapses_to_one_fffd() {
        // The #1617 fix: jq collapses the whole structurally-valid 3-byte
        // sequence into one U+FFFD; WHATWG/`from_utf8_lossy` would give 3.
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xE0, 0x80, 0x80]),
            "\u{FFFD}"
        );
        // Second byte below the narrowed A0 threshold, still a
        // structurally valid lead -- same collapse.
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xE0, 0x9F, 0xBF]),
            "\u{FFFD}"
        );
    }

    #[test]
    fn four_byte_overlong_collapses_to_one_fffd() {
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF0, 0x8F, 0xBF, 0xBF]),
            "\u{FFFD}"
        );
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF0, 0x80, 0x80, 0x80]),
            "\u{FFFD}"
        );
    }

    #[test]
    fn surrogate_codepoints_collapse_to_one_fffd() {
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xED, 0xA0, 0x80]),
            "\u{FFFD}"
        );
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xED, 0xBF, 0xBF]),
            "\u{FFFD}"
        );
    }

    #[test]
    fn surrogate_pair_cesu8_gives_two_fffd_not_six() {
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xED, 0xA0, 0x80, 0xED, 0xB0, 0x80]),
            "\u{FFFD}\u{FFFD}"
        );
    }

    #[test]
    fn out_of_range_on_valid_lead_collapses_to_one_fffd() {
        // F4 90 80 80 decodes to U+110000, one past U+10FFFF -- F4 itself
        // is a structurally valid 4-byte lead (F0-F4 per RFC 3629).
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF4, 0x90, 0x80, 0x80]),
            "\u{FFFD}"
        );
    }

    #[test]
    fn out_of_range_on_never_valid_lead_is_one_fffd_per_byte() {
        // F5-F7 can NEVER decode to <= U+10FFFF regardless of
        // continuation bytes (minimum for F5 is already 0x140000) -- RFC
        // 3629 excludes them from the valid-lead-byte set entirely, so
        // jq treats them like C0/C1: one U+FFFD per byte, not a
        // whole-sequence collapse. This is the one case #1617's own issue
        // didn't test and would have been wrongly collapsed by a naive
        // "any OutOfRangeCodepoint on 0xF0-0xF7" rule.
        for lead in [0xF5u8, 0xF6, 0xF7] {
            let input = [lead, 0x80, 0x80, 0x80];
            assert_eq!(
                substitute_invalid_utf8_jq_style(&input),
                "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}",
                "lead byte {lead:#04X}"
            );
        }
    }

    #[test]
    fn invalid_lead_f8_ff_is_one_fffd_per_byte() {
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF8, 0x80, 0x80, 0x80, 0x80]),
            "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}"
        );
    }

    #[test]
    fn invalid_continuation_byte_rescans_the_offending_byte() {
        // Already agreed with jq before #1617; must stay unchanged. The
        // offending byte is rescanned (not skipped), so it reappears as
        // its own literal character when it's plain ASCII.
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xE1, 0x41, b'b', b'c']),
            "\u{FFFD}Abc"
        );
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xE1, 0x80, 0x41, b'b', b'c']),
            "\u{FFFD}Abc"
        );
    }

    /// #1717: real jq's rule is `len - pos < seq_len` -- if `seq_len`
    /// bytes aren't all physically present from the lead's own position
    /// onward, jq collapses the *entire* remaining tail into one U+FFFD,
    /// regardless of *why* they're short (buffer truly ends, or one byte
    /// present fails the continuation check). An earlier, narrower version
    /// of this fix conditioned the drop on "the offending byte is
    /// `input`'s last byte", which undercounts: `[0xF0, b'A', b'B']`
    /// (4-byte lead, invalid continuation, *one* byte of headroom before
    /// end-of-input -- so the offending byte is *not* the last byte) still
    /// collapses in real jq, live-verified, and is the case that earlier
    /// version got wrong. The shortfall=2-via-3-byte-lead case
    /// (`[0xE1, b'A']`), shortfall=3-via-4-byte-lead zero-headroom case
    /// (`[0xF0, b'A']`), and 4-byte-lead-good=1-zero-headroom case
    /// (`[0xF0, 0x80, b'A']`, indistinguishable from `[0xF0, 0x90, b'A']`
    /// there since `is_continuation_byte` treats the whole 0x80-0xBF range
    /// alike) are already pinned by
    /// `invalid_continuation_boundary_detection_matches_jq_near_eof` above;
    /// this adds the one shape that test doesn't cover -- the previously-
    /// missed, one-byte-of-headroom case.
    #[test]
    fn drops_the_whole_tail_when_fewer_than_seq_len_bytes_remain_from_the_lead() {
        // 4-byte lead, good=0, *one byte of headroom* (len - pos == 3 <
        // seq_len == 4) -- the shape the narrower pre-fix condition missed.
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF0, b'A', b'B']),
            "\u{FFFD}"
        );
        // The dropped bytes need not be plain ASCII -- they're consumed
        // wholesale, not re-decoded, so they get no U+FFFD of their own.
        assert_eq!(substitute_invalid_utf8_jq_style(&[0xE1, 0xFF]), "\u{FFFD}");
    }

    #[test]
    fn keeps_and_rescans_once_seq_len_bytes_are_present() {
        // 2-byte lead, good=0 (len - pos == 2 == seq_len): kept.
        assert_eq!(substitute_invalid_utf8_jq_style(&[0xC2, b'A']), "\u{FFFD}A");
        // 3-byte lead, good=1 (len - pos == 3 == seq_len): kept.
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xE1, 0x80, b'A']),
            "\u{FFFD}A"
        );
        // 4-byte lead, good=2 (len - pos == 4 == seq_len): kept.
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF0, 0x90, 0x80, b'A']),
            "\u{FFFD}A"
        );
        // 4-byte lead, good=1, *one* byte of headroom (len - pos == 4 ==
        // seq_len) -- the sibling of the previously-missed drop case above,
        // one byte further along the same axis: kept, not dropped.
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF0, 0x80, b'A', b'B']),
            "\u{FFFD}AB"
        );
        // 4-byte lead, good=0, two bytes of headroom (len - pos == 4 ==
        // seq_len): kept, exactly as
        // `invalid_continuation_byte_rescans_the_offending_byte` above
        // already covers for the 3-byte-lead sibling.
        assert_eq!(
            substitute_invalid_utf8_jq_style(&[0xF0, b'A', b'B', b'C']),
            "\u{FFFD}ABC"
        );
    }

    #[test]
    fn never_valid_lead_byte_at_end_is_unaffected_by_the_drop_quirk() {
        // #1717 is specific to InvalidContinuationByte on a structurally-
        // valid lead; is_never_valid_lead_byte (0xC0/0xC1/0xF5-0xF7) is
        // handled earlier in invalid_subpart_end and never reaches the
        // `len - pos < seq_len` check at all, so this stays exactly as
        // before.
        assert_eq!(substitute_invalid_utf8_jq_style(&[0xC0, b'A']), "\u{FFFD}A");
    }

    #[test]
    fn valid_prefix_and_suffix_around_a_bad_sequence_are_preserved() {
        let mut input = b"before ".to_vec();
        input.extend_from_slice(&[0xE0, 0x80, 0x80]);
        input.extend_from_slice(b" after");
        assert_eq!(
            substitute_invalid_utf8_jq_style(&input),
            "before \u{FFFD} after"
        );
    }

    #[test]
    fn multiple_bad_sequences_each_get_their_own_substitution() {
        let mut input = vec![0xE0, 0x80, 0x80];
        input.push(b'-');
        input.extend_from_slice(&[0xED, 0xA0, 0x80]);
        assert_eq!(
            substitute_invalid_utf8_jq_style(&input),
            "\u{FFFD}-\u{FFFD}"
        );
    }

    /// `substitute_invalid_utf8_jq_style` must always produce valid UTF-8
    /// (a `String`, not just "doesn't panic") on arbitrary bytes, never
    /// panicking on the internal `.expect("already validated")` calls.
    #[test]
    fn never_panics_on_random_bytes() {
        // Tiny deterministic xorshift64 RNG, same shape as
        // `validate_utf8_differential_tests`'s own (not shared across
        // modules -- that one is private to it).
        struct Rng(u64);
        impl Rng {
            fn next_u32(&mut self) -> u32 {
                let mut x = self.0;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                self.0 = x;
                (x >> 32) as u32
            }
            fn below(&mut self, n: u32) -> u32 {
                self.next_u32() % n
            }
        }

        let mut rng = Rng(0x1617_1617_1617_1617);
        for _ in 0..5_000 {
            let len = rng.below(64) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| (rng.next_u32() & 0xFF) as u8).collect();
            let _ = substitute_invalid_utf8_jq_style(&bytes);
        }
    }
}
