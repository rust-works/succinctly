//! The presentation gate of ADR-0030 P2 (#5429): whether the value being built may be printed as
//! YAML with the presentation of the nodes it was copied from, and the [`SrcRef`] stamps that name
//! those nodes.
//!
//! The yq runner opens the gate ([`enter`]) for one document's evaluation, and only where the
//! output is YAML, the run is a read (a write reconciles its own presentation by position), and so
//! the result's presentation tree would otherwise be empty. Nothing else opens it, so jq mode and
//! `-o=json` never stamp. Inside the gate a builder that copies document nodes into an owned array
//! asks [`stamp`] for each node's handle: O(1), the cursor's balanced-parentheses position. Nothing
//! is resolved until output, where a node with nothing to say resolves to the empty tree.
//!
//! A node whose own lines cannot hold presentation ([`may_hold_presentation_in`]) is not stamped,
//! so plain YAML builds no trees. The YAML index reads its text in 4 KB blocks, each once, and a
//! node whose lines span plain blocks only is passed without reading them, so a small copy out of a
//! large document reads little, and a document with one header comment reads its text once
//! (`YamlIndex::may_hold_presentation`).
//! The filter may answer a false positive (time), never a false negative (presentation
//! dropped): it counts the spellings yq keeps that no mark byte announces, `True`/`FALSE` and the
//! empty null of `a:`.
//!
//! A handle is resolved only against the document whose gate made it ([`resolve`]): one stamped
//! in another document's evaluation, or under a gate a nested evaluation opened, answers `None`,
//! and its node keeps no presentation (today's behaviour) rather than another document's.
//!
//! **Internal and unstable**, as [`NodeSource`](super::NodeSource) is.

use super::value::NumberRepr;
use super::value::SrcRef;
use super::OwnedValue;

/// Whether two scalars are the same value spelled the same way.
///
/// `1` is not `1.0` and `"5"` is not `5`. Stricter than jq's `==`, so that no value takes a node's
/// presentation for a value the node does not print as (ADR-0030 P2 point 6). A collection is
/// never a scalar.
///
/// The one definition of the check: the printer's backstop on a handle and an arithmetic stage
/// that hands on its left operand's node both ask it.
pub fn same_scalar(a: &OwnedValue, b: &OwnedValue) -> bool {
    match (a, b) {
        (OwnedValue::Null, OwnedValue::Null) => true,
        (OwnedValue::Bool(x), OwnedValue::Bool(y)) => x == y,
        (OwnedValue::Int(x), OwnedValue::Int(y)) => x == y,
        (OwnedValue::Float(x), OwnedValue::Float(y)) => x.to_bits() == y.to_bits(),
        // A float read from a document is a literal, and arithmetic hands back a plain float:
        // they are one spelling when the literal is the one yq prints the float as (`1.5`),
        // not when it is respelled (`1.50`, `+1.5`, `1e3`).
        (OwnedValue::Float(x), OwnedValue::NumberLiteral(NumberRepr::Float(y), lit))
        | (OwnedValue::NumberLiteral(NumberRepr::Float(y), lit), OwnedValue::Float(x)) => {
            x.is_finite()
                && x.to_bits() == y.to_bits()
                && crate::yaml::format_float_yq_yaml(*x) == **lit
        }
        (OwnedValue::NumberLiteral(_, x), OwnedValue::NumberLiteral(_, y)) => **x == **y,
        (OwnedValue::SpelledScalar(xk, x), OwnedValue::SpelledScalar(yk, y)) => {
            xk == yk && **x == **y
        }
        (OwnedValue::String(x), OwnedValue::String(y)) => **x == **y,
        _ => false,
    }
}

/// Whether `text` may spell presentation that a copied node carries and its value does not.
///
/// That is a mark byte: a comment (`#`), quoting (`'`, `"`), a flow collection (`[`, `{`, `]`, `}`), a block
/// scalar (`|`, `>`), an anchor or alias (`&`, `*`), a tag (`!`), an explicit key or a directive
/// (`?`, `%`), a merge key (`<`), a document marker (`--`); a spelling the value does not keep
/// (`~`, an `N` before `u` for `Null`/`NULL`, a `T` before `r` and an `F` before `a` for
/// `True`/`TRUE`/`False`/`FALSE`); or an empty value (a key or a dash with nothing after it). Every other spelling
/// yq keeps (`0x1F`, `1e3`, `+5`, `.inf`) the value itself keeps.
pub fn may_hold_presentation(text: &[u8]) -> bool {
    may_hold_presentation_in(text, 0, text.len())
}

/// [`may_hold_presentation`] for the lines of `text` in `from..to`, the copied node's own.
///
/// A small copy out of a large plain document reads only its own lines. An empty value on the
/// last line is judged by the line after it, wherever that is.
pub fn may_hold_presentation_in(text: &[u8], from: usize, to: usize) -> bool {
    // A fixed-size block is tested without a branch per byte, which the compiler vectorizes
    // (about 0.1 ns a byte on an Apple M-series core). Each byte is tested with the one after it:
    // for a mark, and for a line end that may close an empty value, whose line is then read.
    let to = to.min(text.len());
    #[allow(unused_mut)]
    let mut start = from.min(to);
    #[cfg(target_arch = "aarch64")]
    {
        let (found, done) = neon::scan(text, start, to);
        if found {
            return true;
        }
        start = done;
    }
    #[cfg(target_arch = "x86_64")]
    {
        let (found, done) = ssse3::scan(text, start, to);
        if found {
            return true;
        }
        start = done;
    }
    scan_portable(text, start, to)
}

/// The block loop of [`may_hold_presentation_in`] without SIMD intrinsics, and its tail: the
/// whole scan where no SIMD backend runs, and the last block's bytes where one does.
fn scan_portable(text: &[u8], mut start: usize, to: usize) -> bool {
    const BLOCK: usize = 64;
    while start + BLOCK < to {
        let block = &text[start..start + BLOCK];
        let next = &text[start + 1..=start + BLOCK];
        let mut hit = 0u8;
        let mut ends = [0u8; BLOCK];
        for ((&b, &after), end) in block.iter().zip(next).zip(&mut ends) {
            hit |= u8::from(is_mark(b, after));
            *end = u8::from(may_end_empty(b, after));
        }
        if hit != 0 {
            return true;
        }
        // The line ends found, eight flags to a word, so a word with none is passed at once.
        for (group, flags) in ends.chunks_exact(8).enumerate() {
            let mut word = u64::from_le_bytes(flags.try_into().unwrap_or([0; 8]));
            while word != 0 {
                let byte = word.trailing_zeros() / 8;
                if empty_value_line_ends_at(text, start + group * 8 + byte as usize + 1) {
                    return true;
                }
                word &= !(0xff << (byte * 8));
            }
        }
        start += BLOCK;
    }
    (start..to).any(|at| {
        let after = text.get(at + 1).copied().unwrap_or(b'\n');
        is_mark(text[at], after)
            || (may_end_empty(text[at], after) && empty_value_line_ends_at(text, at + 1))
    })
}

