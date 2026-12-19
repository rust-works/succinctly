#![allow(unsafe_code)] // x86_64 AVX2 SIMD intrinsics
//! AVX2-accelerated JSON semi-indexing for x86_64.
//!
//! Processes 32 bytes at a time using x86_64 AVX2 SIMD instructions.
//! AVX2 is available on Intel Haswell (2013+) and AMD Excavator (2015+).

#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

#[cfg(test)]
use super::step::BlockMasks;
use super::step::{Block64Masks, SemiIndexWithRank, CLASSIFY_HI, CLASSIFY_LO, EVEN_BITS, ODD_BITS};
use crate::json::simple::{SemiIndex as SimpleSemiIndex, State as SimpleState};
use crate::json::standard::SemiIndex;
use crate::json::BitWriter;

/// ASCII byte constants
const DOUBLE_QUOTE: i8 = b'"' as i8;
const BACKSLASH: i8 = b'\\' as i8;
const OPEN_BRACE: i8 = b'{' as i8;
const CLOSE_BRACE: i8 = b'}' as i8;
const OPEN_BRACKET: i8 = b'[' as i8;
const CLOSE_BRACKET: i8 = b']' as i8;
const COMMA: i8 = b',' as i8;
const COLON: i8 = b':' as i8;

/// Character classification results for a 32-byte chunk.
#[derive(Debug, Clone, Copy)]
struct CharClass {
    /// Mask of bytes that are '"'
    quotes: u32,
    /// Mask of bytes that are '\'
    backslashes: u32,
    /// Mask of bytes that are '{' or '['
    opens: u32,
    /// Mask of bytes that are '}' or ']'
    closes: u32,
    /// Mask of bytes that are ',' or ':'
    delims: u32,
}

/// Classify 32 bytes at once using AVX2.
#[inline]
#[target_feature(enable = "avx2")]
#[cfg(target_arch = "x86_64")]
unsafe fn classify_chars(chunk: __m256i) -> CharClass {
    // Create comparison vectors for each character
    let v_quote = _mm256_set1_epi8(DOUBLE_QUOTE);
    let v_backslash = _mm256_set1_epi8(BACKSLASH);
    let v_open_brace = _mm256_set1_epi8(OPEN_BRACE);
    let v_close_brace = _mm256_set1_epi8(CLOSE_BRACE);
    let v_open_bracket = _mm256_set1_epi8(OPEN_BRACKET);
    let v_close_bracket = _mm256_set1_epi8(CLOSE_BRACKET);
    let v_comma = _mm256_set1_epi8(COMMA);
    let v_colon = _mm256_set1_epi8(COLON);

    // Compare and get masks using _mm256_cmpeq_epi8
    let eq_quote = _mm256_cmpeq_epi8(chunk, v_quote);
    let eq_backslash = _mm256_cmpeq_epi8(chunk, v_backslash);
    let eq_open_brace = _mm256_cmpeq_epi8(chunk, v_open_brace);
    let eq_close_brace = _mm256_cmpeq_epi8(chunk, v_close_brace);
    let eq_open_bracket = _mm256_cmpeq_epi8(chunk, v_open_bracket);
    let eq_close_bracket = _mm256_cmpeq_epi8(chunk, v_close_bracket);
    let eq_comma = _mm256_cmpeq_epi8(chunk, v_comma);
    let eq_colon = _mm256_cmpeq_epi8(chunk, v_colon);

    // Combine opens and closes
    let opens = _mm256_or_si256(eq_open_brace, eq_open_bracket);
    let closes = _mm256_or_si256(eq_close_brace, eq_close_bracket);
    let delims = _mm256_or_si256(eq_comma, eq_colon);

    // Convert to bitmasks using _mm256_movemask_epi8
    CharClass {
        quotes: _mm256_movemask_epi8(eq_quote) as u32,
        backslashes: _mm256_movemask_epi8(eq_backslash) as u32,
        opens: _mm256_movemask_epi8(opens) as u32,
        closes: _mm256_movemask_epi8(closes) as u32,
        delims: _mm256_movemask_epi8(delims) as u32,
    }
}

