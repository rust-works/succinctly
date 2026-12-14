#![allow(unsafe_code)] // the per-block masks are SIMD intrinsics behind target features
//! The branch-free Standard Cursor kernel the x86_64 AVX2 and SSE2 builders share.
//!
//! [`build_semi_index_standard`] runs [`STEP_TABLE`] over the input, one load and
//! one shift per byte with no branch on the input, and stores each 32-byte block's
//! fields. It leaves only two questions per block to the instruction set, through
//! [`BlockMasks`]: which bytes are `"` or `\` (a run of blocks that starts inside a
//! string and holds neither is skipped), and bits 7, 6 and 5 of the 32 stored
//! fields, as the block's IB, BP-open and BP-close masks. Everything else is this
//! one definition, so the two kernels cannot drift apart (#7299 introduced the step
//! for AVX2; #7305 moved SSE2 onto it).

use alloc::vec::Vec;

use crate::json::standard::{SemiIndex, State, STATES, STEP_CLOSE, STEP_IB, STEP_OPEN, STEP_TABLE};
use crate::json::BitWriter;

/// The two per-block questions [`build_semi_index_standard`] leaves to the
/// instruction set.
#[cfg(any(target_arch = "x86_64", test))]
pub(super) trait BlockMasks {
    /// Bit `i` is set when `block[i]` is `"` or `\`.
    ///
    /// # Safety
    ///
    /// The implementation's target features must be available.
    unsafe fn specials(block: &[u8; 32]) -> u32;

    /// Bit 7, bit 6 and bit 5 of each `fields[i]`, as bit `i` of three masks:
    /// `[IB, BP open, BP close]`.
    ///
    /// # Safety
    ///
    /// The implementation's target features must be available.
    unsafe fn phi_masks(fields: &[u8; 32]) -> [u32; 3];
}

/// The BP bits four bytes emit, indexed by their open bits (low nibble) and close
/// bits (high nibble): the bits in the low byte, their count in the high byte.
///
/// A byte with both bits writes `10` (open, then close), so only open bits are ever
/// set and a close only advances the count.
static BP_NIBBLE: [u16; 256] = build_bp_nibble();

const fn build_bp_nibble() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut idx = 0;
    while idx < 256 {
        let (open, close) = (idx & 0xF, idx >> 4);
        let (mut bits, mut len) = (0u16, 0u16);
        let mut i = 0;
        while i < 4 {
            if (open >> i) & 1 != 0 {
                bits |= 1 << len;
                len += 1;
            }
            if (close >> i) & 1 != 0 {
                len += 1;
            }
            i += 1;
        }
        table[idx] = bits | len << 8;
        idx += 1;
    }
    table
}

/// A block's BP bits and their count from its open and close masks, byte by byte
/// in input order, an open before a close on the same byte. At most two bits per
/// byte, so 32 bytes fill at most one word.
///
/// Reduces the 8 nibble lookups in a 3-level binary tree (4 independent pairs ->
/// 2 byte pairs -> 1 word) so out-of-order pipelines overlap shifts and additions.
#[inline(always)]
pub(super) fn compact_bp(opens: u32, closes: u32) -> (u64, u32) {
    let e0 = BP_NIBBLE[((opens & 0xF) | ((closes & 0xF) << 4)) as usize];
    let e1 = BP_NIBBLE[(((opens >> 4) & 0xF) | (((closes >> 4) & 0xF) << 4)) as usize];
    let e2 = BP_NIBBLE[(((opens >> 8) & 0xF) | (((closes >> 8) & 0xF) << 4)) as usize];
    let e3 = BP_NIBBLE[(((opens >> 12) & 0xF) | (((closes >> 12) & 0xF) << 4)) as usize];
    let e4 = BP_NIBBLE[(((opens >> 16) & 0xF) | (((closes >> 16) & 0xF) << 4)) as usize];
    let e5 = BP_NIBBLE[(((opens >> 20) & 0xF) | (((closes >> 20) & 0xF) << 4)) as usize];
    let e6 = BP_NIBBLE[(((opens >> 24) & 0xF) | (((closes >> 24) & 0xF) << 4)) as usize];
    let e7 = BP_NIBBLE[(((opens >> 28) & 0xF) | (((closes >> 28) & 0xF) << 4)) as usize];

    let l0 = u32::from(e0 >> 8);
    let b01 = u64::from(e0 & 0xFF) | (u64::from(e1 & 0xFF) << l0);
    let l01 = l0 + u32::from(e1 >> 8);

    let l2 = u32::from(e2 >> 8);
    let b23 = u64::from(e2 & 0xFF) | (u64::from(e3 & 0xFF) << l2);
    let l23 = l2 + u32::from(e3 >> 8);

    let l4 = u32::from(e4 >> 8);
    let b45 = u64::from(e4 & 0xFF) | (u64::from(e5 & 0xFF) << l4);
    let l45 = l4 + u32::from(e5 >> 8);

    let l6 = u32::from(e6 >> 8);
    let b67 = u64::from(e6 & 0xFF) | (u64::from(e7 & 0xFF) << l6);
    let l67 = l6 + u32::from(e7 >> 8);

    let b03 = b01 | (b23 << l01);
    let l03 = l01 + l23;

    let b47 = b45 | (b67 << l45);
    let l47 = l45 + l67;

    (b03 | (b47 << l03), l03 + l47)
}

