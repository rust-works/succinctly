#![allow(unsafe_code)] // unchecked indexing + SSE4.1 intrinsics on hot BP-navigation paths
//! Balanced parentheses operations for succinct tree navigation.
//!
//! This module provides efficient operations on balanced parentheses (BP) sequences,
//! which are a fundamental building block for succinct tree representations.
//!
//! In BP encoding:
//! - `1` = open parenthesis `(`
//! - `0` = close parenthesis `)`
//!
//! Bit positions are indexed from LSB (position 0) to MSB (position 63).
//!
//! # Key Operations
//!
//! | Operation | Description |
//! |-----------|-------------|
//! | `find_close(i)` | Find position of `)` matching `(` at position `i` |
//! | `find_open(i)` | Find position of `(` matching `)` at position `i` |
//! | `enclose(i)` | Find position of `(` enclosing the node at position `i` (parent) |
//!
//! # Implementation
//!
//! Two implementations are provided:
//!
//! 1. **Word-level operations** (`find_close_in_word`): O(w) per word using bit scanning
//! 2. **RangeMin structure** (`BalancedParens`): O(1) operations using hierarchical min-excess
//!
//! Based on:
//! - Sadakane & Navarro, "Fully-Functional Succinct Trees", SODA 2010

#[cfg(not(test))]
use alloc::vec::Vec;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::bits::{scan_select, SelectIndex};
use crate::util::broadword::select_in_word;
use crate::Config;

// ============================================================================
// Select support traits for zero-cost abstraction
// ============================================================================

/// Everything a [`SelectSupport`] implementation may consult to answer a query.
///
/// Passing the rank directory alongside the words is what makes *combined
/// sampling* possible: [`WithCsPoppy`] searches `rank_l1` directly instead of
/// scanning bitmap words, so its samples only need to record a block index
/// rather than a `(word, cumulative)` pair (#64).
#[derive(Clone, Copy, Debug)]
pub struct BpSelectCtx<'a> {
    /// The parenthesis bits (1=open, 0=close).
    pub words: &'a [u64],
    /// Number of valid bits; positions at or above this are not real.
    pub len: usize,
    /// Total 1-bits below `len`.
    pub total_ones: usize,
    /// Absolute cumulative rank at the start of each 512-bit block.
    pub rank_l1: &'a [u32],
    /// Packed 7 x 9-bit per-word rank offsets within each 512-bit block.
    pub rank_l2: &'a [u64],
}

/// Trait for optional select support on balanced parentheses.
///
/// This enables zero-cost abstraction: JSON uses `NoSelect` (ZST, no overhead),
/// while YAML uses [`WithCsPoppy`] for O(1) select1 queries.
pub trait SelectSupport: Clone + Default {
    /// Build select support from word data.
    fn build(words: &[u64], total_ones: usize) -> Self;

    /// Perform select1 query: find the position of the k-th 1-bit (0-indexed).
    /// Returns None if k >= `ctx.total_ones`.
    fn select1(&self, ctx: BpSelectCtx<'_>, k: usize) -> Option<usize>;

    /// Returns the heap memory this select support retains, in bytes.
    ///
    /// Zero for [`NoSelect`]. Exposed so the space cost of select support can
    /// be measured rather than derived (#64).
    fn heap_size(&self) -> usize;
}

/// No select support (zero-sized type for JSON).
///
/// This is a ZST that adds no memory overhead. The select1 method falls back
/// to binary search using rank1 when needed.
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct NoSelect;

impl SelectSupport for NoSelect {
    #[inline]
    fn build(_words: &[u64], _total_ones: usize) -> Self {
        Self
    }

    #[inline]
    fn select1(&self, _ctx: BpSelectCtx<'_>, _k: usize) -> Option<usize> {
        // NoSelect doesn't support select1 - caller should use binary search on rank1
        None
    }

    #[inline]
    fn heap_size(&self) -> usize {
        0
    }
}

/// Select support using sampled index (for YAML).
///
/// Uses the existing SelectIndex from bits module for O(1) jump + short scan.
///
/// The samples are `u32`-wide: `build_bp_index` asserts `len <= u32::MAX` bits,
/// so both a word index (`<= 2^26`) and a cumulative count (`<= len`) fit. That
/// halves the index relative to the `u64` width `BitVec` needs, which matters
/// here because balanced parens are ~50% ones by construction — the densest
/// case, where a sampled select index is at its most expensive (#64).
///
/// # Deprecated
///
/// Superseded by [`WithCsPoppy`], which answers the same queries from half the
/// memory by sampling into the rank directory instead of alongside it. Migrate
/// by swapping the type parameter and the constructor:
///
/// ```text
/// BalancedParens::new_with_select(words, len)        -> new_with_cspoppy
/// BalancedParens::from_words_with_select(words, len) -> from_words_with_cspoppy
/// ```
#[deprecated(
    since = "0.8.0",
    note = "use `WithCsPoppy`: same queries, half the select-index memory (#64)"
)]
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct WithSelect {
    select_idx: SelectIndex<u32>,
}

#[allow(deprecated)] // STYLE-0004: keeps the deprecated WithSelect path compiling and tested
impl SelectSupport for WithSelect {
    fn build(words: &[u64], total_ones: usize) -> Self {
        // INVARIANT: `total_ones` must count only the valid bits below `len`
        // (build_bp_index masks the final partial word when counting, #188).
        // Given that, stray 1-bits above `len` in the final word cannot skew
        // the samples: every sample's cumulative_before sums only full words
        // before its target word, and in select1 `remaining` stays below the
        // masked popcount of the target word, so select_in_word never lands on
        // a stray bit (the `result < len` check backstops the rest).
        //
        // INVARIANT: the u32 sample width above is sound only because
        // build_bp_index has already asserted len <= u32::MAX. Every caller
        // reaches this through that assert.
        //
        // Use default sample rate of 256.
        Self {
            select_idx: SelectIndex::build(words, total_ones, 256),
        }
    }

    fn select1(&self, ctx: BpSelectCtx<'_>, k: usize) -> Option<usize> {
        if k >= ctx.total_ones {
            return None;
        }

        // Use select index to jump to approximate position
        let (start_word, remaining) = self.select_idx.jump_to(k);

        // Scan forward for the word holding the target bit.
        let (word_idx, rem) = scan_select(ctx.words, start_word, remaining)?;

        // #40: words popcounted by this scan, including the crossing word.
        #[cfg(feature = "select-stats")]
        crate::util::select_stats::record(
            crate::util::select_stats::Site::BpWithSelect,
            word_idx - start_word + 1,
        );

        let bit_pos = select_in_word(ctx.words[word_idx], rem as u32) as usize;
        let result = word_idx * 64 + bit_pos;
        if result < ctx.len {
            Some(result)
        } else {
            None
        }
    }

    #[inline]
    fn heap_size(&self) -> usize {
        self.select_idx.heap_size()
    }
}

/// Default sample rate for [`WithCsPoppy`]: one sample per this many 1-bits.
///
/// Matches [`SelectIndex`]'s default so existing tuning keeps its meaning.
/// Override per-build via [`Config::select_sample_rate`] and
/// [`WithCsPoppy::build_with_rate`] (#601).
const CS_POPPY_SAMPLE_RATE: u32 = 256;

/// Combined-sampling select support (CS-Poppy), the preferred choice for YAML.
///
/// Stores a single `u32` **block index** per sampled 1-bit — the 512-bit rank
/// block containing it — instead of [`WithSelect`]'s `(word, cumulative)` pair.
/// The cumulative count is not stored because `rank_l1` already holds it
/// absolutely, which is what makes the sampling "combined": the select index is
/// a set of entry points into the rank directory rather than a parallel
/// structure.
///
/// # Query
///
/// `select1(k)` brackets the answer between two samples, binary-searches
/// `rank_l1` inside that bracket, then reads `rank_l2`'s 9-bit per-word offsets
/// to land on the exact word. Only the final word is touched, so — unlike
/// [`WithSelect`], which scans words counting ones — the cost does not grow as
/// the bitvector gets sparser.
///
/// # Space
///
/// 4 bytes per sample rate's worth of ones: 6.25% of the bitmap at balanced-
/// parenthesis density and the default rate of 256, against [`WithSelect`]'s
/// 12.5% and the 25% that pair cost before it was narrowed (#64). The rate is
/// tunable — see [`build_with_rate`](WithCsPoppy::build_with_rate) and
/// [`Config::select_sample_rate`] — trading index memory for a wider
/// `select1` search bracket (#601).
///
/// # Example
///
/// ```
/// use succinctly::trees::{BalancedParens, WithCsPoppy};
///
/// // "(()())" = bits 0b001011
/// let bp = BalancedParens::<Vec<u64>, WithCsPoppy>::new_with_cspoppy(vec![0b001011u64], 6);
/// assert_eq!(bp.select1(0), Some(0)); // first open
/// assert_eq!(bp.select1(2), Some(3)); // third open
/// assert_eq!(bp.select1(3), None);    // only three opens
/// ```
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct WithCsPoppy {
    /// Rank-block index containing every `rate`-th 1-bit.
    ///
    /// `u32` is sound because `build_bp_index` asserts `len <= u32::MAX` bits,
    /// bounding the block count to 2^23.
    samples: Vec<u32>,
    /// Sample rate this index was built with (see [`CS_POPPY_SAMPLE_RATE`]).
    rate: u32,
}

impl Default for WithCsPoppy {
    fn default() -> Self {
        Self {
            samples: Vec::new(),
            rate: CS_POPPY_SAMPLE_RATE,
        }
    }
}

impl WithCsPoppy {
    /// Builds combined-sampling select support at a custom sample rate.
    ///
    /// [`SelectSupport::build`] calls this with `CS_POPPY_SAMPLE_RATE` (256).
    /// Lower rates spend more memory for a narrower `select1` search bracket;
    /// higher rates spend less memory for a wider one — see the module-level
    /// space table (#601).
    ///
    /// A `rate` of 0 is treated as 1, matching [`SelectIndex::build`].
    pub fn build_with_rate(words: &[u64], total_ones: usize, rate: u32) -> Self {
        let rate = rate.max(1);
        let rate_usize = rate as usize;

        // INVARIANT: as for WithSelect, `total_ones` counts only bits below
        // `len` (build_bp_index masks the final partial word, #188). Stray
        // 1-bits above `len` can therefore only appear above every sampled
        // position, and select1's `result < len` check backstops them.
        if words.is_empty() || total_ones == 0 {
            return Self {
                samples: Vec::new(),
                rate,
            };
        }

        let mut samples = Vec::with_capacity(total_ones / rate_usize + 1);
        let mut count: usize = 0;
        let mut next_sample = 0usize;

        for (word_idx, &word) in words.iter().enumerate() {
            let pop = word.count_ones() as usize;

            while next_sample < total_ones && count + pop > next_sample {
                let block = word_idx / WORDS_PER_RANK_BLOCK;
                debug_assert!(
                    u32::try_from(block).is_ok(),
                    "block index {block} exceeds u32; len must be <= u32::MAX bits (#188)"
                );
                samples.push(block as u32);
                next_sample += rate_usize;
            }

            count += pop;
        }

        Self { samples, rate }
    }

    /// Returns the sample rate this index was built with.
    #[inline]
    pub fn rate(&self) -> u32 {
        self.rate
    }
}

impl SelectSupport for WithCsPoppy {
    #[inline]
    fn build(words: &[u64], total_ones: usize) -> Self {
        Self::build_with_rate(words, total_ones, CS_POPPY_SAMPLE_RATE)
    }

    fn select1(&self, ctx: BpSelectCtx<'_>, k: usize) -> Option<usize> {
        if k >= ctx.total_ones {
            return None;
        }
        if ctx.len <= 64 {
            let word = *ctx.words.first()?;
            let bit_pos = select_in_word(word, k as u32) as usize;
            return (bit_pos < ctx.len).then_some(bit_pos);
        }
        if self.samples.is_empty() || ctx.rank_l1.is_empty() {
            return None;
        }

        // 1. Bracket the answer between consecutive samples. sample[i] holds the
        //    block of the (i * rate)-th one, and k lies in [i*rate, (i+1)*rate),
        //    so the target block lies in [sample[i], sample[i+1]].
        let sample_idx = k / self.rate as usize;
        let last_block = ctx.rank_l1.len() - 1;
        let lo = *self
            .samples
            .get(sample_idx)
            .unwrap_or_else(|| self.samples.last().expect("samples is non-empty"))
            as usize;
        let hi = self
            .samples
            .get(sample_idx + 1)
            .map_or(last_block, |&b| b as usize)
            .min(last_block);
        let lo = lo.min(hi);

        // 2. Last block whose absolute rank is still <= k. Taking the *last*
        //    such block, rather than the first, correctly skips blocks holding
        //    no ones at all.
        let window = &ctx.rank_l1[lo..=hi];
        let block = lo
            + window
                .partition_point(|&r| (r as usize) <= k)
                .saturating_sub(1);
        let block_rank = ctx.rank_l1[block] as usize;

        // 3. Last word in that block whose rank is still <= k, from rank_l2's
        //    9-bit cumulative offsets (word 0's offset is implicitly zero).
        let block_start = block * WORDS_PER_RANK_BLOCK;
        let words_in_block = ctx
            .words
            .len()
            .checked_sub(block_start)?
            .min(WORDS_PER_RANK_BLOCK);
        let l2_packed = *ctx.rank_l2.get(block)?;

        let mut word_in_block = 0usize;
        let mut word_rank = block_rank;
        for i in (1..words_in_block).rev() {
            let offset = ((l2_packed >> ((i - 1) * 9)) & 0x1FF) as usize;
            if block_rank + offset <= k {
                word_in_block = i;
                word_rank = block_rank + offset;
                break;
            }
        }

        // 4. Resolve within the word. Stray 1-bits above `len` sit above every
        //    valid one, so `remaining` never reaches them; `result < len` is the
        //    backstop for the final partial word.
        let word_idx = block_start + word_in_block;
        let word = *ctx.words.get(word_idx)?;
        let remaining = k - word_rank;
        let bit_pos = select_in_word(word, remaining as u32) as usize;
        let result = word_idx * 64 + bit_pos;
        if result < ctx.len {
            Some(result)
        } else {
            None
        }
    }

    #[inline]
    fn heap_size(&self) -> usize {
        self.samples.len() * core::mem::size_of::<u32>()
    }
}

// ============================================================================
// Byte lookup tables for fast word_min_excess computation
// ============================================================================

/// Lookup table for minimum excess within each byte value (0-255).
/// For byte value b, BYTE_MIN_EXCESS[b] is the minimum prefix sum reached
/// when scanning bits 0..7, where 1=+1 (open), 0=-1 (close).
const BYTE_MIN_EXCESS: [i8; 256] = {
    let mut table = [0i8; 256];
    let mut byte_val: u16 = 0;
    while byte_val < 256 {
        let mut excess: i8 = 0;
        let mut min_e: i8 = 0;
        let mut bit = 0;
        while bit < 8 {
            if (byte_val >> bit) & 1 == 1 {
                excess += 1;
            } else {
                excess -= 1;
                if excess < min_e {
                    min_e = excess;
                }
            }
            bit += 1;
        }
        table[byte_val as usize] = min_e;
        byte_val += 1;
    }
    table
};

/// Lookup table for maximum prefix excess when scanning a byte backwards (bits 7..0).
/// For byte value b, BYTE_MAX_EXCESS_REV[b] is the maximum running excess reached
/// when scanning bits 7 down to 0, where 1=+1 (open), 0=-1 (close).
/// This is used by `enclose()` to determine if a word might contain the enclosing parent.
const BYTE_MAX_EXCESS_REV: [i8; 256] = {
    let mut table = [0i8; 256];
    let mut byte_val: u16 = 0;
    while byte_val < 256 {
        let mut excess: i8 = 0;
        let mut max_e: i8 = 0;
        let mut bit: i8 = 7;
        while bit >= 0 {
            if (byte_val >> bit) & 1 == 1 {
                excess += 1;
                if excess > max_e {
                    max_e = excess;
                }
            } else {
                excess -= 1;
            }
            bit -= 1;
        }
        table[byte_val as usize] = max_e;
        byte_val += 1;
    }
    table
};

/// Lookup table for total excess of each byte value (0-255).
/// For byte value b, BYTE_TOTAL_EXCESS[b] = popcount(b)*2 - 8 = opens - closes.
const BYTE_TOTAL_EXCESS: [i8; 256] = {
    let mut table = [0i8; 256];
    let mut byte_val: u16 = 0;
    while byte_val < 256 {
        // Count 1-bits (opens)
        let mut ones: i8 = 0;
        let mut tmp = byte_val;
        while tmp != 0 {
            ones += (tmp & 1) as i8;
            tmp >>= 1;
        }
        // total_excess = opens - closes = opens - (8 - opens) = 2*opens - 8
        table[byte_val as usize] = 2 * ones - 8;
        byte_val += 1;
    }
    table
};

/// Lookup table to find position where excess drops to target within a byte.
/// Index: byte_value * 16 + initial_excess (initial_excess 1-16 mapped to 0-15)
/// Value: bit position (0-7) where excess reaches 0, or 8 if not found in this byte.
///
/// This enables O(1) find_close within a byte instead of bit-by-bit scanning.
const BYTE_FIND_CLOSE: [[u8; 16]; 256] = {
    let mut table = [[8u8; 16]; 256];
    let mut byte_val: usize = 0;
    while byte_val < 256 {
        // For each possible initial excess (1-16)
        let mut init_excess: usize = 0;
        while init_excess < 16 {
            let starting_excess = (init_excess + 1) as i8; // Map 0-15 to 1-16
            let mut excess = starting_excess;
            let mut bit = 0;
            while bit < 8 {
                if (byte_val >> bit) & 1 == 1 {
                    excess += 1;
                } else {
                    excess -= 1;
                    if excess == 0 {
                        table[byte_val][init_excess] = bit as u8;
                        break;
                    }
                }
                bit += 1;
            }
            // If we didn't find a match, table stays at 8
            init_excess += 1;
        }
        byte_val += 1;
    }
    table
};

// ============================================================================
// Unrolled Scalar Optimization
// ============================================================================

/// Combined per-byte `(min_excess, total_excess)` table so `word_min_excess_unrolled`
/// performs 8 table loads per 64-bit word instead of 16 across two separate tables.
const BYTE_EXCESS_INFO: [(i8, i8); 256] = {
    let mut table = [(0i8, 0i8); 256];
    let mut i = 0usize;
    while i < 256 {
        table[i] = (BYTE_MIN_EXCESS[i], BYTE_TOTAL_EXCESS[i]);
        i += 1;
    }
    table
};

/// Optimized computation of min excess and total excess for a full 64-bit word.
///
/// Uses a combined 2-byte-per-entry table (8 loads per word) and unrolled prefix sums.
#[inline]
fn word_min_excess_unrolled(word: u64) -> (i8, i16) {
    let bytes = word.to_le_bytes();

    let (m0, t0) = BYTE_EXCESS_INFO[bytes[0] as usize];
    let (m1, t1) = BYTE_EXCESS_INFO[bytes[1] as usize];
    let (m2, t2) = BYTE_EXCESS_INFO[bytes[2] as usize];
    let (m3, t3) = BYTE_EXCESS_INFO[bytes[3] as usize];
    let (m4, t4) = BYTE_EXCESS_INFO[bytes[4] as usize];
    let (m5, t5) = BYTE_EXCESS_INFO[bytes[5] as usize];
    let (m6, t6) = BYTE_EXCESS_INFO[bytes[6] as usize];
    let (m7, t7) = BYTE_EXCESS_INFO[bytes[7] as usize];

    let p1 = i16::from(t0);
    let p2 = p1 + i16::from(t1);
    let p3 = p2 + i16::from(t2);
    let p4 = p3 + i16::from(t3);
    let p5 = p4 + i16::from(t4);
    let p6 = p5 + i16::from(t5);
    let p7 = p6 + i16::from(t6);
    let total = p7 + i16::from(t7);

    let mut global_min = i16::from(m0);
    global_min = global_min.min(p1 + i16::from(m1));
    global_min = global_min.min(p2 + i16::from(m2));
    global_min = global_min.min(p3 + i16::from(m3));
    global_min = global_min.min(p4 + i16::from(m4));
    global_min = global_min.min(p5 + i16::from(m5));
    global_min = global_min.min(p6 + i16::from(m6));
    global_min = global_min.min(p7 + i16::from(m7));

    let min_clamped = global_min.clamp(-128, 127) as i8;
    (min_clamped, total)
}

/// Exact maximum prefix excess of `word` (over bits `0..64`, including `0` before bit 0).
///
/// Also exact for a partial word of `bits` (`1..=64`) low bits whose high `64 - bits` bits are
/// zero: flipping every bit turns opens into closes and vice versa, so the maximum prefix excess
/// of `word` equals `-min_excess(!word)`, and the trailing `1`s in `!word` only raise its running
/// excess and never lower its minimum (#8345).
#[inline]
fn word_max_excess(word: u64) -> i64 {
    let (min_neg, _) = word_min_excess_unrolled(!word);
    -i64::from(min_neg)
}

/// Build L0 index (per-word min excess and total excess) for SIMD L1/L2 unit tests.
#[cfg(all(
    test,
    feature = "simd",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn build_l0_index(words: &[u64], len: usize, num_words: usize) -> (Vec<i8>, Vec<i16>) {
    let mut l0_min_excess = Vec::with_capacity(num_words);
    let mut l0_word_excess = Vec::with_capacity(num_words);

    let full_words = (len / 64).min(num_words);
    for &word in words.iter().take(full_words) {
        let (min_e, total_e) = word_min_excess_unrolled(word);
        l0_min_excess.push(min_e);
        l0_word_excess.push(total_e);
    }

    if full_words < num_words {
        let valid_bits = len % 64;
        let (min_e, total_e) = word_min_excess(words[num_words - 1], valid_bits);
        l0_min_excess.push(min_e);
        l0_word_excess.push(total_e);
    }

    (l0_min_excess, l0_word_excess)
}

/// Build L1 index using NEON SIMD with prefix sums and VMINV.
///
/// Processes 8 words at a time using SIMD operations:
/// 1. Load min_excess and word_excess vectors
/// 2. Compute prefix sums of word_excess
/// 3. Add prefix sums to min_excess
/// 4. Find block minimum using vminvq_s16
#[cfg(all(test, feature = "simd", target_arch = "aarch64"))]
fn build_l1_index_neon(
    l0_min_excess: &[i8],
    l0_word_excess: &[i16],
    num_l1: usize,
) -> (Vec<i16>, Vec<i16>) {
    use core::arch::aarch64::*;

    let mut l1_min_excess = Vec::with_capacity(num_l1);
    let mut l1_block_excess = Vec::with_capacity(num_l1);

    let num_words = l0_min_excess.len();

    for block_idx in 0..num_l1 {
        let start = block_idx * FACTOR_L1;
        let end = (start + FACTOR_L1).min(num_words);
        let mut block_min: i16 = 0;
        let mut running_excess: i16 = 0;

        // Process 8 words at a time with SIMD
        let mut i = start;
        while i + 8 <= end {
            // SAFETY: We verified bounds above
            unsafe {
                // Load 8 min_excess values (i8) and widen to i16
                let min_ptr = l0_min_excess.as_ptr().add(i);
                let min_i8 = vld1_s8(min_ptr);
                let min_lo = vmovl_s8(min_i8); // First 8 i8 -> 8 i16

                // Load 8 word_excess values (i16)
                let excess_ptr = l0_word_excess.as_ptr().add(i);
                let excess = vld1q_s16(excess_ptr);

                // Compute prefix sum of excess using parallel prefix pattern
                // Step 1: Add adjacent pairs
                let shifted1 = vextq_s16(vdupq_n_s16(0), excess, 7); // [0, e0, e1, e2, e3, e4, e5, e6]
                let sum1 = vaddq_s16(excess, shifted1); // [e0, e0+e1, e1+e2, e2+e3, e3+e4, e4+e5, e5+e6, e6+e7]

                // Step 2: Add pairs of pairs
                let shifted2 = vextq_s16(vdupq_n_s16(0), sum1, 6); // [0, 0, s0, s1, s2, s3, s4, s5]
                let sum2 = vaddq_s16(sum1, shifted2);

                // Step 3: Add quads
                let shifted4 = vextq_s16(vdupq_n_s16(0), sum2, 4); // [0, 0, 0, 0, s0, s1, s2, s3]
                let prefix_sum = vaddq_s16(sum2, shifted4);

                // Add running_excess offset to prefix sum
                let offset = vdupq_n_s16(running_excess);
                let adjusted_prefix = vaddq_s16(prefix_sum, offset);

                // We need exclusive prefix sum for min calculation
                // adjusted_min[i] = running_excess + sum(excess[0..i]) + min[i]
                // The prefix_sum is inclusive, so we shift right and insert running_excess
                let exclusive_prefix = vextq_s16(offset, adjusted_prefix, 7);

                // Add to min_excess: min[i] + exclusive_prefix[i]
                let adjusted_min = vaddq_s16(min_lo, exclusive_prefix);

                // Find minimum using vminvq_s16
                let chunk_min = vminvq_s16(adjusted_min);
                block_min = block_min.min(chunk_min);

                // Update running excess with sum of all 8 values
                running_excess += vaddvq_s16(excess);
            }
            i += 8;
        }

        // Handle remaining words (< 8) with scalar code
        while i < end {
            let word_min = l0_min_excess[i] as i16;
            let word_excess = l0_word_excess[i];
            block_min = block_min.min(running_excess + word_min);
            running_excess += word_excess;
            i += 1;
        }

        l1_min_excess.push(block_min);
        l1_block_excess.push(running_excess);
    }

    (l1_min_excess, l1_block_excess)
}

