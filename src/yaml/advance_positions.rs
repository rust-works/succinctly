//! Advance Index for memory-efficient open-to-text position mapping.
//!
//! This module provides `OpenPositions`, a space-efficient alternative to `Vec<u32>`
//! for storing BP open index to text position mappings in YAML. Unlike JSON, YAML containers share
//! text positions with their first child, creating duplicate entries.
//!
//! # Structure
//!
//! For monotonically non-decreasing positions, uses two bitmaps (Advance Index):
//!
//! - **IB (Interest Bits)**: One bit per text byte, set at each unique node start position
//! - **Advance bitmap**: One bit per BP open, set if this BP advances to a new text position
//!
//! For non-monotonic positions (e.g., explicit keys with `?`), falls back to `Vec<u32>`.
//!
//! # Example
//!
//! ```text
//! Text positions:  0  0  9  9  9  9
//! Advance bits:    1  0  1  0  0  0
//! IB bits set at:  positions 0 and 9 in text
//! ```
//!
//! # Memory
//!
//! With typical YAML density (N opens, L text bytes, N ≈ L/7.5):
//! - Dense `Vec<u32>`: 4N bytes
//! - Advance Index: L/8 + N/8 ≈ 1.1N bytes
//! - **~3.5× smaller** (when monotonic)
//!
//! # Performance
//!
//! - Random access: O(1) using select samples
//! - Sequential iteration: O(1) amortized, with O(1) fast path for duplicates

#[cfg(not(test))]
use alloc::vec;
#[cfg(not(test))]
use alloc::vec::Vec;

use core::cell::Cell;

use crate::bits::scan_select;
use crate::util::broadword::select_in_word;

/// Select sample rate - one sample per this many 1-bits.
/// Trade-off: lower = faster random access, more memory.
pub(super) const SELECT_SAMPLE_RATE: usize = 256;

/// A forward IB select argument more than this many ones past the cursor is answered by the
/// sampled select instead of the word scan from the cursor (#4871): the scan costs a word per
/// 64 bits it crosses, the sampled select at most a sample's worth. Short hops, which dominate
/// ordinary streaming, keep the scan.
pub(super) const FAR_SELECT_ONES: usize = 4 * SELECT_SAMPLE_RATE;

/// Open position storage with automatic optimization.
///
/// Uses memory-efficient Advance Index encoding when positions are monotonically
/// non-decreasing, otherwise falls back to dense `Vec<u32>` storage.
///
/// This handles YAML edge cases like explicit keys (`?`) where the parser
/// may emit positions out of text order.
#[derive(Clone, Debug)]
pub enum OpenPositions {
    /// Memory-efficient encoding for monotonic positions (~3.5× compression).
    Compact(AdvancePositions),
    /// Fallback for non-monotonic positions (explicit keys, etc.).
    Dense(Vec<u32>),
}

impl OpenPositions {
    /// Build from a slice of open positions.
    ///
    /// Automatically chooses compact or dense storage based on position monotonicity.
    pub fn build(positions: &[u32], text_len: usize) -> Self {
        // Check if positions are monotonically non-decreasing
        let is_monotonic = positions.windows(2).all(|w| w[0] <= w[1]);

        if is_monotonic {
            Self::Compact(AdvancePositions::build_unchecked(positions, text_len))
        } else {
            Self::Dense(positions.to_vec())
        }
    }

    /// Returns the number of BP opens.
    #[inline]
    pub fn len(&self) -> usize {
        match self {
            Self::Compact(ap) => ap.len(),
            Self::Dense(v) => v.len(),
        }
    }

    /// Returns true if there are no positions.
    #[inline]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Compact(ap) => ap.is_empty(),
            Self::Dense(v) => v.is_empty(),
        }
    }

    /// Get the text position for the `open_idx`-th BP open.
    #[inline]
    pub fn get(&self, open_idx: usize) -> Option<u32> {
        match self {
            Self::Compact(ap) => ap.get(open_idx),
            Self::Dense(v) => v.get(open_idx).copied(),
        }
    }

    /// Find the last (deepest) open index that starts at the given text position.
    ///
    /// Returns `None` if no node starts at this position.
    pub fn find_last_open_at_text_pos(&self, text_pos: usize) -> Option<usize> {
        match self {
            Self::Compact(ap) => ap.find_last_open_at_text_pos(text_pos),
            Self::Dense(v) => {
                // Binary search for non-compact storage
                let text_pos_u32 = text_pos as u32;
                let search_result = v.binary_search(&text_pos_u32);

                match search_result {
                    Ok(idx) => {
                        // Found a match, scan right to find the last one
                        let mut last = idx;
                        while last + 1 < v.len() && v[last + 1] == text_pos_u32 {
                            last += 1;
                        }
                        Some(last)
                    }
                    Err(_) => None,
                }
            }
        }
    }

    /// Returns the heap memory usage in bytes.
    pub fn heap_size(&self) -> usize {
        match self {
            Self::Compact(ap) => ap.heap_size(),
            Self::Dense(v) => v.len() * 4,
        }
    }

    /// Returns true if using compact (Advance Index) storage.
    #[inline]
    pub fn is_compact(&self) -> bool {
        matches!(self, Self::Compact(_))
    }
}

/// Cursor state for sequential access optimization in `AdvancePositions`.
///
/// Invariants (when `next_open_idx < usize::MAX`):
/// - `adv_cumulative` = number of 1-bits in `advance[0..next_open_idx)`
/// - `ib_ones_before` = number of 1-bits in `ib_words[0..ib_word_idx)`
#[derive(Clone, Copy, Debug)]
struct SequentialCursor {
    /// The next expected open_idx for sequential access.
    next_open_idx: usize,
    /// advance_rank1(next_open_idx): cumulative 1-bits in advance before this position.
    adv_cumulative: usize,
    /// Current word index in IB bitmap for forward scanning.
    ib_word_idx: usize,
    /// Number of 1-bits in ib_words[0..ib_word_idx).
    ib_ones_before: usize,
    /// Last argument to ib_select1 (for duplicate detection). usize::MAX = uninitialized.
    last_ib_arg: usize,
    /// Cached result from last ib_select1 call.
    last_ib_result: usize,
}