/// The byte classes the SIMD block loops look up, two 16-entry tables to a class (#5429): a byte
/// is in a class where the lookups of its low and its high nibble share a bit, which answers
/// exactly what [`is_mark`] and [`may_end_empty`] answer
/// (`nibble_classes_match_the_scalar_predicates` holds them to it over every byte pair).
#[cfg(any(test, target_arch = "aarch64", target_arch = "x86_64"))]
mod nibbles {
    /// Bits of a byte's class, by its low nibble (`LO_*`) and its high nibble (`HI_*`); a byte is
    /// in a class where the two agree. `C1`: a mark byte by itself (bits 0-3, one per high
    /// nibble's set of low nibbles), or the first byte of a mark pair (bits 4-7: `-`, `N`, `T`,
    /// `F`). `N`: the byte after, as the second of each pair (bits 4-7: `-` or a CR, `u`/`U`,
    /// `r`/`R`, `a`/`A`) and as a line end (bit 0: LF or CR). `E`: a byte that may end a line
    /// with an empty value (`' '` or `-`, `:`, a tab).
    pub(super) const LO_C1: [u8; 16] = lo_c1();
    pub(super) const HI_C1: [u8; 16] = [
        0, 0, 0x11, 0x02, 0xA0, 0x44, 0, 0x08, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    pub(super) const LO_N: [u8; 16] = [
        0, 0x80, 0x40, 0, 0, 0x20, 0, 0, 0, 0, 0x01, 0, 0, 0x11, 0, 0,
    ];
    pub(super) const HI_N: [u8; 16] = [
        0x11, 0, 0x10, 0, 0x80, 0x60, 0x80, 0x60, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    pub(super) const LO_E: [u8; 16] = [0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0x04, 0x02, 0, 0, 0x01, 0, 0];
    pub(super) const HI_E: [u8; 16] = [0x04, 0, 0x01, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    const fn lo_c1() -> [u8; 16] {
        let mut lo = [0u8; 16];
        // `!"#%&'*` under high nibble 2.
        let two = [0x1, 0x2, 0x3, 0x5, 0x6, 0x7, 0xA];
        let mut i = 0;
        while i < two.len() {
            lo[two[i]] |= 0x01;
            i += 1;
        }
        // `<>?` under 3, `[]` under 5, `{|}~` under 7.
        lo[0xC] |= 0x02 | 0x08;
        lo[0xE] |= 0x02 | 0x08;
        lo[0xF] |= 0x02;
        lo[0xB] |= 0x04 | 0x08;
        lo[0xD] |= 0x04 | 0x08;
        // The first bytes of the pairs: `-` (0x2D), `N` (0x4E), `T` (0x54), `F` (0x46).
        lo[0xD] |= 0x10;
        lo[0xE] |= 0x20;
        lo[0x4] |= 0x40;
        lo[0x6] |= 0x80;
        lo
    }
}

/// The block loop of [`may_hold_presentation_in`] on NEON (#5429): 64 bytes at a time, each byte
/// classified with the one after it by the lookups of `nibbles`, which answer exactly what
/// [`is_mark`] and [`may_end_empty`] answer (`simd_lanes_match_the_scalar_predicates` holds the
/// lanes to it over every byte pair). A mark found ends the scan; a line end that may close an
/// empty value has its line read by [`empty_value_line_ends_at`], as the portable loop does.
#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)] // ARM64 NEON SIMD intrinsics
mod neon {
    use super::empty_value_line_ends_at;
    use super::nibbles::{HI_C1, HI_E, HI_N, LO_C1, LO_E, LO_N};
    use core::arch::aarch64::{
        uint8x16_t, vandq_u8, vdupq_n_u8, vget_lane_u64, vld1q_u8, vmaxvq_u8, vorrq_u8, vqtbl1q_u8,
        vreinterpret_u64_u8, vreinterpretq_u16_u8, vshrn_n_u16, vshrq_n_u8, vtstq_u8,
    };

    /// One byte's classes from its two nibble lookups.
    #[inline(always)]
    fn class(lo: uint8x16_t, hi: uint8x16_t, low: uint8x16_t, high: uint8x16_t) -> uint8x16_t {
        // SAFETY: NEON is part of the aarch64 baseline; the lookups read only their registers.
        unsafe { vandq_u8(vqtbl1q_u8(lo, low), vqtbl1q_u8(hi, high)) }
    }

    /// The 16 bytes at `at` of `text`, each with the byte after it: lanes holding a mark, and
    /// lanes that may end a line holding an empty value. The caller keeps `at + 16 < text.len()`.
    #[inline(always)]
    fn chunk(text: &[u8], at: usize, tables: &[uint8x16_t; 6]) -> (uint8x16_t, uint8x16_t) {
        debug_assert!(at + 16 < text.len());
        // SAFETY: both loads read 16 bytes inside `text` (`at + 17 <= text.len()`).
        unsafe {
            let c = vld1q_u8(text.as_ptr().add(at));
            let n = vld1q_u8(text.as_ptr().add(at + 1));
            let nibble = vdupq_n_u8(0x0F);
            let (c_lo, c_hi) = (vandq_u8(c, nibble), vshrq_n_u8::<4>(c));
            let (n_lo, n_hi) = (vandq_u8(n, nibble), vshrq_n_u8::<4>(n));
            let c1 = class(tables[0], tables[1], c_lo, c_hi);
            let after = class(tables[2], tables[3], n_lo, n_hi);
            // A mark byte by itself, or a pair's first byte followed by its own second.
            let mark = vandq_u8(c1, vorrq_u8(after, nibble));
            let end = vandq_u8(
                class(tables[4], tables[5], c_lo, c_hi),
                vtstq_u8(after, vdupq_n_u8(0x01)),
            );
            (mark, end)
        }
    }

    /// One bit in four per lane of `lanes` that is not zero, lane 0 lowest.
    #[inline(always)]
    fn lane_mask(lanes: uint8x16_t) -> u64 {
        // SAFETY: register-only NEON operations.
        unsafe {
            let set = vtstq_u8(lanes, lanes);
            vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(
                set,
            ))))
        }
    }

    /// The constant tables, loaded.
    #[inline(always)]
    fn tables() -> [uint8x16_t; 6] {
        // SAFETY: loads of constant 16-byte tables.
        unsafe {
            [
                vld1q_u8(LO_C1.as_ptr()),
                vld1q_u8(HI_C1.as_ptr()),
                vld1q_u8(LO_N.as_ptr()),
                vld1q_u8(HI_N.as_ptr()),
                vld1q_u8(LO_E.as_ptr()),
                vld1q_u8(HI_E.as_ptr()),
            ]
        }
    }

    /// The lanes of the 16 bytes at `at` that hold a mark, and those that may end an empty
    /// value, one bit to a lane; the caller keeps `at + 16 < text.len()`.
    #[cfg(test)]
    pub(super) fn lanes(text: &[u8], at: usize) -> (u16, u16) {
        let (mark, end) = chunk(text, at, &tables());
        let bits = |lanes| {
            let mask = lane_mask(lanes);
            (0..16).fold(0u16, |bits, lane| {
                bits | (u16::from(mask >> (lane * 4) & 0xF != 0) << lane)
            })
        };
        (bits(mark), bits(end))
    }

    /// Scans `text[start..to]` in 64-byte blocks while one more byte follows the block: whether a
    /// mark or an empty value was found, and where the scan stopped otherwise.
    pub(super) fn scan(text: &[u8], mut start: usize, to: usize) -> (bool, usize) {
        const BLOCK: usize = 64;
        let tables = tables();
        while start + BLOCK < to {
            let (m0, e0) = chunk(text, start, &tables);
            let (m1, e1) = chunk(text, start + 16, &tables);
            let (m2, e2) = chunk(text, start + 32, &tables);
            let (m3, e3) = chunk(text, start + 48, &tables);
            // SAFETY: register-only NEON operations.
            let (marks, ends) = unsafe {
                (
                    vmaxvq_u8(vorrq_u8(vorrq_u8(m0, m1), vorrq_u8(m2, m3))),
                    vmaxvq_u8(vorrq_u8(vorrq_u8(e0, e1), vorrq_u8(e2, e3))),
                )
            };
            if marks != 0 {
                return (true, start);
            }
            if ends != 0 {
                for (group, lanes) in [e0, e1, e2, e3].into_iter().enumerate() {
                    let mut mask = lane_mask(lanes);
                    while mask != 0 {
                        let lane = mask.trailing_zeros() as usize / 4;
                        if empty_value_line_ends_at(text, start + group * 16 + lane + 1) {
                            return (true, start);
                        }
                        mask &= !(0xF << (lane * 4));
                    }
                }
            }
            start += BLOCK;
        }
        (false, start)
    }
}

