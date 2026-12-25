//! Elias-Fano encoding for monotone integer sequences with cursor-based access.
//!
//! This module provides space-efficient storage for monotonically increasing
//! sequences of integers (like `bp_to_text` positions) with O(1) amortized
//! forward iteration via a cursor.
//!
//! # Structure
//!
//! Each integer is split into high and low bits:
//! - **Low bits**: Stored densely in a packed array
//! - **High bits**: Unary encoded in a bitvector (one 1-bit per element)
//!
//! # Performance
//!
//! | Operation | Complexity | Notes |
//! |-----------|------------|-------|
//! | `get(i)` | O(1) | Uses select samples |
//! | `predecessor(v)` | O(log n) | Binary search over `get`; no sequential fast path |
//! | `advance_one()` | O(1) amortized | Scans for next 1-bit |
//! | `advance_by(k)` | O(k/64) | Word-by-word scanning |
//! | `seek(i)` | O(1) | Uses select samples |
//!
//! # Example
//!
//! ```
//! use succinctly::bits::EliasFano;
//!
//! let positions = vec![0, 15, 23, 45, 52, 78, 120, 256];
//! let ef = EliasFano::build(&positions);
//!
//! // Random access
//! assert_eq!(ef.get(0), Some(0));
//! assert_eq!(ef.get(3), Some(45));
//!
//! // Cursor-based iteration
//! let mut cursor = ef.cursor();
//! assert_eq!(cursor.current(), Some(0));
//! assert_eq!(cursor.advance_one(), Some(15));
//! assert_eq!(cursor.advance_by(2), Some(45));
//! ```

#[cfg(not(test))]
use alloc::vec;
#[cfg(not(test))]
use alloc::vec::Vec;

use crate::bits::scan::scan_select;
use crate::util::broadword::select_in_word;

/// Select sample rate - one sample per this many elements.
/// Trade-off: lower = faster seek, more memory.
const SELECT_SAMPLE_RATE: usize = 256;

/// Elias-Fano encoded monotone integer sequence.
///
/// Provides O(1) random access and O(1) amortized forward iteration
/// with ~2-4x compression compared to `Vec<u32>`.
#[derive(Clone, Debug)]
pub struct EliasFano {
    /// Dense array of low bits, packed into 64-bit words.
    low_bits: Vec<u64>,
    /// Number of bits per low value.
    low_width: usize,
    /// High bits bitvector (unary encoded).
    /// Contains `len` 1-bits marking element positions.
    high_bits: Vec<u64>,
    /// Number of elements in the sequence.
    len: usize,
    /// Universe size (max value + 1).
    universe: u64,
    /// Sampled select index: entry i = position of (i * SAMPLE_RATE)-th 1-bit.
    select_samples: Vec<u32>,
}

/// Cursor for efficient forward iteration through Elias-Fano encoded data.
///
/// Maintains position state to enable O(1) amortized `advance_one()`.
#[derive(Clone, Debug)]
pub struct EliasFanoCursor<'a> {
    ef: &'a EliasFano,
    /// Current element index (0-based).
    idx: usize,
    /// Position of current element's 1-bit in high_bits bitvector.
    high_pos: usize,
    /// Index of current word in high_bits array.
    word_idx: usize,
    /// Bits remaining in current word after current position (masked).
    /// The lowest set bit corresponds to the current element.
    remaining_bits: u64,
}