impl Default for SequentialCursor {
    fn default() -> Self {
        Self {
            next_open_idx: 0,
            adv_cumulative: 0,
            ib_word_idx: 0,
            ib_ones_before: 0,
            last_ib_arg: usize::MAX,
            last_ib_result: 0,
        }
    }
}

/// Advance Index for memory-efficient BP-to-text position mapping.
///
/// Stores positions using two bitmaps instead of a dense `Vec<u32>`,
/// achieving ~3.5× compression for typical YAML files.
#[derive(Clone, Debug)]
pub struct AdvancePositions {
    /// Interest bits - one bit per text byte, set at unique node positions.
    ib_words: Vec<u64>,
    /// Number of valid bits in IB (= text length).
    ib_len: usize,
    /// Cumulative popcount for IB. O(1) rank via single array lookup.
    ib_rank: Vec<u32>,
    /// Sampled select index for IB: entry i = position of (i * SAMPLE_RATE)-th 1-bit.
    ib_select_samples: Vec<u32>,
    /// Total number of unique positions (1-bits in IB).
    ib_ones: usize,

    /// Advance bitmap - one bit per BP open, set when position advances.
    advance_words: Vec<u64>,
    /// Number of BP opens.
    num_opens: usize,
    /// Cumulative popcount for advance bitmap. O(1) rank via single array lookup.
    advance_rank: Vec<u32>,

    /// Cursor for sequential access optimization (interior mutability).
    /// Enables amortized O(1) access when open_idx values are accessed
    /// in monotonically increasing order (streaming/depth-first traversal).
    cursor: Cell<SequentialCursor>,
}

/// Cursor for efficient sequential iteration through positions.
///
/// Maintains state to enable O(1) `advance_one()` when the advance bit is 0
/// (duplicate position), avoiding IB lookup entirely.
#[derive(Clone, Debug)]
pub struct AdvancePositionsCursor<'a> {
    positions: &'a AdvancePositions,
    /// Current open index (0-based).
    open_idx: usize,
    /// Cached text position for current open.
    text_pos: usize,
    /// Current advance rank (number of advances up to current position).
    advance_rank: usize,
    /// Current word index in IB.
    ib_word_idx: usize,
    /// Remaining bits in current IB word (after current position).
    ib_remaining_bits: u64,
}

impl AdvancePositions {
    /// Build an Advance Index from a slice of BP-to-text positions.
    ///
    /// The input must be monotonically non-decreasing (duplicates allowed).
    /// For potentially non-monotonic input, use `OpenPositions::build()` which
    /// automatically falls back to dense storage when needed.
    ///
    /// # Arguments
    ///
    /// * `positions` - Monotonically non-decreasing text positions for each BP open
    /// * `text_len` - Length of the source text (for IB sizing)
    ///
    /// # Panics
    ///
    /// In debug builds, panics if positions are not monotonically non-decreasing.
    pub fn build_unchecked(positions: &[u32], text_len: usize) -> Self {
        // Debug: verify monotonicity
        debug_assert!(
            positions.windows(2).all(|w| w[0] <= w[1]),
            "AdvancePositions::build_unchecked requires monotonically non-decreasing positions"
        );
        if positions.is_empty() {
            return Self {
                ib_words: Vec::new(),
                ib_len: text_len,
                ib_rank: vec![0],
                ib_select_samples: Vec::new(),
                ib_ones: 0,
                advance_words: Vec::new(),
                num_opens: 0,
                advance_rank: vec![0],
                cursor: Cell::default(),
            };
        }

        let num_opens = positions.len();

        // Build IB: set bit at each unique position.
        // A null node's position is the sentinel `text_len` (see `YamlCursor::value`), so
        // allocate one extra bit beyond `text_len`: at a multiple of 64 the sentinel's bit
        // has no word otherwise, is dropped below, and every later open reads one entry off
        // (#5463).
        let ib_num_words = (text_len + 1).div_ceil(64);
        let mut ib_words = vec![0u64; ib_num_words];

        // Build advance bitmap: set bit when position changes
        let advance_num_words = num_opens.div_ceil(64);
        let mut advance_words = vec![0u64; advance_num_words];

        let mut prev_pos: Option<u32> = None;
        let mut ib_ones = 0usize;

        for (i, &pos) in positions.iter().enumerate() {
            debug_assert!(
                pos as usize <= text_len,
                "open position {pos} is past text_len {text_len}: its IB bit would be dropped"
            );
            let is_new_position = prev_pos != Some(pos);

            if is_new_position {
                // Set IB bit at this text position
                let word_idx = pos as usize / 64;
                let bit_idx = pos as usize % 64;
                if word_idx < ib_words.len() {
                    // Only set if not already set (handles edge case of non-monotonic input)
                    if (ib_words[word_idx] >> bit_idx) & 1 == 0 {
                        ib_words[word_idx] |= 1u64 << bit_idx;
                        ib_ones += 1;
                    }
                }

                // Set advance bit
                let adv_word_idx = i / 64;
                let adv_bit_idx = i % 64;
                advance_words[adv_word_idx] |= 1u64 << adv_bit_idx;
            }

            prev_pos = Some(pos);
        }

        // Build cumulative rank for IB
        let ib_rank = build_cumulative_rank(&ib_words);

        // Build cumulative rank for advance (small bitmap: one bit per BP open)
        let advance_rank = build_cumulative_rank(&advance_words);

        // Build select samples for IB
        let ib_select_samples = build_select_samples(&ib_words, ib_ones);

        Self {
            ib_words,
            ib_len: text_len,
            ib_rank,
            ib_select_samples,
            ib_ones,
            advance_words,
            num_opens,
            advance_rank,
            cursor: Cell::default(),
        }
    }