/// Low five bits of a [`STEP_TABLE`] field when the state is `InString`.
#[cfg(any(target_arch = "x86_64", test))]
const IN_STRING_SHIFT: u32 = 8 * State::InString as u32;

/// The `b`-th 32-byte block of `json`.
///
/// # Safety
///
/// `32 * (b + 1) <= json.len()`.
#[cfg(any(target_arch = "x86_64", test))]
#[inline(always)]
unsafe fn block_at(json: &[u8], b: usize) -> &[u8; 32] {
    debug_assert!(32 * (b + 1) <= json.len());
    // SAFETY: the caller keeps the 32 bytes inside `json`, and `[u8; 32]` has the
    // alignment of `u8`.
    unsafe { &*json.as_ptr().add(32 * b).cast::<[u8; 32]>() }
}

/// Build a Standard Cursor semi-index, asking `M` the per-block questions.
///
/// Inlined into each instruction set's `#[target_feature]` entry point, so `M`'s
/// methods inline into a function that has their features.
///
/// # Safety
///
/// `M`'s target features must be available.
#[cfg(any(target_arch = "x86_64", test))]
#[inline(always)]
pub(super) unsafe fn build_semi_index_standard<M: BlockMasks>(json: &[u8]) -> SemiIndex {
    let word_capacity = json.len().div_ceil(64);
    let mut ib = BitWriter::with_capacity(word_capacity);
    let mut bp = BitWriter::with_capacity(word_capacity);
    // The last step's field; its low five bits are `8 * state index`.
    let mut field: u32 = 0;
    let mut fields = [0u8; 32];

    let blocks = json.len() / 32;
    let mut b = 0;
    while b < blocks {
        // SAFETY: `b < blocks`, so the block lies inside `json`.
        let block = unsafe { block_at(json, b) };
        b += 1;
        // SAFETY: the caller guarantees `M`'s features.
        if field & 0x1F == IN_STRING_SHIFT && unsafe { M::specials(block) } == 0 {
            // This block and every following one with no quote or backslash stay
            // in the string: IB 0 and no BP for the whole run, written at once.
            let run_start = b - 1;
            // SAFETY: as above, for `b < blocks`.
            while b < blocks && unsafe { M::specials(block_at(json, b)) } == 0 {
                b += 1;
            }
            ib.write_zeros(32 * (b - run_start));
            continue;
        }
        for (slot, &c) in fields.iter_mut().zip(block) {
            field = STEP_TABLE[c as usize].wrapping_shr(field);
            *slot = field as u8;
        }
        // SAFETY: the caller guarantees `M`'s features.
        let [ib_bits, opens, closes] = unsafe { M::phi_masks(&fields) };
        let (bp_bits, bp_len) = compact_bp(opens, closes);
        ib.write_bits(u64::from(ib_bits), 32);
        bp.write_bits(bp_bits, bp_len as usize);
    }

    // Fewer than 32 bytes left: step them one at a time.
    for &c in &json[32 * blocks..] {
        field = STEP_TABLE[c as usize].wrapping_shr(field);
        ib.write_bit((field >> STEP_IB) & 1 != 0);
        if (field >> STEP_OPEN) & 1 != 0 {
            bp.write_1();
        }
        if (field >> STEP_CLOSE) & 1 != 0 {
            bp.write_0();
        }
    }

    SemiIndex {
        state: STATES[((field >> 3) & 3) as usize],
        ib: ib.finish(),
        bp: bp.finish(),
    }
}

/// Low-nibble lookup table for 64-byte branch-free Standard Cursor classification.
///
/// Each byte's class mask is `CLASSIFY_LO[b & 0x0F] & CLASSIFY_HI[b >> 4]`:
/// - bit 0 (`0x01`): `"` (`0x22`)
/// - bit 1 (`0x02`): `\` (`0x5C`)
/// - bit 2 (`0x04`): `{`, `[` (`0x5B`, `0x7B`)
/// - bit 3 (`0x08`): `}`, `]` (`0x5D`, `0x7D`)
/// - bit 4 (`0x10`): `0`..=`9` (`0x30`..=`0x39`)
/// - bit 5 (`0x20`): `+`, `-`, `.` (`0x2B`, `0x2D`, `0x2E`)
/// - bit 6 (`0x40`): `A`..=`O`, `a`..=`o` (`0x41`..=`0x4F`, `0x61`..=`0x6F`)
/// - bit 7 (`0x80`): `P`..=`Z`, `p`..=`z` (`0x50`..=`0x5A`, `0x70`..=`0x7A`)
///
/// Bits 4..=7 (`0xF0`) partition `is_value_char` with zero overlap or false positives.
pub(super) const CLASSIFY_LO: [u8; 16] = [
    0x10 | 0x80,               // 0: digit(0), P/p
    0x10 | 0x40 | 0x80,        // 1: digit(1), A/a, Q/q
    0x01 | 0x10 | 0x40 | 0x80, // 2: quote("), digit(2), B/b, R/r
    0x10 | 0x40 | 0x80,        // 3: digit(3), C/c, S/s
    0x10 | 0x40 | 0x80,        // 4: digit(4), D/d, T/t
    0x10 | 0x40 | 0x80,        // 5: digit(5), E/e, U/u
    0x10 | 0x40 | 0x80,        // 6: digit(6), F/f, V/v
    0x10 | 0x40 | 0x80,        // 7: digit(7), G/g, W/w
    0x10 | 0x40 | 0x80,        // 8: digit(8), H/h, X/x
    0x10 | 0x40 | 0x80,        // 9: digit(9), I/i, Y/y
    0x40 | 0x80,               // A: J/j, Z/z
    0x04 | 0x20 | 0x40,        // B: open({/[), '+', K/k
    0x02 | 0x40,               // C: backslash(\), L/l
    0x08 | 0x20 | 0x40,        // D: close(}/]), '-', M/m
    0x20 | 0x40,               // E: '.', N/n
    0x40,                      // F: O/o
];