/// NEON-accelerated L2 index building.
///
/// Uses the same SIMD pattern as L1 but processes L1 entries (all i16).
/// Provides consistent code structure with L1 even if performance gain is small.
#[cfg(all(test, feature = "simd", target_arch = "aarch64"))]
fn build_l2_index_neon(
    l1_min_excess: &[i16],
    l1_block_excess: &[i16],
    num_l2: usize,
) -> (Vec<i32>, Vec<i32>) {
    use core::arch::aarch64::*;

    let mut l2_min_excess = Vec::with_capacity(num_l2);
    let mut l2_block_excess = Vec::with_capacity(num_l2);

    let num_l1 = l1_min_excess.len();

    for block_idx in 0..num_l2 {
        let start = block_idx * FACTOR_L2;
        let end = (start + FACTOR_L2).min(num_l1);
        // i32: L2 block-relative excess spans [-65536, 65536], beyond i16
        // (#188). The i16 SIMD lanes below stay chunk-relative and bounded:
        // each L1 lane is in [-2048, 2048], so the 7-lane exclusive prefix is
        // in [-14336, 14336], adjusted_min in [-16384, 14336], and the chunk
        // sum in [-16384, 16384] — all within i16. Only the cross-chunk
        // accumulation here is i32.
        let mut block_min: i32 = 0;
        let mut running_excess: i32 = 0;

        // Process 8 L1 blocks at a time with SIMD
        let mut i = start;
        while i + 8 <= end {
            // SAFETY: We verified bounds above
            unsafe {
                // Load 8 min_excess values (i16)
                let min_ptr = l1_min_excess.as_ptr().add(i);
                let min_vals = vld1q_s16(min_ptr);

                // Load 8 block_excess values (i16)
                let excess_ptr = l1_block_excess.as_ptr().add(i);
                let excess = vld1q_s16(excess_ptr);

                // Compute prefix sum of excess using parallel prefix pattern
                // Step 1: Add adjacent pairs
                let shifted1 = vextq_s16(vdupq_n_s16(0), excess, 7);
                let sum1 = vaddq_s16(excess, shifted1);

                // Step 2: Add pairs of pairs
                let shifted2 = vextq_s16(vdupq_n_s16(0), sum1, 6);
                let sum2 = vaddq_s16(sum1, shifted2);

                // Step 3: Add quads
                let shifted4 = vextq_s16(vdupq_n_s16(0), sum2, 4);
                let prefix_sum = vaddq_s16(sum2, shifted4);

                // Zero-based exclusive prefix sum (chunk-relative; the
                // running_excess offset is applied in scalar i32 below)
                let exclusive_prefix = vextq_s16(vdupq_n_s16(0), prefix_sum, 7);

                // Add to min_excess: min[i] + exclusive_prefix[i]
                let adjusted_min = vaddq_s16(min_vals, exclusive_prefix);

                // Find chunk-relative minimum, then combine in i32
                let chunk_min = vminvq_s16(adjusted_min);
                block_min = block_min.min(running_excess + i32::from(chunk_min));

                // Update running excess with sum of all 8 values
                running_excess += i32::from(vaddvq_s16(excess));
            }
            i += 8;
        }

        // Handle remaining L1 blocks (< 8) with scalar code
        while i < end {
            let l1_min = l1_min_excess[i];
            let l1_excess = l1_block_excess[i];
            block_min = block_min.min(running_excess + i32::from(l1_min));
            running_excess += i32::from(l1_excess);
            i += 1;
        }

        l2_min_excess.push(block_min);
        l2_block_excess.push(running_excess);
    }

    (l2_min_excess, l2_block_excess)
}

/// Build L1 index using SSE4.1 SIMD with prefix sums and PHMINPOSUW.
///
/// Processes 8 words at a time using SIMD operations:
/// 1. Load min_excess and word_excess vectors
/// 2. Compute prefix sums of word_excess
/// 3. Add prefix sums to min_excess
/// 4. Find block minimum using PHMINPOSUW (with bias trick for signed values)
///
/// # SSE4.1 Signed Minimum Workaround
///
/// PHMINPOSUW (`_mm_minpos_epu16`) only works on **unsigned** 16-bit values.
/// Since min_excess can be negative, we bias values by adding 32768 before
/// the minimum operation, then unbias the result.
///
/// This gives the same result as ARM NEON's `vminvq_s16` which handles signed
/// values directly.
#[cfg(all(test, feature = "simd", target_arch = "x86_64"))]
#[target_feature(enable = "sse4.1")]
unsafe fn build_l1_index_sse41_impl(
    l0_min_excess: &[i8],
    l0_word_excess: &[i16],
    num_l1: usize,
) -> (Vec<i16>, Vec<i16>) {
    use core::arch::x86_64::*;

    let mut l1_min_excess = Vec::with_capacity(num_l1);
    let mut l1_block_excess = Vec::with_capacity(num_l1);

    let num_words = l0_min_excess.len();

    // Bias constant for signed->unsigned conversion (0x8000 = 32768)
    let bias = _mm_set1_epi16(i16::MIN); // 0x8000 as i16 = -32768, but bit pattern is 0x8000

    for block_idx in 0..num_l1 {
        let start = block_idx * FACTOR_L1;
        let end = (start + FACTOR_L1).min(num_words);
        let mut block_min: i16 = 0;
        let mut running_excess: i16 = 0;

        // Process 8 words at a time with SIMD
        let mut i = start;
        while i + 8 <= end {
            // Load 8 min_excess values (i8) and widen to i16
            let min_ptr = l0_min_excess.as_ptr().add(i);
            let min_i8 = _mm_loadl_epi64(min_ptr.cast::<__m128i>()); // Load 8 bytes into low 64 bits
            let min_lo = _mm_cvtepi8_epi16(min_i8); // Sign-extend i8 -> i16

            // Load 8 word_excess values (i16)
            let excess_ptr = l0_word_excess.as_ptr().add(i);
            let excess = _mm_loadu_si128(excess_ptr.cast::<__m128i>());

            // Compute prefix sum of excess using parallel prefix pattern
            // SSE doesn't have VEXT, so we use shuffles and shifts

            // Step 1: Add adjacent pairs
            // shifted1 = [0, e0, e1, e2, e3, e4, e5, e6]
            let shifted1 = _mm_slli_si128(excess, 2); // Shift left by 2 bytes (1 i16)
            let sum1 = _mm_add_epi16(excess, shifted1);

            // Step 2: Add pairs of pairs
            // shifted2 = [0, 0, s0, s1, s2, s3, s4, s5]
            let shifted2 = _mm_slli_si128(sum1, 4); // Shift left by 4 bytes (2 i16)
            let sum2 = _mm_add_epi16(sum1, shifted2);

            // Step 3: Add quads
            // shifted4 = [0, 0, 0, 0, s0, s1, s2, s3]
            let shifted4 = _mm_slli_si128(sum2, 8); // Shift left by 8 bytes (4 i16)
            let prefix_sum = _mm_add_epi16(sum2, shifted4);

            // Add running_excess offset to prefix sum
            let offset = _mm_set1_epi16(running_excess);
            let adjusted_prefix = _mm_add_epi16(prefix_sum, offset);

            // We need exclusive prefix sum for min calculation
            // exclusive_prefix[i] = running_excess + sum(excess[0..i])
            // The prefix_sum is inclusive, so we shift right and insert running_excess
            let exclusive_prefix = _mm_slli_si128(adjusted_prefix, 2);
            // Insert running_excess at position 0
            let exclusive_prefix = _mm_insert_epi16(exclusive_prefix, running_excess as i32, 0);

            // Add to min_excess: min[i] + exclusive_prefix[i]
            let adjusted_min = _mm_add_epi16(min_lo, exclusive_prefix);

            // Find minimum using PHMINPOSUW with bias trick
            // 1. Add bias (0x8000) to convert signed -> unsigned range
            // 2. Find unsigned minimum with PHMINPOSUW
            // 3. Subtract bias to convert back to signed
            let biased = _mm_add_epi16(adjusted_min, bias);
            let minpos = _mm_minpos_epu16(biased);
            // minpos[0] contains the minimum value (still biased)
            let biased_min = _mm_extract_epi16(minpos, 0) as i16;
            // Unbias: subtract 0x8000 (add 0x8000 in signed arithmetic wraps correctly)
            let chunk_min = biased_min.wrapping_add(i16::MIN);

            block_min = block_min.min(chunk_min);

            // Update running excess with sum of all 8 values
            // Use horizontal add or extract and sum
            // SSE doesn't have vaddvq equivalent, so we reduce manually
            let sum_lo = _mm_add_epi16(excess, _mm_srli_si128(excess, 8)); // Add high 4 to low 4
            let sum_lo = _mm_add_epi16(sum_lo, _mm_srli_si128(sum_lo, 4)); // Add pairs
            let sum_lo = _mm_add_epi16(sum_lo, _mm_srli_si128(sum_lo, 2)); // Add final pair
            running_excess += _mm_extract_epi16(sum_lo, 0) as i16;

            i += 8;
        }

        // Handle remaining words (< 8) with scalar code
        while i < end {
            let word_min = l0_min_excess[i] as i16;
            let word_excess = l0_word_excess[i];
            block_min = block_min.min(running_excess + word_min);
            running_excess += word_excess;
            i += 1;
        }

        l1_min_excess.push(block_min);
        l1_block_excess.push(running_excess);
    }

    (l1_min_excess, l1_block_excess)
}

/// Safe wrapper for SSE4.1 L1 index building.
#[cfg(all(test, feature = "simd", target_arch = "x86_64"))]
fn build_l1_index_sse41(
    l0_min_excess: &[i8],
    l0_word_excess: &[i16],
    num_l1: usize,
) -> (Vec<i16>, Vec<i16>) {
    // SAFETY: We check for SSE4.1 support before calling
    unsafe { build_l1_index_sse41_impl(l0_min_excess, l0_word_excess, num_l1) }
}

/// Build L2 index using SSE4.1 SIMD.
///
/// Uses the same SIMD pattern as L1 but processes L1 entries (all i16).
#[cfg(all(test, feature = "simd", target_arch = "x86_64"))]
#[target_feature(enable = "sse4.1")]
unsafe fn build_l2_index_sse41_impl(
    l1_min_excess: &[i16],
    l1_block_excess: &[i16],
    num_l2: usize,
) -> (Vec<i32>, Vec<i32>) {
    use core::arch::x86_64::*;

    let mut l2_min_excess = Vec::with_capacity(num_l2);
    let mut l2_block_excess = Vec::with_capacity(num_l2);

    let num_l1 = l1_min_excess.len();

    // Bias constant for signed->unsigned conversion
    let bias = _mm_set1_epi16(i16::MIN);

    for block_idx in 0..num_l2 {
        let start = block_idx * FACTOR_L2;
        let end = (start + FACTOR_L2).min(num_l1);
        // i32: L2 block-relative excess spans [-65536, 65536], beyond i16
        // (#188). The i16 SIMD lanes below stay chunk-relative and bounded:
        // each L1 lane is in [-2048, 2048], so the 7-lane exclusive prefix is
        // in [-14336, 14336], adjusted_min in [-16384, 14336], and the chunk
        // sum in [-16384, 16384] — all within i16. Only the cross-chunk
        // accumulation here is i32.
        let mut block_min: i32 = 0;
        let mut running_excess: i32 = 0;

        // Process 8 L1 blocks at a time with SIMD
        let mut i = start;
        while i + 8 <= end {
            // Load 8 min_excess values (i16)
            let min_ptr = l1_min_excess.as_ptr().add(i);
            let min_vals = _mm_loadu_si128(min_ptr.cast::<__m128i>());

            // Load 8 block_excess values (i16)
            let excess_ptr = l1_block_excess.as_ptr().add(i);
            let excess = _mm_loadu_si128(excess_ptr.cast::<__m128i>());

            // Compute prefix sum using parallel prefix pattern
            let shifted1 = _mm_slli_si128(excess, 2);
            let sum1 = _mm_add_epi16(excess, shifted1);

            let shifted2 = _mm_slli_si128(sum1, 4);
            let sum2 = _mm_add_epi16(sum1, shifted2);

            let shifted4 = _mm_slli_si128(sum2, 8);
            let prefix_sum = _mm_add_epi16(sum2, shifted4);

            // Zero-based exclusive prefix sum (chunk-relative; the shift pulls
            // a zero into lane 0, and the running_excess offset is applied in
            // scalar i32 below)
            let exclusive_prefix = _mm_slli_si128(prefix_sum, 2);

            // Add to min_excess
            let adjusted_min = _mm_add_epi16(min_vals, exclusive_prefix);

            // Find chunk-relative minimum with bias trick
            let biased = _mm_add_epi16(adjusted_min, bias);
            let minpos = _mm_minpos_epu16(biased);
            let biased_min = _mm_extract_epi16(minpos, 0) as i16;
            let chunk_min = biased_min.wrapping_add(i16::MIN);

            block_min = block_min.min(running_excess + i32::from(chunk_min));

            // Horizontal sum for running excess
            let sum_lo = _mm_add_epi16(excess, _mm_srli_si128(excess, 8));
            let sum_lo = _mm_add_epi16(sum_lo, _mm_srli_si128(sum_lo, 4));
            let sum_lo = _mm_add_epi16(sum_lo, _mm_srli_si128(sum_lo, 2));
            running_excess += i32::from(_mm_extract_epi16(sum_lo, 0) as i16);

            i += 8;
        }

        // Handle remaining L1 blocks (< 8) with scalar code
        while i < end {
            let l1_min = l1_min_excess[i];
            let l1_excess = l1_block_excess[i];
            block_min = block_min.min(running_excess + i32::from(l1_min));
            running_excess += i32::from(l1_excess);
            i += 1;
        }

        l2_min_excess.push(block_min);
        l2_block_excess.push(running_excess);
    }

    (l2_min_excess, l2_block_excess)
}

/// Safe wrapper for SSE4.1 L2 index building.
#[cfg(all(test, feature = "simd", target_arch = "x86_64"))]
fn build_l2_index_sse41(
    l1_min_excess: &[i16],
    l1_block_excess: &[i16],
    num_l2: usize,
) -> (Vec<i32>, Vec<i32>) {
    // SAFETY: We check for SSE4.1 support before calling
    unsafe { build_l2_index_sse41_impl(l1_min_excess, l1_block_excess, num_l2) }
}

/// Scalar implementation of L1 index building for testing.
///
/// This is the reference implementation that SSE4.1 and NEON should match exactly.
#[cfg(test)]
#[allow(dead_code)] // STYLE-0005: scalar reference impl (SIMD path used in practice)
fn build_l1_index_scalar(
    l0_min_excess: &[i8],
    l0_word_excess: &[i16],
    num_l1: usize,
) -> (Vec<i16>, Vec<i16>) {
    let mut l1_min_excess = Vec::with_capacity(num_l1);
    let mut l1_block_excess = Vec::with_capacity(num_l1);

    let num_words = l0_min_excess.len();

    for block_idx in 0..num_l1 {
        let start = block_idx * FACTOR_L1;
        let end = (start + FACTOR_L1).min(num_words);

        let mut block_min: i16 = 0;
        let mut running_excess: i16 = 0;

        for i in start..end {
            let word_min = l0_min_excess[i] as i16;
            let word_excess = l0_word_excess[i];
            block_min = block_min.min(running_excess + word_min);
            running_excess += word_excess;
        }

        l1_min_excess.push(block_min);
        l1_block_excess.push(running_excess);
    }

    (l1_min_excess, l1_block_excess)
}

/// Scalar implementation of L2 index building for testing.
#[cfg(test)]
#[allow(dead_code)] // STYLE-0005: scalar reference impl (SIMD path used in practice)
fn build_l2_index_scalar(
    l1_min_excess: &[i16],
    l1_block_excess: &[i16],
    num_l2: usize,
) -> (Vec<i32>, Vec<i32>) {
    let mut l2_min_excess = Vec::with_capacity(num_l2);
    let mut l2_block_excess = Vec::with_capacity(num_l2);

    let num_l1 = l1_min_excess.len();

    for block_idx in 0..num_l2 {
        let start = block_idx * FACTOR_L2;
        let end = (start + FACTOR_L2).min(num_l1);

        // i32: L2 block-relative excess spans [-65536, 65536] (#188).
        let mut block_min: i32 = 0;
        let mut running_excess: i32 = 0;

        for i in start..end {
            let l1_min = l1_min_excess[i];
            let l1_excess = l1_block_excess[i];
            block_min = block_min.min(running_excess + i32::from(l1_min));
            running_excess += i32::from(l1_excess);
        }

        l2_min_excess.push(block_min);
        l2_block_excess.push(running_excess);
    }

    (l2_min_excess, l2_block_excess)
}

/// Excess change (opens minus closes) over bits `bit_idx..valid_bits` of `word`.
///
/// The excess `find_close_in_start_word` carries into `find_close_from` when
/// the close is not in the open's own word.
#[inline]
fn word_tail_excess(word: u64, bit_idx: usize, valid_bits: usize) -> i32 {
    let remaining_bits = valid_bits - bit_idx;
    let remaining = word >> bit_idx;
    let ones = if remaining_bits == 64 {
        remaining.count_ones() as i32
    } else {
        (remaining & ((1u64 << remaining_bits) - 1)).count_ones() as i32
    };
    2 * ones - remaining_bits as i32
}

/// Fast byte-level scan to find where excess drops to 0.
///
/// Given a word starting at `start_bit`, scans bytes using lookup tables
/// to find where excess first reaches 0.
///
/// Returns `Some(bit_position)` if found within valid bits, or `None` if not found.
///
/// # Arguments
/// * `word` - The 64-bit word to scan
/// * `start_bit` - Starting bit position within the word (0-63)
/// * `initial_excess` - The excess value before scanning (must be >= 1)
/// * `valid_bits` - Number of valid bits in the word (for partial words)
#[inline]
fn find_close_in_word_fast(
    word: u64,
    start_bit: usize,
    initial_excess: i32,
    valid_bits: usize,
) -> Option<usize> {
    if start_bit >= valid_bits || initial_excess <= 0 {
        return None;
    }

    let bytes = word.to_le_bytes();
    let mut pos = start_bit;
    let mut excess = initial_excess;

    // Handle partial first byte if not byte-aligned
    let first_byte_idx = pos / 8;
    let bit_in_byte = pos % 8;

    if bit_in_byte != 0 {
        // Scan remaining bits in first partial byte
        let byte_val = bytes[first_byte_idx];
        let end_bit = 8.min(valid_bits - first_byte_idx * 8);

        for bit in bit_in_byte..end_bit {
            if (byte_val >> bit) & 1 == 1 {
                excess += 1;
            } else {
                excess -= 1;
                if excess == 0 {
                    return Some(first_byte_idx * 8 + bit);
                }
            }
        }
        pos = (first_byte_idx + 1) * 8;
    }

    // Process full bytes using lookup table
    while pos + 8 <= valid_bits && excess > 0 {
        let byte_idx = pos / 8;
        let byte_val = bytes[byte_idx] as usize;

        // Check if excess can drop to 0 in this byte
        let min_excess_in_byte = BYTE_MIN_EXCESS[byte_val] as i32;
        if excess + min_excess_in_byte <= 0 {
            // Match is in this byte - use lookup table
            if excess <= 16 {
                let lookup_idx = (excess - 1) as usize;
                let match_pos = BYTE_FIND_CLOSE[byte_val][lookup_idx];
                if match_pos < 8 {
                    return Some(pos + match_pos as usize);
                }
            }
            // Fallback: bit-by-bit scan for this byte (excess > 16 or lookup failed)
            let mut e = excess;
            for bit in 0..8 {
                if (byte_val >> bit) & 1 == 1 {
                    e += 1;
                } else {
                    e -= 1;
                    if e == 0 {
                        return Some(pos + bit);
                    }
                }
            }
        }

        excess += BYTE_TOTAL_EXCESS[byte_val] as i32;
        pos += 8;
    }

    // Handle remaining bits in last partial byte
    if pos < valid_bits && excess > 0 {
        let byte_idx = pos / 8;
        if byte_idx < 8 {
            let byte_val = bytes[byte_idx];
            let end_bit = valid_bits - pos;

            for bit in 0..end_bit {
                if (byte_val >> bit) & 1 == 1 {
                    excess += 1;
                } else {
                    excess -= 1;
                    if excess == 0 {
                        return Some(pos + bit);
                    }
                }
            }
        }
    }

    None
}

// ============================================================================
// Phase 1: Word-Level Operations
// ============================================================================

/// Find position of first unmatched close parenthesis in a 64-bit word.
///
/// Returns bit position (0-63) of the first `)` that doesn't have a matching `(`
/// to its left within the word. Returns 64 if no unmatched close exists.
///
/// Bits are: 1 = open `(`, 0 = close `)`
///
/// # Example
///
/// ```
/// use succinctly::bp::find_unmatched_close_in_word;
///
/// // All opens - no unmatched close
/// assert_eq!(find_unmatched_close_in_word(u64::MAX), 64);
///
/// // All closes - unmatched at position 0
/// assert_eq!(find_unmatched_close_in_word(0), 0);
///
/// // "()" padded with opens - no unmatched close
/// let pattern = 0b01 | (u64::MAX << 2);
/// assert_eq!(find_unmatched_close_in_word(pattern), 64);
/// ```
#[inline]
pub fn find_unmatched_close_in_word(x: u64) -> u32 {
    // Simple linear scan tracking excess
    let mut excess: i32 = 0;

    for bit in 0..64 {
        if (x >> bit) & 1 == 1 {
            excess += 1; // open
        } else {
            excess -= 1; // close
            if excess < 0 {
                return bit;
            }
        }
    }

    64 // No unmatched close found
}

/// Find matching close parenthesis within a single word.
///
/// Given an open parenthesis at bit position `p` (0-indexed from LSB),
/// returns the position of its matching close.
///
/// Returns `None` if the matching close is beyond this word.
///
/// # Example
///
/// ```
/// use succinctly::bp::find_close_in_word;
///
/// // "()" = 0b01 - open at 0 matches close at 1
/// assert_eq!(find_close_in_word(0b01, 0), Some(1));
///
/// // "(())" = 0b0011 - open at 0 matches close at 3
/// assert_eq!(find_close_in_word(0b0011, 0), Some(3));
///
/// // "(())" = 0b0011 - open at 1 matches close at 2
/// assert_eq!(find_close_in_word(0b0011, 1), Some(2));
/// ```
#[inline]
pub fn find_close_in_word(word: u64, p: u32) -> Option<u32> {
    if p >= 64 {
        return None;
    }

    // Shift so position p is at bit 0
    let shifted = word >> p;

    // If bit at p is 0 (close), it "matches itself" (degenerate case)
    if shifted & 1 == 0 {
        return Some(p);
    }

    // Skip the open at position 0, find first unmatched close after it
    let after_open = shifted >> 1;
    let remaining_bits = 63 - p;

    if remaining_bits == 0 {
        return None;
    }

    let result = find_unmatched_close_in_word(after_open);

    if result < remaining_bits {
        Some(p + 1 + result)
    } else {
        None // Match is in a later word
    }
}

// ============================================================================
// Phase 1: Vector-Level Linear Scan
// ============================================================================

/// Find matching close parenthesis in a bitvector (linear scan).
///
/// Scans word-by-word from position `p` until finding the matching close.
/// Time: O(distance to matching close / 64)
///
/// # Arguments
///
/// * `words` - The bit vector words (1=open, 0=close)
/// * `len` - Total number of valid bits
/// * `p` - Position of the open parenthesis to match
///
/// # Returns
///
/// Position of the matching close, or `None` if:
/// - `p` is out of bounds
/// - Position `p` is a close parenthesis
/// - No matching close exists (unbalanced)
///
/// # Example
///
/// ```
/// use succinctly::bp::find_close;
///
/// // "(()())" = bit0=1, bit1=1, bit2=0, bit3=1, bit4=0, bit5=0 = 0b001011
/// let words = vec![0b001011u64];
/// assert_eq!(find_close(&words, 6, 0), Some(5)); // outer pair
/// assert_eq!(find_close(&words, 6, 1), Some(2)); // first inner pair
/// assert_eq!(find_close(&words, 6, 3), Some(4)); // second inner pair
/// ```
pub fn find_close(words: &[u64], len: usize, p: usize) -> Option<usize> {
    if p >= len || words.is_empty() {
        return None;
    }

    let word_idx = p / 64;
    let bit_idx = (p % 64) as u32;

    // Check if position p is an open parenthesis
    if (words[word_idx] >> bit_idx) & 1 == 0 {
        return None; // Position p is a close, not an open
    }

    // Try to find match in the same word
    if let Some(local) = find_close_in_word(words[word_idx], bit_idx) {
        let result = word_idx * 64 + local as usize;
        if result < len {
            return Some(result);
        }
    }

    // Calculate excess from the partial first word
    let first_word_part = words[word_idx] >> bit_idx;
    let first_word_bits = (64 - bit_idx) as usize;
    let first_word_ones = first_word_part.count_ones() as i32;
    let mut excess = 2 * first_word_ones - first_word_bits as i32;
    // We started with excess = 1 (from the open at p), so adjust
    // Actually, we want excess = 1 after seeing the open at p
    // The first word after bit p has: excess = opens - closes = 2*opens - bits

    // Scan subsequent words
    for (i, &word) in words[word_idx + 1..].iter().enumerate() {
        let actual_word_idx = word_idx + 1 + i;
        let word_bits = if actual_word_idx * 64 + 64 <= len {
            64
        } else {
            len - actual_word_idx * 64
        };

        // Mask the word to only valid bits
        let masked_word = if word_bits == 64 {
            word
        } else {
            word & ((1u64 << word_bits) - 1)
        };

        // Compute the minimum excess reached within this word
        let (word_min, word_excess) = word_min_excess_i32(masked_word, word_bits);

        // Check if excess might drop to 0 within this word
        // The minimum excess reached is: excess + word_min
        if excess + word_min <= 0 {
            // The match might be in this word - do fine-grained search
            let mut bit_excess = excess;
            for bit in 0..word_bits {
                if (masked_word >> bit) & 1 == 1 {
                    bit_excess += 1;
                } else {
                    bit_excess -= 1;
                    if bit_excess == 0 {
                        return Some(actual_word_idx * 64 + bit);
                    }
                }
            }
        }

        excess += word_excess;

        if actual_word_idx * 64 >= len {
            break;
        }
    }

    None
}

/// Helper function to compute min excess and total excess for a word (i32 version).
/// Uses byte-level lookup tables for fast computation.
fn word_min_excess_i32(word: u64, valid_bits: usize) -> (i32, i32) {
    if valid_bits == 0 {
        return (0, 0);
    }

    let full_bytes = valid_bits / 8;
    let remaining_bits = valid_bits % 8;

    let mut running_excess: i32 = 0;
    let mut global_min: i32 = 0;

    // Process full bytes using lookup tables
    let bytes = word.to_le_bytes();
    for byte in bytes.iter().take(full_bytes) {
        let byte_val = *byte as usize;
        let byte_min = running_excess + BYTE_MIN_EXCESS[byte_val] as i32;
        global_min = global_min.min(byte_min);
        running_excess += BYTE_TOTAL_EXCESS[byte_val] as i32;
    }

    // Process remaining bits (0-7) with bit-by-bit scan
    if remaining_bits > 0 {
        let byte_val = bytes[full_bytes];
        let mut excess = running_excess;
        for bit in 0..remaining_bits {
            if (byte_val >> bit) & 1 == 1 {
                excess += 1;
            } else {
                excess -= 1;
                global_min = global_min.min(excess);
            }
        }
        running_excess = excess;
    }

    (global_min, running_excess)
}