    /// Returns the number of BP opens.
    #[inline]
    pub fn len(&self) -> usize {
        self.num_opens
    }

    /// Returns true if there are no positions.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.num_opens == 0
    }

    /// Get the text position for the `open_idx`-th BP open.
    ///
    /// Returns `None` if `open_idx >= len()`.
    ///
    /// Uses a sequential cursor optimization: when called with monotonically
    /// increasing `open_idx` values (streaming/depth-first traversal), this
    /// achieves amortized O(1) by using incremental bit tests instead of
    /// full rank/select recomputation.
    #[inline(always)]
    pub fn get(&self, open_idx: usize) -> Option<u32> {
        let cursor = self.cursor.get();
        if open_idx == cursor.next_open_idx {
            // Fast path: direct sequential access (most common in streaming)
            self.get_sequential(open_idx, cursor)
        } else if open_idx > cursor.next_open_idx {
            // Small gap (skipped containers): advance cursor through gap, then sequential
            let mut cursor = cursor;
            self.advance_cursor_to(&mut cursor, open_idx);
            self.get_sequential(open_idx, cursor)
        } else {
            // Backwards jump: full recomputation (rare, only in non-streaming access)
            self.get_random(open_idx)
        }
    }

    /// Fast path for sequential access (open_idx == cursor.next_open_idx).
    ///
    /// Uses incremental bit test for advance rank (O(1) per call) and forward
    /// scanning for IB select (amortized O(1) per call).
    #[inline]
    fn get_sequential(&self, open_idx: usize, mut cursor: SequentialCursor) -> Option<u32> {
        if open_idx >= self.num_opens {
            return None;
        }

        // 1. Check advance bit (single word access)
        let word_idx = open_idx / 64;
        let bit_idx = open_idx % 64;
        let adv_bit = if word_idx < self.advance_words.len() {
            (self.advance_words[word_idx] >> bit_idx) & 1
        } else {
            0
        };

        // 2. advance_count = adv_cumulative + advance[open_idx]
        let advance_count = cursor.adv_cumulative + adv_bit as usize;

        // 3. Update cursor for next call
        cursor.adv_cumulative = advance_count;
        cursor.next_open_idx = open_idx + 1;

        if advance_count == 0 {
            self.cursor.set(cursor);
            return None;
        }

        // 4. ib_select1(advance_count - 1) — forward scan from cursor position
        let k = advance_count - 1;

        // Fast path: duplicate position (same IB select argument as last time)
        if k == cursor.last_ib_arg {
            self.cursor.set(cursor);
            return Some(cursor.last_ib_result as u32);
        }

        // Forward scan in IB bitmap from cursor position. This is the hottest
        // select scan in the crate (once per node during yq streaming), and the
        // one whose measured length distribution justified vectorising the
        // shared helper — see `bits::scan`.
        let start_wi = cursor.ib_word_idx;
        let remaining = k - cursor.ib_ones_before;

        // A far hop forward (an alias read after its anchor, a run of skipped containers) would
        // scan every word in between; the sampled select does not (#4871).
        if remaining > FAR_SELECT_ONES {
            return self.reselect(k, cursor);
        }

        if let Some((wi, rem)) = scan_select(&self.ib_words, start_wi, remaining) {
            let word = self.ib_words[wi];
            let bit_pos = select_in_word(word, rem as u32) as usize;
            let result = wi * 64 + bit_pos;

            // #40: words popcounted by this scan, including the crossing word.
            #[cfg(feature = "select-stats")]
            crate::util::select_stats::record(
                crate::util::select_stats::Site::YamlAdvance,
                wi - start_wi + 1,
            );

            // `rem` is the target's rank *within* word `wi`, so `k - rem` is
            // the number of ones before that word — the cursor's invariant.
            cursor.ib_ones_before = k - rem;
            cursor.ib_word_idx = wi;
            cursor.last_ib_arg = k;
            cursor.last_ib_result = result;
            self.cursor.set(cursor);
            return Some(result as u32);
        }

        self.cursor.set(cursor);
        None
    }

    /// [`get_sequential`](Self::get_sequential)'s answer for IB select argument `k` by the
    /// sampled select, leaving `cursor` where that select ended (#4871).
    #[inline(never)]
    fn reselect(&self, k: usize, mut cursor: SequentialCursor) -> Option<u32> {
        let found = self.ib_select1_with_state(k);
        if let Some((pos, word_idx, ones_before)) = found {
            cursor.ib_ones_before = ones_before;
            cursor.ib_word_idx = word_idx;
            cursor.last_ib_arg = k;
            cursor.last_ib_result = pos;
        }
        self.cursor.set(cursor);
        found.map(|(pos, _, _)| pos as u32)
    }

    /// Advance the cursor from its current position to `target` open_idx.
    ///
    /// Uses O(1) advance_rank1 lookup instead of linear bit scanning.
    /// IB cursor state (ib_word_idx, ib_ones_before) remains valid for
    /// forward scanning since target > cursor.next_open_idx.
    #[inline]
    fn advance_cursor_to(&self, cursor: &mut SequentialCursor, target: usize) {
        cursor.adv_cumulative = self.advance_rank1(target);
        cursor.next_open_idx = target;
    }

    /// Random access path (backwards jump): full rank/select computation,
    /// then sets up cursor for subsequent sequential access. Asking for the
    /// node answered last again is answered from the cursor instead.
    fn get_random(&self, open_idx: usize) -> Option<u32> {
        if open_idx >= self.num_opens {
            return None;
        }

        // The node answered last, asked again (#8992): one node's value, style, tag and comments
        // are read by separate calls, each of which starts at its position. `last_ib_arg` is this
        // node's select argument exactly when `last_ib_result` is its answer, and the cursor
        // already stands after it.
        let last = self.cursor.get();
        if open_idx + 1 == last.next_open_idx
            && last.adv_cumulative.checked_sub(1) == Some(last.last_ib_arg)
        {
            return Some(last.last_ib_result as u32);
        }

        let advance_count = self.advance_rank1(open_idx + 1);

        let (result, ib_word_idx, ib_ones_before, last_ib_arg) = if advance_count == 0 {
            (None, 0, 0, usize::MAX)
        } else {
            let k = advance_count - 1;
            match self.ib_select1_with_state(k) {
                Some((pos, word_idx, ones_before)) => (Some(pos as u32), word_idx, ones_before, k),
                None => (None, 0, 0, usize::MAX),
            }
        };

        // Set up cursor for subsequent sequential access starting at open_idx + 1,
        // resuming IB scanning from exactly where this lookup left off (the
        // word/ones-before pair `ib_select1_with_state` already computed)
        // rather than resetting to word 0. A reset here forces the *next*
        // `get_sequential` call to rescan the IB bitmap from the very start of
        // the document to catch back up — O(current document position) instead
        // of the O(1) amortized cost `get_sequential` is documented to have.
        // That cost is paid once per backward jump, so a caller that
        // repeatedly decodes-then-rewinds (e.g. a per-mapping merge-key check
        // followed by the mapping's real field walk) turns an O(n) document
        // walk into O(n^2) — see `resolve_merge_keys` in `src/yaml/light.rs`.
        self.cursor.set(SequentialCursor {
            next_open_idx: open_idx + 1,
            adv_cumulative: advance_count,
            ib_word_idx,
            ib_ones_before,
            last_ib_arg,
            last_ib_result: result.map_or(0, |r| r as usize),
        });

        result
    }

    /// Create a cursor starting at open index 0.
    #[inline]
    pub fn cursor(&self) -> AdvancePositionsCursor<'_> {
        if self.is_empty() {
            return AdvancePositionsCursor {
                positions: self,
                open_idx: 0,
                text_pos: 0,
                advance_rank: 0,
                ib_word_idx: 0,
                ib_remaining_bits: 0,
            };
        }

        // First position is always an advance (advance bit 0 is always set)
        let text_pos = self.ib_select1(0).unwrap_or(0);
        let ib_word_idx = text_pos / 64;
        let ib_bit_offset = text_pos % 64;

        let ib_remaining_bits = if ib_word_idx < self.ib_words.len() {
            // Mask to keep bits at and after current position
            self.ib_words[ib_word_idx] & !((1u64 << ib_bit_offset) - 1)
        } else {
            0
        };

        AdvancePositionsCursor {
            positions: self,
            open_idx: 0,
            text_pos,
            advance_rank: 1, // We've seen one advance (the first position)
            ib_word_idx,
            ib_remaining_bits,
        }
    }

    /// Create a cursor starting at the given open index.
    #[inline]
    pub fn cursor_from(&self, open_idx: usize) -> AdvancePositionsCursor<'_> {
        if open_idx >= self.num_opens {
            return AdvancePositionsCursor {
                positions: self,
                open_idx: self.num_opens,
                text_pos: 0,
                advance_rank: self.ib_ones,
                ib_word_idx: self.ib_words.len(),
                ib_remaining_bits: 0,
            };
        }

        if open_idx == 0 {
            return self.cursor();
        }

        // Count advances up to and including this position
        let advance_rank = self.advance_rank1(open_idx + 1);
        let text_pos = if advance_rank > 0 {
            self.ib_select1(advance_rank - 1).unwrap_or(0)
        } else {
            0
        };

        let ib_word_idx = text_pos / 64;
        let ib_bit_offset = text_pos % 64;

        let ib_remaining_bits = if ib_word_idx < self.ib_words.len() {
            self.ib_words[ib_word_idx] & !((1u64 << ib_bit_offset) - 1)
        } else {
            0
        };

        AdvancePositionsCursor {
            positions: self,
            open_idx,
            text_pos,
            advance_rank,
            ib_word_idx,
            ib_remaining_bits,
        }
    }

    /// Count 1-bits in advance bitmap in [0, pos).
    #[inline]
    fn advance_rank1(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }

        let word_idx = pos / 64;
        let bit_idx = pos % 64;

        // Use cumulative rank for full words (single array lookup)
        let mut count = self.advance_rank[word_idx.min(self.advance_words.len())] as usize;

        // Add partial word
        if word_idx < self.advance_words.len() && bit_idx > 0 {
            let mask = (1u64 << bit_idx) - 1;
            count += (self.advance_words[word_idx] & mask).count_ones() as usize;
        }

        count
    }

    /// Check if advance bit is set at position.
    #[inline]
    fn advance_bit(&self, pos: usize) -> bool {
        if pos >= self.num_opens {
            return false;
        }
        let word_idx = pos / 64;
        let bit_idx = pos % 64;
        (self.advance_words[word_idx] >> bit_idx) & 1 == 1
    }

    /// Select the k-th 1-bit in IB (0-indexed).
    #[inline]
    fn ib_select1(&self, k: usize) -> Option<usize> {
        self.ib_select1_with_state(k).map(|(pos, _, _)| pos)
    }

    /// Select the k-th 1-bit in IB (0-indexed), also returning the resulting
    /// word index and the ones-count before that word (word-boundary-aligned,
    /// matching the `SequentialCursor` invariant) — the state a caller needs
    /// to resume forward scanning from here instead of from word 0. See
    /// `get_random`'s doc comment for why that matters.
    #[inline]
    fn ib_select1_with_state(&self, k: usize) -> Option<(usize, usize, usize)> {
        if k >= self.ib_ones {
            return None;
        }

        // Use select samples to find starting word
        let sample_idx = k / SELECT_SAMPLE_RATE;
        let has_sample = sample_idx < self.ib_select_samples.len();

        let (start_word, mut remaining, mut ones_before) = if has_sample {
            let sample_pos = self.ib_select_samples[sample_idx] as usize;
            let skip_ones = sample_idx * SELECT_SAMPLE_RATE;
            let word_idx = sample_pos / 64;
            let bit_offset = sample_pos % 64;
            // `skip_ones` counts ones up to the sample *bit*, not the word
            // boundary — recover the word-boundary-aligned count by
            // subtracting the ones already seen earlier in this same word.
            let prefix_ones =
                (self.ib_words[word_idx] & ((1u64 << bit_offset) - 1)).count_ones() as usize;
            (word_idx, k - skip_ones, skip_ones - prefix_ones)
        } else {
            (0, k, 0)
        };

        // Scan from sample position
        for word_idx in start_word..self.ib_words.len() {
            let full_word = self.ib_words[word_idx];
            let word = if word_idx == start_word && has_sample {
                // Mask off bits before sample position
                let sample_pos = self.ib_select_samples[sample_idx] as usize;
                let bit_offset = sample_pos % 64;
                full_word & !((1u64 << bit_offset) - 1)
            } else {
                full_word
            };

            let ones = word.count_ones() as usize;
            if ones > remaining {
                let bit_pos = select_in_word(word, remaining as u32) as usize;
                return Some((word_idx * 64 + bit_pos, word_idx, ones_before));
            }
            remaining -= ones;
            ones_before += full_word.count_ones() as usize;
        }

        None
    }

    /// Returns the heap memory usage in bytes.
    pub fn heap_size(&self) -> usize {
        self.ib_words.len() * 8
            + self.ib_rank.len() * 4
            + self.ib_select_samples.len() * 4
            + self.advance_words.len() * 8
            + self.advance_rank.len() * 4
    }

    /// Find the last (deepest) open index that starts at the given text position.
    ///
    /// Returns `None` if no node starts at this position.
    ///
    /// This is used for reverse lookup (text position → BP position) in `yq-locate`.
    pub fn find_last_open_at_text_pos(&self, text_pos: usize) -> Option<usize> {
        if self.num_opens == 0 || text_pos >= self.ib_len {
            return None;
        }

        // Check if there's an IB bit at this position
        let word_idx = text_pos / 64;
        let bit_idx = text_pos % 64;
        if word_idx >= self.ib_words.len() {
            return None;
        }
        if (self.ib_words[word_idx] >> bit_idx) & 1 == 0 {
            return None; // No node starts at this position
        }

        // Count IB bits before this position to get the unique position index
        let ib_rank = self.ib_rank1(text_pos);

        // Find the first open_idx with this unique position
        // The (ib_rank)-th 1-bit in advance gives the first open at this position
        let first_open = self.advance_select1(ib_rank)?;

        // Scan forward to find the last open with the same position
        // (advance bit = 0 means same position as previous)
        let mut last_open = first_open;
        while last_open + 1 < self.num_opens && !self.advance_bit(last_open + 1) {
            last_open += 1;
        }

        Some(last_open)
    }

    /// Count 1-bits in IB in [0, pos).
    #[inline]
    fn ib_rank1(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }

        let word_idx = pos / 64;
        let bit_idx = pos % 64;

        // Use cumulative rank for full words (single array lookup)
        let mut count = self.ib_rank[word_idx.min(self.ib_words.len())] as usize;

        // Add partial word
        if word_idx < self.ib_words.len() && bit_idx > 0 {
            let mask = (1u64 << bit_idx) - 1;
            count += (self.ib_words[word_idx] & mask).count_ones() as usize;
        }

        count
    }

    /// Select the k-th 1-bit in advance bitmap (0-indexed).
    #[inline]
    fn advance_select1(&self, k: usize) -> Option<usize> {
        let total_advances = *self.advance_rank.last().unwrap_or(&0) as usize;
        if k >= total_advances {
            return None;
        }

        // Linear scan through words (no select samples for advance bitmap)
        let mut remaining = k;
        for (word_idx, &word) in self.advance_words.iter().enumerate() {
            let ones = word.count_ones() as usize;
            if ones > remaining {
                let bit_pos = select_in_word(word, remaining as u32) as usize;
                return Some(word_idx * 64 + bit_pos);
            }
            remaining -= ones;
        }

        None
    }
}