impl EliasFano {
    /// Build Elias-Fano encoding from a slice of monotonically increasing values.
    ///
    /// # Panics
    ///
    /// Panics if the input is not monotonically increasing.
    pub fn build(values: &[u32]) -> Self {
        if values.is_empty() {
            return Self {
                low_bits: Vec::new(),
                low_width: 0,
                high_bits: Vec::new(),
                len: 0,
                universe: 0,
                select_samples: Vec::new(),
            };
        }

        // Verify monotonicity in debug builds
        debug_assert!(
            values.windows(2).all(|w| w[0] <= w[1]),
            "EliasFano::build requires monotonically increasing values"
        );

        let n = values.len();
        let max_value = *values.last().unwrap() as u64;
        let universe = max_value + 1;

        // Calculate bit widths
        // low_width = floor(log2(universe / n)), minimum 0
        let low_width = if n == 0 || universe <= n as u64 {
            0
        } else {
            (64 - (universe / n as u64).leading_zeros() as usize).saturating_sub(1)
        };

        let low_mask = if low_width == 0 {
            0
        } else {
            (1u64 << low_width) - 1
        };

        // Allocate low bits array
        let low_bits_total = n * low_width;
        let low_words = low_bits_total.div_ceil(64);
        let mut low_bits = vec![0u64; low_words];

        // Allocate high bits array
        // High bits bitvector has n 1-bits and approximately (max_value >> low_width) 0-bits
        let high_bits_len = n + (max_value >> low_width) as usize + 1;
        let high_words = high_bits_len.div_ceil(64);
        let mut high_bits = vec![0u64; high_words];

        // Encode each value
        for (i, &value) in values.iter().enumerate() {
            let v = value as u64;

            // Extract and store low bits
            if low_width > 0 {
                let low_value = v & low_mask;
                let bit_pos = i * low_width;
                let word_idx = bit_pos / 64;
                let bit_offset = bit_pos % 64;

                low_bits[word_idx] |= low_value << bit_offset;

                // Handle overflow into next word
                if bit_offset + low_width > 64 && word_idx + 1 < low_bits.len() {
                    low_bits[word_idx + 1] |= low_value >> (64 - bit_offset);
                }
            }

            // Set high bit
            // Position in high_bits = high_value + i = (v >> low_width) + i
            let high_value = v >> low_width;
            let high_pos = high_value as usize + i;
            let word_idx = high_pos / 64;
            let bit_offset = high_pos % 64;
            high_bits[word_idx] |= 1u64 << bit_offset;
        }

        // Build select samples
        let num_samples = n.div_ceil(SELECT_SAMPLE_RATE);
        let mut select_samples = Vec::with_capacity(num_samples);

        let mut ones_seen = 0usize;
        let mut sample_target = 0usize;

        'outer: for (word_idx, &word) in high_bits.iter().enumerate() {
            if word == 0 {
                continue;
            }

            let word_ones = word.count_ones() as usize;

            while sample_target < ones_seen + word_ones {
                // The sample_target-th 1-bit is in this word
                let local_rank = sample_target - ones_seen;
                let bit_pos = select_in_word(word, local_rank as u32) as usize;
                let global_pos = word_idx * 64 + bit_pos;
                select_samples.push(global_pos as u32);

                sample_target += SELECT_SAMPLE_RATE;
                if select_samples.len() >= num_samples {
                    break 'outer;
                }
            }

            ones_seen += word_ones;
        }