/// The AVX2 answers to the shared kernel's per-block questions: one 32-byte
/// compare and `movemask` for the skip test, and the SSE2 kernel's two 16-byte
/// halves for the field masks.
#[cfg(test)]
struct Avx2;

#[cfg(test)]
impl BlockMasks for Avx2 {
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn specials(block: &[u8; 32]) -> u32 {
        unsafe {
            let chunk = _mm256_loadu_si256(block.as_ptr().cast::<__m256i>());
            let specials = _mm256_or_si256(
                _mm256_cmpeq_epi8(chunk, _mm256_set1_epi8(DOUBLE_QUOTE)),
                _mm256_cmpeq_epi8(chunk, _mm256_set1_epi8(BACKSLASH)),
            );
            _mm256_movemask_epi8(specials) as u32
        }
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn phi_masks(fields: &[u8; 32]) -> [u32; 3] {
        // Two 16-byte halves, not one 32-byte `movemask` per mask: see
        // `phi_masks_in_halves` for the measurement.
        // SAFETY: SSE2 is part of the x86_64 baseline.
        unsafe { super::x86::phi_masks_in_halves(fields) }
    }
}

/// Build a semi-index from JSON bytes using SIMD-accelerated Standard Cursor algorithm.
///
/// The state machine runs one `STEP_TABLE` load and one shift per byte, with no
/// branch on the input; each 32-byte block's IB, BP-open and BP-close bits are
/// then pulled out of the stored fields with `movemask`s, and a run of blocks that
/// lies wholly inside a string is skipped without stepping it. The kernel is
/// `json::simd::step`'s, shared with the SSE2 builder. The per-byte `match` it
/// replaced (#7299) kept both writers' state in memory and ran about three
/// data-dependent branches per byte. It was 1.2x (all-backslash strings) to about
/// 50x (long strings) slower, and its speed on a Ryzen 9 7950X moved by up to 10% with
/// where unrelated changes placed it; this kernel's moves by 1-4%.
///
/// Safe to call on any x86_64 CPU: without AVX2 it builds the identical index
/// with the SSE2 builder, [`super::x86::build_semi_index_standard`]. AVX2 is
/// detected at run time with the `std` feature; without it, only a build that
/// enables `avx2` at compile time uses it.
#[cfg(target_arch = "x86_64")]
pub fn build_semi_index_standard(json: &[u8]) -> SemiIndex {
    if avx2_available() {
        // SAFETY: the CPU implements AVX2, which `avx2_available` just checked.
        unsafe { build_semi_index_standard_avx2(json) }
    } else {
        super::x86::build_semi_index_standard(json)
    }
}

/// Is AVX2 usable here?
///
/// With `std`, a runtime check (`is_x86_feature_detected!`, one cached load).
/// Without it there is no runtime detection, so only a build that enables
/// `avx2` at compile time (`-C target-feature=+avx2` or a `target-cpu` that has
/// it) uses AVX2; every other `no_std` build takes the SSE2 builder, which SSE2
/// being part of the x86_64 baseline makes safe everywhere (#7317).
#[cfg(target_arch = "x86_64")]
#[inline]
fn avx2_available() -> bool {
    #[cfg(any(test, feature = "std"))]
    {
        is_x86_feature_detected!("avx2")
    }
    #[cfg(not(any(test, feature = "std")))]
    {
        cfg!(target_feature = "avx2")
    }
}

/// 64-byte AVX2 bit-parallel character classifier for [`super::step::build_semi_index_standard_64`].
#[cfg(target_arch = "x86_64")]
struct Avx2_64;

#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn no_specials_64_avx2(block: &[u8; 64]) -> bool {
    unsafe {
        let v_quote = _mm256_set1_epi8(DOUBLE_QUOTE);
        let v_bs = _mm256_set1_epi8(BACKSLASH);
        let ptr = block.as_ptr();
        let lo = _mm256_loadu_si256(ptr.cast::<__m256i>());
        let hi = _mm256_loadu_si256(ptr.add(32).cast::<__m256i>());
        let s_lo = _mm256_or_si256(_mm256_cmpeq_epi8(lo, v_quote), _mm256_cmpeq_epi8(lo, v_bs));
        let s_hi = _mm256_or_si256(_mm256_cmpeq_epi8(hi, v_quote), _mm256_cmpeq_epi8(hi, v_bs));
        let any = _mm256_or_si256(s_lo, s_hi);
        _mm256_testz_si256(any, any) != 0
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn classify_64_avx2(block: &[u8; 64]) -> [u64; 5] {
    unsafe {
        let lo_tbl =
            _mm256_broadcastsi128_si256(_mm_loadu_si128(CLASSIFY_LO.as_ptr().cast::<__m128i>()));
        let hi_tbl =
            _mm256_broadcastsi128_si256(_mm_loadu_si128(CLASSIFY_HI.as_ptr().cast::<__m128i>()));
        let mask_0f = _mm256_set1_epi8(0x0F);
        let mask_f0 = _mm256_set1_epi8(0xF0u8 as i8);
        let zero = _mm256_setzero_si256();

        let ptr = block.as_ptr();
        let c0 = _mm256_loadu_si256(ptr.cast::<__m256i>());
        let c1 = _mm256_loadu_si256(ptr.add(32).cast::<__m256i>());

        let k0 = _mm256_and_si256(
            _mm256_shuffle_epi8(lo_tbl, _mm256_and_si256(c0, mask_0f)),
            _mm256_shuffle_epi8(
                hi_tbl,
                _mm256_and_si256(_mm256_srli_epi16::<4>(c0), mask_0f),
            ),
        );
        let k1 = _mm256_and_si256(
            _mm256_shuffle_epi8(lo_tbl, _mm256_and_si256(c1, mask_0f)),
            _mm256_shuffle_epi8(
                hi_tbl,
                _mm256_and_si256(_mm256_srli_epi16::<4>(c1), mask_0f),
            ),
        );

        let quote = u64::from(_mm256_movemask_epi8(_mm256_slli_epi16::<7>(k0)) as u32)
            | (u64::from(_mm256_movemask_epi8(_mm256_slli_epi16::<7>(k1)) as u32) << 32);
        let backslash = u64::from(_mm256_movemask_epi8(_mm256_slli_epi16::<6>(k0)) as u32)
            | (u64::from(_mm256_movemask_epi8(_mm256_slli_epi16::<6>(k1)) as u32) << 32);
        let open = u64::from(_mm256_movemask_epi8(_mm256_slli_epi16::<5>(k0)) as u32)
            | (u64::from(_mm256_movemask_epi8(_mm256_slli_epi16::<5>(k1)) as u32) << 32);
        let close = u64::from(_mm256_movemask_epi8(_mm256_slli_epi16::<4>(k0)) as u32)
            | (u64::from(_mm256_movemask_epi8(_mm256_slli_epi16::<4>(k1)) as u32) << 32);
        let val_lo =
            !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(_mm256_and_si256(k0, mask_f0), zero)) as u32);
        let val_hi =
            !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(_mm256_and_si256(k1, mask_f0), zero)) as u32);
        let val = u64::from(val_lo) | (u64::from(val_hi) << 32);

        [quote, backslash, open, close, val]
    }
}