/// The block loop of [`may_hold_presentation_in`] on x86_64 with SSSE3 (#5429), the NEON loop's
/// twin: `pshufb` looks up each nibble in the tables of `nibbles`. `pshufb` answers zero for an
/// index with bit 7 set where NEON's `tbl` answers zero past 15; the indices here are nibbles,
/// masked into 0..=15, so the two agree (`simd_lanes_match_the_scalar_predicates` runs on both).
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)] // x86_64 SSSE3 SIMD intrinsics
mod ssse3 {
    use super::empty_value_line_ends_at;
    use super::nibbles::{HI_C1, HI_E, HI_N, LO_C1, LO_E, LO_N};
    use core::arch::x86_64::{
        __m128i, _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_or_si128,
        _mm_set1_epi8, _mm_setzero_si128, _mm_shuffle_epi8, _mm_srli_epi16,
    };

    /// Is SSSE3 usable here? A runtime check with `std` (a cached load), else whether the build
    /// enables it at compile time, as `util::simd::max_byte` decides for AVX2.
    #[inline]
    pub(super) fn available() -> bool {
        #[cfg(any(test, feature = "std"))]
        {
            is_x86_feature_detected!("ssse3")
        }
        #[cfg(not(any(test, feature = "std")))]
        {
            cfg!(target_feature = "ssse3")
        }
    }

    /// One byte's classes from its two nibble lookups.
    #[inline]
    #[target_feature(enable = "ssse3")]
    unsafe fn class(lo: __m128i, hi: __m128i, bytes: __m128i) -> __m128i {
        let nibble = _mm_set1_epi8(0x0F);
        let low = _mm_and_si128(bytes, nibble);
        // Bytes have no shift of their own: shift the 16-bit lanes and drop what crossed over.
        let high = _mm_and_si128(_mm_srli_epi16::<4>(bytes), nibble);
        _mm_and_si128(_mm_shuffle_epi8(lo, low), _mm_shuffle_epi8(hi, high))
    }

    /// The lanes, one bit each, of `lanes` that are not zero.
    #[inline]
    #[target_feature(enable = "ssse3")]
    unsafe fn lane_mask(lanes: __m128i) -> u16 {
        // The sign bits of the lanes equal to zero, inverted: 16 bits, so the cast keeps them all.
        !(_mm_movemask_epi8(_mm_cmpeq_epi8(lanes, _mm_setzero_si128())) as u16)
    }

    /// The lanes of the 16 bytes at `at` of `text`, each with the byte after it, that hold a
    /// mark, and those that may end a line holding an empty value. The caller keeps
    /// `at + 16 < text.len()`.
    #[inline]
    #[target_feature(enable = "ssse3")]
    unsafe fn chunk(text: &[u8], at: usize, tables: &[__m128i; 6]) -> (u16, u16) {
        debug_assert!(at + 16 < text.len());
        // SAFETY: both loads read 16 bytes inside `text` (`at + 17 <= text.len()`), unaligned.
        let (c, n) = unsafe {
            (
                _mm_loadu_si128(text.as_ptr().add(at).cast()),
                _mm_loadu_si128(text.as_ptr().add(at + 1).cast()),
            )
        };
        // SAFETY: register-only SSSE3 operations, in a function that requires SSSE3.
        unsafe {
            let c1 = class(tables[0], tables[1], c);
            let after = class(tables[2], tables[3], n);
            // A mark byte by itself, or a pair's first byte followed by its own second.
            let mark = _mm_and_si128(c1, _mm_or_si128(after, _mm_set1_epi8(0x0F)));
            let one = _mm_set1_epi8(0x01);
            let line_end = _mm_cmpeq_epi8(_mm_and_si128(after, one), one);
            let end = _mm_and_si128(class(tables[4], tables[5], c), line_end);
            (lane_mask(mark), lane_mask(end))
        }
    }

    /// The constant tables, loaded.
    #[inline]
    #[target_feature(enable = "ssse3")]
    unsafe fn tables() -> [__m128i; 6] {
        // SAFETY: unaligned loads of constant 16-byte tables.
        unsafe {
            [
                _mm_loadu_si128(LO_C1.as_ptr().cast()),
                _mm_loadu_si128(HI_C1.as_ptr().cast()),
                _mm_loadu_si128(LO_N.as_ptr().cast()),
                _mm_loadu_si128(HI_N.as_ptr().cast()),
                _mm_loadu_si128(LO_E.as_ptr().cast()),
                _mm_loadu_si128(HI_E.as_ptr().cast()),
            ]
        }
    }

    /// The lanes of the 16 bytes at `at` that hold a mark, and those that may end an empty
    /// value, one bit to a lane; the caller keeps `at + 16 < text.len()`, and has checked
    /// [`available`].
    #[cfg(test)]
    pub(super) unsafe fn lanes(text: &[u8], at: usize) -> (u16, u16) {
        // SAFETY: the caller checked that the CPU implements SSSE3.
        unsafe { chunk(text, at, &tables()) }
    }

    /// Scans `text[start..to]` in 64-byte blocks while one more byte follows the block, where
    /// the CPU implements SSSE3: whether a mark or an empty value was found, and where the scan
    /// stopped otherwise (at `start`, without SSSE3, for the portable loop to take it all).
    #[inline]
    pub(super) fn scan(text: &[u8], start: usize, to: usize) -> (bool, usize) {
        if available() {
            // SAFETY: the CPU implements SSSE3, which `available` just checked.
            unsafe { scan_ssse3(text, start, to) }
        } else {
            (false, start)
        }
    }

    /// [`scan`] with SSSE3.
    ///
    /// # Safety
    ///
    /// The CPU must implement SSSE3 ([`available`]).
    #[target_feature(enable = "ssse3")]
    unsafe fn scan_ssse3(text: &[u8], mut start: usize, to: usize) -> (bool, usize) {
        const BLOCK: usize = 64;
        // SAFETY: this function requires SSSE3, so its callees may.
        unsafe {
            let tables = tables();
            while start + BLOCK < to {
                let (m0, e0) = chunk(text, start, &tables);
                let (m1, e1) = chunk(text, start + 16, &tables);
                let (m2, e2) = chunk(text, start + 32, &tables);
                let (m3, e3) = chunk(text, start + 48, &tables);
                if (m0 | m1 | m2 | m3) != 0 {
                    return (true, start);
                }
                let mut ends =
                    u64::from(e0) | u64::from(e1) << 16 | u64::from(e2) << 32 | u64::from(e3) << 48;
                while ends != 0 {
                    let lane = ends.trailing_zeros() as usize;
                    if empty_value_line_ends_at(text, start + lane + 1) {
                        return (true, start);
                    }
                    ends &= ends - 1;
                }
                start += BLOCK;
            }
        }
        (false, start)
    }
}

/// Whether byte `b`, followed by `next`, is one [`may_hold_presentation`] looks for. Bitwise on
/// purpose: a short-circuiting `||` is a branch per byte, which the block loop must not have.
#[inline(always)]
#[allow(clippy::needless_bitwise_bool)]
fn is_mark(b: u8, next: u8) -> bool {
    let next = next | 0x20;
    (b == b'#')
        | (b == b'\'')
        | (b == b'"')
        | (b == b'[')
        | (b == b'{')
        | (b == b']')
        | (b == b'}')
        | (b == b'|')
        | (b == b'>')
        | (b == b'&')
        | (b == b'*')
        | (b == b'!')
        | (b == b'~')
        | (b == b'?')
        | (b == b'%')
        | (b == b'<')
        | ((b == b'-') & (next == (b'-' | 0x20)))
        | ((b == b'N') & (next == b'u'))
        | ((b == b'T') & (next == b'r'))
        | ((b == b'F') & (next == b'a'))
}

/// Whether `b` is the last byte of a line, before `next`, that may end in an empty value: a `:`,
/// a `-`, or trailing blanks (which [`empty_value_line_ends_at`] looks past).
#[inline(always)]
#[allow(clippy::needless_bitwise_bool)]
fn may_end_empty(b: u8, next: u8) -> bool {
    ((next == b'\n') | (next == b'\r')) & ((b == b':') | (b == b'-') | (b == b' ') | (b == b'\t'))
}

