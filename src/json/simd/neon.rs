#![allow(unsafe_code)] // ARM64 NEON SIMD intrinsics
//! NEON-accelerated JSON semi-indexing for ARM64.
//!
//! Processes 16 bytes at a time using ARM NEON SIMD instructions.
//!
//! Uses nibble-based lookup tables (simdjson technique) for efficient
//! character classification with just 2 table lookups + 1 AND per chunk.

use core::arch::aarch64::*;

#[cfg(test)]
use super::step::BlockMasks;
use super::step::{Block64Masks, CLASSIFY_HI, CLASSIFY_LO};
use crate::json::simple::{SemiIndex as SimpleSemiIndex, State as SimpleState};
use crate::json::standard::SemiIndex;
#[cfg(test)]
use crate::json::standard::{STEP_CLOSE, STEP_IB, STEP_OPEN};
use crate::json::BitWriter;

// Nibble lookup tables for character classification.
//
// A byte's class is `lo_table[byte & 0x0F] & hi_table[byte >> 4]`, so each bit
// plane matches exactly the Cartesian product {lo nibbles} x {hi nibbles} it is
// set for in the two tables. A bit plane therefore encodes a byte set exactly
// only if that set IS such a product; byte sets that aren't (like {, :}) need
// one bit plane per product, or the classifier accepts extra bytes and the
// index diverges from the scalar/x86 backends on invalid JSON (#186).
//
//   Bit 0: opens ({ [)      = {B} x {5,7}
//   Bit 1: closes (} ])     = {D} x {5,7}
//   Bit 2: comma (,)        = {C} x {2}
//   Bit 3: quote (")        = {2} x {2}
//   Bit 4: backslash (\)    = {C} x {5}
//   Bit 5: colon (:)        = {A} x {3}

/// Low nibble lookup table (indexed by byte & 0x0F)
const LO_NIBBLE_TABLE: [u8; 16] = [
    0x00, // 0
    0x00, // 1
    0x08, // 2: quote (") has lo=2
    0x00, // 3
    0x00, // 4
    0x00, // 5
    0x00, // 6
    0x00, // 7
    0x00, // 8
    0x00, // 9
    0x20, // A: colon (:) has lo=A (bit 5)
    0x01, // B: opens ({ [) have lo=B
    0x14, // C: comma (,) has lo=C (bit 2), backslash (\) has lo=C (bit 4)
    0x02, // D: closes (} ]) have lo=D
    0x00, // E
    0x00, // F
];

/// High nibble lookup table (indexed by byte >> 4)
const HI_NIBBLE_TABLE: [u8; 16] = [
    0x00, // 0
    0x00, // 1
    0x0C, // 2: comma (,) and quote (") have hi=2 (bits 2,3)
    0x20, // 3: colon (:) has hi=3 (bit 5)
    0x00, // 4
    0x13, // 5: [ ] \ have hi=5 (bits 0,1,4)
    0x00, // 6
    0x03, // 7: { } have hi=7 (bits 0,1)
    0x00, // 8
    0x00, // 9
    0x00, // A
    0x00, // B
    0x00, // C
    0x00, // D
    0x00, // E
    0x00, // F
];

// Classification result bit flags
const FLAG_OPEN: u8 = 0x01;
const FLAG_CLOSE: u8 = 0x02;
const FLAG_COMMA: u8 = 0x04;
const FLAG_QUOTE: u8 = 0x08;
const FLAG_BACKSLASH: u8 = 0x10;
const FLAG_COLON: u8 = 0x20;
// Comma and colon need separate bit planes: a shared plane would match the
// full product {A,C} x {2,3}, wrongly including '*' (0x2A) and '<' (0x3C).
const DELIM_MASK: u8 = FLAG_COMMA | FLAG_COLON;

/// Bit weights for packing 16 byte masks (`0x00`/`0xFF`) into two mask bytes
/// via three pairwise-add (`vpaddq_u8`) reductions.
const BIT_WEIGHTS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