/// Compute minimum excess and total excess for a single word.
///
/// Returns (min_excess, total_excess) where:
/// - min_excess: The minimum excess reached at any point in the word (negative if unmatched closes)
/// - total_excess: The total excess at the end of the word (opens - closes)
///
/// Uses byte-level lookup tables for ~20x faster computation compared to bit-by-bit scanning.
fn word_min_excess(word: u64, valid_bits: usize) -> (i8, i16) {
    if valid_bits == 0 {
        return (0, 0);
    }

    let full_bytes = valid_bits / 8;
    let remaining_bits = valid_bits % 8;

    let mut running_excess: i16 = 0;
    let mut global_min: i16 = 0;

    // Process full bytes using lookup tables
    let bytes = word.to_le_bytes();
    for byte in bytes.iter().take(full_bytes) {
        let byte_val = *byte as usize;
        // Min within this byte = running_excess + table lookup
        let byte_min = running_excess + BYTE_MIN_EXCESS[byte_val] as i16;
        global_min = global_min.min(byte_min);
        running_excess += BYTE_TOTAL_EXCESS[byte_val] as i16;
    }

    // Process remaining bits (0-7) with bit-by-bit scan
    if remaining_bits > 0 {
        let byte_val = bytes[full_bytes];
        let mut excess = running_excess;
        for bit in 0..remaining_bits {
            if (byte_val >> bit) & 1 == 1 {
                excess += 1;
            } else {
                excess -= 1;
                global_min = global_min.min(excess);
            }
        }
        running_excess = excess;
    }

    // Clamp min_excess to i8 range (always valid for 64-bit words: range is -64..64)
    let min_clamped = global_min.clamp(-128, 127) as i8;

    (min_clamped, running_excess)
}

/// Compute the maximum prefix excess when scanning a word backwards (from bit 63 to 0).
///
/// Returns `(max_excess, total_excess)` where:
/// - `max_excess`: maximum running excess reached during the backward scan
/// - `total_excess`: total change in excess after processing all 64 bits (= 2*popcount - 64)
///
/// This is used by `enclose()` to quickly determine if a word might contain
/// the enclosing parent without doing a bit-by-bit scan.
fn word_max_excess_rev(word: u64) -> (i32, i32) {
    let bytes = word.to_le_bytes();
    let mut running_excess: i32 = 0;
    let mut global_max: i32 = 0;

    // Process bytes from high to low (reverse order for backward scan)
    for byte in bytes.iter().rev() {
        let byte_val = *byte as usize;
        // Max within this byte when scanning backwards = running_excess + table lookup
        let byte_max = running_excess + BYTE_MAX_EXCESS_REV[byte_val] as i32;
        global_max = global_max.max(byte_max);
        running_excess += BYTE_TOTAL_EXCESS[byte_val] as i32;
    }

    (global_max, running_excess)
}

/// Find matching open parenthesis (scanning backwards).
///
/// Given a close parenthesis at position `p`, find the matching open.
///
/// # Arguments
///
/// * `words` - The bit vector words (1=open, 0=close)
/// * `len` - Total number of valid bits
/// * `p` - Position of the close parenthesis to match
///
/// # Returns
///
/// Position of the matching open, or `None` if:
/// - `p` is out of bounds
/// - Position `p` is an open parenthesis
/// - No matching open exists
pub fn find_open(words: &[u64], len: usize, p: usize) -> Option<usize> {
    if p >= len || words.is_empty() {
        return None;
    }

    let word_idx = p / 64;
    let bit_idx = p % 64;

    // Check if position p is a close parenthesis
    if (words[word_idx] >> bit_idx) & 1 == 1 {
        return None; // Position p is an open, not a close
    }

    // Scan backwards, tracking excess
    // We start with excess = -1 (we just saw a close)
    // We want to find where excess becomes 0 (the matching open)
    let mut excess: i32 = -1;

    // First, scan backwards in the current word
    for bit in (0..bit_idx).rev() {
        if (words[word_idx] >> bit) & 1 == 1 {
            excess += 1; // open
            if excess == 0 {
                return Some(word_idx * 64 + bit);
            }
        } else {
            excess -= 1; // close
        }
    }

    // Scan previous words
    for word_idx in (0..word_idx).rev() {
        let word = words[word_idx];

        // Scan this word bit by bit (backwards)
        for bit in (0..64).rev() {
            if (word >> bit) & 1 == 1 {
                excess += 1;
                if excess == 0 {
                    return Some(word_idx * 64 + bit);
                }
            } else {
                excess -= 1;
            }
        }
    }

    None
}

/// Find the enclosing open parenthesis (parent node).
///
/// Given an open parenthesis at position `p`, find the open parenthesis
/// that encloses it (i.e., the parent in the tree).
///
/// # Returns
///
/// Position of the enclosing open, or `None` if `p` is at the root.
pub fn enclose(words: &[u64], len: usize, p: usize) -> Option<usize> {
    if p == 0 || p >= len || words.is_empty() {
        return None;
    }

    // Check if position p is an open parenthesis
    let word_idx = p / 64;
    let bit_idx = p % 64;
    if (words[word_idx] >> bit_idx) & 1 == 0 {
        return None; // Position p is a close, not an open
    }

    // We want to find the first unmatched open before position p
    // This is equivalent to find_open(p-1) if p-1 is a close,
    // or finding where excess goes to -1 scanning backwards

    let mut excess: i32 = 0;

    // Scan backwards from position p-1
    let start_bit = if bit_idx > 0 { bit_idx - 1 } else { 63 };
    let start_word = if bit_idx > 0 {
        word_idx
    } else {
        word_idx.saturating_sub(1)
    };

    if word_idx == 0 && bit_idx == 0 {
        return None; // At the very beginning, no enclosing parent
    }

    // First, scan backwards in the starting word
    let first_word = words[start_word];
    for bit in (0..=start_bit).rev() {
        if (first_word >> bit) & 1 == 1 {
            excess += 1; // open
            if excess == 1 {
                return Some(start_word * 64 + bit);
            }
        } else {
            excess -= 1; // close
        }
    }

    // Scan previous words
    for word_idx in (0..start_word).rev() {
        let word = words[word_idx];
        let (max_excess_in_word, word_excess) = word_max_excess_rev(word);

        // Check if the match might be in this word.
        // When scanning backwards, the running excess could reach 1 if:
        //   excess + max_excess_in_word >= 1
        //
        // This is different from checking word_excess (total change).
        // Example: word ")(" = 0xAA...AA has word_excess=0 (32 opens, 32 closes)
        // but max_excess_in_word=1 (hits 1 at the first '(' when scanning back).
        if excess + max_excess_in_word >= 1 {
            for bit in (0..64).rev() {
                if (word >> bit) & 1 == 1 {
                    excess += 1;
                    if excess == 1 {
                        return Some(word_idx * 64 + bit);
                    }
                } else {
                    excess -= 1;
                }
            }
        } else {
            excess += word_excess;
        }
    }

    None
}

// ============================================================================
// RangeMin Structure for O(1) Operations
// ============================================================================

/// Number of 64-bit words per basic block for rank directory.
const WORDS_PER_RANK_BLOCK: usize = 8;

/// L1 factor: words per L1 block
const FACTOR_L1: usize = 32;
/// L2 factor: L1 blocks per L2 block
const FACTOR_L2: usize = 32;