/// Whether the line of block-style `text` (one with no mark byte, so no flow, quoting or comment)
/// that ends at `end` holds an empty value: it ends in `:` (a key) or is only dashes (an item),
/// and no line indented past the key or the last dash follows, nor, for a key, a `-` item at the
/// key's own column, which is the key's sequence. Anything it is unsure of answers `true`.
fn empty_value_line_ends_at(text: &[u8], end: usize) -> bool {
    // Past the trailing blanks: only a line ending in `:` or `-` can hold an empty value, which
    // most lines a trailing blank or a `-` ends are told by this byte alone.
    let mut last = end;
    while last > 0 && matches!(text[last - 1], b' ' | b'\t' | b'\r') {
        last -= 1;
    }
    if !matches!(last.checked_sub(1).map(|at| text[at]), Some(b':' | b'-')) {
        return false;
    }
    let start = text[..last]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |at| at + 1);
    let line = &text[start..last];
    // The column of the key or the item's content, past the dashes that open items on it.
    let mut col = line.iter().take_while(|&&b| b == b' ').count();
    let mut last_dash = None;
    while line.get(col) == Some(&b'-') && matches!(line.get(col + 1), None | Some(b' ')) {
        last_dash = Some(col);
        col += 1;
        col += line[col..].iter().take_while(|&&b| b == b' ').count();
    }
    let (column, key) = if col >= line.len() {
        match last_dash {
            Some(dash) => (dash, false),
            None => return false,
        }
    } else if line.ends_with(b":") {
        (col, true)
    } else {
        return false;
    };
    // The next line with anything on it, read only as far as its indentation and the byte after
    // a dash there: a line end stops every read below.
    let mut at = end;
    let next = loop {
        let Some(nl) = text[at..].iter().position(|&b| b == b'\n') else {
            return true;
        };
        let from = at + nl + 1;
        let first = from
            + text[from..]
                .iter()
                .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\r'))
                .count();
        match text.get(first) {
            None => return true,
            Some(b'\n') => at = first,
            Some(_) => break &text[from..],
        }
    };
    let indent = next.iter().take_while(|&&b| b == b' ').count();
    let holds_value = indent > column
        || (key
            && indent == column
            && next.get(indent) == Some(&b'-')
            && matches!(next.get(indent + 1), None | Some(b' ' | b'\r' | b'\n')));
    !holds_value
}

#[cfg(feature = "std")]
mod imp {
    use super::SrcRef;
    use std::cell::{Cell, RefCell};

    /// The open gate: its document slot, and the document token of the index it was opened for.
    #[derive(Clone, Copy)]
    struct Open {
        slot: u32,
        token: usize,
        /// Set once a mapping construction found the whole document plain: no later one stamps.
        plain_constructions: bool,
        /// Scalar arithmetic presentation state for this single-document gate: `0` unknown,
        /// `1` plain document, `2` document may hold presentation (#8992).
        plain_document: u8,
        /// The filter encodes YAML and the document may hold a plain scalar the value keeps as a
        /// string and yq does not ([`mark_bare_text`], #10184).
        bare_text: bool,
        /// How many documents an `--eval-all` gate ([`enter_documents`]) was opened for, whose
        /// slots run from `slot`; `0` for the gate of one document.
        documents: u32,
    }

    /// The documents an `--eval-all` gate stamps for: whether each may hold presentation, and the
    /// token of each one registered, with its place in the list.
    #[derive(Default)]
    struct Documents {
        wanted: Vec<bool>,
        tokens: std::collections::HashMap<usize, u32>,
    }

    /// What the active thread-local source formatter is asked to produce (#6933, #7141).
    #[doc(hidden)]
    #[derive(Clone, Copy)]
    pub enum SourceFormat {
        Yaml(usize, bool),
        Props,
        JsonIntError(usize),
        ShadowedRootYaml(usize, bool, bool),
    }

    const MERGED_SLOT: u32 = u32::MAX;
    const MERGED_IDX_MASK: usize = (1 << 20) - 1;
    const MERGED_TAG_MASK: u32 = 0x7FF;

    /// A merged scalar pair carried behind a synthetic [`SrcRef`] (#6933).
    #[derive(Clone, Copy)]
    struct MergedRef {
        left: SrcRef,
        right: Option<SrcRef>,
        right_tag: u8,
    }

    type YamlFormatterCall =
        unsafe fn(*const (), &super::OwnedValue, SourceFormat) -> Option<String>;
    type YamlFormatterSlot = (*const (), YamlFormatterCall);

    thread_local! {
        static OPEN: Cell<Option<Open>> = const { Cell::new(None) };
        static DOCUMENTS: RefCell<Documents> = RefCell::new(Documents::default());
        static MERGED: RefCell<Vec<MergedRef>> = const { RefCell::new(Vec::new()) };
        static NEXT_SLOT: Cell<u32> = const { Cell::new(0) };
        static STAMPED: Cell<bool> = const { Cell::new(false) };
        static FLOW: Cell<bool> = const { Cell::new(false) };
        static CONSTRUCTION_STAMPS: Cell<usize> = const { Cell::new(0) };
        static SCALAR_PRESENTATION_CHECKS: Cell<usize> = const { Cell::new(0) };
        static YAML_FORMATTER: Cell<Option<YamlFormatterSlot>> = const { Cell::new(None) };
    }