/// High-nibble lookup table paired with [`CLASSIFY_LO`].
pub(super) const CLASSIFY_HI: [u8; 16] = [
    0x00,                      // 0x00..0x0F
    0x00,                      // 0x10..0x1F
    0x01 | 0x20,               // 0x20..0x2F: quote("), +, -, .
    0x10,                      // 0x30..0x3F: 0..9
    0x40,                      // 0x40..0x4F: A..O
    0x02 | 0x04 | 0x08 | 0x80, // 0x50..0x5F: P..Z, [, \, ]
    0x40,                      // 0x60..0x6F: a..o
    0x04 | 0x08 | 0x80,        // 0x70..0x7F: p..z, {, }
    0x00,                      // 0x80..0x8F
    0x00,                      // 0x90..0x9F
    0x00,                      // 0xA0..0xAF
    0x00,                      // 0xB0..0xBF
    0x00,                      // 0xC0..0xCF
    0x00,                      // 0xD0..0xDF
    0x00,                      // 0xE0..0xEF
    0x00,                      // 0xF0..0xFF
];

/// 64-byte SIMD primitives for [`build_semi_index_standard_64`].
pub(super) trait Block64Masks {
    /// Returns `true` iff `block` contains no `"` and no `\`.
    ///
    /// # Safety
    ///
    /// The implementation's target features must be available.
    unsafe fn no_specials_64(block: &[u8; 64]) -> bool;

    /// Classify 64 bytes into `[quote, backslash, open, close, value]` bitmasks.
    ///
    /// # Safety
    ///
    /// The implementation's target features must be available.
    unsafe fn classify_64(block: &[u8; 64]) -> [u64; 5];

    /// Prefix XOR over 64 bits (carryless multiply by `!0u64`).
    ///
    /// # Safety
    ///
    /// The implementation's target features must be available.
    #[inline(always)]
    unsafe fn prefix_xor(mut x: u64) -> u64 {
        x ^= x << 1;
        x ^= x << 2;
        x ^= x << 4;
        x ^= x << 8;
        x ^= x << 16;
        x ^= x << 32;
        x
    }

    /// Compact 32 bytes of `(opens, closes)` into `(bp_bits, bp_len)` with all
    /// bits `>= bp_len` guaranteed zero. Defaults to the 3-level tree table
    /// lookup; x86_64 fast-BMI2 overrides with 5-instruction `PDEP`+`PEXT`.
    ///
    /// # Safety
    ///
    /// The implementation's target features must be available.
    #[inline(always)]
    unsafe fn compact_bp_32(opens: u32, closes: u32) -> (u64, u32) {
        compact_bp(opens, closes)
    }
}

/// Output of the fused Stage-1 Standard Cursor builder: the semi-index plus the
/// cumulative IB popcount directory and exact total open count (`== ib_ones`),
/// avoiding two separate post-build popcount passes over `ib` and `bp`.
pub(crate) struct SemiIndexWithRank {
    pub semi: SemiIndex,
    pub ib_rank: Vec<u32>,
    pub total_opens: u64,
}

impl SemiIndexWithRank {
    /// Fallback constructor when Stage-1 ran a non-fused scanner (e.g. SSE2 / SVE2).
    pub(crate) fn from_semi(semi: SemiIndex) -> Self {
        let mut ib_rank = Vec::with_capacity(semi.ib.len() + 1);
        let mut total_opens: u64 = 0;
        ib_rank.push(0);
        for &w in &semi.ib {
            total_opens += u64::from(w.count_ones());
            ib_rank.push(total_opens as u32);
        }
        Self {
            semi,
            ib_rank,
            total_opens,
        }
    }
}

/// The `b`-th 64-byte block of `json`.
///
/// # Safety
///
/// `64 * (b + 1) <= json.len()`.
#[inline(always)]
unsafe fn block_at_64(json: &[u8], b: usize) -> &[u8; 64] {
    debug_assert!(64 * (b + 1) <= json.len());
    // SAFETY: caller keeps the 64 bytes inside `json`, and `[u8; 64]` has alignment 1.
    unsafe { &*json.as_ptr().add(64 * b).cast::<[u8; 64]>() }
}

/// Compact 64 bytes of `(opens, closes)` into `bp`, skipping empty 32-byte halves.
///
/// # Safety
///
/// `M`'s target features must be available.
#[inline(always)]
unsafe fn write_bp_64<M: Block64Masks>(bp: &mut BitWriter, opens: u64, closes: u64) {
    let lo_o = opens as u32;
    let lo_c = closes as u32;
    if (lo_o | lo_c) != 0 {
        let (bits, len) = unsafe { M::compact_bp_32(lo_o, lo_c) };
        bp.write_bits_unmasked(bits, len as usize);
    }
    let hi_o = (opens >> 32) as u32;
    let hi_c = (closes >> 32) as u32;
    if (hi_o | hi_c) != 0 {
        let (bits, len) = unsafe { M::compact_bp_32(hi_o, hi_c) };
        bp.write_bits_unmasked(bits, len as usize);
    }
}