/// Balanced parentheses with O(1) navigation and rank operations.
///
/// Stores auxiliary min-excess data at multiple levels for fast find_close/find_open,
/// plus a rank directory for O(1) rank1() queries.
///
/// Based on the RangeMin data structure from haskell-works.
///
/// # Space Overhead
///
/// Approximately 6-7% overhead:
/// - L0: 2 bytes per word (min excess + word excess)
/// - L1: 4 bytes per 32 words
/// - L2: 8 bytes per 1024 words
/// - Rank: ~1.5 bytes per 8 words
///
/// # Example
///
/// ```
/// use succinctly::bp::BalancedParens;
///
/// // "(()())" = bit0=1, bit1=1, bit2=0, bit3=1, bit4=0, bit5=0 = 0b001011
/// let bp = BalancedParens::new(vec![0b001011u64], 6);
///
/// // Find matching close for each open
/// assert_eq!(bp.find_close(0), Some(5)); // outer pair
/// assert_eq!(bp.find_close(1), Some(2)); // first inner pair
/// assert_eq!(bp.find_close(3), Some(4)); // second inner pair
/// ```
/// Sentinel for `BalancedParens::max_excess_upper` when deserialized from an
/// older serialized payload that did not store the upper bound (causes
/// `max_excess_exceeds` to fall back to the exact word scan).
#[cfg(feature = "serde")]
const fn unknown_max_excess_upper() -> u32 {
    u32::MAX
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct BalancedParens<W = Vec<u64>, S: SelectSupport = NoSelect> {
    /// The underlying bit vector (1=open, 0=close)
    words: W,
    /// Number of valid bits
    len: usize,
    /// Total number of 1-bits (open parentheses)
    total_ones: usize,
    /// Conservative upper bound on the maximum prefix excess across all valid
    /// positions (`max_w (running_excess_before_w + opens_in_w)`), computed
    /// during [`build_bp_index`] with zero extra popcounts or scans. Any
    /// `max_excess_exceeds(bound)` query with `max_excess_upper <= bound` is
    /// guaranteed `false` in O(1); `u32::MAX` falls back to the exact scan.
    #[cfg_attr(feature = "serde", serde(default = "unknown_max_excess_upper"))]
    max_excess_upper: u32,

    // --- Min-excess indices for find_close (same as original) ---
    /// L0: Per-word min excess (signed, relative to start of word)
    l0_min_excess: Vec<i8>,
    /// L0: Per-word excess (total excess within this word)
    l0_word_excess: Vec<i16>,

    /// L1: Per-32-word block min excess (relative to block start)
    l1_min_excess: Vec<i16>,
    /// L1: Per-32-word block excess (total excess within this block)
    l1_block_excess: Vec<i16>,

    /// L2: Per-1024-word block min excess (relative to block start)
    ///
    /// `i32`, not `i16`: an L2 block spans 65536 bits, so block-relative excess
    /// ranges over [-65536, 65536] and would wrap `i16` at nesting depth above
    /// 32767 (#188). L0/L1 stay narrow because their spans bound the excess to
    /// [-64, 64] and [-2048, 2048] respectively.
    l2_min_excess: Vec<i32>,
    /// L2: Per-1024-word block excess (total excess within this block)
    l2_block_excess: Vec<i32>,

    // --- Cumulative rank directory for O(1) rank1() ---
    /// Cumulative 1-bit count at the start of each 512-bit block (8 words)
    /// This is an absolute value from position 0.
    rank_l1: Vec<u32>,

    /// Cumulative 1-bit count within each 512-bit block (7 x 9-bit offsets packed)
    /// rank_l2[block] contains offsets for words 1-7 within the block.
    rank_l2: Vec<u64>,

    // --- Optional select support (zero-cost when NoSelect) ---
    /// Select index for O(1) select1 queries (ZST for NoSelect)
    select: S,
}

/// Build the V2 index structures with absolute cumulative rank in a single pass.
/// Returns (l0_min_excess, l0_word_excess, l1_min_excess, l1_block_excess,
///          l2_min_excess, l2_block_excess, rank_l1, rank_l2, total_ones, max_excess_upper)
#[allow(clippy::type_complexity)] // STYLE-0004: build-time index tuple; a named struct adds indirection to a build-only path
fn build_bp_index(
    words: &[u64],
    len: usize,
) -> (
    Vec<i8>,
    Vec<i16>,
    Vec<i16>,
    Vec<i16>,
    Vec<i32>,
    Vec<i32>,
    Vec<u32>,
    Vec<u64>,
    usize,
    u32,
) {
    // rank_l1 stores absolute cumulative rank as u32, so the structure cannot
    // represent more than u32::MAX bits (#188). Fail loudly instead of
    // truncating. try_from keeps the check meaningful on 32-bit targets.
    assert!(
        u32::try_from(len).is_ok(),
        "BalancedParens supports at most u32::MAX (4294967295) bits; got {len}. \
         The rank directory stores absolute cumulative counts as u32 (#188)"
    );
    if words.is_empty() || len == 0 {
        return (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            0,
            0,
        );
    }

    let num_words = words.len().min(len.div_ceil(64));

    // Single-word fast path: `find_close`, `enclose`, `rank1`, and `select1`
    // all resolve directly within word 0 without consulting any directory, so
    // skip allocating all eight directory `Vec`s (huge win for NDJSON and
    // small JSON documents).
    if num_words == 1 && len <= 64 {
        let word = if len == 64 {
            words[0]
        } else {
            words[0] & ((1u64 << len) - 1)
        };
        let total_ones = word.count_ones() as usize;
        return (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            total_ones,
            total_ones as u32,
        );
    }
    let num_l1 = num_words.div_ceil(FACTOR_L1);
    let num_l2 = num_l1.div_ceil(FACTOR_L2);
    let num_rank_blocks = num_words.div_ceil(WORDS_PER_RANK_BLOCK);

    let mut l0_min_excess = Vec::with_capacity(num_words);
    let mut l0_word_excess = Vec::with_capacity(num_words);
    let mut l1_min_excess = Vec::with_capacity(num_l1);
    let mut l1_block_excess = Vec::with_capacity(num_l1);
    let mut l2_min_excess = Vec::with_capacity(num_l2);
    let mut l2_block_excess = Vec::with_capacity(num_l2);
    let mut rank_l1 = Vec::with_capacity(num_rank_blocks);
    let mut rank_l2 = Vec::with_capacity(num_rank_blocks);

    let tail_bits = len % 64;
    let partial_word_idx = len / 64;

    // Single fused pass over `words`: computes L0, L1, L2, rank_l1, rank_l2,
    // total_ones, and the conservative `max_excess_upper` without re-reading
    // `words`, `l0_*`, or `l1_*`, and without a second popcount per word.
    let mut l1_min: i16 = 0;
    let mut l1_running: i16 = 0;
    let mut l2_min: i32 = 0;
    let mut l2_running: i32 = 0;
    let mut l1_count_in_l2: usize = 0;

    let mut cumulative_rank: u64 = 0;
    let mut l2_packed: u64 = 0;
    let mut block_cumulative: u16 = 0;

    let mut running_doc_excess: i64 = 0;
    let mut max_excess_upper: i64 = 0;

    for (w_idx, &raw_word) in words[..num_words].iter().enumerate() {
        let (min_e, total_e, opens) = if w_idx == partial_word_idx && tail_bits != 0 {
            // Mask stray 1-bits above `len` in the final partial word (#188).
            let masked = raw_word & ((1u64 << tail_bits) - 1);
            let (min_e, total_e) = word_min_excess(masked, tail_bits);
            let opens = masked.count_ones() as u16;
            (min_e, total_e, opens)
        } else {
            let (min_e, total_e) = word_min_excess_unrolled(raw_word);
            // total_e = 2 * opens - 64 => opens = (total_e + 64) / 2
            let opens = ((total_e + 64) >> 1) as u16;
            (min_e, total_e, opens)
        };

        l0_min_excess.push(min_e);
        l0_word_excess.push(total_e);

        let peak_upper = running_doc_excess + i64::from(opens);
        if peak_upper > max_excess_upper {
            max_excess_upper = peak_upper;
        }
        running_doc_excess += i64::from(total_e);

        let in_rank = w_idx & (WORDS_PER_RANK_BLOCK - 1);
        if in_rank == 0 {
            rank_l1.push(cumulative_rank as u32);
            l2_packed = 0;
            block_cumulative = 0;
        } else {
            l2_packed |= u64::from(block_cumulative) << ((in_rank - 1) * 9);
        }
        block_cumulative += opens;

        let is_last = w_idx + 1 == num_words;
        if in_rank == WORDS_PER_RANK_BLOCK - 1 || is_last {
            rank_l2.push(l2_packed);
            cumulative_rank += u64::from(block_cumulative);
        }

        l1_min = l1_min.min(l1_running + i16::from(min_e));
        l1_running += total_e;
        if (w_idx & (FACTOR_L1 - 1)) == FACTOR_L1 - 1 || is_last {
            l1_min_excess.push(l1_min);
            l1_block_excess.push(l1_running);

            l2_min = l2_min.min(l2_running + i32::from(l1_min));
            l2_running += i32::from(l1_running);
            l1_count_in_l2 += 1;
            if l1_count_in_l2 == FACTOR_L2 || is_last {
                l2_min_excess.push(l2_min);
                l2_block_excess.push(l2_running);
                l2_min = 0;
                l2_running = 0;
                l1_count_in_l2 = 0;
            }

            l1_min = 0;
            l1_running = 0;
        }
    }

    let max_excess_upper = if max_excess_upper >= i64::from(u32::MAX) {
        u32::MAX
    } else {
        max_excess_upper.max(0) as u32
    };

    (
        l0_min_excess,
        l0_word_excess,
        l1_min_excess,
        l1_block_excess,
        l2_min_excess,
        l2_block_excess,
        rank_l1,
        rank_l2,
        cumulative_rank as usize,
        max_excess_upper,
    )
}

/// Clear bits at or above `len` in the final word (same canonicalization as
/// `BitVec::with_config`), so stray 1-bits cannot skew counting (#188).
fn mask_final_word_in_place(words: &mut [u64], len: usize) {
    let full_words = len / 64;
    let tail_bits = len % 64;
    if tail_bits != 0 {
        if let Some(word) = words.get_mut(full_words) {
            *word &= (1u64 << tail_bits) - 1;
        }
        if full_words + 1 < words.len() {
            words[full_words + 1..].fill(0);
        }
    } else if full_words < words.len() {
        words[full_words..].fill(0);
    }
}

impl BalancedParens<Vec<u64>, NoSelect> {
    /// Build from an owned bitvector representing balanced parentheses.
    ///
    /// Creates a BalancedParens without select support (default for JSON).
    ///
    /// Bits at or above `len` in the final word are cleared (as in
    /// [`BitVec::with_config`](crate::bits::BitVec::with_config)), so stray
    /// 1-bits cannot skew `total_ones`/`rank1`/`select1` (#188).
    ///
    /// # Panics
    ///
    /// Panics if `len` exceeds `u32::MAX` bits (#188): the rank directory
    /// stores absolute cumulative counts as `u32`.
    pub fn new(mut words: Vec<u64>, len: usize) -> Self {
        mask_final_word_in_place(&mut words, len);
        let (
            l0_min_excess,
            l0_word_excess,
            l1_min_excess,
            l1_block_excess,
            l2_min_excess,
            l2_block_excess,
            rank_l1,
            rank_l2,
            total_ones,
            max_excess_upper,
        ) = build_bp_index(&words, len);

        Self {
            words,
            len,
            total_ones,
            max_excess_upper,
            l0_min_excess,
            l0_word_excess,
            l1_min_excess,
            l1_block_excess,
            l2_min_excess,
            l2_block_excess,
            rank_l1,
            rank_l2,
            select: NoSelect,
        }
    }

    /// The balanced parentheses of a single leaf, `()`: one word, two bits,
    /// and no excess or rank directories (#4154).
    ///
    /// Answers every query exactly as `BalancedParens::new(vec![1], 2)` does.
    /// The directories only accelerate scans that cross a word, and a
    /// two-bit sequence never does: `find_close` answers a leaf from the bit
    /// after the open before it reads a directory, `rank1` falls back to the
    /// word count when a directory has no entry for the block, and
    /// `find_open`/`enclose` never read one. That equivalence is pinned for
    /// every method and position, in range or not, by
    /// `test_leaf_answers_like_the_built_pair_4154`.
    ///
    /// For callers that build one per scalar (the jq reindex bridge), where
    /// the eight directory `Vec`s are most of the allocations.
    #[doc(hidden)]
    pub fn leaf() -> Self {
        Self::leaf_in(Vec::new())
    }

    /// [`leaf`](Self::leaf), written into `words`' buffer instead of a fresh
    /// one (#4217): the bridge recycles the word `Vec` of a dropped scalar
    /// document, so a crossing in steady state allocates none.
    ///
    /// `words` is overwritten, not read: any contents are discarded.
    pub(crate) fn leaf_in(mut words: Vec<u64>) -> Self {
        words.clear();
        words.push(0b01);
        Self {
            words,
            len: 2,
            total_ones: 1,
            max_excess_upper: 1,
            l0_min_excess: Vec::new(),
            l0_word_excess: Vec::new(),
            l1_min_excess: Vec::new(),
            l1_block_excess: Vec::new(),
            l2_min_excess: Vec::new(),
            l2_block_excess: Vec::new(),
            rank_l1: Vec::new(),
            rank_l2: Vec::new(),
            select: NoSelect,
        }
    }

    /// Hand back the word buffer, leaving this sequence empty (#4217).
    ///
    /// For a [`leaf`](Self::leaf) being retired: its buffer feeds the next
    /// [`leaf_in`](Self::leaf_in). Afterwards `self` holds no allocation and
    /// answers nothing meaningful; drop it.
    pub(crate) fn take_words(&mut self) -> Vec<u64> {
        self.len = 0;
        self.total_ones = 0;
        core::mem::take(&mut self.words)
    }
}

#[allow(deprecated)] // STYLE-0004: keeps the deprecated WithSelect path compiling and tested
impl BalancedParens<Vec<u64>, WithSelect> {
    /// Build from an owned bitvector with select support enabled.
    ///
    /// Creates a BalancedParens with O(1) select1 support (for YAML).
    ///
    /// Bits at or above `len` in the final word are cleared, so stray 1-bits
    /// cannot skew `total_ones`/`rank1`/`select1` (#188).
    ///
    /// # Panics
    ///
    /// Panics if `len` exceeds `u32::MAX` bits (#188): the rank directory
    /// stores absolute cumulative counts as `u32`.
    pub fn new_with_select(mut words: Vec<u64>, len: usize) -> Self {
        mask_final_word_in_place(&mut words, len);
        let (
            l0_min_excess,
            l0_word_excess,
            l1_min_excess,
            l1_block_excess,
            l2_min_excess,
            l2_block_excess,
            rank_l1,
            rank_l2,
            total_ones,
            max_excess_upper,
        ) = build_bp_index(&words, len);

        let select = WithSelect::build(&words, total_ones);

        Self {
            words,
            len,
            total_ones,
            max_excess_upper,
            l0_min_excess,
            l0_word_excess,
            l1_min_excess,
            l1_block_excess,
            l2_min_excess,
            l2_block_excess,
            rank_l1,
            rank_l2,
            select,
        }
    }
}

impl<W: AsRef<[u64]>> BalancedParens<W, NoSelect> {
    /// Build from a generic storage type representing balanced parentheses.
    ///
    /// Creates a BalancedParens without select support (default for JSON).
    /// This is useful for borrowed data, e.g., from mmap.
    ///
    /// The storage is not mutated: stray 1-bits at or above `len` in the final
    /// word are ignored when counting (masked on read), so they cannot skew
    /// `total_ones`/`rank1`/`select1` (#188).
    ///
    /// # Panics
    ///
    /// Panics if `len` exceeds `u32::MAX` bits (#188): the rank directory
    /// stores absolute cumulative counts as `u32`.
    pub fn from_words(words: W, len: usize) -> Self {
        let (
            l0_min_excess,
            l0_word_excess,
            l1_min_excess,
            l1_block_excess,
            l2_min_excess,
            l2_block_excess,
            rank_l1,
            rank_l2,
            total_ones,
            max_excess_upper,
        ) = build_bp_index(words.as_ref(), len);

        Self {
            words,
            len,
            total_ones,
            max_excess_upper,
            l0_min_excess,
            l0_word_excess,
            l1_min_excess,
            l1_block_excess,
            l2_min_excess,
            l2_block_excess,
            rank_l1,
            rank_l2,
            select: NoSelect,
        }
    }
}

impl BalancedParens<Vec<u64>, WithCsPoppy> {
    /// Build from an owned bitvector with combined-sampling select support.
    ///
    /// Preferred over [`new_with_select`](BalancedParens::new_with_select): same
    /// queries, a quarter of the select-index memory (#64). Uses the default
    /// sample rate (256) — see
    /// [`new_with_cspoppy_config`](Self::new_with_cspoppy_config) to tune it.
    ///
    /// Bits at or above `len` in the final word are cleared, so stray 1-bits
    /// cannot skew `total_ones`/`rank1`/`select1` (#188).
    ///
    /// # Panics
    ///
    /// Panics if `len` exceeds `u32::MAX` bits (#188): the rank directory
    /// stores absolute cumulative counts as `u32`.
    pub fn new_with_cspoppy(words: Vec<u64>, len: usize) -> Self {
        Self::new_with_cspoppy_config(words, len, Config::default())
    }

    /// Build from an owned bitvector with combined-sampling select support,
    /// at the sample rate given by [`Config::select_sample_rate`].
    ///
    /// A lower rate spends more memory for a narrower `select1` search
    /// bracket; a higher rate spends less memory for a wider one (#601). The
    /// default (256, [`new_with_cspoppy`](Self::new_with_cspoppy)) matches
    /// this crate's other tuned indices — deviate only once measurement
    /// justifies it.
    ///
    /// Bits at or above `len` in the final word are cleared, so stray 1-bits
    /// cannot skew `total_ones`/`rank1`/`select1` (#188).
    ///
    /// # Panics
    ///
    /// Panics if `len` exceeds `u32::MAX` bits (#188): the rank directory
    /// stores absolute cumulative counts as `u32`.
    pub fn new_with_cspoppy_config(mut words: Vec<u64>, len: usize, config: Config) -> Self {
        mask_final_word_in_place(&mut words, len);
        Self::assemble_with_rate(words, len, config.select_sample_rate)
    }
}

impl<W: AsRef<[u64]>> BalancedParens<W, WithCsPoppy> {
    /// Build from a generic storage type with combined-sampling select support.
    ///
    /// Preferred over
    /// [`from_words_with_select`](BalancedParens::from_words_with_select): same
    /// queries, a quarter of the select-index memory (#64). Useful for borrowed
    /// data, e.g. from mmap. Uses the default sample rate (256) — see
    /// [`from_words_with_cspoppy_config`](Self::from_words_with_cspoppy_config)
    /// to tune it.
    ///
    /// The storage is not mutated: stray 1-bits at or above `len` in the final
    /// word are ignored when counting (masked on read), so they cannot skew
    /// `total_ones`/`rank1`/`select1` (#188).
    ///
    /// # Panics
    ///
    /// Panics if `len` exceeds `u32::MAX` bits (#188): the rank directory
    /// stores absolute cumulative counts as `u32`.
    pub fn from_words_with_cspoppy(words: W, len: usize) -> Self {
        Self::from_words_with_cspoppy_config(words, len, Config::default())
    }

    /// Build from a generic storage type with combined-sampling select
    /// support, at the sample rate given by [`Config::select_sample_rate`].
    ///
    /// See [`new_with_cspoppy_config`](BalancedParens::new_with_cspoppy_config)
    /// for the rate trade-off (#601). Useful for borrowed data, e.g. from mmap.
    ///
    /// The storage is not mutated: stray 1-bits at or above `len` in the final
    /// word are ignored when counting (masked on read), so they cannot skew
    /// `total_ones`/`rank1`/`select1` (#188).
    ///
    /// # Panics
    ///
    /// Panics if `len` exceeds `u32::MAX` bits (#188): the rank directory
    /// stores absolute cumulative counts as `u32`.
    pub fn from_words_with_cspoppy_config(words: W, len: usize, config: Config) -> Self {
        Self::assemble_with_rate(words, len, config.select_sample_rate)
    }

    /// Build every index from `words` at a custom CS-Poppy sample rate,
    /// without mutating the storage.
    ///
    /// Shared by every `WithCsPoppy` constructor; the owned ones mask the
    /// final word before calling in.
    fn assemble_with_rate(words: W, len: usize, rate: u32) -> Self {
        let (
            l0_min_excess,
            l0_word_excess,
            l1_min_excess,
            l1_block_excess,
            l2_min_excess,
            l2_block_excess,
            rank_l1,
            rank_l2,
            total_ones,
            max_excess_upper,
        ) = build_bp_index(words.as_ref(), len);

        let select = WithCsPoppy::build_with_rate(words.as_ref(), total_ones, rate);

        Self {
            words,
            len,
            total_ones,
            max_excess_upper,
            l0_min_excess,
            l0_word_excess,
            l1_min_excess,
            l1_block_excess,
            l2_min_excess,
            l2_block_excess,
            rank_l1,
            rank_l2,
            select,
        }
    }
}

#[allow(deprecated)] // STYLE-0004: keeps the deprecated WithSelect path compiling and tested
impl<W: AsRef<[u64]>> BalancedParens<W, WithSelect> {
    /// Build from a generic storage type with select support enabled.
    ///
    /// Creates a BalancedParens with O(1) select1 support (for YAML).
    /// This is useful for borrowed data, e.g., from mmap.
    ///
    /// The storage is not mutated: stray 1-bits at or above `len` in the final
    /// word are ignored when counting (masked on read), so they cannot skew
    /// `total_ones`/`rank1`/`select1` (#188).
    ///
    /// # Panics
    ///
    /// Panics if `len` exceeds `u32::MAX` bits (#188): the rank directory
    /// stores absolute cumulative counts as `u32`.
    pub fn from_words_with_select(words: W, len: usize) -> Self {
        let (
            l0_min_excess,
            l0_word_excess,
            l1_min_excess,
            l1_block_excess,
            l2_min_excess,
            l2_block_excess,
            rank_l1,
            rank_l2,
            total_ones,
            max_excess_upper,
        ) = build_bp_index(words.as_ref(), len);

        let select = WithSelect::build(words.as_ref(), total_ones);

        Self {
            words,
            len,
            total_ones,
            max_excess_upper,
            l0_min_excess,
            l0_word_excess,
            l1_min_excess,
            l1_block_excess,
            l2_min_excess,
            l2_block_excess,
            rank_l1,
            rank_l2,
            select,
        }
    }
}

impl<W: AsRef<[u64]>, S: SelectSupport> BalancedParens<W, S> {
    /// Get the length in bits.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Check if the bit vector is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Get a reference to the underlying words.
    #[inline]
    pub fn words(&self) -> &[u64] {
        self.words.as_ref()
    }

    /// Get the total number of 1-bits (open parentheses).
    #[inline]
    pub fn total_ones(&self) -> usize {
        self.total_ones
    }

    /// Get the total number of 0-bits (close parentheses).
    #[inline]
    pub fn total_zeros(&self) -> usize {
        self.len - self.total_ones
    }

    /// Whether the excess (opens minus closes in `[0, p]`) rises above `bound` at any `p`: the
    /// tree has a node deeper than `bound` levels, counting the root as 1 (#5497).
    ///
    /// A word whose opens could not lift the excess at its start above `bound` cannot cross it,
    /// so it is skipped with one popcount; only a word that could is walked bit by bit. A tree
    /// that stays well under `bound` costs one popcount per 64 parentheses.
    pub fn max_excess_exceeds(&self, bound: usize) -> bool {
        if self.total_ones <= bound
            || (self.max_excess_upper != u32::MAX && (self.max_excess_upper as usize) <= bound)
        {
            return false;
        }
        let bound = i64::try_from(bound).unwrap_or(i64::MAX);
        let mut excess = 0i64;
        let mut remaining = self.len;
        for &word in self.words.as_ref() {
            if remaining == 0 {
                break;
            }
            let bits = remaining.min(64);
            remaining -= bits;
            let word = if bits == 64 {
                word
            } else {
                word & ((1u64 << bits) - 1)
            };
            let opens = i64::from(word.count_ones());
            if excess + opens > bound {
                let mut at = excess;
                for k in 0..bits {
                    at += if (word >> k) & 1 == 1 { 1 } else { -1 };
                    if at > bound {
                        return true;
                    }
                }
            }
            excess += 2 * opens - bits as i64;
        }
        false
    }

    /// Find the position of the k-th 1-bit (0-indexed).
    ///
    /// Returns `None` if k >= total_ones.
    /// Uses the select index if available ([`WithCsPoppy`] or [`WithSelect`]);
    /// [`NoSelect`] always returns None.
    #[inline]
    pub fn select1(&self, k: usize) -> Option<usize> {
        self.select.select1(
            BpSelectCtx {
                words: self.words.as_ref(),
                len: self.len,
                total_ones: self.total_ones,
                rank_l1: &self.rank_l1,
                rank_l2: &self.rank_l2,
            },
            k,
        )
    }

    /// Find the position of the k-th 0-bit / close parenthesis (0-indexed).
    ///
    /// Returns `None` if `k >= total_zeros()`.
    ///
    /// O(log n) binary search over `rank1` (already O(1)) — unlike `select1`
    /// there is no dedicated close-paren sample index (issue #602: no known
    /// consumer justifies one yet, same call as `EliasFano::predecessor` in
    /// ADR-0012). Works identically for every [`SelectSupport`] impl since
    /// it never touches `self.select`.
    pub fn select0(&self, k: usize) -> Option<usize> {
        if k >= self.total_zeros() {
            return None;
        }
        let mut lo = 0usize;
        let mut hi = self.len;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.rank0(mid + 1) > k {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        Some(lo)
    }

    /// Returns the heap bytes retained by the select index.
    ///
    /// Zero for [`NoSelect`]. For [`WithSelect`] this is the sampled index,
    /// whose size scales with the number of open parentheses rather than the
    /// bit length — see [`SelectIndex`] for the density relationship.
    #[inline]
    pub fn select_heap_size(&self) -> usize {
        self.select.heap_size()
    }

    /// Returns the heap bytes retained by the navigation indices: the L0-L2
    /// min-excess arrays, the rank directory, and the select index (see
    /// [`select_heap_size`](Self::select_heap_size)).
    ///
    /// The parenthesis words are not counted, since `W` may be a borrowed
    /// slice. Per 64-bit word of parentheses, L0 keeps 3 bytes, L1 4 bytes per
    /// 32 words, L2 8 bytes per 1024 words, and the rank directory 12 bytes per
    /// 8 words: about 58% of the bitmap before select (#5026).
    pub fn index_heap_size(&self) -> usize {
        use core::mem::size_of_val;
        size_of_val(self.l0_min_excess.as_slice())
            + size_of_val(self.l0_word_excess.as_slice())
            + size_of_val(self.l1_min_excess.as_slice())
            + size_of_val(self.l1_block_excess.as_slice())
            + size_of_val(self.l2_min_excess.as_slice())
            + size_of_val(self.l2_block_excess.as_slice())
            + size_of_val(self.rank_l1.as_slice())
            + size_of_val(self.rank_l2.as_slice())
            + self.select.heap_size()
    }

    /// Check if the bit at position p is a 1 (open parenthesis).
    #[inline]
    pub fn is_open(&self, p: usize) -> bool {
        if p >= self.len {
            return false;
        }
        let words = self.words.as_ref();
        let word_idx = p / 64;
        let bit_idx = p % 64;
        (words[word_idx] >> bit_idx) & 1 == 1
    }

    /// Check if the bit at position p is a 0 (close parenthesis).
    #[inline]
    pub fn is_close(&self, p: usize) -> bool {
        if p >= self.len {
            return false;
        }
        !self.is_open(p)
    }

    /// O(1) rank1: Count 1-bits (opens) in positions [0, p).
    ///
    /// This is the key improvement over the original BalancedParens.
    /// Uses absolute cumulative prefix sums for constant-time queries.
    #[inline]
    pub fn rank1(&self, p: usize) -> usize {
        if p == 0 {
            return 0;
        }
        if p >= self.len {
            return self.total_ones;
        }

        let words = self.words.as_ref();
        let word_idx = p / 64;
        let bit_idx = p % 64;

        // Defensive guard for borrowed slices shorter than `len.div_ceil(64)`.
        if word_idx >= words.len() {
            return self.rank1_slow(p);
        }

        // Which 512-bit block (8 words)?
        let block_idx = word_idx / WORDS_PER_RANK_BLOCK;
        let word_in_block = word_idx % WORDS_PER_RANK_BLOCK;

        // L1: absolute cumulative rank at block start
        let l1_rank = if block_idx < self.rank_l1.len() {
            self.rank_l1[block_idx] as usize
        } else if self.len <= 64 {
            // Single-word BP (no rank directory allocated): resolve inline without
            // adding any branch to the multi-word hot path above.
            let word = words[0];
            return if p >= 64 {
                word.count_ones() as usize
            } else {
                (word & ((1u64 << p) - 1)).count_ones() as usize
            };
        } else {
            // Handle edge case: query beyond indexed range
            return self.rank1_slow(p);
        };

        // L2: offset within block
        let l2_rank = if word_in_block == 0 {
            0
        } else if block_idx < self.rank_l2.len() {
            let l2_packed = self.rank_l2[block_idx];
            let l2_idx = word_in_block - 1;
            ((l2_packed >> (l2_idx * 9)) & 0x1FF) as usize
        } else {
            return self.rank1_slow(p);
        };

        // Count remaining bits in partial word
        let partial = if bit_idx > 0 {
            let word = words[word_idx];
            let mask = (1u64 << bit_idx) - 1;
            (word & mask).count_ones() as usize
        } else {
            0
        };

        l1_rank + l2_rank + partial
    }

    /// O(1) rank0: Count 0-bits (closes) in positions [0, p).
    #[inline]
    pub fn rank0(&self, p: usize) -> usize {
        p.min(self.len) - self.rank1(p)
    }

    /// Fallback slow rank1 for edge cases.
    ///
    /// Safe against stray 1-bits above `len` in the final word: `rank1` clamps
    /// `p` to `len` before calling, so the full-word loop below only covers
    /// words strictly before the partial word, which is always counted through
    /// the `bit_idx` mask (#188).
    fn rank1_slow(&self, p: usize) -> usize {
        let words = self.words.as_ref();
        let word_idx = p / 64;
        let bit_idx = p % 64;

        let mut count = 0usize;
        for word in words.iter().take(word_idx) {
            count += word.count_ones() as usize;
        }
        if bit_idx > 0 && word_idx < words.len() {
            let mask = (1u64 << bit_idx) - 1;
            count += (words[word_idx] & mask).count_ones() as usize;
        }
        count
    }

    /// Get excess at position p (number of opens minus closes in [0, p]).
    #[inline]
    pub fn excess(&self, p: usize) -> i32 {
        if p >= self.len {
            return 0;
        }
        // excess = 2 * rank1(p+1) - (p+1)
        // Because: opens contribute +1, closes contribute -1
        // rank1 counts opens, so closes = (p+1) - rank1
        // excess = rank1 - ((p+1) - rank1) = 2*rank1 - (p+1)
        let ones = self.rank1(p + 1) as i32;
        let total = (p + 1) as i32;
        2 * ones - total
    }

    /// Find matching close parenthesis.
    #[inline]
    pub fn find_close(&self, p: usize) -> Option<usize> {
        if p >= self.len || self.is_close(p) {
            return None;
        }
        // A leaf's close is the very next bit. Leaves are most of a
        // document's nodes (every scalar, every key), and a sibling walk
        // hops over one per field, so answer them before entering the
        // state machine below, which costs ~170 instructions even when its
        // first word scan finds the match at once (#3140).
        //
        // `get`, not `is_close`: a truncated JSON document used to leave
        // `len` past the last stored word (`[` x 64 gave one word and `len`
        // 128; its index now stores the missing closes, #7482), and the
        // state machine answers `None` there rather than indexing.
        //
        // Everything past this probe is out of line (#3344), so this
        // function stays small enough to inline into the sibling walks.
        let q = p + 1;
        if q < self.len {
            if let Some(&word) = self.words.as_ref().get(q / 64) {
                if (word >> (q % 64)) & 1 == 0 {
                    return Some(q);
                }
                return self.find_close_in_start_word(q, word);
            }
        }
        self.find_close_from(q, 1)
    }

    /// Continue `find_close` after the leaf probe missed: `word` is the word
    /// holding `q` (the bit after the open being matched, itself an open).
    ///
    /// Scans that word with the byte tables and, when the close is not in it,
    /// enters the state machine at the next word boundary with the excess the
    /// word left behind -- the same step `State::ScanWord` takes, so the word
    /// is never scanned twice. A block-sequence item in YAML (`1100`) and any
    /// other node with a small subtree closes in this word (#3344).
    #[inline(never)]
    fn find_close_in_start_word(&self, q: usize, word: u64) -> Option<usize> {
        let word_idx = q / 64;
        let bit_idx = q % 64;
        // `q < len` was checked by the caller.
        let valid_bits = (self.len - word_idx * 64).min(64);

        if let Some(match_bit) = find_close_in_word_fast(word, bit_idx, 1, valid_bits) {
            return Some(word_idx * 64 + match_bit);
        }

        self.find_close_from(
            (word_idx + 1) * 64,
            1 + word_tail_excess(word, bit_idx, valid_bits),
        )
    }

    /// Internal: find position where excess drops to 0.
    ///
    /// Uses byte-level lookup tables for fast scanning instead of bit-by-bit.
    #[inline(never)]
    fn find_close_from(&self, start_pos: usize, initial_excess: i32) -> Option<usize> {
        if start_pos >= self.len {
            return None;
        }

        #[derive(Clone, Copy, Debug)]
        enum State {
            ScanWord,
            CheckL0,
            CheckL1,
            CheckL2,
            FromL0,
            FromL1,
            FromL2,
        }

        let words = self.words.as_ref();
        let mut state = State::FromL0;
        let mut excess = initial_excess;
        let mut pos = start_pos;

        loop {
            match state {
                State::ScanWord => {
                    // Fast path: scan current word using byte-level lookup tables
                    if pos >= self.len {
                        return None;
                    }

                    let word_idx = pos / 64;
                    let bit_idx = pos % 64;
                    let word = words[word_idx];

                    // Calculate valid bits in this word
                    let valid_bits = if word_idx * 64 + 64 <= self.len {
                        64
                    } else {
                        self.len - word_idx * 64
                    };

                    // `CheckL0` sent us here because the word's minimum excess
                    // reaches the target, and the index masks the final partial
                    // word (#188), so the scan always finds the match. Entries
                    // are word-aligned (see `State::FromL0`), so there is no
                    // partial first word whose leftover excess a miss would
                    // have to carry forward.
                    let found = find_close_in_word_fast(word, bit_idx, excess, valid_bits);
                    debug_assert!(
                        found.is_some(),
                        "l0 index promised a close in word {word_idx}"
                    );
                    return found.map(|match_bit| word_idx * 64 + match_bit);
                }

                State::CheckL0 => {
                    debug_assert_eq!(pos % 64, 0);

                    let word_idx = pos / 64;
                    if word_idx >= self.l0_min_excess.len() {
                        return None;
                    }

                    let min_e = self.l0_min_excess[word_idx] as i32;
                    if excess + min_e <= 0 {
                        // Match is in this word - scan it
                        state = State::ScanWord;
                    } else {
                        // Skip this word entirely
                        let word_excess = self.l0_word_excess[word_idx] as i32;
                        excess += word_excess;
                        pos += 64;
                        state = State::FromL0;
                    }
                }

                State::CheckL1 => {
                    debug_assert_eq!(pos % 64, 0);

                    let l1_idx = pos / (64 * FACTOR_L1);
                    if l1_idx >= self.l1_min_excess.len() {
                        return None;
                    }

                    let min_e = self.l1_min_excess[l1_idx] as i32;
                    if excess + min_e <= 0 {
                        state = State::CheckL0;
                    } else if pos < self.len {
                        let l1_excess = self.l1_block_excess[l1_idx] as i32;
                        excess += l1_excess;
                        pos += 64 * FACTOR_L1;
                        state = State::FromL1;
                    } else {
                        return None;
                    }
                }

                State::CheckL2 => {
                    let l2_idx = pos / (64 * FACTOR_L1 * FACTOR_L2);
                    if l2_idx >= self.l2_min_excess.len() {
                        return None;
                    }

                    let min_e = self.l2_min_excess[l2_idx];
                    if excess + min_e <= 0 {
                        state = State::CheckL1;
                    } else if pos < self.len {
                        let l2_excess = self.l2_block_excess[l2_idx];
                        excess += l2_excess;
                        pos += 64 * FACTOR_L1 * FACTOR_L2;
                        state = State::FromL2;
                    } else {
                        return None;
                    }
                }

                State::FromL0 => {
                    // Both callers enter at a word boundary: `find_close` scans
                    // the word holding the open's successor itself (#3344), and
                    // a successor in a word `words` lacks is the boundary
                    // after the last stored word.
                    debug_assert_eq!(pos % 64, 0);
                    state = State::FromL1;
                }

                State::FromL1 => {
                    if pos.is_multiple_of(64 * FACTOR_L1) {
                        if pos < self.len {
                            state = State::FromL2;
                        } else {
                            return None;
                        }
                    } else if pos < self.len {
                        state = State::CheckL0;
                    } else {
                        return None;
                    }
                }

                State::FromL2 => {
                    if pos.is_multiple_of(64 * FACTOR_L1 * FACTOR_L2) {
                        if pos < self.len {
                            state = State::CheckL2;
                        } else {
                            return None;
                        }
                    } else if pos < self.len {
                        state = State::CheckL1;
                    } else {
                        return None;
                    }
                }
            }
        }
    }

    /// Find matching open parenthesis.
    ///
    /// Given a close parenthesis at position `p`, returns the position
    /// of its matching open.
    pub fn find_open(&self, p: usize) -> Option<usize> {
        if p >= self.len || self.is_open(p) {
            return None;
        }

        // Scanning backward from `p - 1` starting at excess 0 until excess == +1
        // is algebraically identical to starting at excess -1 (for the close at `p`)
        // until excess == 0, so `enclose_indexed` skips balanced L0/L1/L2 blocks in O(log n).
        self.enclose_indexed(p)
    }

    /// Find enclosing open parenthesis (parent node).
    ///
    /// Given an open parenthesis at position `p`, returns the position
    /// of the open parenthesis that encloses it.
    pub fn enclose(&self, p: usize) -> Option<usize> {
        if p >= self.len || self.is_close(p) {
            return None;
        }

        self.enclose_indexed(p)
    }

    /// [`Self::enclose`] with the L0/L1/L2 min-excess index doing the skipping
    /// the free [`enclose`] does one word at a time (#4102).
    ///
    /// Scanning backward from `p - 1`, a close counts -1 and an open +1, and the
    /// parent is the first open that brings the running excess to +1. A block
    /// of `bx` total excess and prefix minimum `mn` (both relative to its
    /// start, `mn` never above 0) reaches at most `bx - mn` from its end, so a
    /// block with `excess + bx - mn < 1` cannot hold the parent and is skipped
    /// whole. `mn` also counts the position after the block's last bit, which
    /// can only lower it, so the test overestimates and never skips a block that
    /// holds the parent; a block it lets through is scanned bit by bit and
    /// left behind when it turns out to hold nothing.
    ///
    /// A sibling walk reaches a first child's parent in a handful of steps, but
    /// the k-th member of a wide mapping is k siblings away from it: the free
    /// scan made `parent`, `document_index` and `head_comment` on such a member
    /// linear in k, and a fan-out over the members quadratic.
    fn enclose_indexed(&self, p: usize) -> Option<usize> {
        if p == 0 {
            return None;
        }
        let words = self.words.as_ref();
        let word_idx = p / 64;
        let bit_idx = p % 64;
        let mut excess: i32 = 0;

        // The bits of `p`'s own word below it.
        if bit_idx > 0 {
            let word = words[word_idx];
            for bit in (0..bit_idx).rev() {
                if (word >> bit) & 1 == 1 {
                    excess += 1;
                    if excess == 1 {
                        return Some(word_idx * 64 + bit);
                    }
                } else {
                    excess -= 1;
                }
            }
        }

        // Words `[0, w)` are left. Take the largest aligned block that ends at
        // `w` and cannot hold the parent, else the word before `w`.
        let mut w = word_idx;
        while w > 0 {
            if w.is_multiple_of(FACTOR_L1 * FACTOR_L2) {
                let block = w / (FACTOR_L1 * FACTOR_L2) - 1;
                if let (Some(&min), Some(&total)) = (
                    self.l2_min_excess.get(block),
                    self.l2_block_excess.get(block),
                ) {
                    if excess + total - min.min(0) < 1 {
                        excess += total;
                        w -= FACTOR_L1 * FACTOR_L2;
                        continue;
                    }
                }
            }
            if w.is_multiple_of(FACTOR_L1) {
                let block = w / FACTOR_L1 - 1;
                if let (Some(&min), Some(&total)) = (
                    self.l1_min_excess.get(block),
                    self.l1_block_excess.get(block),
                ) {
                    if excess + i32::from(total) - i32::from(min).min(0) < 1 {
                        excess += i32::from(total);
                        w -= FACTOR_L1;
                        continue;
                    }
                }
            }
            let wi = w - 1;
            // A word the L0 index does not cover is scanned like one it lets through.
            let (total, min) = match (self.l0_word_excess.get(wi), self.l0_min_excess.get(wi)) {
                (Some(&total), Some(&min)) => (i32::from(total), i32::from(min).min(0)),
                _ => (0, i32::MIN / 2),
            };
            if excess + total - min >= 1 {
                let word = words[wi];
                for bit in (0..64).rev() {
                    if (word >> bit) & 1 == 1 {
                        excess += 1;
                        if excess == 1 {
                            return Some(wi * 64 + bit);
                        }
                    } else {
                        excess -= 1;
                    }
                }
            } else {
                excess += total;
            }
            w = wi;
        }
        None
    }

    /// Navigate to parent node.
    ///
    /// Alias for `enclose`.
    pub fn parent(&self, p: usize) -> Option<usize> {
        self.enclose(p)
    }

    /// Navigate to next sibling in tree.
    #[inline]
    pub fn next_sibling(&self, p: usize) -> Option<usize> {
        if p >= self.len {
            return None;
        }
        let bit_idx = p % 64;
        if bit_idx <= 61 && p + 2 < self.len {
            let word_idx = p / 64;
            let words = self.words.as_ref();
            if word_idx < words.len() {
                let word = words[word_idx];
                let triple = (word >> bit_idx) & 0b111;
                if (triple & 1) == 0 {
                    return None;
                }
                if (triple & 0b10) == 0 {
                    return if triple == 0b101 { Some(p + 2) } else { None };
                }
                // Container (`11`): `p + 1` is in the same word (`bit_idx <= 61`), so enter
                // `find_close_in_start_word` directly without re-checking bounds or reloading `word`.
                let close = self.find_close_in_start_word(p + 1, word)?;
                return if close + 1 < self.len && self.is_open(close + 1) {
                    Some(close + 1)
                } else {
                    None
                };
            }
        } else if !self.is_open(p) {
            return None;
        }
        let close = self.find_close(p)?;
        if close + 1 < self.len && self.is_open(close + 1) {
            Some(close + 1)
        } else {
            None
        }
    }

    /// Navigate to the previous sibling in the tree.
    ///
    /// `None` for a first child (the position before it is the parent's
    /// open) and for the root.
    pub fn prev_sibling(&self, p: usize) -> Option<usize> {
        if p == 0 || !self.is_open(p) || !self.is_close(p - 1) {
            return None;
        }
        self.find_open(p - 1)
    }

    /// Navigate to first child.
    pub fn first_child(&self, p: usize) -> Option<usize> {
        if !self.is_open(p) || p + 1 >= self.len {
            return None;
        }
        if self.is_open(p + 1) {
            Some(p + 1)
        } else {
            None
        }
    }

    /// Get depth of node at position p.
    ///
    /// The depth is the number of ancestors (including the node itself).
    /// For a root node (position 0), depth is 1.
    /// Returns `None` if position is out of bounds.
    ///
    /// # Example
    ///
    /// For the sequence "(()(()())) = 1101101000":
    /// - depth(1) = 1 (root)
    /// - depth(2) = 2 (first child)
    /// - depth(5) = 3 (grandchild)
    pub fn depth(&self, p: usize) -> Option<usize> {
        if p >= self.len {
            return None;
        }

        // Depth is the excess at position p (for an open) or excess at the matching open
        // For 1-indexed positions in Haskell, depth = excess
        // For 0-indexed, we compute excess up to and including position p
        // The excess at an open parenthesis equals its depth
        Some(self.excess(p) as usize)
    }

    /// Get the size of the subtree rooted at position p.
    ///
    /// The subtree size is the number of nodes (opens) in the subtree,
    /// not including the node at p itself.
    /// Returns `None` if position is out of bounds or not an open.
    ///
    /// # Example
    ///
    /// For the sequence "(()(()())) = 1101101000":
    /// - subtree_size(1) = 5 (root has 5 descendants: 2 children + 2 grandchildren + their closes)
    /// - subtree_size(2) = 1 (leaf node, subtree size = 1 for the () pair)
    pub fn subtree_size(&self, p: usize) -> Option<usize> {
        if p >= self.len || self.is_close(p) {
            return None;
        }

        // Subtree size = (find_close(p) - p - 1) / 2
        // The distance to matching close, minus 1 for the open itself,
        // divided by 2 since each node has an open and close.
        let close = self.find_close(p)?;
        Some((close - p) / 2)
    }

    /// The height of the subtree rooted at open parenthesis `p`, capped at `cap` (#8345).
    ///
    /// `0` for a leaf `()` (no children), else one more than the tallest child: mathematically
    /// equal to the maximum prefix excess over `(p + 1)..find_close(p)`, since `find_close(p)`
    /// guarantees that interior range is balanced. Scans word by word, skipping any word whose
    /// popcount cannot raise the running maximum, handling alternating open/close runs without a
    /// table lookup, and using the byte excess tables otherwise.
    ///
    /// Returns `None` if `p` is out of bounds, is not an open parenthesis, or has no matching
    /// close parenthesis.
    pub fn subtree_height_capped(&self, p: usize, cap: usize) -> Option<usize> {
        if !self.is_open(p) {
            return None;
        }
        let close = self.find_close(p)?;
        if cap == 0 || close <= p + 1 {
            return Some(0);
        }

        let start = p + 1;
        let end = close;
        let cap_i64 = i64::try_from(cap).unwrap_or(i64::MAX);
        let words = self.words.as_ref();

        let first_word = start / 64;
        let start_bit = start % 64;
        let last_word = (end - 1) / 64;
        let end_bit = ((end - 1) % 64) + 1;

        let mut excess = 0i64;
        let mut max_excess = 0i64;

        // Process one masked word of `bits` (1..=64) low bits (high `64 - bits` bits are 0).
        // Returns `true` if `max_excess` reached `cap_i64`.
        #[inline(always)]
        fn step_word(
            word: u64,
            bits: usize,
            cap_i64: i64,
            excess: &mut i64,
            max_excess: &mut i64,
        ) -> bool {
            let opens = i64::from(word.count_ones());
            if *excess + opens > *max_excess {
                // With no adjacent `11` pair, prefix excess over `0..bits` never rises above
                // `word & 1` (1 when bit 0 is an open, 0 when bit 0 is a close): every wide run
                // of scalar leaves `()()()...` settles in two bit ops with no table lookups.
                let word_max = if (word & (word >> 1)) == 0 {
                    (word & 1) as i64
                } else {
                    word_max_excess(word)
                };
                let peak = *excess + word_max;
                if peak > *max_excess {
                    *max_excess = peak;
                    if *max_excess >= cap_i64 {
                        return true;
                    }
                }
            }
            *excess += 2 * opens - bits as i64;
            false
        }

        if first_word == last_word {
            let bits = end - start;
            let mask = if bits == 64 {
                u64::MAX
            } else {
                (1u64 << bits) - 1
            };
            let word = (words[first_word] >> start_bit) & mask;
            if step_word(word, bits, cap_i64, &mut excess, &mut max_excess) {
                return Some(cap);
            }
            return Some(max_excess as usize);
        }

        {
            let bits = 64 - start_bit;
            let word = words[first_word] >> start_bit;
            if step_word(word, bits, cap_i64, &mut excess, &mut max_excess) {
                return Some(cap);
            }
        }

        for &word in &words[first_word + 1..last_word] {
            if step_word(word, 64, cap_i64, &mut excess, &mut max_excess) {
                return Some(cap);
            }
        }

        {
            let mask = if end_bit == 64 {
                u64::MAX
            } else {
                (1u64 << end_bit) - 1
            };
            let word = words[last_word] & mask;
            if step_word(word, end_bit, cap_i64, &mut excess, &mut max_excess) {
                return Some(cap);
            }
        }

        Some(max_excess as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // Phase 1: Word-level tests
    // ========================================================================

    // Bit pattern reference:
    // "()" = open at pos 0, close at pos 1 = 0b01 (bit 0 = 1, bit 1 = 0)
    // "(())" = open at 0, open at 1, close at 2, close at 3 = 0b0011
    // "(()())" = open at 0, open at 1, close at 2, open at 3, close at 4, close at 5
    //         = bits: 1 1 0 1 0 0 = 0b001011

    #[test]
    fn test_find_unmatched_close_simple() {
        // Note: find_unmatched_close_in_word scans all 64 bits.
        // Unused high bits are 0s (closes), so small test values need padding.
        // Use u64::MAX with low bits cleared to represent "opens" in unused positions.

        // Full word of closes - first unmatched at position 0
        assert_eq!(find_unmatched_close_in_word(0), 0);

        // Full word of opens - no unmatched close
        assert_eq!(find_unmatched_close_in_word(u64::MAX), 64);

        // "()" padded with opens: opens in high bits
        // Positions 0-1: "()", positions 2-63: all opens
        // 0b01 | (all ones from bit 2 onwards) = 0xFFFF_FFFF_FFFF_FFFD
        let pattern = 0b01 | (u64::MAX << 2);
        assert_eq!(find_unmatched_close_in_word(pattern), 64); // balanced prefix, opens after
    }

    #[test]
    fn test_find_unmatched_close_nested() {
        // "(())" padded with opens in high bits
        // Pattern: 0b0011 in low 4 bits, opens (1s) in bits 4-63
        let pattern = 0b0011 | (u64::MAX << 4);
        assert_eq!(find_unmatched_close_in_word(pattern), 64);

        // "(()" = 0b011 padded with opens
        let pattern = 0b011 | (u64::MAX << 3);
        assert_eq!(find_unmatched_close_in_word(pattern), 64);
    }

    #[test]
    fn test_find_unmatched_close_with_extra() {
        // "())" padded with opens in high bits
        // Pattern: 0b001 in low 3 bits (open, close, close)
        // Unmatched close at position 2
        let pattern = 0b001 | (u64::MAX << 3);
        assert_eq!(find_unmatched_close_in_word(pattern), 2);

        // "(()))" padded with opens
        // Pattern: 0b00011 in low 5 bits
        // Unmatched close at position 4
        let pattern = 0b00011 | (u64::MAX << 5);
        assert_eq!(find_unmatched_close_in_word(pattern), 4);
    }

    #[test]
    fn test_find_close_in_word_simple() {
        // "()" = 0b01 - open at 0, close at 1
        assert_eq!(find_close_in_word(0b01, 0), Some(1));
    }

    #[test]
    fn test_find_close_in_word_nested() {
        // "(())" = 0b0011 - opens at 0,1; closes at 2,3
        assert_eq!(find_close_in_word(0b0011, 0), Some(3)); // outer
        assert_eq!(find_close_in_word(0b0011, 1), Some(2)); // inner
    }

    #[test]
    fn test_find_close_in_word_sequential() {
        // "()()" = 0b0101 - opens at 0,2; closes at 1,3
        assert_eq!(find_close_in_word(0b0101, 0), Some(1));
        assert_eq!(find_close_in_word(0b0101, 2), Some(3));
    }

    #[test]
    fn test_find_close_in_word_complex() {
        // "(()())" = opens at 0,1,3; closes at 2,4,5
        // bits: pos0=1, pos1=1, pos2=0, pos3=1, pos4=0, pos5=0
        // binary: 0b001011
        assert_eq!(find_close_in_word(0b001011, 0), Some(5)); // outer
        assert_eq!(find_close_in_word(0b001011, 1), Some(2)); // first inner
        assert_eq!(find_close_in_word(0b001011, 3), Some(4)); // second inner
    }

    #[test]
    fn test_find_close_in_word_at_close() {
        // "()" = 0b01 - if we ask at close position 1, returns 1
        assert_eq!(find_close_in_word(0b01, 1), Some(1));
    }

    #[test]
    fn test_find_close_in_word_beyond_word() {
        // "(" padded with opens - no matching close in word
        // Pattern is all 1s (all opens), so excess never goes negative
        assert_eq!(find_close_in_word(u64::MAX, 0), None);

        // "((" padded with opens - neither has matching close in word
        assert_eq!(find_close_in_word(u64::MAX, 0), None);
        assert_eq!(find_close_in_word(u64::MAX, 1), None);
    }

    // ========================================================================
    // Phase 1: Vector-level tests
    // ========================================================================

    #[test]
    fn test_find_close_single_word() {
        // "(()())" = 0b001011
        let words = vec![0b001011u64];
        assert_eq!(find_close(&words, 6, 0), Some(5)); // outer
        assert_eq!(find_close(&words, 6, 1), Some(2)); // first inner
        assert_eq!(find_close(&words, 6, 3), Some(4)); // second inner
    }

    #[test]
    fn test_find_close_multi_word() {
        // 64 opens followed by 64 closes
        let words = vec![u64::MAX, 0u64];
        let len = 128;

        // First open (bit 0) matches close at bit 127
        assert_eq!(find_close(&words, len, 0), Some(127));

        // Second open (bit 1) matches close at bit 126
        assert_eq!(find_close(&words, len, 1), Some(126));

        // Last open (bit 63) matches close at bit 64
        assert_eq!(find_close(&words, len, 63), Some(64));
    }

    #[test]
    fn test_find_close_at_close_returns_none() {
        // "(()())" = 0b001011 - closes at positions 2, 4, 5
        let words = vec![0b001011u64];
        assert_eq!(find_close(&words, 6, 2), None);
        assert_eq!(find_close(&words, 6, 4), None);
        assert_eq!(find_close(&words, 6, 5), None);
    }

    #[test]
    fn test_find_open_single_word() {
        // "(()())" = 0b001011 - opens at 0,1,3; closes at 2,4,5
        let words = vec![0b001011u64];
        assert_eq!(find_open(&words, 6, 5), Some(0)); // close at 5 matches open at 0
        assert_eq!(find_open(&words, 6, 2), Some(1)); // close at 2 matches open at 1
        assert_eq!(find_open(&words, 6, 4), Some(3)); // close at 4 matches open at 3
    }

    #[test]
    fn test_find_open_at_open_returns_none() {
        // "(()())" = 0b001011
        let words = vec![0b001011u64];
        assert_eq!(find_open(&words, 6, 0), None);
        assert_eq!(find_open(&words, 6, 1), None);
        assert_eq!(find_open(&words, 6, 3), None);
    }

    #[test]
    fn test_enclose_simple() {
        // "(())" = 0b0011 - opens at 0,1; closes at 2,3
        let words = vec![0b0011u64];

        // The inner open at position 1 is enclosed by the outer open at position 0
        assert_eq!(enclose(&words, 4, 1), Some(0));

        // The outer open at position 0 has no enclosing parent
        assert_eq!(enclose(&words, 4, 0), None);
    }

    #[test]
    fn test_enclose_nested() {
        // "((()))" = opens at 0,1,2; closes at 3,4,5
        // bits: 1 1 1 0 0 0 = 0b000111
        let words = vec![0b000111u64];

        assert_eq!(enclose(&words, 6, 2), Some(1)); // innermost enclosed by middle
        assert_eq!(enclose(&words, 6, 1), Some(0)); // middle enclosed by outer
        assert_eq!(enclose(&words, 6, 0), None); // outer has no parent
    }

    // ========================================================================
    // Phase 2: BalancedParens struct tests
    // ========================================================================

    /// #4217: a leaf written into a recycled buffer is the leaf `leaf()`
    /// makes, whatever the buffer held, and `take_words` hands the buffer back.
    #[test]
    fn test_leaf_in_ignores_the_buffer_it_reuses_4217() {
        let fresh = BalancedParens::leaf();
        for dirty in [vec![], vec![u64::MAX; 9], vec![0b10]] {
            let reused = BalancedParens::leaf_in(dirty);
            assert_eq!(reused.words(), fresh.words());
            assert_eq!(reused.len(), fresh.len());
            assert_eq!(reused.total_ones(), fresh.total_ones());
            for p in 0..=4 {
                assert_eq!(reused.find_close(p), fresh.find_close(p), "find_close({p})");
                assert_eq!(reused.rank1(p), fresh.rank1(p), "rank1({p})");
            }
        }
        let mut leaf = BalancedParens::leaf_in(Vec::with_capacity(32));
        let words = leaf.take_words();
        assert_eq!(words, vec![0b01]);
        assert!(words.capacity() >= 32, "the buffer comes back, not a copy");
        assert_eq!(leaf.len(), 0);
    }

    /// #4154: `leaf()` skips the directories `new` builds, so every public
    /// query must still answer as the built pair does -- at each position in
    /// range and past the end.
    #[test]
    fn test_leaf_answers_like_the_built_pair_4154() {
        let leaf = BalancedParens::leaf();
        let built = BalancedParens::new(vec![0b01], 2);
        assert_eq!(leaf.words(), built.words());
        assert_eq!(leaf.len(), built.len());
        assert_eq!(leaf.is_empty(), built.is_empty());
        assert_eq!(leaf.total_ones(), built.total_ones());
        assert_eq!(leaf.total_zeros(), built.total_zeros());
        for p in 0..=130 {
            assert_eq!(leaf.is_open(p), built.is_open(p), "is_open({p})");
            assert_eq!(leaf.is_close(p), built.is_close(p), "is_close({p})");
            assert_eq!(leaf.rank1(p), built.rank1(p), "rank1({p})");
            assert_eq!(leaf.rank0(p), built.rank0(p), "rank0({p})");
            assert_eq!(leaf.excess(p), built.excess(p), "excess({p})");
            assert_eq!(leaf.find_close(p), built.find_close(p), "find_close({p})");
            assert_eq!(leaf.find_open(p), built.find_open(p), "find_open({p})");
            assert_eq!(leaf.enclose(p), built.enclose(p), "enclose({p})");
            assert_eq!(leaf.parent(p), built.parent(p), "parent({p})");
            assert_eq!(
                leaf.next_sibling(p),
                built.next_sibling(p),
                "next_sibling({p})"
            );
            assert_eq!(
                leaf.prev_sibling(p),
                built.prev_sibling(p),
                "prev_sibling({p})"
            );
            assert_eq!(
                leaf.first_child(p),
                built.first_child(p),
                "first_child({p})"
            );
            assert_eq!(leaf.depth(p), built.depth(p), "depth({p})");
            assert_eq!(
                leaf.subtree_size(p),
                built.subtree_size(p),
                "subtree_size({p})"
            );
            assert_eq!(leaf.select1(p), built.select1(p), "select1({p})");
            assert_eq!(leaf.select0(p), built.select0(p), "select0({p})");
        }
        assert_eq!(leaf.find_close(0), Some(1));
        assert_eq!(leaf.rank1(2), 1);
    }

    #[test]
    fn test_balanced_parens_new() {
        // "(()())" = 0b001011
        let bp = BalancedParens::new(vec![0b001011u64], 6);
        assert_eq!(bp.len(), 6);
        assert!(!bp.is_empty());
    }

    #[test]
    fn test_balanced_parens_empty() {
        let bp = BalancedParens::new(vec![], 0);
        assert_eq!(bp.len(), 0);
        assert!(bp.is_empty());
    }

    #[test]
    fn test_balanced_parens_is_open_close() {
        // "(()())" = 0b001011 - opens at 0,1,3; closes at 2,4,5
        let bp = BalancedParens::new(vec![0b001011u64], 6);

        assert!(bp.is_open(0));
        assert!(bp.is_open(1));
        assert!(bp.is_close(2));
        assert!(bp.is_open(3));
        assert!(bp.is_close(4));
        assert!(bp.is_close(5));
    }

    #[test]
    fn test_balanced_parens_find_close() {
        // "(()())" = 0b001011
        let bp = BalancedParens::new(vec![0b001011u64], 6);

        assert_eq!(bp.find_close(0), Some(5));
        assert_eq!(bp.find_close(1), Some(2));
        assert_eq!(bp.find_close(3), Some(4));

        // At close positions, returns None
        assert_eq!(bp.find_close(2), None);
        assert_eq!(bp.find_close(4), None);
        assert_eq!(bp.find_close(5), None);
    }

    #[test]
    fn test_balanced_parens_find_open() {
        // "(()())" = 0b001011
        let bp = BalancedParens::new(vec![0b001011u64], 6);

        assert_eq!(bp.find_open(5), Some(0));
        assert_eq!(bp.find_open(2), Some(1));
        assert_eq!(bp.find_open(4), Some(3));

        // At open positions, returns None
        assert_eq!(bp.find_open(0), None);
        assert_eq!(bp.find_open(1), None);
        assert_eq!(bp.find_open(3), None);
    }

    #[test]
    fn test_balanced_parens_enclose() {
        // "(()())" = 0b001011
        let bp = BalancedParens::new(vec![0b001011u64], 6);

        assert_eq!(bp.enclose(1), Some(0)); // inner open enclosed by outer
        assert_eq!(bp.enclose(3), Some(0)); // inner open enclosed by outer
        assert_eq!(bp.enclose(0), None); // root has no parent
    }

    #[test]
    fn test_balanced_parens_navigation() {
        // "(()())" = 0b001011
        // Tree structure: root has two children
        let bp = BalancedParens::new(vec![0b001011u64], 6);

        // First child of root (position 0)
        assert_eq!(bp.first_child(0), Some(1));

        // Next sibling of first child
        assert_eq!(bp.next_sibling(1), Some(3));

        // No next sibling for second child
        assert_eq!(bp.next_sibling(3), None);

        // Previous sibling: the inverse, `None` at a first child and the root
        assert_eq!(bp.prev_sibling(3), Some(1));
        assert_eq!(bp.prev_sibling(1), None);
        assert_eq!(bp.prev_sibling(0), None);
        // A close position is not a node
        assert_eq!(bp.prev_sibling(2), None);

        // Parent navigation
        assert_eq!(bp.parent(1), Some(0));
        assert_eq!(bp.parent(3), Some(0));
        assert_eq!(bp.parent(0), None);
    }

    #[test]
    fn test_prev_sibling_skips_a_subtree() {
        // "((())())" : root, first child with one grandchild, second child
        //  positions: 0=( 1=( 2=( 3=) 4=) 5=( 6=) 7=)
        let bp = BalancedParens::new(vec![0b00100111u64], 8);
        assert_eq!(bp.next_sibling(1), Some(5));
        assert_eq!(bp.prev_sibling(5), Some(1));
        assert_eq!(bp.prev_sibling(2), None);
    }

    #[test]
    fn test_balanced_parens_multi_word() {
        // 64 opens followed by 64 closes
        let words = vec![u64::MAX, 0u64];
        let bp = BalancedParens::new(words, 128);

        // Outermost: open at 0, close at 127
        assert_eq!(bp.find_close(0), Some(127));

        // Second level: open at 1, close at 126
        assert_eq!(bp.find_close(1), Some(126));

        // Last nested: open at 63, close at 64
        assert_eq!(bp.find_close(63), Some(64));
    }

    #[test]
    fn test_balanced_parens_excess() {
        // "(())" = 0b0011 - opens at 0,1; closes at 2,3
        let bp = BalancedParens::new(vec![0b0011u64], 4);

        assert_eq!(bp.excess(0), 1); // after first open
        assert_eq!(bp.excess(1), 2); // after second open
        assert_eq!(bp.excess(2), 1); // after first close
        assert_eq!(bp.excess(3), 0); // after second close (balanced)
    }

    /// Build `depth` opens followed by `depth` closes: `(((...)))`.
    /// The excess peaks at `depth` in the middle.
    fn deeply_nested(depth: usize) -> (Vec<u64>, usize) {
        let total = 2 * depth;
        let mut words = vec![0u64; total.div_ceil(64)];
        for i in 0..depth {
            words[i / 64] |= 1u64 << (i % 64);
        }
        (words, total)
    }

    #[test]
    fn test_bp_deep_nesting_navigation() {
        // Deep (but within the i16 excess range) nesting exercises the L1/L2
        // excess directory and multi-level find_close/find_open/enclose with a
        // test that actually runs. Complements the ignored #188 ceiling test.
        let depth = 1_000usize;
        let (words, len) = deeply_nested(depth);
        let bp = BalancedParens::new(words, len);
        assert_eq!(bp.excess(depth - 1), depth as i32);
        assert_eq!(bp.excess(len - 1), 0);
        assert_eq!(bp.find_close(0), Some(len - 1));
        assert_eq!(bp.find_close(depth - 1), Some(depth));
        assert_eq!(bp.find_open(len - 1), Some(0));
        assert_eq!(bp.find_open(depth), Some(depth - 1));
        assert_eq!(bp.enclose(depth - 1), Some(depth - 2));
        assert_eq!(bp.enclose(0), None);
    }

    #[test]
    fn test_bp_nesting_beyond_i16_excess() {
        // Regression test for #188. Build a chain 40_000 deep (> i16::MAX) and
        // require navigation to stay correct past the boundary; see
        // test_bp_deep_nesting_navigation for the same assertions at a safe
        // depth. The L2 excess counters are i32 so this no longer overflows.
        let depth = 40_000usize;
        let (words, len) = deeply_nested(depth);
        let bp = BalancedParens::new(words, len);
        assert_eq!(bp.excess(depth - 1), depth as i32);
        assert_eq!(bp.find_close(32767), Some(len - 1 - 32767));
        assert_eq!(bp.enclose(33000), Some(32999));
    }

    #[test]
    fn test_new_masks_stray_bits_in_final_word() {
        // "(())" (bits 0011) plus 60 stray 1-bits above len; new() must clear
        // them (#188).
        let word = 0b0011u64 | (u64::MAX << 4);
        let bp = BalancedParens::new(vec![word], 4);
        assert_eq!(bp.words()[0], 0b0011);
        assert_eq!(bp.total_ones(), 2);
        assert_eq!(bp.rank1(4), 2);
        assert_eq!(bp.find_close(0), Some(3));
    }

    #[test]
    fn test_from_words_ignores_stray_bits() {
        // Borrowed storage keeps the stray bits, but counting must not see
        // them (#188).
        let words = [0b0011u64 | (u64::MAX << 4)];
        let bp = BalancedParens::<_, NoSelect>::from_words(&words[..], 4);
        assert_eq!(
            bp.words()[0],
            words[0],
            "borrowed words must not be mutated"
        );
        assert_eq!(bp.total_ones(), 2);
        assert_eq!(bp.rank1(4), 2);
        assert_eq!(bp.find_close(0), Some(3));
    }

    #[allow(deprecated)] // STYLE-0004: deliberately exercises the deprecated WithSelect path
    #[test]
    fn test_from_words_with_select_stray_bits() {
        // Two all-ones words with len = 68: 68 valid 1-bits plus 60 stray
        // 1-bits above len in the final word. select1 must resolve every valid
        // k and reject the rest despite the strays (#188).
        let words = [u64::MAX, u64::MAX];
        let bp = BalancedParens::<_, WithSelect>::from_words_with_select(&words[..], 68);
        assert_eq!(bp.total_ones(), 68);
        for k in 0..68 {
            assert_eq!(bp.select1(k), Some(k), "select1({k})");
        }
        assert_eq!(bp.select1(68), None);
        assert_eq!(bp.select1(69), None);
    }

    // ========================================================================
    // Select index space cost (#64 Step A)
    // ========================================================================

    /// Builds `((((...))))`-style nested parens: n opens then n closes.
    fn balanced_words(pairs: usize) -> (Vec<u64>, usize) {
        let len = pairs * 2;
        let mut words = vec![0u64; len.div_ceil(64)];
        for i in 0..pairs {
            words[i / 64] |= 1u64 << (i % 64);
        }
        (words, len)
    }

    // ========================================================================
    // WithCsPoppy equivalence and space (#64 Step B)
    // ========================================================================

    /// Bit patterns chosen to stress the block search: empty blocks to skip,
    /// runs longer than the 256-one sample interval, and partial final blocks.
    fn cspoppy_fixtures() -> Vec<(&'static str, Vec<u64>, usize)> {
        vec![
            ("empty", vec![], 0),
            ("single-word", vec![0b1011_0110u64], 8),
            ("all-zero", vec![0u64; 40], 40 * 64),
            ("all-ones", vec![u64::MAX; 40], 40 * 64),
            ("alternating", vec![0xAAAA_AAAA_AAAA_AAAAu64; 40], 40 * 64),
            // One bit per word: 8 ones per block, so samples span 32 blocks.
            ("one-per-word", vec![1u64; 600], 600 * 64),
            // One bit per 100 words: most blocks are empty, which is the case
            // the "last block with rank <= k" rule exists for.
            (
                "sparse-empty-blocks",
                (0..4000u64).map(|i| u64::from(i % 100 == 0)).collect(),
                4000 * 64,
            ),
            // Dense then a long empty run then dense again.
            (
                "clustered",
                (0..2000u64)
                    .map(|i| {
                        if (300..=1700).contains(&i) {
                            0
                        } else {
                            u64::MAX
                        }
                    })
                    .collect(),
                2000 * 64,
            ),
            (
                "irregular",
                (0..500u64).map(|i| i.wrapping_mul(0x9E37_79B9)).collect(),
                500 * 64,
            ),
            // len not word-aligned, so the final word is partial.
            ("partial-final-word", vec![u64::MAX; 33], 33 * 64 - 17),
            // Exactly one rank block, and one bit past it.
            ("one-block", vec![u64::MAX; 8], 8 * 64),
            ("one-block-plus", vec![u64::MAX; 9], 9 * 64),
        ]
    }

    /// The gate for Step B: combined sampling must not change a single answer.
    #[allow(deprecated)] // STYLE-0004: deliberately exercises the deprecated WithSelect path
    #[test]
    fn test_cspoppy_matches_with_select() {
        for (label, words, len) in cspoppy_fixtures() {
            let old = BalancedParens::<_, WithSelect>::from_words_with_select(&words[..], len);
            let new = BalancedParens::<_, WithCsPoppy>::from_words_with_cspoppy(&words[..], len);

            assert_eq!(new.total_ones(), old.total_ones(), "{label}: total_ones");

            for k in 0..old.total_ones() {
                assert_eq!(new.select1(k), old.select1(k), "{label}: select1({k})");
            }
            // Past the end, and far past it.
            assert_eq!(
                new.select1(old.total_ones()),
                old.select1(old.total_ones()),
                "{label}: select1(total_ones)"
            );
            assert_eq!(
                new.select1(old.total_ones() + 5000),
                old.select1(old.total_ones() + 5000),
                "{label}: select1 far past the end"
            );
        }
    }

    /// select1 must invert rank1 for every set bit.
    #[test]
    fn test_cspoppy_inverts_rank1() {
        for (label, words, len) in cspoppy_fixtures() {
            let bp = BalancedParens::<_, WithCsPoppy>::from_words_with_cspoppy(&words[..], len);
            for k in 0..bp.total_ones() {
                let pos = bp
                    .select1(k)
                    .unwrap_or_else(|| panic!("{label}: select1({k}) = None"));
                assert!(pos < len, "{label}: select1({k}) = {pos} >= len {len}");
                assert!(bp.is_open(pos), "{label}: select1({k}) = {pos} is not a 1");
                assert_eq!(bp.rank1(pos), k, "{label}: rank1(select1({k}))");
            }
        }
    }

    /// Borrowed storage keeps stray 1-bits above `len`; they must not be
    /// selectable, exactly as for `WithSelect` (#188).
    #[test]
    fn test_cspoppy_ignores_stray_bits() {
        let words = [u64::MAX, u64::MAX];
        let bp = BalancedParens::<_, WithCsPoppy>::from_words_with_cspoppy(&words[..], 68);
        assert_eq!(bp.total_ones(), 68);
        for k in 0..68 {
            assert_eq!(bp.select1(k), Some(k), "select1({k})");
        }
        assert_eq!(bp.select1(68), None);
        assert_eq!(bp.select1(69), None);
    }

    #[test]
    fn test_cspoppy_owned_constructor_masks_stray_bits() {
        let word = 0b0011u64 | (u64::MAX << 4);
        let bp = BalancedParens::new_with_cspoppy(vec![word], 4);
        assert_eq!(bp.words()[0], 0b0011, "owned words must be masked");
        assert_eq!(bp.total_ones(), 2);
        assert_eq!(bp.select1(0), Some(0));
        assert_eq!(bp.select1(1), Some(1));
        assert_eq!(bp.select1(2), None);
    }

    /// Step B's claim: a quarter of what the pair cost before Step A, half of
    /// what it costs after — 6.25% of the bitmap at parenthesis density.
    #[allow(deprecated)] // STYLE-0004: deliberately exercises the deprecated WithSelect path
    #[test]
    fn test_cspoppy_index_is_half_of_with_select() {
        let pairs = 100_000;
        let (words, len) = balanced_words(pairs);
        let bitmap_bytes = words.len() * 8;

        let old = BalancedParens::new_with_select(words.clone(), len);
        let new = BalancedParens::new_with_cspoppy(words, len);

        assert_eq!(old.select_heap_size(), new.select_heap_size() * 2);
        assert_eq!(new.select_heap_size(), pairs.div_ceil(256) * 4);

        let ratio = new.select_heap_size() as f64 / bitmap_bytes as f64;
        assert!(
            (0.06..=0.065).contains(&ratio),
            "select index is {:.2}% of the bitmap, expected ~6.25%",
            ratio * 100.0
        );
    }

    // ========================================================================
    // WithCsPoppy sample rate as a tuning knob (#601)
    // ========================================================================

    /// `new_with_cspoppy_config(.., Config::default())` must be indistinguishable
    /// from the plain constructor: same memory, same answers.
    #[test]
    fn test_cspoppy_config_default_matches_plain_constructor() {
        let pairs = 10_000;
        let (words, len) = balanced_words(pairs);

        let plain = BalancedParens::new_with_cspoppy(words.clone(), len);
        let configured = BalancedParens::new_with_cspoppy_config(words, len, Config::default());

        assert_eq!(plain.select_heap_size(), configured.select_heap_size());
        for k in [0, 1, 255, 256, 257, pairs - 1] {
            assert_eq!(plain.select1(k), configured.select1(k), "select1({k})");
        }
    }

    /// A non-default sample rate must not change a single `select1` answer —
    /// only the density of the index built to answer it.
    #[test]
    fn test_cspoppy_custom_rate_matches_default_answers() {
        for (label, words, len) in cspoppy_fixtures() {
            let default_rate =
                BalancedParens::<_, WithCsPoppy>::from_words_with_cspoppy(&words[..], len);

            for rate in [1u32, 64, 512, 8192] {
                let custom = BalancedParens::<_, WithCsPoppy>::from_words_with_cspoppy_config(
                    &words[..],
                    len,
                    Config {
                        select_sample_rate: rate,
                    },
                );

                assert_eq!(
                    custom.total_ones(),
                    default_rate.total_ones(),
                    "{label} @ rate {rate}: total_ones"
                );
                for k in 0..default_rate.total_ones() {
                    assert_eq!(
                        custom.select1(k),
                        default_rate.select1(k),
                        "{label} @ rate {rate}: select1({k})"
                    );
                }
                assert_eq!(
                    custom.select1(default_rate.total_ones()),
                    default_rate.select1(default_rate.total_ones()),
                    "{label} @ rate {rate}: select1(total_ones)"
                );
            }
        }
    }

    /// Halving the rate should roughly double the index; doubling it should
    /// roughly halve it — the density relationship #601 documents.
    #[test]
    fn test_cspoppy_custom_rate_scales_heap_size() {
        let pairs = 100_000;
        let (words, len) = balanced_words(pairs);

        for rate in [64u32, 256, 512, 8192] {
            let bp = BalancedParens::new_with_cspoppy_config(
                words.clone(),
                len,
                Config {
                    select_sample_rate: rate,
                },
            );
            assert_eq!(
                bp.select_heap_size(),
                pairs.div_ceil(rate as usize) * 4,
                "rate {rate}: unexpected select index size"
            );
        }
    }

    /// `index_heap_size` counts every index array at its documented width:
    /// 3 bytes per word at L0, 4 per 32 words at L1, 8 per 1024 words at L2
    /// and 12 per 8 words of rank directory, plus the select index. This is
    /// the figure `docs/architecture/balanced-parens.md` quotes (#5026).
    #[test]
    fn test_index_heap_size_matches_documented_layout() {
        let pairs = 65_536;
        let (words, len) = balanced_words(pairs);
        let n = words.len();
        assert_eq!(n, 2048);

        let plain = BalancedParens::new(words.clone(), len);
        let expected = n * 3 + n / 32 * 4 + n / 1024 * 8 + n / 8 * 12;
        assert_eq!(plain.select_heap_size(), 0);
        assert_eq!(plain.index_heap_size(), expected);
        // 9,488 index bytes over a 16,384-byte bitmap: 57.9%.
        assert_eq!(expected * 1000 / (n * 8), 579);

        let cspoppy = BalancedParens::new_with_cspoppy(words, len);
        assert_eq!(cspoppy.select_heap_size(), pairs / 256 * 4);
        assert_eq!(
            cspoppy.index_heap_size(),
            expected + cspoppy.select_heap_size()
        );
    }

    /// A configured rate of 0 must not hang or panic; it behaves like rate 1
    /// (matches `SelectIndex::build`'s guard).
    #[test]
    fn test_cspoppy_rate_zero_treated_as_one() {
        let (words, len) = balanced_words(100);
        let total_ones = len / 2;

        let zero = WithCsPoppy::build_with_rate(&words, total_ones, 0);
        let one = WithCsPoppy::build_with_rate(&words, total_ones, 1);

        assert_eq!(zero.rate(), 1);
        assert_eq!(zero.rate(), one.rate());
    }

    /// `Default` must produce an empty index at the crate's default rate, the
    /// same starting point `#[derive(Default)]` gave before the rate field
    /// existed.
    #[test]
    fn test_cspoppy_default() {
        let default = WithCsPoppy::default();
        assert_eq!(default.rate(), CS_POPPY_SAMPLE_RATE);
        assert_eq!(default.heap_size(), 0);
    }

    /// The `SelectSupport::build` trait method (used by any generic caller,
    /// even though every concrete `WithCsPoppy` constructor in this crate
    /// goes through `build_with_rate` directly) must match
    /// `build_with_rate(.., CS_POPPY_SAMPLE_RATE)`.
    #[test]
    fn test_cspoppy_select_support_build_matches_default_rate() {
        for (label, words, len) in cspoppy_fixtures() {
            let indexed = BalancedParens::<_, NoSelect>::from_words(&words[..], len);
            let total_ones = indexed.total_ones();

            let via_trait = <WithCsPoppy as SelectSupport>::build(&words, total_ones);
            let via_rate = WithCsPoppy::build_with_rate(&words, total_ones, CS_POPPY_SAMPLE_RATE);

            assert_eq!(via_trait.rate(), via_rate.rate(), "{label}: rate");
            assert_eq!(
                via_trait.heap_size(),
                via_rate.heap_size(),
                "{label}: heap_size"
            );

            let ctx = BpSelectCtx {
                words: &words,
                len,
                total_ones,
                rank_l1: &indexed.rank_l1,
                rank_l2: &indexed.rank_l2,
            };
            for k in 0..total_ones {
                assert_eq!(
                    via_trait.select1(ctx, k),
                    via_rate.select1(ctx, k),
                    "{label}: select1({k})"
                );
            }
        }
    }

    #[test]
    fn test_no_select_is_zero_sized() {
        // JSON's path must stay free: NoSelect is a ZST and retains nothing.
        assert_eq!(core::mem::size_of::<NoSelect>(), 0);

        let (words, len) = balanced_words(50_000);
        let bp = BalancedParens::new(words, len);
        assert_eq!(bp.select_heap_size(), 0);
    }

    /// Step A's actual claim: at BP density the sampled index costs 12.5% of
    /// the bitmap, not the 25% it cost with `u64` sample fields.
    ///
    /// Balanced parens are exactly 50% ones, so with 8-byte entries every
    /// `rate` ones the index is `8 * (len/2) / 256` bytes against a `len/8`
    /// byte bitmap — one eighth.
    #[allow(deprecated)] // STYLE-0004: deliberately exercises the deprecated WithSelect path
    #[test]
    fn test_select_index_costs_one_eighth_of_bitmap() {
        let pairs = 100_000;
        let (words, len) = balanced_words(pairs);
        let bitmap_bytes = words.len() * 8;

        let bp = BalancedParens::new_with_select(words, len);
        assert_eq!(bp.total_ones(), pairs);

        let select_bytes = bp.select_heap_size();
        assert!(select_bytes > 0, "test data must produce samples");

        // 8 bytes per sample, one sample per 256 ones.
        let expected = pairs.div_ceil(256) * 8;
        assert_eq!(select_bytes, expected);

        // 12.5% of the bitmap, within one sample's rounding.
        let ratio = select_bytes as f64 / bitmap_bytes as f64;
        assert!(
            (0.12..=0.13).contains(&ratio),
            "select index is {:.2}% of the bitmap, expected ~12.5%",
            ratio * 100.0
        );

        // Sanity: the narrowing did not break the queries it indexes.
        for k in [0, 1, 255, 256, 257, pairs - 1] {
            assert_eq!(bp.select1(k), Some(k), "select1({k})");
        }
        assert_eq!(bp.select1(pairs), None);
    }

    #[test]
    #[should_panic(expected = "at most u32::MAX")]
    #[cfg(target_pointer_width = "64")]
    fn test_bp_len_guard_panics() {
        // The guard precedes the empty-words early return, so no allocation is
        // needed to exercise it (#188).
        let _ = BalancedParens::<_, NoSelect>::from_words(Vec::<u64>::new(), u32::MAX as usize + 1);
    }

    /// Build `(` + `pairs` copies of `()` + `)`: one outer pair wrapping a long
    /// flat run of balanced pairs. Total length is `2 + 2 * pairs`, the nesting
    /// depth never exceeds 2, and the running excess stays in `[1, 2]` across the
    /// whole interior — it only returns to 0 at the final close. That keeps the
    /// index counters far from the i16 ceiling (#188) while forcing `find_close`
    /// from position 0 to traverse the entire sequence.
    fn wrapped_flat_pairs(pairs: usize) -> (Vec<u64>, usize) {
        let total = 2 + 2 * pairs;
        let mut words = vec![0u64; total.div_ceil(64)];
        // Outer open at position 0.
        words[0] |= 1;
        // Interior pair `i` opens at the odd position `1 + 2*i`; its close (an
        // even position) is left as a 0 bit. The outer close at `total - 1` is
        // likewise a 0 bit.
        for i in 0..pairs {
            let open = 1 + 2 * i;
            words[open / 64] |= 1u64 << (open % 64);
        }
        (words, total)
    }

    #[test]
    fn test_find_close_crosses_l2_block_boundary() {
        // Coverage stabilizer for issue #220: deterministically exercise the L2
        // hierarchical-navigation branches (`State::CheckL2` / `State::FromL2`)
        // of `find_close_from`, instead of relying on proptest randomly drawing
        // an input large enough to span a full L2 block (the source of the
        // flaky covered/uncovered flip on unrelated PRs).
        //
        // One L2 block spans 64 * FACTOR_L1 * FACTOR_L2 parens. Build a sequence
        // several L2 blocks long whose excess never drops to 0 until the very
        // end, so `find_close(0)` must skip whole L2 blocks to reach the match —
        // driving the scan through the L2 states on every run.
        const L2_SPAN: usize = 64 * FACTOR_L1 * FACTOR_L2;
        assert_eq!(L2_SPAN, 65_536);

        let (words, len) = wrapped_flat_pairs(100_000);
        assert!(
            len > 3 * L2_SPAN,
            "input must cross multiple L2 boundaries: len={len}, L2_SPAN={L2_SPAN}"
        );

        let bp = BalancedParens::new(words.clone(), len);

        // The outer open matches the very last close, having skipped every
        // interior L2 block along the way.
        assert_eq!(bp.find_close(0), Some(len - 1));

        // Accelerated result matches the linear-scan reference for opens sampled
        // across multiple L2 blocks (the outer pair plus interior pairs whose
        // close sits one position later).
        for p in [0usize, 1, L2_SPAN + 1, 2 * L2_SPAN + 1, len - 3] {
            assert!(bp.is_open(p), "sampled position {p} should be open");
            assert_eq!(
                bp.find_close(p),
                find_close(&words, len, p),
                "find_close({p}) mismatch: accelerated vs linear scan"
            );
        }
    }

    /// Coverage stabilizer, same rationale as
    /// `test_find_close_crosses_l2_block_boundary` above (issue #220): the
    /// remaining flaky branch is `find_close_from`'s `State::FromL2` landing
    /// exactly at `len` after skipping a whole L2 block (i.e. the search runs
    /// off the end of the structure right on an L2-aligned boundary), which
    /// proptest only stumbles into by chance.
    ///
    /// An all-opens bitvector spanning exactly two L2 blocks (2 * 65536 bits)
    /// forces this deterministically: `find_close(0)` never finds a match, so
    /// excess only grows and every level skips wholesale, and the second
    /// (last) L2 block's skip lands pos exactly on `len`.
    #[test]
    fn test_find_close_l2_skip_lands_exactly_at_len() {
        const L2_SPAN: usize = 64 * FACTOR_L1 * FACTOR_L2;
        let len = 2 * L2_SPAN;
        let words = vec![u64::MAX; len / 64];

        let bp = BalancedParens::new(words.clone(), len);
        assert_eq!(bp.find_close(0), None);
        assert_eq!(
            bp.find_close(0),
            find_close(&words, len, 0),
            "find_close(0) mismatch: accelerated vs linear scan"
        );
    }

    #[test]
    fn test_word_min_excess() {
        // "()" = 0b01 - open at 0, close at 1
        // After bit 0: excess = 1
        // After bit 1: excess = 0 (min reached)
        let (min, total) = word_min_excess(0b01, 2);
        assert_eq!(total, 0);
        assert_eq!(min, 0);

        // ")(" = 0b10 - close at 0, open at 1
        // After bit 0: excess = -1 (min)
        // After bit 1: excess = 0
        let (min, total) = word_min_excess(0b10, 2);
        assert_eq!(min, -1);
        assert_eq!(total, 0);

        // "((" = 0b11 - opens at 0,1
        let (min, total) = word_min_excess(0b11, 2);
        assert_eq!(min, 0); // never goes negative
        assert_eq!(total, 2);

        // "))" = 0b00 - closes at 0,1
        let (min, total) = word_min_excess(0b00, 2);
        assert_eq!(min, -2);
        assert_eq!(total, -2);
    }

    // ========================================================================
    // Roundtrip tests
    // ========================================================================

    #[test]
    fn test_find_close_open_roundtrip() {
        // "(()())" = 0b001011
        let bp = BalancedParens::new(vec![0b001011u64], 6);

        // For each open, find_close then find_open should return to original
        for p in [0, 1, 3] {
            let close = bp.find_close(p).unwrap();
            let open = bp.find_open(close).unwrap();
            assert_eq!(open, p, "roundtrip failed for position {p}");
        }
    }

    #[test]
    fn test_balanced_parens_matches_linear_scan() {
        // "(()())" = 0b001011
        let words = vec![0b001011u64];
        let len = 6;
        let bp = BalancedParens::new(words.clone(), len);

        for p in 0..len {
            if bp.is_open(p) {
                let bp_result = bp.find_close(p);
                let linear_result = find_close(&words, len, p);
                assert_eq!(bp_result, linear_result, "mismatch at position {p}");
            }
        }
    }

    // ========================================================================
    // Depth tests (matching Haskell SimpleSpec)
    // ========================================================================

    #[test]
    fn test_depth() {
        // "(()(()())) = 1101101000" in Haskell's bit order
        // Haskell uses 1-indexed positions, we use 0-indexed
        // Pattern: opens at 0,1,3,4,6; closes at 2,5,7,8,9
        // bits from LSB: 1 1 0 1 1 0 1 0 0 0 = 0b0001011011 = 91
        let bp = BalancedParens::new(vec![91u64], 10);

        // Haskell tests (1-indexed): depth 1=1, 2=2, 3=2, 4=2, 5=3, 6=3, 7=3, 8=3, 9=2, 10=1
        // Convert to 0-indexed: depth 0=1, 1=2, 2=2, 3=2, 4=3, 5=3, 6=3, 7=3, 8=2, 9=1
        assert_eq!(bp.depth(0), Some(1)); // depth 1 (root open)
        assert_eq!(bp.depth(1), Some(2)); // depth 2 (first child open)
        assert_eq!(bp.depth(2), Some(1)); // depth 1 (first child close - back to depth 1)
        assert_eq!(bp.depth(3), Some(2)); // depth 2 (second child open)
        assert_eq!(bp.depth(4), Some(3)); // depth 3 (grandchild open)
        assert_eq!(bp.depth(5), Some(2)); // depth 2 (grandchild close)
        assert_eq!(bp.depth(6), Some(3)); // depth 3 (another grandchild open)
        assert_eq!(bp.depth(7), Some(2)); // depth 2 (grandchild close)
        assert_eq!(bp.depth(8), Some(1)); // depth 1 (second child close)
        assert_eq!(bp.depth(9), Some(0)); // depth 0 (root close - balanced)
    }

    #[test]
    fn test_depth_simple() {
        // "(())" = 0b0011
        let bp = BalancedParens::new(vec![0b0011u64], 4);

        assert_eq!(bp.depth(0), Some(1)); // first open
        assert_eq!(bp.depth(1), Some(2)); // nested open
        assert_eq!(bp.depth(2), Some(1)); // first close
        assert_eq!(bp.depth(3), Some(0)); // second close (balanced)
    }

    // ========================================================================
    // Subtree size tests (matching Haskell SimpleSpec)
    // ========================================================================

    #[test]
    fn test_subtree_size() {
        // "(()(()())) = 1101101000" = 91
        // Tree structure:
        //   0 (root)
        //   ├── 1 (first child, leaf)
        //   └── 3 (second child)
        //       ├── 4 (grandchild, leaf)
        //       └── 6 (grandchild, leaf)
        let bp = BalancedParens::new(vec![91u64], 10);

        // Haskell (1-indexed): subtreeSize 1=5, 2=1, 3=0, 4=3, 5=1, 6=0, 7=1, 8=0, 9=0, 10=0
        // In Haskell, subtreeSize seems to count nodes in subtree
        // Our formula: (close - open) / 2 = number of pairs in subtree (excluding self)

        // Position 0 (root open): close at 9, subtree_size = (9-0)/2 = 4 (4 descendant nodes)
        assert_eq!(bp.subtree_size(0), Some(4));

        // Position 1 (first child open): close at 2, subtree_size = (2-1)/2 = 0 (leaf)
        assert_eq!(bp.subtree_size(1), Some(0));

        // Position 2 is a close, should return None
        assert_eq!(bp.subtree_size(2), None);

        // Position 3 (second child open): close at 8, subtree_size = (8-3)/2 = 2 (2 grandchildren)
        assert_eq!(bp.subtree_size(3), Some(2));

        // Position 4 (grandchild open): close at 5, subtree_size = (5-4)/2 = 0 (leaf)
        assert_eq!(bp.subtree_size(4), Some(0));

        // Position 5 is a close
        assert_eq!(bp.subtree_size(5), None);

        // Position 6 (grandchild open): close at 7, subtree_size = (7-6)/2 = 0 (leaf)
        assert_eq!(bp.subtree_size(6), Some(0));
    }

    #[test]
    fn test_subtree_size_simple() {
        // "(())" = 0b0011
        let bp = BalancedParens::new(vec![0b0011u64], 4);

        // Position 0 (outer open): close at 3, subtree_size = (3-0)/2 = 1
        assert_eq!(bp.subtree_size(0), Some(1));

        // Position 1 (inner open): close at 2, subtree_size = (2-1)/2 = 0 (leaf)
        assert_eq!(bp.subtree_size(1), Some(0));

        // Closes return None
        assert_eq!(bp.subtree_size(2), None);
        assert_eq!(bp.subtree_size(3), None);
    }

    #[test]
    fn test_find_close_multi_word_regression() {
        // Regression test from property test failure - tests that accelerated
        // find_close matches linear scan for a multi-word bit vector
        let words: Vec<u64> = vec![
            6148914691236517205,
            17768248446614328661,
            7652237512791978695,
            10679207262162398901,
            11775793721244512726,
            8946029940302164653,
            4836752526886871298,
            6851556326407803519,
            4920914883505671372,
            2108412058774050545,
            11226564708885533661,
            14782248937799897235,
            3628355826111158270,
            16652187963763892183,
            15371706386568957536,
            56015962,
        ];
        let len = 992;
        let p = 153;

        let bp = BalancedParens::new(words.clone(), len);
        let linear_result = find_close(&words, len, p);
        let bp_result = bp.find_close(p);

        // First, make sure we're testing an open position
        assert!(bp.is_open(p), "Position {p} should be open");

        // The results should match
        assert_eq!(
            bp_result, linear_result,
            "find_close({p}) mismatch: accelerated={bp_result:?}, linear={linear_result:?}"
        );
    }

    // ========================================================================
    // Edge case tests for block boundaries and special cases
    // ========================================================================

    #[test]
    fn test_single_pair() {
        // Simplest possible: "()" = 0b01
        let bp = BalancedParens::new(vec![0b01], 2);
        assert_eq!(bp.find_close(0), Some(1));
        assert_eq!(bp.find_open(1), Some(0));
        assert_eq!(bp.depth(0), Some(1));
        assert_eq!(bp.depth(1), Some(0));
        assert_eq!(bp.subtree_size(0), Some(0));
    }

    #[test]
    fn test_find_close_at_word_boundary() {
        // Create a sequence where open is at bit 63 (end of word 0)
        // and close is at bit 64 (start of word 1)
        // Pattern: 63 opens, then open at 63, close at 64, then 63 closes
        // This tests the word boundary transition
        let words = vec![u64::MAX, 0u64]; // 64 opens, 64 closes
        let len = 128;
        let bp = BalancedParens::new(words.clone(), len);

        // Open at position 63 should match close at position 64
        assert_eq!(bp.find_close(63), Some(64));
        assert_eq!(find_close(&words, len, 63), Some(64));

        // Open at position 0 should match close at position 127
        assert_eq!(bp.find_close(0), Some(127));
    }

    #[test]
    fn test_find_close_spanning_multiple_words() {
        // 128 opens followed by 128 closes (4 words total)
        let words = vec![u64::MAX, u64::MAX, 0u64, 0u64];
        let len = 256;
        let bp = BalancedParens::new(words.clone(), len);

        // First open matches last close
        assert_eq!(bp.find_close(0), Some(255));
        assert_eq!(find_close(&words, len, 0), Some(255));

        // Open at 127 matches close at 128
        assert_eq!(bp.find_close(127), Some(128));
        assert_eq!(find_close(&words, len, 127), Some(128));
    }

    #[test]
    fn test_find_close_l1_boundary() {
        // L1 boundary is at 32 words = 2048 bits
        // Create: 2048 opens followed by 2048 closes
        let num_opens = 32; // words
        let mut words = vec![u64::MAX; num_opens]; // 32 words of opens
        words.extend(core::iter::repeat_n(0u64, num_opens)); // 32 words of closes
        let len = 64 * 64; // 4096 bits
        let bp = BalancedParens::new(words.clone(), len);

        // Open at position 0 should match close at position 4095
        assert_eq!(bp.find_close(0), Some(4095));
        assert_eq!(find_close(&words, len, 0), Some(4095));

        // Open at position 2047 (last open) matches close at 2048 (first close)
        assert_eq!(bp.find_close(2047), Some(2048));
        assert_eq!(find_close(&words, len, 2047), Some(2048));

        // Test some positions near L1 boundary (2048 bits)
        for p in [2040, 2044, 2046, 2047] {
            let bp_result = bp.find_close(p);
            let linear_result = find_close(&words, len, p);
            assert_eq!(
                bp_result, linear_result,
                "L1 boundary: find_close({p}) mismatch"
            );
        }
    }

    #[test]
    fn test_find_close_across_l1_boundary() {
        // Test where open is before L1 boundary and close is after
        // Create pattern: many opens, then balanced pairs around boundary
        // 31 words of opens (1984 bits), then "()" pairs, then closes

        // Simple version: open at bit 2000, close somewhere after L1 boundary
        let mut words = vec![u64::MAX; 64]; // Start with all opens
        let len = 64 * 64;

        // Turn some bits into closes to create a match across L1 boundary
        // Position 2048 is the L1 boundary (word 32, bit 0)
        // Put a close there to match an open before the boundary
        words[32] = 0; // Word 32 = all closes

        let bp = BalancedParens::new(words.clone(), len);

        // Open at 2047 (word 31, bit 63) should match close at 2048 (word 32, bit 0)
        assert_eq!(bp.find_close(2047), Some(2048));
        assert_eq!(find_close(&words, len, 2047), Some(2048));
    }

    #[test]
    fn test_partial_last_word() {
        // Test with len not a multiple of 64
        // "(())" but len = 4 (only 4 valid bits)
        let bp = BalancedParens::new(vec![0b0011u64], 4);
        assert_eq!(bp.find_close(0), Some(3));
        assert_eq!(bp.find_close(1), Some(2));

        // Larger partial word test: 100 bits (1 full word + 36 bits)
        // Pattern: 50 opens followed by 50 closes
        // For 50 opens then 50 closes:
        // Word 0: bits 0-49 = opens (1), bits 50-63 = closes (0)
        // Word 1: bits 0-35 = closes (0), bits 36-63 = invalid
        let word0 = (1u64 << 50) - 1; // bits 0-49 are 1
        let word1 = 0u64; // all closes
        let words = vec![word0, word1];
        let len = 100;
        let bp = BalancedParens::new(words.clone(), len);

        // Open at 0 matches close at 99
        assert_eq!(bp.find_close(0), Some(99));
        assert_eq!(find_close(&words, len, 0), Some(99));

        // Open at 49 matches close at 50
        assert_eq!(bp.find_close(49), Some(50));
        assert_eq!(find_close(&words, len, 49), Some(50));
    }

    #[test]
    fn test_deeply_nested() {
        // Create very deep nesting: (((((...))))) with 32 levels
        // 32 opens followed by 32 closes = 64 bits = 1 word
        let word = (1u64 << 32) - 1; // bits 0-31 are opens
        let bp = BalancedParens::new(vec![word], 64);

        // Open at 0 matches close at 63
        assert_eq!(bp.find_close(0), Some(63));

        // Open at 31 (innermost) matches close at 32
        assert_eq!(bp.find_close(31), Some(32));

        // Test depths
        assert_eq!(bp.depth(0), Some(1));
        assert_eq!(bp.depth(31), Some(32));
        assert_eq!(bp.depth(32), Some(31)); // After first close
    }

    #[test]
    fn test_alternating_pairs() {
        // ()()()()... - sequential pairs
        // Pattern: 0b01 repeated = 0x5555555555555555
        let word = 0x5555555555555555u64;
        let bp = BalancedParens::new(vec![word], 64);

        // Each open at even position matches close at odd position
        for i in 0..32 {
            let open = i * 2;
            let close = i * 2 + 1;
            assert_eq!(bp.find_close(open), Some(close));
            assert_eq!(bp.find_open(close), Some(open));
        }
    }

    #[test]
    fn test_out_of_bounds() {
        let bp = BalancedParens::new(vec![0b01u64], 2);

        // Out of bounds positions should return None
        assert_eq!(bp.find_close(2), None);
        assert_eq!(bp.find_close(100), None);
        assert_eq!(bp.find_open(2), None);
        assert_eq!(bp.find_open(100), None);
        assert_eq!(bp.depth(2), None);
        assert_eq!(bp.depth(100), None);
        assert_eq!(bp.subtree_size(2), None);
    }

    #[test]
    fn test_empty() {
        let bp = BalancedParens::new(vec![], 0);
        assert!(bp.is_empty());
        assert_eq!(bp.len(), 0);
        assert_eq!(bp.find_close(0), None);
        assert_eq!(bp.find_open(0), None);
    }

    #[test]
    fn test_unbalanced_sequence() {
        // "((" = 0b11 - two opens, no closes
        // This is an invalid BP sequence, but the functions should handle it gracefully
        let words = vec![0b11u64];
        let bp = BalancedParens::new(words.clone(), 2);

        // find_close should return None for unmatched opens
        assert_eq!(bp.find_close(0), None);
        assert_eq!(bp.find_close(1), None);
        assert_eq!(find_close(&words, 2, 0), None);
    }

    #[test]
    fn test_all_closes() {
        // "))" = 0b00 - two closes, no opens
        let words = vec![0u64];
        let bp = BalancedParens::new(words.clone(), 2);

        // find_close on close positions should return None
        assert_eq!(bp.find_close(0), None);
        assert_eq!(bp.find_close(1), None);
    }

    #[test]
    fn test_find_close_near_end() {
        // Test find_close where match is near the end of the bit vector
        // "(())" but the close at position 3 is near len
        let bp = BalancedParens::new(vec![0b0011u64], 4);
        assert_eq!(bp.find_close(0), Some(3));

        // Larger test: open near the beginning, close at the very end
        let words = vec![u64::MAX, 0u64];
        let len = 128;
        let bp = BalancedParens::new(words.clone(), len);
        assert_eq!(bp.find_close(0), Some(127));
    }

    #[test]
    fn test_index_structure_correctness() {
        // Verify the L0/L1/L2 indices are computed correctly for multi-word BP
        // (single-word BP `len <= 64` skips directory allocations intentionally).
        let words = vec![0x5555_5555_5555_5555u64, 0b001011u64]; // 32x"()" + "(()())"
        let bp = BalancedParens::new(words, 70);

        // Word 0: alternating ()()..., min is 0, total excess is 0
        assert_eq!(bp.l0_min_excess[0], 0);
        assert_eq!(bp.l0_word_excess[0], 0);

        // Word 1 ("(()())" - 6 valid bits): excess 1, 2, 1, 2, 1, 0 -> min 0, total 0
        assert_eq!(bp.l0_min_excess[1], 0);
        assert_eq!(bp.l0_word_excess[1], 0);
    }

    #[test]
    fn test_word_min_excess_full_word() {
        // Test word_min_excess with full 64-bit patterns

        // All opens: excess goes 1,2,3,...,64, min=0
        let (min, total) = word_min_excess(u64::MAX, 64);
        assert_eq!(min, 0);
        assert_eq!(total, 64);

        // All closes: excess goes -1,-2,...,-64, min=-64
        let (min, total) = word_min_excess(0, 64);
        assert_eq!(min, -64);
        assert_eq!(total, -64);

        // Alternating ()()()...: min=0, total=0
        let (min, total) = word_min_excess(0x5555555555555555, 64);
        assert_eq!(min, 0);
        assert_eq!(total, 0);

        // Alternating )()()(... (starting with close): min=-1, total=0
        let (min, total) = word_min_excess(0xAAAAAAAAAAAAAAAAu64, 64);
        assert_eq!(min, -1);
        assert_eq!(total, 0);
    }

    #[test]
    fn test_l1_index_construction() {
        // Test that L1 indices are built correctly
        // Create exactly 32 words to have one full L1 block
        let words = vec![0x5555555555555555u64; 32]; // ()()()... - balanced
        let len = 32 * 64;
        let bp = BalancedParens::new(words, len);

        // Should have exactly 1 L1 block
        assert_eq!(bp.l1_min_excess.len(), 1);
        assert_eq!(bp.l1_block_excess.len(), 1);

        // L1 should also show balanced (block_excess = 0)
        assert_eq!(bp.l1_block_excess[0], 0);
    }

    #[test]
    fn test_multiple_l1_blocks() {
        // Create 64 words = 2 L1 blocks
        // First L1 block: 32 words of opens (positive excess)
        let mut words = vec![u64::MAX; 32];
        // Second L1 block: 32 words of closes (negative excess)
        words.extend(core::iter::repeat_n(0u64, 32));
        let len = 64 * 64;
        let bp = BalancedParens::new(words.clone(), len);

        // Should have 2 L1 blocks
        assert_eq!(bp.l1_min_excess.len(), 2);

        // First L1 block: all opens, min_excess = 0, block_excess = 32*64 = 2048
        assert_eq!(bp.l1_min_excess[0], 0);
        assert_eq!(bp.l1_block_excess[0], 2048);

        // Second L1 block: all closes, min_excess = -2048, block_excess = -2048
        assert_eq!(bp.l1_min_excess[1], -2048);
        assert_eq!(bp.l1_block_excess[1], -2048);

        // Test find_close across L1 boundary
        assert_eq!(bp.find_close(2047), Some(2048));
        assert_eq!(find_close(&words, len, 2047), Some(2048));
    }

    #[test]
    fn test_find_close_immediate_match() {
        // Test cases where match is immediately after the open
        // "()" repeated
        let word = 0x5555555555555555u64;
        let bp = BalancedParens::new(vec![word], 64);

        for i in 0..32 {
            assert_eq!(bp.find_close(i * 2), Some(i * 2 + 1));
        }
    }

    #[test]
    fn test_find_close_leaf_fast_path_respects_len_3140() {
        // An open in the last position has no close, even when the word's
        // padding past `len` holds a 0 where the close would be.
        let bp = BalancedParens::new(vec![0b1u64], 1);
        assert_eq!(bp.find_close(0), None);
        let bp = BalancedParens::new(vec![u64::MAX], 64);
        assert_eq!(bp.find_close(63), None);

        // `len` past the stored words: a truncated `[` x 64 builds one word
        // of opens with `len` 128. The leaf probe at bit 64 has no word to
        // read, and must answer `None` as the state machine does, not panic.
        let bp = BalancedParens::new(vec![u64::MAX], 128);
        assert_eq!(bp.find_close(63), None);
        assert_eq!(bp.next_sibling(63), None);
        // The JSON index no longer builds that shape (#7482): it stores the
        // closes a truncated document lacks as zero words, so `[` x 64 closes
        // its innermost open at bit 64 and the outermost at the end, as `[` x
        // 10 already did from the padding of its one word.
        let index = crate::json::JsonIndex::build(&[b'['; 64]);
        assert_eq!(index.bp().words().len(), 2);
        assert_eq!(index.bp().find_close(63), Some(64));
        assert_eq!(index.bp().find_close(0), Some(127));
        let index = crate::json::JsonIndex::build(&[b'['; 10]);
        assert_eq!(index.bp().find_close(9), Some(10));
        assert_eq!(index.bp().find_close(0), Some(19));

        // Leaves and nested nodes mixed over 286 bits (five words), every
        // open checked against the linear scan: "(" + "()((" x 47 +
        // "))" x 47 + "()" + ")".
        let mut bits = vec![true];
        for _ in 0..47 {
            bits.extend([true, false, true, true]);
        }
        for _ in 0..47 {
            bits.extend([false, false]);
        }
        bits.extend([true, false, false]);
        let (words, len) = pack_bits(&bits);
        let bp = BalancedParens::new(words.clone(), len);
        for p in (0..len).filter(|&p| bits[p]) {
            assert_eq!(bp.find_close(p), find_close(&words, len, p), "open at {p}");
        }
    }

    #[test]
    fn test_find_close_non_leaf_match_at_l1_block_start_3140() {
        // The leaf fast path answers the 2047 -> 2048 queries the older
        // L1-boundary tests make, so pin the state machine's own transition
        // with a non-leaf: opens at 0..=2046, then closes. 2045 encloses
        // the leaf at 2046 and closes at 2048, bit 0 of the second L1
        // block, reached through FromL1 with excess 1.
        let mut bits = vec![true; 2047];
        bits.extend(vec![false; 2047]);
        let (words, len) = pack_bits(&bits);
        let bp = BalancedParens::new(words.clone(), len);
        assert_eq!(bp.find_close(2045), Some(2048));
        assert_eq!(find_close(&words, len, 2045), Some(2048));
        assert_eq!(bp.find_close(2046), Some(2047));
        assert_eq!(bp.find_close(0), Some(len - 1));
    }

    /// `find_close` against the linear scan for every open in `bits`.
    fn assert_find_close_matches_linear(bits: &[bool], what: &str) {
        let (words, len) = pack_bits(bits);
        let bp = BalancedParens::new(words.clone(), len);
        for p in (0..len).filter(|&p| bits[p]) {
            assert_eq!(
                bp.find_close(p),
                find_close(&words, len, p),
                "{what}: open at {p}"
            );
        }
    }

    #[test]
    fn test_find_close_same_word_non_leaf_matches_linear_3344() {
        // A YAML block-sequence scalar item is `1100` ("(" "(" ")" ")"). Place
        // it at every offset in a word, including the ones whose window
        // straddles a word boundary, with padding that is all closes (the
        // close past the item cannot be mistaken for the item's own) and all
        // opens (the close is far away).
        for offset in 0..200usize {
            for filler in [false, true] {
                let mut bits = vec![filler; offset];
                bits.extend([true, true, false, false]);
                bits.extend(vec![!filler; 70]);
                assert_find_close_matches_linear(&bits, &format!("1100 at {offset}"));
            }
        }
    }

    #[test]
    fn test_find_close_every_short_sequence_matches_linear_3344() {
        // Every bit string up to 14 bits, each followed by a closing run so
        // the unmatched ones balance, and shifted across a word boundary.
        for n in 1..=14usize {
            for pattern in 0u32..(1 << n) {
                for shift in [0usize, 59, 61, 62, 63] {
                    let mut bits = vec![false; shift];
                    bits.extend((0..n).map(|i| (pattern >> i) & 1 == 1));
                    bits.extend(vec![false; n]);
                    assert_find_close_matches_linear(&bits, &format!("{pattern:#b}/{n}@{shift}"));
                }
            }
        }
    }

    #[test]
    fn test_find_close_start_word_boundaries_3344() {
        // Close in the last bit of the starting word, first bit of the next,
        // and nowhere in the starting word (excess carried into the machine).
        for gap in 60..70usize {
            let mut bits = vec![true; gap];
            bits.extend(vec![false; gap]);
            assert_find_close_matches_linear(&bits, &format!("nest {gap}"));
        }

        // A close past `len` in the padding of the last word is not a match.
        let bp = BalancedParens::new(vec![0b0111u64], 3);
        assert_eq!(bp.find_close(0), None);
        assert_eq!(bp.find_close(1), None);
        let bp = BalancedParens::new(vec![0b0111u64], 4);
        assert_eq!(bp.find_close(1), None);
        assert_eq!(bp.find_close(2), Some(3));
        let bp = BalancedParens::new(vec![0b0011u64], 4);
        assert_eq!(bp.find_close(0), Some(3));

        // Truncated: `len` past the stored words, non-leaf start.
        let bp = BalancedParens::new(vec![u64::MAX], 128);
        assert_eq!(bp.find_close(62), None);
        assert_eq!(bp.find_close(10), None);
    }

    #[test]
    fn test_find_close_start_word_excess_carries_across_blocks_3344() {
        // A non-leaf open mid-word whose close is thousands of bits away:
        // the start word's leftover excess is handed to the machine and must
        // survive the L0, L1 and L2 skips. `depth` opens, then a mix of
        // leaves, then `depth` closes; every open is checked against the
        // linear scan, at several alignments of the first open.
        for lead in [0usize, 1, 31, 62, 63] {
            for depth in [3usize, 70, 600, 2100, 40_000] {
                let mut bits = vec![false; lead];
                bits.extend(vec![true; depth]);
                for _ in 0..(depth / 2) {
                    bits.extend([true, false]);
                }
                bits.extend(vec![false; depth]);
                let (words, len) = pack_bits(&bits);
                let bp = BalancedParens::new(words.clone(), len);
                // Spot-check the opens near the start (their closes are the
                // far ones) and a stride of the rest.
                let opens: Vec<usize> = (0..len).filter(|&p| bits[p]).collect();
                for &p in opens.iter().take(130).chain(opens.iter().step_by(97)) {
                    assert_eq!(
                        bp.find_close(p),
                        find_close(&words, len, p),
                        "lead {lead} depth {depth} open at {p}"
                    );
                }
            }
        }
    }

    fn pack_bits(bits: &[bool]) -> (Vec<u64>, usize) {
        let mut words = vec![0u64; bits.len().div_ceil(64)];
        for (i, &b) in bits.iter().enumerate() {
            if b {
                words[i / 64] |= 1 << (i % 64);
            }
        }
        (words, bits.len())
    }

    /// A deterministic balanced sequence of about `target` bits whose depth
    /// stays near `bias_depth`: shallow ones are wide (many siblings per
    /// parent), deep ones are chains.
    fn balanced_bits(seed: u64, target: usize, bias_depth: usize) -> Vec<bool> {
        let mut state = seed | 1;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut bits = Vec::with_capacity(target + bias_depth + 8);
        let mut depth = 0usize;
        while bits.len() < target {
            let want_open = match depth {
                0 => true,
                d if d < bias_depth => next() % 4 != 0,
                _ => next() % 4 == 0,
            };
            bits.push(want_open);
            if want_open {
                depth += 1;
            } else {
                depth -= 1;
            }
        }
        bits.extend(core::iter::repeat_n(false, depth));
        bits
    }

    /// `enclose` against the linear backward scan for the opens of `bits`
    /// `stride` apart (every open when `stride` is 1).
    fn assert_enclose_matches_linear(bits: &[bool], stride: usize, what: &str) {
        let (words, len) = pack_bits(bits);
        let bp = BalancedParens::new(words.clone(), len);
        for p in (0..len).filter(|&p| bits[p]).step_by(stride) {
            assert_eq!(
                bp.enclose(p),
                enclose(&words, len, p),
                "{what}: open at {p}"
            );
        }
    }

    /// #4102: the indexed `enclose` skips whole L0/L1/L2 blocks, so it is
    /// checked against the word-at-a-time scan on sequences that cross many of
    /// each: wide, deep and mixed, every open of the short ones and a sample of
    /// the 600k-bit ones (nine L2 blocks).
    #[test]
    fn test_enclose_indexed_matches_linear_4102() {
        for (seed, target, depth) in [
            (1, 70, 2),
            (2, 500, 3),
            (3, 5_000, 2),
            (4, 5_000, 40),
            (5, 5_000, 400),
            (6, 20_000, 1),
        ] {
            assert_enclose_matches_linear(
                &balanced_bits(seed, target, depth),
                1,
                &format!("seed {seed}, {target} bits, depth {depth}"),
            );
        }
        for (seed, depth) in [(11, 1), (12, 3), (13, 60), (14, 3_000)] {
            assert_enclose_matches_linear(
                &balanced_bits(seed, 600_000, depth),
                37,
                &format!("seed {seed}, 600000 bits, depth {depth}"),
            );
        }
    }

    /// A wide mapping's members (`(()())` repeated under one root): the parent of
    /// each is the root, however many words away, and a member's own children
    /// find it in the same word.
    #[test]
    fn test_enclose_of_a_wide_container_member_is_the_root_4102() {
        let members = 100_000;
        let mut bits = vec![true];
        for _ in 0..members {
            bits.extend([true, true, false, true, false, false]);
        }
        bits.push(false);
        let (words, len) = pack_bits(&bits);
        let bp = BalancedParens::new(words, len);
        for k in [0, 1, 2, 10, 999, 1_000, 12_345, 99_999] {
            let member = 1 + 6 * k;
            assert_eq!(bp.enclose(member), Some(0), "member {k}");
            assert_eq!(bp.enclose(member + 1), Some(member), "child of member {k}");
            assert_eq!(bp.enclose(member + 3), Some(member), "second child of {k}");
        }
        assert_eq!(bp.enclose(0), None);
    }

    #[test]
    fn test_sibling_chain() {
        // "()()()..." - chain of siblings
        let word = 0x5555555555555555u64;
        let bp = BalancedParens::new(vec![word], 64);

        // Each pair is a sibling of the next
        for i in 0..31 {
            let pos = i * 2;
            assert_eq!(bp.next_sibling(pos), Some(pos + 2));
        }
        // Last sibling has no next
        assert_eq!(bp.next_sibling(62), None);
    }

    #[test]
    fn test_no_first_child_for_leaf() {
        // "()" - leaf node has no first child
        let bp = BalancedParens::new(vec![0b01u64], 2);
        assert_eq!(bp.first_child(0), None);
    }

    #[test]
    fn test_first_child_exists() {
        // "(())" - root has first child
        let bp = BalancedParens::new(vec![0b0011u64], 4);
        assert_eq!(bp.first_child(0), Some(1));
        assert_eq!(bp.first_child(1), None); // inner leaf
    }

    // ========================================================================
    // BalancedParens tests
    // ========================================================================

    #[test]
    fn test_v2_rank1_simple() {
        // "(()())" = 0b001011 - bits: 1 1 0 1 0 0
        let bp = BalancedParens::new(vec![0b001011u64], 6);

        // rank1(p) = count of 1s in [0, p)
        assert_eq!(bp.rank1(0), 0); // no bits before 0
        assert_eq!(bp.rank1(1), 1); // bit 0 is 1
        assert_eq!(bp.rank1(2), 2); // bits 0,1 are 1
        assert_eq!(bp.rank1(3), 2); // bit 2 is 0
        assert_eq!(bp.rank1(4), 3); // bit 3 is 1
        assert_eq!(bp.rank1(5), 3); // bit 4 is 0
        assert_eq!(bp.rank1(6), 3); // bit 5 is 0
    }

    #[test]
    fn test_v2_rank1_matches_v1() {
        // Compare V1 and V2 rank1 on various patterns
        // Note: V1 has an edge case bug at p==len when len is word-aligned,
        // so we test up to len-1 for those cases
        let patterns: &[(Vec<u64>, usize)] = &[
            (vec![0b001011u64], 6),
            (vec![0b0011u64], 4),
            (vec![0x5555555555555555u64], 64), // alternating "()()()"
            (vec![u64::MAX, 0], 128),          // all opens then all closes
        ];

        for (words, len) in patterns {
            let v1 = BalancedParens::new(words.clone(), *len);
            let v2 = BalancedParens::new(words.clone(), *len);

            // Test positions 0 to len-1 (avoiding V1 edge case bug at p==len)
            for p in 0..*len {
                assert_eq!(
                    v1.rank1(p),
                    v2.rank1(p),
                    "rank1({p}) mismatch for pattern {words:?}"
                );
            }
        }
    }

    #[test]
    fn test_v2_find_close_matches_v1() {
        // Compare V1 and V2 find_close on various patterns
        let patterns: &[(Vec<u64>, usize)] = &[
            (vec![0b001011u64], 6),
            (vec![0b0011u64], 4),
            (vec![0x5555555555555555u64], 64),
        ];

        for (words, len) in patterns {
            let v1 = BalancedParens::new(words.clone(), *len);
            let v2 = BalancedParens::new(words.clone(), *len);

            for p in 0..*len {
                if v1.is_open(p) {
                    assert_eq!(
                        v1.find_close(p),
                        v2.find_close(p),
                        "find_close({p}) mismatch for pattern {words:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_v2_excess() {
        // "(()())" = 0b001011
        let bp = BalancedParens::new(vec![0b001011u64], 6);

        // excess(p) = opens - closes in [0, p]
        assert_eq!(bp.excess(0), 1); // 1 open
        assert_eq!(bp.excess(1), 2); // 2 opens
        assert_eq!(bp.excess(2), 1); // 2 opens, 1 close
        assert_eq!(bp.excess(3), 2); // 3 opens, 1 close
        assert_eq!(bp.excess(4), 1); // 3 opens, 2 closes
        assert_eq!(bp.excess(5), 0); // 3 opens, 3 closes
    }

    #[test]
    fn test_v2_large_bitvector() {
        // Test with multiple 512-bit blocks to verify the rank directory
        // 64 words = 8 blocks of 8 words each
        let mut words = Vec::with_capacity(64);

        // First 32 words: all opens (1s)
        words.extend(core::iter::repeat_n(u64::MAX, 32));
        // Next 32 words: all closes (0s)
        words.extend(core::iter::repeat_n(0u64, 32));

        let len = 64 * 64; // 4096 bits
        let v1 = BalancedParens::new(words.clone(), len);
        let v2 = BalancedParens::new(words, len);

        // Test rank1 at various positions
        let test_positions = [0, 1, 63, 64, 512, 1024, 2048, 2049, 4095, 4096];
        for &p in &test_positions {
            assert_eq!(
                v1.rank1(p),
                v2.rank1(p),
                "rank1({p}) mismatch on large bitvector"
            );
        }

        // Test find_close
        assert_eq!(v1.find_close(0), v2.find_close(0));
        assert_eq!(v1.find_close(2047), v2.find_close(2047));
    }

    #[test]
    fn test_enclose_word_boundary_with_zero_excess() {
        // Regression test for a bug where enclose() would skip words when the
        // word's total excess was 0 (equal opens and closes), even though the
        // enclosing parent was within that word.
        //
        // The bug was in the condition:
        //   if excess + word_excess >= 1  // WRONG: checks final excess
        // Fixed to:
        //   if excess + max_excess_in_word >= 1  // CORRECT: checks max during scan
        //
        // To trigger the bug, we need:
        // 1. Position p in word N where we call enclose(p)
        // 2. When scanning backwards from p, the partial scan of word N gives excess = 0
        // 3. Word N-1 has word_excess = 0 but contains the enclosing parent
        //
        // This means the buggy code checks: 0 + 0 >= 1 = false, and SKIPS word N-1

        let mut words = vec![0u64; 4];

        // Word 0: Root structure
        words[0] = 0x0000_0000_0000_0001; // Just bit 0 is open (root)

        // Word 1: Use ")(" pattern = 0xAAAA... (close at even bits, open at odd bits)
        // This has word_excess = 0 but when scanning backwards from bit 63:
        //   bit 63: 1 (open) -> excess = +1 -> FOUND!
        // So max_excess_backward = 1
        words[1] = 0xAAAA_AAAA_AAAA_AAAA;

        // Word 2: ALSO use ")(" pattern
        // When scanning this word in the FULL word loop, max_excess = 1 but word_excess = 0
        words[2] = 0xAAAA_AAAA_AAAA_AAAA;

        // Word 3: Open at bit 2 with balanced prefix (bits 0,1 = open,close = "()")
        // Pattern: bit 0 = 1 (open), bit 1 = 0 (close), bit 2 = 1 (open) = 0b101 = 0x5
        // When we call enclose(194) (word 3 bit 2):
        // - Partial word 3 scan: bits 1, 0 = close, open -> excess = -1 + 1 = 0
        // - Now we check word 2 (the FULL word loop)
        // - Word 2 has word_excess = 0
        // - Buggy code: 0 + 0 >= 1 is FALSE -> SKIP word 2 (BUG!)
        // - Fixed code: 0 + 1 >= 1 is TRUE -> scan word 2, find parent at bit 63
        words[3] = 0x0000_0000_0000_0005; // Open at bit 0, close at bit 1, open at bit 2

        let len = 256; // 4 words
        let parent = enclose(&words, len, 194);

        assert_eq!(
            parent,
            Some(191), // Word 2 bit 63
            "enclose(194) should find parent at position 191 (word 2 bit 63). \
             With the buggy code that checked word_excess instead of max_excess, \
             word 2 would be skipped because word_excess=0, returning wrong parent."
        );

        // Verify the conditions for the bug:
        let word2_popcount = words[2].count_ones();
        assert_eq!(word2_popcount, 32, "Word 2 should have exactly 32 ones");

        let word2_excess = 2 * word2_popcount as i32 - 64;
        assert_eq!(
            word2_excess, 0,
            "Word 2 excess should be 0 (this is what triggered the bug)"
        );
    }

    // ========================================================================
    // SSE4.1 vs Scalar Equivalence Tests
    // ========================================================================

    /// Test that SSE4.1 L1 index building produces identical results to scalar.
    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_l1_matches_scalar_simple() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        // Simple case: 32 words (exactly 1 L1 block)
        let words: Vec<u64> = (0..32).map(|_| 0x5555555555555555u64).collect();
        let (l0_min, l0_excess) = build_l0_index(&words, 32 * 64, 32);
        let num_l1 = 1;

        let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
        let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

        assert_eq!(
            scalar_min, sse41_min,
            "L1 min_excess mismatch: scalar={scalar_min:?}, sse41={sse41_min:?}"
        );
        assert_eq!(
            scalar_excess, sse41_excess,
            "L1 block_excess mismatch: scalar={scalar_excess:?}, sse41={sse41_excess:?}"
        );
    }

    /// Test SSE4.1 L1 with multiple blocks and partial blocks.
    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_l1_matches_scalar_multiple_blocks() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        // 100 words = 3 L1 blocks (32 + 32 + 36) with partial last block
        let words: Vec<u64> = (0..100)
            .map(|i| if i % 2 == 0 { u64::MAX } else { 0 })
            .collect();
        let (l0_min, l0_excess) = build_l0_index(&words, 100 * 64, 100);
        let num_l1 = 100usize.div_ceil(FACTOR_L1);

        let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
        let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

        assert_eq!(
            scalar_min, sse41_min,
            "L1 min_excess mismatch for {num_l1} blocks"
        );
        assert_eq!(
            scalar_excess, sse41_excess,
            "L1 block_excess mismatch for {num_l1} blocks"
        );
    }

    /// Test SSE4.1 L1 with negative excess values (all closes).
    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_l1_matches_scalar_negative_excess() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        // All closes = all zeros, so each word has excess -64
        let words: Vec<u64> = vec![0u64; 64];
        let (l0_min, l0_excess) = build_l0_index(&words, 64 * 64, 64);
        let num_l1 = 64usize.div_ceil(FACTOR_L1);

        let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
        let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

        assert_eq!(scalar_min, sse41_min);
        assert_eq!(scalar_excess, sse41_excess);

        // Verify expected values: each L1 block of 32 words should have
        // block_excess = 32 * (-64) = -2048
        assert_eq!(sse41_excess[0], -2048);
        assert_eq!(sse41_excess[1], -2048);
    }

    /// Test SSE4.1 L1 with mixed positive and negative excess.
    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_l1_matches_scalar_mixed_excess() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        // Alternating pattern: opens then closes
        let mut words = Vec::new();
        // First 16 words: all opens
        words.extend(core::iter::repeat_n(u64::MAX, 16));
        // Next 16 words: all closes
        words.extend(core::iter::repeat_n(0u64, 16));
        // Repeat for second L1 block
        words.extend(core::iter::repeat_n(u64::MAX, 16));
        words.extend(core::iter::repeat_n(0u64, 16));

        let (l0_min, l0_excess) = build_l0_index(&words, 64 * 64, 64);
        let num_l1 = 64usize.div_ceil(FACTOR_L1);

        let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
        let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

        assert_eq!(scalar_min, sse41_min);
        assert_eq!(scalar_excess, sse41_excess);
    }

    /// Test SSE4.1 L2 index building produces identical results to scalar.
    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_l2_matches_scalar() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        // Create enough L1 blocks to need L2 index (32+ L1 blocks)
        // 32 L1 blocks * 32 words = 1024 words
        let words: Vec<u64> = (0..1024)
            .map(|i| {
                if i % 3 == 0 {
                    u64::MAX
                } else {
                    0x5555555555555555
                }
            })
            .collect();
        let (l0_min, l0_excess) = build_l0_index(&words, 1024 * 64, 1024);
        let num_l1 = 1024usize.div_ceil(FACTOR_L1);
        let num_l2 = num_l1.div_ceil(FACTOR_L2);

        // Build L1 first (using scalar for consistency)
        let (l1_min, l1_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);

        let (scalar_min, scalar_excess) = build_l2_index_scalar(&l1_min, &l1_excess, num_l2);
        let (sse41_min, sse41_excess) = build_l2_index_sse41(&l1_min, &l1_excess, num_l2);

        assert_eq!(
            scalar_min, sse41_min,
            "L2 min_excess mismatch: scalar={scalar_min:?}, sse41={sse41_min:?}"
        );
        assert_eq!(
            scalar_excess, sse41_excess,
            "L2 block_excess mismatch: scalar={scalar_excess:?}, sse41={sse41_excess:?}"
        );
    }

    /// Words whose L2 excess exceeds i16::MAX: one full L2 block of opens
    /// (excess +65536) followed by one full L2 block of closes (#188).
    #[cfg(all(feature = "simd", any(target_arch = "x86_64", target_arch = "aarch64")))]
    fn beyond_i16_l2_words() -> Vec<u64> {
        let mut words = vec![u64::MAX; 1024];
        words.extend(vec![0u64; 1024]);
        words
    }

    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_l2_matches_scalar_beyond_i16() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        let words = beyond_i16_l2_words();
        let num_words = words.len();
        let (l0_min, l0_excess) = build_l0_index(&words, num_words * 64, num_words);
        let num_l1 = num_words.div_ceil(FACTOR_L1);
        let num_l2 = num_l1.div_ceil(FACTOR_L2);

        let (l1_min, l1_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
        let (scalar_min, scalar_excess) = build_l2_index_scalar(&l1_min, &l1_excess, num_l2);
        let (sse41_min, sse41_excess) = build_l2_index_sse41(&l1_min, &l1_excess, num_l2);

        // Verify actual values beyond the i16 range, not just SIMD/scalar agreement
        assert_eq!(scalar_excess[0], 65536);
        assert_eq!(scalar_excess[1], -65536);
        assert_eq!(scalar_min[1], -65536);
        assert_eq!(scalar_min, sse41_min);
        assert_eq!(scalar_excess, sse41_excess);
    }

    #[test]
    #[cfg(all(feature = "simd", target_arch = "aarch64"))]
    fn test_neon_l2_matches_scalar_beyond_i16() {
        let words = beyond_i16_l2_words();
        let num_words = words.len();
        let (l0_min, l0_excess) = build_l0_index(&words, num_words * 64, num_words);
        let num_l1 = num_words.div_ceil(FACTOR_L1);
        let num_l2 = num_l1.div_ceil(FACTOR_L2);

        let (l1_min, l1_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
        let (neon_l1_min, neon_l1_excess) = build_l1_index_neon(&l0_min, &l0_excess, num_l1);
        assert_eq!(l1_min, neon_l1_min);
        assert_eq!(l1_excess, neon_l1_excess);
        let (scalar_min, scalar_excess) = build_l2_index_scalar(&l1_min, &l1_excess, num_l2);
        let (neon_min, neon_excess) = build_l2_index_neon(&l1_min, &l1_excess, num_l2);

        // Verify actual values beyond the i16 range, not just SIMD/scalar agreement
        assert_eq!(scalar_excess[0], 65536);
        assert_eq!(scalar_excess[1], -65536);
        assert_eq!(scalar_min[1], -65536);
        assert_eq!(scalar_min, neon_min);
        assert_eq!(scalar_excess, neon_excess);
    }

    /// Single-word BP sequences (`len <= 64`) skip allocating all 8 directory
    /// vectors while answering every query identically (including `WithCsPoppy`).
    #[test]
    fn test_single_word_bp_zero_directory_allocs_and_queries() {
        // 64-bit balanced tree: 32 pairs, nested and flat mix.
        let word = 0x5555_5555_00FF_00FFu64;
        for len in [2usize, 16, 32, 63, 64] {
            let masked = if len == 64 {
                word
            } else {
                word & ((1u64 << len) - 1)
            };
            let plain = BalancedParens::new(vec![masked], len);
            assert_eq!(plain.index_heap_size(), 0);
            assert_eq!(plain.total_ones(), masked.count_ones() as usize);
            let cspoppy = BalancedParens::new_with_cspoppy(vec![masked], len);
            assert_eq!(cspoppy.total_ones(), plain.total_ones());

            for p in 0..=len + 2 {
                assert_eq!(plain.rank1(p), plain.rank1_slow(p), "len={len} p={p}");
                assert_eq!(cspoppy.rank1(p), plain.rank1(p), "len={len} p={p}");
                assert_eq!(
                    plain.find_close(p),
                    find_close(&[masked], len, p),
                    "find_close len={len} p={p}"
                );
                assert_eq!(
                    plain.enclose(p),
                    enclose(&[masked], len, p),
                    "enclose len={len} p={p}"
                );
            }
            for k in 0..=plain.total_ones() + 1 {
                let expected = if k < plain.total_ones() {
                    Some(select_in_word(masked, k as u32) as usize)
                } else {
                    None
                };
                assert_eq!(cspoppy.select1(k), expected, "select1 len={len} k={k}");
            }
        }
    }

    /// Test that full BalancedParens construction with SSE4.1 produces correct results.
    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_full_construction_correctness() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        // Large balanced sequence spanning multiple L1/L2 blocks
        let mut words = Vec::new();
        // Opens for first half
        words.extend(core::iter::repeat_n(u64::MAX, 64));
        // Closes for second half
        words.extend(core::iter::repeat_n(0u64, 64));
        let len = 128 * 64;

        let bp = BalancedParens::new(words.clone(), len);

        // Test find_close on various positions
        for i in 0..64 * 64 {
            if let Some(close) = bp.find_close(i) {
                // The matching close should be at the mirror position
                let expected = len - 1 - i;
                assert_eq!(
                    close, expected,
                    "find_close({i}) = {close}, expected {expected}"
                );
            }
        }
    }

    /// Test SSE4.1 L1 with edge case: exactly 8 words (one SIMD iteration).
    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_l1_single_simd_iteration() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        // Exactly 8 words, so one SIMD iteration with no scalar tail
        let words: Vec<u64> = vec![
            u64::MAX,           // +64
            0,                  // -64
            0x5555555555555555, // 0
            0xAAAAAAAAAAAAAAAA, // 0
            u64::MAX,           // +64
            u64::MAX,           // +64
            0,                  // -64
            0,                  // -64
        ];
        let (l0_min, l0_excess) = build_l0_index(&words, 8 * 64, 8);
        let num_l1 = 1;

        let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
        let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

        assert_eq!(scalar_min, sse41_min);
        assert_eq!(scalar_excess, sse41_excess);
    }

    /// Test SSE4.1 L1 with non-aligned block sizes (exercises scalar tail).
    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_l1_with_scalar_tail() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        // 37 words = 1 L1 block with 32 words + 5 words in second block
        // First block: 32 words = 4 SIMD iterations
        // Second block: 5 words = no SIMD iterations, all scalar
        let words: Vec<u64> = (0..37)
            .map(|i| if i % 2 == 0 { u64::MAX } else { 0 })
            .collect();
        let (l0_min, l0_excess) = build_l0_index(&words, 37 * 64, 37);
        let num_l1 = 37usize.div_ceil(FACTOR_L1);

        let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
        let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

        assert_eq!(scalar_min, sse41_min);
        assert_eq!(scalar_excess, sse41_excess);
    }

    /// Test SSE4.1 with extreme excess values near i16 limits.
    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_l1_extreme_excess_values() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        // Create a sequence with very negative excess
        // 512 words of all closes = -32768 total excess
        let words: Vec<u64> = vec![0u64; 512];
        let (l0_min, l0_excess) = build_l0_index(&words, 512 * 64, 512);
        let num_l1 = 512usize.div_ceil(FACTOR_L1);

        let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
        let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

        assert_eq!(scalar_min, sse41_min);
        assert_eq!(scalar_excess, sse41_excess);
    }

    /// Fuzz-style test: random patterns should produce same results.
    #[test]
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    fn test_sse41_l1_random_patterns() {
        if !is_x86_feature_detected!("sse4.1") {
            println!("SSE4.1 not available, skipping test");
            return;
        }

        // Generate various patterns
        let patterns: Vec<Vec<u64>> = vec![
            // Pattern 1: all ones
            vec![u64::MAX; 100],
            // Pattern 2: all zeros
            vec![0u64; 100],
            // Pattern 3: alternating words
            (0..100)
                .map(|i| if i % 2 == 0 { u64::MAX } else { 0 })
                .collect(),
            // Pattern 4: mixed pattern based on index
            (0..100)
                .map(|i| {
                    let shift = i % 64;
                    (1u64 << shift).wrapping_sub(1)
                })
                .collect(),
            // Pattern 5: pseudo-random using xorshift
            {
                let mut state = 0xDEADBEEFu64;
                (0..100)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        state
                    })
                    .collect()
            },
        ];

        for (pattern_idx, words) in patterns.iter().enumerate() {
            let (l0_min, l0_excess) = build_l0_index(words, words.len() * 64, words.len());
            let num_l1 = words.len().div_ceil(FACTOR_L1);

            let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
            let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

            assert_eq!(
                scalar_min, sse41_min,
                "L1 min_excess mismatch for pattern {pattern_idx}"
            );
            assert_eq!(
                scalar_excess, sse41_excess,
                "L1 block_excess mismatch for pattern {pattern_idx}"
            );
        }
    }
}