    /// Run `f` with `formatter` installed as the thread-local YAML source formatter for
    /// `to_yaml`, `@yaml`, `tostring` and `@props` / `to_props` on owned values carrying ADR-0030
    /// handles (#6933).
    ///
    /// Scoped to this stack frame via a private drop guard, so `core::mem::forget` and
    /// out-of-order drops are impossible in safe Rust.
    #[allow(unsafe_code)] // erases `&F` to `*const ()` while `ResetGuard` keeps the slot live
    pub fn with_yaml_formatter<F, R>(formatter: &F, f: impl FnOnce() -> R) -> R
    where
        F: Fn(&super::OwnedValue, SourceFormat) -> Option<String>,
    {
        unsafe fn call<F: Fn(&super::OwnedValue, SourceFormat) -> Option<String>>(
            data: *const (),
            value: &super::OwnedValue,
            fmt: SourceFormat,
        ) -> Option<String> {
            // SAFETY: `ResetGuard` restores the previous slot before `formatter` goes out of
            // scope, and the slot is thread-local so only this thread can observe `data`.
            let formatter = unsafe { &*data.cast::<F>() };
            formatter(value, fmt)
        }
        struct ResetGuard(Option<YamlFormatterSlot>);
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                YAML_FORMATTER.with(|slot| slot.set(self.0));
            }
        }
        let slot: YamlFormatterSlot = (core::ptr::from_ref(formatter).cast::<()>(), call::<F>);
        let _reset = ResetGuard(YAML_FORMATTER.with(|cell| cell.replace(Some(slot))));
        f()
    }

    /// Format `value` through the active YAML source formatter when handles were stamped (#6933).
    #[inline]
    pub(crate) fn format_yaml(
        value: &super::OwnedValue,
        indent: usize,
        trailing_newline: bool,
    ) -> Option<String> {
        if !stamped() {
            return None;
        }
        format_cold(value, SourceFormat::Yaml(indent, trailing_newline))
    }

    /// [`format_yaml`] for yq's `@props` / `to_props`, which writes the sources' comments (#6933).
    #[inline]
    pub(crate) fn format_props(value: &super::OwnedValue) -> Option<String> {
        if !stamped() {
            return None;
        }
        format_cold(value, SourceFormat::Props)
    }

    /// Checks `value`'s stamped source handles for a `#7141` `!!int`/`!!float` JSON parse error.
    #[inline]
    pub(crate) fn json_int_error(value: &super::OwnedValue, base_depth: usize) -> Option<String> {
        if !stamped() {
            return None;
        }
        format_cold(value, SourceFormat::JsonIntError(base_depth))
    }

    /// Whether a single-document YAML source formatter is active for `token` (#7099).
    #[inline]
    pub(crate) fn has_yaml_formatter_for(token: usize) -> bool {
        YAML_FORMATTER.with(|slot| slot.get().is_some())
            && OPEN.with(|open| {
                open.get()
                    .is_some_and(|g| g.documents == 0 && g.token == token)
            })
    }

    /// Formats a value from a shadowed first-key root construction through the active YAML source
    /// formatter (#7099).
    #[inline]
    pub(crate) fn format_shadowed_root_yaml(
        value: &super::OwnedValue,
        indent: usize,
        trailing_newline: bool,
        unwrap_scalar: bool,
    ) -> Option<String> {
        format_cold(
            value,
            SourceFormat::ShadowedRootYaml(indent, trailing_newline, unwrap_scalar),
        )
    }

    #[cold]
    #[inline(never)]
    #[allow(unsafe_code)] // invokes the live slot installed by `with_yaml_formatter`
    fn format_cold(value: &super::OwnedValue, fmt: SourceFormat) -> Option<String> {
        let (data, call) = YAML_FORMATTER.with(Cell::get)?;
        // SAFETY: `ResetGuard` in `with_yaml_formatter` guarantees `data` is live for this call.
        unsafe { call(data, value, fmt) }
    }

    /// Closes the gate [`enter`] opened, restoring the one it replaced.
    #[must_use]
    pub struct Guard {
        previous: Option<Open>,
        previous_stamped: bool,
        previous_construction_stamps: usize,
        previous_scalar_presentation_checks: usize,
        /// The documents of the `--eval-all` gate replaced, when this guard closes one.
        previous_documents: Option<Documents>,
        previous_merged: Vec<MergedRef>,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            OPEN.with(|open| open.set(self.previous));
            STAMPED.with(|stamped| stamped.set(self.previous_stamped));
            CONSTRUCTION_STAMPS.with(|count| count.set(self.previous_construction_stamps));
            SCALAR_PRESENTATION_CHECKS
                .with(|count| count.set(self.previous_scalar_presentation_checks));
            if let Some(documents) = self.previous_documents.take() {
                DOCUMENTS.with(|current| *current.borrow_mut() = documents);
            }
            let prev = core::mem::take(&mut self.previous_merged);
            MERGED.with(|m| *m.borrow_mut() = prev);
        }
    }

    /// Open the gate for the document whose cursors carry `token`
    /// ([`DocumentCursor::document_token`](crate::jq::document::DocumentCursor::document_token)),
    /// under a slot no earlier evaluation used.
    pub fn enter(token: usize) -> Guard {
        let slot = NEXT_SLOT.with(|next| {
            let slot = next.get();
            let after = slot.wrapping_add(1);
            next.set(after.wrapping_add(u32::from(after == MERGED_SLOT)));
            slot
        });
        let previous = OPEN.with(|open| {
            open.replace(Some(Open {
                slot,
                token,
                plain_constructions: false,
                plain_document: 0,
                bare_text: false,
                documents: 0,
            }))
        });
        let previous_stamped = STAMPED.with(|stamped| stamped.replace(false));
        let previous_construction_stamps = CONSTRUCTION_STAMPS.with(|count| count.replace(0));
        let previous_scalar_presentation_checks =
            SCALAR_PRESENTATION_CHECKS.with(|count| count.replace(0));
        let previous_merged = MERGED.with(|m| m.replace(Vec::new()));
        Guard {
            previous,
            previous_stamped,
            previous_construction_stamps,
            previous_scalar_presentation_checks,
            previous_documents: None,
            previous_merged,
        }
    }

    /// Open the gate for the document list of an `--eval-all` evaluation (#5429, #4380).
    ///
    /// One slot goes to each document, in list order, of which those `wanted` may be stamped once
    /// the evaluator registers their tokens ([`register_document`]). `None` where no document is
    /// wanted, so that a list of plain documents opens no gate and pays nothing.
    pub fn enter_documents(wanted: Vec<bool>) -> Option<Guard> {
        if !wanted.contains(&true) {
            return None;
        }
        let count = u32::try_from(wanted.len()).ok()?;
        let slot = NEXT_SLOT.with(|next| {
            let cur = next.get();
            let slot = cur * u32::from(cur.checked_add(count).is_some_and(|e| e < MERGED_SLOT));
            next.set(slot.wrapping_add(count));
            slot
        });
        let previous = OPEN.with(|open| {
            open.replace(Some(Open {
                slot,
                // No document's token: every stamp asks the registered list.
                token: 0,
                plain_constructions: false,
                plain_document: 0,
                bare_text: false,
                documents: count,
            }))
        });
        let previous_stamped = STAMPED.with(|stamped| stamped.replace(false));
        let previous_construction_stamps = CONSTRUCTION_STAMPS.with(|count| count.replace(0));
        let previous_scalar_presentation_checks =
            SCALAR_PRESENTATION_CHECKS.with(|count| count.replace(0));
        let previous_documents = DOCUMENTS.with(|current| {
            current.replace(Documents {
                wanted,
                tokens: std::collections::HashMap::new(),
            })
        });
        let previous_merged = MERGED.with(|m| m.replace(Vec::new()));
        Some(Guard {
            previous,
            previous_stamped,
            previous_construction_stamps,
            previous_scalar_presentation_checks,
            previous_documents: Some(previous_documents),
            previous_merged,
        })
    }

    /// Registers the cursors with `token` as those of document `index` of the open `--eval-all`
    /// gate's list, when that document is wanted; nothing otherwise.
    pub fn register_document(index: usize, token: usize) {
        let Some(open) = OPEN.with(Cell::get) else {
            return;
        };
        if open.documents == 0 {
            return;
        }
        DOCUMENTS.with(|current| {
            let mut current = current.borrow_mut();
            if current.wanted.get(index).copied().unwrap_or(false) {
                if let Ok(index) = u32::try_from(index) {
                    current.tokens.insert(token, index);
                }
            }
        });
    }

    /// Whether the open gate is an `--eval-all` one ([`enter_documents`]).
    #[inline]
    pub fn is_open_for_documents() -> bool {
        OPEN.with(|open| open.get().is_some_and(|open| open.documents > 0))
    }

    /// The place in the list and the node id `src` names, when the open `--eval-all` gate made it.
    pub fn resolve_document(src: SrcRef) -> Option<(usize, usize)> {
        let open = OPEN.with(Cell::get)?;
        let index = src.doc.checked_sub(open.slot)?;
        (open.documents > 0 && index < open.documents).then(|| (index as usize, src.bp_position()))
    }

    /// [`stamp`] under an `--eval-all` gate: the slot of the registered document with `token`.
    #[cold]
    #[inline(never)]
    fn stamp_document(open: Open, token: usize, node_id: usize) -> Option<SrcRef> {
        let index = DOCUMENTS.with(|current| current.borrow().tokens.get(&token).copied())?;
        let src = SrcRef::at(open.slot.wrapping_add(index), node_id)?;
        STAMPED.with(|stamped| stamped.set(true));
        Some(src)
    }

    /// Counts one more mapping construction this gate was asked to stamp, and answers the count:
    /// a builder of many small mappings switches from reading each node's lines to asking the
    /// whole document once.
    #[inline]
    pub fn count_construction_stamp() -> usize {
        CONSTRUCTION_STAMPS.with(|count| {
            let next = count.get().saturating_add(1);
            count.set(next);
            next
        })
    }

    /// Whether a gate is open: the one check a builder makes before it stamps anything.
    #[inline]
    pub fn is_open() -> bool {
        OPEN.with(|open| open.get().is_some())
    }

    /// Whether a gate is open and no mapping construction under it has found its document plain:
    /// the one check a mapping construction makes before it stamps anything.
    #[inline]
    pub fn is_open_for_constructions() -> bool {
        OPEN.with(|open| open.get().is_some_and(|open| !open.plain_constructions))
    }

    /// Records that the open gate's document is plain, so that no later mapping construction
    /// under it stamps ([`is_open_for_constructions`]).
    pub fn mark_constructions_plain() {
        OPEN.with(|open| {
            if let Some(mut gate) = open.get() {
                gate.plain_constructions = true;
                open.set(Some(gate));
            }
        });
    }

    /// Cached plain-document state for `token` (#8992): `0` unknown under a matching single-doc
    /// gate, `1` plain, `2` may hold, `3` ineligible (no gate, multi-doc, or another token).
    #[inline]
    pub fn scalar_plain_state(token: usize) -> u8 {
        OPEN.with(|open| match open.get() {
            Some(gate) if gate.documents == 0 && gate.token == token => gate.plain_document,
            _ => 3,
        })
    }

    /// Saturating increment of this gate's scalar presentation check counter (#8992).
    #[inline]
    pub fn count_scalar_presentation_check() -> usize {
        SCALAR_PRESENTATION_CHECKS.with(|count| {
            let next = count.get().saturating_add(1);
            count.set(next);
            next
        })
    }

    /// Records whether `token`'s document is plain (`1`) or may hold presentation (`2`), only when
    /// the open gate covers that single document (#8992).
    #[inline]
    pub fn set_document_plain_state(token: usize, plain: bool) {
        OPEN.with(|open| {
            if let Some(mut gate) = open.get() {
                if gate.documents == 0 && gate.token == token {
                    gate.plain_document = if plain { 1 } else { 2 };
                    open.set(Some(gate));
                }
            }
        });
    }

    /// Records that a plain number or date is to be stamped.
    ///
    /// The filter under the open gate encodes YAML and its document may hold a plain scalar yq reads as no string and the value keeps as one (`2024-01-02`, `0b11`), so
    /// that such a node is stamped though its lines hold no other presentation (#10184).
    pub fn mark_bare_text() {
        OPEN.with(|open| {
            if let Some(mut gate) = open.get() {
                gate.bare_text = true;
                open.set(Some(gate));
            }
        });
    }

    /// Whether [`mark_bare_text`] was called under the open gate.
    #[inline]
    pub fn stamps_bare_text() -> bool {
        OPEN.with(|open| open.get().is_some_and(|open| open.bare_text))
    }

    /// The handle of the node at `node_id` of the document with `token`, or `None` where the gate
    /// is closed or was opened for another document.
    #[inline]
    pub fn stamp(token: usize, node_id: usize) -> Option<SrcRef> {
        let open = OPEN.with(Cell::get)?;
        if open.token != token {
            if open.documents > 0 {
                return stamp_document(open, token, node_id);
            }
            return None;
        }
        let src = SrcRef::at(open.slot, node_id)?;
        STAMPED.with(|stamped| stamped.set(true));
        Some(src)
    }

    /// Whether this gate stamped any handle: a run that stamped none has nothing to resolve.
    #[inline]
    pub fn stamped() -> bool {
        STAMPED.with(Cell::get)
    }

    /// Records that a result under an open gate carries container flow presentation
    /// (`NodeSource::flow`) even when no document cursor was stamped, so the printer resolves it
    /// (step 5d of ADR-0034, #6547).
    #[inline]
    pub fn mark_stamped() {
        if is_open() {
            STAMPED.with(|stamped| stamped.set(true));
        }
    }

    /// Records that a flow-styled collection key (`NodeSource::flow`) was materialized on this
    /// thread (step 5d of ADR-0034, #6547).
    ///
    /// Keeps the reindex bridge registering it even when no presentation gate is open (`|=`).
    #[inline]
    pub fn mark_flow() {
        FLOW.with(|flow| flow.set(true));
    }

    /// Whether any flow-styled collection key has been materialized on this thread.
    #[inline]
    pub fn has_flow() -> bool {
        FLOW.with(Cell::get)
    }

    /// The node id `src` names in the document with `token`, when the open gate made it for that
    /// document.
    pub fn resolve(src: SrcRef, token: usize) -> Option<usize> {
        let open = OPEN.with(Cell::get)?;
        (open.slot == src.doc && open.token == token).then(|| src.bp_position())
    }

    /// Records a merged scalar handle pair under the open single-document gate (#6933).
    #[cold]
    #[inline(never)]
    pub fn stamp_merged(left: SrcRef, right: Option<SrcRef>, right_tag: u8) -> Option<SrcRef> {
        let open = OPEN.with(Cell::get).filter(|o| o.documents == 0)?;
        let idx = MERGED.with(|m| {
            let mut list = m.borrow_mut();
            let idx = (list.len() <= MERGED_IDX_MASK).then_some(list.len())?;
            list.push(MergedRef {
                left,
                right,
                right_tag,
            });
            Some(idx)
        })?;
        let packed = (((open.slot & MERGED_TAG_MASK) as usize) << 20) | idx;
        let src = SrcRef::at(MERGED_SLOT, packed)?;
        STAMPED.with(|stamped| stamped.set(true));
        Some(src)
    }

    /// Resolves a merged handle stamped by [`stamp_merged`] for the document with `token` (#6933).
    pub fn resolve_merged(src: SrcRef, token: usize) -> Option<(SrcRef, Option<SrcRef>, u8)> {
        let open = OPEN
            .with(Cell::get)
            .filter(|o| src.doc == MERGED_SLOT && o.documents == 0 && o.token == token)?;
        let pos = src.bp_position();
        if ((pos >> 20) as u32) != (open.slot & MERGED_TAG_MASK) {
            return None;
        }
        MERGED.with(|m| {
            let e = *m.borrow().get(pos & MERGED_IDX_MASK)?;
            Some((e.left, e.right, e.right_tag))
        })
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    use super::SrcRef;

    /// Without `std` there is no `thread_local!` to hold a gate, so none is ever open and nothing
    /// is stamped: every value prints as it did before P2.
    #[must_use]
    pub struct Guard;

    pub fn enter(_token: usize) -> Guard {
        Guard
    }

    #[inline]
    pub fn is_open() -> bool {
        false
    }

    pub fn stamp(_token: usize, _node_id: usize) -> Option<SrcRef> {
        None
    }

    #[inline]
    pub fn stamped() -> bool {
        false
    }

    #[inline]
    pub fn mark_stamped() {}

    #[inline]
    pub fn mark_flow() {}

    #[inline]
    pub fn has_flow() -> bool {
        false
    }

    #[inline]
    pub fn count_construction_stamp() -> usize {
        0
    }

    #[inline]
    pub fn is_open_for_constructions() -> bool {
        false
    }

    pub fn mark_constructions_plain() {}

    #[inline]
    pub fn scalar_plain_state(_token: usize) -> u8 {
        3
    }

    #[inline]
    pub fn count_scalar_presentation_check() -> usize {
        0
    }

    #[inline]
    pub fn set_document_plain_state(_token: usize, _plain: bool) {}

    pub fn mark_bare_text() {}

    #[inline]
    pub fn stamps_bare_text() -> bool {
        false
    }

    pub fn resolve(_src: SrcRef, _token: usize) -> Option<usize> {
        None
    }

    pub fn stamp_merged(_left: SrcRef, _right: Option<SrcRef>, _right_tag: u8) -> Option<SrcRef> {
        None
    }

    pub fn resolve_merged(_src: SrcRef, _token: usize) -> Option<(SrcRef, Option<SrcRef>, u8)> {
        None
    }

    pub fn enter_documents(_wanted: alloc::vec::Vec<bool>) -> Option<Guard> {
        None
    }

    pub fn register_document(_index: usize, _token: usize) {}

    #[inline]
    pub fn is_open_for_documents() -> bool {
        false
    }

    pub fn resolve_document(_src: SrcRef) -> Option<(usize, usize)> {
        None
    }

    #[inline]
    pub(crate) fn format_yaml(
        _value: &super::OwnedValue,
        _indent: usize,
        _trailing_newline: bool,
    ) -> Option<alloc::string::String> {
        None
    }

    #[inline]
    pub(crate) fn format_props(_value: &super::OwnedValue) -> Option<alloc::string::String> {
        None
    }

    #[inline]
    pub(crate) fn json_int_error(
        _value: &super::OwnedValue,
        _base_depth: usize,
    ) -> Option<alloc::string::String> {
        None
    }

    #[inline]
    pub(crate) fn has_yaml_formatter_for(_token: usize) -> bool {
        false
    }

    #[inline]
    pub(crate) fn format_shadowed_root_yaml(
        _value: &super::OwnedValue,
        _indent: usize,
        _trailing_newline: bool,
        _unwrap_scalar: bool,
    ) -> Option<alloc::string::String> {
        None
    }
}