impl AdvancePositionsCursor<'_> {
    /// Returns the current text position, or `None` if exhausted.
    #[inline]
    pub fn current(&self) -> Option<u32> {
        if self.open_idx >= self.positions.num_opens {
            return None;
        }
        Some(self.text_pos as u32)
    }

    /// Returns the current open index.
    #[inline]
    pub fn index(&self) -> usize {
        self.open_idx
    }

    /// Returns true if the cursor has been exhausted.
    #[inline]
    pub fn is_exhausted(&self) -> bool {
        self.open_idx >= self.positions.num_opens
    }

    /// Advance to the next position.
    ///
    /// Returns the new text position, or `None` if exhausted.
    ///
    /// **O(1) fast path**: When the next position is a duplicate (advance bit = 0),
    /// returns the cached position without any bitmap lookups.
    #[inline]
    pub fn advance_one(&mut self) -> Option<u32> {
        if self.open_idx + 1 >= self.positions.num_opens {
            self.open_idx = self.positions.num_opens;
            return None;
        }

        self.open_idx += 1;

        // Fast path: if advance bit is 0, position is same as previous
        if !self.positions.advance_bit(self.open_idx) {
            return Some(self.text_pos as u32);
        }

        // Slow path: advance to next IB position
        self.advance_rank += 1;
        self.advance_ib_cursor();

        Some(self.text_pos as u32)
    }

    /// Advance the IB cursor to the next set bit.
    #[inline]
    fn advance_ib_cursor(&mut self) {
        // Clear current bit
        self.ib_remaining_bits &= self.ib_remaining_bits.wrapping_sub(1);

        if self.ib_remaining_bits != 0 {
            // Next bit is in the same word
            let bit_pos = self.ib_remaining_bits.trailing_zeros() as usize;
            self.text_pos = self.ib_word_idx * 64 + bit_pos;
        } else {
            // Scan to next word with 1-bits
            self.ib_word_idx += 1;
            while self.ib_word_idx < self.positions.ib_words.len()
                && self.positions.ib_words[self.ib_word_idx] == 0
            {
                self.ib_word_idx += 1;
            }

            if self.ib_word_idx < self.positions.ib_words.len() {
                self.ib_remaining_bits = self.positions.ib_words[self.ib_word_idx];
                let bit_pos = self.ib_remaining_bits.trailing_zeros() as usize;
                self.text_pos = self.ib_word_idx * 64 + bit_pos;
            }
        }
    }
}