/// Pack two 16-byte `0x00`/`0xFF` comparison vectors into a single 32-bit mask
/// where bit `i` is set iff byte `i` of `(lo, hi)` is `0xFF`.
#[cfg(test)]
#[inline]
#[target_feature(enable = "neon")]
unsafe fn neon_movemask_32(lo: uint8x16_t, hi: uint8x16_t) -> u32 {
    unsafe {
        let weights = vld1q_u8(BIT_WEIGHTS.as_ptr());
        let m_lo = vandq_u8(lo, weights);
        let m_hi = vandq_u8(hi, weights);
        let p0 = vpaddq_u8(m_lo, m_hi);
        let p1 = vpaddq_u8(p0, p0);
        let p2 = vpaddq_u8(p1, p1);
        vgetq_lane_u32::<0>(vreinterpretq_u32_u8(p2))
    }
}

/// The NEON answers to the shared branch-free kernel's per-block questions
/// (`json::simd::step`): quote/backslash skip detection and packed extraction
/// of bits 7, 6, and 5 (`[IB, BP open, BP close]`) from 32 stored step fields.
#[cfg(test)]
struct Neon;

#[cfg(test)]
impl BlockMasks for Neon {
    #[inline]
    #[target_feature(enable = "neon")]
    unsafe fn specials(block: &[u8; 32]) -> u32 {
        unsafe {
            let v_quote = vdupq_n_u8(b'"');
            let v_backslash = vdupq_n_u8(b'\\');
            let lo = vld1q_u8(block.as_ptr());
            let hi = vld1q_u8(block.as_ptr().add(16));
            let sp_lo = vorrq_u8(vceqq_u8(lo, v_quote), vceqq_u8(lo, v_backslash));
            let sp_hi = vorrq_u8(vceqq_u8(hi, v_quote), vceqq_u8(hi, v_backslash));
            neon_movemask_32(sp_lo, sp_hi)
        }
    }

    #[inline]
    #[target_feature(enable = "neon")]
    unsafe fn phi_masks(fields: &[u8; 32]) -> [u32; 3] {
        unsafe {
            let f_lo = vld1q_u8(fields.as_ptr());
            let f_hi = vld1q_u8(fields.as_ptr().add(16));
            let weights = vld1q_u8(BIT_WEIGHTS.as_ptr());

            let bit_ib = vdupq_n_u8(1u8 << STEP_IB);
            let bit_open = vdupq_n_u8(1u8 << STEP_OPEN);
            let bit_close = vdupq_n_u8(1u8 << STEP_CLOSE);

            let ib_lo = vandq_u8(vtstq_u8(f_lo, bit_ib), weights);
            let ib_hi = vandq_u8(vtstq_u8(f_hi, bit_ib), weights);
            let op_lo = vandq_u8(vtstq_u8(f_lo, bit_open), weights);
            let op_hi = vandq_u8(vtstq_u8(f_hi, bit_open), weights);
            let cl_lo = vandq_u8(vtstq_u8(f_lo, bit_close), weights);
            let cl_hi = vandq_u8(vtstq_u8(f_hi, bit_close), weights);

            // Reduce all three 32-byte masks together into three u32 lanes of one register.
            let p_ib = vpaddq_u8(ib_lo, ib_hi);
            let p_op = vpaddq_u8(op_lo, op_hi);
            let p_cl = vpaddq_u8(cl_lo, cl_hi);
            let q_ib_op = vpaddq_u8(p_ib, p_op);
            let q_cl = vpaddq_u8(p_cl, p_cl);
            let packed = vreinterpretq_u32_u8(vpaddq_u8(q_ib_op, q_cl));

            [
                vgetq_lane_u32::<0>(packed),
                vgetq_lane_u32::<1>(packed),
                vgetq_lane_u32::<2>(packed),
            ]
        }
    }
}