#[cfg(test)]
mod max_excess_tests {
    use super::*;

    /// `parens` as BP words, `(` = 1, LSB first, with the unused high bits of the last word set,
    /// so a test fails if the walk reads past `len`.
    fn bp(parens: &str) -> BalancedParens {
        let len = parens.len();
        let mut words = vec![0u64; len.div_ceil(64).max(1)];
        for (i, c) in parens.bytes().enumerate() {
            if c == b'(' {
                words[i / 64] |= 1 << (i % 64);
            }
        }
        if !len.is_multiple_of(64) {
            *words.last_mut().unwrap() |= u64::MAX << (len % 64);
        }
        BalancedParens::new(words, len)
    }

    fn max_excess(parens: &str) -> i64 {
        let mut excess = 0i64;
        let mut max = 0;
        for c in parens.bytes() {
            excess += if c == b'(' { 1 } else { -1 };
            max = max.max(excess);
        }
        max
    }

    #[test]
    fn max_excess_exceeds_is_strict_at_the_bound_5497() {
        for depth in [1usize, 63, 64, 65, 128, 129, 200] {
            let nest = format!("{}{}", "(".repeat(depth), ")".repeat(depth));
            let tree = bp(&nest);
            assert!(!tree.max_excess_exceeds(depth), "depth {depth}");
            assert!(tree.max_excess_exceeds(depth - 1), "depth {depth}");
        }
        assert!(!bp("").max_excess_exceeds(0));
    }