/// Build cumulative popcount index for a bitvector.
/// Returns a vector where entry i = total 1-bits in words [0, i).
/// This gives O(1) rank queries via a single array lookup.
pub(super) fn build_cumulative_rank(words: &[u64]) -> Vec<u32> {
    let mut rank = Vec::with_capacity(words.len() + 1);
    let mut cumulative: u32 = 0;
    rank.push(0);
    for &word in words {
        cumulative += word.count_ones();
        rank.push(cumulative);
    }
    rank
}

/// Build select samples for a bitvector.
pub(super) fn build_select_samples(words: &[u64], total_ones: usize) -> Vec<u32> {
    if total_ones == 0 {
        return Vec::new();
    }

    let num_samples = total_ones.div_ceil(SELECT_SAMPLE_RATE);
    let mut samples = Vec::with_capacity(num_samples);

    let mut ones_seen = 0usize;
    let mut sample_target = 0usize;

    'outer: for (word_idx, &word) in words.iter().enumerate() {
        if word == 0 {
            continue;
        }

        let word_ones = word.count_ones() as usize;

        while sample_target < ones_seen + word_ones {
            let local_rank = sample_target - ones_seen;
            let bit_pos = select_in_word(word, local_rank as u32) as usize;
            let global_pos = word_idx * 64 + bit_pos;
            samples.push(global_pos as u32);

            sample_target += SELECT_SAMPLE_RATE;
            if samples.len() >= num_samples {
                break 'outer;
            }
        }

        ones_seen += word_ones;
    }

    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty() {
        let ap = AdvancePositions::build_unchecked(&[], 0);
        assert!(ap.is_empty());
        assert_eq!(ap.len(), 0);
        assert_eq!(ap.get(0), None);

        let cursor = ap.cursor();
        assert!(cursor.is_exhausted());
        assert_eq!(cursor.current(), None);
    }

    #[test]
    fn test_single_position() {
        let ap = AdvancePositions::build_unchecked(&[42], 100);
        assert_eq!(ap.len(), 1);
        assert_eq!(ap.get(0), Some(42));
        assert_eq!(ap.get(1), None);

        let mut cursor = ap.cursor();
        assert_eq!(cursor.current(), Some(42));
        assert_eq!(cursor.advance_one(), None);
        assert!(cursor.is_exhausted());
    }

    #[test]
    fn test_no_duplicates() {
        let positions = vec![0, 10, 20, 30, 40];
        let ap = AdvancePositions::build_unchecked(&positions, 100);

        assert_eq!(ap.len(), 5);

        // Test random access
        for (i, &expected) in positions.iter().enumerate() {
            assert_eq!(ap.get(i), Some(expected), "get({i}) failed");
        }

        // Test cursor iteration
        let mut cursor = ap.cursor();
        for &expected in &positions {
            assert_eq!(cursor.current(), Some(expected));
            cursor.advance_one();
        }
        assert!(cursor.is_exhausted());
    }

    #[test]
    fn test_with_duplicates() {
        // Typical YAML pattern: containers share position with first child
        let positions = vec![0, 0, 10, 10, 10, 20];
        let ap = AdvancePositions::build_unchecked(&positions, 100);

        assert_eq!(ap.len(), 6);

        // Test random access
        for (i, &expected) in positions.iter().enumerate() {
            assert_eq!(ap.get(i), Some(expected), "get({i}) failed");
        }

        // Test cursor iteration
        let mut cursor = ap.cursor();
        for &expected in &positions {
            assert_eq!(cursor.current(), Some(expected));
            cursor.advance_one();
        }
        assert!(cursor.is_exhausted());
    }

    #[test]
    fn test_all_duplicates() {
        // Edge case: all positions are the same
        let positions = vec![5, 5, 5, 5, 5];
        let ap = AdvancePositions::build_unchecked(&positions, 100);

        assert_eq!(ap.len(), 5);

        for i in 0..5 {
            assert_eq!(ap.get(i), Some(5));
        }

        let mut cursor = ap.cursor();
        for _ in 0..5 {
            assert_eq!(cursor.current(), Some(5));
            cursor.advance_one();
        }
        assert!(cursor.is_exhausted());
    }

    #[test]
    fn test_cursor_from() {
        let positions = vec![0, 0, 10, 20, 20, 30];
        let ap = AdvancePositions::build_unchecked(&positions, 100);

        // Test cursor_from at various positions
        for (i, &expected) in positions.iter().enumerate() {
            let cursor = ap.cursor_from(i);
            assert_eq!(cursor.index(), i);
            assert_eq!(cursor.current(), Some(expected), "cursor_from({i}) failed");
        }

        // cursor_from past end
        let cursor = ap.cursor_from(10);
        assert!(cursor.is_exhausted());
    }

    #[test]
    fn test_cursor_from_then_iterate() {
        let positions: Vec<u32> = (0..100).map(|i| i * 10).collect();
        let ap = AdvancePositions::build_unchecked(&positions, 1000);

        // Start from middle, iterate to end
        let mut cursor = ap.cursor_from(50);
        let mut collected = Vec::new();
        while let Some(v) = cursor.current() {
            collected.push(v);
            cursor.advance_one();
        }
        assert_eq!(collected, positions[50..].to_vec());
    }

    #[test]
    fn test_memory_savings() {
        // Simulate realistic YAML with duplicates
        let mut positions = Vec::with_capacity(1000);
        let mut pos = 0u32;
        for i in 0..1000 {
            positions.push(pos);
            // Every 3rd position is a duplicate (container sharing)
            if i % 3 != 0 {
                pos += 10 + (i as u32 % 20);
            }
        }

        let ap = AdvancePositions::build_unchecked(&positions, pos as usize + 100);

        let vec_size = positions.len() * 4;
        let ap_size = ap.heap_size();

        eprintln!(
            "Memory: Vec<u32>={} bytes, AdvancePositions={} bytes ({:.2}x compression)",
            vec_size,
            ap_size,
            vec_size as f64 / ap_size as f64
        );

        // Should achieve meaningful compression
        assert!(
            ap_size < vec_size,
            "AdvancePositions {ap_size} should be smaller than Vec<u32> {vec_size}"
        );
    }

    #[test]
    fn test_large_positions() {
        // Test with positions near the end of a large file
        let positions = vec![0, 100_000, 200_000, 300_000];
        let ap = AdvancePositions::build_unchecked(&positions, 400_000);

        for (i, &expected) in positions.iter().enumerate() {
            assert_eq!(ap.get(i), Some(expected));
        }
    }

    #[test]
    fn test_many_elements_with_samples() {
        // Test with more elements than sample rate to exercise sampling
        let positions: Vec<u32> = (0..1000).map(|i| i * 5).collect();
        let ap = AdvancePositions::build_unchecked(&positions, 5000);

        // Random access should work with samples
        assert_eq!(ap.get(0), Some(0));
        assert_eq!(ap.get(256), Some(1280)); // At sample boundary
        assert_eq!(ap.get(512), Some(2560)); // At sample boundary
        assert_eq!(ap.get(999), Some(4995));

        // Verify all positions via cursor
        let mut cursor = ap.cursor();
        for &expected in &positions {
            assert_eq!(cursor.current(), Some(expected));
            cursor.advance_one();
        }
    }

    #[test]
    fn test_find_last_open_at_text_pos() {
        // Test reverse lookup: text position → open index
        let positions = vec![0, 0, 10, 10, 10, 20];
        let ap = AdvancePositions::build_unchecked(&positions, 100);

        // Position 0 has opens 0, 1 → should return last (1)
        assert_eq!(ap.find_last_open_at_text_pos(0), Some(1));

        // Position 10 has opens 2, 3, 4 → should return last (4)
        assert_eq!(ap.find_last_open_at_text_pos(10), Some(4));

        // Position 20 has opens 5 → should return 5
        assert_eq!(ap.find_last_open_at_text_pos(20), Some(5));

        // Position 5 has no opens → should return None
        assert_eq!(ap.find_last_open_at_text_pos(5), None);

        // Position out of range → should return None
        assert_eq!(ap.find_last_open_at_text_pos(100), None);
    }

    #[test]
    fn test_find_last_open_at_text_pos_no_duplicates() {
        let positions = vec![0, 10, 20, 30];
        let ap = AdvancePositions::build_unchecked(&positions, 100);

        assert_eq!(ap.find_last_open_at_text_pos(0), Some(0));
        assert_eq!(ap.find_last_open_at_text_pos(10), Some(1));
        assert_eq!(ap.find_last_open_at_text_pos(20), Some(2));
        assert_eq!(ap.find_last_open_at_text_pos(30), Some(3));
        assert_eq!(ap.find_last_open_at_text_pos(15), None);
    }

    #[test]
    fn test_find_last_open_at_text_pos_all_duplicates() {
        let positions = vec![5, 5, 5, 5, 5];
        let ap = AdvancePositions::build_unchecked(&positions, 100);

        // All opens are at position 5 → should return last (4)
        assert_eq!(ap.find_last_open_at_text_pos(5), Some(4));
        assert_eq!(ap.find_last_open_at_text_pos(0), None);
    }

    /// Monotonically non-decreasing positions with irregular (non-arithmetic)
    /// gaps. A plain `i * constant` sequence can accidentally make every
    /// `SELECT_SAMPLE_RATE`-th select sample land exactly on a 64-bit word
    /// boundary (e.g. any multiple of 256, since 256 is itself a multiple of
    /// 64) — which would silently stop a test from ever exercising
    /// `get_random`'s within-word case, the one an earlier (broken) version
    /// of the #171-review fix got wrong. Irregular gaps avoid that trap.
    fn irregular_positions(n: usize, seed: u64) -> Vec<u32> {
        use rand::{RngExt, SeedableRng};
        use rand_chacha::ChaCha8Rng;

        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let mut pos = 0u32;
        (0..n)
            .map(|_| {
                pos += rng.random_range(1..=6);
                pos
            })
            .collect()
    }

    /// A backward jump (`get_random`) must leave the cursor correctly seeded
    /// for the *next* sequential call, not just for the jump itself.
    #[test]
    fn test_get_random_then_sequential_resumes_correctly() {
        let positions = irregular_positions(2000, 1);
        let ap = AdvancePositions::build_unchecked(&positions, 20_000);

        // Forward pass (like a merge-key prescan), then rewind to the start
        // and walk forward again (the real field walk) — the exact
        // decode-then-restart shape that triggered the bug.
        for (i, &pos) in positions.iter().enumerate() {
            assert_eq!(ap.get(i), Some(pos), "forward pass 1, i={i}");
        }
        for (i, &pos) in positions.iter().enumerate() {
            assert_eq!(ap.get(i), Some(pos), "forward pass 2, i={i}");
        }

        // Every (backward jump, then resume sequentially to the end) pair,
        // for a spread of jump targets — exercises `get_random` landing both
        // inside and outside a sample's own word.
        for &jump_to in &[0, 1, 63, 64, 65, 255, 256, 257, 511, 1000, 1999] {
            for (i, &pos) in positions.iter().enumerate().skip(jump_to) {
                assert_eq!(ap.get(i), Some(pos), "after jump to {jump_to}, i={i}");
            }
        }
    }

    #[test]
    fn test_get_random_access_pattern_matches_reference() {
        use rand::{RngExt, SeedableRng};
        use rand_chacha::ChaCha8Rng;

        let positions = irregular_positions(3000, 2);
        let ap = AdvancePositions::build_unchecked(&positions, 20_000);

        let mut rng = ChaCha8Rng::seed_from_u64(171);
        for _ in 0..20_000 {
            let i = rng.random_range(0..positions.len());
            assert_eq!(ap.get(i), Some(positions[i]), "random access i={i}");
        }
    }

    /// #8992: a node asked for again answers the same and leaves the cursor usable, however the
    /// cursor got there: a step, a repeated position, a far hop or a backward jump.
    #[test]
    fn test_repeated_gets_answer_the_same_node_8992() {
        // Every third node shares the position of the one before it.
        let mut positions = irregular_positions(6000, 5);
        for i in (2..positions.len()).step_by(3) {
            positions[i] = positions[i - 1];
        }
        let ap = AdvancePositions::build_unchecked(&positions, 40_000);
        let steps = 0..200;
        let hops = [5000, 3, 4, 4500, 2, 5999, 0, 1];
        for i in steps.chain(hops) {
            for ask in 0..3 {
                assert_eq!(ap.get(i), Some(positions[i]), "node {i}, ask {ask}");
            }
        }
        assert_eq!(ap.get(6000), None);
        assert_eq!(ap.get(5999), Some(positions[5999]));
    }

    /// #4871: a hop forward of more than a few select samples is answered by the sampled select, and
    /// the cursor it leaves must still serve the next short hop and the next backward jump. The shape
    /// is an alias read after its anchor: far ahead, far back, one step on, far ahead again.
    #[test]
    fn test_far_forward_hops_leave_the_cursor_usable_4871() {
        let positions = irregular_positions(6000, 4);
        let ap = AdvancePositions::build_unchecked(&positions, 40_000);
        let at = |i: usize| ap.get(i);
        let mut anchor = 0usize;
        let mut alias = 3000usize;
        while alias < positions.len() {
            assert_eq!(at(alias), Some(positions[alias]), "alias {alias}");
            assert_eq!(at(anchor), Some(positions[anchor]), "anchor {anchor}");
            assert_eq!(
                at(anchor + 1),
                Some(positions[anchor + 1]),
                "next of anchor {anchor}"
            );
            anchor += 7;
            alias += 7;
        }
        // A long forward pass in one call, then short steps from where it landed.
        assert_eq!(at(5999), Some(positions[5999]));
        assert_eq!(at(0), Some(positions[0]));
        for i in (1..40).chain(2900..2940) {
            assert_eq!(at(i), Some(positions[i]), "step {i}");
        }
    }

    /// #5463: a null node sits at the sentinel position `text_len`. At a multiple of 64 that
    /// bit used to have no IB word, was dropped, and every `get` after it read one entry off.
    #[test]
    fn test_sentinel_position_at_text_len_on_a_word_boundary() {
        for text_len in [63usize, 64, 65, 127, 128, 129, 192] {
            let positions = [0u32, 3, 3, text_len as u32, text_len as u32];
            let ap = AdvancePositions::build_unchecked(&positions, text_len);
            assert_eq!(ap.len(), positions.len(), "len at {text_len}");
            for (i, &want) in positions.iter().enumerate() {
                assert_eq!(ap.get(i), Some(want), "get({i}) at text_len {text_len}");
            }
            assert_eq!(ap.get(positions.len()), None, "past the end at {text_len}");
            // Backwards and out of order, so the cursor's jump paths run, not only its scan.
            for i in (0..positions.len()).rev() {
                assert_eq!(
                    ap.get(i),
                    Some(positions[i]),
                    "reverse get({i}) at {text_len}"
                );
            }
            for i in [4, 0, 3, 1, 4, 2] {
                assert_eq!(
                    ap.get(i),
                    Some(positions[i]),
                    "shuffled get({i}) at {text_len}"
                );
            }
            let open = OpenPositions::build(&positions, text_len);
            assert!(
                open.is_compact(),
                "monotonic positions stay compact at {text_len}"
            );
            assert_eq!(
                open.get(3),
                Some(text_len as u32),
                "OpenPositions at {text_len}"
            );
        }
    }
}