/// Pack two 4-chunk 16-byte `0x00`/`0xFF` masks into a pair of 64-bit masks `(mask_a, mask_b)`
/// using paired `vpaddq_u8` reductions (7 instructions per pair after masking with `weights`).
#[inline]
#[target_feature(enable = "neon")]
unsafe fn neon_pack_pair_64(a: [uint8x16_t; 4], b: [uint8x16_t; 4]) -> (u64, u64) {
    let ap0 = vpaddq_u8(a[0], a[1]);
    let ap1 = vpaddq_u8(a[2], a[3]);
    let ap2 = vpaddq_u8(ap0, ap1);
    let bp0 = vpaddq_u8(b[0], b[1]);
    let bp1 = vpaddq_u8(b[2], b[3]);
    let bp2 = vpaddq_u8(bp0, bp1);
    let both = vreinterpretq_u64_u8(vpaddq_u8(ap2, bp2));
    (vgetq_lane_u64::<0>(both), vgetq_lane_u64::<1>(both))
}

/// 64-byte NEON bit-parallel character classifier for [`super::step::build_semi_index_standard_64`].
struct Neon64;

impl Block64Masks for Neon64 {
    #[inline]
    #[target_feature(enable = "neon")]
    unsafe fn no_specials_64(block: &[u8; 64]) -> bool {
        unsafe {
            let v_quote = vdupq_n_u8(b'"');
            let v_bs = vdupq_n_u8(b'\\');
            let ptr = block.as_ptr();
            let c0 = vld1q_u8(ptr);
            let c1 = vld1q_u8(ptr.add(16));
            let c2 = vld1q_u8(ptr.add(32));
            let c3 = vld1q_u8(ptr.add(48));
            let s0 = vorrq_u8(vceqq_u8(c0, v_quote), vceqq_u8(c0, v_bs));
            let s1 = vorrq_u8(vceqq_u8(c1, v_quote), vceqq_u8(c1, v_bs));
            let s2 = vorrq_u8(vceqq_u8(c2, v_quote), vceqq_u8(c2, v_bs));
            let s3 = vorrq_u8(vceqq_u8(c3, v_quote), vceqq_u8(c3, v_bs));
            let any = vorrq_u8(vorrq_u8(s0, s1), vorrq_u8(s2, s3));
            vmaxvq_u8(any) == 0
        }
    }

    #[inline]
    #[target_feature(enable = "neon")]
    unsafe fn classify_64(block: &[u8; 64]) -> [u64; 5] {
        unsafe {
            let lo_tbl = vld1q_u8(CLASSIFY_LO.as_ptr());
            let hi_tbl = vld1q_u8(CLASSIFY_HI.as_ptr());
            let mask_0f = vdupq_n_u8(0x0F);
            let weights = vld1q_u8(BIT_WEIGHTS.as_ptr());

            let ptr = block.as_ptr();
            let c0 = vld1q_u8(ptr);
            let c1 = vld1q_u8(ptr.add(16));
            let c2 = vld1q_u8(ptr.add(32));
            let c3 = vld1q_u8(ptr.add(48));

            let k0 = vandq_u8(
                vqtbl1q_u8(lo_tbl, vandq_u8(c0, mask_0f)),
                vqtbl1q_u8(hi_tbl, vshrq_n_u8::<4>(c0)),
            );
            let k1 = vandq_u8(
                vqtbl1q_u8(lo_tbl, vandq_u8(c1, mask_0f)),
                vqtbl1q_u8(hi_tbl, vshrq_n_u8::<4>(c1)),
            );
            let k2 = vandq_u8(
                vqtbl1q_u8(lo_tbl, vandq_u8(c2, mask_0f)),
                vqtbl1q_u8(hi_tbl, vshrq_n_u8::<4>(c2)),
            );
            let k3 = vandq_u8(
                vqtbl1q_u8(lo_tbl, vandq_u8(c3, mask_0f)),
                vqtbl1q_u8(hi_tbl, vshrq_n_u8::<4>(c3)),
            );

            let f_quote = vdupq_n_u8(0x01);
            let f_bs = vdupq_n_u8(0x02);
            let f_open = vdupq_n_u8(0x04);
            let f_close = vdupq_n_u8(0x08);
            let f_val = vdupq_n_u8(0xF0);

            let (quote, backslash) = neon_pack_pair_64(
                [
                    vandq_u8(vtstq_u8(k0, f_quote), weights),
                    vandq_u8(vtstq_u8(k1, f_quote), weights),
                    vandq_u8(vtstq_u8(k2, f_quote), weights),
                    vandq_u8(vtstq_u8(k3, f_quote), weights),
                ],
                [
                    vandq_u8(vtstq_u8(k0, f_bs), weights),
                    vandq_u8(vtstq_u8(k1, f_bs), weights),
                    vandq_u8(vtstq_u8(k2, f_bs), weights),
                    vandq_u8(vtstq_u8(k3, f_bs), weights),
                ],
            );
            let (open, close) = neon_pack_pair_64(
                [
                    vandq_u8(vtstq_u8(k0, f_open), weights),
                    vandq_u8(vtstq_u8(k1, f_open), weights),
                    vandq_u8(vtstq_u8(k2, f_open), weights),
                    vandq_u8(vtstq_u8(k3, f_open), weights),
                ],
                [
                    vandq_u8(vtstq_u8(k0, f_close), weights),
                    vandq_u8(vtstq_u8(k1, f_close), weights),
                    vandq_u8(vtstq_u8(k2, f_close), weights),
                    vandq_u8(vtstq_u8(k3, f_close), weights),
                ],
            );
            let v0 = vandq_u8(vtstq_u8(k0, f_val), weights);
            let v1 = vandq_u8(vtstq_u8(k1, f_val), weights);
            let v2 = vandq_u8(vtstq_u8(k2, f_val), weights);
            let v3 = vandq_u8(vtstq_u8(k3, f_val), weights);
            let vp0 = vpaddq_u8(v0, v1);
            let vp1 = vpaddq_u8(v2, v3);
            let vp2 = vpaddq_u8(vp0, vp1);
            let vp3 = vreinterpretq_u64_u8(vpaddq_u8(vp2, vp2));
            let val = vgetq_lane_u64::<0>(vp3);

            [quote, backslash, open, close, val]
        }
    }
}