/// Cold `STEP_TABLE` fallback for a 64-byte block containing malformed JSON constructs
/// that diverge from the valid-JSON bit-parallel fast path (a backslash outside a string
/// or a quote immediately following a value character).
#[cold]
#[inline(never)]
fn step_fallback_64(
    block: &[u8; 64],
    prev_in_string: u64,
    prev_in_escape: u64,
    prev_in_value: u64,
    ib_words: &mut Vec<u64>,
    bp: &mut BitWriter,
) -> (u64, u64, u64, u64) {
    let mut field: u32 = if prev_in_escape != 0 {
        8 * State::InEscape as u32
    } else if prev_in_string != 0 {
        8 * State::InString as u32
    } else if prev_in_value != 0 {
        8 * State::InValue as u32
    } else {
        8 * State::InJson as u32
    };
    let mut ib_word = 0u64;
    let mut opens = 0u64;
    let mut closes = 0u64;
    for (i, &c) in block.iter().enumerate() {
        field = STEP_TABLE[c as usize].wrapping_shr(field);
        let bit = 1u64 << i;
        if (field >> STEP_IB) & 1 != 0 {
            ib_word |= bit;
        }
        if (field >> STEP_OPEN) & 1 != 0 {
            opens |= bit;
        }
        if (field >> STEP_CLOSE) & 1 != 0 {
            closes |= bit;
        }
    }
    ib_words.push(ib_word);
    let lo_o = opens as u32;
    let lo_c = closes as u32;
    if (lo_o | lo_c) != 0 {
        let (bits, len) = compact_bp(lo_o, lo_c);
        bp.write_bits_unmasked(bits, len as usize);
    }
    let hi_o = (opens >> 32) as u32;
    let hi_c = (closes >> 32) as u32;
    if (hi_o | hi_c) != 0 {
        let (bits, len) = compact_bp(hi_o, hi_c);
        bp.write_bits_unmasked(bits, len as usize);
    }
    let next = match STATES[((field >> 3) & 3) as usize] {
        State::InJson => (0, 0, 0),
        State::InString => (!0u64, 0, 0),
        State::InEscape => (!0u64, 1, 0),
        State::InValue => (0, 0, 1),
    };
    (next.0, next.1, next.2, ib_word)
}

pub(super) const EVEN_BITS: u64 = 0x5555_5555_5555_5555;
pub(super) const ODD_BITS: u64 = !EVEN_BITS;

/// Build a Standard Cursor semi-index 64 bytes at a time using bit-parallel
/// string/escape/value classification (`Block64Masks`) instead of stepping
/// `STEP_TABLE` serially one byte at a time.
///
/// Exact bit-for-bit match with `build_semi_index_scalar` on all valid and
/// malformed inputs: any 64-byte block containing an outside-string backslash or
/// a quote immediately following a value character falls back to [`step_fallback_64`].
///
/// # Safety
///
/// `M`'s target features must be available.
#[inline(always)]
pub(super) unsafe fn build_semi_index_standard_64<M: Block64Masks>(json: &[u8]) -> SemiIndex {
    unsafe { build_semi_index_standard_64_inner::<M, false>(json).semi }
}

/// Fused variant of [`build_semi_index_standard_64`] that builds `ib_rank` and
/// tracks `total_opens` (`== bp_ones == ib_ones`) in the same pass.
///
/// # Safety
///
/// `M`'s target features must be available.
#[inline(always)]
pub(super) unsafe fn build_semi_index_standard_64_with_rank<M: Block64Masks>(
    json: &[u8],
) -> SemiIndexWithRank {
    unsafe { build_semi_index_standard_64_inner::<M, true>(json) }
}