/// Whether `expr` contains a yq operator that writes its input's presentation (`to_yaml`,
/// `to_yaml(N)`, `@yaml`, `tostring`, string interpolation, or `@props` / `to_props`) anywhere
/// inside it (#6933).
pub fn expr_encodes_yaml(expr: &super::Expr) -> bool {
    super::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            super::Expr::Builtin(super::Builtin::ToString)
                | super::Expr::Format(
                    super::FormatType::Yaml
                        | super::FormatType::YqYaml(_)
                        | super::FormatType::Props
                )
                | super::Expr::StringInterpolation(_)
        )
    })
}

/// Whether go-yaml resolves a plain scalar spelled `text` to a number or a date, so that a string
/// of that text is written in quotes (#10184).
#[must_use]
pub fn reads_as_number_or_date(text: &str) -> bool {
    text.starts_with(|first: char| first.is_ascii_digit() || matches!(first, '+' | '-' | '.'))
        && crate::yaml::go_yaml_resolved_tag(text) != "!!str"
}

/// The indent width `tostring` uses for containers, matching the run's `-I` (#9029, #6933).
pub fn tostring_indent() -> usize {
    super::eval::yq_tostring_indent()
}

/// Whether a YAML encoder writing at `width` uses compact sequence indentation, the run's `-c`
/// (#10238).
#[must_use]
pub fn compact_seq_indent(width: usize) -> bool {
    super::eval::yq_compact_seq_indent(width)
}