/// Build a semi-index from JSON bytes using the 64-byte bit-parallel NEON Standard Cursor kernel.
pub fn build_semi_index_standard(json: &[u8]) -> SemiIndex {
    // SAFETY: NEON is mandatory on aarch64.
    unsafe { build_semi_index_standard_neon(json) }
}

#[target_feature(enable = "neon")]
unsafe fn build_semi_index_standard_neon(json: &[u8]) -> SemiIndex {
    // SAFETY: NEON is enabled by `#[target_feature(enable = "neon")]`.
    unsafe { super::step::build_semi_index_standard_64::<Neon64>(json) }
}

/// Fused Stage-1 + `ib_rank` + `total_opens` NEON Standard Cursor builder.
pub(crate) fn build_semi_index_standard_with_rank(json: &[u8]) -> super::step::SemiIndexWithRank {
    // SAFETY: NEON is mandatory on aarch64.
    unsafe { build_semi_index_standard_with_rank_neon(json) }
}

#[target_feature(enable = "neon")]
unsafe fn build_semi_index_standard_with_rank_neon(json: &[u8]) -> super::step::SemiIndexWithRank {
    // SAFETY: NEON is enabled by `#[target_feature(enable = "neon")]`.
    unsafe { super::step::build_semi_index_standard_64_with_rank::<Neon64>(json) }
}