        Self {
            low_bits,
            low_width,
            high_bits,
            len: n,
            universe,
            select_samples,
        }
    }

    /// Returns the number of elements in the sequence.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns true if the sequence is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the universe size (maximum value + 1).
    #[inline]
    pub fn universe(&self) -> u64 {
        self.universe
    }

    /// Random access to the i-th element.
    ///
    /// Returns `None` if `i >= len()`.
    #[inline]
    pub fn get(&self, i: usize) -> Option<u32> {
        if i >= self.len {
            return None;
        }

        // Find position of i-th 1-bit in high_bits using select
        let high_pos = self.select1(i);
        let high_value = high_pos - i;

        // Read low bits
        let low_value = self.read_low_bits(i);

        let value = ((high_value as u64) << self.low_width) | low_value;
        Some(value as u32)
    }

    /// Find the largest element `<= value`, returning its index and value.
    ///
    /// Returns `None` if the sequence is empty or every element exceeds `value`.
    /// When the sequence contains duplicates of the answer, the **last** such
    /// index is returned.
    ///
    /// # Performance
    ///
    /// O(log n) binary search over [`get`](Self::get), so O(log n) sampled
    /// selects, with no reuse between calls. A monotone sequence of queries —
    /// which is what walking a document's nodes produces — pays the full
    /// search every time; use [`EliasFanoCursor`] for sequential access, or
    /// cache the last answer at the call site.
    ///
    /// # Example
    ///
    /// ```
    /// use succinctly::bits::EliasFano;
    ///
    /// let ef = EliasFano::build(&[0, 15, 23, 45]);
    /// assert_eq!(ef.predecessor(23), Some((2, 23))); // exact hit
    /// assert_eq!(ef.predecessor(30), Some((2, 23))); // largest <= 30
    /// assert_eq!(ef.predecessor(99), Some((3, 45))); // past the end
    /// ```
    pub fn predecessor(&self, value: u32) -> Option<(usize, u32)> {
        let mut lo = 0usize;
        let mut hi = self.len;
        let mut best = None;

        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let v = self.get(mid).expect("mid < len");
            if v <= value {
                best = Some((mid, v));
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }

        best
    }

    /// Create a cursor starting at element 0.
    #[inline]
    pub fn cursor(&self) -> EliasFanoCursor<'_> {
        if self.is_empty() {
            return EliasFanoCursor {
                ef: self,
                idx: 0,
                high_pos: 0,
                word_idx: 0,
                remaining_bits: 0,
            };
        }

        // Find first 1-bit
        let mut word_idx = 0;
        while word_idx < self.high_bits.len() && self.high_bits[word_idx] == 0 {
            word_idx += 1;
        }

        let word = if word_idx < self.high_bits.len() {
            self.high_bits[word_idx]
        } else {
            0
        };

        let bit_pos = word.trailing_zeros() as usize;
        let high_pos = word_idx * 64 + bit_pos;

        EliasFanoCursor {
            ef: self,
            idx: 0,
            high_pos,
            word_idx,
            remaining_bits: word,
        }
    }

    /// Create a cursor starting at element `idx`.
    ///
    /// Returns a cursor positioned at the end if `idx >= len()`.
    #[inline]
    pub fn cursor_from(&self, idx: usize) -> EliasFanoCursor<'_> {
        if idx >= self.len {
            return EliasFanoCursor {
                ef: self,
                idx: self.len,
                high_pos: 0,
                word_idx: 0,
                remaining_bits: 0,
            };
        }

        if idx == 0 {
            return self.cursor();
        }

        // Use select samples to find starting position
        let high_pos = self.select1(idx);
        let word_idx = high_pos / 64;
        let bit_offset = high_pos % 64;

        // Mask to get bits at and after current position
        let word = self.high_bits[word_idx];
        let remaining_bits = word & !((1u64 << bit_offset) - 1);

        EliasFanoCursor {
            ef: self,
            idx,
            high_pos,
            word_idx,
            remaining_bits,
        }
    }

    /// Select1: find position of the k-th 1-bit (0-indexed).
    ///
    /// Uses sampled select index for O(1) average case.
    fn select1(&self, k: usize) -> usize {
        debug_assert!(k < self.len, "select1 out of bounds");

        // Use sample to find starting position
        let sample_idx = k / SELECT_SAMPLE_RATE;
        let (start_word, mut remaining) = if sample_idx < self.select_samples.len() {
            let sample_pos = self.select_samples[sample_idx] as usize;
            let skip_ones = sample_idx * SELECT_SAMPLE_RATE;
            (sample_pos / 64, k - skip_ones)
        } else {
            (0, k)
        };

        // The sampled start word must have the bits *before* the sample point
        // masked off, so it cannot be handed to the shared scan (which reads
        // whole words). Handle it separately, then scan the rest unmasked.
        if sample_idx < self.select_samples.len() {
            let sample_pos = self.select_samples[sample_idx] as usize;
            let bit_offset = sample_pos % 64;
            let masked = self.high_bits[start_word] & !((1u64 << bit_offset) - 1);

            let ones = masked.count_ones() as usize;
            if ones > remaining {
                // #40: a single-word scan.
                #[cfg(feature = "select-stats")]
                crate::util::select_stats::record(crate::util::select_stats::Site::EliasFano, 1);

                return start_word * 64 + select_in_word(masked, remaining as u32) as usize;
            }
            remaining -= ones;

            let (word_idx, rem) = scan_select(&self.high_bits, start_word + 1, remaining)
                .expect("select1: not enough 1-bits");

            // #40: words popcounted, counting the masked start word.
            #[cfg(feature = "select-stats")]
            crate::util::select_stats::record(
                crate::util::select_stats::Site::EliasFano,
                word_idx - start_word + 1,
            );

            let bit_pos = select_in_word(self.high_bits[word_idx], rem as u32) as usize;
            return word_idx * 64 + bit_pos;
        }

        // No usable sample: scan from the beginning, nothing to mask.
        let (word_idx, rem) = scan_select(&self.high_bits, start_word, remaining)
            .expect("select1: not enough 1-bits");

        // #40: words popcounted by this scan, including the crossing word.
        #[cfg(feature = "select-stats")]
        crate::util::select_stats::record(
            crate::util::select_stats::Site::EliasFano,
            word_idx - start_word + 1,
        );

        word_idx * 64 + select_in_word(self.high_bits[word_idx], rem as u32) as usize
    }

    /// Read low bits for element i.
    #[inline]
    fn read_low_bits(&self, i: usize) -> u64 {
        if self.low_width == 0 {
            return 0;
        }

        let bit_pos = i * self.low_width;
        let word_idx = bit_pos / 64;
        let bit_offset = bit_pos % 64;

        let low_mask = (1u64 << self.low_width) - 1;

        let mut value = (self.low_bits[word_idx] >> bit_offset) & low_mask;

        // Handle spanning two words
        if bit_offset + self.low_width > 64 && word_idx + 1 < self.low_bits.len() {
            let overflow_bits = bit_offset + self.low_width - 64;
            let overflow_mask = (1u64 << overflow_bits) - 1;
            value |=
                (self.low_bits[word_idx + 1] & overflow_mask) << (self.low_width - overflow_bits);
        }

        value
    }

    /// Returns the heap memory usage in bytes.
    pub fn heap_size(&self) -> usize {
        self.low_bits.len() * 8 + self.high_bits.len() * 8 + self.select_samples.len() * 4
    }
}