#[inline(always)]
unsafe fn build_semi_index_standard_64_inner<M: Block64Masks, const WITH_RANK: bool>(
    json: &[u8],
) -> SemiIndexWithRank {
    let word_capacity = json.len().div_ceil(64);
    let mut ib_words: Vec<u64> = Vec::with_capacity(word_capacity);
    let mut ib_rank: Vec<u32> = if WITH_RANK {
        let mut r = Vec::with_capacity(word_capacity + 1);
        r.push(0);
        r
    } else {
        Vec::new()
    };
    let mut total_opens: u64 = 0;
    let mut bp = BitWriter::with_capacity(word_capacity);

    let mut prev_in_string: u64 = 0; // 0 or !0u64 (covers InString and InEscape)
    let mut prev_in_escape: u64 = 0; // 0 or 1
    let mut prev_in_value: u64 = 0; // 0 or 1

    let blocks = json.len() / 64;
    let mut b = 0;
    while b < blocks {
        let block_idx = b;
        // SAFETY: `block_idx < blocks`, so the 64-byte block lies inside `json`.
        let block = unsafe { block_at_64(json, block_idx) };
        b += 1;

        // Fast skip for runs of blocks wholly inside a string with no quotes or backslashes:
        // scan the whole run without writing memory, then bulk-zero `ib_words` once.
        if prev_in_string != 0 && unsafe { M::no_specials_64(block) } {
            prev_in_escape = 0;
            while b < blocks && unsafe { M::no_specials_64(block_at_64(json, b)) } {
                b += 1;
            }
            ib_words.resize(b, 0);
            if WITH_RANK {
                ib_rank.resize(b + 1, total_opens as u32);
            }
            continue;
        }

        // SAFETY: caller guarantees `M`'s target features.
        let [quote, backslash, open, close, val] = unsafe { M::classify_64(block) };

        let (escaped, next_in_escape) = if (backslash | prev_in_escape) == 0 {
            (0u64, 0u64)
        } else {
            let bs = backslash & !prev_in_escape;
            let starts = bs & !(bs << 1);
            let even_starts = starts & EVEN_BITS;
            let even_sum = bs.wrapping_add(even_starts);
            let odd_runs = even_sum & bs;
            let even_runs = bs & !odd_runs;
            let escaped =
                prev_in_escape | ((even_runs << 1) & ODD_BITS) | ((odd_runs << 1) & EVEN_BITS);
            (escaped, odd_runs >> 63)
        };

        let unescaped_quotes = quote & !escaped;
        // SAFETY: caller guarantees `M`'s target features.
        let in_string_after = unsafe { M::prefix_xor(unescaped_quotes) } ^ prev_in_string;
        let inside_before = (in_string_after << 1) | (prev_in_string & 1);
        let string_starts = unescaped_quotes & !inside_before;

        let outside_val = val & !inside_before;
        let prev_was_val = (outside_val << 1) | prev_in_value;

        // Invalid-JSON guard: backslash outside a string, or quote directly after a value char.
        if ((backslash & !inside_before) | (string_starts & prev_was_val)) != 0 {
            let ib_word;
            (prev_in_string, prev_in_escape, prev_in_value, ib_word) = step_fallback_64(
                block,
                prev_in_string,
                prev_in_escape,
                prev_in_value,
                &mut ib_words,
                &mut bp,
            );
            if WITH_RANK {
                total_opens += u64::from(ib_word.count_ones());
                ib_rank.push(total_opens as u32);
            }
            continue;
        }

        let leaves = string_starts | (outside_val & !prev_was_val);
        let opens = (open & !inside_before) | leaves;
        let closes = (close & !inside_before) | leaves;

        // In Standard Cursor, IB is identically equal to BP-open for every byte.
        ib_words.push(opens);
        if WITH_RANK {
            total_opens += u64::from(opens.count_ones());
            ib_rank.push(total_opens as u32);
        }
        unsafe { write_bp_64::<M>(&mut bp, opens, closes) };

        prev_in_string = ((in_string_after as i64) >> 63) as u64;
        prev_in_escape = next_in_escape;
        prev_in_value = outside_val >> 63;
    }

    let mut field: u32 = if prev_in_escape != 0 {
        8 * State::InEscape as u32
    } else if prev_in_string != 0 {
        8 * State::InString as u32
    } else if prev_in_value != 0 {
        8 * State::InValue as u32
    } else {
        8 * State::InJson as u32
    };

    let tail = &json[64 * blocks..];
    if !tail.is_empty() {
        let mut ib_tail = 0u64;
        for (i, &c) in tail.iter().enumerate() {
            field = STEP_TABLE[c as usize].wrapping_shr(field);
            if (field >> STEP_IB) & 1 != 0 {
                ib_tail |= 1u64 << i;
            }
            if (field >> STEP_OPEN) & 1 != 0 {
                bp.write_1();
            }
            if (field >> STEP_CLOSE) & 1 != 0 {
                bp.write_0();
            }
        }
        ib_words.push(ib_tail);
        if WITH_RANK {
            total_opens += u64::from(ib_tail.count_ones());
            ib_rank.push(total_opens as u32);
        }
    }

    SemiIndexWithRank {
        semi: SemiIndex {
            state: STATES[((field >> 3) & 3) as usize],
            ib: ib_words,
            bp: bp.finish(),
        },
        ib_rank,
        total_opens,
    }
}

/// The per-block questions answered a byte at a time, with no SIMD: the reference
/// the x86 implementations are tested against, and the shared kernel's stand-in
/// on targets with neither (so its block logic is tested on aarch64 too).
#[cfg(test)]
pub(super) struct Portable;

#[cfg(test)]
impl BlockMasks for Portable {
    unsafe fn specials(block: &[u8; 32]) -> u32 {
        (0..32).fold(0, |m, i| {
            m | u32::from(block[i] == b'"' || block[i] == b'\\') << i
        })
    }

    unsafe fn phi_masks(fields: &[u8; 32]) -> [u32; 3] {
        let mut masks = [0u32; 3];
        for (i, &f) in fields.iter().enumerate() {
            for (mask, bit) in masks.iter_mut().zip([STEP_IB, STEP_OPEN, STEP_CLOSE]) {
                *mask |= (u32::from(f) >> bit & 1) << i;
            }
        }
        masks
    }
}

/// The differential suite every kernel built on [`build_semi_index_standard`]
/// runs against the scalar state machine: this module's tests run it over
/// [`Portable`] on every target, and the AVX2 and SSE2 tests over their kernels.
#[cfg(test)]
pub(super) mod suite {
    use super::compact_bp;
    use crate::json::standard::{build_semi_index_scalar, SemiIndex, State, STATES};