#[cfg(target_arch = "x86_64")]
impl Block64Masks for Avx2_64 {
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn no_specials_64(block: &[u8; 64]) -> bool {
        unsafe { no_specials_64_avx2(block) }
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn classify_64(block: &[u8; 64]) -> [u64; 5] {
        unsafe { classify_64_avx2(block) }
    }
}

#[cfg(target_arch = "x86_64")]
struct Avx2Pclmul64;

#[cfg(target_arch = "x86_64")]
impl Block64Masks for Avx2Pclmul64 {
    #[inline]
    #[target_feature(enable = "avx2,pclmulqdq")]
    unsafe fn no_specials_64(block: &[u8; 64]) -> bool {
        unsafe { no_specials_64_avx2(block) }
    }

    #[inline]
    #[target_feature(enable = "avx2,pclmulqdq")]
    unsafe fn classify_64(block: &[u8; 64]) -> [u64; 5] {
        unsafe { classify_64_avx2(block) }
    }

    #[inline]
    #[target_feature(enable = "avx2,pclmulqdq")]
    unsafe fn prefix_xor(x: u64) -> u64 {
        let v = _mm_clmulepi64_si128(_mm_cvtsi64_si128(x as i64), _mm_set1_epi8(-1), 0);
        _mm_cvtsi128_si64(v) as u64
    }
}

#[cfg(target_arch = "x86_64")]
struct Avx2PclmulPopcnt64;

#[cfg(target_arch = "x86_64")]
impl Block64Masks for Avx2PclmulPopcnt64 {
    #[inline]
    #[target_feature(enable = "avx2,pclmulqdq,popcnt")]
    unsafe fn no_specials_64(block: &[u8; 64]) -> bool {
        unsafe { no_specials_64_avx2(block) }
    }

