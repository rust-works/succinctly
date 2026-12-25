#![allow(unsafe_code)] // unchecked bit access + aligned allocation on hot rank/select paths
//! Bitvector with rank/select support.
//!
//! This module provides `BitVec`, the main data structure for storing bits
//! with efficient rank and select operations.

#[cfg(not(test))]
use alloc::vec::Vec;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::bits::popcount::{popcount_word, popcount_words};
use crate::bits::rank::RankDirectory;
use crate::bits::scan::scan_select;
use crate::bits::select::SelectIndex;
use crate::util::broadword::select_in_word;
use crate::{Config, RankSelect};

/// A bitvector with rank/select support.
///
/// The bitvector stores bits in 64-bit words and maintains auxiliary data
/// structures for O(1) rank queries and O(log n) select queries.
///
/// # Memory Layout
///
/// - **words**: Raw bit storage as `Vec<u64>`
/// - **rank_dir**: Poppy-style 3-level rank directory (~25% overhead, cache-aligned)
/// - **select_idx**: Sampled select index (~1-3% overhead depending on sample rate)
///
/// # Example
///
/// ```
/// use succinctly::{BitVec, RankSelect};
///
/// let words = vec![0b1010_1010u64; 8];
/// let bv = BitVec::from_words(words, 512);
///
/// assert_eq!(bv.rank1(8), 4);
/// assert_eq!(bv.select1(0), Some(1));
/// ```
#[derive(Clone, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct BitVec {
    /// Raw bit storage
    words: Vec<u64>,
    /// Number of valid bits
    len: usize,
    /// Total number of 1-bits (cached)
    ones_count: usize,
    /// Rank directory for O(1) rank queries
    rank_dir: RankDirectory,
    /// Select index for faster select queries
    select_idx: SelectIndex,
}

impl BitVec {
    /// Create a bitvector from raw u64 words.
    ///
    /// # Arguments
    ///
    /// * `words` - The raw bit data as 64-bit words (little-endian bit order)
    /// * `len` - The number of valid bits (may be less than `words.len() * 64`)
    ///
    /// # Panics
    ///
    /// Panics if `len > words.len() * 64`.
    pub fn from_words(words: Vec<u64>, len: usize) -> Self {
        Self::with_config(words, len, Config::default())
    }

    /// Create a bitvector with custom configuration.
    pub fn with_config(mut words: Vec<u64>, len: usize, config: Config) -> Self {
        assert!(
            len <= words.len().saturating_mul(64),
            "len {} exceeds capacity {}",
            len,
            words.len().saturating_mul(64)
        );

        // Mask out every bit at or past `len`: the tail of the word holding bit
        // `len - 1`, plus any whole word after it. Masking `words.len() - 1`
        // instead targeted the wrong word whenever `words` was longer than `len`
        // needed, so surplus 1-bits stayed in `ones_count` -- inflating
        // `count_ones()`/`rank1`, and underflowing `count_zeros()`.
        let used_words = len.div_ceil(64);
        let tail_bits = len % 64;
        if tail_bits > 0 {
            words[used_words - 1] &= (1u64 << tail_bits) - 1;
        }
        for word in &mut words[used_words..] {
            *word = 0;
        }

        // Count total ones using the selected popcount implementation
        let ones_count: usize = popcount_words(&words);

        // Build rank directory
        let rank_dir = RankDirectory::build(&words);

        // Build select index
        let select_idx = SelectIndex::build(&words, ones_count, config.select_sample_rate);

        Self {
            words,
            len,
            ones_count,
            rank_dir,
            select_idx,
        }
    }

    /// Create an empty bitvector.
    pub fn new() -> Self {
        Self {
            words: Vec::new(),
            len: 0,
            ones_count: 0,
            rank_dir: RankDirectory::empty(),
            select_idx: SelectIndex::empty(),
        }
    }

    /// Number of bits in the bitvector.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns true if the bitvector is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Total number of 1-bits in the bitvector.
    #[inline]
    pub fn count_ones(&self) -> usize {
        self.ones_count
    }

    /// Total number of 0-bits in the bitvector.
    #[inline]
    pub fn count_zeros(&self) -> usize {
        self.len - self.ones_count
    }