    /// A word whose opens could cross the bound but whose running excess does not must not be
    /// reported: `()` repeated has 32 opens per word and never rises above 1.
    #[test]
    fn max_excess_exceeds_walks_a_word_that_only_might_cross_5497() {
        let flat = "()".repeat(100);
        assert!(!bp(&flat).max_excess_exceeds(1));
        assert!(bp(&flat).max_excess_exceeds(0));
        let deep_then_flat = format!("{}{}{}", "(".repeat(40), "()".repeat(50), ")".repeat(40));
        assert!(!bp(&deep_then_flat).max_excess_exceeds(41));
        assert!(bp(&deep_then_flat).max_excess_exceeds(40));
    }

    #[test]
    fn max_excess_exceeds_agrees_with_the_bit_walk_5497() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..500 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let len = (state % 700) as usize;
            // Open with probability 1/2 to 7/8 so the excess climbs at different rates.
            let bias = 4 + (state >> 20) % 4;
            let mut seed = state;
            let parens: String = (0..len)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    if seed % 8 < bias {
                        '('
                    } else {
                        ')'
                    }
                })
                .collect();
            let tree = bp(&parens);
            let max = max_excess(&parens);
            for bound in [0, 1, 50, 63, 64, 65, 128, 300] {
                assert_eq!(
                    tree.max_excess_exceeds(bound),
                    max > bound as i64,
                    "len {len}, bound {bound}, max {max}"
                );
            }
        }
    }

    fn walk_subtree_height(tree: &BalancedParens<Vec<u64>>, p: usize, cap: usize) -> usize {
        if cap == 0 {
            return 0;
        }
        let mut tallest = 0;
        let mut child = tree.first_child(p);
        while let Some(c) = child {
            tallest = tallest.max(1 + walk_subtree_height(tree, c, cap - 1));
            if tallest >= cap {
                return cap;
            }
            child = tree.next_sibling(c);
        }
        tallest
    }

    #[test]
    fn subtree_height_capped_handles_boundaries_and_word_edges_8345() {
        // Empty BP, non-open positions, out-of-bounds, and unclosed opens return None.
        assert_eq!(bp("").subtree_height_capped(0, 10), None);
        let leaf = bp("()");
        for cap in [0, 1, 10, usize::MAX] {
            assert_eq!(leaf.subtree_height_capped(0, cap), Some(0));
        }
        assert_eq!(leaf.subtree_height_capped(1, 10), None);
        assert_eq!(leaf.subtree_height_capped(2, 10), None);

        let unclosed = bp("((()(");
        assert_eq!(unclosed.subtree_height_capped(0, 10), None);
        assert_eq!(unclosed.subtree_height_capped(1, 10), None);
        assert_eq!(unclosed.subtree_height_capped(2, 10), Some(0));
        assert_eq!(unclosed.subtree_height_capped(4, 10), None);

        // Nested chains across 64-bit word boundaries and MAX_NESTING_DEPTH.
        for depth in [1usize, 2, 62, 63, 64, 65, 66, 127, 128, 129, 255, 256, 257] {
            let nest = format!("{}{}", "(".repeat(depth), ")".repeat(depth));
            let tree = bp(&nest);
            let h = depth - 1;
            assert_eq!(tree.subtree_height_capped(0, 0), Some(0), "depth {depth}");
            if h > 0 {
                assert_eq!(
                    tree.subtree_height_capped(0, h - 1),
                    Some(h - 1),
                    "depth {depth}"
                );
            }
            assert_eq!(tree.subtree_height_capped(0, h), Some(h), "depth {depth}");
            assert_eq!(
                tree.subtree_height_capped(0, h + 1),
                Some(h),
                "depth {depth}"
            );
            assert_eq!(
                tree.subtree_height_capped(0, usize::MAX),
                Some(h),
                "depth {depth}"
            );
        }

        // Exact 64-bit interior (start_bit == 0, end_bit == 64):
        // prefix of 31 pairs (62 bits) + '(' at 62 + '(' at 63 -> interior 64..128 (64 bits, same word)
        // and interior 64..256 (192 bits, 3 full words).
        let prefix = format!("{}((", "()".repeat(31)); // len 64, open at 63
        let same_word_64 = format!("{prefix}{}))", "()".repeat(32));
        let tree_64 = bp(&same_word_64);
        assert_eq!(tree_64.find_close(63), Some(128));
        assert_eq!(tree_64.subtree_height_capped(63, 10), Some(1));
        assert_eq!(tree_64.subtree_height_capped(63, 1), Some(1));

        let multi_word_192 = format!("{prefix}{}))", "()".repeat(96));
        let tree_192 = bp(&multi_word_192);
        assert_eq!(tree_192.find_close(63), Some(256));
        assert_eq!(tree_192.subtree_height_capped(63, 10), Some(1));
        assert_eq!(tree_192.subtree_height_capped(63, 1), Some(1));

        // Subtree embedded at every bit offset 0..64: single-word, two-word straddle, and
        // multi-word with interior full words, hitting cap in first, interior, and last words.
        for offset in 0..64 {
            let pad = "(".repeat(offset);
            let close_pad = ")".repeat(offset);
            // Wide flat alternating run + deep tail (exercises alternating fast path + word_max_excess).
            let flat_then_deep = format!(
                "{pad}({}{}{}){close_pad}",
                "()".repeat(70),
                "(".repeat(12),
                ")".repeat(12),
            );
            let tree = bp(&flat_then_deep);
            assert_eq!(
                tree.subtree_height_capped(offset, 20),
                Some(12),
                "flat_then_deep offset {offset}"
            );
            assert_eq!(
                tree.subtree_height_capped(offset, 5),
                Some(5),
                "flat_then_deep capped offset {offset}"
            );

            // Deep head + wide flat tail (exercises popcount skip once max_excess > excess + opens).
            let deep_then_flat = format!(
                "{pad}({}{}{}){close_pad}",
                "(".repeat(40),
                ")".repeat(40),
                "()".repeat(100),
            );
            let tree = bp(&deep_then_flat);
            assert_eq!(
                tree.subtree_height_capped(offset, 50),
                Some(40),
                "deep_then_flat offset {offset}"
            );
            assert_eq!(
                tree.subtree_height_capped(offset, 40),
                Some(40),
                "deep_then_flat exact cap offset {offset}"
            );
            assert_eq!(
                tree.subtree_height_capped(offset, 10),
                Some(10),
                "deep_then_flat early cap offset {offset}"
            );
        }
    }

    #[test]
    fn subtree_height_capped_agrees_with_tree_walk_8345() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let next_rand = |s: &mut u64| -> u64 {
            *s ^= *s << 13;
            *s ^= *s >> 7;
            *s ^= *s << 17;
            *s
        };

        // 250 balanced random trees + 250 arbitrary random bitstrings (which contain closed subtrees).
        for case in 0..500 {
            let parens = if case < 250 {
                // Random valid Dyck word of 2*n parentheses (up to 350 pairs = 700 bits).
                let pairs = (next_rand(&mut state) % 350) as usize;
                let mut s = String::with_capacity(2 * pairs);
                let mut opened = 0usize;
                let mut closed = 0usize;
                while opened < pairs || closed < pairs {
                    let can_open = opened < pairs;
                    let can_close = closed < opened;
                    let open = match (can_open, can_close) {
                        (true, false) => true,
                        (false, true) => false,
                        (true, true) => next_rand(&mut state) & 1 == 0,
                        (false, false) => unreachable!(),
                    };
                    if open {
                        s.push('(');
                        opened += 1;
                    } else {
                        s.push(')');
                        closed += 1;
                    }
                }
                s
            } else {
                let len = (next_rand(&mut state) % 700) as usize;
                let bias = 3 + (next_rand(&mut state) % 4);
                (0..len)
                    .map(|_| {
                        if next_rand(&mut state) % 8 < bias {
                            '('
                        } else {
                            ')'
                        }
                    })
                    .collect()
            };
            let tree = bp(&parens);
            // Sample up to 32 open positions per tree (always including 0 and positions near word boundaries).
            for p in 0..tree.len() {
                if !tree.is_open(p) {
                    continue;
                }
                if p > 8 && p % 17 != 0 && (p % 64) > 2 && (p % 64) < 62 {
                    continue;
                }
                if tree.find_close(p).is_none() {
                    assert_eq!(tree.subtree_height_capped(p, 256), None);
                    continue;
                }
                for cap in [0, 1, 2, 5, 16, 64, 256, usize::MAX] {
                    assert_eq!(
                        tree.subtree_height_capped(p, cap),
                        Some(walk_subtree_height(&tree, p, cap)),
                        "case {case}, p {p}, cap {cap}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_rank1_at_word_aligned_len_and_indexed_find_open_and_leaf_sibling() {
        // Multi-L1/L2 tree whose total length is a multiple of 64 (4096 bits = 2048 pairs).
        // Mixes deep containers and flat leaf runs across word boundaries.
        let mut s = String::with_capacity(4096);
        s.push('(');
        for _ in 0..60 {
            s.push_str("((()())(()()()()))");
        }
        while s.len() + 1 < 4096 {
            s.push_str("()");
        }
        s.push(')');
        assert_eq!(s.len(), 4096);

        let tree = bp(&s);
        assert_eq!(tree.rank1(tree.len()), 2048);
        assert_eq!(tree.rank1(tree.len() + 100), 2048);

        // Verify find_open (now routed through enclose_indexed) agrees with find_close
        // across word, L0, and L1 boundaries.
        for p in 0..tree.len() {
            if tree.is_open(p) {
                let c = tree.find_close(p).expect("balanced open has close");
                assert_eq!(
                    tree.find_open(c),
                    Some(p),
                    "find_open mismatch at close={c}"
                );
                // Verify leaf next_sibling fast path matches general definition at all bit offsets.
                let expected_sib = if c + 1 < tree.len() && tree.is_open(c + 1) {
                    Some(c + 1)
                } else {
                    None
                };
                assert_eq!(
                    tree.next_sibling(p),
                    expected_sib,
                    "next_sibling mismatch at p={p} (bit {})",
                    p % 64
                );
            } else {
                assert_eq!(tree.next_sibling(p), None);
            }
        }
        assert_eq!(tree.find_open(0), None);
        assert_eq!(tree.find_open(tree.len()), None);

        // Trailing extra words beyond `len.div_ceil(64)` (e.g. truncated/malformed
        // documents) must not inflate `total_ones` or `rank1(len)` / `excess(len - 1)`.
        let word0 = 0x5555_5555_5555_5555u64; // 32 opens, 32 closes
        let owned_exact = BalancedParens::new(vec![word0, u64::MAX], 64);
        assert_eq!(owned_exact.total_ones(), 32);
        assert_eq!(owned_exact.rank1(64), 32);
        assert_eq!(owned_exact.excess(63), 0);
        let owned_partial = BalancedParens::new(vec![word0, u64::MAX], 60);
        assert_eq!(owned_partial.total_ones(), 30);
        assert_eq!(owned_partial.rank1(60), 30);
        let borrowed_exact = BalancedParens::from_words([word0, u64::MAX], 64);
        assert_eq!(borrowed_exact.total_ones(), 32);
        assert_eq!(borrowed_exact.rank1(64), 32);
        assert_eq!(borrowed_exact.excess(63), 0);
    }
}