    #[inline]
    #[target_feature(enable = "avx2,pclmulqdq,popcnt")]
    unsafe fn classify_64(block: &[u8; 64]) -> [u64; 5] {
        unsafe { classify_64_avx2(block) }
    }

    #[inline]
    #[target_feature(enable = "avx2,pclmulqdq,popcnt")]
    unsafe fn prefix_xor(x: u64) -> u64 {
        let v = _mm_clmulepi64_si128(_mm_cvtsi64_si128(x as i64), _mm_set1_epi8(-1), 0);
        _mm_cvtsi128_si64(v) as u64
    }
}

#[cfg(target_arch = "x86_64")]
struct Avx2PclmulBmi2Popcnt64;

#[cfg(target_arch = "x86_64")]
impl Block64Masks for Avx2PclmulBmi2Popcnt64 {
    #[inline]
    #[target_feature(enable = "avx2,pclmulqdq,bmi2,popcnt")]
    unsafe fn no_specials_64(block: &[u8; 64]) -> bool {
        unsafe { no_specials_64_avx2(block) }
    }

    #[inline]
    #[target_feature(enable = "avx2,pclmulqdq,bmi2,popcnt")]
    unsafe fn classify_64(block: &[u8; 64]) -> [u64; 5] {
        unsafe { classify_64_avx2(block) }
    }

    #[inline]
    #[target_feature(enable = "avx2,pclmulqdq,bmi2,popcnt")]
    unsafe fn prefix_xor(x: u64) -> u64 {
        let v = _mm_clmulepi64_si128(_mm_cvtsi64_si128(x as i64), _mm_set1_epi8(-1), 0);
        _mm_cvtsi128_si64(v) as u64
    }