/// Extract a bitmask from the high bit of each byte in a NEON vector.
/// Returns a u16 where bit i is set if byte i has its high bit set.
///
/// Uses optimized fixed-shift approach that avoids slow variable shifts.
/// The key insight: variable shifts (vshlq_u8 with vector amounts) are slow on M1,
/// while fixed shifts and pairwise adds are fast.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn neon_movemask(v: uint8x16_t) -> u16 {
    // Input: bytes with 0x00 or 0xFF (from comparison results)
    // We need to extract the high bit of each byte into a u16 bitmask.
    //
    // Strategy: Extract to scalar and use multiplication trick.
    // This is fast on M1 due to efficient NEON<->scalar transfer.
    //
    // Step 1: Shift right by 7 to get 0 or 1 in each byte
    let high_bits = vshrq_n_u8::<7>(v);

    // Step 2: Extract the 16 bytes as two u64 values
    let low_u64 = vgetq_lane_u64::<0>(vreinterpretq_u64_u8(high_bits));
    let high_u64 = vgetq_lane_u64::<1>(vreinterpretq_u64_u8(high_bits));

    // Step 3: Pack 8 bytes into 8 bits using multiplication trick
    // Multiply by magic number that positions each byte at the right bit
    // 0x0102040810204080 positions bytes 0-7 at bits 0-7 in the high byte
    const MAGIC: u64 = 0x0102040810204080;

    // Each byte in high_bits is 0 or 1
    // Multiply spreads them to different bit positions
    // The high byte contains all 8 bits packed
    let low_packed = (low_u64.wrapping_mul(MAGIC) >> 56) as u8;
    let high_packed = (high_u64.wrapping_mul(MAGIC) >> 56) as u8;

    (low_packed as u16) | ((high_packed as u16) << 8)
}

/// Character classification results for a 16-byte chunk (simple cursor).
#[derive(Debug, Clone, Copy)]
struct CharClass {
    /// Mask of bytes that are '"'
    quotes: u16,
    /// Mask of bytes that are '\'
    backslashes: u16,
    /// Mask of bytes that are '{' or '['
    opens: u16,
    /// Mask of bytes that are '}' or ']'
    closes: u16,
    /// Mask of bytes that are ',' or ':'
    delims: u16,
}

/// Classify 16 bytes at once using NEON with nibble lookup tables (simple cursor).
///
/// Uses the simdjson technique: split each byte into high/low nibbles,
/// lookup both in precomputed tables, AND the results to get classification.
#[inline]
#[target_feature(enable = "neon")]
unsafe fn classify_chars(chunk: uint8x16_t) -> CharClass {
    unsafe {
        // Load nibble lookup tables into NEON registers
        let lo_table = vld1q_u8(LO_NIBBLE_TABLE.as_ptr());
        let hi_table = vld1q_u8(HI_NIBBLE_TABLE.as_ptr());

        // Split each byte into nibbles
        let lo_nibble = vandq_u8(chunk, vdupq_n_u8(0x0F));
        let hi_nibble = vshrq_n_u8::<4>(chunk);

        // Lookup both nibbles in their respective tables
        let lo_result = vqtbl1q_u8(lo_table, lo_nibble);
        let hi_result = vqtbl1q_u8(hi_table, hi_nibble);

        // AND the results to get final classification
        let classified = vandq_u8(lo_result, hi_result);

        // Extract individual class masks using vtstq_u8 (test bits)
        let opens_vec = vtstq_u8(classified, vdupq_n_u8(FLAG_OPEN));
        let closes_vec = vtstq_u8(classified, vdupq_n_u8(FLAG_CLOSE));
        let delims_vec = vtstq_u8(classified, vdupq_n_u8(DELIM_MASK));
        let quotes_vec = vtstq_u8(classified, vdupq_n_u8(FLAG_QUOTE));
        let backslashes_vec = vtstq_u8(classified, vdupq_n_u8(FLAG_BACKSLASH));

        CharClass {
            quotes: neon_movemask(quotes_vec),
            backslashes: neon_movemask(backslashes_vec),
            opens: neon_movemask(opens_vec),
            closes: neon_movemask(closes_vec),
            delims: neon_movemask(delims_vec),
        }
    }
}

// ============================================================================
// Simple Cursor SIMD Implementation
// ============================================================================