    type Build = fn(&[u8]) -> SemiIndex;

    /// A prefix that leaves the scalar machine in state `p` (`STATES` index) after
    /// exactly `64 + off` bytes, or (`p == 4`) `off` bytes of whitespace.
    fn prefix(buf: &mut Vec<u8>, p: usize, off: usize) {
        buf.clear();
        match p {
            0 => buf.extend(std::iter::repeat(b' ').take(64 + off)),
            1 => {
                buf.push(b'"');
                buf.extend(std::iter::repeat(b'x').take(63 + off));
            }
            2 => {
                buf.push(b'"');
                buf.extend(std::iter::repeat(b'x').take(62 + off));
                buf.push(b'\\');
            }
            3 => buf.extend(std::iter::repeat(b'1').take(64 + off)),
            _ => buf.extend(std::iter::repeat(b' ').take(off)),
        }
    }

    /// Bytes that take every distinct path through the state machine.
    const ALPHABET: &[u8] = b"{}[]\",: \\a1-.+e\n\x80\x00";

    fn xorshift(s: &mut u64) -> u64 {
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        *s
    }

    /// Deterministic pseudo-random documents weighted at the kernel's edge cases:
    /// backslash runs straddling block edges, strings ending at a block edge, and
    /// quotes every 30-33 bytes.
    fn random_docs(count: usize, mut seed: u64) -> Vec<Vec<u8>> {
        let next = &mut seed;
        (0..count)
            .map(|_| {
                let len = (xorshift(next) % 400) as usize;
                let mut doc = Vec::with_capacity(len + 80);
                while doc.len() < len {
                    match xorshift(next) % 8 {
                        0 => doc.push(b'"'),
                        1 => {
                            let run = (xorshift(next) % 70) as usize;
                            doc.extend(std::iter::repeat(b'\\').take(run));
                        }
                        2 => {
                            let run = (xorshift(next) % 100) as usize;
                            doc.extend(std::iter::repeat(b'x').take(run));
                        }
                        3 => {
                            let target = (xorshift(next) % 32) as usize;
                            while doc.len() % 32 != target {
                                doc.push(b'y');
                            }
                        }
                        4 => {
                            let gap = 30 + (xorshift(next) % 4) as usize;
                            doc.extend(std::iter::repeat(b'z').take(gap));
                            doc.push(b'"');
                        }
                        5 => {
                            let pick = (xorshift(next) % ALPHABET.len() as u64) as usize;
                            doc.push(ALPHABET[pick]);
                        }
                        6 => doc.extend_from_slice(br#"{"k":[1,-2.5e3,true,null],"s":"a\"b"}"#),
                        _ => doc.push(xorshift(next) as u8),
                    }
                }
                doc.truncate(len);
                doc
            })
            .collect()
    }

    fn assert_matches_scalar(build: Build, json: &[u8]) {
        let got = build(json);
        let want = build_semi_index_scalar(json);
        assert_eq!(got.ib, want.ib, "IB for {json:?}");
        assert_eq!(got.bp, want.bp, "BP for {json:?}");
        assert_eq!(got.state, want.state, "state for {json:?}");
    }

    /// Every byte value, after a prefix ending in each state, at every offset in a
    /// block, followed by nothing, a string run, or a run that ends at a quote.
    pub fn every_byte_state_offset(build: Build) {
        let mut buf = Vec::new();
        let suffixes: [&[u8]; 3] = [b"", &[b'x'; 40], b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"  1]"];
        for b in 0..=255u8 {
            for p in 0..5 {
                for off in 0..64 {
                    for suffix in suffixes {
                        prefix(&mut buf, p, off);
                        buf.push(b);
                        buf.extend_from_slice(suffix);
                        assert_matches_scalar(build, &buf);
                    }
                }
            }
        }
    }

    /// Every alphabet byte next to every byte, both orders, after each state, at
    /// the offsets around a block edge.
    pub fn byte_pairs_at_block_edges(build: Build) {
        let mut buf = Vec::new();
        for &a in ALPHABET {
            for b in 0..=255u8 {
                for p in 0..5 {
                    for off in [0, 1, 30, 31, 32, 62, 63] {
                        for pair in [[a, b], [b, a]] {
                            prefix(&mut buf, p, off);
                            buf.extend_from_slice(&pair);
                            assert_matches_scalar(build, &buf);
                        }
                    }
                }
            }
        }
    }

    /// Every string of up to three alphabet bytes, after each state, at the offsets
    /// around a block edge.
    pub fn exhaustive_short_strings(build: Build) {
        let a = ALPHABET.len();
        let mut buf = Vec::new();
        for len in 0..=3u32 {
            for idx in 0..a.pow(len) {
                for p in 0..5 {
                    for off in [0, 29, 31, 32, 63] {
                        prefix(&mut buf, p, off);
                        let mut x = idx;
                        for _ in 0..len {
                            buf.push(ALPHABET[x % a]);
                            x /= a;
                        }
                        assert_matches_scalar(build, &buf);
                    }
                }
            }
        }
    }

    /// Random documents, and a prefix and a suffix of each.
    pub fn random_documents(build: Build) {
        for doc in random_docs(3000, 0x7305_7299) {
            assert_matches_scalar(build, &doc);
            for cut in [doc.len() / 3, doc.len() / 2, doc.len().saturating_sub(1)] {
                assert_matches_scalar(build, &doc[..cut]);
                assert_matches_scalar(build, &doc[cut..]);
            }
        }
    }

    /// The skip applies only in `InString`: a block that starts in `InEscape` and
    /// holds no quote or backslash still escapes its first byte, so the quote that
    /// opens the next block closes the string instead of being escaped.
    pub fn no_skip_in_escape_state(build: Build) {
        let mut json = b"[\"".to_vec();
        json.extend([b'x'; 29]);
        json.push(b'\\'); // byte 31: block 0 ends in InEscape
        json.extend([b'y'; 32]); // block 1: no quote or backslash
        json.extend_from_slice(b"\",1]"); // block 2: closes the string
        assert_matches_scalar(build, &json);
        assert_eq!(build(&json).state, State::InJson);
        assert_eq!(build(&json).bp, vec![0b01011], "[, string, 1, ]");
    }

    /// The last byte of every tail length is stepped: a closing bracket at the end
    /// of 1-31 bytes past the last full block.
    pub fn tail_last_byte(build: Build) {
        for blocks in 0..3 {
            for tail in 1..32 {
                if 32 * blocks + tail < 2 {
                    continue;
                }
                let mut json = vec![b'['];
                json.resize(32 * blocks + tail - 1, b' ');
                json.push(b']');
                assert_matches_scalar(build, &json);
                assert_eq!(build(&json).bp, vec![0b01], "BP for {json:?}");
            }
        }
    }

    /// Opens write `1` and closes `0`, in input order, inside a block and across
    /// its edge.
    pub fn open_close_order(build: Build) {
        for pad in 0..40 {
            let mut json = vec![b' '; pad];
            json.extend_from_slice(b"[{}],[]");
            assert_matches_scalar(build, &json);
            assert_eq!(build(&json).bp, vec![0b01_0011], "BP, pad {pad}");
        }
    }

    /// The state carries across every block edge and comes out right at the end:
    /// each of the four states straddles the edge, in a full block and in the tail.
    pub fn carried_and_final_state(build: Build) {
        let mut buf = Vec::new();
        for (p, &state) in STATES.iter().enumerate() {
            for off in [0, 31, 32] {
                prefix(&mut buf, p, off);
                assert_eq!(build(&buf).state, state, "end state, prefix {p} off {off}");
                assert_matches_scalar(build, &buf);
                for next in *b"\"\\x1 ]" {
                    let mut doc = buf.clone();
                    doc.push(next);
                    doc.extend([b'y'; 40]);
                    assert_matches_scalar(build, &doc);
                }
            }
        }
    }

    /// Every check above, for one kernel.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    pub fn all(build: Build) {
        every_byte_state_offset(build);
        byte_pairs_at_block_edges(build);
        exhaustive_short_strings(build);
        random_documents(build);
        no_skip_in_escape_state(build);
        tail_last_byte(build);
        open_close_order(build);
        carried_and_final_state(build);
    }