    /// Find position of the k-th 0-bit (0-indexed).
    ///
    /// Returns `None` if fewer than `k+1` zeros exist.
    ///
    /// O(log n) binary search over `rank0`, which is already O(1) — unlike
    /// `select1` there is no dedicated zero-sample index (issue #602: no
    /// known consumer justifies building one yet).
    pub fn select0(&self, k: usize) -> Option<usize> {
        if k >= self.count_zeros() {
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

    /// Access the bit at position `i`.
    ///
    /// # Panics
    ///
    /// Panics if `i >= len`.
    #[inline]
    pub fn get(&self, i: usize) -> bool {
        assert!(i < self.len, "index {} out of bounds (len={})", i, self.len);
        let word_idx = i / 64;
        let bit_idx = i % 64;
        (self.words[word_idx] >> bit_idx) & 1 == 1
    }

    /// Access the bit at position `i` without bounds checking.
    ///
    /// # Safety
    ///
    /// Caller must ensure `i < len`.
    #[inline]
    pub unsafe fn get_unchecked(&self, i: usize) -> bool {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        // SAFETY: Caller guarantees i is within bounds, so word_idx is valid
        unsafe { (*self.words.get_unchecked(word_idx) >> bit_idx) & 1 == 1 }
    }

    /// Get the raw word at the given index.
    #[inline]
    pub fn word(&self, idx: usize) -> u64 {
        self.words[idx]
    }

    /// Number of 64-bit words in the bitvector.
    #[inline]
    pub fn word_count(&self) -> usize {
        self.words.len()
    }

    /// Get a slice of all words.
    #[inline]
    pub fn words(&self) -> &[u64] {
        &self.words
    }

    /// Returns the heap memory usage in bytes: raw words plus both indices.
    ///
    /// The indices are not free — the rank directory costs ~25% of the raw
    /// words and the select index one 16-byte sample per
    /// [`Config::select_sample_rate`](crate::Config) set bits. See
    /// `docs/benchmarks/rust-succinct-libs.md` for measured totals.
    pub fn heap_size(&self) -> usize {
        self.words.len() * core::mem::size_of::<u64>()
            + self.rank_dir.heap_size()
            + self.select_idx.heap_size()
    }
}

impl Default for BitVec {
    fn default() -> Self {
        Self::new()
    }
}

impl RankSelect for BitVec {
    /// Count 1-bits in positions `[0, i)`.
    ///
    /// Returns 0 if `i == 0`, and `count_ones()` if `i >= len`.
    #[inline]
    fn rank1(&self, i: usize) -> usize {
        if i == 0 {
            return 0;
        }
        if i >= self.len {
            return self.ones_count;
        }

        let word_idx = i / 64;
        let bit_idx = i % 64;

        // Get cumulative rank from directory
        let dir_rank = self.rank_dir.rank_at_word(word_idx);

        // Add partial word count using the selected popcount implementation
        let word = self.words[word_idx];
        let mask = (1u64 << bit_idx) - 1;
        let partial = popcount_word(word & mask) as usize;

        dir_rank + partial
    }

    /// Count 0-bits in positions `[0, i)`.
    ///
    /// Returns 0 if `i == 0`, and `len() - count_ones()` if `i >= len`,
    /// consistent with `rank1`'s clamping.
    #[inline]
    fn rank0(&self, i: usize) -> usize {
        i.min(self.len) - self.rank1(i)
    }

    /// Find position of the k-th 1-bit (0-indexed).
    ///
    /// Returns `None` if there are fewer than `k+1` ones.
    fn select1(&self, k: usize) -> Option<usize> {
        if k >= self.ones_count {
            return None;
        }

        // Use select index to jump to approximate position
        let (start_word, remaining) = self.select_idx.jump_to(k);

        // Scan forward for the word holding the target bit. Defensive: `k <
        // ones_count` guarantees the scan finds it, so this `?` is unreachable.
        let (word_idx, rem) = scan_select(&self.words, start_word, remaining)?;

        // #40: words popcounted by this scan, including the crossing word.
        #[cfg(feature = "select-stats")]
        crate::util::select_stats::record(
            crate::util::select_stats::Site::BitVec,
            word_idx - start_word + 1,
        );

        let bit_pos = select_in_word(self.words[word_idx], rem as u32) as usize;
        let result = word_idx * 64 + bit_pos;
        // Defensive: `with_config` clears every bit at or past `len`, so a set
        // bit cannot lie outside the vector and this cannot return None. Kept
        // as a guard, hence unreachable in coverage reports.
        if result < self.len {
            Some(result)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;