impl EliasFanoCursor<'_> {
    /// Returns the current element value, or `None` if exhausted.
    #[inline]
    pub fn current(&self) -> Option<u32> {
        if self.idx >= self.ef.len {
            return None;
        }

        let high_value = self.high_pos - self.idx;
        let low_value = self.ef.read_low_bits(self.idx);
        let value = ((high_value as u64) << self.ef.low_width) | low_value;
        Some(value as u32)
    }

    /// Returns the current element index.
    #[inline]
    pub fn index(&self) -> usize {
        self.idx
    }

    /// Returns true if the cursor has been exhausted.
    #[inline]
    pub fn is_exhausted(&self) -> bool {
        self.idx >= self.ef.len
    }

    /// Advance to the next element.
    ///
    /// Returns the new current value, or `None` if exhausted.
    #[inline]
    pub fn advance_one(&mut self) -> Option<u32> {
        if self.idx + 1 >= self.ef.len {
            self.idx = self.ef.len;
            return None;
        }

        // Clear the current bit (lowest set bit in remaining_bits)
        self.remaining_bits &= self.remaining_bits.wrapping_sub(1);

        if self.remaining_bits != 0 {
            // Next 1-bit is in the same word
            let bit_pos = self.remaining_bits.trailing_zeros() as usize;
            self.high_pos = self.word_idx * 64 + bit_pos;
        } else {
            // Scan to next word with 1-bits
            self.word_idx += 1;
            while self.word_idx < self.ef.high_bits.len() && self.ef.high_bits[self.word_idx] == 0 {
                self.word_idx += 1;
            }

            if self.word_idx >= self.ef.high_bits.len() {
                self.idx = self.ef.len;
                return None;
            }

            self.remaining_bits = self.ef.high_bits[self.word_idx];
            let bit_pos = self.remaining_bits.trailing_zeros() as usize;
            self.high_pos = self.word_idx * 64 + bit_pos;
        }

        self.idx += 1;
        self.current()
    }

    /// Advance by `k` elements.
    ///
    /// Returns the new current value, or `None` if exhausted.
    #[inline]
    pub fn advance_by(&mut self, k: usize) -> Option<u32> {
        if k == 0 {
            return self.current();
        }
        if k == 1 {
            return self.advance_one();
        }

        let target_idx = self.idx + k;
        if target_idx >= self.ef.len {
            self.idx = self.ef.len;
            return None;
        }

        // For large skips, use seek
        if k > 64 {
            return self.seek(target_idx);
        }

        // For small skips, scan forward counting 1-bits
        let mut remaining = k;

        // Count 1-bits remaining in current word (excluding current position)
        // Clear current bit first
        let word_after_current = self.remaining_bits & self.remaining_bits.wrapping_sub(1);
        let ones_in_current = word_after_current.count_ones() as usize;

        if ones_in_current >= remaining {
            // Target is in current word
            self.remaining_bits = word_after_current;
            for _ in 0..remaining - 1 {
                self.remaining_bits &= self.remaining_bits.wrapping_sub(1);
            }
            let bit_pos = self.remaining_bits.trailing_zeros() as usize;
            self.high_pos = self.word_idx * 64 + bit_pos;
            self.idx = target_idx;
            return self.current();
        }

        remaining -= ones_in_current;
        self.word_idx += 1;

        // Scan through subsequent words
        while self.word_idx < self.ef.high_bits.len() {
            let word = self.ef.high_bits[self.word_idx];
            let ones = word.count_ones() as usize;

            if ones >= remaining {
                // Target is in this word
                self.remaining_bits = word;
                for _ in 0..remaining - 1 {
                    self.remaining_bits &= self.remaining_bits.wrapping_sub(1);
                }
                let bit_pos = self.remaining_bits.trailing_zeros() as usize;
                self.high_pos = self.word_idx * 64 + bit_pos;
                self.idx = target_idx;
                return self.current();
            }

            remaining -= ones;
            self.word_idx += 1;
        }

        self.idx = self.ef.len;
        None
    }

    /// Seek to absolute element index.
    ///
    /// Returns the value at that index, or `None` if out of bounds.
    #[inline]
    pub fn seek(&mut self, idx: usize) -> Option<u32> {
        if idx >= self.ef.len {
            self.idx = self.ef.len;
            return None;
        }

        // Use select to find position
        let high_pos = self.ef.select1(idx);
        let word_idx = high_pos / 64;
        let bit_offset = high_pos % 64;

        self.idx = idx;
        self.high_pos = high_pos;
        self.word_idx = word_idx;
        self.remaining_bits = self.ef.high_bits[word_idx] & !((1u64 << bit_offset) - 1);

        self.current()
    }
}

/// Iterator adapter for EliasFano.
impl<'a> IntoIterator for &'a EliasFano {
    type Item = u32;
    type IntoIter = EliasFanoIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        EliasFanoIter {
            cursor: self.cursor(),
            started: false,
        }
    }
}

/// Iterator over EliasFano elements.
pub struct EliasFanoIter<'a> {
    cursor: EliasFanoCursor<'a>,
    started: bool,
}

impl Iterator for EliasFanoIter<'_> {
    type Item = u32;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if !self.started {
            self.started = true;
            self.cursor.current()
        } else {
            self.cursor.advance_one()
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.cursor.ef.len - self.cursor.idx;
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for EliasFanoIter<'_> {}

#[cfg(test)]
mod tests;