    #[inline]
    #[target_feature(enable = "avx2,pclmulqdq,bmi2,popcnt")]
    unsafe fn compact_bp_32(opens: u32, closes: u32) -> (u64, u32) {
        // 5-op BMI2 BP compaction: interleave opens at even bit positions and closes
        // at odd bit positions (so an open+close on the same byte emits `1` then `0`),
        // extract the open bits at every present position via PEXT, and popcount present.
        let present =
            _pdep_u64(u64::from(opens), EVEN_BITS) | _pdep_u64(u64::from(closes), ODD_BITS);
        let bp_bits = _pext_u64(EVEN_BITS, present);
        let bp_len = present.count_ones();
        (bp_bits, bp_len)
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn avx2_kernel_tier() -> u8 {
    use core::sync::atomic::{AtomicU8, Ordering};
    // 0 = unknown, 1 = avx2 only, 2 = avx2+pclmul, 3 = avx2+pclmul+popcnt, 4 = avx2+pclmul+bmi2+popcnt
    static TIER: AtomicU8 = AtomicU8::new(0);
    let cached = TIER.load(Ordering::Relaxed);
    if cached != 0 {
        return cached;
    }
    let pclmul = {
        #[cfg(any(test, feature = "std"))]
        {
            is_x86_feature_detected!("pclmulqdq")
        }
        #[cfg(not(any(test, feature = "std")))]
        {
            cfg!(target_feature = "pclmulqdq")
        }
    };
    let popcnt = {
        #[cfg(any(test, feature = "std"))]
        {
            is_x86_feature_detected!("popcnt")
        }
        #[cfg(not(any(test, feature = "std")))]
        {
            cfg!(target_feature = "popcnt")
        }
    };
    let fast_bmi2 = {
        #[cfg(any(test, feature = "std"))]
        {
            crate::util::simd::x86::has_fast_bmi2()
        }
        #[cfg(not(any(test, feature = "std")))]
        {
            cfg!(target_feature = "bmi2")
        }
    };
    let tier = if pclmul && popcnt && fast_bmi2 {
        4
    } else if pclmul && popcnt {
        3
    } else if pclmul {
        2
    } else {
        1
    };
    TIER.store(tier, Ordering::Relaxed);
    tier
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,pclmulqdq")]
unsafe fn build_semi_index_standard_avx2_pclmul(json: &[u8]) -> SemiIndex {
    unsafe { super::step::build_semi_index_standard_64::<Avx2Pclmul64>(json) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,pclmulqdq,popcnt")]
unsafe fn build_semi_index_standard_avx2_pclmul_popcnt(json: &[u8]) -> SemiIndex {
    unsafe { super::step::build_semi_index_standard_64::<Avx2PclmulPopcnt64>(json) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,pclmulqdq,bmi2,popcnt")]
unsafe fn build_semi_index_standard_avx2_pclmul_bmi2_popcnt(json: &[u8]) -> SemiIndex {
    unsafe { super::step::build_semi_index_standard_64::<Avx2PclmulBmi2Popcnt64>(json) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,pclmulqdq")]
unsafe fn build_semi_index_standard_with_rank_avx2_pclmul(json: &[u8]) -> SemiIndexWithRank {
    unsafe { super::step::build_semi_index_standard_64_with_rank::<Avx2Pclmul64>(json) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,pclmulqdq,popcnt")]
unsafe fn build_semi_index_standard_with_rank_avx2_pclmul_popcnt(json: &[u8]) -> SemiIndexWithRank {
    unsafe { super::step::build_semi_index_standard_64_with_rank::<Avx2PclmulPopcnt64>(json) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,pclmulqdq,bmi2,popcnt")]
unsafe fn build_semi_index_standard_with_rank_avx2_pclmul_bmi2_popcnt(
    json: &[u8],
) -> SemiIndexWithRank {
    unsafe { super::step::build_semi_index_standard_64_with_rank::<Avx2PclmulBmi2Popcnt64>(json) }
}

/// [`build_semi_index_standard`] without the AVX2 check, for the dispatcher in
/// `json::simd`, which has already made it.
///
/// # Safety
///
/// The CPU must implement AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub(super) unsafe fn build_semi_index_standard_avx2(json: &[u8]) -> SemiIndex {
    match avx2_kernel_tier() {
        4 => unsafe { build_semi_index_standard_avx2_pclmul_bmi2_popcnt(json) },
        3 => unsafe { build_semi_index_standard_avx2_pclmul_popcnt(json) },
        2 => unsafe { build_semi_index_standard_avx2_pclmul(json) },
        _ => unsafe { super::step::build_semi_index_standard_64::<Avx2_64>(json) },
    }
}

/// Fused Stage-1 + `ib_rank` + `total_opens` AVX2 builder.
///
/// # Safety
///
/// The CPU must implement AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub(super) unsafe fn build_semi_index_standard_with_rank_avx2(json: &[u8]) -> SemiIndexWithRank {
    match avx2_kernel_tier() {
        4 => unsafe { build_semi_index_standard_with_rank_avx2_pclmul_bmi2_popcnt(json) },
        3 => unsafe { build_semi_index_standard_with_rank_avx2_pclmul_popcnt(json) },
        2 => unsafe { build_semi_index_standard_with_rank_avx2_pclmul(json) },
        _ => unsafe { super::step::build_semi_index_standard_64_with_rank::<Avx2_64>(json) },
    }
}

// ============================================================================
// Simple Cursor SIMD Implementation
// ============================================================================

/// Process a 32-byte chunk for simple cursor and update IB/BP writers.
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
    for i in 0..bytes.len().min(32) {
        let bit = 1u32 << i;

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
/// Processes 32 bytes at a time using x86_64 AVX2 instructions for character
/// classification, then processes the state machine transitions.
///
/// Safe to call on any x86_64 CPU: without AVX2 it builds the identical index
/// with the SSE2 builder, [`super::x86::build_semi_index_simple`], detecting
/// AVX2 as [`build_semi_index_standard`] does.
#[cfg(target_arch = "x86_64")]
pub fn build_semi_index_simple(json: &[u8]) -> SimpleSemiIndex {
    if avx2_available() {
        // SAFETY: the CPU implements AVX2, which `avx2_available` just checked.
        unsafe { build_semi_index_simple_avx2(json) }
    } else {
        super::x86::build_semi_index_simple(json)
    }
}

/// [`build_semi_index_simple`] without the AVX2 check, for the dispatcher in
/// `json::simd`, which has already made it.
///
/// # Safety
///
/// The CPU must implement AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub(super) unsafe fn build_semi_index_simple_avx2(json: &[u8]) -> SimpleSemiIndex {
    unsafe {
        let word_capacity = json.len().div_ceil(64);
        let mut ib = BitWriter::with_capacity(word_capacity);
        let mut bp = BitWriter::with_capacity(word_capacity * 2);
        let mut state = SimpleState::InJson;

        let mut offset = 0;

        // Process 32-byte chunks
        while offset + 32 <= json.len() {
            let chunk = _mm256_loadu_si256(json.as_ptr().add(offset).cast::<__m256i>());
            let class = classify_chars(chunk);
            state =
                process_chunk_simple(class, state, &mut ib, &mut bp, &json[offset..offset + 32]);
            offset += 32;
        }

        // Process remaining bytes (less than 32)
        if offset < json.len() {
            // Pad with zeros and process
            let mut padded = [0u8; 32];
            let remaining = json.len() - offset;
            padded[..remaining].copy_from_slice(&json[offset..]);

            let chunk = _mm256_loadu_si256(padded.as_ptr().cast::<__m256i>());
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

#[cfg(all(test, target_arch = "x86_64"))]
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

    /// #7317: the public builders are safe `fn`s, so they must be sound on every
    /// x86_64 CPU. Unlike the tests below, this one has no `is_x86_feature_detected!`
    /// skip: without AVX2 it runs the SSE2 fallback, with it the AVX2 kernel, and
    /// either way the index must be the scalar builder's.
    #[test]
    fn safe_builders_need_no_avx2_check_and_match_scalar() {
        // Still safe `fn`s with these signatures (the fix is not a breaking change).
        let standard: fn(&[u8]) -> SemiIndex = build_semi_index_standard;
        let simple: fn(&[u8]) -> SimpleSemiIndex = build_semi_index_simple;

        let long_string = format!(
            r#"{{"k":"{}","n":[1,2,{{"x":null}}]}}"#,
            "a\\\"b".repeat(40)
        );
        let corpus: [&[u8]; 9] = [
            b"",
            b"{}",
            br#"{"a":"b"}"#,
            br#"[1, 2.5, -3e7, true, false, null, "s"]"#,
            br#"{"esc":"a\"b\\c\u00e9","nested":{"deep":[[[{}]]]}}  "#,
            br#"{"exactly thirty-two bytes!!":0}"#,
            br#"{"unterminated": "string \"#,
            b"   \n\t [ {\"a\" : [ ] } , \"\\\\\" ]   ",
            long_string.as_bytes(),
        ];
        for json in corpus {
            let name = String::from_utf8_lossy(json);
            let got = standard(json);
            let want = crate::json::standard::build_semi_index(json);
            assert_eq!(got.ib, want.ib, "standard IB: {name}");
            assert_eq!(got.bp, want.bp, "standard BP: {name}");
            assert_eq!(got.state, want.state, "standard state: {name}");

            let got = simple(json);
            let want = crate::json::simple::build_semi_index(json);
            assert_eq!(got.ib, want.ib, "simple IB: {name}");
            assert_eq!(got.bp, want.bp, "simple BP: {name}");
            assert_eq!(got.state, want.state, "simple state: {name}");
        }
    }

    #[test]
    fn test_classify_chars() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

        unsafe {
            let input = br#"{"hello":123}               "#; // 32 bytes
            let chunk = _mm256_loadu_si256(input.as_ptr().cast::<__m256i>());
            let class = classify_chars(chunk);

            // Position 0 is '{', position 12 is '}'
            assert_ne!(class.opens & (1 << 0), 0, "'{{' at position 0");
            assert_ne!(class.closes & (1 << 12), 0, "'}}' at position 12");

            // Position 1 and 7 are '"'
            assert_ne!(class.quotes & (1 << 1), 0, "'\"' at position 1");
            assert_ne!(class.quotes & (1 << 7), 0, "'\"' at position 7");

            // Position 8 is ':'
            assert_ne!(class.delims & (1 << 8), 0, "':' at position 8");
        }
    }

    #[test]
    fn test_avx2_matches_scalar_empty_object() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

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
    fn test_avx2_matches_scalar_simple_object() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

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
    fn test_avx2_matches_scalar_long_input() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

        // Test with input > 32 bytes to exercise chunk processing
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
    fn test_avx2_matches_scalar_exact_32_bytes() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

        // Exactly 32 bytes - one full chunk
        let json = br#"{"a":"b","c":"d","e":"fghijklm"}"#;
        assert_eq!(json.len(), 32, "Test JSON should be exactly 32 bytes");

        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for 32-byte input"
        );
    }

    #[test]
    fn test_avx2_matches_scalar_64_bytes() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

        // 64 bytes - two full chunks
        let json = br#"{"k1":"v1","k2":"v2","k3":"v3","k4":"v4","k5":"val5","k6":"vvv"}"#;
        assert_eq!(json.len(), 64, "Test JSON should be exactly 64 bytes");

        let simd_result = build_semi_index_standard(json);
        let scalar_result = crate::json::standard::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for 64-byte input"
        );
    }

    /// The branch-free kernel (#7299) against the scalar state machine: IB, BP and
    /// the final state, for every length from 0 to 300 over three alphabets.
    #[test]
    fn test_avx2_branch_free_matches_scalar_on_random_input() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        // Few quotes, so many 32-byte blocks lie wholly inside a string and take
        // the skip; backslashes so an escape can straddle a block edge.
        let long_strings: Vec<u8> = {
            let mut v = vec![b'"', b'\\'];
            v.extend(core::iter::repeat_n(b'x', 60));
            v
        };
        let alphabets: [&[u8]; 3] = [
            &(0..=255).collect::<Vec<u8>>(),
            br#"{}[]",:\ a1-.+e"#,
            &long_strings,
        ];
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        for alphabet in alphabets {
            for len in 0..=300 {
                for _ in 0..4 {
                    let json: Vec<u8> = (0..len)
                        .map(|_| {
                            seed ^= seed << 13;
                            seed ^= seed >> 7;
                            seed ^= seed << 17;
                            alphabet[(seed % alphabet.len() as u64) as usize]
                        })
                        .collect();
                    let simd = build_semi_index_standard(&json);
                    let scalar = crate::json::standard::build_semi_index_scalar(&json);
                    assert_eq!(simd.ib, scalar.ib, "IB for {json:?}");
                    assert_eq!(simd.bp, scalar.bp, "BP for {json:?}");
                    assert_eq!(simd.state, scalar.state, "state for {json:?}");
                }
            }
        }
    }

    /// A block skipped as wholly inside a string must not swallow the escape that
    /// ends the block before it, or the escaped quote that opens the next one.
    #[test]
    fn test_avx2_branch_free_string_skip_at_block_edges() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        for pad in 0..64 {
            let mut json = br#"{"k":""#.to_vec();
            json.extend(core::iter::repeat_n(b'a', pad));
            json.extend_from_slice(br#"\""#);
            json.extend(core::iter::repeat_n(b'b', 96));
            json.extend_from_slice(br#"","n":12,"v":[true,{}]}"#);
            let simd = build_semi_index_standard(&json);
            let scalar = crate::json::standard::build_semi_index_scalar(&json);
            assert_eq!(simd.ib, scalar.ib, "IB, pad {pad}");
            assert_eq!(simd.bp, scalar.bp, "BP, pad {pad}");
            assert_eq!(simd.state, scalar.state, "state, pad {pad}");
        }
    }

    /// The shared kernel's differential suite, over the AVX2 builder (#7305).
    #[test]
    fn test_avx2_standard_kernel_suite() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        crate::json::simd::step::suite::all(build_semi_index_standard);
    }

    /// AVX2's answers to the shared kernel's per-block questions are the portable
    /// reference's (#7305).
    #[test]
    fn test_avx2_block_masks_agree_with_portable() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        // SAFETY: AVX2 was detected above.
        unsafe { crate::json::simd::step::suite::masks_agree::<Avx2>() };
        // SAFETY: AVX2 was detected above.
        unsafe { crate::json::simd::step::assert_masks_64_agree::<Avx2_64>() };
        if is_x86_feature_detected!("pclmulqdq") {
            // SAFETY: AVX2 and PCLMULQDQ were detected above.
            unsafe { crate::json::simd::step::assert_masks_64_agree::<Avx2Pclmul64>() };
        }
    }

    // ========================================================================
    // Simple Cursor AVX2 Tests
    // ========================================================================

    #[test]
    fn test_simple_avx2_matches_scalar_empty_object() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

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
    fn test_simple_avx2_matches_scalar_simple_object() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

        let json = br#"{"a":"b"}"#;
        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch"
        );
        assert_eq!(
            bits_to_string(&simd_result.bp, 6),
            bits_to_string(&scalar_result.bp, 6),
            "BP mismatch"
        );
    }

    #[test]
    fn test_simple_avx2_matches_scalar_long_input() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

        // Test with input > 32 bytes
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
    fn test_simple_avx2_matches_scalar_exact_32_bytes() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

        let json = br#"{"a":"b","c":"d","e":"fghijklm"}"#;
        assert_eq!(json.len(), 32, "Test JSON should be exactly 32 bytes");

        let simd_result = build_semi_index_simple(json);
        let scalar_result = crate::json::simple::build_semi_index(json);

        assert_eq!(
            bits_to_string(&simd_result.ib, json.len()),
            bits_to_string(&scalar_result.ib, json.len()),
            "IB mismatch for 32-byte input"
        );
    }

    #[test]
    fn test_simple_avx2_matches_scalar_escaped() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }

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
}