/// Process a 16-byte chunk for simple cursor and update IB/BP writers.
/// Returns the new state after processing all bytes.
///
/// Simple cursor differences from standard:
/// - 3 states: InJson, InString, InEscape (no InValue)
/// - IB marks all structural chars: { } [ ] : ,
/// - BP encoding: { or [ → 11, } or ] → 00, : or , → 01
#[inline]
fn process_chunk_simple(
    class: CharClass,
    mut state: SimpleState,
    ib: &mut BitWriter,
    bp: &mut BitWriter,
    bytes: &[u8],
) -> SimpleState {
    for i in 0..bytes.len().min(16) {
        let bit = 1u16 << i;

        let is_quote = (class.quotes & bit) != 0;
        let is_backslash = (class.backslashes & bit) != 0;
        let is_open = (class.opens & bit) != 0;
        let is_close = (class.closes & bit) != 0;
        let is_delim = (class.delims & bit) != 0;

        match state {
            SimpleState::InJson => {
                if is_open {
                    // { or [: write BP=11, IB=1
                    bp.write_1();
                    bp.write_1();
                    ib.write_1();
                } else if is_close {
                    // } or ]: write BP=00, IB=1
                    bp.write_0();
                    bp.write_0();
                    ib.write_1();
                } else if is_delim {
                    // , or :: write BP=01, IB=1
                    bp.write_0();
                    bp.write_1();
                    ib.write_1();
                } else if is_quote {
                    // Start of string: IB=0, transition to InString
                    ib.write_0();
                    state = SimpleState::InString;
                } else {
                    // Whitespace or other: IB=0
                    ib.write_0();
                }
            }
            SimpleState::InString => {
                // Always IB=0 inside strings
                ib.write_0();
                if is_quote {
                    state = SimpleState::InJson;
                } else if is_backslash {
                    state = SimpleState::InEscape;
                }
            }
            SimpleState::InEscape => {
                // Escaped character: IB=0, return to InString
                ib.write_0();
                state = SimpleState::InString;
            }
        }
    }

    state
}

/// Build a semi-index from JSON bytes using SIMD-accelerated Simple Cursor algorithm.
///
/// Processes 16 bytes at a time using ARM NEON instructions for character
/// classification, then processes the state machine transitions.
pub fn build_semi_index_simple(json: &[u8]) -> SimpleSemiIndex {
    // SAFETY: We check for NEON support at compile time via target_arch
    unsafe { build_semi_index_simple_neon(json) }
}