    /// `M`'s answers are [`Portable`]'s, on every single-byte block and on random
    /// blocks: the instruction sets agree on the questions the shared kernel asks.
    ///
    /// # Safety
    ///
    /// `M`'s target features must be available.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    pub unsafe fn masks_agree<M: super::BlockMasks>() {
        let mut blocks: Vec<[u8; 32]> = Vec::new();
        for b in 0..=255u8 {
            for i in 0..32 {
                let mut block = [0u8; 32];
                block[i] = b;
                blocks.push(block);
                blocks.push([b; 32]);
            }
        }
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        for _ in 0..20_000 {
            let mut block = [0u8; 32];
            for byte in &mut block {
                *byte = xorshift(&mut seed) as u8;
            }
            blocks.push(block);
        }
        for block in &blocks {
            // SAFETY: the caller guarantees `M`'s features; `Portable` needs none.
            unsafe {
                let portable = <super::Portable as super::BlockMasks>::specials(block);
                assert_eq!(M::specials(block), portable, "{block:?}");
                let portable = <super::Portable as super::BlockMasks>::phi_masks(block);
                assert_eq!(M::phi_masks(block), portable, "{block:?}");
            }
        }
    }

    /// [`compact_bp`] against a bit-at-a-time model.
    pub fn compact_bp_matches_model() {
        assert_eq!(compact_bp(0b1, 0b0), (0b1, 1), "open");
        assert_eq!(compact_bp(0b0, 0b1), (0b0, 1), "close");
        assert_eq!(compact_bp(0b1, 0b1), (0b01, 2), "leaf: open then close");
        assert_eq!(compact_bp(0b01, 0b10), (0b01, 2), "open, then close");
        assert_eq!(compact_bp(0b10, 0b01), (0b10, 2), "close, then open");
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        for _ in 0..20_000 {
            let r = xorshift(&mut seed);
            let (opens, closes) = (r as u32, (r >> 32) as u32);
            let (mut bits, mut len) = (0u64, 0u32);
            for i in 0..32 {
                if opens >> i & 1 != 0 {
                    bits |= 1 << len;
                    len += 1;
                }
                if closes >> i & 1 != 0 {
                    len += 1;
                }
            }
            assert_eq!(
                compact_bp(opens, closes),
                (bits, len),
                "{opens:#x} {closes:#x}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn portable(json: &[u8]) -> SemiIndex {
        // SAFETY: `Portable` needs no target features.
        unsafe { build_semi_index_standard::<Portable>(json) }
    }

    #[test]
    fn test_shared_kernel_every_byte_state_offset() {
        suite::every_byte_state_offset(portable);
    }

    #[test]
    fn test_shared_kernel_byte_pairs_at_block_edges() {
        suite::byte_pairs_at_block_edges(portable);
    }

    #[test]
    fn test_shared_kernel_exhaustive_short_strings() {
        suite::exhaustive_short_strings(portable);
    }

    #[test]
    fn test_shared_kernel_random_documents() {
        suite::random_documents(portable);
    }

    #[test]
    fn test_shared_kernel_no_skip_in_escape_state() {
        suite::no_skip_in_escape_state(portable);
    }

    #[test]
    fn test_shared_kernel_tail_last_byte() {
        suite::tail_last_byte(portable);
    }

    #[test]
    fn test_shared_kernel_open_close_order() {
        suite::open_close_order(portable);
    }

    #[test]
    fn test_shared_kernel_carried_and_final_state() {
        suite::carried_and_final_state(portable);
    }

    #[test]
    fn test_compact_bp_matches_model() {
        suite::compact_bp_matches_model();
    }

    struct Portable64;

    impl Block64Masks for Portable64 {
        unsafe fn no_specials_64(block: &[u8; 64]) -> bool {
            block.iter().all(|&b| b != b'"' && b != b'\\')
        }

        unsafe fn classify_64(block: &[u8; 64]) -> [u64; 5] {
            let mut masks = [0u64; 5];
            for (i, &b) in block.iter().enumerate() {
                let bit = 1u64 << i;
                if b == b'"' {
                    masks[0] |= bit;
                } else if b == b'\\' {
                    masks[1] |= bit;
                } else if matches!(b, b'{' | b'[') {
                    masks[2] |= bit;
                } else if matches!(b, b'}' | b']') {
                    masks[3] |= bit;
                } else if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+') {
                    masks[4] |= bit;
                }
            }
            masks
        }
    }

    fn portable_64(json: &[u8]) -> SemiIndex {
        // SAFETY: `Portable64` needs no target features.
        unsafe { build_semi_index_standard_64::<Portable64>(json) }
    }

    #[test]
    fn test_classify_nibble_tables_exact_all_256_bytes() {
        for b in 0..=255u8 {
            let k = CLASSIFY_LO[(b & 0x0F) as usize] & CLASSIFY_HI[(b >> 4) as usize];
            assert_eq!(k & 0x01 != 0, b == b'"', "quote mismatch for 0x{b:02X}");
            assert_eq!(k & 0x02 != 0, b == b'\\', "bs mismatch for 0x{b:02X}");
            assert_eq!(
                k & 0x04 != 0,
                matches!(b, b'{' | b'['),
                "open mismatch for 0x{b:02X}"
            );
            assert_eq!(
                k & 0x08 != 0,
                matches!(b, b'}' | b']'),
                "close mismatch for 0x{b:02X}"
            );
            let want_val = b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+');
            assert_eq!(k & 0xF0 != 0, want_val, "val mismatch for 0x{b:02X}");
        }
    }

    #[test]
    fn test_shared_kernel_64_matches_scalar_suite() {
        suite::every_byte_state_offset(portable_64);
        suite::byte_pairs_at_block_edges(portable_64);
        suite::exhaustive_short_strings(portable_64);
        suite::random_documents(portable_64);
        suite::no_skip_in_escape_state(portable_64);
        suite::tail_last_byte(portable_64);
        suite::open_close_order(portable_64);
        suite::carried_and_final_state(portable_64);
    }
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(super) unsafe fn assert_masks_64_agree<M: Block64Masks>() {
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let check = |block: &[u8; 64]| {
        let mut want = [0u64; 5];
        for (i, &b) in block.iter().enumerate() {
            let bit = 1u64 << i;
            if b == b'"' {
                want[0] |= bit;
            } else if b == b'\\' {
                want[1] |= bit;
            } else if matches!(b, b'{' | b'[') {
                want[2] |= bit;
            } else if matches!(b, b'}' | b']') {
                want[3] |= bit;
            } else if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+') {
                want[4] |= bit;
            }
        }
        let want_no_specials = (want[0] | want[1]) == 0;
        // SAFETY: caller guarantees `M`'s target features.
        unsafe {
            assert_eq!(M::no_specials_64(block), want_no_specials, "{block:?}");
            assert_eq!(M::classify_64(block), want, "{block:?}");
        }
    };
    for b in 0..=255u8 {
        check(&[b; 64]);
        let mut one = [b' '; 64];
        one[usize::from(b) % 64] = b;
        check(&one);
    }
    for _ in 0..4_000 {
        let mut block = [0u8; 64];
        for byte in &mut block {
            *byte = next() as u8;
        }
        check(&block);
    }
    for _ in 0..1_000 {
        let x = next();
        let mut want = x;
        want ^= want << 1;
        want ^= want << 2;
        want ^= want << 4;
        want ^= want << 8;
        want ^= want << 16;
        want ^= want << 32;
        // SAFETY: caller guarantees `M`'s target features.
        assert_eq!(unsafe { M::prefix_xor(x) }, want, "prefix_xor({x:#x})");
    }
}