pub(crate) use imp::{
    format_props, format_shadowed_root_yaml, format_yaml, has_yaml_formatter_for, json_int_error,
};
#[cfg(feature = "std")]
pub use imp::{with_yaml_formatter, SourceFormat};

pub use imp::{
    count_construction_stamp, count_scalar_presentation_check, enter, enter_documents, has_flow,
    is_open, is_open_for_constructions, is_open_for_documents, mark_bare_text,
    mark_constructions_plain, mark_flow, mark_stamped, register_document, resolve,
    resolve_document, resolve_merged, scalar_plain_state, set_document_plain_state, stamp,
    stamp_merged, stamped, stamps_bare_text, Guard,
};

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    /// [`may_hold_presentation_in`] by its definition: some byte of the window, with the one after
    /// it, is a mark, or ends a line holding an empty value.
    fn by_definition(text: &[u8], from: usize, to: usize) -> bool {
        let to = to.min(text.len());
        (from.min(to)..to).any(|at| {
            let after = text.get(at + 1).copied().unwrap_or(b'\n');
            is_mark(text[at], after)
                || (may_end_empty(text[at], after) && empty_value_line_ends_at(text, at + 1))
        })
    }

    #[test]
    fn the_block_scan_answers_what_the_definition_does_5429() {
        // Bytes the classes look at, and some they must not, over windows that start and end
        // anywhere relative to the 64-byte blocks.
        const ALPHABET: &[u8] = b"aaaaxxxx  ::--\n\n\r\t#'\"[]{}|>&*!~?%<NTFuralURA=09$;,.";
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..20_000 {
            let len = (next() % 300) as usize;
            // Mostly plain, so that a window often holds nothing.
            let rare = next() % 64;
            let text: Vec<u8> = (0..len)
                .map(|_| {
                    let r = next();
                    if r % 64 < rare {
                        ALPHABET[(r >> 8) as usize % ALPHABET.len()]
                    } else {
                        b"abc de\n"[(r >> 8) as usize % 7]
                    }
                })
                .collect();
            let from = (next() % (len as u64 + 1)) as usize;
            let to = from + (next() % (len as u64 + 1 - from as u64)) as usize;
            let expected = by_definition(&text, from, to);
            // The dispatched scan (NEON, or SSSE3 where the CPU has it), and the portable loop
            // alone, which is the whole scan where no SIMD backend runs.
            assert_eq!(
                may_hold_presentation_in(&text, from, to),
                expected,
                "{:?} {from}..{to}",
                String::from_utf8_lossy(&text)
            );
            assert_eq!(
                scan_portable(&text, from, to),
                expected,
                "portable {:?} {from}..{to}",
                String::from_utf8_lossy(&text)
            );
        }
    }

    /// [`empty_value_line_ends_at`] as it read the next line before #5429's second slice: whole.
    fn empty_value_by_whole_lines(text: &[u8], end: usize) -> bool {
        let start = text[..end]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |at| at + 1);
        let line = &text[start..end];
        let line = &line[..line.len()
            - line
                .iter()
                .rev()
                .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\r'))
                .count()];
        let mut col = line.iter().take_while(|&&b| b == b' ').count();
        let mut last_dash = None;
        while line.get(col) == Some(&b'-') && matches!(line.get(col + 1), None | Some(b' ')) {
            last_dash = Some(col);
            col += 1;
            col += line[col..].iter().take_while(|&&b| b == b' ').count();
        }
        let (column, key) = if col >= line.len() {
            match last_dash {
                Some(dash) => (dash, false),
                None => return false,
            }
        } else if line.ends_with(b":") {
            (col, true)
        } else {
            return false;
        };
        let mut at = end;
        let next = loop {
            match text[at..].iter().position(|&b| b == b'\n') {
                None => return true,
                Some(nl) => {
                    let from = at + nl + 1;
                    let to = text[from..]
                        .iter()
                        .position(|&b| b == b'\n')
                        .map_or(text.len(), |len| from + len);
                    let line = &text[from..to];
                    if line.iter().any(|&b| !matches!(b, b' ' | b'\t' | b'\r')) {
                        break line;
                    }
                    at = to;
                }
            }
        };
        let indent = next.iter().take_while(|&&b| b == b' ').count();
        let holds_value = indent > column
            || (key
                && indent == column
                && next.get(indent) == Some(&b'-')
                && matches!(next.get(indent + 1), None | Some(b' ' | b'\r')));
        !holds_value
    }

    #[test]
    fn the_next_line_is_read_as_far_as_it_needs_5429() {
        const ALPHABET: &[u8] = b"   \n\n\r\t-:-:ab#";
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..20_000 {
            let len = (next() % 40) as usize;
            let text: Vec<u8> = (0..len)
                .map(|_| ALPHABET[(next() >> 8) as usize % ALPHABET.len()])
                .collect();
            for end in 0..=text.len() {
                assert_eq!(
                    empty_value_line_ends_at(&text, end),
                    empty_value_by_whole_lines(&text, end),
                    "{:?} at {end}",
                    String::from_utf8_lossy(&text)
                );
            }
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn nibble_classes_match_the_scalar_predicates_5429() {
        // Every byte, followed by every byte: the table lookups against `is_mark`/`may_end_empty`.
        let class = |lo: &[u8; 16], hi: &[u8; 16], b: u8| {
            lo[usize::from(b & 0xF)] & hi[usize::from(b >> 4)]
        };
        for b in 0..=255u8 {
            for n in 0..=255u8 {
                let c1 = class(&nibbles::LO_C1, &nibbles::HI_C1, b);
                let after = class(&nibbles::LO_N, &nibbles::HI_N, n);
                let mark = c1 & (after | 0x0F) != 0;
                let end = class(&nibbles::LO_E, &nibbles::HI_E, b) != 0 && after & 0x01 != 0;
                assert_eq!(mark, is_mark(b, n), "mark {b:#x} {n:#x}");
                assert_eq!(end, may_end_empty(b, n), "end {b:#x} {n:#x}");
            }
        }
    }

    /// Every byte followed by every byte, through a SIMD backend's own lanes: `lanes(text, 0)`
    /// classifies `text[0..16]`, each byte with the one after it.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    fn lanes_match_the_scalar_predicates(lanes: impl Fn(&[u8], usize) -> (u16, u16)) {
        for b in 0..=255u8 {
            for group in (0..=255u8).collect::<Vec<_>>().chunks(8) {
                // `b n0 b n1 .. b n7 b`: lane 2k is (b, n_k), lane 2k + 1 is (n_k, b).
                let mut text: Vec<u8> = group.iter().flat_map(|&n| [b, n]).collect();
                text.extend([b, b'\n']);
                let (marks, ends) = lanes(&text, 0);
                for lane in 0..16 {
                    let (byte, after) = (text[lane], text[lane + 1]);
                    let at = |bits: u16| bits >> lane & 1 != 0;
                    assert_eq!(at(marks), is_mark(byte, after), "mark {byte:#x} {after:#x}");
                    assert_eq!(
                        at(ends),
                        may_end_empty(byte, after),
                        "end {byte:#x} {after:#x}"
                    );
                }
            }
        }
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn simd_lanes_match_the_scalar_predicates_5429() {
        lanes_match_the_scalar_predicates(neon::lanes);
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    #[allow(unsafe_code)] // calls the SSSE3 scan once SSSE3 is detected
    fn simd_lanes_match_the_scalar_predicates_5429() {
        if crate::util::simd::note_simd_skip_unless(ssse3::available(), "ssse3") {
            // SAFETY: SSSE3 was just detected.
            lanes_match_the_scalar_predicates(|text, at| unsafe { ssse3::lanes(text, at) });
        }
    }

    #[test]
    fn a_text_may_hold_presentation_only_where_it_can_5429() {
        for plain in [
            &b"a: 1\nb:\n  - x\n  - null\n"[..],
            b"a:\n- x\n- y\n",
            b"- a: 1\n  b:\n    c: 2\n- d: x\n",
            b"-\n  a: 1\n",
            b"key: New value and true\n",
            b"",
        ] {
            assert!(!may_hold_presentation(plain), "{plain:?}");
        }
        for marked in [
            &b"a: 1 # c"[..],
            b"a: 'x'",
            b"a: \"x\"",
            b"a: [1]",
            b"a: {b: 1}",
            b"y: }",
            b"1]",
            b"a: |\n  x\n",
            b"a: >\n  x\n",
            b"a: &x 1",
            b"b: *x",
            b"a: !!str 1",
            b"a: ~",
            b"a: Null",
            b"a: NULL",
            b"a: True",
            b"a: TRUE",
            b"a: False",
            b"a: FALSE",
            b"? a\n: 1\n",
            b"<<:\n  a: 1\n",
            b"---\na: 1\n",
            // Empty values: at the end, before a sibling, an item at the key's column under a
            // dash, a lone dash, and a key followed by a shallower line.
            b"a:\n",
            b"a:   \r\nb: 1\n",
            b"- a:\n  b: 1\n",
            b"-\n- x\n",
            b"a:\n  b:\nc: 1\n",
            b"a: 1\nb:",
        ] {
            assert!(may_hold_presentation(marked), "{marked:?}");
        }
        // A mark anywhere in a long text, in a block or its remainder, and a `True` across the
        // boundary between two blocks.
        let plain = "key: New value\n".repeat(40);
        assert!(!may_hold_presentation(plain.as_bytes()));
        for at in [0, 63, 64, 65, plain.len() - 1] {
            let mut marked = plain.clone().into_bytes();
            marked[at] = b'#';
            assert!(may_hold_presentation(&marked), "# at {at}");
        }
        for at in 58..66 {
            let mut marked = plain.clone().into_bytes();
            marked[at..at + 4].copy_from_slice(b"True");
            assert!(may_hold_presentation(&marked), "True at {at}");
        }
    }

    #[test]
    fn a_stamp_resolves_only_under_its_own_gate_5429() {
        assert!(!is_open());
        assert_eq!(stamp(7, 3), None);
        let outer = enter(7);
        assert!(is_open());
        assert!(!stamped());
        // Another document's cursor is not stamped.
        assert_eq!(stamp(8, 3), None);
        let src = stamp(7, 3).expect("stamped");
        assert!(stamped());
        assert_eq!(src.bp_position(), 3);
        assert_eq!(resolve(src, 7), Some(3));
        assert_eq!(resolve(src, 8), None);
        {
            // A nested gate is another slot: the outer stamp does not resolve under it.
            let _inner = enter(7);
            assert!(!stamped());
            assert_eq!(resolve(src, 7), None);
        }
        assert!(stamped());
        assert_eq!(resolve(src, 7), Some(3));
        drop(outer);
        assert!(!is_open());
        assert_eq!(resolve(src, 7), None);
    }

    #[test]
    fn scalar_plain_state_respects_gate_token_and_nesting_8992() {
        assert_eq!(scalar_plain_state(7), 3);
        set_document_plain_state(7, true);
        assert_eq!(scalar_plain_state(7), 3);
        let outer = enter(7);
        assert_eq!(scalar_plain_state(7), 0);
        assert_eq!(count_scalar_presentation_check(), 1);
        set_document_plain_state(8, true);
        assert_eq!(scalar_plain_state(7), 0);
        assert_eq!(scalar_plain_state(8), 3);
        set_document_plain_state(7, true);
        assert_eq!(scalar_plain_state(7), 1);
        set_document_plain_state(7, false);
        assert_eq!(scalar_plain_state(7), 2);
        {
            let _nested = enter_documents(vec![true]).expect("eval-all gate");
            assert_eq!(scalar_plain_state(7), 3);
            set_document_plain_state(7, true);
            assert_eq!(scalar_plain_state(7), 3);
            assert_eq!(count_scalar_presentation_check(), 1);
        }
        assert_eq!(scalar_plain_state(7), 2);
        assert_eq!(count_scalar_presentation_check(), 2);
        drop(outer);
        assert_eq!(scalar_plain_state(7), 3);
    }

    #[test]
    fn merged_stamps_isolate_gates_6933() {
        let dummy = SrcRef::at(0, 1).unwrap();
        assert_eq!(stamp_merged(dummy, None, 3), None);
        assert_eq!(resolve_merged(dummy, 7), None);
        let outer = enter(7);
        let left = stamp(7, 3).unwrap();
        let m_outer = stamp_merged(left, None, 3).unwrap();
        assert_eq!(resolve(m_outer, 7), None);
        assert_eq!(resolve_merged(m_outer, 7), Some((left, None, 3)));
        assert_eq!(resolve_merged(m_outer, 8), None);
        let m_inner = {
            let _inner = enter(7);
            assert_eq!(resolve_merged(m_outer, 7), None);
            let inner_l = stamp(7, 5).unwrap();
            let m = stamp_merged(inner_l, None, 5).unwrap();
            assert_eq!(resolve_merged(m, 7), Some((inner_l, None, 5)));
            m
        };
        assert_eq!(resolve_merged(m_inner, 7), None);
        assert_eq!(resolve_merged(m_outer, 7), Some((left, None, 3)));
        {
            let _ea = enter_documents(vec![true]).unwrap();
            assert_eq!(stamp_merged(left, None, 3), None);
            assert_eq!(resolve_merged(m_outer, 7), None);
        }
        drop(outer);
        assert_eq!(resolve_merged(m_outer, 7), None);
    }
}