#[target_feature(enable = "neon")]
unsafe fn build_semi_index_simple_neon(json: &[u8]) -> SimpleSemiIndex {
    unsafe {
        let word_capacity = json.len().div_ceil(64);
        let mut ib = BitWriter::with_capacity(word_capacity);
        let mut bp = BitWriter::with_capacity(word_capacity * 2);
        let mut state = SimpleState::InJson;

        let mut offset = 0;

        // Process 16-byte chunks
        while offset + 16 <= json.len() {
            let chunk = vld1q_u8(json.as_ptr().add(offset));
            let class = classify_chars(chunk);
            state =
                process_chunk_simple(class, state, &mut ib, &mut bp, &json[offset..offset + 16]);
            offset += 16;
        }

        // Process remaining bytes (less than 16)
        if offset < json.len() {
            // Pad with zeros and process
            let mut padded = [0u8; 16];
            let remaining = json.len() - offset;
            padded[..remaining].copy_from_slice(&json[offset..]);

            let chunk = vld1q_u8(padded.as_ptr());
            let class = classify_chars(chunk);
            state = process_chunk_simple(class, state, &mut ib, &mut bp, &json[offset..]);
        }

        SimpleSemiIndex {
            state,
            ib: ib.finish(),
            bp: bp.finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Extract bit at position i from a word vector (LSB-first within each word)
    fn get_bit(words: &[u64], i: usize) -> bool {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        if word_idx < words.len() {
            (words[word_idx] >> bit_idx) & 1 == 1
        } else {
            false
        }
    }

    /// Convert bit vector to string of '0' and '1' for first n bits
    fn bits_to_string(words: &[u64], n: usize) -> String {
        (0..n)
            .map(|i| if get_bit(words, i) { '1' } else { '0' })
            .collect()
    }

    #[test]
    fn test_neon_masks_agree_with_portable() {
        // SAFETY: NEON is mandatory on aarch64.
        unsafe { super::super::step::suite::masks_agree::<Neon>() };
    }

    #[test]
    fn test_neon_standard_matches_scalar_suite() {
        super::super::step::suite::all(build_semi_index_standard);
    }

    /// Each structural bit plane must match its exact byte set for every
    /// byte value; a plane covering a larger nibble product than its class
    /// (e.g. delim matching '*'/'<') diverges the NEON index from all other
    /// backends on invalid JSON (#186).
    #[test]
    fn test_structural_tables_match_exact_byte_sets() {
        for b in 0..=255u8 {
            let classified =
                LO_NIBBLE_TABLE[(b & 0x0F) as usize] & HI_NIBBLE_TABLE[(b >> 4) as usize];
            let cases = [
                (
                    "open",
                    classified & FLAG_OPEN != 0,
                    matches!(b, b'{' | b'['),
                ),
                (
                    "close",
                    classified & FLAG_CLOSE != 0,
                    matches!(b, b'}' | b']'),
                ),
                (
                    "delim",
                    classified & DELIM_MASK != 0,
                    matches!(b, b',' | b':'),
                ),
                ("quote", classified & FLAG_QUOTE != 0, b == b'"'),
                ("backslash", classified & FLAG_BACKSLASH != 0, b == b'\\'),
            ];
            for (class, got, expected) in cases {
                assert_eq!(got, expected, "byte 0x{b:02X} misclassified as {class}");
            }
        }
    }

    #[test]
    fn test_neon_movemask() {
        unsafe {
            // All high bits set
            let v = vdupq_n_u8(0x80);
            assert_eq!(neon_movemask(v), 0xFFFF);

            // No high bits set
            let v = vdupq_n_u8(0x7F);
            assert_eq!(neon_movemask(v), 0x0000);

            // Alternating pattern
            let bytes: [u8; 16] = [
                0x80, 0x00, 0x80, 0x00, 0x80, 0x00, 0x80, 0x00, 0x80, 0x00, 0x80, 0x00, 0x80, 0x00,
                0x80, 0x00,
            ];
            let v = vld1q_u8(bytes.as_ptr());
            assert_eq!(neon_movemask(v), 0x5555);
        }
    }

    #[test]
    fn test_classify_chars() {
        unsafe {
            let input = br#"{"hello":123}   "#;
            let chunk = vld1q_u8(input.as_ptr());
            let class = classify_chars(chunk);

            // Position 0 is '{', position 12 is '}'
            assert_ne!(class.opens & (1 << 0), 0);
            assert_ne!(class.closes & (1 << 12), 0);

            // Position 1 and 7 are '"'
            assert_ne!(class.quotes & (1 << 1), 0);
            assert_ne!(class.quotes & (1 << 7), 0);

            // Position 8 is ':'
            assert_ne!(class.delims & (1 << 8), 0);
        }
    }

    #[test]
    fn test_simd_matches_scalar_empty_object() {
        let json = b"{}";
        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len())
        );
        assert_eq!(simd_result.state, scalar_result.state);
    }

    #[test]
    fn test_simd_matches_scalar_simple_object() {
        let json = br#"{"a":"b"}"#;
        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
        assert_eq!(simd_result.state, scalar_result.state);
    }

    #[test]
    fn test_simd_matches_scalar_array() {
        let json = b"[1,2,3]";
        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
    }

    #[test]
    fn test_simd_matches_scalar_nested() {
        let json = br#"{"a":{"b":1}}"#;
        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
    }

    #[test]
    fn test_simd_matches_scalar_escaped() {
        let json = br#"{"a":"b\"c"}"#;
        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
    }

    #[test]
    fn test_simd_matches_scalar_long_input() {
        // Test with input > 16 bytes to exercise chunk processing
        let json = br#"{"name":"value","number":12345,"array":[1,2,3]}"#;
        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for long input"
        );
        assert_eq!(simd_result.state, scalar_result.state);
    }

    #[test]
    fn test_simd_matches_scalar_booleans() {
        let json = br#"{"t":true,"f":false,"n":null}"#;
        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for booleans"
        );
    }

    #[test]
    fn test_simd_matches_scalar_whitespace() {
        let json = b"{ \"a\" : 1 }";
        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for whitespace"
        );
    }

    #[test]
    fn test_simd_matches_scalar_exact_16_bytes() {
        // Exactly 16 bytes - one full chunk
        let json = br#"{"abc":"defghi"}"#; // 16 bytes
        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for 16-byte input"
        );
    }

    #[test]
    fn test_simd_matches_scalar_32_bytes() {
        // 32 bytes - two full chunks
        let json = br#"{"abcdefghij":"klmnopqrst"}"#; // Adjust to exactly 32
        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for 32-byte input"
        );
    }

    // ========================================================================
    // Simple Cursor SIMD Tests
    // ========================================================================

    #[test]
    fn test_simple_simd_matches_scalar_empty_object() {
        let json = b"{}";
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
        assert_eq!(
            bits_to_string(&simd_result.bp, 4),
            bits_to_string(&scalar_result.bp, 4),
            "BP mismatch"
        );
        assert_eq!(simd_result.state, scalar_result.state);
    }

    #[test]
    fn test_simple_simd_matches_scalar_empty_array() {
        let json = b"[]";
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
        assert_eq!(
            bits_to_string(&simd_result.bp, 4),
            bits_to_string(&scalar_result.bp, 4),
            "BP mismatch"
        );
    }

    #[test]
    fn test_simple_simd_matches_scalar_simple_object() {
        let json = br#"{"a":"b"}"#;
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
        // BP for simple: { → 11, : → 01, } → 00 = 110100
        assert_eq!(
            bits_to_string(&simd_result.bp, 6),
            bits_to_string(&scalar_result.bp, 6),
            "BP mismatch"
        );
    }

    #[test]
    fn test_simple_simd_matches_scalar_array_with_values() {
        let json = b"[1,2,3]";
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
        // BP for simple: [ → 11, , → 01, , → 01, ] → 00 = 11010100
        assert_eq!(
            bits_to_string(&simd_result.bp, 8),
            bits_to_string(&scalar_result.bp, 8),
            "BP mismatch"
        );
    }

    #[test]
    fn test_simple_simd_matches_scalar_nested() {
        let json = br#"{"a":{"b":1}}"#;
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
    }

    #[test]
    fn test_simple_simd_matches_scalar_escaped() {
        let json = br#"{"a":"b\"c"}"#;
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
        assert_eq!(simd_result.state, scalar_result.state);
    }

    #[test]
    fn test_simple_simd_matches_scalar_escaped_backslash() {
        let json = br#""a\\b""#;
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
        assert_eq!(simd_result.state, scalar_result.state);
    }

    #[test]
    fn test_simple_simd_matches_scalar_long_input() {
        // Test with input > 16 bytes to exercise chunk processing
        let json = br#"{"name":"value","number":12345,"array":[1,2,3]}"#;
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for long input"
        );
        assert_eq!(simd_result.state, scalar_result.state);
    }

    #[test]
    fn test_simple_simd_matches_scalar_whitespace() {
        let json = b"{ \"a\" : 1 }";
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for whitespace"
        );
    }

    #[test]
    fn test_simple_simd_matches_scalar_exact_16_bytes() {
        // Exactly 16 bytes - one full chunk
        let json = br#"{"abc":"defghi"}"#; // 16 bytes
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for 16-byte input"
        );
    }

    #[test]
    fn test_simple_simd_matches_scalar_32_bytes() {
        // 32 bytes - two full chunks
        let json = br#"{"abcdefghij":"klmnopqrst"}"#;
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for 32-byte input"
        );
    }

    #[test]
    fn test_simple_simd_matches_scalar_unterminated_string() {
        let json = br#"{"a"#;
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(simd_result.state, scalar_result.state);
        assert_eq!(simd_result.state, SimpleState::InString);
    }

    #[test]
    fn test_simple_simd_matches_scalar_unterminated_escape() {
        // String ending with a single backslash: "\ (2 bytes: quote, backslash)
        let json = br#""\"#;
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(simd_result.state, scalar_result.state);
        assert_eq!(simd_result.state, SimpleState::InEscape);
    }

    #[test]
    fn test_neon64_masks_agree_with_portable() {
        // SAFETY: NEON is mandatory on aarch64.
        unsafe { crate::json::simd::step::assert_masks_64_agree::<Neon64>() };
    }
}
