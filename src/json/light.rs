#![allow(clippy::items_after_test_module)] // STYLE-0004: helper items intentionally follow `mod tests` in this file
//! StandardJson - Lazy JSON navigation using the standard cursor.
//!
//! This module provides a cursor-based API for navigating JSON structures
//! without fully parsing the JSON text. Values are only decoded when explicitly
//! requested, allowing efficient access to specific parts of large JSON documents.
//!
//! # Design
//!
//! The API is based on the haskell-works `hw-json` library, adapted for Rust:
//!
//! - **Zero-copy navigation**: Cursors are lightweight position markers that don't
//!   allocate memory or parse JSON text during navigation.
//!
//! - **Immutable iteration**: `JsonFields` and `JsonElements` provide immutable
//!   iteration via `uncons()` which returns `(head, tail)` without mutation.
//!
//! - **Lazy decoding**: String and number values are only parsed when you call
//!   methods like `as_str()` or `as_i64()`.
//!
//! - **Generic storage**: Works with both owned (`Vec<u64>`) and borrowed (`&[u64]`)
//!   index data, supporting mmap-based workflows.
//!
//! # Example
//!
//! ```
//! use succinctly::json::light::{JsonIndex, StandardJson};
//!
//! let json = br#"{"name": "Alice", "age": 30}"#;
//! let index = JsonIndex::build(json);
//! let root = index.root(json);
//!
//! if let StandardJson::Object(fields) = root.value() {
//!     if let Some(name) = fields.find("name").unwrap() {
//!         if let StandardJson::String(s) = name {
//!             assert_eq!(&*s.as_str().unwrap(), "Alice");
//!         }
//!     }
//! }
//! ```

#[cfg(not(test))]
use alloc::{borrow::Cow, boxed::Box, string::String, vec::Vec};

#[cfg(test)]
use std::borrow::Cow;

use core::cell::{Cell, OnceCell, RefCell};

use crate::trees::BalancedParens;
use crate::util::broadword::select_in_word;
use crate::util::simd::specials::SpecialMask;

// ============================================================================
// JsonIndex: Holds the IB and BP index structures
// ============================================================================

/// Index structures for navigating JSON.
///
/// The type parameter `W` controls how the underlying data is stored:
/// - `Vec<u64>` for owned data (built from JSON text)
/// - `&[u64]` for borrowed data (e.g., from mmap)
///
/// Use [`JsonIndex::build`] to create an owned index from JSON text,
/// or [`JsonIndex::from_parts`] to create from pre-existing index data.
#[derive(Clone)]
pub struct JsonIndex<W = Vec<u64>> {
    /// Interest bits - marks positions of structural characters and value starts
    ib: W,
    /// Number of valid bits in IB
    ib_len: usize,
    /// Cumulative popcount per word (for fast rank/select on IB)
    ib_rank: Vec<u32>,
    /// Balanced parentheses - encodes the JSON structure as a tree
    bp: BalancedParens<W>,
    /// Line starts for line/column lookup, built lazily on first use.
    ///
    /// Only [`to_line_column`](JsonIndex::to_line_column) and
    /// [`to_offset`](JsonIndex::to_offset) need it — the `at_position` jq
    /// builtin and the locate CLIs — so building it during `build()` would
    /// charge every jq query for something almost no query reads (#228).
    lines: OnceCell<crate::text::LineIndex>,
    /// Where the previous [`ib_select1_sequential`](JsonIndex::ib_select1_sequential)
    /// lookup landed, so the next forward lookup can start its gallop there
    /// instead of from the fixed `rank / 8` estimate (#2168).
    ///
    /// Same shape as YAML's `AdvancePositions` sequential cursor (O1): a
    /// `Cell` on the shared index, written by `&self` methods. This struct
    /// already holds a `core::cell::OnceCell` (`lines`), so it was never
    /// `Sync`; the `Cell` adds no new constraint.
    ///
    /// Deliberately left out of `Debug` (hand-written below): it changes on
    /// every navigation, so a derived impl would make `{:?}` of an index --
    /// or of any `JsonCursor`, which prints its index -- differ between two
    /// cursors that reached the same node by different routes. YAML's
    /// `AdvancePositions` cache has that exact trap on record.
    seq_hint: Cell<SeqHint>,
    /// The closer runs [`JsonCursor::container_end_bp`] has read, so the next container on the
    /// same run is answered by stepping from a known closer rather than by rescanning from the
    /// run's leaf (#5869). See [`CloseRun`].
    ///
    /// Advisory, like `seq_hint`, and left out of `Debug` for the same reason.
    close_runs: RefCell<Vec<CloseRun>>,
    /// Whether this index was built over the jq reindex bridge's own text
    /// ([`JsonIndex::build_reindex`]), the only text allowed to carry the
    /// bridge's number tokens (`NAN_SENTINEL`, `INFINITY_SENTINEL`,
    /// `computed_float_token`, #472/#1083/#2902). Every [`JsonNumber`] a
    /// cursor over this index hands out copies it, and
    /// [`JsonNumber::bridge_value`] decodes a token only when it is set.
    ///
    /// The tokens are spelled so `str::parse` rejects them, but a document
    /// can still contain the same bytes, and the scanners capture them as
    /// one span either way; without this flag a document `[9e999e999]` read
    /// as NaN (#3034). Provenance, not spelling, is what keeps the two
    /// apart.
    bridge_tokens: bool,
    /// Fixed-point `(words << 16) / ones` density multiplier for [`Self::seed_word`],
    /// replacing a 64-bit integer division with a multiply + shift on jumps outside the
    /// same/next-word fast path. Fits inside `bridge_tokens`'s alignment padding.
    words_per_one_fp: u32,
    /// jq's parse-depth verdict on the text this index was built over (#8330): `Some((message,
    /// from))` when jq 1.7.1's parser, reading the text as a stream of top-level values, refuses a
    /// bracket for nesting past its limit, where `from` is the balanced-parentheses position of the
    /// top-level value holding that bracket; `None` when it does not; unset until a jq-mode library
    /// entry first asks ([`JsonIndex::jq_depth_fault_cell`]).
    ///
    /// Read on every jq-mode evaluation through the library's document entries, so it is cached
    /// here, once per index, rather than recomputed per call: the check reads the whole of the
    /// balanced parentheses. It is set lazily rather than during `build()` so that an index no
    /// jq-mode entry evaluates (the CLI's, which applies the limit itself, or a yq one) never pays
    /// for it. The first caller's `text` wins, as for `lines`.
    ///
    /// Left out of `Debug`, like `seq_hint`: whether a query has run yet is not part of the index.
    jq_depth_fault: OnceCell<Option<(Box<str>, usize)>>,
    /// Sorted byte offsets of `{` containers in reindex-bridge text whose source `ObjectMap`
    /// carried `copied_merge == true` (#8766). Empty (zero allocation) for every non-bridge index
    /// and every bridge index with no copied merge, and left out of `Debug`.
    copied_merges: Box<[usize]>,
    /// Sorted `(offset, JsonMergeView)` pairs across the reindex bridge (#5521).
    json_merges: Box<[(usize, crate::jq::JsonMergeView)]>,
    /// What the reindex bridge's keys are beyond their text (ADR-0034, #6547), by the byte offset
    /// of the key string's opening quote. `None` for every non-bridge index and every bridge index
    /// without a noted key, and left out of `Debug`.
    key_notes: Option<Box<BridgedKeyNotes>>,
}

/// The noted keys of a reindex-bridge text ([`JsonIndex::set_key_notes`]).
///
/// A document of integer keys has a note for each, so keys that follow one another in the text
/// and have the same note are one [`KeyNoteRun`].
#[derive(Clone, Default)]
pub(crate) struct BridgedKeyNotes {
    /// In text order, and apart.
    runs: Vec<KeyNoteRun>,
    /// Whether the next key may join the last run.
    open: bool,
    /// The run of the last key found: a walk asks for the keys in order, so the next one is in
    /// it or in the one after it. Advisory.
    last_found: Cell<usize>,
}

/// Noted keys of a reindex-bridge text with nothing between them that the note would be wrong
/// for: every key from `first` to `last` whose text misleads has `note`, and no other key has one.
#[derive(Clone)]
struct KeyNoteRun {
    /// Offset of the opening quote of the first key.
    first: usize,
    /// And of the last one. A run of one key holds whatever the key's text is.
    last: usize,
    note: crate::jq::KeyNote,
}

impl BridgedKeyNotes {
    /// Records the next key of the text, `key` at byte `offset`, and its note if it has one.
    #[inline]
    pub(crate) fn push(&mut self, offset: usize, key: &str, note: Option<&crate::jq::KeyNote>) {
        use crate::jq::{key_text_may_mislead, KeyNote};
        let Some(note) = note else {
            self.open = self.open && !key_text_may_mislead(key);
            return;
        };
        let may_join = matches!(note, KeyNote::Str | KeyNote::Text | KeyNote::Plain)
            && key_text_may_mislead(key);
        if let (true, true, Some(run)) = (self.open, may_join, self.runs.last_mut()) {
            if run.note == *note {
                run.last = offset;
                return;
            }
        }
        self.open = may_join;
        self.runs.push(KeyNoteRun {
            first: offset,
            last: offset,
            note: note.clone(),
        });
    }

    /// Records that the next key of the text is one of a mapping without notes, which is not pushed.
    #[inline]
    pub(crate) fn interrupt(&mut self) {
        self.open = false;
    }

    /// The note of `key`, at byte `offset`.
    #[inline]
    fn at(&self, offset: usize, key: &str) -> Option<&crate::jq::KeyNote> {
        let holds = |run: &KeyNoteRun| run.first <= offset && offset <= run.last;
        let last = self.last_found.get();
        let found = match self.runs.get(last..) {
            Some([run, ..]) if holds(run) => last,
            Some([_, run, ..]) if holds(run) => last + 1,
            _ => {
                let at = self.runs.partition_point(|run| run.last < offset);
                self.runs.get(at).filter(|run| holds(run))?;
                at
            }
        };
        self.last_found.set(found);
        let run = &self.runs[found];
        (run.first == run.last || crate::jq::key_text_may_mislead(key)).then_some(&run.note)
    }
}

impl<W: core::fmt::Debug> core::fmt::Debug for JsonIndex<W> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("JsonIndex")
            .field("ib", &self.ib)
            .field("ib_len", &self.ib_len)
            .field("ib_rank", &self.ib_rank)
            .field("bp", &self.bp)
            .field("lines", &self.lines)
            .field("bridge_tokens", &self.bridge_tokens)
            .finish_non_exhaustive()
    }
}

/// The state behind [`JsonIndex::ib_select1_sequential`]: the rank the last
/// lookup answered and the text position it answered with.
///
/// Advisory except for the exact-repeat case. A seed derived from a stale
/// `pos` is still a legal seed for [`JsonIndex::ib_select1_from`], whose
/// gallop-then-bisect is exact for any seed -- the cache can only change how
/// many `ib_rank` probes a lookup costs, never what it answers. The one
/// answer it *does* supply directly is for `k == rank`, where `pos` is the
/// value the same deterministic search returned a moment ago.
///
/// Packed to 4-byte alignment, 12 bytes: `pos` is 64 bits since #7537, and
/// an 8-aligned hint would make every [`JsonIndex`] 8 bytes larger than the
/// 8-byte hint did, where 12 fit in the padding beside `bridge_tokens`.
#[derive(Clone, Copy, Debug)]
#[repr(C, packed(4))]
struct SeqHint {
    /// `u32::MAX` means "no previous lookup" -- a rank the index cannot hold,
    /// since every constructor holds the interest bits to `u32::MAX` (#188).
    rank: u32,
    /// A text position, which passes `u32::MAX` in a text of 4 GiB or more
    /// (#7537).
    pos: u64,
}

impl SeqHint {
    const NONE: Self = Self {
        rank: u32::MAX,
        pos: 0,
    };
}

/// A run of consecutive close parentheses after one leaf, and where one of its closers sits in
/// the text: the state behind [`JsonIndex::close_run_end`] (#5869).
///
/// Every container whose close parenthesis falls in `leaf + 1..=hi` has the open parenthesis at
/// `leaf` as the last one before it, so [`JsonCursor::container_end_bp`] would count closers from
/// that same leaf. Those closers are consecutive `]`/`}` bytes in the text with no other closer
/// between them, so the closer of close `c - 1` is the last closer byte before the closer of `c`,
/// and the closer of `c + 1` the first one after it. A walk down a spine asks `c`, `c - 1`,
/// `c - 2`, ... in turn, which costs one gap each from the previous answer instead of a scan of
/// every closer from the leaf: that scan made `..` over a linear nest quadratic in its depth.
/// A walk from the innermost container outwards extends the run the same way. Only the newest
/// run is consulted, so two deep spines asked alternately still rescan.
///
/// Advisory: a lookup it cannot answer falls back to the scan, which then records the run.
#[derive(Clone, Copy, Debug)]
struct CloseRun {
    /// The open parenthesis of the run's leaf.
    leaf: usize,
    /// The lowest close in the run that has a closer byte in the text: `leaf + 1` when the leaf
    /// is an empty container (its own closer), `leaf + 2` when it is a scalar.
    first: usize,
    /// The highest close known to be in the run: every bit in `leaf + 1..=hi` is a close.
    hi: usize,
    /// The close the run last answered, in `first..=hi`.
    at: usize,
    /// One past the closer of `at`.
    end: usize,
}

/// How many runs [`JsonIndex::close_run_end`] keeps. A pre-order walk keeps one per comb level
/// it is inside (a spine whose earlier siblings have spines of their own); past this the newest
/// replaces the innermost, which only costs a rescan.
const CLOSE_RUN_CAPACITY: usize = 32;

#[cfg(test)]
std::thread_local! {
    /// How many times [`JsonCursor::container_end_bp`] scanned closers from a leaf instead of
    /// answering from a recorded run (#5869), for the test that pins the walk linear.
    static CLOSE_RUN_SCANS: Cell<usize> = const { Cell::new(0) };
}

/// Whether `b` closes a container, as [`JsonCursor::container_end_bp`] counts closers.
#[inline]
fn is_closer(b: u8) -> bool {
    matches!(b, b']' | b'}')
}

/// Build cumulative popcount index for IB.
/// Returns a vector where entry i = total 1-bits in words [0, i).
///
/// The `u32` accumulator is safe because every constructor holds the set bits
/// to `u32::MAX` ([`JsonIndex::MAX_COUNT`], #188, #7537): a text of up to
/// `u32::MAX` bytes cannot have more, and a longer one is counted first.
/// Widening to `u64` would double a hot per-word array (~6.25% of input) for
/// inputs the index cannot represent anyway.
fn build_ib_rank(words: &[u64]) -> Vec<u32> {
    let mut rank = Vec::with_capacity(words.len() + 1);
    fill_ib_rank(&mut rank, words);
    rank
}

/// [`build_ib_rank`] into `rank`'s existing buffer, which is cleared first.
#[inline]
fn fill_ib_rank(rank: &mut Vec<u32>, words: &[u64]) {
    rank.clear();
    rank.reserve(words.len() + 1);
    let mut cumulative: u32 = 0;
    rank.push(0); // rank[0] = 0 (no words before word 0)
    for &word in words {
        cumulative += word.count_ones();
        rank.push(cumulative);
    }
}

/// Precompute `floor((words << 16) / ones)` so [`JsonIndex::seed_word`]
/// extrapolates with a single integer multiply-shift instead of a 64-bit
/// division on every non-adjacent `ib_select1_sequential` call.
///
/// Tiny documents (`words <= 4`, <= 256 bytes, e.g. NDJSON records) skip the
/// division entirely: same-word/next-word checks and a 1-2 probe gallop from
/// word 0 already cover the whole index without paying a divide per record.
#[inline]
fn compute_words_per_one_fp(words: usize, ib_rank: &[u32]) -> u32 {
    if words <= 4 {
        return 0;
    }
    let ones = *ib_rank.last().unwrap_or(&0);
    if ones == 0 {
        return 0;
    }
    let w = words as u64;
    if w < (1u64 << 48) {
        ((w << 16) / u64::from(ones)).min(u64::from(u32::MAX)) as u32
    } else {
        (((words as u128) << 16) / u128::from(ones)).min(u128::from(u32::MAX)) as u32
    }
}

/// Whether `words` has more set bits than [`JsonIndex::MAX_COUNT`] (#7537): counted in `u64`, for a
/// text longer than `u32::MAX` bytes, before [`build_ib_rank`] counts them in `u32`.
fn ones_exceed_max_count(words: &[u64]) -> bool {
    let ones: u64 = words.iter().map(|w| u64::from(w.count_ones())).sum();
    ones > JsonIndex::MAX_COUNT as u64
}

/// [`LineIndex::to_line_column`](crate::text::LineIndex::to_line_column) by a scan of `text`, for a
/// text longer than a line index holds (#7537): the same line starts (one after every line break
/// that has text after it) and the same answer for an offset past the end.
fn scan_line_column(text: &[u8], offset: usize) -> (usize, usize) {
    let (mut line, mut start, mut at) = (1, 0, 0);
    while at < offset.min(text.len()) {
        let width = crate::text::line_break::line_break_len(text, at);
        if width == 0 {
            at += 1;
            continue;
        }
        at += width;
        if at <= offset && at < text.len() {
            line += 1;
            start = at;
        }
    }
    (line, offset - start + 1)
}

/// [`LineIndex::to_offset`](crate::text::LineIndex::to_offset) by a scan of `text`, as
/// [`scan_line_column`] is for its sibling (#7537).
fn scan_offset(text: &[u8], line: usize, column: usize) -> Option<usize> {
    if column == 0 || line == 0 {
        return None;
    }
    let (mut current, mut at) = (1, 0);
    while current < line {
        if at >= text.len() {
            return None;
        }
        let width = crate::text::line_break::line_break_len(text, at);
        if width == 0 {
            at += 1;
            continue;
        }
        at += width;
        if at >= text.len() {
            return None;
        }
        current += 1;
    }
    let offset = at + column - 1;
    (offset < text.len()).then_some(offset)
}

/// The three heap buffers of a scalar bridge index (#4217): interest bits,
/// their rank, and the leaf's balanced-parentheses word. Their contents are
/// scratch -- [`JsonIndex::build_reindex_scalar_from`] overwrites all of
/// them -- so a retired index's buffers can build the next one without
/// touching the allocator.
#[derive(Default)]
pub(crate) struct ScalarIndexParts {
    ib: Vec<u64>,
    ib_rank: Vec<u32>,
    bp_words: Vec<u64>,
}

impl ScalarIndexParts {
    /// Whether keeping these buffers around is cheap: the index they last
    /// held was that of a token of 1 KiB or less, so a free list of them never
    /// pins a big one. Judged by what they held, not by capacity, which
    /// amortized growth rounds past any fixed limit.
    #[must_use]
    pub(crate) fn is_small(&self) -> bool {
        self.ib.len() <= 16 && self.ib_rank.len() <= 17
    }
}

/// [`JsonIndex::build`]'s refusal of a text of `len` bytes whose counts pass
/// [`JsonIndex::MAX_COUNT`], out of the way of the build it guards.
#[cold]
#[inline(never)]
fn count_ceiling_panic(len: usize) -> ! {
    panic!(
        "JsonIndex holds at most u32::MAX (4294967295) interest bits and balanced parentheses; a \
         text of {len} bytes has more (#188, #7537)"
    )
}

impl JsonIndex<Vec<u64>> {
    /// The longest text, in bytes, every index holds whatever it contains: `u32::MAX`, just under
    /// 4 GiB (#188). A longer text is held when its counts are within [`Self::MAX_COUNT`]
    /// ([`try_build`](Self::try_build), #7537).
    pub const MAX_TEXT_LEN: usize = u32::MAX as usize;

    /// The most interest bits, and the most balanced-parentheses bits, an index holds: its rank
    /// directories count both as `u32` (#188). A text of up to [`Self::MAX_TEXT_LEN`] bytes is
    /// always within it. A longer one is within it unless it holds more than `u32::MAX / 2`
    /// values, keys included, since each value has one interest bit and two parentheses: a text
    /// of two bytes a value (`[0,0,...]`) passes that at 4 GiB (#7537).
    pub const MAX_COUNT: usize = u32::MAX as usize;

    /// Whether [`build`](Self::build) accepts every text of `len` bytes, rather than panicking.
    ///
    /// A longer text may still be held: [`try_build`](Self::try_build) says (#7537).
    #[must_use]
    pub const fn can_index(len: usize) -> bool {
        len <= Self::MAX_TEXT_LEN
    }

    /// [`build`](Self::build), or `None` for a text whose interest bits or balanced parentheses
    /// pass [`Self::MAX_COUNT`] (#7537). Only a text of more than [`Self::MAX_TEXT_LEN`] bytes
    /// can, and only such a text pays for the count, after the scan.
    ///
    /// A caller that indexes every document asks [`can_index`](Self::can_index) first and calls
    /// [`build`](Self::build) when it holds: `build` writes the index where its caller keeps it,
    /// and passing every index back through an `Option` cost about 170 instructions a document
    /// (`memcpy` of the index), 1-2% of a record-by-record NDJSON run.
    #[must_use]
    pub fn try_build(json: &[u8]) -> Option<Self> {
        let mut over = false;
        let index = Self::build_counted(json, Some(&mut over));
        (!over).then_some(index)
    }

    /// Build a JSON index from JSON text.
    ///
    /// This parses the JSON to build the interest bits (IB) and balanced
    /// parentheses (BP) index structures, plus newline positions for
    /// fast line/column lookup.
    ///
    /// On supported platforms (aarch64, x86_64), this automatically uses
    /// SIMD-accelerated indexing for better performance.
    ///
    /// # Panics
    ///
    /// Panics if the input's interest bits or balanced parentheses pass
    /// [`Self::MAX_COUNT`]: the rank directories store cumulative counts as
    /// `u32` (#188). Only an input of more than `u32::MAX` bytes (4 GiB) can
    /// (#7537); [`try_build`](Self::try_build) answers `None` for one instead.
    #[inline]
    pub fn build(json: &[u8]) -> Self {
        Self::build_counted(json, None)
    }

    /// The one body of [`build`](Self::build) and [`try_build`](Self::try_build) (#7537): the
    /// index of `json`, or, for a text whose counts pass [`Self::MAX_COUNT`], `build`'s panic when
    /// `over` is `None` and an empty index with `over` set otherwise.
    ///
    /// Out of line, so the scan and the rank directory are inlined into this one body as they
    /// were into `build` before `try_build` existed: two bodies made LLVM stop inlining the
    /// scanner's dispatch into either, about 33 instructions a document (+0.25-0.45% `Ir` on
    /// record-by-record NDJSON).
    #[inline(never)]
    fn build_counted(json: &[u8], over: Option<&mut bool>) -> Self {
        let ib_len = json.len();

        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        let (ib_words, bp_words, ib_rank, bp_bit_count, exceeds_ceiling) = {
            let built = crate::json::simd::build_semi_index_standard_with_rank(json);
            let total_opens = built.total_opens;
            // In Standard Cursor, IB is identically BP-open on every byte (`ib_ones == bp_ones`),
            // so `bp_bit_count == 2 * total_opens` with no extra popcount pass over `bp` or `ib`.
            let exceeds = !Self::can_index(ib_len)
                && (total_opens > (Self::MAX_COUNT / 2) as u64
                    || total_opens > Self::MAX_COUNT as u64);
            let bp_bit_count = (total_opens.saturating_mul(2)) as usize;
            let mut bp_words = built.semi.bp;
            if !exceeds {
                let needed_words = bp_bit_count.div_ceil(64);
                if bp_words.len() < needed_words {
                    bp_words.resize(needed_words, 0);
                }
            }
            (
                built.semi.ib,
                bp_words,
                built.ib_rank,
                bp_bit_count,
                exceeds,
            )
        };

        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        let (ib_words, bp_words, ib_rank, bp_bit_count, exceeds_ceiling) = {
            let semi = crate::json::standard::build_semi_index(json);
            // Two bits per open; a malformed document short of closes gets them
            // as zero words (#7482).
            let mut bp_words = semi.bp;
            let bp_bit_count = bp_len_supplying_missing_closes(&mut bp_words);
            // Never for a text `can_index` holds, so only a longer one pays for the count.
            let exceeds = !Self::can_index(ib_len)
                && (bp_bit_count > Self::MAX_COUNT || ones_exceed_max_count(&semi.ib));
            let ib_rank = if exceeds {
                Vec::new()
            } else {
                build_ib_rank(&semi.ib)
            };
            (semi.ib, bp_words, ib_rank, bp_bit_count, exceeds)
        };

        if exceeds_ceiling {
            let Some(over) = over else {
                count_ceiling_panic(json.len())
            };
            *over = true;
            return Self {
                ib: Vec::new(),
                ib_len: 0,
                ib_rank: alloc::vec![0],
                bp: BalancedParens::new(Vec::new(), 0),
                lines: OnceCell::new(),
                seq_hint: Cell::new(SeqHint::NONE),
                close_runs: RefCell::new(Vec::new()),
                bridge_tokens: false,
                words_per_one_fp: 0,
                jq_depth_fault: OnceCell::new(),
                copied_merges: Box::default(),
                json_merges: Box::default(),
                key_notes: None,
            };
        }

        let words_per_one_fp = compute_words_per_one_fp(ib_words.len(), &ib_rank);

        Self {
            ib: ib_words,
            ib_len,
            ib_rank,
            bp: BalancedParens::new(bp_words, bp_bit_count),
            lines: OnceCell::new(),
            seq_hint: Cell::new(SeqHint::NONE),
            close_runs: RefCell::new(Vec::new()),
            bridge_tokens: false,
            words_per_one_fp,
            jq_depth_fault: OnceCell::new(),
            copied_merges: Box::default(),
            json_merges: Box::default(),
            key_notes: None,
        }
    }

    /// [`build`](Self::build) for text the jq reindex bridge wrote
    /// (`OwnedValue::to_json_for_reindex`/`to_json_input_bridge`), whose
    /// number tokens stand for NaN, ±Infinity and computed floats. Only a
    /// number read through an index built here decodes those tokens
    /// ([`JsonNumber::bridge_value`]); the same bytes in a user document are
    /// an ordinary malformed span (#3034).
    ///
    /// Not for user input. Reach it through `OwnedValue::reindexed` /
    /// `OwnedValue::input_bridge_doc`, which pair the text with its index so
    /// the flag cannot be forgotten.
    #[doc(hidden)]
    pub fn build_reindex(json: &[u8]) -> Self {
        let mut index = Self::build(json);
        index.bridge_tokens = true;
        index
    }

    /// [`build_reindex`](Self::build_reindex), or `None` where
    /// [`try_build`](Self::try_build) is (#7537).
    #[doc(hidden)]
    #[must_use]
    pub fn try_build_reindex(json: &[u8]) -> Option<Self> {
        let mut index = Self::try_build(json)?;
        index.bridge_tokens = true;
        Some(index)
    }

    /// [`build_reindex`](Self::build_reindex) for bridge text that is exactly
    /// one scalar token starting at offset 0 (#4154): what an
    /// `OwnedValue::reindexed` over a non-container root writes.
    ///
    /// The index of such text depends only on its length -- one interest bit
    /// at offset 0 and one leaf pair of balanced parentheses -- so it is
    /// written directly instead of running the scanner, whose temporaries and
    /// directory build dominate the cost of indexing a single token. A
    /// differential test pins the result to `build_reindex`'s on every scalar
    /// spelling the bridge writes.
    ///
    /// `len` must be the byte length of that one-token text. Anything else
    /// (a container, leading whitespace, an empty text) yields an index that
    /// does not describe it: memory-safe, but wrong. Reach it through
    /// `OwnedValue::reindexed`, which only calls it for a scalar root.
    #[doc(hidden)]
    pub fn build_reindex_scalar(len: usize) -> Self {
        Self::build_reindex_scalar_from(len, ScalarIndexParts::default())
    }

    /// [`build_reindex_scalar`](Self::build_reindex_scalar) written into
    /// `parts`' buffers (#4217), which are cleared and refilled -- their old
    /// contents never reach the result. With buffers from
    /// [`take_scalar_parts`](Self::take_scalar_parts) this makes no
    /// allocator call once they are large enough, which a token of 64 bytes
    /// or fewer always is after the first.
    ///
    /// Same contract as `build_reindex_scalar` for `len`.
    ///
    /// Any `len` is held: the index has one interest bit and one pair of
    /// parentheses whatever the token's length (#7537).
    pub(crate) fn build_reindex_scalar_from(len: usize, parts: ScalarIndexParts) -> Self {
        let ScalarIndexParts {
            mut ib,
            mut ib_rank,
            bp_words,
        } = parts;
        ib.clear();
        ib.resize(len.div_ceil(64), 0);
        if let Some(first) = ib.first_mut() {
            *first = 1;
        }
        fill_ib_rank(&mut ib_rank, &ib);
        let words_per_one_fp = compute_words_per_one_fp(ib.len(), &ib_rank);
        Self {
            ib,
            ib_len: len,
            ib_rank,
            bp: BalancedParens::leaf_in(bp_words),
            lines: OnceCell::new(),
            seq_hint: Cell::new(SeqHint::NONE),
            close_runs: RefCell::new(Vec::new()),
            bridge_tokens: true,
            words_per_one_fp,
            jq_depth_fault: OnceCell::new(),
            copied_merges: Box::default(),
            json_merges: Box::default(),
            key_notes: None,
        }
    }

    /// Record sorted `{` byte offsets whose source `ObjectMap` carried `copied_merge == true`
    /// across the JSON re-index bridge (#8766).
    pub(crate) fn set_copied_merges(&mut self, offsets: Vec<usize>) {
        if !offsets.is_empty() {
            self.copied_merges = offsets.into_boxed_slice();
        }
    }

    pub(crate) fn set_json_merges(&mut self, merges: Vec<(usize, crate::jq::JsonMergeView)>) {
        if !merges.is_empty() {
            self.json_merges = merges.into_boxed_slice();
        }
    }

    /// Record the noted keys of a reindex-bridge text (#6547).
    pub(crate) fn set_key_notes(&mut self, notes: BridgedKeyNotes) {
        debug_assert!(notes.runs.iter().all(|run| run.first <= run.last));
        debug_assert!(notes.runs.windows(2).all(|two| two[0].last < two[1].first));
        if !notes.runs.is_empty() {
            self.key_notes = Some(Box::new(notes));
        }
    }

    /// Take this index's buffers for the next
    /// [`build_reindex_scalar_from`](Self::build_reindex_scalar_from),
    /// leaving `self` empty (#4217). Only for an index that call (or
    /// `build_reindex_scalar`) built: it is the retired scalar document's
    /// last act, and `self` must be dropped afterwards, never read.
    pub(crate) fn take_scalar_parts(&mut self) -> ScalarIndexParts {
        self.ib_len = 0;
        self.close_runs.get_mut().clear();
        ScalarIndexParts {
            ib: core::mem::take(&mut self.ib),
            ib_rank: core::mem::take(&mut self.ib_rank),
            bp_words: self.bp.take_words(),
        }
    }
}

impl<W: AsRef<[u64]>> JsonIndex<W> {
    /// Create a JSON index from pre-existing IB and BP data.
    ///
    /// This is useful for loading serialized index data, e.g., from mmap.
    /// Line/column lookup works as usual: the line index is derived from the
    /// text on first use, not from the serialized parts.
    ///
    /// # Arguments
    ///
    /// * `ib` - Interest bits data
    /// * `ib_len` - Number of valid bits in IB (typically == JSON text length)
    /// * `bp` - Balanced parentheses data
    /// * `bp_len` - Number of valid bits in BP
    ///
    /// # Panics
    ///
    /// Panics if `ib` has more than `u32::MAX` set bits (#188, #7537): the IB
    /// rank directory stores cumulative counts as `u32`. Only an `ib_len` past
    /// `u32::MAX` can. (`BalancedParens` asserts its own ceiling on `bp_len`.)
    pub fn from_parts(ib: W, ib_len: usize, bp: W, bp_len: usize) -> Self {
        assert!(
            JsonIndex::can_index(ib_len) || !ones_exceed_max_count(ib.as_ref()),
            "JsonIndex holds at most u32::MAX (4294967295) interest bits; {ib_len} bits have more \
             (#188, #7537)"
        );
        // Build cumulative popcount index for IB
        let ib_rank = build_ib_rank(ib.as_ref());

        let words_per_one_fp = compute_words_per_one_fp(ib.as_ref().len(), &ib_rank);

        Self {
            ib,
            ib_len,
            ib_rank,
            bp: BalancedParens::from_words(bp, bp_len),
            lines: OnceCell::new(),
            seq_hint: Cell::new(SeqHint::NONE),
            close_runs: RefCell::new(Vec::new()),
            bridge_tokens: false,
            words_per_one_fp,
            jq_depth_fault: OnceCell::new(),
            copied_merges: Box::default(),
            json_merges: Box::default(),
            key_notes: None,
        }
    }

    /// Whether the `{` at byte `offset` in this reindex-bridge index came from an `ObjectMap`
    /// with `copied_merge == true` (#8766).
    #[inline]
    pub(crate) fn has_copied_merge_at(&self, offset: usize) -> bool {
        !self.copied_merges.is_empty() && self.copied_merges.binary_search(&offset).is_ok()
    }

    /// Get a reference to the interest bits words.
    #[inline]
    pub fn ib(&self) -> &[u64] {
        self.ib.as_ref()
    }

    /// Get the number of valid bits in IB.
    #[inline]
    pub fn ib_len(&self) -> usize {
        self.ib_len
    }

    /// Get a reference to the balanced parentheses.
    #[inline]
    pub fn bp(&self) -> &BalancedParens<W> {
        &self.bp
    }

    /// Whether this index was built over the jq reindex bridge's own text
    /// ([`build_reindex`](Self::build_reindex)): a value the evaluator wrote out, not a text a
    /// caller handed it (#3034, #8330).
    #[inline]
    pub(crate) fn is_reindex(&self) -> bool {
        self.bridge_tokens
    }

    /// The cell holding jq's parse-depth verdict on this index's text (#8330); see the field.
    #[inline]
    pub(crate) fn jq_depth_fault_cell(&self) -> &OnceCell<Option<(Box<str>, usize)>> {
        &self.jq_depth_fault
    }

    /// One past the closer of the close parenthesis `close`, from a run a previous
    /// [`JsonCursor::container_end_bp`] recorded (#5869), or `None` when no recorded run holds
    /// it. `text` is the text this index was built from.
    ///
    /// Runs entirely before `close` are dropped as they are met: a pre-order walk that has moved
    /// past a run never asks it again. A run that ends just before `close` is extended when the
    /// bits between are all closes.
    fn close_run_end(&self, close: usize, text: &[u8]) -> Option<usize> {
        let mut runs = self.close_runs.borrow_mut();
        loop {
            let run = runs.last_mut()?;
            if close <= run.leaf {
                return None;
            }
            if close > run.hi {
                // Every bit in `hi + 1..=close` is a close iff no open parenthesis lies there.
                let all_closes = match last_open_before(self.bp.words(), close + 1) {
                    Some(open) => open <= run.hi,
                    None => true,
                };
                if !all_closes {
                    runs.pop();
                    continue;
                }
                run.hi = close;
            }
            if close < run.first {
                return None;
            }
            let mut end = run.end;
            for _ in close..run.at {
                // The closer of the close before: the last closer byte before this one.
                let mut q = end.checked_sub(1)?;
                loop {
                    q = q.checked_sub(1)?;
                    if is_closer(*text.get(q)?) {
                        break;
                    }
                }
                end = q + 1;
            }
            for _ in run.at..close {
                // The closer of the close after: the first closer byte after this one.
                let mut i = end;
                while !is_closer(*text.get(i)?) {
                    i += 1;
                }
                end = i + 1;
            }
            run.at = close;
            run.end = end;
            return Some(end);
        }
    }

    /// Record a run [`JsonCursor::container_end_bp`] scanned, for [`close_run_end`](Self::close_run_end).
    fn record_close_run(&self, run: CloseRun) {
        let mut runs = self.close_runs.borrow_mut();
        if runs.len() == CLOSE_RUN_CAPACITY {
            runs.pop();
        }
        runs.push(run);
    }

    /// Convert byte offset to 1-indexed line and column.
    ///
    /// Returns (line, column) where both are 1-indexed.
    /// Useful for error reporting and position-based navigation.
    ///
    /// `text` must be the JSON text the index was built from; the line index
    /// is derived from it on first use and cached (#228).
    ///
    /// # Performance
    ///
    /// O(log lines) via [`LineIndex`](crate::text::LineIndex), plus a one-off
    /// O(n) scan the first time either this or [`Self::to_offset`] is called.
    ///
    /// A text longer than [`LineIndex`](crate::text::LineIndex) holds (4 GiB or more) is scanned
    /// on each call instead (#7537).
    #[inline]
    pub fn to_line_column(&self, offset: usize, text: &[u8]) -> (usize, usize) {
        if !JsonIndex::can_index(text.len()) {
            return scan_line_column(text, offset);
        }
        self.ensure_lines(text).to_line_column(offset)
    }

    /// Convert 1-indexed line and column to byte offset.
    ///
    /// Column is 1-indexed byte offset within the line.
    /// Returns `None` if line/column is 0 or if the position is out of bounds.
    ///
    /// `text` must be the JSON text the index was built from; the line index
    /// is derived from it on first use and cached (#228).
    ///
    /// A text of 4 GiB or more is scanned on each call, as for [`Self::to_line_column`] (#7537).
    #[inline]
    pub fn to_offset(&self, line: usize, column: usize, text: &[u8]) -> Option<usize> {
        if !JsonIndex::can_index(text.len()) {
            return scan_offset(text, line, column);
        }
        self.ensure_lines(text).to_offset(line, column)
    }

    /// Get the line index, building it lazily on first use.
    ///
    /// The first caller's `text` wins for the lifetime of the index, so a
    /// later call with different text silently reads the first one's line
    /// map. The debug assertion catches the cheap half of that mistake.
    #[inline]
    fn ensure_lines(&self, text: &[u8]) -> &crate::text::LineIndex {
        let lines = self
            .lines
            .get_or_init(|| crate::text::LineIndex::build(text));

        debug_assert_eq!(
            lines.text_len(),
            text.len(),
            "line index was built from different text ({} bytes) than this call passed ({} bytes)",
            lines.text_len(),
            text.len()
        );

        lines
    }

    /// Create a cursor at the root of the JSON document.
    ///
    /// # Arguments
    ///
    /// * `text` - The original JSON text (must match the text used to build the index)
    #[inline]
    pub fn root<'a>(&'a self, text: &'a [u8]) -> JsonCursor<'a, W> {
        JsonCursor {
            text,
            index: self,
            bp_pos: 0,
        }
    }

    /// Perform select1 with a hint for the starting word index.
    ///
    /// Uses exponential search (galloping) from the hint, which is optimal for
    /// sequential access patterns. When iterating through elements, the next
    /// select is typically near the previous one, so starting from the hint
    /// gives O(log d) where d is the distance, instead of O(log n).
    ///
    /// # Performance
    ///
    /// - **Sequential access**: O(log d) where d = distance from hint (~3.3x faster)
    /// - **Random access**: O(log n) with ~37% overhead vs pure binary search
    ///
    /// For random access patterns (e.g., `.[42]`), prefer [`Self::ib_select1`].
    #[inline]
    pub fn ib_select1_from(&self, k: usize, hint: usize) -> Option<usize> {
        let (result, _probes) = crate::util::gallop::select1_from(
            self.ib.as_ref(),
            &self.ib_rank,
            self.ib_len,
            k,
            hint,
        )?;
        #[cfg(any(feature = "select-stats", test))]
        crate::util::select_stats::record(
            crate::util::select_stats::Site::JsonIbSelectFrom,
            _probes,
        );
        Some(result)
    }

    /// [`ib_select1_from`](Self::ib_select1_from) seeded from the previous
    /// call through this method (#2168).
    ///
    /// `ib_select1_from` needs a starting word. The seed this method replaced
    /// was the fixed estimate `k / 8`, which assumes eight interest bits per
    /// 64-byte word; real documents drift from that (a node-dense array of
    /// short numbers has ~12, one of long strings far fewer), and once the
    /// estimate is `d` words off every lookup pays an O(log d) gallop before
    /// it can bisect -- `docs/optimizations/select-scan.md` had already
    /// measured that at ~17 probes per call on the real-workload corpus.
    ///
    /// The seed is now extrapolated from the last answer at the document's
    /// own density: `last_word + (k - last_rank) * words / ones`, in either
    /// direction, or `k * words / ones` when nothing has been asked yet. For
    /// a document-order walk (`JsonCursor::text_position` from `to_owned`,
    /// the #1755/#1953 validity walk, streaming output, `.[]` iteration) the
    /// next rank is one or two above the last, so the seed is the answer's
    /// own word or the one after it and the gallop is O(1) amortized. A
    /// backward ask -- the value after its key in `find_cursor`, a `parent`
    /// step, a root ask from `key` between two elements -- extrapolates the
    /// same way, which is why this is not forward-only: a forward-only draft
    /// fell back to `k / 8` on every backward ask and measured the common
    /// `.users[] | .name` shape at ~23 probes for each of its two backward
    /// asks per element (review of PR #2578). Random access after a
    /// sequential run lands near the true word for any document whose
    /// density is roughly uniform, which is a strictly better fallback than
    /// `k / 8` for the same reason.
    ///
    /// An exact repeat (`k == last_rank`) answers from the cache without
    /// probing at all, the way YAML's `AdvancePositions` `last_ib_arg` fast
    /// path does; `DocumentCursor` callers routinely ask the same node twice
    /// (`text_position()` then `value()`).
    ///
    /// Cost is a function of how far the seed is from the true word, not a
    /// constant: `1 + ~2 log2(gap)` probes. Consecutive interest bits within
    /// a few words of each other (any document of short scalars) cost 3;
    /// a document of 64 KB strings, where consecutive bits are ~1000 words
    /// apart, costs ~20 -- still below the ~33 the fixed estimate needs
    /// there, because the extrapolation absorbs the density.
    #[inline]
    pub fn ib_select1_sequential(&self, k: usize) -> Option<usize> {
        let last = self.seq_hint.get();
        if last.rank != u32::MAX {
            if k == last.rank as usize {
                // Fits: it is a position in the text, which `usize` holds.
                return Some(last.pos as usize);
            }
            // Fast path for sequential walks: consecutive JSON tokens almost
            // always live in `last_word` or `last_word + 1`. Checking those two
            // words directly bypasses `seed_word` and `gallop::select1_from`.
            let ib = self.ib.as_ref();
            let last_word = (last.pos / 64) as usize;
            if let Ok(k32) = u32::try_from(k) {
                if last_word < ib.len() {
                    // Direct bit-mask fast path for consecutive tokens (`delta == 1` or `2`):
                    // avoids `ib_rank` memory loads and `select_in_word` entirely.
                    let delta = k.wrapping_sub(last.rank as usize);
                    if delta == 1 {
                        let bit = (last.pos & 63) as u32;
                        if bit < 63 {
                            let after = ib[last_word] & (!0u64 << (bit + 1));
                            if after != 0 {
                                #[cfg(any(feature = "select-stats", test))]
                                crate::util::select_stats::record(
                                    crate::util::select_stats::Site::JsonIbSelectFrom,
                                    1,
                                );
                                let pos = last_word * 64 + after.trailing_zeros() as usize;
                                if pos < self.ib_len {
                                    self.seq_hint.set(SeqHint {
                                        rank: k32,
                                        pos: pos as u64,
                                    });
                                    return Some(pos);
                                }
                                return None;
                            }
                        }
                        let next_word = last_word + 1;
                        if next_word < ib.len() {
                            let nw = ib[next_word];
                            if nw != 0 {
                                #[cfg(any(feature = "select-stats", test))]
                                crate::util::select_stats::record(
                                    crate::util::select_stats::Site::JsonIbSelectFrom,
                                    2,
                                );
                                let pos = next_word * 64 + nw.trailing_zeros() as usize;
                                if pos < self.ib_len {
                                    self.seq_hint.set(SeqHint {
                                        rank: k32,
                                        pos: pos as u64,
                                    });
                                    return Some(pos);
                                }
                                return None;
                            }
                        }
                    } else if delta == 2 {
                        let bit = (last.pos & 63) as u32;
                        if bit < 63 {
                            let after = ib[last_word] & (!0u64 << (bit + 1));
                            let after2 = after & after.wrapping_sub(1);
                            if after2 != 0 {
                                #[cfg(any(feature = "select-stats", test))]
                                crate::util::select_stats::record(
                                    crate::util::select_stats::Site::JsonIbSelectFrom,
                                    1,
                                );
                                let pos = last_word * 64 + after2.trailing_zeros() as usize;
                                if pos < self.ib_len {
                                    self.seq_hint.set(SeqHint {
                                        rank: k32,
                                        pos: pos as u64,
                                    });
                                    return Some(pos);
                                }
                                return None;
                            }
                        }
                    }

                    let lo_rank = self.ib_rank[last_word];
                    let hi_rank = self.ib_rank[last_word + 1];
                    if k32 >= lo_rank && k32 < hi_rank {
                        #[cfg(any(feature = "select-stats", test))]
                        crate::util::select_stats::record(
                            crate::util::select_stats::Site::JsonIbSelectFrom,
                            1,
                        );
                        let bit_pos =
                            crate::util::broadword::select_in_word(ib[last_word], k32 - lo_rank)
                                as usize;
                        let pos = last_word * 64 + bit_pos;
                        if pos < self.ib_len {
                            self.seq_hint.set(SeqHint {
                                rank: k32,
                                pos: pos as u64,
                            });
                            return Some(pos);
                        }
                        return None;
                    }
                    let next_word = last_word + 1;
                    if k32 >= hi_rank && next_word < ib.len() && k32 < self.ib_rank[next_word + 1] {
                        #[cfg(any(feature = "select-stats", test))]
                        crate::util::select_stats::record(
                            crate::util::select_stats::Site::JsonIbSelectFrom,
                            2,
                        );
                        let bit_pos =
                            crate::util::broadword::select_in_word(ib[next_word], k32 - hi_rank)
                                as usize;
                        let pos = next_word * 64 + bit_pos;
                        if pos < self.ib_len {
                            self.seq_hint.set(SeqHint {
                                rank: k32,
                                pos: pos as u64,
                            });
                            return Some(pos);
                        }
                        return None;
                    }
                }
            }
        }
        let hint = self.seed_word(k, last);
        let result = self.ib_select1_from(k, hint);
        if let Some(pos) = result {
            // The rank fits: a `Some` means `k < ones`, and every
            // constructor holds the ones to `u32::MAX` (#188, #7537).
            self.seq_hint.set(SeqHint {
                rank: k as u32,
                pos: pos as u64,
            });
        }
        result
    }

    /// The starting word for [`ib_select1_sequential`](Self::ib_select1_sequential):
    /// the last answer's word, moved by the rank delta at the document's
    /// mean bits-per-word, or the delta from rank 0 when there is no last
    /// answer. Always in `0..words`, which `ib_select1_from` requires.
    #[inline]
    fn seed_word(&self, k: usize, last: SeqHint) -> usize {
        let words = self.ib.as_ref().len();
        if words == 0 || self.words_per_one_fp == 0 {
            return 0;
        }
        let (from_rank, from_word) = if last.rank == u32::MAX {
            (0i64, 0i64)
        } else {
            (i64::from(last.rank), (last.pos / 64) as i64)
        };
        let delta = k as i64 - from_rank;
        let step = (delta.saturating_mul(i64::from(self.words_per_one_fp))) >> 16;
        (from_word + step).clamp(0, words as i64 - 1) as usize
    }

    /// Perform select1 on the IB using pure binary search.
    ///
    /// This is optimal for random access patterns (e.g., `.[42]`, slicing).
    /// For sequential access (e.g., `.[]` iteration), use [`Self::ib_select1_from`]
    /// with a hint for O(log d) instead of O(log n) performance.
    ///
    /// Returns the position of the k-th 1-bit (0-indexed).
    ///
    /// # Performance
    ///
    /// - **Random access**: O(log n) - optimal for indexed lookups
    /// - **Sequential access**: Use `ib_select1_from` instead for ~3.3x speedup
    #[inline]
    pub fn ib_select1(&self, k: usize) -> Option<usize> {
        let words = self.ib.as_ref();
        if words.is_empty() {
            return None;
        }

        let k32 = k as u32;
        let n = words.len();

        // Binary search over all words
        let mut lo = 0usize;
        let mut hi = n;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.ib_rank[mid + 1] <= k32 {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }

        if lo >= n {
            return None;
        }

        // Now lo is the word index, and ib_rank[lo] is count before this word
        let remaining = k - self.ib_rank[lo] as usize;
        let word = words[lo];
        let bit_pos = select_in_word(word, remaining as u32) as usize;
        let result = lo * 64 + bit_pos;

        if result < self.ib_len {
            Some(result)
        } else {
            None
        }
    }

    /// Perform rank1 on the IB (count 1-bits in [0, pos)).
    ///
    /// Uses cumulative popcount index for O(1) performance.
    pub fn ib_rank1(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }

        let words = self.ib.as_ref();
        let word_idx = pos / 64;
        let bit_idx = pos % 64;

        // Use cumulative index for full words
        let mut count = self.ib_rank[word_idx.min(words.len())] as usize;

        // Add partial word
        if word_idx < words.len() && bit_idx > 0 {
            let mask = (1u64 << bit_idx) - 1;
            count += (words[word_idx] & mask).count_ones() as usize;
        }

        count
    }
}

/// The balanced-parentheses length of a standard semi-index, two bits per open,
/// with `bp_words` extended to hold every one of them (#7482).
///
/// The scanners record no length, so it is derived as `2 * opens`: the exact
/// length of a balanced document. A malformed one can be short of closes
/// (`{"a":[[[1,"b":2}` leaves two arrays open at end of input), and the
/// missing closes are then the zero bits after the last bit written. While
/// they fit in the last word nothing more is needed; a deficit that crossed a
/// word boundary left `len` past the last stored word, and navigation
/// (`is_open` under `next_sibling`) indexed out of bounds. Zero words appended
/// here supply those closes, so `len <= 64 * words` holds for every input:
/// `is_open`, and the sibling and child walks through it, read `words[p / 64]`
/// for any `p < len` (`find_close` and `rank1` tolerate a shorter slice,
/// #3140). A balanced document already holds all its bits and is not touched.
/// (A surplus of closes is the other malformed shape: those past `len` are
/// simply not part of the sequence.)
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
fn bp_len_supplying_missing_closes(bp_words: &mut Vec<u64>) -> usize {
    let total_ones: usize = bp_words.iter().map(|w| w.count_ones() as usize).sum();
    let len = total_ones * 2;
    let needed_words = len.div_ceil(64);
    if bp_words.len() < needed_words {
        bp_words.resize(needed_words, 0);
    }
    len
}

// ============================================================================
// JsonCursor: Position in the JSON structure
// ============================================================================

/// A cursor pointing to a position in the JSON structure.
///
/// Cursors are lightweight (just a position integer) and cheap to copy.
/// Navigation methods return new cursors without mutation.
#[derive(Debug)]
pub struct JsonCursor<'a, W = Vec<u64>> {
    /// The original JSON text
    text: &'a [u8],
    /// Reference to the index
    index: &'a JsonIndex<W>,
    /// Position in the BP vector (0 = root)
    bp_pos: usize,
}

// Manual Clone/Copy impl since W is only used through a reference
impl<W> Clone for JsonCursor<'_, W> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<W> Copy for JsonCursor<'_, W> {}

impl<'a, W: AsRef<[u64]>> JsonCursor<'a, W> {
    /// Create a cursor at a specific BP position.
    ///
    /// This is useful for constructing cursors when you know the BP position
    /// directly, such as when walking up the tree using `parent()`.
    #[inline]
    pub fn from_bp_position(index: &'a JsonIndex<W>, text: &'a [u8], bp_pos: usize) -> Self {
        Self {
            text,
            index,
            bp_pos,
        }
    }

    /// Get the position in the BP vector.
    #[inline]
    pub fn bp_position(&self) -> usize {
        self.bp_pos
    }

    /// The document text this cursor navigates.
    ///
    /// With [`index`](Self::index) and [`bp_position`](Self::bp_position)
    /// this is the full input to [`from_bp_position`](Self::from_bp_position),
    /// so a caller that has to buffer many cursors can keep just the
    /// `bp_pos` of each and rebuild them against one hoisted
    /// `(text, index)` pair. Both members are invariant across a whole
    /// document, so storing them per cursor is pure duplication -- 24 of a
    /// cursor's 32 bytes (#1385).
    #[inline]
    pub fn text(&self) -> &'a [u8] {
        self.text
    }

    /// The semi-index this cursor navigates. See [`text`](Self::text).
    #[inline]
    pub fn index(&self) -> &'a JsonIndex<W> {
        self.index
    }

    /// Check if this cursor points to a container (array or object) that has
    /// children.
    ///
    /// This is a **fast** operation that only uses the BP structure -
    /// no text_position lookup is needed. Containers have children in
    /// the BP tree; leaves (strings, numbers, bools, null) don't. An
    /// **empty** `{}`/`[]` has none either, so it answers `false` here:
    /// this is "has a subtree", not an array/object type test (#3180).
    ///
    /// Use this when you only need to distinguish containers from leaves
    /// without reading the actual value content.
    #[inline]
    pub fn is_container(&self) -> bool {
        self.index.bp().first_child(self.bp_pos).is_some()
    }

    /// Get the byte position in the JSON text.
    ///
    /// This uses select1 on the IB to find the text position corresponding
    /// to this BP position.
    pub fn text_position(&self) -> Option<usize> {
        // The BP position corresponds to the n-th interest bit in IB
        // We need to find which 1-bit in IB corresponds to this BP position
        //
        // For standard cursor:
        // - BP has one open paren for each structural character/value start
        // - IB has one bit set for each structural character/value start
        // - So BP position N corresponds to the N-th set bit in IB
        //
        // Use BP's O(1) rank1 function instead of linear scan
        let rank = self.index.bp().rank1(self.bp_pos);

        // Seeded from the previous lookup rather than the fixed `rank / 8`
        // estimate this used to pass to `ib_select1_from` directly: a
        // document-order walk resolves every node's position in turn, and
        // the estimate's drift on node-dense input made each of those a
        // gallop (#2168, see `ib_select1_sequential`).
        self.index.ib_select1_sequential(rank)
    }

    /// Get the 1-based line number of this node's position in the JSON text.
    ///
    /// Returns 0 if the position cannot be resolved (should not normally
    /// happen for a valid cursor).
    #[inline]
    pub fn line(&self) -> usize {
        let offset = self.text_position().unwrap_or(0);
        let (line, _column) = self.index.to_line_column(offset, self.text);
        line
    }

    /// Get the 1-based column number of this node's position in the JSON text.
    ///
    /// Returns 0 if the position cannot be resolved (should not normally
    /// happen for a valid cursor).
    #[inline]
    pub fn column(&self) -> usize {
        let offset = self.text_position().unwrap_or(0);
        let (_line, column) = self.index.to_line_column(offset, self.text);
        column
    }

    /// Navigate to the first child.
    ///
    /// Returns `None` if this position has no children (is a leaf or close paren).
    #[inline]
    pub fn first_child(&self) -> Option<Self> {
        let new_pos = self.index.bp().first_child(self.bp_pos)?;
        Some(JsonCursor {
            text: self.text,
            index: self.index,
            bp_pos: new_pos,
        })
    }

    /// Navigate to the next sibling.
    ///
    /// Returns `None` if this is the last sibling.
    #[inline]
    pub fn next_sibling(&self) -> Option<Self> {
        let new_pos = self.index.bp().next_sibling(self.bp_pos)?;
        Some(JsonCursor {
            text: self.text,
            index: self.index,
            bp_pos: new_pos,
        })
    }

    /// Navigate to the previous sibling.
    ///
    /// Returns `None` if this is the first sibling.
    #[inline]
    pub fn prev_sibling(&self) -> Option<Self> {
        let new_pos = self.index.bp().prev_sibling(self.bp_pos)?;
        Some(JsonCursor {
            text: self.text,
            index: self.index,
            bp_pos: new_pos,
        })
    }

    /// This node's depth as the balanced-parentheses excess at its open (the root's is 1): a
    /// node is a child of the node whose span holds it and whose excess is one less. Two rank
    /// lookups, where finding the parent from the child (`enclose`) searches backward; a caller
    /// that has a likely parent at hand, with its span, checks it instead (ADR-0030 P2, #5429).
    #[must_use]
    pub fn excess(&self) -> i32 {
        self.index.bp().excess(self.bp_pos)
    }

    /// Navigate to the parent.
    ///
    /// Returns `None` if this is the root.
    #[inline]
    pub fn parent(&self) -> Option<Self> {
        let new_pos = self.index.bp().parent(self.bp_pos)?;
        Some(JsonCursor {
            text: self.text,
            index: self.index,
            bp_pos: new_pos,
        })
    }

    /// Check if this cursor's structural tag in the semi-index is a JSON object (`{`) or `null`
    /// (#8650), without decoding any child or container contents.
    ///
    /// Rejects non-object/non-null scalars (including decNumber's `nan` spelling, which shares the
    /// leading `'n'` byte with `null`, and malformed `nullx` tokens) so a caller assuming `.k` is
    /// total on this element stays faithful to jq 1.7.1.
    #[inline]
    pub fn is_object_or_null_tag(&self) -> bool {
        self.text_position()
            .is_some_and(|text_pos| match self.text.get(text_pos) {
                Some(b'{') => true,
                Some(b'n') => keyword_span(self.text, text_pos, b"null").is_some(),
                _ => false,
            })
    }

    /// Get the JSON value at this cursor position.
    ///
    /// This calls `text_position()` to determine the value type.
    pub fn value(&self) -> StandardJson<'a, W> {
        let Some(text_pos) = self.text_position() else {
            return StandardJson::Error("invalid cursor position");
        };
        self.value_at(text_pos)
    }

    /// One past the closing bracket of the container this cursor opens, from the balanced
    /// parentheses and not the text (#5654): the last node in document order inside it is a
    /// leaf (a scalar, or an empty container), so the container ends at the last of the closers
    /// that follow that leaf, one for each parenthesis that closes after it.
    ///
    /// Only the closers are looked for: a byte between them that is not one is the container's
    /// own business, found when it is read, and is skipped here. That keeps a filter that never
    /// reads a malformed member from being made to validate it (#2103), while a byte after the
    /// container's last closer is what the caller's gap check sees.
    ///
    /// A scan of the text ([`container_end`]) is a pass over the container, so a document that is
    /// one big array under one key paid a second pass over itself; this reads the leaf and the
    /// text after it. The kind of an inner closer is not compared with its opener's.
    ///
    /// The closers read are recorded on the index (`CloseRun`, #5869): the containers along a
    /// spine share their leaf, and a walk asks them one after another, so each is answered from
    /// the one asked before it. Rescanning from the leaf every time made `..` over a linear nest
    /// quadratic in its depth.
    ///
    /// `None` where the end cannot be told (a leaf that has no span, or fewer closers than
    /// parentheses).
    pub fn container_end_bp(&self) -> Option<usize>
    where
        W: Clone,
    {
        let bp = self.index.bp();
        let close = bp.find_close(self.bp_pos)?;
        if let Some(end) = self.index.close_run_end(close, self.text) {
            return Some(end);
        }
        #[cfg(test)]
        CLOSE_RUN_SCANS.with(|n| n.set(n.get() + 1));
        let leaf_open = last_open_before(bp.words(), close)?;
        if leaf_open < self.bp_pos {
            return None;
        }
        let leaf = JsonCursor::from_bp_position(self.index, self.text, leaf_open);
        let start = leaf.text_position()?;
        let (mut i, closers) = match *self.text.get(start)? {
            // An empty container: its closer is part of the leaf, so it is one of the closers.
            b'{' | b'[' => (start + 1, close - leaf_open),
            _ => (
                scalar_end_pos(start, &leaf.value_at(start))?,
                close - leaf_open - 1,
            ),
        };
        for _ in 0..closers {
            while !is_closer(*self.text.get(i)?) {
                i += 1;
            }
            i += 1;
        }
        if closers > 0 {
            self.index.record_close_run(CloseRun {
                leaf: leaf_open,
                first: close + 1 - closers,
                hi: close,
                at: close,
                end: i,
            });
        }
        Some(i)
    }

    /// Where the child at `text_pos` (this cursor's own `text_position()`) ends, for the
    /// trailing-gap check after a container's last child (#5654): a scalar's own length, or the
    /// scan [`container_end`] makes for a container. `None` where the end cannot be told.
    pub fn last_child_text_end(&self, text_pos: usize) -> Option<usize>
    where
        W: Clone,
    {
        let at = text_pos;
        match self.text.get(at)? {
            b'{' | b'[' => self.container_end_bp(),
            _ => scalar_end_pos(at, &self.value_at(at)),
        }
    }

    /// Same as [`value`](Self::value), for a caller that has already
    /// resolved this cursor's `text_position()` for some other reason (a
    /// delimiter gap check against a sibling, #1643) and doesn't want to
    /// pay for the same rank/select lookup a second time.
    ///
    /// `text_pos` must be this cursor's own `text_position()` -- passing
    /// any other offset produces nonsense, silently, since there is
    /// nothing here to check it against.
    pub fn value_at(&self, text_pos: usize) -> StandardJson<'a, W> {
        if text_pos >= self.text.len() {
            return StandardJson::Error("text position out of bounds");
        }

        match self.text[text_pos] {
            b'{' => StandardJson::Object(JsonFields::from_object_cursor(*self)),
            b'[' => StandardJson::Array(JsonElements::from_array_cursor(*self)),
            b'"' => StandardJson::String(JsonString {
                text: self.text,
                start: text_pos,
            }),
            b't' | b'f' => {
                // true or false. Same whole-token rule as `keyword_span`
                // applies: `truex`/`falsey` are not `true`/`false` (#3035).
                if keyword_span(self.text, text_pos, b"true").is_some() {
                    StandardJson::Bool(true)
                } else if keyword_span(self.text, text_pos, b"false").is_some() {
                    StandardJson::Bool(false)
                } else {
                    StandardJson::Error("invalid boolean")
                }
            }
            b'n' => {
                if keyword_span(self.text, text_pos, b"null").is_some() {
                    StandardJson::Null
                } else if special_number_end(self.text, text_pos).is_some() {
                    // `nan`, `NaN5`: decNumber's NaN shares its first byte
                    // with `null` (#2877). `null` stays first and
                    // unchanged, so a genuine null takes no new branch;
                    // the word test runs only once that prefix test has
                    // already failed, i.e. in what was the error arm.
                    self.number_at(text_pos)
                } else {
                    StandardJson::Error("invalid null")
                }
            }
            // A leading `.` is accepted here too (in addition to `-`/an
            // ASCII digit) -- real jq's own number reader is lenient
            // beyond strict JSON (`.5` -> `0.5`, #1171). `number_at`
            // decides from the whole span whether it is a number at all;
            // a malformed one (`1.2.3`) is an `Error`, raised by whatever
            // reads it (#3222).
            c if c == b'-' || c == b'.' || c.is_ascii_digit() => self.number_at(text_pos),
            // jq's remaining number spellings (#2877), each an error arm
            // until now so valid RFC 8259 input still reaches none of
            // them: a leading `+` before a digit or `.` (`+1`, `+.5`,
            // `+1.2.3` -- the last resolving to one span and then an
            // `Error`, exactly as `1.2.3` does), and decNumber's special
            // words starting with `i`/`I`/`N`/`s`/`S` (`inf`, `Infinity`,
            // `NaN`, `sNaN12`) or with `+` (`+inf`, `+nan`). A word that
            // isn't one of those (`infx`, `nanx`, `Nope`) and a `+` before
            // anything else (`+`, `+-1`, `+x`) stay errors here, before any
            // span is taken, so the #1643 delimiter-gap check keeps seeing
            // the span it always did.
            b'+' if matches!(self.text.get(text_pos + 1), Some(b'0'..=b'9' | b'.')) => {
                self.number_at(text_pos)
            }
            b'+' | b'i' | b'I' | b'N' | b's' | b'S'
                if special_number_end(self.text, text_pos).is_some() =>
            {
                self.number_at(text_pos)
            }
            _ => StandardJson::Error("unexpected character"),
        }
    }

    /// The number whose span starts at `text_pos`, or an `Error` when the
    /// span is not a number jq reads (#3222).
    ///
    /// jq's parser rejects the whole document for a malformed number
    /// (`[1.2.3]`, `[1ee5]`). The semi-index does not validate up front, so
    /// the rejection happens here instead, where the value is read -- as a
    /// malformed object member's does (#1194) -- and every route that reads
    /// the value raises, while one that never reaches it (`.[1]`, `length`)
    /// still answers: ADR-0018's #2103 amendment. Until #3222 the span was a
    /// `Number` that the funnels read as `null` (#966) and `type` read as
    /// `"number"`.
    ///
    /// The span is measured once, here, and kept in the `JsonNumber`, so the
    /// check costs no extra pass over the digits: a strict scan settles an
    /// ordinary number and yields its end, which `raw_bytes` would otherwise
    /// have found with the greedy scan. Anything else -- a lenient spelling,
    /// a decNumber word, a bridge token, a malformed span -- takes the
    /// greedy span and asks
    /// [`number_span_decodes`](crate::json::validate::number_span_decodes),
    /// after [`JsonNumber::bridge_value`] and [`JsonNumber::bridge_spelling`],
    /// which alone may decode a bridge token (#3034, #2802).
    #[inline]
    fn number_at(&self, text_pos: usize) -> StandardJson<'a, W> {
        if let Some(end) = strict_number_end(self.text, text_pos) {
            return StandardJson::Number(JsonNumber {
                text: self.text,
                start: text_pos,
                len: u32::try_from(end - text_pos).unwrap_or(UNMEASURED_SPAN),
                bridge: self.index.bridge_tokens,
            });
        }
        self.lenient_number_at(text_pos)
    }

    /// [`number_at`](Self::number_at) for a span [`strict_number_end`] did not settle: a lenient
    /// spelling, a decNumber word, a bridge token or a malformed span.
    ///
    /// Out of line and cold so that `number_at`, which every number a document walk reads goes
    /// through, is the strict scan and nothing else (#7384). With this and
    /// `lenient_number_literal` split out, `.numbers | add` and `.numbers | max` over 100 MB of
    /// floats measured about 2% faster on an M4 Pro.
    #[cold]
    #[inline(never)]
    fn lenient_number_at(&self, text_pos: usize) -> StandardJson<'a, W> {
        let end = nested_number_span(self.text, text_pos);
        if self.index.bridge_tokens {
            if let Some((kind, text)) =
                crate::json::validate::parse_scalar_spelling_token(&self.text[text_pos..end])
            {
                return StandardJson::Spelled(kind, text);
            }
        }
        let n = JsonNumber {
            text: self.text,
            start: text_pos,
            len: u32::try_from(end - text_pos).unwrap_or(UNMEASURED_SPAN),
            bridge: self.index.bridge_tokens,
        };
        if n.bridge_value().is_some()
            || n.bridge_spelling().is_some()
            || crate::json::validate::number_span_decodes(&self.text[text_pos..end])
        {
            StandardJson::Number(n)
        } else {
            StandardJson::Error(MALFORMED_NUMBER)
        }
    }

    /// Get children of this cursor for traversal.
    ///
    /// **Key optimization**: This method uses only BP structure operations
    /// (`first_child`, `next_sibling`) - no expensive `text_position()` calls.
    /// Use this for efficient traversal when you don't need to read values.
    ///
    /// Returns an iterator over child cursors.
    #[inline]
    pub fn children(&self) -> JsonChildren<'a, W> {
        JsonChildren {
            current: self.first_child(),
        }
    }

    /// Get the byte range in the original text for this value.
    ///
    /// Returns `(start, end)` where `text[start..end]` is the raw JSON bytes
    /// for this value, preserving original formatting.
    ///
    /// For containers (arrays/objects), uses BP structure to find the closing bracket.
    /// For scalars (strings/numbers/bools/null), scans text to find value end.
    pub fn text_range(&self) -> Option<(usize, usize)> {
        let start = self.text_position()?;

        if start >= self.text.len() {
            return None;
        }

        let end = match self.text[start] {
            // Containers: scan text for matching close bracket.
            // Closing brackets have IB=0, so we cannot use ib_select1_from to
            // find their text position. Instead, scan forward tracking depth.
            b'{' | b'[' => {
                let close_char = if self.text[start] == b'{' { b'}' } else { b']' };
                let mut depth = 1u32;
                let mut i = start + 1;
                while i < self.text.len() {
                    match self.text[i] {
                        b'"' => {
                            // Skip string contents
                            i += 1;
                            while i < self.text.len() {
                                match self.text[i] {
                                    b'"' => {
                                        i += 1;
                                        break;
                                    }
                                    b'\\' => i += 2,
                                    _ => i += 1,
                                }
                            }
                        }
                        c if c == self.text[start] => {
                            depth += 1;
                            i += 1;
                        }
                        c if c == close_char => {
                            depth -= 1;
                            if depth == 0 {
                                return Some((start, i + 1));
                            }
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
                return None;
            }
            // String: scan for closing quote
            b'"' => {
                let mut i = start + 1;
                while i < self.text.len() {
                    match self.text[i] {
                        b'"' => return Some((start, i + 1)),
                        b'\\' => i += 2,
                        _ => i += 1,
                    }
                }
                self.text.len()
            }
            // Boolean true. Same whole-token rule as `keyword_span` applies
            // (#3035): `truex` is not `true`.
            b't' => {
                if keyword_span(self.text, start, b"true").is_some() {
                    start + 4
                } else {
                    return None;
                }
            }
            // Boolean false
            b'f' => {
                if keyword_span(self.text, start, b"false").is_some() {
                    start + 5
                } else {
                    return None;
                }
            }
            // Null -- or decNumber's NaN, which shares the first byte
            // (#2877); the `value_at` arm above explains the ordering.
            b'n' => {
                if keyword_span(self.text, start, b"null").is_some() {
                    start + 4
                } else {
                    special_number_end(self.text, start)?
                }
            }
            // Number: scan for end of number, matching `value()`'s own
            // dispatch (shared `nested_number_span`, #1171 review) --
            // this arm previously had no leading-dot case at all, so a
            // cursor at a leading-dot number returned `None` here even
            // though `value()` correctly classified it as `Number`.
            c if c == b'-' || c == b'.' || c.is_ascii_digit() => {
                nested_number_span(self.text, start)
            }
            // The #2877 spellings, mirroring `value_at`'s arms exactly:
            // `nested_number_span` reads a `+digit`/`+.` token (and a
            // `+`-signed word, through its own word arm) the same way it
            // reads a `-` one, and a bare word is `special_number_end`'s.
            b'+' if matches!(self.text.get(start + 1), Some(b'0'..=b'9' | b'.')) => {
                nested_number_span(self.text, start)
            }
            b'+' | b'i' | b'I' | b'N' | b's' | b'S' => special_number_end(self.text, start)?,
            _ => return None,
        };

        Some((start, end))
    }

    /// This node's source span when it is already exactly what a compact,
    /// default-convention (`JsonConvention::JqCompat`) render would write for
    /// it, or `None` when it is not or cannot be told (#2608, #3909).
    ///
    /// The echo decision `stream_json` makes, lifted out so the CLI's
    /// general-path printer can make it too: that printer (`print_json`)
    /// walks the node field by field where this reads it once. `Some` is
    /// both the output and its validation -- the scan is the structural check
    /// a re-render would otherwise supply, see
    /// `canonical_compact_jq_span_end` -- so a caller that gets one has
    /// nothing left to check about the node's text. It does not say the node
    /// is cheap to *evaluate*: only that its text is well formed and
    /// canonical.
    ///
    /// `depth` is how many levels down the node is counted to be, against
    /// [`MAX_VALUE_TREE_DEPTH`]: the printer's own `level`, or a larger number
    /// for a caller that owes a tighter ceiling than the printer's.
    ///
    /// Only the node's *start* is taken from the cursor. The end comes out of
    /// the scan itself -- see `canonical_compact_jq_span_end`'s own doc
    /// comment for why that span is exactly this node's, and for the
    /// 28%-of-the-gate `text_range` rescan this avoids (`raw_bytes` walks the
    /// whole container a second time just to find the closing bracket the
    /// scan is about to reach anyway).
    pub fn canonical_compact_span(&self, depth: usize) -> Option<&'a str> {
        let rest = self.text.get(self.text_position()?..)?;
        let end = canonical_compact_jq_span_end_at_depth(rest, depth)?;
        self.certified_span(rest, end)
    }

    /// [`canonical_compact_span`](Self::canonical_compact_span), also saying
    /// when the node is an object the scan declined only because its keys'
    /// hashes repeat ([`CanonicalSpan::RepeatedKeys`], #7310).
    ///
    /// Or when the node is canonical but for one object inside it that the
    /// scan declined that way ([`CanonicalSpan::NestedRepeatedKeys`], #7366).
    pub(crate) fn canonical_compact_scan(&self, depth: usize) -> CanonicalSpan<'a> {
        let Some((start, rest)) = self
            .text_position()
            .and_then(|start| Some((start, self.text.get(start..)?)))
        else {
            return CanonicalSpan::Declined;
        };
        match canonical_compact_jq_scan_at_depth(rest, depth) {
            CanonicalScan::Canonical(end) => match self.certified_span(rest, end) {
                Some(span) => CanonicalSpan::Echo(span),
                None => CanonicalSpan::Declined,
            },
            // The span must be valid UTF-8, as an echo's must, and for a
            // reason of its own: then every key decodes (a certified escape
            // always does), which is what lets the caller's plan compare only
            // the keys whose hash is shared. A key that does not decode makes
            // the plan compare every key (`repeat_plan_checked`), so that
            // object takes its route.
            CanonicalScan::RepeatedKeys { end, shared } => match self.certified_span(rest, end) {
                Some(span) => CanonicalSpan::RepeatedKeys {
                    start,
                    span,
                    shared,
                },
                None => CanonicalSpan::Declined,
            },
            // The whole span is checked, as an echo's is, which covers the
            // object's keys too (see the arm above).
            CanonicalScan::NestedRepeatedKeys { end, object } => {
                match self.certified_span(rest, end) {
                    Some(span) => CanonicalSpan::NestedRepeatedKeys { span, object },
                    None => CanonicalSpan::Declined,
                }
            }
            CanonicalScan::Declined => CanonicalSpan::Declined,
        }
    }

    /// The `end` bytes of `rest` the canonical scan accepted, as text, or
    /// `None` when they are not valid UTF-8.
    fn certified_span(&self, rest: &'a [u8], end: usize) -> Option<&'a str> {
        debug_assert_eq!(
            self.text_range().map(|(start, stop)| stop - start),
            Some(end),
            "the canonical scan and `text_range` must agree on an accepted span"
        );
        // The scan certifies "canonical *given* valid UTF-8" and no longer
        // decodes the sequences itself, so this is the half of the decision
        // that rules on UTF-8 -- one vectorised pass instead of the scan's
        // old byte-at-a-time decode. A failure is *not* an error of this
        // method's: callers fall through to the re-render, which is what
        // raises the real decode diagnostic.
        core::str::from_utf8(&rest[..end]).ok()
    }

    /// Get the raw bytes for this JSON value.
    ///
    /// Returns the original bytes from the JSON text, preserving formatting.
    /// This is useful for zero-copy output of values.
    pub fn raw_bytes(&self) -> Option<&'a [u8]> {
        let (start, end) = self.text_range()?;
        Some(&self.text[start..end])
    }

    /// Create a cursor at the specified byte offset (0-indexed).
    ///
    /// Returns `None` if:
    /// - The offset is out of bounds
    /// - The offset doesn't correspond to a valid node
    ///
    /// This enables position-based navigation in jq queries via `at_offset(n)`.
    pub fn cursor_at_offset(&self, offset: usize) -> Option<Self> {
        if offset >= self.text.len() {
            return None;
        }

        // Get the rank at this position (count of structural bits before offset)
        let rank = self.index.ib_rank1(offset);

        // Determine which IB index contains this offset
        let ib_idx = if let Some(struct_pos) = self.index.ib_select1(rank) {
            if struct_pos == offset {
                // We're exactly at a structural position
                rank
            } else {
                // We're inside a value - the containing node started at rank-1
                if rank > 0 {
                    rank - 1
                } else {
                    return None;
                }
            }
        } else if rank > 0 {
            rank - 1
        } else {
            return None;
        };

        // Convert IB index to BP position using binary search
        // Find the BP position where the ib_idx-th open paren is located
        let bp = self.index.bp();
        let bp_len = bp.len();

        if bp_len == 0 {
            return None;
        }

        // Binary search for the smallest bp_pos where rank1(bp_pos + 1) > ib_idx
        let mut lo = 0;
        let mut hi = bp_len;

        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let count = bp.rank1(mid + 1);
            if count <= ib_idx {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }

        // Verify the position is valid
        if lo < bp_len && bp.rank1(lo + 1) == ib_idx + 1 {
            Some(JsonCursor {
                text: self.text,
                index: self.index,
                bp_pos: lo,
            })
        } else {
            None
        }
    }

    /// Create a cursor at the specified line and column (1-indexed).
    ///
    /// Returns `None` if:
    /// - Line or column is 0
    /// - The position is out of bounds
    /// - The position doesn't correspond to a valid node
    ///
    /// This enables position-based navigation in jq queries via `at_position(line; col)`.
    pub fn cursor_at_position(&self, line: usize, col: usize) -> Option<Self> {
        // Convert line/column to byte offset
        let offset = self.index.to_offset(line, col, self.text)?;

        // Use cursor_at_offset to find the node
        self.cursor_at_offset(offset)
    }
}

// ============================================================================
// JsonChildren: Fast traversal iterator (BP-only operations)
// ============================================================================

/// Iterator over child cursors using only BP operations.
///
/// This is the fastest way to traverse the JSON structure when you
/// don't need to read the actual values - it uses only `first_child`
/// and `next_sibling` operations without any `text_position()` calls.
#[derive(Debug)]
pub struct JsonChildren<'a, W = Vec<u64>> {
    current: Option<JsonCursor<'a, W>>,
}

impl<W> Clone for JsonChildren<'_, W> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<W> Copy for JsonChildren<'_, W> {}

impl<'a, W: AsRef<[u64]>> Iterator for JsonChildren<'a, W> {
    type Item = JsonCursor<'a, W>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let cursor = self.current?;
        self.current = cursor.next_sibling();
        Some(cursor)
    }
}

// ============================================================================
// StandardJson: The value type
// ============================================================================

/// A JSON value with lazy decoding.
///
/// For objects and arrays, the value contains an iterator-like structure
/// that yields children on demand. For strings and numbers, the raw bytes
/// are stored and only parsed when you call `as_str()` or `as_i64()`.
#[derive(Clone, Debug)]
pub enum StandardJson<'a, W = Vec<u64>> {
    /// A JSON string (quotes not yet stripped, escapes not yet decoded)
    String(JsonString<'a>),
    /// A JSON number (not yet parsed)
    Number(JsonNumber<'a>),
    /// A JSON object with lazy field iteration
    Object(JsonFields<'a, W>),
    /// A JSON array with lazy element iteration
    Array(JsonElements<'a, W>),
    /// A JSON boolean
    Bool(bool),
    /// JSON null
    Null,
    /// A null or boolean the jq evaluator wrote out with the YAML spelling it was read with (`~`,
    /// `Null`, an empty value), which `yq` prints back (ADR-0028, #9106): what it resolves to, and
    /// the text.
    ///
    /// Only an index the evaluator builds over its own text hands one out, never one over a
    /// document.
    Spelled(crate::jq::ScalarKind, &'static str),
    /// An error encountered during navigation
    Error(&'static str),
}

impl<W> StandardJson<'_, W> {
    /// Whether jq's truth test passes: anything but `null` and `false`, however they were spelled.
    /// A value the index could not read is truthy.
    #[inline]
    pub(crate) fn is_truthy(&self) -> bool {
        !matches!(
            self,
            StandardJson::Null
                | StandardJson::Bool(false)
                | StandardJson::Spelled(
                    crate::jq::ScalarKind::Null | crate::jq::ScalarKind::False,
                    _
                )
        )
    }
}

// ============================================================================
// JsonFields: Immutable iteration over object fields
// ============================================================================

/// Immutable "list" of JSON object fields.
///
/// Use `uncons()` to get the first field and the remaining fields,
/// or `is_empty()` to check if there are no more fields.
///
/// This is `Copy` because it just holds a cursor position.
///
/// # Iteration Model
///
/// `JsonFields` holds a cursor pointing to the current key (or None if empty).
/// Each `uncons` returns the (key, value) pair and a new `JsonFields` pointing
/// to the next key (or empty if no more fields).
pub struct JsonFields<'a, W = Vec<u64>> {
    /// The current field key's cursor, or `None` once exhausted -- **or**,
    /// for an object that was empty from the start, that object's own
    /// cursor with [`EMPTY_CONTAINER_TAG`] set in its `bp_pos` (#3180).
    ///
    /// Never read directly: navigation goes through
    /// [`current`](Self::current), which sees a tagged slot as `None`, and
    /// only [`whole_container_cursor`](Self::whole_container_cursor) asks for
    /// the tagged container, through [`empty_container`](Self::empty_container).
    slot: Option<JsonCursor<'a, W>>,
}

/// The `bp_pos` bit a [`JsonFields`]/[`JsonElements`] slot sets to mean "this
/// list is an *empty* container, and the cursor is the container's own"
/// (#3180).
///
/// A list keeps a *child* cursor, so an empty `{}`/`[]` used to keep nothing
/// at all, and `jq::eval`'s bind sites could not name its node. Holding the
/// container cursor next to the slot would grow both `Copy` types by a word
/// on the hottest JSON iteration path; the top bit of a BP position is free
/// instead (a BP vector that long does not fit in the address space on a
/// 64-bit target), so the tag costs no bytes.
///
/// On a target narrower than 64 bits the bit is *not* free -- a real child's
/// position can reach it on a multi-GiB input, and [`slot_current`] would
/// then read that child as the end of its list and silently truncate the
/// iteration. There the tag is `0`, [`TAGGING`] is off, and an empty
/// container is stored as plain `None`: an under-report (its bind names no
/// node, exactly as before #3180), never a wrong answer.
const EMPTY_CONTAINER_TAG: usize = if TAGGING { 1 << (usize::BITS - 1) } else { 0 };

/// Whether [`EMPTY_CONTAINER_TAG`] may be used: only where the top bit of a
/// BP position cannot belong to a real node.
const TAGGING: bool = usize::BITS >= 64;

// Without tagging the tag must be inert: `slot_current` masks with it.
const _: () = assert!(TAGGING || EMPTY_CONTAINER_TAG == 0);

/// The slot a freshly opened container's list starts from: its first child,
/// or the container itself tagged with [`EMPTY_CONTAINER_TAG`] when it has
/// none. The one place a tag is written; `uncons` builds `rest` from
/// `next_sibling()`, so an *exhausted* list is plain `None` and never names
/// the container a suffix of it came from.
#[inline]
fn container_slot<W: AsRef<[u64]>>(container: JsonCursor<'_, W>) -> Option<JsonCursor<'_, W>> {
    container.first_child().or_else(|| {
        TAGGING.then_some(JsonCursor {
            bp_pos: container.bp_pos | EMPTY_CONTAINER_TAG,
            ..container
        })
    })
}

/// A slot's navigable cursor: `None` for a tagged empty container.
#[inline(always)]
fn slot_current<W>(slot: Option<JsonCursor<'_, W>>) -> Option<JsonCursor<'_, W>> {
    slot.filter(|c| c.bp_pos & EMPTY_CONTAINER_TAG == 0)
}

/// A slot's tagged empty container, untagged; `None` for any other slot.
#[inline]
fn slot_empty_container<W>(slot: Option<JsonCursor<'_, W>>) -> Option<JsonCursor<'_, W>> {
    slot.filter(|c| c.bp_pos & EMPTY_CONTAINER_TAG != 0)
        .map(|c| JsonCursor {
            bp_pos: c.bp_pos & !EMPTY_CONTAINER_TAG,
            ..c
        })
}

// Manual Clone/Copy impl since JsonCursor is Copy
impl<W> Clone for JsonFields<'_, W> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<W> Copy for JsonFields<'_, W> {}

/// Prints the decoded slot, so the empty-container tag never shows up as a
/// huge `bp_pos` in `{:?}` output (#3180). A list that is not an untouched
/// empty container prints exactly the one field it always did.
impl<W: core::fmt::Debug> core::fmt::Debug for JsonFields<'_, W> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut shown = f.debug_struct("JsonFields");
        shown.field("key_cursor", &self.current());
        if self.empty_container().is_some() {
            shown.field("empty_container", &true);
        }
        shown.finish()
    }
}

impl<'a, W> JsonFields<'a, W> {
    /// The current key's cursor; `None` when exhausted or empty (#3180).
    #[inline(always)]
    fn current(&self) -> Option<JsonCursor<'a, W>> {
        slot_current(self.slot)
    }

    /// The object's own cursor, when the list is an object that was empty
    /// from the start (#3180).
    #[inline]
    fn empty_container(&self) -> Option<JsonCursor<'a, W>> {
        slot_empty_container(self.slot)
    }
}

impl<'a, W: AsRef<[u64]>> JsonFields<'a, W> {
    /// Create a new JsonFields from an object cursor.
    fn from_object_cursor(object_cursor: JsonCursor<'a, W>) -> Self {
        Self {
            slot: container_slot(object_cursor),
        }
    }

    /// Check if there are no more fields.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.current().is_none()
    }

    /// The document text the retained cursor reads, or `None` for an
    /// exhausted list -- no BP work, unlike [`whole_container_cursor`](Self::whole_container_cursor),
    /// so a caller that only needs to know *which* document a list belongs
    /// to can ask before paying for the hop (#3069). A list that was empty
    /// from the start keeps its container's cursor (#3180), so it answers
    /// that container's document, as `whole_container_cursor` answers its
    /// node.
    pub(crate) fn document_text(&self) -> Option<&'a [u8]> {
        self.slot.map(|c| c.text)
    }

    /// The cursor of the object this field list belongs to, but **only**
    /// while the list still stands at that object's first child -- i.e.
    /// while `StandardJson::Object(self)` really is the whole object and not
    /// a partly-consumed tail of it (#2889).
    ///
    /// `JsonFields` retains a child cursor, not the container's own
    /// ([`from_object_cursor`](Self::from_object_cursor) stores
    /// `first_child()`), so the container is one `parent()` hop away. That
    /// hop answers the same node for *every* child, which is exactly why the
    /// first-child check is needed: after an
    /// [`uncons`](Self::uncons) the value in hand is a suffix, and naming the
    /// whole object for it would claim a node identity the value does not
    /// have.
    ///
    /// An object that was empty from the start retains no child to hop from;
    /// its list keeps the object's own cursor tagged instead (#3180), and
    /// that is what this answers for it. `None` for any advanced list -- an
    /// under-report: a caller that needs a node identity simply does without
    /// one, which costs an acceptance, never a wrong answer.
    ///
    /// `pub(crate)`: this exists for `jq::eval`'s bind sites, which have no
    /// cursor of their own to consult, and is not a shape for this type's
    /// public iteration API to grow.
    #[inline]
    pub(crate) fn whole_container_cursor(&self) -> Option<JsonCursor<'a, W>> {
        if let Some(container) = self.empty_container() {
            return Some(container);
        }
        let child = self.current()?;
        let container = child.parent()?;
        (container.first_child()?.bp_pos == child.bp_pos).then_some(container)
    }

    /// Whether this field list ends on a lone child with no sibling to pair
    /// as a value -- `{invalid}`, `{"a"}`, or the trailing `2` of
    /// `{invalid, "b":2}` (#1194).
    ///
    /// The semi-index treats `:` and `,` alike (`json::standard::is_delim`),
    /// so an object's members are recovered by pairing its BP children two at
    /// a time. An odd child count means the text was never `key: value` at
    /// all, and bracket-matching accepted it anyway.
    ///
    /// This is the exact condition [`uncons`](Self::uncons) discards when its
    /// second `?` fires, named once here so the sites that must react to it
    /// cannot drift apart from the site that detects it. O(1) -- the same
    /// `next_sibling` test `uncons` already performs.
    ///
    /// Note this is *not* the negation of [`is_empty`](Self::is_empty): a
    /// malformed list is non-empty **and** yields nothing from `uncons`.
    ///
    /// Returns the offending child's cursor rather than a bare `bool` so a
    /// caller can reach the document text (`JsonCursor::text`) to diagnose it,
    /// and its position to report it. Use
    /// [`ends_unpaired`](Self::ends_unpaired) where only the answer matters.
    #[inline]
    pub fn unpaired_tail(&self) -> Option<JsonCursor<'a, W>> {
        let key_cursor = self.current()?;
        match key_cursor.next_sibling() {
            Some(_) => None,
            None => Some(key_cursor),
        }
    }

    /// Whether this field list ends on an unpaired child (#1194).
    ///
    /// Thin wrapper over [`unpaired_tail`](Self::unpaired_tail) so the
    /// condition has exactly one definition -- two copies of a predicate
    /// drift, and this one is checked from several modules.
    #[inline]
    pub fn ends_unpaired(&self) -> bool {
        self.unpaired_tail().is_some()
    }

    /// Get the first field and the remaining fields.
    ///
    /// Returns `None` if there are no more fields -- **or** if the list ends
    /// on an unpaired child, which is structurally malformed JSON rather than
    /// exhaustion. Callers that must tell those apart ask
    /// [`ends_unpaired`](Self::ends_unpaired); see #1194 for why the
    /// distinction is not folded into this return type.
    pub fn uncons(&self) -> Option<(JsonField<'a, W>, Self)> {
        let key_cursor = self.current()?;

        // Next sibling of key is the value
        let value_cursor = key_cursor.next_sibling()?;

        // The rest starts at the value's next sibling (the next key, if any)
        let rest = JsonFields {
            slot: value_cursor.next_sibling(),
        };

        let field = JsonField {
            key_cursor,
            value_cursor,
        };

        Some((field, rest))
    }

    /// Whether this object came from a reindex-bridged `ObjectMap` carrying a copied YAML `<<`
    /// merge entry (#8766, #9015).
    ///
    /// Zero-cost `false` for every non-bridge index and every jq-mode document (`copied_merges` is
    /// empty); the offset lookup is outlined cold so hot jq paths only inline the empty check.
    #[inline]
    fn has_copied_merge(&self) -> bool {
        let Some(slot) = &self.slot else {
            return false;
        };
        if slot.index.copied_merges.is_empty() {
            return false;
        }
        self.has_copied_merge_slow(slot.index)
    }

    #[cold]
    #[inline(never)]
    fn has_copied_merge_slow(&self, index: &JsonIndex<W>) -> bool {
        self.whole_container_cursor()
            .and_then(|c| c.text_position())
            .is_some_and(|offset| index.has_copied_merge_at(offset))
    }

    #[cold]
    #[inline(never)]
    fn json_merge_view_slow(&self, index: &JsonIndex<W>) -> Option<crate::jq::JsonMergeView> {
        let off = self.whole_container_cursor()?.text_position()?;
        let i = index
            .json_merges
            .binary_search_by_key(&off, |(o, _)| *o)
            .ok()?;
        Some(index.json_merges[i].1.clone())
    }

    /// Look up `name` in a reindex-bridged object carrying a copied YAML `<<` merge entry (#9015).
    ///
    /// A key the mapping lists itself is returned as is; only a key it does not list is looked up
    /// in its `"<<"` mappings (and sequences of mappings in listed order), recursively, the last
    /// source winning. Matches `ObjectMap::get_following_copied_merge`, and see its doc for why
    /// the own key wins: a copy does not record whether a listed key was written before or after
    /// the `<<` it sits beside (#7243). Past [`MAX_VALUE_TREE_DEPTH`], falls back to a direct key
    /// match without recursing into `"<<"`, matching `ObjectMap::get_following_copied_merge_cold`.
    #[cold]
    #[inline(never)]
    fn find_cursor_following_copied_merge(
        &self,
        name: &str,
        depth: usize,
    ) -> (Result<Option<JsonCursor<'a, W>>, EvalError>, usize)
    where
        W: Clone,
    {
        if depth >= MAX_VALUE_TREE_DEPTH {
            let mut fields = *self;
            let mut winner: Option<JsonCursor<'a, W>> = None;
            let mut walked = 0usize;
            while let Some((field, rest)) = fields.uncons() {
                walked += 1;
                if let StandardJson::String(key_str) = field.key() {
                    if let Ok(key) = key_str.as_str() {
                        if key == name {
                            winner = Some(field.value_cursor());
                        }
                    }
                }
                fields = rest;
            }
            return (Ok(winner), walked);
        }
        let mut fields = *self;
        let mut winner: Option<JsonCursor<'a, W>> = None;
        let mut direct: Option<JsonCursor<'a, W>> = None;
        let mut walked = 0usize;
        while let Some((field, rest)) = fields.uncons() {
            walked += 1;
            if let StandardJson::String(key_str) = field.key() {
                if let Ok(key) = key_str.as_str() {
                    if key == "<<" {
                        match field.value() {
                            StandardJson::Object(src_fields) => {
                                let hit = if src_fields.has_copied_merge() {
                                    src_fields
                                        .find_cursor_following_copied_merge(name, depth + 1)
                                        .0
                                } else {
                                    src_fields.find_cursor(name)
                                };
                                match hit {
                                    Ok(Some(cursor)) => winner = Some(cursor),
                                    Ok(None) => {}
                                    Err(e) => return (Err(e), 0),
                                }
                            }
                            StandardJson::Array(mut elems) => {
                                while let Some((elem, tail)) = elems.uncons() {
                                    if let StandardJson::Object(src_fields) = elem {
                                        let hit = if src_fields.has_copied_merge() {
                                            src_fields
                                                .find_cursor_following_copied_merge(name, depth + 1)
                                                .0
                                        } else {
                                            src_fields.find_cursor(name)
                                        };
                                        match hit {
                                            Ok(Some(cursor)) => winner = Some(cursor),
                                            Ok(None) => {}
                                            Err(e) => return (Err(e), 0),
                                        }
                                    }
                                    elems = tail;
                                }
                            }
                            _ => {}
                        }
                    } else if key == name {
                        direct = Some(field.value_cursor());
                    }
                }
            }
            fields = rest;
        }
        (Ok(direct.or(winner)), walked)
    }

    /// Find a field by name.
    ///
    /// A duplicate JSON key collapses to its *last* occurrence, matching
    /// real jq / RFC 8259 convention (see issue #1251) -- the same rule
    /// `YamlFields::find` already applies for YAML's own last-duplicate-
    /// key-wins semantics (#174), just the opposite of YAML's genuine-
    /// duplicates preservation elsewhere (`to_entries`, #443).
    ///
    /// `Err` when *any* sibling's key isn't string-shaped at all (#1995,
    /// same reasoning as [`find_cursor`](Self::find_cursor)'s own doc
    /// comment) -- real jq rejects a non-string object key at parse time,
    /// unconditional on the document as a whole, so this checks every
    /// candidate as it's found rather than deferring to whichever one (if
    /// any) would otherwise have won. Uses the same `key_is_malformed`/
    /// [`DocumentFields::malformed_member_error`] pair `#1194`'s own shared
    /// walks already use for this exact question, rather than a second,
    /// hand-rolled `match` on `StandardJson::String` -- one definition of
    /// "malformed key", not two that could silently diverge (#106).
    ///
    /// `Err` too when the *winning* occurrence's own `,`/`:` delimiters are
    /// malformed (#1677/#2288), or when there's a trailing stray comma
    /// after the object's real last field (`{"a":1,}`, #2261/#2288) --
    /// unlike the non-string-key check just above, both deferred to the
    /// end rather than checked as each candidate is found: only the field
    /// that actually wins (the *last* matching occurrence) needs its own
    /// `,`/`:` validated, since an earlier same-named field's own delimiter
    /// gap is moot once a later one supersedes it; the trailing-comma check
    /// is unconditional on whether `name` matched anything, same as every
    /// other #2261 fix. Exactly [`find_cursor`](Self::find_cursor)'s own
    /// checks, reused rather than re-derived (#106) -- `find` predates
    /// `find_cursor` and was missing both entirely until #2288 found the
    /// gap via `find_cursor`'s own inherent walk-through duplicate-key
    /// resolution, which `find`'s simpler last-write-wins loop doesn't
    /// share, so the checks have to be threaded through separately here
    /// rather than shared by construction.
    pub fn find(&self, name: &str) -> Result<Option<StandardJson<'a, W>>, EvalError>
    where
        W: Clone,
    {
        if self.has_copied_merge() && name != "<<" {
            return self
                .find_cursor_following_copied_merge(name, 0)
                .0
                .map(|opt| opt.map(|cursor| cursor.value()));
        }
        // STYLE-0013-TAIL: this is `child_tail_gap_ok`'s single `Some(last)` arm
        // written out, and routing it there would be behaviour-preserving --
        // `JsonCursor::malformed_delimiter_error()` *is*
        // `EvalError::malformed_json_text(self.text)`, so the two raise the same
        // value. It is left as-is because routing to that helper would fix
        // nothing: it shares the blind spot this walk actually has, its `None`
        // arm being `Ok(())`. What closes that is `container_tail_gap_ok`, which
        // needs a cursor to the object itself -- and a `JsonFields` holds only
        // "the first field's key cursor, or `None`", so a zero-field `{,}`
        // leaves it with nothing. #2594 closed the gap one level up instead, at
        // `eval_generic`'s `Expr::Field` arm, which does hold that cursor;
        // this walk is unchanged and still cannot make the check itself.
        let mut fields = *self;
        let name_has_special = name.as_bytes().iter().any(|&b| b == b'"' || b == b'\\');
        // (key's own text start, winning field, winner value's BP rank, is this field the object's
        // first) -- same bookkeeping `find_cursor` keeps, needed so the deferred `,`/`:` check
        // below validates only the actual winner.
        let mut winner: Option<(usize, JsonField<'a, W>, usize, bool)> = None;
        // #2261/#2288: the textually last field's own value cursor, in raw
        // document order -- independent of `winner`, which a later
        // non-matching field must not disturb. Same bookkeeping
        // `find_cursor` keeps.
        let mut last_value_cursor: Option<JsonCursor<'a, W>> = None;
        let mut index = 0usize;
        // Compute BP `rank1` once on the first key; every `next_sibling` spans a balanced
        // subtree `[p, next_p)` containing exactly `(next_p - p) / 2` opens, so subsequent
        // key and value ranks advance by simple addition and shift.
        let mut key_rank: usize = match fields.current() {
            Some(first_key) => first_key.index.bp().rank1(first_key.bp_pos),
            None => 0,
        };
        while let Some((field, rest)) = fields.uncons() {
            let key_cursor = field.key_cursor();
            let Some(key_pos) = key_cursor.index.ib_select1_sequential(key_rank) else {
                return Err(fields.malformed_member_error());
            };
            if key_cursor.text.get(key_pos) != Some(&b'"') {
                return Err(fields.malformed_member_error());
            }
            let key_str = JsonString {
                text: key_cursor.text,
                start: key_pos,
            };
            let matched = if name_has_special {
                key_str.as_str().is_ok_and(|k| k == name)
            } else {
                key_str.decodes_to_plain(name)
            };
            let val_cursor = field.value_cursor();
            if matched {
                let val_rank = key_rank + ((val_cursor.bp_pos - key_cursor.bp_pos) >> 1);
                winner = Some((key_pos, field, val_rank, index == 0));
            }
            if let Some(next_key) = rest.current() {
                key_rank += (next_key.bp_pos - key_cursor.bp_pos) >> 1;
            }
            last_value_cursor = Some(val_cursor);
            fields = rest;
            index += 1;
        }
        // #7448: a list the walk stopped on with a child still in hand ends on an
        // unpaired one. Behind a member the trailing-gap check below also
        // refuses it, but the lone child of a one-member `{"a":}`, `{"a"}` or
        // `{:1}` leaves no last value to check, so the lookup answered `null`.
        // O(1): a list that ran out holds no child.
        if fields.ends_unpaired() {
            return Err(fields.malformed_member_error());
        }
        // STYLE-0013: `preceding_gap_ok` directly, not `key_delimiter_ok`/
        // `value_delimiter_ok` -- both take `is_first`/`text_start` from an
        // already-decoded key/value, but this walk only knows `key_start`
        // (captured once, at the moment a candidate becomes `winner`) and
        // defers the check to the end so only the field that actually wins
        // last-write-wins gets validated, never a superseded earlier
        // candidate. Neither primitive has a "check this position against
        // this cursor" shape that fits a deferred check.
        if let Some((key_start, field, val_rank, is_first)) = winner {
            let value_cursor = field.value_cursor();
            let comma_expected = if is_first { None } else { Some(b',') };
            if !preceding_gap_ok(value_cursor.text(), key_start, comma_expected) {
                return Err(EvalError::malformed_json_text(value_cursor.text()));
            }
            if let Some(value_start) = value_cursor.index.ib_select1_sequential(val_rank) {
                if !preceding_gap_ok(value_cursor.text(), value_start, Some(b':')) {
                    return Err(EvalError::malformed_json_text(value_cursor.text()));
                }
            }
        }
        // #2261/#2288: trailing stray comma after the object's real last
        // field, checked regardless of whether `name` matched anything --
        // see this function's own doc comment above.
        if let Some(last) = last_value_cursor {
            if !trailing_element_gap_ok(&last, b'}') {
                return Err(EvalError::malformed_json_text(last.text()));
            }
        }
        Ok(winner.map(|(_, field, _, _)| field.value()))
    }

    /// Find a field by name and return a cursor to its value.
    ///
    /// Same last-duplicate-key-wins semantics as [`find`](Self::find) — kept
    /// as a separate loop rather than reusing `find` so the returned cursor
    /// (needed for `line`/`column`) doesn't require re-navigating.
    ///
    /// `Err` when the *winning* occurrence's own `,`/`:` delimiters are
    /// malformed (#1677), when *any* sibling's key isn't even string-shaped
    /// at all (#1995), or when there's a trailing stray comma after the
    /// object's real last field (`{"a":1,}`, #2261) -- a targeted lookup
    /// like `.a` never walks every sibling the way `.[]`/`length`/`keys` do,
    /// so it needs its own checks for all three. A non-string key
    /// (`{"a":1,123:2}`) is real jq's own parse-time rejection ("Object keys
    /// must be strings"), unconditional on the document as a whole -- unlike
    /// the `,`/`:` gap check for the winner, checked as each candidate is
    /// found (not deferred to the winner alone): the document is malformed
    /// the moment *any* member's key isn't a string, whether or not that
    /// member is the one this lookup would otherwise have returned. Same
    /// shared `key_is_malformed`/[`DocumentFields::malformed_member_error`]
    /// pair as [`find`](Self::find) uses for this, not a second copy of the
    /// check (#106).
    ///
    /// **Not actually O(1)**, despite being a targeted single-field lookup:
    /// last-duplicate-key-wins means every candidate could still be
    /// superseded by a later one, so the `while` loop below always walks
    /// every field regardless of `name` or where a match sits (#2261 code
    /// review, verifying the O(1) assumption this function's doc comment
    /// never actually claimed but a caller could reasonably have inferred
    /// from "targeted lookup"). That means checking a trailing stray comma
    /// after the object's real last field here is free -- this walk already
    /// reaches it, for `.a` and `.nonexistent` alike (real jq can't even
    /// parse `{"a":1,}` to begin with, so it rejects *every* field access
    /// into it, matching field or not).
    pub fn find_cursor(&self, name: &str) -> Result<Option<JsonCursor<'a, W>>, EvalError>
    where
        W: Clone,
    {
        self.find_cursor_counted(name).0
    }

    /// [`find_cursor`](Self::find_cursor), plus the number of members the
    /// walk visited (#3913) -- the loop already counts them for the
    /// first-member test, so the count is free. Meaningful only for an `Ok`;
    /// an `Err` reports `0`.
    #[inline]
    pub fn find_cursor_counted(
        &self,
        name: &str,
    ) -> (Result<Option<JsonCursor<'a, W>>, EvalError>, usize)
    where
        W: Clone,
    {
        if self.has_copied_merge() && name != "<<" {
            return self.find_cursor_following_copied_merge(name, 0);
        }
        // STYLE-0013-TAIL: `find`'s cursor-returning twin, exempt for the same
        // reason -- routing to `child_tail_gap_ok` is behaviour-preserving but
        // pointless, and the `container_tail_gap_ok` that would actually close
        // the zero-child `{,}` case needs a container cursor this walk never
        // receives. Closed at the `Expr::Field` dispatch arm instead (#2594);
        // see `find`'s own marker just above.
        let mut fields = *self;
        let name_has_special = name.as_bytes().iter().any(|&b| b == b'"' || b == b'\\');
        // (key's own text start, value cursor, value's BP rank, is this field the object's
        // first) for the winning candidate seen so far.
        let mut winner: Option<(usize, JsonCursor<'a, W>, usize, bool)> = None;
        // #2261: the textually last field's own value cursor, in raw
        // document order -- independent of `winner`, which a later
        // non-matching field must not disturb.
        let mut last_value_cursor: Option<JsonCursor<'a, W>> = None;
        let mut index = 0usize;
        let mut key_rank: usize = match fields.current() {
            Some(first_key) => first_key.index.bp().rank1(first_key.bp_pos),
            None => 0,
        };
        while let Some((field, rest)) = fields.uncons() {
            let key_cursor = field.key_cursor();
            let Some(key_pos) = key_cursor.index.ib_select1_sequential(key_rank) else {
                return (Err(fields.malformed_member_error()), 0);
            };
            if key_cursor.text.get(key_pos) != Some(&b'"') {
                return (Err(fields.malformed_member_error()), 0);
            }
            let key_str = JsonString {
                text: key_cursor.text,
                start: key_pos,
            };
            let matched = if name_has_special {
                key_str.as_str().is_ok_and(|k| k == name)
            } else {
                key_str.decodes_to_plain(name)
            };
            let val_cursor = field.value_cursor();
            if matched {
                let val_rank = key_rank + ((val_cursor.bp_pos - key_cursor.bp_pos) >> 1);
                winner = Some((key_pos, val_cursor, val_rank, index == 0));
            }
            if let Some(next_key) = rest.current() {
                key_rank += (next_key.bp_pos - key_cursor.bp_pos) >> 1;
            }
            last_value_cursor = Some(val_cursor);
            fields = rest;
            index += 1;
        }
        // #7448: the unpaired lone child of a one-member object, as in `find`.
        if fields.ends_unpaired() {
            return (Err(fields.malformed_member_error()), 0);
        }
        // STYLE-0013: same reason as `find`'s own exemption -- only
        // `key_start` (captured when a candidate becomes `winner`) is kept,
        // and the check is deferred to the last-write-wins field alone.
        if let Some((key_start, value_cursor, val_rank, is_first)) = winner {
            let comma_expected = if is_first { None } else { Some(b',') };
            if !preceding_gap_ok(value_cursor.text(), key_start, comma_expected) {
                return (Err(EvalError::malformed_json_text(value_cursor.text())), 0);
            }
            if let Some(value_start) = value_cursor.index.ib_select1_sequential(val_rank) {
                if !preceding_gap_ok(value_cursor.text(), value_start, Some(b':')) {
                    return (Err(EvalError::malformed_json_text(value_cursor.text())), 0);
                }
            }
        }
        // #2261: trailing stray comma after the object's real last field
        // (`{"a":1,}`), checked regardless of whether `name` matched
        // anything -- see this function's own doc comment above.
        if let Some(last) = last_value_cursor {
            if !trailing_element_gap_ok(&last, b'}') {
                return (Err(EvalError::malformed_json_text(last.text())), 0);
            }
        }
        (
            Ok(winner.map(|(_, value_cursor, _, _)| value_cursor)),
            index,
        )
    }

    /// [`find_cursor_counted`](Self::find_cursor_counted) for several names in one walk of the
    /// members (#7260): `found[i]` (as long as `names`) is what the lookup of `names[i]`
    /// answers, and an `Err` is what the first of those lookups to fail raises.
    ///
    /// The checks are the one-name walk's, in its order for each name: every key is a string,
    /// each winner's `,`/`:` gaps, and the gap after the last member. Every error among them is
    /// one the others share -- the walk's own key fault, whatever the name, or
    /// [`EvalError::malformed_json_text`] of this document -- so checking every winner before
    /// the trailing gap raises what the names' lookups in turn would have.
    pub fn find_cursors_counted(
        &self,
        names: &[&str],
        found: &mut [Option<JsonCursor<'a, W>>],
    ) -> (Result<(), EvalError>, usize)
    where
        W: Clone,
    {
        debug_assert_eq!(names.len(), found.len());
        if names.len() > MAX_NAMES_PER_WALK || self.has_copied_merge() {
            return crate::jq::document::find_cursors_one_by_one(self, names, found);
        }
        // STYLE-0013-TAIL: `find_cursor_counted`'s walk for several names, exempt for its reason: the
        // zero-member `{,}` needs the container cursor this walk never receives, and is closed where
        // the array of reads is answered (`comma_field_reads`, as at the `Expr::Field` arm, #2594).
        // (key's own text start, value's BP rank, is this field the object's first) of each
        // name's winner so far; its value cursor goes in `found`.
        let mut winners = [(0usize, 0usize, false); MAX_NAMES_PER_WALK];
        let mut name_has_special = [false; MAX_NAMES_PER_WALK];
        for (slot, &name) in name_has_special.iter_mut().zip(names.iter()) {
            *slot = name.as_bytes().iter().any(|&b| b == b'"' || b == b'\\');
        }
        for slot in found.iter_mut() {
            *slot = None;
        }
        let mut fields = *self;
        let mut last_value_cursor: Option<JsonCursor<'a, W>> = None;
        let mut index = 0usize;
        let mut key_rank: usize = match fields.current() {
            Some(first_key) => first_key.index.bp().rank1(first_key.bp_pos),
            None => 0,
        };
        while let Some((field, rest)) = fields.uncons() {
            let key_cursor = field.key_cursor();
            let Some(key_pos) = key_cursor.index.ib_select1_sequential(key_rank) else {
                return (Err(fields.malformed_member_error()), 0);
            };
            if key_cursor.text.get(key_pos) != Some(&b'"') {
                return (Err(fields.malformed_member_error()), 0);
            }
            let key_str = JsonString {
                text: key_cursor.text,
                start: key_pos,
            };
            let val_cursor = field.value_cursor();
            for (i, &name) in names.iter().enumerate() {
                let matched = if name_has_special[i] {
                    key_str.as_str().is_ok_and(|k| k == name)
                } else {
                    key_str.decodes_to_plain(name)
                };
                if matched {
                    let val_rank = key_rank + ((val_cursor.bp_pos - key_cursor.bp_pos) >> 1);
                    winners[i] = (key_pos, val_rank, index == 0);
                    found[i] = Some(val_cursor);
                }
            }
            if let Some(next_key) = rest.current() {
                key_rank += (next_key.bp_pos - key_cursor.bp_pos) >> 1;
            }
            last_value_cursor = Some(val_cursor);
            fields = rest;
            index += 1;
        }
        // #7448: the unpaired lone child of a one-member object, as in `find`.
        if fields.ends_unpaired() {
            return (Err(fields.malformed_member_error()), 0);
        }
        // STYLE-0013: as `find_cursor_counted`'s own exemption -- only each winner's `key_start` is
        // kept, and the check is deferred to the last-write-wins field of each name alone.
        for (slot, &(key_start, val_rank, is_first)) in found.iter().zip(winners.iter()) {
            let Some(value_cursor) = slot else { continue };
            let comma_expected = if is_first { None } else { Some(b',') };
            if !preceding_gap_ok(value_cursor.text(), key_start, comma_expected) {
                return (Err(EvalError::malformed_json_text(value_cursor.text())), 0);
            }
            if let Some(value_start) = value_cursor.index.ib_select1_sequential(val_rank) {
                if !preceding_gap_ok(value_cursor.text(), value_start, Some(b':')) {
                    return (Err(EvalError::malformed_json_text(value_cursor.text())), 0);
                }
            }
        }
        if let Some(last) = last_value_cursor {
            if !trailing_element_gap_ok(&last, b'}') {
                return (Err(EvalError::malformed_json_text(last.text())), 0);
            }
        }
        (Ok(()), index)
    }
}

/// The most names [`JsonFields::find_cursors_counted`] looks up in its one walk; a longer list is
/// looked up a name at a time.
const MAX_NAMES_PER_WALK: usize = 8;

/// [`key_is_malformed`](crate::jq::document::key_is_malformed) for a JSON key, without decoding it (#7260): its `decoded_key_str` answers
/// `Ok(None)`, the grammar fault, exactly for a key that is not a string, and a string's decode
/// (`Ok` or the #1247 `Err`) is not that. A field lookup asked it of every key it walked, which
/// decoded each one a second time.
#[cfg(test)]
#[inline]
fn json_key_is_malformed<W>(key: &StandardJson<'_, W>) -> bool {
    !matches!(key, StandardJson::String(_))
}

impl<'a, W: AsRef<[u64]>> Iterator for JsonFields<'a, W> {
    type Item = JsonField<'a, W>;

    fn next(&mut self) -> Option<Self::Item> {
        let (field, rest) = self.uncons()?;
        *self = rest;
        Some(field)
    }
}

// ============================================================================
// JsonField: A single key-value pair
// ============================================================================

/// A single field in a JSON object.
#[derive(Debug)]
pub struct JsonField<'a, W = Vec<u64>> {
    key_cursor: JsonCursor<'a, W>,
    value_cursor: JsonCursor<'a, W>,
}

// Manual Clone/Copy impl since JsonCursor is Copy
impl<W> Clone for JsonField<'_, W> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<W> Copy for JsonField<'_, W> {}

impl<'a, W: AsRef<[u64]>> JsonField<'a, W> {
    /// Get the field key.
    ///
    /// A well-formed JSON object's key is always a string, but this
    /// method doesn't itself enforce that (#1995) -- a lazily-indexed
    /// document can present a non-string key (`{"a":1,123:2}`), which
    /// real jq rejects at parse time. Callers that need this distinction
    /// (`find`/`find_cursor`, both in this file) check for it explicitly.
    #[inline]
    pub fn key(&self) -> StandardJson<'a, W> {
        self.key_cursor.value()
    }

    /// Get the field value.
    #[inline]
    pub fn value(&self) -> StandardJson<'a, W> {
        self.value_cursor.value()
    }

    /// Get the value cursor directly.
    ///
    /// This allows access to the cursor for lazy value handling.
    #[inline]
    pub fn value_cursor(&self) -> JsonCursor<'a, W> {
        self.value_cursor
    }

    /// Get the key cursor directly.
    ///
    /// This allows raw-byte access to the key (`raw_bytes()`) without
    /// decoding through `StandardJson::String` first.
    #[inline]
    pub fn key_cursor(&self) -> JsonCursor<'a, W> {
        self.key_cursor
    }
}

// ============================================================================
// JsonElements: Immutable iteration over array elements
// ============================================================================

/// Immutable "list" of JSON array elements.
///
/// Use `uncons()` to get the first element and the remaining elements,
/// or `is_empty()` to check if there are no more elements.
///
/// This is `Copy` because it just holds a cursor position.
///
/// # Iteration Model
///
/// `JsonElements` holds a cursor pointing to the current element (or None if empty).
/// Each `uncons` returns the element value and a new `JsonElements` pointing
/// to the next element (or empty if no more elements).
pub struct JsonElements<'a, W = Vec<u64>> {
    /// The current element's cursor, or `None` once exhausted -- or a tagged
    /// empty array's own cursor. Same encoding and same reading rules as
    /// [`JsonFields`]'s slot (#3180).
    slot: Option<JsonCursor<'a, W>>,
}

// Manual Clone/Copy impl since JsonCursor is Copy
impl<W> Clone for JsonElements<'_, W> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<W> Copy for JsonElements<'_, W> {}

/// See [`JsonFields`]'s `Debug` (#3180).
impl<W: core::fmt::Debug> core::fmt::Debug for JsonElements<'_, W> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut shown = f.debug_struct("JsonElements");
        shown.field("element_cursor", &self.current());
        if self.empty_container().is_some() {
            shown.field("empty_container", &true);
        }
        shown.finish()
    }
}

impl<'a, W> JsonElements<'a, W> {
    /// See [`JsonFields::current`].
    #[inline(always)]
    fn current(&self) -> Option<JsonCursor<'a, W>> {
        slot_current(self.slot)
    }

    /// See [`JsonFields::empty_container`].
    #[inline]
    fn empty_container(&self) -> Option<JsonCursor<'a, W>> {
        slot_empty_container(self.slot)
    }
}

impl<'a, W: AsRef<[u64]>> JsonElements<'a, W> {
    /// Create a new JsonElements from an array cursor.
    fn from_array_cursor(array_cursor: JsonCursor<'a, W>) -> Self {
        Self {
            slot: container_slot(array_cursor),
        }
    }

    /// Check if there are no more elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.current().is_none()
    }

    /// See [`JsonFields::document_text`].
    pub(crate) fn document_text(&self) -> Option<&'a [u8]> {
        self.slot.map(|c| c.text)
    }

    /// The cursor of the array this element list belongs to, but **only**
    /// while the list still stands at that array's first element (#2889) --
    /// [`JsonFields::whole_container_cursor`]'s twin, with the same
    /// first-child rule, the same reasons for it, the same answer for an
    /// array empty from the start (#3180), and the same `pub(crate)`.
    #[inline]
    pub(crate) fn whole_container_cursor(&self) -> Option<JsonCursor<'a, W>> {
        if let Some(container) = self.empty_container() {
            return Some(container);
        }
        let child = self.current()?;
        let container = child.parent()?;
        (container.first_child()?.bp_pos == child.bp_pos).then_some(container)
    }

    /// Get the first element and the remaining elements.
    ///
    /// Returns `None` if there are no more elements.
    pub fn uncons(&self) -> Option<(StandardJson<'a, W>, Self)> {
        let element_cursor = self.current()?;

        let rest = JsonElements {
            slot: element_cursor.next_sibling(),
        };

        let value = element_cursor.value();
        Some((value, rest))
    }

    /// Get the first element's cursor and the remaining elements.
    ///
    /// This is like `uncons` but returns the cursor instead of the value.
    /// Useful for lazy evaluation where you want to defer calling `value()`.
    pub fn uncons_cursor(&self) -> Option<(JsonCursor<'a, W>, Self)> {
        let element_cursor = self.current()?;

        let rest = JsonElements {
            slot: element_cursor.next_sibling(),
        };

        Some((element_cursor, rest))
    }

    /// Get element by index (slow path).
    ///
    /// Note: This is O(n) as it iterates through elements, calling `value()`
    /// for each intermediate element.
    ///
    /// For better performance with random access, use [`get_fast`](Self::get_fast) which
    /// only calls `value()` on the target element.
    pub fn get(&self, index: usize) -> Option<StandardJson<'a, W>> {
        let mut elements = *self;
        for _ in 0..index {
            let (_, rest) = elements.uncons()?;
            elements = rest;
        }
        elements.uncons().map(|(elem, _)| elem)
    }

    /// Get element by index (fast path for random access).
    ///
    /// This method navigates to the target element using only BP operations
    /// (`next_sibling`), avoiding expensive `text_position()` calls for
    /// intermediate elements.
    ///
    /// Complexity: O(n) BP operations + O(log n) IB select for final element.
    /// This is faster than `get()` which does O(n) IB selects.
    #[inline]
    pub fn get_fast(&self, index: usize) -> Option<StandardJson<'a, W>> {
        let mut cursor = self.current()?;

        // Navigate to the target element using only BP operations
        for _ in 0..index {
            cursor = cursor.next_sibling()?;
        }

        // Only call value() (which uses text_position/ib_select) on the target
        Some(cursor.value())
    }

    /// Whether every remaining element in this array has a structural tag of JSON object (`{`) or
    /// `null` (#8650), walked via BP sibling hops without decoding any element's contents.
    pub fn all_elements_object_or_null(&self) -> bool {
        let Some(mut cursor) = self.current() else {
            return true;
        };
        let saved_hint = cursor.index.seq_hint.get();
        let mut all_ok = true;
        loop {
            if !cursor.is_object_or_null_tag() {
                all_ok = false;
                break;
            }
            match cursor.next_sibling() {
                Some(next) => cursor = next,
                None => break,
            }
        }
        cursor.index.seq_hint.set(saved_hint);
        all_ok
    }
}

impl<'a, W: AsRef<[u64]>> Iterator for JsonElements<'a, W> {
    type Item = StandardJson<'a, W>;

    fn next(&mut self) -> Option<Self::Item> {
        let (elem, rest) = self.uncons()?;
        *self = rest;
        Some(elem)
    }
}

// ============================================================================
// ElementCursorIter: Iterator over element cursors
// ============================================================================

/// Iterator that yields cursors for each array element.
///
/// Unlike `JsonElements` which yields `StandardJson` values, this iterator
/// yields `JsonCursor` values, allowing lazy evaluation of element values.
#[derive(Clone, Copy, Debug)]
pub struct ElementCursorIter<'a, W = Vec<u64>> {
    elements: JsonElements<'a, W>,
}

impl<'a, W: AsRef<[u64]>> ElementCursorIter<'a, W> {
    /// Create a new cursor iterator from JsonElements.
    pub fn new(elements: JsonElements<'a, W>) -> Self {
        Self { elements }
    }
}

impl<'a, W: AsRef<[u64]>> Iterator for ElementCursorIter<'a, W> {
    type Item = JsonCursor<'a, W>;

    fn next(&mut self) -> Option<Self::Item> {
        let (cursor, rest) = self.elements.uncons_cursor()?;
        self.elements = rest;
        Some(cursor)
    }
}

impl<'a, W: AsRef<[u64]>> JsonElements<'a, W> {
    /// Get an iterator over element cursors.
    ///
    /// This allows iterating over array elements while keeping them as
    /// lazy cursor references, deferring value evaluation until needed.
    pub fn cursor_iter(self) -> ElementCursorIter<'a, W> {
        ElementCursorIter::new(self)
    }
}

// ============================================================================
// JsonString: Lazy string decoding
// ============================================================================

/// A JSON string that hasn't been decoded yet.
///
/// Call `as_str()` to decode escape sequences and get the string value.
#[derive(Clone, Copy, Debug)]
pub struct JsonString<'a> {
    text: &'a [u8],
    start: usize,
}

impl<'a> JsonString<'a> {
    /// The byte offset of the opening quote in the document text.
    ///
    /// Lets a caller that already resolved this string via
    /// [`JsonCursor::value`] reuse that position (e.g. for a delimiter gap
    /// check, #1643) instead of paying for another `text_position()` --
    /// itself a rank/select lookup, not free -- to re-derive it.
    #[inline]
    pub fn start(&self) -> usize {
        self.start
    }

    /// The whole document buffer this string lies in.
    #[inline]
    pub(crate) fn document_text(&self) -> &'a [u8] {
        self.text
    }

    /// The byte offset immediately past the closing quote in the document
    /// text -- a forward scan bounded by this string's own length, not a
    /// rank/select lookup. Lets a caller that only has this key (not the
    /// value that follows it) check the delimiter *forward* from here
    /// instead of resolving the next sibling's `text_position()`, the
    /// exact per-field cost `uncons_key()` exists to avoid (#1677/#1514).
    #[inline]
    pub fn end(&self) -> usize {
        self.find_end()
    }

    /// Get the raw bytes including quotes.
    pub fn raw_bytes(&self) -> &'a [u8] {
        let end = self.find_end();
        &self.text[self.start..end]
    }

    /// The raw source span (quotes included), whether it contains a
    /// backslash escape, and whether it contains a raw DEL byte (`0x7f`),
    /// in a single scan.
    ///
    /// A caller that needs several of these -- the JSON printer, which
    /// writes the span verbatim when nothing needs decoding, and the
    /// duplicate-key probe (#1385), which may compare raw spans only while
    /// nothing is escaped -- would otherwise pay separate passes over the
    /// same bytes: [`raw_bytes`](Self::raw_bytes) scans for the closing
    /// quote, `contains(&b'\\')` scans again, and a DEL check would be a
    /// third. The quote scan already visits every byte to recognise a
    /// backslash and skip what it escapes, so reporting both is free.
    /// Measured worth 7-10% of `sjq '.'` on a 10 MB document (the escape
    /// flag alone), which is the entire cost of the probe.
    ///
    /// `has_del` exists for #2591: DEL is legal raw (unescaped) JSON source,
    /// but jq's own escape table (unlike yq's) still escapes it to
    /// `\u007f` on output -- a span with no backslash is *not* safe to echo
    /// verbatim under jq's convention if it also contains a raw DEL byte.
    /// Never part of a multi-byte UTF-8 sequence (every continuation/lead
    /// byte is `>= 0x80`), so a bare byte-equality check is correct with no
    /// encoding awareness needed.
    #[inline]
    pub fn raw_and_escaped(&self) -> (&'a [u8], bool, bool) {
        let bytes = self.text;
        let mut i = self.start + 1; // skip the opening quote
                                    // Fast scalar prefix for plain short keys/strings (<= 24 bytes): no
                                    // escape-state tracking inside the loop; any backslash, DEL, or longer
                                    // string hands off to the cold 8-byte SWAR scanner.
        let limit = (i + 24).min(bytes.len());
        while i < limit {
            match bytes[i] {
                b'"' => return (&bytes[self.start..=i], false, false),
                b'\\' | 0x7f => return raw_and_escaped_long(bytes, self.start, i),
                _ => i += 1,
            }
        }
        raw_and_escaped_long(bytes, self.start, i)
    }

    /// Decode the string value.
    ///
    /// Returns a `Cow::Borrowed` for strings without escapes (zero-copy),
    /// or a `Cow::Owned` for strings that need escape decoding.
    ///
    /// Returns an error if the string contains invalid escape sequences
    /// or invalid UTF-8.
    pub fn as_str(&self) -> Result<Cow<'a, str>, JsonError> {
        // Skip opening quote. The scan for the closing quote already meets every backslash, so
        // it reports whether there was one rather than a second pass searching the same bytes
        // for it (#5594).
        let start = self.start + 1;
        let (end, escaped) = self.find_string_end_and_escape();

        let bytes = &self.text[start..end];

        // Check if we need to decode escapes
        if !escaped {
            // No escapes - can return directly (zero-copy)
            let s = core::str::from_utf8(bytes).map_err(|_| JsonError::InvalidUtf8)?;
            Ok(Cow::Borrowed(s))
        } else {
            // Has escapes - need to decode
            decode_escapes(bytes).map(Cow::Owned)
        }
    }

    /// Whether the string decodes to `name`: `self.as_str().is_ok_and(|k| k == name)`, without
    /// decoding a key that cannot match (#7260).
    ///
    /// A field lookup compares every key of the object, and decoding one means scanning it to
    /// its closing quote and checking it for UTF-8. Up to the first byte where the text and
    /// `name` differ there is no backslash (`name` has none), so the decoded string agrees with
    /// the text there and differs from `name` at that byte, unless the byte is a backslash
    /// that may decode to it. Only that case, and a `name` holding a quote or backslash, decode.
    #[inline]
    pub fn decodes_to(&self, name: &str) -> bool {
        let want = name.as_bytes();
        if want.iter().any(|&b| b == b'"' || b == b'\\') {
            return self.as_str().is_ok_and(|k| k == name);
        }
        self.decodes_to_plain(name)
    }

    /// [`decodes_to`](Self::decodes_to) when the caller has already verified
    /// `name` contains neither `"` nor `\`.
    #[inline]
    fn decodes_to_plain(&self, name: &str) -> bool {
        let want = name.as_bytes();
        let body = self.text.get(self.start + 1..).unwrap_or_default();
        // Fast hit: exact raw slice match immediately followed by closing `"`.
        // Since `want` holds no `"` or `\`, the matched bytes contain no escapes.
        if body.len() > want.len() && body[want.len()] == b'"' && &body[..want.len()] == want {
            return true;
        }
        // Fast byte-0 reject for the ~90% of non-matching keys in a field walk.
        if let Some(&w0) = want.first() {
            if let Some(&b0) = body.first() {
                if b0 != w0 && b0 != b'\\' {
                    return false;
                }
            }
        }
        let common = body.iter().zip(want).take_while(|(a, b)| a == b).count();
        match body.get(common) {
            // An escape where the text leaves `name` may still decode to it.
            Some(b'\\') => self.as_str().is_ok_and(|k| k == name),
            // The whole of `name`, then the closing quote (or the end of an unclosed text,
            // which `as_str` reads as the string's end).
            Some(b'"') | None => common == want.len(),
            // The text goes on past `name`, or differs from it at a byte that is itself.
            Some(_) => false,
        }
    }

    fn find_end(&self) -> usize {
        // Include the closing quote, but never run past the text: a string
        // that never closes makes `find_string_end` return `text.len()`, and
        // `+ 1` would then slice one byte past the buffer (#5541). The span
        // ends at end-of-text instead, so the caller's delimiter check sees
        // no closing byte after it and reports the malformed document.
        (self.find_string_end() + 1).min(self.text.len())
    }

    fn find_string_end(&self) -> usize {
        self.find_string_end_and_escape().0
    }

    /// [`find_string_end`](Self::find_string_end), and whether the string holds a backslash.
    #[inline]
    fn find_string_end_and_escape(&self) -> (usize, bool) {
        let bytes = self.text;
        let mut i = self.start + 1; // Skip opening quote
        let limit = (i + 24).min(bytes.len());
        while i < limit {
            match bytes[i] {
                b'"' => return (i, false),
                b'\\' => return find_string_end_and_escape_long(bytes, i),
                _ => i += 1,
            }
        }
        find_string_end_and_escape_long(bytes, i)
    }
}

#[cold]
#[inline(never)]
fn raw_and_escaped_long(bytes: &[u8], start: usize, mut i: usize) -> (&[u8], bool, bool) {
    let mut escaped = false;
    let mut has_del = false;
    let len = bytes.len();
    while i + 8 <= len {
        let mut adv = 0usize;
        for chunk in bytes[i..].chunks_exact(8) {
            let w = u64::from_le_bytes(chunk.try_into().unwrap());
            let m = swar_has_byte(w, b'"') | swar_has_byte(w, b'\\') | swar_has_byte(w, 0x7f);
            if m != 0 {
                adv += (m.trailing_zeros() >> 3) as usize;
                break;
            }
            adv += 8;
        }
        i += adv;
        if i >= len {
            return (&bytes[start..], escaped, has_del);
        }
        match bytes[i] {
            b'"' => return (&bytes[start..=i], escaped, has_del),
            b'\\' => {
                escaped = true;
                i += 2;
            }
            0x7f => {
                has_del = true;
                i += 1;
            }
            _ => break,
        }
    }
    while i < len {
        match bytes[i] {
            b'"' => return (&bytes[start..=i], escaped, has_del),
            b'\\' => {
                escaped = true;
                i += 2;
            }
            0x7f => {
                has_del = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    (&bytes[start..], escaped, has_del)
}

#[cold]
#[inline(never)]
fn find_string_end_and_escape_long(bytes: &[u8], mut i: usize) -> (usize, bool) {
    let mut escaped = false;
    let len = bytes.len();
    while i + 8 <= len {
        let mut adv = 0usize;
        for chunk in bytes[i..].chunks_exact(8) {
            let w = u64::from_le_bytes(chunk.try_into().unwrap());
            let m = swar_has_byte(w, b'"') | swar_has_byte(w, b'\\');
            if m != 0 {
                adv += (m.trailing_zeros() >> 3) as usize;
                break;
            }
            adv += 8;
        }
        i += adv;
        if i >= len {
            return (len, escaped);
        }
        match bytes[i] {
            b'"' => return (i, escaped),
            b'\\' => {
                escaped = true;
                i += 2;
            }
            _ => break,
        }
    }
    while i < len {
        match bytes[i] {
            b'"' => return (i, escaped),
            b'\\' => {
                escaped = true;
                i += 2;
            }
            _ => i += 1,
        }
    }
    (len, escaped)
}

/// SWAR zero-byte test: non-zero iff `v` contains a zero byte, with its lowest
/// set bit at `7 + 8 * k` for the first matching byte `k`.
#[inline(always)]
const fn swar_has_zero(v: u64) -> u64 {
    v.wrapping_sub(0x0101_0101_0101_0101) & !v & 0x8080_8080_8080_8080
}

/// SWAR byte-match test: non-zero iff `w` (little-endian 8 bytes) contains `b`,
/// with its lowest set bit at `7 + 8 * k` for the first matching byte `k`.
#[inline(always)]
const fn swar_has_byte(w: u64, b: u8) -> u64 {
    swar_has_zero(w ^ (0x0101_0101_0101_0101u64.wrapping_mul(b as u64)))
}

/// Safe sink for [`decode_escapes_sink`], letting [`decode_escapes`] build a
/// `String` directly in one UTF-8 validation pass while
/// [`decode_escapes_into`] writes raw bytes for the UTF-8 repair path.
trait EscapeSink {
    fn push_ascii(&mut self, b: u8);
    fn push_char(&mut self, c: char);
    fn push_literal_chunk(&mut self, chunk: &[u8]) -> Result<(), JsonError>;
}

impl EscapeSink for String {
    #[inline(always)]
    fn push_ascii(&mut self, b: u8) {
        self.push(b as char);
    }

    #[inline(always)]
    fn push_char(&mut self, c: char) {
        self.push(c);
    }

    #[inline(always)]
    fn push_literal_chunk(&mut self, chunk: &[u8]) -> Result<(), JsonError> {
        let s = core::str::from_utf8(chunk).map_err(|_| JsonError::InvalidUtf8)?;
        self.push_str(s);
        Ok(())
    }
}

struct RawByteSink<'a, const VALIDATE_UTF8: bool>(&'a mut Vec<u8>);

impl<const VALIDATE_UTF8: bool> EscapeSink for RawByteSink<'_, VALIDATE_UTF8> {
    #[inline(always)]
    fn push_ascii(&mut self, b: u8) {
        self.0.push(b);
    }

    #[inline(always)]
    fn push_char(&mut self, c: char) {
        let mut buf = [0u8; 4];
        self.0.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }

    #[inline(always)]
    fn push_literal_chunk(&mut self, chunk: &[u8]) -> Result<(), JsonError> {
        if VALIDATE_UTF8 && core::str::from_utf8(chunk).is_err() {
            return Err(JsonError::InvalidUtf8);
        }
        self.0.extend_from_slice(chunk);
        Ok(())
    }
}

/// Decode JSON string escape sequences for raw unquoted string bytes.
///
/// Exposed for `--stream` so valid escaped strings are unescaped directly
/// without allocating a quoted copy or building a throwaway [`JsonIndex`].
#[doc(hidden)]
#[inline]
pub fn decode_json_string_escapes(bytes: &[u8]) -> Result<String, JsonError> {
    decode_escapes(bytes)
}

/// Decode JSON string escape sequences directly into a `String` in a single
/// UTF-8 validation pass (zero `unsafe`).
///
/// Handles: \\, \", \/, \b, \f, \n, \r, \t, and \uXXXX (including surrogate pairs)
fn decode_escapes(bytes: &[u8]) -> Result<String, JsonError> {
    let mut out = String::with_capacity(bytes.len());
    decode_escapes_sink(bytes, &mut out)?;
    Ok(out)
}

/// The shared core of [`decode_escapes`], writing *bytes* rather than a
/// `String` so a caller holding text that is not (yet) valid UTF-8 can still
/// use it.
///
/// `VALIDATE_UTF8` selects between strict UTF-8 checking and the raw-byte
/// passthrough used by `jq::utf8_document`'s per-string repair (#1743).
pub(crate) fn decode_escapes_into<const VALIDATE_UTF8: bool>(
    bytes: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), JsonError> {
    decode_escapes_sink(bytes, &mut RawByteSink::<VALIDATE_UTF8>(out))
}

fn decode_escapes_sink<S: EscapeSink>(bytes: &[u8], result: &mut S) -> Result<(), JsonError> {
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if bytes[i] == b'\\' {
            if i + 1 >= len {
                return Err(JsonError::InvalidEscape);
            }
            i += 1;
            match bytes[i] {
                b'"' => result.push_ascii(b'"'),
                b'\\' => result.push_ascii(b'\\'),
                b'/' => result.push_ascii(b'/'),
                b'b' => result.push_ascii(0x08), // backspace
                b'f' => result.push_ascii(0x0C), // form feed
                b'n' => result.push_ascii(b'\n'),
                b'r' => result.push_ascii(b'\r'),
                b't' => result.push_ascii(b'\t'),
                b'u' => {
                    // Unicode escape: \uXXXX
                    if i + 4 >= len {
                        return Err(JsonError::InvalidUnicodeEscape);
                    }
                    let hex = &bytes[i + 1..i + 5];
                    let codepoint = parse_hex4(hex)?;
                    i += 4;

                    // Check for surrogate pair
                    if (0xD800..=0xDBFF).contains(&codepoint) {
                        // High surrogate - must be followed by low surrogate
                        if i + 6 < len && bytes[i + 1] == b'\\' && bytes[i + 2] == b'u' {
                            let low_hex = &bytes[i + 3..i + 7];
                            let low = parse_hex4(low_hex)?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                // Valid surrogate pair
                                let cp = 0x10000
                                    + ((codepoint as u32 - 0xD800) << 10)
                                    + (low as u32 - 0xDC00);
                                if let Some(c) = char::from_u32(cp) {
                                    result.push_char(c);
                                    i += 6; // Skip \uXXXX for low surrogate
                                } else {
                                    return Err(JsonError::InvalidUnicodeEscape);
                                }
                            } else {
                                return Err(JsonError::InvalidUnicodeEscape);
                            }
                        } else {
                            return Err(JsonError::InvalidUnicodeEscape);
                        }
                    } else if (0xDC00..=0xDFFF).contains(&codepoint) {
                        // #2008: an unpaired *low* surrogate (`\uDC00`-`\uDFFF`)
                        // is a different case from the unpaired *high*
                        // surrogate arm above -- real jq 1.7.1 doesn't reject
                        // this one at all: it accepts the document and
                        // substitutes U+FFFD (confirmed live: `{"a":"\udc00"}`
                        // decodes to `{"a":"�"}`, exit 0). Substituting
                        // here rather than erroring matches that, where the
                        // high-surrogate arm's `Err` (falling back to the raw
                        // span) remains the already-documented leniency for
                        // the case jq genuinely does reject.
                        result.push_char('\u{FFFD}');
                    } else {
                        // Regular BMP character: codepoint is a u16 (from
                        // parse_hex4) outside 0xD800-0xDFFF (both arms above
                        // already cover that whole range), so it's always a
                        // valid char and this can't fail.
                        result.push_char(
                            char::from_u32(codepoint as u32)
                                .expect("non-surrogate u16 is always a valid char"),
                        );
                    }
                }
                _ => return Err(JsonError::InvalidEscape),
            }
            i += 1;
        } else {
            // Regular UTF-8 byte - SWAR scan 8 bytes at a time until next backslash or end
            let start = i;
            let mut adv = 0usize;
            for chunk in bytes[i..].chunks_exact(8) {
                let w = u64::from_le_bytes(chunk.try_into().unwrap());
                let m = swar_has_byte(w, b'\\');
                if m != 0 {
                    adv += (m.trailing_zeros() >> 3) as usize;
                    break;
                }
                adv += 8;
            }
            i += adv;
            while i < len && bytes[i] != b'\\' {
                i += 1;
            }
            result.push_literal_chunk(&bytes[start..i])?;
        }
    }

    Ok(())
}

/// 256-byte lookup table mapping ASCII hex digits to `0..=15` and all other
/// bytes to `0xFF`.
const HEX_LUT: [u8; 256] = {
    let mut lut = [0xFFu8; 256];
    let mut b = b'0';
    while b <= b'9' {
        lut[b as usize] = b - b'0';
        b += 1;
    }
    let mut b = b'a';
    while b <= b'f' {
        lut[b as usize] = b - b'a' + 10;
        b += 1;
    }
    let mut b = b'A';
    while b <= b'F' {
        lut[b as usize] = b - b'A' + 10;
        b += 1;
    }
    lut
};

/// Parse 4 hex digits into a u16 using a single branch on the 4-byte LUT mask.
#[inline]
fn parse_hex4(hex: &[u8]) -> Result<u16, JsonError> {
    let [h0, h1, h2, h3] = *hex else {
        return Err(JsonError::InvalidUnicodeEscape);
    };
    let d0 = HEX_LUT[h0 as usize];
    let d1 = HEX_LUT[h1 as usize];
    let d2 = HEX_LUT[h2 as usize];
    let d3 = HEX_LUT[h3 as usize];
    if (d0 | d1 | d2 | d3) & 0xF0 != 0 {
        return Err(JsonError::InvalidUnicodeEscape);
    }
    Ok(((d0 as u16) << 12) | ((d1 as u16) << 8) | ((d2 as u16) << 4) | (d3 as u16))
}

/// Decodes a JSON object key under yq's JSON reader (`goccy/go-json`) rules (#8511): raw invalid
/// UTF-8 bytes become U+FFFD per byte (#4536) and unpaired UTF-16 surrogates become U+FFFD while
/// valid surrogate pairs join (#3589). Invalid escape introducers (`\q`) and non-hex/truncated
/// `\u` escapes (`\u00zz`, `\u12`) still return `Err`.
#[cold]
#[inline(never)]
fn decode_json_key_yq(s: &JsonString<'_>) -> Result<String, JsonError> {
    fn push_char(out: &mut Vec<u8>, c: char) {
        let mut buf = [0u8; 4];
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }

    let raw = s.raw_bytes();
    if raw.len() < 2 || raw[0] != b'"' || raw[raw.len() - 1] != b'"' {
        return Err(JsonError::InvalidEscape);
    }
    let repaired = crate::text::utf8::substitute_invalid_utf8_per_byte(&raw[1..raw.len() - 1]);
    let bytes = repaired.as_slice();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if i + 1 >= bytes.len() {
                return Err(JsonError::InvalidEscape);
            }
            i += 1;
            match bytes[i] {
                b'"' => out.push(b'"'),
                b'\\' => out.push(b'\\'),
                b'/' => out.push(b'/'),
                b'b' => out.push(0x08),
                b'f' => out.push(0x0C),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'u' => {
                    if i + 4 >= bytes.len() {
                        return Err(JsonError::InvalidUnicodeEscape);
                    }
                    let codepoint = parse_hex4(&bytes[i + 1..i + 5])?;
                    i += 4;
                    if (0xD800..=0xDBFF).contains(&codepoint) {
                        let low = match bytes.get(i + 1..) {
                            Some([b'\\', b'u', low_hex @ ..]) if low_hex.len() >= 4 => {
                                parse_hex4(&low_hex[..4])
                                    .ok()
                                    .filter(|low| (0xDC00..=0xDFFF).contains(low))
                            }
                            _ => None,
                        };
                        if let Some(low) = low {
                            let cp = 0x10000
                                + ((codepoint as u32 - 0xD800) << 10)
                                + (low as u32 - 0xDC00);
                            let c = char::from_u32(cp).ok_or(JsonError::InvalidUnicodeEscape)?;
                            push_char(&mut out, c);
                            i += 6;
                        } else {
                            // Unpaired high surrogate -> U+FFFD; do not consume following bytes so
                            // any malformed `\u` after it is still caught on the next iteration.
                            push_char(&mut out, '\u{FFFD}');
                        }
                    } else if (0xDC00..=0xDFFF).contains(&codepoint) {
                        push_char(&mut out, '\u{FFFD}');
                    } else {
                        push_char(
                            &mut out,
                            char::from_u32(codepoint as u32)
                                .expect("non-surrogate u16 is always a valid char"),
                        );
                    }
                }
                _ => return Err(JsonError::InvalidEscape),
            }
            i += 1;
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\\' {
                i += 1;
            }
            out.extend_from_slice(&bytes[start..i]);
        }
    }
    String::from_utf8(out).map_err(|_| JsonError::InvalidUtf8)
}

// ============================================================================
// JsonNumber: Lazy number parsing
// ============================================================================

/// Find the end of a JSON number literal starting at `start` in `text`.
///
/// `start` must point at a byte that begins a candidate number: `-`, an
/// ASCII digit, or -- real jq's own number reader is lenient beyond
/// strict JSON here -- a `.` immediately followed by a digit, or a `+`
/// (#2877). Returns `None` if the bytes at `start` don't actually form a
/// valid number token (`-e5`, `1e`, a bare `.`, `+-1`, ...). decNumber's
/// special words (`nan`, `-Infinity`) are not this function's: see
/// [`jq_number_token_end`], which tries this grammar first and then those.
///
/// Grammar: optional `-` or `+`; an integer part (0+ digits) and/or a
/// `.`-prefixed fractional part (`.` + 1+ digits) -- at least one of
/// the two must supply a digit, so a bare `.` alone is rejected, but a
/// leading-dot number (`.5`) is accepted; an optional `.`-fraction with
/// *zero* digits after it is also accepted when the integer part
/// already supplied one (`1.` -> `1`, matching real jq); an optional
/// exponent (`e`/`E`, optional sign, then 1+ digits) -- if the marker
/// is present but has no digit, the *whole* token is rejected, not
/// truncated before it, matching real jq rejecting `1e` outright rather
/// than accepting `1`. All confirmed live against jq 1.7.1.
///
/// **Only used for top-level document splitting** (the CLI's own
/// `find_json_values`, `src/bin/succinctly/jq_runner/json_split.rs`) -- a
/// malformed *top-level* input must error (#1171), matching real jq's
/// own behavior. Do **not** reuse this for a number reached while
/// materializing an already-recognized container's *nested* value: that
/// path has its own, deliberately more permissive established
/// precedent (`nested_number_span`, #966) of absorbing a malformed
/// trailing shape into one span and letting it fail to `Null` downstream
/// rather than erroring the whole document -- this stricter function
/// would instead truncate a span like `1.2.3` after `1.2`, silently
/// materializing the wrong, fabricated value `1.2` instead of `null`
/// (caught by review of #1171 before merge, 4 `#966` regression tests
/// failed).
///
/// One of (at least) three independent "find a JSON-ish number token's
/// boundaries" functions in the crate, each with a genuinely different
/// strictness grammar for its own caller (#1218) -- besides
/// `nested_number_span` above, see
/// [`crate::json::simple_light`]'s private `find_number_end` (backs the
/// separate `SimpleJsonIndex`, fully greedy). #1218's survey counted a
/// fourth, `jq_runner.rs`'s own `find_number_end`, which backed
/// `--argjson`'s leading-zero repair pass; #2052 deleted that pass and the
/// scanner with it. None delegate to any other; see #1218
/// for the full survey and why a blanket consolidation needs its own
/// design pass.
///
/// #2608 later added a fifth number-adjacent caller,
/// `scan_canonical_number` (this file) -- unlike the four above, it is
/// *not* independent: its span has no grammar difference from
/// `nested_number_span`'s own greedy `[0-9.eE+-]*` run (same permissive,
/// malformed-shape-absorbing contract). Since #3167 it reads jq's
/// canonical prefix in one pass and accepts it only where the greedy run
/// would end too, which it asks through `is_number_span_byte` -- the one
/// definition of that class, shared with `nested_number_span` and
/// `strict_number_end` -- rather than calling `nested_number_span` first.
/// Plain backticks, not an intra-doc link: this function is `pub` and
/// `is_jq_canonical_number` is `pub(crate)`, which rustdoc's
/// `private_intra_doc_links` lint rejects under CI's
/// `RUSTDOCFLAGS=-D warnings` -- `cargo doc --no-deps --all-features` has
/// failed on this branch since the link was added.
pub fn number_literal_end(text: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    // A leading `+` (#2877) is peeled exactly like `-`: `+X` is `X` in
    // jq, so the grammar below decides the rest either way, and a `+`
    // followed by nothing it accepts (`+`, `+-1`, `+x`) is rejected the
    // same way `-` alone is.
    if i < text.len() && (text[i] == b'-' || text[i] == b'+') {
        i += 1;
    }
    let int_start = i;
    while i < text.len() && text[i].is_ascii_digit() {
        i += 1;
    }
    let has_int_digit = i > int_start;
    let mut has_frac_digit = false;
    if i < text.len() && text[i] == b'.' {
        let frac_start = i + 1;
        let mut j = frac_start;
        while j < text.len() && text[j].is_ascii_digit() {
            j += 1;
        }
        has_frac_digit = j > frac_start;
        i = if has_frac_digit { j } else { i + 1 };
    }
    if !has_int_digit && !has_frac_digit {
        return None;
    }
    if i < text.len() && (text[i] == b'e' || text[i] == b'E') {
        let mut j = i + 1;
        if j < text.len() && (text[j] == b'+' || text[j] == b'-') {
            j += 1;
        }
        let exp_digit_start = j;
        while j < text.len() && text[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_digit_start {
            i = j;
        } else {
            return None;
        }
    }
    Some(i)
}

/// Where the JSON string literal starting at `start` ends.
///
/// `start` must index the opening `"`; the returned index is one past the
/// closing quote. `None` means the string is unterminated **or contains a
/// raw, unescaped control character** (`U+0000`-`U+001F`).
///
/// Rejecting the control character here is what makes the CLI's document
/// splitter match real jq, which refuses `["a<TAB>b"]` on every input path
/// with `Invalid string: control characters from U+0000 through U+001F must
/// be escaped` (jq 1.7.1). `0x7F` (DEL) is deliberately *accepted*: jq's own
/// check compares a signed char, so only `0x00`-`0x1F` fail it -- a full
/// `0x00`-`0x7F` sweep against jq 1.7.1 confirms exactly that split, with no
/// per-byte exceptions to model (#2878).
///
/// Companion to [`number_literal_end`], and used by the same **top-level
/// document splitting** caller (`find_json_values` /
/// `scan_one_json_token` / [`container_end`], in
/// `src/bin/succinctly/jq_runner/json_split.rs`), for the same reason: one validated
/// implementation instead of independently-maintained copies. It lives in
/// the library rather than beside its caller because `crate::util` is
/// `pub(crate)`, so the SIMD scanner below is not reachable from the binary.
///
/// This does **not** make the splitter a validator. "Ends" stays structural
/// everywhere else -- `{"a":1 xyz}` still scans as one token and `{invalid}`
/// is still accepted document-wide (a deliberate, cost-driven divergence
/// recorded in `docs/compliance/jq/limitations.md`). The control-character
/// rule is affordable precisely because it rides a scan that already
/// inspects every byte of every string, so it costs no extra pass.
///
/// The scan delegates to [`crate::util::simd::escape::find_json_escape`],
/// whose predicate (`"`, `\`, or `< 0x20`) is already exactly this
/// function's three-way question, at 16-32 bytes per iteration instead of
/// the byte-at-a-time loop this replaced. The scanner sees the *rest of the
/// document*, not the string, so its length-vs-scalar threshold never fires
/// here and one SIMD chunk resolves every string shorter than the chunk: the
/// cost per string is flat, and dominated by the chunk's fixed cost rather
/// than by the bytes scanned. On x86_64 that reads as slightly *more*
/// instructions than the scalar loop on short-string documents (+2.2% on
/// the perf guard's `users_keys_unsorted` row) while running faster in
/// wall-clock time on every shape measured, so it is left alone there. On
/// aarch64 the same flat cost is a latency chain (NEON compare, movemask,
/// vector-to-GPR transfer) that a short scalar loop beats, so the first
/// `STRING_SCALAR_PREFIX` bytes are probed a word at a time first -- see
/// `docs/optimizations/simd.md` § "Instruction counts vs wall-clock" (#2963)
/// for both measurements before moving that line.
///
/// `#[inline(always)]` is load-bearing, as it is on `find_json_escape`
/// (O3): the probe and the chunk path each materialise a set of constants,
/// and out of line they are rebuilt on every call -- one call per string
/// -- on top of a prologue and epilogue. Fat LTO stopped inlining this
/// function on its own once the probe was added, and the ARM64 perf guard
/// read the difference as +6.2% on `users_keys_unsorted`; inlined into the
/// splitter's loops the constants hoist and the per-string cost is the
/// probe itself. On x86_64 the same inlining reads -2.7% instructions on
/// that row and times neutral on a 7950X.
#[inline(always)]
pub fn string_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    string_literal_end_probed::<STRING_SCALAR_PREFIX>(bytes, start)
}

/// How many bytes [`string_literal_end`] probes with 64-bit word arithmetic
/// before handing the rest of the document to the SIMD scanner: a multiple
/// of 8, or zero to disable the probe.
#[cfg(target_arch = "aarch64")]
pub(crate) const STRING_SCALAR_PREFIX: usize = 8;
#[cfg(not(target_arch = "aarch64"))]
pub(crate) const STRING_SCALAR_PREFIX: usize = 0;

/// [`string_literal_end`] with the probe length as a parameter, so
/// both the probed and the unprobed path are testable on every architecture.
#[inline(always)]
pub(crate) fn string_literal_end_probed<const PREFIX: usize>(
    bytes: &[u8],
    start: usize,
) -> Option<usize> {
    debug_assert_eq!(bytes.get(start), Some(&b'"'));
    let mut i = start + 1;
    loop {
        // `find_json_escape` returns `bytes.len()` when it finds nothing and
        // when `i` is already past the end, so the `\` -at-EOF case below
        // lands here as "unterminated" without a separate bounds check.
        let hit = next_string_special::<PREFIX>(bytes, i);
        match bytes.get(hit) {
            Some(b'"') => return Some(hit + 1),
            // Skip the escaped byte. A `\` as the final byte pushes `i` past
            // the end, which the fast-exit above turns into `None`.
            Some(b'\\') => i = hit + 2,
            // A raw control character: the whole string is rejected.
            Some(_) => return None,
            // Ran off the end without a closing quote.
            None => return None,
        }
    }
}

/// The index of the first `"`, `\` or control byte at or after `i`, or
/// `bytes.len()`: `find_json_escape`, behind a word-at-a-time probe of the
/// first `PREFIX` bytes.
///
/// The probe is O3's own finding (#87: "scalar is faster for tails shorter
/// than 16 bytes") applied where the scanner's threshold cannot express it.
/// That threshold compares against the *buffer* remainder, and here the
/// buffer is the whole document, so from inside a string it is never short;
/// the string is. Resolving the first few bytes in general registers settles
/// most strings of a small-record document (84% of the perf guard's `users`
/// shape are 8 bytes or shorter) without a SIMD chunk whose result must
/// travel back from a vector register before the next string can start. A
/// string longer than the probe pays the probe and then the chunk from
/// `i + PREFIX` on, which skips the bytes already checked.
///
/// The probe is one 64-bit load per 8 bytes and a handful of ALU ops
/// ([`word_special_mask`]), not a byte loop: a byte loop over the same
/// window read +8.8% on the perf guard's ARM64 instruction count for the
/// wall-clock win, and the guard cannot see the latter (#2963).
///
/// Fewer than 8 bytes left at `i` (including `i` past the end, a `\` as the
/// last byte) skips the probe; the scanner's own tail handling and
/// past-the-end fast exit cover it.
#[inline(always)]
fn next_string_special<const PREFIX: usize>(bytes: &[u8], i: usize) -> usize {
    debug_assert!(
        PREFIX.is_multiple_of(8),
        "the probe is measured in 64-bit words"
    );
    if PREFIX > 0 {
        let mut at = i;
        while at + 8 <= bytes.len() && at < i + PREFIX {
            // `at + 8 <= len` was just checked, so the slice is in bounds.
            let word = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap_or([0; 8]));
            let mask = word_special_mask(word);
            if mask != 0 {
                // The lowest set bit is exact (see `word_special_mask`); it
                // is the high bit of the first special byte.
                return at + (mask.trailing_zeros() / 8) as usize;
            }
            at += 8;
        }
        return crate::util::simd::escape::find_json_escape(bytes, at);
    }
    crate::util::simd::escape::find_json_escape(bytes, i)
}

/// Find the end of the object or array that opens at `bytes[start]`.
///
/// Returns the index one past its matching close, or `None` for a `start` that
/// is not a `{` or `[` in `bytes`, or a container that is not closed before the end of `bytes` or holds a string with a raw
/// `U+0000`-`U+001F` byte.
///
/// This is the top-level document splitter's container walk
/// (`find_json_values`, `src/bin/succinctly/jq_runner/json_split.rs`). It is structural,
/// not a validator: only this container's own `open`/`close` pair moves the
/// depth (a `]` inside `{...}` is ignored), and string contents are skipped by
/// exactly [`string_literal_end`]'s rule -- the string ends at the first
/// unescaped `"`, a `\` skips the byte after it whatever it is, and a raw
/// control character rejects the whole string (#2878) -- so the two agree on
/// every input, which the tests sweep against the byte-at-a-time walk this
/// replaced.
///
/// **The walk is over a 64-byte mask, not bytes (#4177).** The byte loop paid a
/// three-way compare per byte plus a string-scan entry per string; on a wide or
/// record-shaped document that was ~10 `Ir` per input byte, 15-19% of a `jq -c .`
/// run once #4172 had removed the line counter. Here one block of `"`, `\`,
/// controls and the two brackets is classified once and every hit in it is
/// answered with a `trailing_zeros`; the bytes between hits are never visited,
/// and a short string costs a bit scan of a mask its neighbours already paid
/// for (the `SpecialMask` regime of #3340, extended to the brackets). The state
/// is `in_string`: outside a string `"` opens one and the brackets move `depth`
/// (a stray `\` or whitespace control is ignored, as the byte loop's `_ => {}`
/// did); inside one `"` closes it, `\` moves the cursor past the next byte
/// (carrying into the next block when the `\` is the block's last byte), a
/// control byte returns `None`, and a bracket is content.
///
/// A bracket inside a string is a hit the mask cannot tell apart from one
/// outside, and a string made of the container's own brackets is one loop
/// iteration per byte where `string_literal_end` skipped it in one call (+24%
/// on a 7950X, +60% on an M4 Pro against the byte loop). So the first bracket
/// seen inside a string swaps the block's mask for one without the brackets
/// (`classify_string_64`) until that string ends: ordinary strings never pay for
/// it, a bracket-dense one pays one more classification per block it spans, not
/// one hit per byte. Splitting the mask by state eagerly was measured and
/// rejected: it halved the gain on records, and a lazily narrowed mask kept as
/// a per-hit `cursor` shift (instead of clearing the lowest set bit) made short
/// plain strings 4-6% slower on the M4 Pro.
///
/// A partial final block is copied into a space-padded buffer with its high
/// bits masked off, so nothing past `bytes.len()` is read or reported.
/// `#[inline(never)]` keeps the loop out of its caller's register allocation
/// (#3350); the call is paid once per top-level container, never per byte.
/// Outcome of advancing a [`ContainerEndScanner`] across a prefix of a
/// top-level JSON container.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerScan {
    /// Matching close bracket not yet reached within the bytes supplied so far.
    Open,
    /// Container closed; the exclusive end offset of the container is stored.
    Closed(usize),
    /// A raw control byte (`< 0x20`) appeared inside a string literal, so the
    /// container is permanently rejected.
    Rejected,
}

/// Resumable state for [`container_end`], allowing callers that grow an input
/// buffer incrementally (such as windowed file readers) to scan newly appended
/// bytes without rescanning the prefix already examined.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct ContainerEndScanner {
    open: u8,
    close: u8,
    depth: usize,
    in_string: bool,
    skip_first: bool,
    base: usize,
    rejected: bool,
}

impl ContainerEndScanner {
    /// Begin scanning a container whose opening `{` or `[` sits at `start`.
    #[inline]
    pub fn new(open: u8, start: usize) -> Option<Self> {
        let close = match open {
            b'{' => b'}',
            b'[' => b']',
            _ => return None,
        };
        Some(Self {
            open,
            close,
            depth: 1,
            in_string: false,
            skip_first: false,
            base: start + 1,
            rejected: false,
        })
    }

    /// Byte offset up to which the scanner has already inspected input.
    #[inline]
    pub fn scanned_to(&self) -> usize {
        self.base
    }

    /// Advance the scan through `bytes` (whose prefix `..self.scanned_to()`
    /// must match the bytes previously scanned).
    #[inline(never)]
    pub fn advance(&mut self, bytes: &[u8]) -> ContainerScan {
        if self.rejected {
            return ContainerScan::Rejected;
        }
        let open = self.open;
        let close = self.close;
        let mut depth = self.depth;
        let mut in_string = self.in_string;
        let mut skip_first = self.skip_first;
        let mut base = self.base;
        while base < bytes.len() {
            let tail;
            let (block, len): (&[u8; 64], usize) = match bytes
                .get(base..base + 64)
                .and_then(|s| <&[u8; 64]>::try_from(s).ok())
            {
                Some(block) => (block, 64),
                None => {
                    // Fewer than 64 bytes left (and at least one, by the loop guard).
                    let rest = &bytes[base..];
                    let mut buf = [b' '; 64];
                    buf[..rest.len()].copy_from_slice(rest);
                    tail = buf;
                    (&tail, rest.len())
                }
            };
            let live = if len < 64 {
                (1u64 << len) - 1
            } else {
                u64::MAX
            };
            let all = crate::util::simd::specials::classify_container_64(block, open, close) & live;
            let mut mask = all;
            // `mask` holds `all` minus the brackets for the rest of a string that
            // held one (see below); `all` is restored when that string ends.
            let mut narrowed = false;
            if skip_first {
                mask &= !1;
                skip_first = false;
            }
            while mask != 0 {
                let k = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let b = block[k];
                if in_string {
                    match b {
                        b'"' => {
                            in_string = false;
                            if narrowed {
                                narrowed = false;
                                mask = all & high_bits_from(k + 1);
                            }
                        }
                        b'\\' => {
                            if k == len - 1 {
                                skip_first = true;
                            } else {
                                mask &= !(1u64 << (k + 1));
                            }
                        }
                        // This container's bracket inside a string: content, not a
                        // decision. Drop the brackets from the rest of the string
                        // so a bracket-dense one costs a hit per byte no more.
                        _ if b >= 0x20 => {
                            narrowed = true;
                            mask = crate::util::simd::specials::classify_string_64(block)
                                & live
                                & high_bits_from(k + 1);
                        }
                        // A raw control character: the whole string is rejected.
                        _ => {
                            self.rejected = true;
                            return ContainerScan::Rejected;
                        }
                    }
                } else if b == b'"' {
                    in_string = true;
                } else if b == open {
                    depth += 1;
                } else if b == close {
                    depth -= 1;
                    if depth == 0 {
                        self.depth = 0;
                        self.in_string = false;
                        self.skip_first = false;
                        self.base = base + k + 1;
                        return ContainerScan::Closed(base + k + 1);
                    }
                }
                // else: a stray `\` or a whitespace control byte outside a string.
            }
            base += len;
        }
        self.depth = depth;
        self.in_string = in_string;
        self.skip_first = skip_first;
        self.base = base;
        ContainerScan::Open
    }
}

#[inline(never)]
pub fn container_end(bytes: &[u8], start: usize) -> Option<usize> {
    // `start` must hold an opener; anything else (or a `start` past the end)
    // is not a container, so there is no end to report.
    let open = *bytes.get(start)?;
    let mut scanner = ContainerEndScanner::new(open, start)?;
    match scanner.advance(bytes) {
        ContainerScan::Closed(end) => Some(end),
        ContainerScan::Open | ContainerScan::Rejected => None,
    }
}

/// A mask of bits `from..64` (empty for `from >= 64`).
#[inline(always)]
fn high_bits_from(from: usize) -> u64 {
    u64::MAX.checked_shl(from as u32).unwrap_or(0)
}

/// A mask whose *lowest* set bit is the high bit of the first byte of
/// `word` (little-endian byte order) that is `"`, `\` or below `0x20`; zero
/// when no byte is. Bits above that first hit may be spurious, so callers
/// use `mask.trailing_zeros() / 8` and nothing else.
///
/// The three terms are the classic `haszero` / `hasless` word tricks
/// (`(x - 0x01..01) & !x & 0x80..80`): each term's borrow chain starts only
/// at a byte that genuinely satisfies its test, so a false positive can only
/// sit *above* a true hit of that same term -- and therefore above the
/// lowest true hit of the OR. The `!x` factor keeps a byte at or above
/// `0x80` (every UTF-8 continuation and lead byte) from testing positive
/// without a borrow-in.
#[inline(always)]
fn word_special_mask(word: u64) -> u64 {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGHS: u64 = 0x8080_8080_8080_8080;
    let quote = word ^ (ONES * b'"' as u64);
    let backslash = word ^ (ONES * b'\\' as u64);
    let below_space = word.wrapping_sub(ONES * 0x20) & !word;
    (quote.wrapping_sub(ONES) & !quote | backslash.wrapping_sub(ONES) & !backslash | below_space)
        & HIGHS
}

/// Find the end of a number-*shaped* span starting at `start` in `text`
/// (a byte that begins a candidate number: `-`, an ASCII digit, or a
/// leading `.`), for a value reached while materializing an
/// already-recognized container's nested field/element (`value()`,
/// `text_range()`, [`nested_number_span`] below).
///
/// Deliberately permissive, unlike [`number_literal_end`]: greedily
/// consumes every subsequent `[0-9.eE+-]` byte with no grammar
/// validation at all, so a malformed trailing shape (`1.2.3`, an
/// exponent marker with no digit, ...) still resolves to *one*
/// recognized span instead of either fabricating a shorter,
/// wrong-but-valid-looking number or splitting into two adjacent
/// tokens with no separator between them. The one addition since #2877
/// is a *word* arm, taken only when that greedy loop consumed nothing
/// after the optional sign and only when the whole word is one of
/// decNumber's special values ([`special_number_end`]) -- so `nan`,
/// `-inf` and `+Infinity` are one span each, while `-nope` is the whole run
/// to the next token boundary, like any number with a byte glued on (#5654). `is_valid_number`/
/// `OwnedValue::from_number_bytes` are what decide, from that whole
/// span, whether it's safe to treat as a real number (falling back to
/// `Null` if not) -- matching this crate's own established, tested
/// precedent for a malformed *nested* number (#966: `{"a": 1.2.3}` ->
/// `{"a": null}`, not a document-wide error). Also what makes
/// [`OwnedValue::to_json_for_reindex`](crate::jq::OwnedValue::to_json_for_reindex)'s
/// `NAN_SENTINEL`/`INFINITY_SENTINEL` round-trip tokens (`9e999e999`,
/// deliberately unparseable via a repeated exponent marker, #472/#1083)
/// round-trip correctly: their whole span must survive intact for
/// `is_nan_sentinel`/`is_infinity_sentinel`'s exact-text comparison to
/// recognize them. The same greedy span captures those bytes in a user
/// document too; there they are decoded as an ordinary malformed number,
/// because only an index built over bridge text lets a token decode
/// ([`JsonNumber::bridge_value`], #3034).
///
/// See [`number_literal_end`]'s own doc comment for the full four-way
/// survey of this crate's independent number-token scanners (#1218) --
/// this one's greedy character class (`[0-9.eE+-]`, no grammar
/// validation) is closest in spirit to `simple_light`'s own scanner, but
/// they still don't share an implementation.
fn nested_number_span(text: &[u8], start: usize) -> usize {
    let mut i = start;
    // `+` as well as `-` (#2877). `+` was already in the greedy class
    // below, so a `+digit` token's span is unchanged by this; skipping it
    // here is what lets the empty-body test that follows see `+nan` and
    // `-inf` as "a sign and then nothing numeric".
    if i < text.len() && (text[i] == b'-' || text[i] == b'+') {
        i += 1;
    }
    let body_start = i;
    while i < text.len() && is_number_span_byte(text[i]) {
        i += 1;
    }
    // Nothing numeric after the (optional) sign: a decNumber special word
    // (`nan`, `sNaN12`, `-Infinity`, `+inf`, #2877)? Only then, and only if
    // the whole word validates -- otherwise it falls to the glued-run arm
    // below, which spans `-nope` / `+x` to the next token boundary (#5654).
    if i == body_start {
        if let Some(end) = special_number_end(text, start) {
            return end;
        }
    }
    // A byte glued to the number that is not a jq token boundary (`0x1`,
    // `12x3`, `0.0x1`) makes the whole run one token to jq's scanner, which
    // then fails to validate it (#5654). The span runs to the end of that
    // token so every decoder sees the malformed whole, not a valid prefix.
    if i < text.len() && !jq_literal_boundary(text[i]) {
        return jq_literal_run_end(text, start);
    }
    i
}

/// Whether `byte` continues [`nested_number_span`]'s greedy number run --
/// `[0-9.eE+-]`, the one definition of that class (#3167). The span's own
/// loop and `JsonCursor::number_glued_junk` ask this. [`strict_number_end`]
/// and [`scan_canonical_number`] ask [`jq_literal_boundary`] instead since
/// #5654: a number ends at a token boundary, not at the first non-number byte.
#[inline(always)]
fn is_number_span_byte(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
}

/// The reason a nested number span that is not a number carries as a
/// [`StandardJson::Error`] (#3222). A route that re-validates the document
/// for its message (`EvalError::malformed_json_text`) names the fault more
/// precisely; this is what the rest print.
const MALFORMED_NUMBER: &str = "invalid numeric literal";

/// Where the token at `start` ends, if it is
/// `-?[0-9]+(\.[0-9]+)?([eE][+-]?[0-9]+)?` and ends exactly where
/// [`nested_number_span`] would end it -- i.e. the next byte is a jq token
/// boundary (or the end), so nothing is glued on (#5654). Such a span is a number to every decoder (RFC 8259
/// plus jq's redundant leading zeros, #1149), so `JsonCursor::number_at`
/// accepts it without taking the greedy span; every other shape, valid or
/// not, answers `None` here and is decided on the whole span.
#[inline]
fn strict_number_end(text: &[u8], start: usize) -> Option<usize> {
    #[inline]
    fn digits(text: &[u8], mut i: usize) -> Option<usize> {
        let from = i;
        while i < text.len() && text[i].is_ascii_digit() {
            i += 1;
        }
        (i > from).then_some(i)
    }
    let mut i = start;
    if text.get(i) == Some(&b'-') {
        i += 1;
    }
    i = digits(text, i)?;
    if text.get(i) == Some(&b'.') {
        i = digits(text, i + 1)?;
    }
    if matches!(text.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(text.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        i = digits(text, i)?;
    }
    // Followed by a jq token boundary (or the end): anything else glued on
    // (`0x1`, `12x3`) makes the whole run one malformed token (#5654).
    match text.get(i) {
        None => Some(i),
        Some(&b) => jq_literal_boundary(b).then_some(i),
    }
}

/// Where the token starting at `start` ends, if it is one of decNumber's
/// special values as jq 1.7.1 reads them (`nan`, `NaN5`, `sNaN`, `inf`,
/// `Infinity`, with an optional `+`/`-`, case-insensitive --
/// [`crate::json::validate::jq_special_number`], #2877); `None` otherwise.
///
/// The candidate token ends where jq's own literal scanner stops
/// ([`jq_literal_run_end`]), and the *whole* run has to validate. That is
/// deliberately stricter than "the longest prefix that validates":
/// `nan1.5`, `nan-1`, `nan(1)`, `nane5` and `infinity1` are each one
/// `Invalid numeric literal` to jq, and reading a valid prefix out of them
/// (`nan1`, `nan`, `nan`, `nan`, `infinity`) would materialize a number
/// where jq errors -- with the leftover bytes caught only by the #1643 gap
/// check, which the materializing routes do not run between siblings
/// (`[nan(1)] | map(.)` would print `[null,1]`). Returning `None` makes the
/// dispatchers' error arm own them instead.
fn special_number_end(text: &[u8], start: usize) -> Option<usize> {
    let end = jq_literal_run_end(text, start);
    crate::json::validate::jq_special_number(&text[start..end]).map(|_| end)
}

/// Whether the token starting at `start` is exactly the keyword literal `kw`
/// (`null`/`true`/`false`), returning the run's end on success.
///
/// Same "the *whole* run validates" rule `special_number_end` applies, using
/// the same jq token boundary (`jq_literal_boundary`, the shared definition);
/// reading a valid prefix
/// out of a longer token would materialize a literal where real jq reports a
/// parse error. So `nullx`/`truex`/`falsey` -- a keyword-plus-suffix token --
/// and `nul`/`tru`/`fals` -- a truncated one -- are both not the literal,
/// matching jq 1.7.1's `guess_tag` (`Invalid literal` for either shape,
/// captured live over `[true<suffix>]`). The document is rejected by value
/// decoding instead of any bite-sized prefix being answered (#3035).
///
/// `pub` because the CLI's top-level document splitter
/// (`scan_one_json_token` over `find_literal_end`) must agree on the *same*
/// whole-token rule for bare keywords: with the old alphabetic-only run it
/// split `null1` into `null` + `1` -- a keyword whose run genuinely includes
/// the following digit, passed only because the split happened to break
/// between them (#3035).
///
/// `#[inline]`: this replaced an inlined `starts_with` in `value_at`'s
/// keyword arms, whose cost is charged to every decoded value's fast path.
/// Left as an out-of-line call it inflated `value_at` enough to perturb its
/// own inlining into its many callers, a crate-wide codegen ripple the
/// instruction-count guard caught (a uniform +1-2% Ir on rows that never
/// reach this code, ARM64-only). Inlining keeps the valid-literal arm the
/// same handful of compares it was before.
#[inline]
#[must_use]
pub fn keyword_span(text: &[u8], start: usize, kw: &[u8]) -> Option<usize> {
    // Check the fixed-width window first, then only the one boundary byte
    // that decides whether a longer run (`nullx`) or a truncated one
    // (`nul` at EOF) is a keyword. The old form scanned the whole
    // `jq_literal_run_end` run even when the first `kw.len()` bytes already
    // failed, which is wasted work on `nul`/`nullx` and on valid literals
    // followed by a whitespace run; this reads at most `kw.len() + 1` bytes.
    let end = start.checked_add(kw.len())?;
    if text.get(start..end) != Some(kw) {
        return None;
    }
    match text.get(end) {
        None => Some(end),
        Some(&b) if jq_literal_boundary(b) => Some(end),
        Some(_) => None,
    }
}

/// Whether `byte` ends a jq literal token: whitespace or one of
/// `"` `[` `{` `,` `:` `]` `}` (`jv_parse.c`'s `scan`). One definition,
/// shared by [`jq_literal_run_end`] and [`keyword_span`] so the splitter's
/// token boundary and the decoder's whole-token rule cannot drift apart
/// (#106, #3035).
#[inline]
fn jq_literal_boundary(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'"' | b'[' | b'{' | b',' | b':' | b']' | b'}')
}

/// Where the literal token starting at `start` ends under jq 1.7.1's own
/// scanner: `jv_parse.c`'s `scan` accumulates every byte that is not
/// whitespace, `"` or one of `[{,:]}` into one token and hands the whole
/// thing to `check_literal`. So `nan 1` is two tokens, while `nan1.5`,
/// `nan(1)` and `nanx` are each one token that then fails to validate.
fn jq_literal_run_end(text: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < text.len() && !jq_literal_boundary(text[end]) {
        end += 1;
    }
    end
}

/// Where the number token starting at `start` ends, under jq 1.7.1's own
/// reader, for the **top-level document splitter** (#2877).
///
/// The caller is `scan_one_json_token` (`src/bin/succinctly/jq_runner/json_split.rs`,
/// and through it `--seq`). The answer is either [`number_literal_end`]'s
/// decimal grammar, or -- when that finds no number -- one of decNumber's
/// special values. `None` when the bytes at `start` are neither, so a
/// malformed top-level token still errors (#1171) rather than being
/// truncated or absorbed.
///
/// A word token ends where jq's own literal scanner stops
/// (`jq_literal_run_end`, private): `nan 1` is two tokens (`null`, `1`, as
/// jq prints them) while `nan1.5`, `nan(1)` and `nanx` are each one token
/// that fails to validate -- the same whole-token rule `special_number_end`
/// (private) applies inside a container, and this is that function.
///
/// `start` must point at a byte that can begin either grammar: `-`, `+`,
/// `.`, an ASCII digit, or one of `n`/`N`/`i`/`I`/`s`/`S`; the caller
/// decides that `nu…` is `null`'s and not this function's, mirroring jq's
/// `check_literal`, which sends only `t…`/`f…`/`nu…` down its keyword path
/// and everything else -- a bare `n` included -- to its number parser.
#[must_use]
pub fn jq_number_token_end(text: &[u8], start: usize) -> Option<usize> {
    if let Some(end) = number_literal_end(text, start) {
        return Some(end);
    }
    special_number_end(text, start)
}

/// A JSON number that hasn't been parsed yet.
///
/// Call `as_i64()` or `as_f64()` to parse the number.
#[derive(Clone, Copy, Debug)]
pub struct JsonNumber<'a> {
    text: &'a [u8],
    start: usize,
    /// The span's length, measured once by `JsonCursor::number_at` while it
    /// decides whether the span is a number (#3222), so
    /// [`raw_bytes`](Self::raw_bytes) never rescans it. `u32` so the struct
    /// stays 32 bytes; [`UNMEASURED_SPAN`] (a span that doesn't fit) sends
    /// `raw_bytes` back to the scan.
    len: u32,
    /// Copied from the index's `bridge_tokens` (#3034): whether this span
    /// may be one of the reindex bridge's number tokens.
    bridge: bool,
}

/// [`JsonNumber::len`]'s "not stored" value: a span of `u32::MAX` bytes or
/// more, which `raw_bytes` measures again instead.
const UNMEASURED_SPAN: u32 = u32::MAX;

impl<'a> JsonNumber<'a> {
    /// The byte offset of the number's first character in the document
    /// text. Mirrors [`JsonString::start`] for the same reuse purpose
    /// (#1643, #1677).
    #[inline]
    pub fn start(&self) -> usize {
        self.start
    }

    /// Get the raw bytes of the number.
    #[inline]
    pub fn raw_bytes(&self) -> &'a [u8] {
        // patchcov: coverage tolerate reason="unreachable in practice: UNMEASURED_SPAN only arises when `end - text_pos` in `number_at` overflows u32 -- a single number span >= 4 GiB -- which no realistic (or practically constructible) test document approaches (#3222)"
        let end = if self.len == UNMEASURED_SPAN {
            nested_number_span(self.text, self.start)
        } else {
            self.start + self.len as usize
        };
        // patchcov: coverage end
        &self.text[self.start..end]
    }

    /// Parse as i64.
    pub fn as_i64(&self) -> Result<i64, JsonError> {
        let bytes = self.raw_bytes();
        let s = core::str::from_utf8(bytes).map_err(|_| JsonError::InvalidUtf8)?;
        s.parse()
            .or_else(|_| self.bridge_spelled_int().ok_or(JsonError::InvalidNumber))
    }

    /// The integer a bridge spelling token names (`0x1f` is 31), for an index built over bridge
    /// text; `None` for any other span and for a spelling that is no integer (#2802).
    #[inline]
    pub(crate) fn bridge_spelled_int(&self) -> Option<i64> {
        // #6958: a float whose text reads as an integer (`!!float 1_000`) is no integer.
        if self.raw_bytes().first() == Some(&b'4') && self.bridge_float_spelling().is_some() {
            return None;
        }
        // The integer token first: an explicit `!!int 08` is an integer whatever its text.
        if let Some(spelling) = self.bridge_int_spelling() {
            return crate::yaml::spelled_int_value(&spelling);
        }
        let spelling = self.bridge_spelling()?;
        // #6938: a zero-padded `08` that crossed as a plain spelling is a *float* of a YAML
        // document (#6866), so no integer. Read as one, `.zz = 1 | .p | tag` said `!!int`.
        if crate::yaml::is_zero_padded_with_8_or_9(&spelling) {
            return None;
        }
        crate::yaml::spelled_int_value(&spelling)
    }

    /// The value this span stands for if it is one of the reindex bridge's
    /// number tokens -- NaN (`NAN_SENTINEL`), ±Infinity
    /// (`INFINITY_SENTINEL`/`NEG_INFINITY_SENTINEL`) or a computed finite
    /// float (`crate::json::validate::computed_float_token`) -- **and** it
    /// was read through an index built over bridge text
    /// ([`JsonIndex::build_reindex`]); `None` otherwise.
    ///
    /// The one decoder of those tokens for a document number (#3034). The
    /// tokens are unparseable by `str::parse`, but not unspellable: a user
    /// document can hold the same bytes, and the scanners capture them as one
    /// span there too. Such a span is an ordinary malformed number, read the
    /// way its neighbours (`9e999e998`, `1e0e1`) are, so every reader that
    /// decodes a token has to come through here, where provenance decides.
    #[inline]
    pub fn bridge_value(&self) -> Option<f64> {
        if !self.bridge {
            return None;
        }
        let bytes = self.raw_bytes();
        crate::jq::OwnedValue::bridge_nonfinite_from_bytes(bytes)
            .or_else(|| crate::json::validate::parse_computed_float_token(bytes))
            // #6275: a computed integer is the double it names to every reader that has no
            // integer type of its own; `bridge_computed_int` keeps it an `Int` where one has.
            .or_else(|| crate::json::validate::parse_computed_int_token(bytes).map(|n| n as f64))
    }

    /// The spelling of a document `.inf`/`-.INF`/`.NaN` scalar this span stands for, if it is
    /// the reindex bridge's token for one
    /// ([`nonfinite_literal_token`](crate::json::validate::nonfinite_literal_token)) **and** it
    /// was read through an index built over bridge text; `None` otherwise (#1071, #3034).
    #[inline]
    pub(crate) fn bridge_nonfinite_literal(&self) -> Option<&'static str> {
        if !self.bridge {
            return None;
        }
        crate::json::validate::parse_nonfinite_literal_token(self.raw_bytes())
    }

    /// The source spelling of a YAML scalar this span stands for, if it is the reindex bridge's
    /// token for one
    /// ([`spelling_token`](crate::json::validate::spelling_token)) **and** it was read through
    /// an index built over bridge text; `None` otherwise (#2802, #3034).
    ///
    /// An allocation, unlike [`bridge_nonfinite_literal`](Self::bridge_nonfinite_literal),
    /// whose spellings are a fixed table: a spelling is whatever the scalar was written as.
    /// It is the cold path, reached only for a bridge number that is not a plain one.
    #[inline]
    pub(crate) fn bridge_spelling(&self) -> Option<String> {
        if !self.bridge {
            return None;
        }
        let bytes = self.raw_bytes();
        crate::json::validate::parse_spelling_token(bytes)
            .or_else(|| crate::json::validate::parse_int_spelling_token(bytes))
            .or_else(|| crate::json::validate::parse_float_spelling_token(bytes))
    }

    /// The text of a float the bridge carried under its own token because the text alone reads
    /// as an integer (an underscored `!!float 1_000`, #6958); `None` for any other span. Asked
    /// before [`bridge_spelling`](Self::bridge_spelling), which answers the same text for it.
    #[inline]
    pub(crate) fn bridge_float_spelling(&self) -> Option<String> {
        if !self.bridge {
            return None;
        }
        crate::json::validate::parse_float_spelling_token(self.raw_bytes())
    }

    /// The text of an integer the bridge carried under its own token because the text alone
    /// reads as a float (a zero-padded `08`, #6927); `None` for any other span. Asked before
    /// [`bridge_spelling`](Self::bridge_spelling), which answers the same text for it.
    #[inline]
    pub(crate) fn bridge_int_spelling(&self) -> Option<String> {
        if !self.bridge {
            return None;
        }
        crate::json::validate::parse_int_spelling_token(self.raw_bytes())
    }

    /// The address of the token's first byte in the document text: the
    /// identity jq gives a NaN it parsed (#3309), since every read of one
    /// position answers the same address and no other live token does.
    /// `None` for a reindex bridge token, which stands for a computed value.
    ///
    /// The one definition both keying routes use
    /// (`OwnedValue::from_json_number` and `DocumentValue::number_token_address`),
    /// so a document NaN gets the same instance whichever materializes it.
    #[must_use]
    pub fn token_address(&self) -> Option<usize> {
        if self.bridge_value().is_some() || self.bridge_spelling().is_some() {
            return None;
        }
        Some(self.raw_bytes().as_ptr() as usize)
    }

    /// The text of a bridge number that is a `+`-signed integer past `i64`
    /// (`+99999999999999999999`); `None` for anything else.
    ///
    /// Reading a document, jq stores `+X` as the unsigned `X` (#2877), so
    /// every reader peels the `+`. A reindex bridge never holds a spelling
    /// jq made: it holds a `NumberLiteral`'s stored text, and a YAML document's
    /// `a: +99999999999999999999` is stored with its `+` because yq echoes it
    /// (`tostring`, interpolation, `join`; #4921). The one place both
    /// `DocumentValue::number_literal` and `OwnedValue::from_json_number` keep
    /// it, so the two cannot drift.
    ///
    /// Not gated on the mode: a jq-mode `load()` of a YAML file stores the same
    /// literal, and the two readers must agree on a bridge number (#3069). jq
    /// mode never prints the `+` -- `format_number_jq_compat` peels it -- which
    /// `tests/jq_cli/i4921.rs` pins.
    #[inline]
    pub(crate) fn bridge_signed_overflowed_int(&self) -> Option<&'a str> {
        if !self.bridge {
            return None;
        }
        let bytes = self.raw_bytes();
        if bytes.first() != Some(&b'+') {
            return None;
        }
        core::str::from_utf8(bytes)
            .ok()
            .filter(|text| crate::yaml::is_overflowed_int_literal(text))
    }

    /// [`bridge_value`](Self::bridge_value) restricted to the NaN/infinity
    /// tokens (#472/#1083): `None` for the computed-float token and for
    /// everything read outside the bridge. For the cursor builtins that
    /// special-case a non-finite value before their ordinary parse
    /// (`length`, `isnan`, `isinfinite`, the date builtins).
    #[inline]
    pub fn bridge_nonfinite(&self) -> Option<f64> {
        if !self.bridge {
            return None;
        }
        let bytes = self.raw_bytes();
        // #1071: a document `.inf`/`.NaN` the bridge carried is a literal with text of its own
        // (`.INF | length` is 4), not a computed non-finite number.
        if crate::json::validate::parse_nonfinite_literal_token(bytes).is_some() {
            return None;
        }
        crate::jq::OwnedValue::bridge_nonfinite_from_bytes(bytes)
    }

    /// Whether this number was read from the reindex bridge's text (an owned value written out
    /// to be evaluated again) and not from a document: its text is then the spelling the owned
    /// value carries, or a rendering of a computed one (#3604).
    #[inline]
    pub fn is_bridge(&self) -> bool {
        self.bridge
    }

    /// [`bridge_value`](Self::bridge_value) restricted to the computed-float
    /// token (#2902): `None` for the NaN/infinity tokens and for everything
    /// read outside the bridge.
    #[inline]
    pub fn bridge_computed_float(&self) -> Option<f64> {
        if !self.bridge {
            return None;
        }
        crate::json::validate::parse_computed_float_token(self.raw_bytes())
    }

    /// [`bridge_value`](Self::bridge_value) restricted to the computed-integer
    /// token (#6275): the `i64` it names, `None` for everything else and for
    /// everything read outside the bridge.
    #[inline]
    pub fn bridge_computed_int(&self) -> Option<i64> {
        if !self.bridge {
            return None;
        }
        crate::json::validate::parse_computed_int_token(self.raw_bytes())
    }

    /// Parse as f64.
    ///
    /// Also decodes every spelling the ordinary parse refuses but this
    /// crate's number decoders read as a number: the reindex bridge's tokens
    /// ([`bridge_value`](Self::bridge_value) -- only on a span read through
    /// the bridge's own index, #3034), and decNumber's special values
    /// (#2877: Rust's `f64: FromStr` reads `nan`, `inf`, `infinity` and a
    /// leading `+` case-insensitively, but rejects a signalling NaN `sNaN`
    /// and a NaN payload `nan12`, both of which jq 1.7.1 accepts). Every
    /// cursor-level reader of a document number in both evaluators
    /// (`length`, the math builtins, dates, `isnan`, the generic
    /// materializer's `as_f64` arm, ...) reaches its value through this one
    /// accessor, so the decode lives here rather than being repeated at each
    /// of them. Only consulted once the ordinary parse has already failed,
    /// so a genuine number pays nothing for it.
    ///
    /// The value is the **plain** correctly-rounded parse, the JSON
    /// library's own answer. jq mode's 17-digit literal model (#2936) is
    /// applied by the evaluators' number funnels
    /// (`OwnedValue::from_json_number::<S>`, `document_number_f64::<S>`),
    /// not here: this type has no mode, and every spelling below the
    /// fallback is a non-literal (a bridge token or a decNumber word) whose
    /// value the model cannot change.
    pub fn as_f64(&self) -> Result<f64, JsonError> {
        let bytes = self.raw_bytes();
        let s = core::str::from_utf8(bytes).map_err(|_| JsonError::InvalidUtf8)?;
        s.parse().or_else(|_| {
            self.bridge_value()
                // #2802: the number a spelled integer names; #1356: or a spelled float.
                .or_else(|| self.bridge_spelled_int().map(|n| n as f64))
                .or_else(|| {
                    let spelling = self.bridge_spelling()?;
                    crate::yaml::underscored_float_value(&spelling).or_else(|| {
                        crate::yaml::is_spelled_float(&spelling)
                            .then(|| spelling.parse::<f64>().ok())
                            .flatten()
                    })
                })
                .or_else(|| crate::json::validate::jq_special_number(bytes))
                .ok_or(JsonError::InvalidNumber)
        })
    }
}

// ============================================================================
// Error type
// ============================================================================

/// Errors that can occur during JSON value extraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonError {
    /// Invalid UTF-8 in string
    InvalidUtf8,
    /// Invalid number format
    InvalidNumber,
    /// Invalid escape sequence in string
    InvalidEscape,
    /// Invalid unicode escape (not a valid hex digit or invalid codepoint)
    InvalidUnicodeEscape,
}

impl JsonError {
    /// The human-readable reason, as a `&'static str`.
    ///
    /// Split out of [`Display`](core::fmt::Display) (which now defers to it)
    /// so a caller that needs the text without allocating -- notably
    /// [`DocumentValue::string_decode_error`],
    /// which runs on a `no_std`-compatible path -- shares one definition with
    /// the formatter rather than restating the four strings next to it.
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidUtf8 => "invalid UTF-8 in string",
            Self::InvalidNumber => "invalid number format",
            Self::InvalidEscape => "invalid escape sequence in string",
            Self::InvalidUnicodeEscape => "invalid unicode escape sequence",
        }
    }
}

impl core::fmt::Display for JsonError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message())
    }
}

// ============================================================================
// Type aliases for common configurations
// ============================================================================

/// JSON index with owned storage.
pub type OwnedJsonIndex = JsonIndex<Vec<u64>>;

/// JSON index with borrowed storage (e.g., from mmap).
pub type BorrowedJsonIndex<'a> = JsonIndex<&'a [u64]>;

/// JSON cursor with owned index.
pub type OwnedJsonCursor<'a> = JsonCursor<'a, Vec<u64>>;

/// JSON cursor with borrowed index.
pub type BorrowedJsonCursor<'a> = JsonCursor<'a, &'a [u64]>;

// ============================================================================
// Document trait implementations
// ============================================================================

use crate::jq::document::{
    document_token_of, effective_fields_checked, key_hash, key_span_fingerprint,
    repeat_plan_checked, repeat_plan_from_shared, shared_key_hashes_if_any,
    trailing_element_gap_ok, DocumentCursor, DocumentElements, DocumentField, DocumentFields,
    DocumentValue, FieldFate, IndentSpec, JsonConvention, KeyHashes, PositionOf, RepeatPlan,
    RepeatPlanBuilder, StepSpan, PAIRWISE_SPAN_SCAN_LIMIT,
};
use crate::jq::escape::{write_json_body_jq, write_json_body_yq};
use crate::jq::stream::{StreamFailure, StreamResult};
use crate::jq::{
    format_number_jq_compat, is_jq_canonical_number, jq_canonical_number_prefix,
    nesting_depth_exceeded_message, nonfinite_display_string, EvalError, EvalSemantics,
    JqSemantics, NumberRepr, OwnedValue, MAX_VALUE_TREE_DEPTH,
};

/// A [`JsonError`] as the uncatchable decode failure (#1620) every
/// *materializing* route already raises for the same scalar, so a document
/// with a bad escape gets one answer whether it is streamed or materialized
/// (#1615). The YAML-side twin is `yaml::light::decode_failure`.
fn json_decode_failure(e: JsonError) -> StreamFailure {
    StreamFailure::Decode(EvalError::decode_failure(e.message()))
}

/// Whether the child starting at `child_start` is preceded by `expected`
/// (`,`/`:`), skipping whitespace, with nothing else in between.
///
/// Originally the CLI-only heart of #1643's `print_json` check
/// (`src/bin/succinctly/jq_runner/json_printer.rs`); relocated here for #1677 so
/// [`DocumentCursor::preceding_delimiter_ok`] (below) and the CLI printer
/// share one definition instead of drifting into two.
///
/// Deliberately narrow, matching real jq's own leniency elsewhere in the
/// same bytes: this only inspects gap bytes between already-recognized
/// children, never a child's own content, so it can't regress this
/// crate's own established leniencies beyond strict RFC 8259 -- leading
/// zeros (#1149), a leading-dot number (#1171), a malformed nested number
/// like `1.2.3` (#1194/#966) -- none of which live in a gap.
///
/// Catches a missing or doubled delimiter between two real children, and (#5644) a junk byte
/// where the scan stops with nothing before it to excuse it: the first child of a container
/// must follow its `[` or `{`, and a value (`expected` is `:`) must follow its key's closing
/// `"`. Only space, tab, LF and CR are whitespace, as in JSON. A sibling must end on a byte a value
/// can end on (#5650, `sibling_end_ok`).
///
/// A trailing delimiter (`{"a":1,}`) or a delimiter in an apparently-empty
/// container (`{,}`) needs the *closing* bracket's text position, which is
/// exactly the expensive lookup this function exists to avoid -- tracked
/// as a follow-up rather than folded in here.
///
/// `pub`, not `pub(crate)`: the CLI binary (`src/bin/succinctly/`) is a
/// separate crate that only sees this library's public surface, and it is
/// the other caller of this exact check (`jq_runner/json_printer.rs`'s `print_json`).
/// Not re-exported from the crate root -- an internal detail for this
/// crate's own two evaluators, not part of the supported library API.
pub fn preceding_gap_ok(text: &[u8], child_start: usize, expected: Option<u8>) -> bool {
    let mut i = child_start;
    let mut found = None;
    while i > 0 {
        match text[i - 1] {
            b @ (b',' | b':') => {
                if found.is_some() {
                    return false; // doubled delimiter
                }
                found = Some(b);
                i -= 1;
            }
            b' ' | b'\t' | b'\n' | b'\r' => i -= 1,
            _ => break, // reached the previous sibling's own content
        }
    }
    // #5644: what the scan stopped on has to be what can sit there. A first child follows its
    // container's `[` or `{`, and a value follows its key's closing `"`; any other byte (`@`,
    // `#`, a control byte, ...) is junk the index read as whitespace, and jq refuses it
    // (`[@"a"]`, `{"a"@:1}`, `{@"a":1}`). After a `,` the stop is the previous sibling's own last
    // byte, which can be anything a value ends in, so only these two are checked.
    let stopped_on_ok = match expected {
        None => i == 0 || matches!(text[i - 1], b'[' | b'{'),
        Some(b':') => i > 0 && text[i - 1] == b'"',
        Some(b',') => i > 0 && sibling_end_ok(&text[..i]),
        Some(_) => true,
    };
    found == expected && stopped_on_ok
}

/// Whether `before`, which ends where a `,` gap begins, ends a value (#5650): the byte a sibling
/// ends on must be able to end one, so `@`, a form feed or any other junk between a sibling and its
/// `,` is refused, as jq refuses it (`[1@,2]`, a form feed after `"a"`). A number that has a bare
/// token glued to it (`1null`, `1e`, `0x1`) is one malformed token to jq's lexer, so a bare token
/// that starts like a number must be one. A token that starts with a letter (`true`, `nan`,
/// `-Infinity`) is left to the value's own decode.
fn sibling_end_ok(before: &[u8]) -> bool {
    let last = before[before.len() - 1];
    // The common siblings end here, in one byte test: a number's last digit, a string, a container.
    // A bare token glued to a number that still ends in a digit (`0x1`, `1_000`) is not looked at:
    // walking every number back would cost the pretty printer 18% on a number-heavy array. The
    // number scanners refuse it where it is read instead (#5654).
    if last.is_ascii_digit() || matches!(last, b'"' | b']' | b'}') {
        return true;
    }
    if !(last.is_ascii_alphabetic() || last == b'.') {
        return false;
    }
    let start = before
        .iter()
        .rposition(|&b| jq_literal_boundary(b))
        .map_or(0, |p| p + 1);
    let token = &before[start..];
    let unsigned = token
        .strip_prefix(b"-")
        .or_else(|| token.strip_prefix(b"+"))
        .unwrap_or(token);
    match unsigned.first() {
        Some(c) if c.is_ascii_digit() || *c == b'.' => {
            number_literal_end(token, 0) == Some(token.len())
        }
        _ => true,
    }
}

/// The forward-scan counterpart of [`preceding_gap_ok`]: whether exactly
/// one `:` separates `key_end` (a key's own already-known span end) from
/// the next non-whitespace byte.
///
/// Exists so a caller holding only a key (not its value's cursor) can check
/// the delimiter between them by scanning forward from a position it
/// already has -- `JsonString::end()` -- bounded by the gap itself, rather
/// than resolving the value's `text_position()` (a rank/select lookup)
/// purely to run `preceding_gap_ok` backward from there instead: measured
/// live, that naive version cost **+16%** on a 2 MB `wide` `keys_unsorted`
/// query (#1677) -- the exact per-field cost #1514 already measured for
/// `uncons` vs `uncons_key` in general, reintroduced here for one specific
/// lookup instead of a whole `DocumentField`.
///
/// This forward-scan version brought `keys`/`keys_unsorted` back to
/// noise-level (~1-4%), but `census`'s own key-only walk (`length`,
/// `keys | length`) still measured **~10%** on the same 2 MB `wide`
/// fixture (159K short top-level keys) -- `census` has nothing else to
/// dilute the cost against, unlike `keys_unsorted`, which also streams
/// output. Accepted deliberately rather than dropped: it is the
/// correctness fix for this issue's own headline repro
/// (`{"a" 1, "b": 2} | length`), and the alternative is silently wrong
/// output. `scripts/perf-guard.py`'s baseline needs a deliberate
/// `--update-baseline` run on a pinned bench box to reflect this.
///
/// The byte the scan stops on starts the value, so it must be able to start one (#5644): a
/// letter, digit, quote, bracket, brace or one of `-+.`, or a closing bracket for the
/// empty-value check. Anything else (`@`, `#`, a control byte) is refused.
///
/// Recognises both delimiter bytes, exactly as [`preceding_gap_ok`] does,
/// not only `:` -- #2720 review: scanning for `:` alone `break`s on the `,`
/// of a `:,` sequence with `found` already set, so `{"a":,1}` read as one
/// well-formed field here where the backward scan (`preceding_gap_ok`, the
/// check `effective_fields_checked` runs) refused it; `length` answered `1`
/// for it, and once the identity writer validated through this scan too
/// (#2720) it printed `{"a": 1}` where jq and the materializing path exit 5.
pub fn following_gap_ok(text: &[u8], key_end: usize) -> bool {
    let mut i = key_end;
    let mut found = None;
    while i < text.len() {
        match text[i] {
            b @ (b',' | b':') => {
                if found.is_some() {
                    return false; // doubled delimiter
                }
                found = Some(b);
                i += 1;
            }
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            _ => break,
        }
    }
    // #5644: the value after the `:` starts on the byte the scan stopped on. The index reads a
    // byte that begins no JSON token (`@`, `#`, a control byte, ...) as whitespace and starts the
    // value after it, so `{"a":@1}` would read as `{"a":1}` where jq refuses it. A letter or
    // digit is left to the value's own decode, and a closing bracket to the empty-value check.
    let value_start_ok = i >= text.len()
        || text[i].is_ascii_alphanumeric()
        || matches!(
            text[i],
            b'"' | b'[' | b'{' | b'-' | b'+' | b'.' | b'}' | b']'
        );
    found == Some(b':') && value_start_ok
}

/// The position of the last 1 bit (open parenthesis) strictly before `end` in `words`, whose bit
/// `p` is `words[p / 64] >> (p % 64)`.
fn last_open_before(words: &[u64], end: usize) -> Option<usize> {
    let last = end.checked_sub(1)?;
    let mut word = last / 64;
    let keep = last % 64 + 1;
    let mut bits = words.get(word)?
        & if keep == 64 {
            u64::MAX
        } else {
            (1u64 << keep) - 1
        };
    loop {
        if bits != 0 {
            return Some(word * 64 + 63 - bits.leading_zeros() as usize);
        }
        word = word.checked_sub(1)?;
        bits = words[word];
    }
}

/// Whether nothing but whitespace separates `gap_start` (a container's last
/// scalar child's own already-known span end) from `close_char` (`]`/`}`) --
/// #1576/#1676, mirroring `src/bin/succinctly/jq_runner/json_checks.rs`'s own
/// `trailing_gap_ok`/`validate_json_delimiters`. Catches a trailing `,`
/// (`[1,2,]`, `{"a":1,}`) that [`stream_json_pretty`]'s own leading-delimiter
/// check (run *before* each child) can't: there is no next child to run it
/// against when the stray comma is the container's very last token.
fn trailing_gap_ok(text: &[u8], gap_start: usize, close_char: u8) -> bool {
    let mut i = gap_start;
    while i < text.len() {
        match text[i] {
            b' ' | b'\t' | b'\n' | b'\r' => i += 1, // JSON whitespace: no form feed (#5650)
            b if b == close_char => return true,
            _ => return false,
        }
    }
    false
}

/// Whether an *apparently* empty container (`value` decodes to `[]`/`{}`)
/// at `cursor` is genuinely empty rather than a stray `,` with no real
/// child (`{,}`, `[,]`) -- #1576 review: `JsonCursor::stream_json`'s own
/// pre-recursion check only ever ran on the *root* value, because that was
/// the only place in the call chain that still held the container's own
/// cursor. `stream_json_pretty`'s array/object arms hit the identical gap
/// one level down (`JsonFields`/`JsonElements` carry only "the first
/// child's cursor, or `None`", nothing for the empty case to compare
/// against), so both now call this with whichever cursor they still have
/// for the child about to be checked, rather than only checking the root.
/// Returns `true` (nothing to flag) whenever `value` isn't an empty
/// container, or when `cursor` lacks a text position/raw span to check
/// (a synthetic value with no source span never has a stray token either).
fn empty_container_gap_ok<'a, W: AsRef<[u64]> + Clone>(
    cursor: &JsonCursor<'a, W>,
    value: &StandardJson<'a, W>,
) -> bool {
    let is_empty_container = matches!(value, StandardJson::Object(fields) if fields.is_empty())
        || matches!(value, StandardJson::Array(elements) if elements.is_empty());
    if !is_empty_container {
        return true;
    }
    let (Some(pos), Some(bytes)) = (cursor.text_position(), cursor.raw_bytes()) else {
        return true;
    };
    let close = bytes[bytes.len() - 1];
    trailing_gap_ok(cursor.text(), pos + 1, close)
}

/// Cheap end position (one past the last byte) of an already-resolved
/// scalar `value` known to start at `start` -- `None` for a container,
/// whose end comes from [`JsonCursor::container_end_bp`] instead (#5654;
/// see [`JsonCursor::last_child_text_end`], which picks between the two).
fn scalar_end_pos<W: AsRef<[u64]> + Clone>(
    start: usize,
    value: &StandardJson<'_, W>,
) -> Option<usize> {
    match value {
        StandardJson::String(s) => Some(start + s.raw_bytes().len()),
        StandardJson::Number(n) => Some(start + n.raw_bytes().len()),
        StandardJson::Bool(true) => Some(start + 4),
        StandardJson::Bool(false) => Some(start + 5),
        StandardJson::Null => Some(start + 4),
        StandardJson::Spelled(kind, text) => {
            crate::json::validate::scalar_spelling_token(*kind, text).map(|t| start + t.len())
        }
        StandardJson::Array(_) | StandardJson::Object(_) | StandardJson::Error(_) => None,
    }
}

/// Scans the *first* JSON value in `bytes` and returns the position just
/// past it iff that value's span is *exactly* the byte-for-byte compact,
/// unsorted-keys, jq-number-convention JSON that `stream_json_pretty`
/// would itself produce for the value those bytes encode -- i.e. safe to
/// echo verbatim instead of re-rendering (#2608). Whatever follows that
/// value is neither scanned nor echoed; see "Why the echoed span is
/// exactly the cursor's own value" at the end of this comment.
///
/// This is *half* of the echo decision, not all of it. The other half is
/// the `core::str::from_utf8` the caller runs over the returned span: this
/// scan certifies "canonical **given** valid UTF-8" and leaves the UTF-8
/// question to std's vectorised validator rather than decoding sequences
/// itself (see [`scan_json_string_span`] for the measurement that made that
/// the cheaper split). A test that drives only this function therefore
/// tests only half the gate -- the differential and fuzz tests in this
/// module drive `stream_json` itself for that reason.
///
/// A strict, single-pass, non-backtracking recursive-descent scanner over
/// `value := object | array | string | number | true | false | null`, with
/// **zero whitespace tolerated anywhere** (compact mode inserts none). It
/// doubles as the structural validation `stream_json_pretty`'s walk
/// otherwise supplies -- a `[1,,2]`/`{,}`/trailing-comma/missing-colon
/// malformation has no legal token at the position the grammar above
/// expects one, so the scan simply fails closed (`None` bubbles to
/// `false`) the same as a genuine non-canonical span would. Bailing is
/// always *safe*, never a correctness risk: a `false` here only costs the
/// caller the echo and sends it back to the unchanged, already-correct
/// `stream_json_pretty` re-render.
///
/// Three sub-checks, each pinned to the writer it must agree with bit for
/// bit -- a divergence in any one is silent wrong output, not a crash, so
/// none of them may drift from its writer (the #106 "duplicated predicates
/// diverge silently" hazard, `CLAUDE.md`):
/// - Numbers: the maximal `[-+.eE0-9]*` run at the current position (safe
///   because a compact number is always immediately followed by
///   `,`/`}`/`]`/end-of-input -- no whitespace, no other adjacent token
///   char) must satisfy [`is_jq_canonical_number`], which already answers
///   "would `format_number_jq_compat` echo these exact bytes" (#2206).
///   Since #3167 that is asked in one pass: the rule's own prefix parser,
///   [`jq_canonical_number_prefix`], plus a check that the run ends where
///   the prefix does (see `scan_canonical_number`).
/// - Strings: scanned between the quotes (one specials mask, #3340) against exactly
///   [`write_json_body_jq`]'s escape table (see `scan_json_string_span`'s
///   own doc comment) -- **not** [`write_json_body_jq_ascii`]'s. That
///   distinction is what keeps `-a`/`--ascii-output` out of this fast path
///   entirely: this checker treats a raw non-ASCII byte as canonical
///   content, which is only true under the non-ASCII-escaping writer.
///   Nothing here gates on an ascii flag directly, because `stream_json`
///   itself -- and every caller of it -- never has one to gate on:
///   `JsonConvention::JqCompat` always renders through
///   [`write_json_string_pretty`]'s `write_json_body_jq` arm, never the
///   `_ascii` writer (see that function, `src/json/light.rs`). ASCII
///   output is produced by an entirely separate route in
///   `src/bin/succinctly/jq_runner/` (`format_json`/`write_output_jq_value`)
///   that materializes an `OwnedValue` and never calls `stream_json` at
///   all when `-a` is set -- confirmed at both of `stream_json`'s two
///   callers in that file: the M2 fast path's own gate excludes
///   `ascii_output` before it ever reaches `stream_json`
///   (`can_json_fast_path`), and the general fallback takes the
///   `format_json` materializing route instead precisely because `-a` is
///   set. So this checker is exactly as `-a`-safe as the unchanged
///   re-render branch directly below it in `stream_json` -- both are keyed
///   on `numbers: JsonConvention` alone, and neither is ever invoked with
///   ascii intent.
/// - Duplicate keys: each key's *raw source span* (the bytes strictly
///   between its quotes, undecoded) is checked against every key already
///   seen in the same object (never shared across siblings or nesting,
///   matching one-instance-per-object semantics). That's sound without a
///   decode step only because the string check above has *already*
///   certified this exact span as jq's own canonical encoding of its
///   decoded content -- a fixed, unconditional rule, so it's an injective
///   map from decoded string to span, and span equality is decoded-string
///   equality. That certification is now conditional on the span being
///   valid UTF-8 (see [`scan_json_string_span`]), which only widens where
///   this scan *accepts*: an invalid-UTF-8 key has no decoded form to be
///   confused about, and the caller's own `from_utf8` rejects the whole
///   span before anything is echoed. Two tiers, on the same threshold
///   `src/bin/succinctly/jq_runner/object_fields.rs`'s own `spans_repeat` splits on
///   (#2919 review; one shared [`PAIRWISE_SPAN_SCAN_LIMIT`] and one shared
///   [`key_span_fingerprint`] since #2608's review, both in
///   `src/jq/document.rs` beside the [`KeyHashes`] the two sites already
///   shared): up to `PAIRWISE_SPAN_SCAN_LIMIT` keys are compared pairwise
///   via a cheap fingerprint with no allocation at all -- most real
///   objects never cross that threshold, and [`KeyHashes::insert`]
///   heap-allocates its table on its very first call, which would
///   otherwise cost every tiny object a real allocation for no reason.
///   Past the threshold `scan_canonical_object_wide` takes over (#3333):
///   each key's [`key_hash`] is only collected as the object is scanned,
///   and [`KeyHashes::has_repeat`] settles them all at the closing `}`
///   through a table sized for exactly that many keys, so nothing is
///   rehashed on the way up. From [`KeyHashes::SATURATING_KEYS`] keys, the
///   width at which a table grown key by key would have turned
///   `saturated()`, the list is settled by `shared_key_hashes_if_any`'s sort instead,
///   as `DistinctKeyCursors` settles an object that wide (`src/jq/document.rs`);
///   until #7293 the scan declined such an object outright, which left its
///   caller to walk and hash every key after the scan had hashed 786,432 of
///   them. A repeat in a wide
///   object is found at its end rather than at the key; the span is
///   declined either way. Either tier's "seen before" answer covers both a
///   genuine duplicate key and a bare 64-bit hash collision between two
///   distinct keys; both get the same conservative answer here (bail, don't
///   try to disambiguate by comparing bytes) since either one means "cannot
///   certify this object's span as canonical", not "definitely not
///   canonical" -- `KeyHashes`'s own doc comment describes the same
///   conservatism for its other callers. Both tiers, the seeding handoff
///   between them, a duplicate placed on either side of the boundary and
///   across it, and the sort past the table's ceiling all have their own
///   sweeps in this module's `mod tests` (`canonical_object_key_tiers_2608`
///   and `canonical_echo_settles_a_saturating_object_by_sort_7293`, #2608
///   review, #7293) -- the corpus below them tops out at six keys, which is why
///   the fuzz generator draws an occasional wide object too.
///
/// The safety argument for this whole function is exactly the equivalence
/// this module's own `is_canonical_compact_jq_span_agrees_with_rerender_2608`
/// and `is_canonical_compact_jq_span_fuzz_2608` tests assert (inline
/// `#[cfg(test)] mod tests`, this file -- #2919 review: an earlier draft of
/// this comment cited `is_canonical_compact_jq_span_agrees_with_stream_json_pretty`
/// in a `tests/json_canonical_echo_tests.rs` that never existed): the
/// load-bearing direction of `is_canonical_compact_jq_span(d) ==
/// (stream_json_pretty(d, compact, unsorted, JqCompat) == Ok(d))` -- `true
/// ==>` round-trips; see those two tests' own doc comments for why the
/// converse isn't asserted -- swept over a hand-picked corpus plus a
/// differential/fuzz corpus that deliberately includes non-ASCII and
/// edge-byte content per the fuzz-alphabet rule in the testing skill
/// (`.claude/skills/testing/SKILL.md`).
///
/// This is the form `stream_json`'s echo branch uses, and the reason it can
/// skip [`JsonCursor::raw_bytes`] entirely (#2608 follow-up). `raw_bytes`
/// resolves the node's end through [`JsonCursor::text_range`], which for a
/// container is a *linear rescan of the whole container* looking for the
/// matching bracket -- measured at 9.2 Ir per input byte on a 7950X, 28% of
/// the gate's total cost, and entirely wasted work because the scan below
/// finds that same end on its way through. The caller therefore takes only
/// the node's O(1) start ([`JsonCursor::text_position`], a sequential
/// select) and lets this function report the end.
///
/// **Why the echoed span is exactly the cursor's own value**, not a prefix
/// of it and not a byte more:
/// - It starts where the cursor starts, so the two spans share a start.
/// - This scanner parses exactly *one* complete value by the strict JSON
///   grammar and stops at its last byte; it never consumes a following
///   sibling, a second top-level document, the file's trailing newline, or
///   any trailing garbage, because none of those can continue a value that
///   the grammar has already closed (a `}`/`]`/closing `"` ends its token
///   outright, and a number/literal token ends at the first byte outside its
///   own character class).
/// - It can only *accept* a span the writer would echo byte for byte, which
///   in particular means no whitespace anywhere inside it -- so the only way
///   the semi-index's own tokenization could disagree about where this value
///   ends is on a spelling this scanner has already rejected. The semi-index
///   accepts a strict superset of the tokens here (lenient numbers like
///   `1.2.3`, `NaN`/`Infinity` words, unterminated strings, `\`-escapes this
///   scanner declines); on the strict, whitespace-free, canonical subset the
///   two agree, which the `debug_assert_eq!` in `stream_json`'s echo branch
///   checks against [`JsonCursor::text_range`] on every accepted span in
///   every debug build and test run.
#[cfg(test)]
#[must_use]
pub(crate) fn canonical_compact_jq_span_end(bytes: &[u8]) -> Option<usize> {
    canonical_compact_jq_span_end_at_depth(bytes, 0)
}

/// `canonical_compact_jq_span_end` for a value that sits `depth` levels down
/// already (#3909): the scan's nesting ceiling is [`MAX_VALUE_TREE_DEPTH`]
/// counted from the document root, so a caller printing a nested value, or one
/// that owes a tighter ceiling than the printer's, says where it starts. A
/// larger `depth` only narrows what is accepted.
#[must_use]
pub(crate) fn canonical_compact_jq_span_end_at_depth(bytes: &[u8], depth: usize) -> Option<usize> {
    scan_canonical_value(bytes, 0, depth, &mut ScanState::new())
}

/// Opaque result of scanning a raw document for canonical-compact jq identity
/// output *before* building a [`JsonIndex`], carried through to
/// [`JsonCursor::stream_json_with_pre_scan`] so a late-declining document
/// (e.g. a duplicate key at the end) is never scanned twice.
#[doc(hidden)]
pub struct PreCanonicalScan<'a>(CanonicalSpan<'a>);

/// Starting depth for [`try_write_canonical_identity_pre_index`]: leaves
/// `JQ_MAX_PARSING_DEPTH / 2` (128) levels of nesting before
/// [`MAX_VALUE_TREE_DEPTH`], so any certified document is guaranteed to stay
/// strictly below jq's parse-depth limit (`JQ_MAX_PARSING_DEPTH`, 256) and
/// can safely skip `JsonIndex::build` and `jq_input_depth_fault`.
const PRE_INDEX_ECHO_START_DEPTH: usize =
    MAX_VALUE_TREE_DEPTH - (crate::jq::JQ_MAX_PARSING_DEPTH / 2);

/// Attempt to certify and write a canonical-compact JSON document for a plain
/// jq identity query (`.`, `-c .`, or indented `.`) *before* building a
/// [`JsonIndex`].
///
/// - Returns `Ok(None)` when the entire document was certified canonical
///   (depth <= 128, valid UTF-8, no duplicate keys, no trailing bytes) and
///   written to `out`: the caller can skip `JsonIndex::build` and
///   `jq_input_depth_fault` completely.
/// - Returns `Ok(Some(pre_scan))` when the document declined or had repeated
///   keys: the caller builds `JsonIndex` as usual and hands `pre_scan` to
///   [`JsonCursor::stream_json_with_pre_scan`] so the document is not scanned
///   a second time.
#[doc(hidden)]
#[inline]
pub fn try_write_canonical_identity_pre_index<'a, Out: core::fmt::Write>(
    bytes: &'a [u8],
    indent: IndentSpec,
    out: &mut Out,
) -> core::result::Result<Option<PreCanonicalScan<'a>>, core::fmt::Error> {
    let Some(start) = bytes
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
    else {
        return Ok(Some(PreCanonicalScan(CanonicalSpan::Declined)));
    };
    let end_trim = bytes
        .iter()
        .rposition(|&b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .map_or(start, |i| i + 1);
    let trimmed = &bytes[start..end_trim];
    if trimmed.is_empty() {
        return Ok(Some(PreCanonicalScan(CanonicalSpan::Declined)));
    }
    match canonical_compact_jq_scan_at_depth(trimmed, PRE_INDEX_ECHO_START_DEPTH) {
        CanonicalScan::Canonical(end) if end == trimmed.len() => {
            let Ok(span) = core::str::from_utf8(trimmed) else {
                return Ok(Some(PreCanonicalScan(CanonicalSpan::Declined)));
            };
            if indent.is_compact() {
                out.write_str(span)?;
            } else {
                let mut chunked = ChunkedWrite {
                    out,
                    buf: String::new(),
                };
                write_reindented(&mut chunked, span, indent.width, indent.unit)?;
                chunked.finish()?;
            }
            Ok(None)
        }
        CanonicalScan::RepeatedKeys { end, shared } if end == trimmed.len() => {
            let scan = match core::str::from_utf8(trimmed) {
                Ok(span) => CanonicalSpan::RepeatedKeys {
                    start,
                    span,
                    shared,
                },
                Err(_) => CanonicalSpan::Declined,
            };
            Ok(Some(PreCanonicalScan(scan)))
        }
        CanonicalScan::NestedRepeatedKeys { end, object } if end == trimmed.len() => {
            let scan = match core::str::from_utf8(trimmed) {
                Ok(span) => CanonicalSpan::NestedRepeatedKeys { span, object },
                Err(_) => CanonicalSpan::Declined,
            };
            Ok(Some(PreCanonicalScan(scan)))
        }
        _ => Ok(Some(PreCanonicalScan(CanonicalSpan::Declined))),
    }
}

/// What [`JsonCursor::canonical_compact_scan`] made of a node (#7310).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CanonicalSpan<'a> {
    /// The node's text, which is already its compact jq render
    /// ([`JsonCursor::canonical_compact_span`]'s `Some`).
    Echo(&'a str),
    /// The node is an object whose every member is canonical and well
    /// formed, whose span is valid UTF-8 (so every key decodes), and these of
    /// whose key hashes ([`raw_key_hash`]) repeat
    /// ([`CanonicalScan::RepeatedKeys`]). Whether a key really does is left
    /// to the keys themselves: the scan compared 64-bit hashes of them.
    RepeatedKeys {
        /// Where the object starts in the document's text.
        start: usize,
        /// The object's text, which the scan certified member by member, so
        /// that each run of members the duplicate-key rule leaves alone is
        /// already its own compact render (#7346).
        span: &'a str,
        /// The hashes more than one key has ([`CanonicalScan::RepeatedKeys`]).
        shared: Vec<u64>,
    },
    /// The node's text, valid UTF-8, which is its compact jq render but for
    /// one object inside it that is what [`RepeatedKeys`](Self::RepeatedKeys)
    /// says of a node ([`CanonicalScan::NestedRepeatedKeys`], #7366).
    NestedRepeatedKeys {
        /// The node's text.
        span: &'a str,
        /// The object inside it, placed within `span`.
        object: Box<NestedRepeat>,
    },
    /// Anything else: the scan declined, the node has no text position, or
    /// the span it accepted is not valid UTF-8.
    Declined,
}

/// The one object inside a scanned value that the canonical scan declined only
/// on its keys' hashes, the value being canonical around it
/// ([`CanonicalScan::NestedRepeatedKeys`], #7366).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NestedRepeat {
    /// Where the object's `{` is, counted from the value's first byte.
    pub(crate) start: usize,
    /// One past the object's closing `}`, counted the same way.
    pub(crate) end: usize,
    /// How many levels below the value the object sits (1 for a member or an
    /// element of the value itself).
    pub(crate) level: usize,
    /// The hashes more than one of its keys has, as
    /// [`CanonicalScan::RepeatedKeys`]'s `shared`.
    pub(crate) shared: Vec<u64>,
}

/// What the canonical scan made of one value (#7310): the end of a span it
/// certifies, or that it declined, keeping apart the one decline a caller can
/// still use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CanonicalScan {
    /// The value's span runs to here and is canonical
    /// ([`canonical_compact_jq_span_end_at_depth`] answers `Some` with it).
    Canonical(usize),
    /// The value is an object whose span runs to `end`, every member of it
    /// is canonical, and some of its own keys' hashes repeat: a repeated key,
    /// or two distinct keys sharing a 64-bit hash. The wide tier settles this
    /// ([`scan_canonical_object_wide`]), the pairwise tier handing a repeat
    /// among the first keys over to it (`pairwise_repeat`, #7355).
    RepeatedKeys {
        /// One past the object's closing `}`.
        end: usize,
        /// The hashes more than one key has, sorted and deduplicated. Each is
        /// a [`key_hash`] of a key's raw span, the bytes between its quotes
        /// with any escape left as written ([`raw_key_hash`]).
        shared: Vec<u64>,
    },
    /// The value's span runs to `end` and is canonical but for one object
    /// inside it, which is what [`RepeatedKeys`](Self::RepeatedKeys) says of a
    /// value (#7366). A second such object, or such an object in a value that
    /// is itself one, is [`Declined`](Self::Declined).
    NestedRepeatedKeys {
        /// One past the value's last byte.
        end: usize,
        /// The object inside it.
        object: Box<NestedRepeat>,
    },
    /// Anything else the scan declines.
    Declined,
}

/// [`canonical_compact_jq_span_end_at_depth`], also saying when the value is
/// an object the scan declined only on its own keys' hashes (#7310).
///
/// The wide tier settles an object's key hashes at its closing `}`, after
/// every member has been certified, so a repeat found there leaves nothing
/// unchecked but the repeat itself. A caller that would otherwise walk the
/// object to hash every key and learn which hashes repeat, and whether it is
/// well formed, has all of that already.
///
/// An object further in that declines the same way is recorded too, and the
/// scan goes on past it (#7366): the rest of the value can still be certified,
/// so that a caller prints the text around that object and only the object by
/// its keys. One such object is recorded per scan; a second one, or the value
/// itself declining after one, declines the value as any other fault does.
#[must_use]
pub(crate) fn canonical_compact_jq_scan_at_depth(bytes: &[u8], depth: usize) -> CanonicalScan {
    let mut scan = ScanState::new();
    scan.value_member_depth = depth + 1;
    let certified = scan_canonical_value(bytes, 0, depth, &mut scan);
    // At most one object recorded a repeat (`record_repeated_keys`), and it is
    // the value itself exactly when its members sit one level below the
    // starting depth: a nested object's sit deeper.
    match (certified, scan.repeated_keys) {
        (Some(end), None) => CanonicalScan::Canonical(end),
        (
            Some(end),
            Some(RepeatedKeys {
                member_depth,
                start,
                end: object_end,
                shared,
            }),
        ) => {
            debug_assert!(member_depth > depth + 1 && start < object_end && object_end <= end);
            // A record no frame placed (a `{` left unknown) or that does not
            // sit inside the value is no use to a printer, which cuts the
            // value's text at it: decline it, as the walk is always sound.
            if start >= object_end || object_end > end || member_depth <= depth + 1 {
                return CanonicalScan::Declined;
            }
            CanonicalScan::NestedRepeatedKeys {
                end,
                object: Box::new(NestedRepeat {
                    start,
                    end: object_end,
                    level: member_depth - (depth + 1),
                    shared,
                }),
            }
        }
        (
            None,
            Some(RepeatedKeys {
                member_depth,
                end,
                shared,
                ..
            }),
        ) if member_depth == depth + 1 => CanonicalScan::RepeatedKeys { end, shared },
        (None, _) => CanonicalScan::Declined,
    }
}

/// The canonical scan's running state: the [`SpecialMask`] its string arm
/// walks, and the one record [`canonical_compact_jq_scan_at_depth`] reads
/// back (#7310): after a decline, for the value itself, and after a
/// certification, for an object further in (#7366).
///
/// `repr(C)` with the mask first, so `&mut scan.specials` is the state's own
/// address: left to order the fields, the compiler put the record first, and
/// offsetting the pointer on every key cost the wide loop 2 instructions per
/// key on a 7950X.
#[repr(C)]
struct ScanState {
    specials: SpecialMask,
    /// Set by [`scan_canonical_object_wide`] when it declines at its closing
    /// `}` only because its keys' hashes repeat (`record_repeated_keys`).
    /// Written at most once per scan: that decline ends the scan for the value
    /// itself, and a second object declining so ends it for one further in
    /// (#7366).
    repeated_keys: Option<RepeatedKeys>,
    /// The depth the members of the value the scan was asked about sit at,
    /// when the caller reads [`ScanState::repeated_keys`] back
    /// ([`canonical_compact_jq_scan_at_depth`]), and 0 (no value's members sit
    /// there) when it does not. Only for such a caller is a repeat among an
    /// object's first keys scanned on to the closing `}` for the record
    /// (`pairwise_repeat`, #7355), and an object further in that declines on
    /// its keys scanned past (#7366); the other callers decline at the
    /// repeated key, as they always did.
    value_member_depth: usize,
}

/// [`ScanState::repeated_keys`]: how deep the members of the object that
/// declined on its keys were scanned (one more than the object itself), where
/// it starts and ends, and which of its key hashes repeat.
struct RepeatedKeys {
    member_depth: usize,
    /// The object's `{`, or [`RepeatedKeys::START_UNKNOWN`] until the frame
    /// that scanned the `{` fills it in (`fill_repeat_start`): the wide tier,
    /// which records the object, does not keep it, since a second position
    /// live across its loop costs every key (#7310).
    start: usize,
    end: usize,
    shared: Vec<u64>,
}

impl RepeatedKeys {
    /// [`RepeatedKeys::start`] before it is known.
    const START_UNKNOWN: usize = usize::MAX;
}

impl ScanState {
    #[inline]
    fn new() -> Self {
        Self {
            specials: SpecialMask::new(),
            repeated_keys: None,
            value_member_depth: 0,
        }
    }
}

/// The hash the canonical scan gives a key (#7310): [`key_hash`] of its raw
/// span, the bytes between its quotes with any escape left as written, or
/// `None` for a key that is not a string token.
///
/// Within one certified object it identifies keys exactly as their decoded
/// spellings do, because the scan only certifies a key spelled the one way
/// jq's writer spells it, so two keys have the same raw span exactly when
/// they decode to the same string. It differs from [`key_hash_of`]'s decoded
/// hash for a key with an escape in it, which is why a caller holding the
/// scan's shared hashes compares keys under this one.
pub(crate) fn raw_key_hash<W: AsRef<[u64]> + Clone>(key: &StandardJson<'_, W>) -> Option<u64> {
    match key {
        StandardJson::String(s) => {
            let (raw, _escaped, _has_del) = s.raw_and_escaped();
            (raw.len() >= 2).then(|| key_hash(&raw[1..raw.len() - 1]))
        }
        _ => None,
    }
}

/// The whole-buffer form of `canonical_compact_jq_span_end`: true iff
/// that scan both accepts and consumes *all* of `bytes`. The accept
/// language the differential tests in this module's own `mod tests` are
/// written against, and the spelling the rest of this file's comments
/// use when they talk about "canonical" -- `stream_json`'s echo branch
/// itself wants the end position, not the predicate, so this exists for
/// the tests alone (#2608 follow-up).
#[cfg(test)]
#[must_use]
pub(crate) fn is_canonical_compact_jq_span(bytes: &[u8]) -> bool {
    canonical_compact_jq_span_end(bytes) == Some(bytes.len())
}

/// Scans one JSON value starting at `bytes[pos]`, returning the position
/// just past it iff that value's span is exactly the canonical compact jq
/// spelling of the value it encodes. `depth` mirrors `stream_json_pretty`'s
/// own recursion counter and is checked against the same
/// [`MAX_VALUE_TREE_DEPTH`] ceiling for the same reason: bounding the
/// native Rust call stack this recursive-descent scan itself uses. Hitting
/// the ceiling bails (`None`), never panics -- a pathologically deep
/// document is exactly the case that must fall through to
/// `stream_json_pretty`'s own real depth-exceeded error, not have this
/// checker's stack overflow instead.
///
/// `inline(always)` (#3167): inlined into the array and object loops, a
/// scalar element is scanned in the loop itself and only a container pays
/// the recursive call, which was most of the scan's own cost on a
/// numbers-only document. The depth check stays on every element, scalars
/// included, so a scalar at the ceiling still bails exactly where
/// `stream_json_pretty`'s counter would. The string arm stays one
/// out-of-line call ([`scan_json_string_span`]).
#[inline(always)]
fn scan_canonical_value(
    bytes: &[u8],
    pos: usize,
    depth: usize,
    scan: &mut ScanState,
) -> Option<usize> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    let byte = *bytes.get(pos)?;
    match byte {
        b'{' => scan_canonical_object(bytes, pos, depth, scan),
        b'[' => scan_canonical_array(bytes, pos, depth, scan),
        b'"' => scan_json_string_span(bytes, pos, &mut scan.specials).map(|(.., end)| end),
        b't' => scan_canonical_literal(bytes, pos, b"true"),
        b'f' => scan_canonical_literal(bytes, pos, b"false"),
        b'n' => scan_canonical_literal(bytes, pos, b"null"),
        b'-' | b'0'..=b'9' => scan_canonical_number(bytes, pos),
        _ => None,
    }
}

/// Matches one of `true`/`false`/`null` at `pos` exactly -- no other
/// spelling is legal JSON, so there is no "canonical vs. not" axis here the
/// way there is for numbers/strings, only "present or not".
///
/// "Exactly" is [`keyword_span`]'s whole-token rule, the same one
/// `value_at`/`text_range` apply (#3035): a prefix `nullx` or a truncated
/// `nul` is not the literal, or the echo branch would commit to re-rendering
/// a span the other two scanners reject.
fn scan_canonical_literal(bytes: &[u8], pos: usize, literal: &[u8]) -> Option<usize> {
    keyword_span(bytes, pos, literal)
}

/// The number-token rule from `canonical_compact_jq_span_end`'s own doc
/// comment: the maximal `[-+.eE0-9]*` run ([`nested_number_span`]'s span)
/// is jq's own canonical spelling iff [`is_jq_canonical_number`] says so.
///
/// Answered in one pass (#3167): [`jq_canonical_number_prefix`] reads the
/// canonical prefix straight off the document, and the span is canonical
/// exactly when the byte after that prefix could not extend
/// [`nested_number_span`]'s greedy class. Every byte of the prefix is in
/// that class (digits, `.`, a leading `-`), so if the next byte is not,
/// the greedy span ends where the prefix does and the whole span is
/// canonical; if it is (an exponent, a second `.`, a digit after a lone
/// `0`, a trailing sign), the span runs on past a prefix that is not all
/// of it, which [`is_jq_canonical_number`] rejects. A special word
/// (`-inf`, `nan`) has no integer part, so it fails the prefix either way.
/// `scan_canonical_number_agrees_with_the_two_pass_rule_3167` pins the
/// equivalence against the two-pass form this replaced, which read every
/// number twice: 48 Ir per byte of a numbers-only document on a 7950X,
/// 42% of the whole `-c .` run.
fn scan_canonical_number(bytes: &[u8], pos: usize) -> Option<usize> {
    let end = pos + jq_canonical_number_prefix(&bytes[pos..])?;
    match bytes.get(end) {
        None => Some(end),
        Some(&b) => jq_literal_boundary(b).then_some(end),
    }
}

/// The string-token rule: `bytes[pos]` must be `"`, and the scan returns
/// `(content_start, content_end, end)` -- `end` is one past the closing
/// quote, `content_start..content_end` the raw span strictly between the
/// quotes -- iff every byte in that content span is exactly what
/// [`write_json_body_jq`] would itself have emitted for the string this
/// span decodes to:
/// - a literal (unescaped) `"` ends the string;
/// - a literal `\` must be followed by one of the 7 short escapes (`"` `\`
///   `b` `f` `n` `r` `t` -- note `/` is deliberately absent: jq's writer
///   never escapes solidus, so a source `\/` is not canonical), or `u`
///   plus exactly 4 *lowercase* hex digits decoding to a control code
///   [`write_json_body_jq`] has no short form for -- `0x00..=0x07`,
///   `0x0B`, `0x0E..=0x1F`, or `0x7F` (DEL). A `\u00XX` for a codepoint
///   that *does* have a short form (`0x08`/`0x09`/`0x0A`/`0x0C`/`0x0D`) is
///   rejected here even though it decodes into the control range, because
///   the writer would have emitted the short form instead -- see
///   `canonical_compact_jq_span_end`'s own doc comment for why the
///   accept-set is narrower than "any control code fits". Anything else
///   after a backslash (uppercase hex, a surrogate half, any printable
///   codepoint, any other letter) is rejected;
/// - a literal byte `< 0x20` or `0x7F` appearing unescaped is rejected --
///   the writer always escapes these;
/// - every other byte, ASCII or a UTF-8 lead/continuation byte `>= 0x80`,
///   is literal content.
///
/// **UTF-8 validity is deliberately not decided here.** Every byte `>= 0x80`
/// is skipped over as literal content (it is not a special, see below), and the single
/// `core::str::from_utf8` `stream_json`'s echo branch already runs over the
/// whole accepted span is what actually rules on it -- a `from_utf8`
/// failure there falls through to the re-render, which produces the real
/// decode diagnostic. That is why the branch cannot treat a `from_utf8`
/// failure as an error of its own (an earlier draft did, and with the
/// in-scanner decode gone it would have turned a document the re-render
/// reports on into a bare formatting error).
///
/// This reverses #2919's reasoning, which put the decode inline precisely
/// to avoid "a second full walk of the string's bytes". The walk is real
/// but it is not the expensive one: measured on a 7950X, the byte-at-a-time
/// loop calling [`decode_code_point`](crate::text::utf8::decode_code_point)
/// cost 11.2 Ir per input byte -- 34% of
/// the whole gate -- while `from_utf8` over the accepted span cost 0.44,
/// because std's validator is vectorised and this loop was not. Moving the
/// work from a scalar per-byte decode to one vectorised pass is a ~25x
/// reduction on that term, not a duplicated cost.
///
/// **The walk itself is over a specials mask, not bytes (#3340).** A byte is
/// *plain* unless it is one of the four the arms above decide on (`"`, `\`,
/// control `< 0x20`, DEL), so the scan asks [`SpecialMask`] for the next one
/// and never visits the bytes between. The mask classifies a 64-byte block
/// once, when a string first reaches it, and every string inside the block is
/// answered from the same word with a shift and a `trailing_zeros`: no vector
/// call is paid per string or per escape, which is what made a SIMD skip
/// inside each string lose on short keys and escape-dense text (#3168). It is
/// lazy on purpose: `bytes` runs to the end of the document even when the
/// value is a small sub-value, and a document of numbers has no strings, so a
/// block is classified only when a string asks for it. The previous
/// byte-at-a-time loop survives in this module's tests as the independent
/// oracle the block walk is swept against.
///
/// Soundness is unchanged: none of `"`, `\`, or a control/DEL byte can ever
/// appear as a byte of a UTF-8 sequence, valid or not (each is `< 0x80` or
/// exactly `0x7F`, and every byte of a multi-byte sequence is `>= 0x80`), so
/// skipping a sequence can never walk past a closing quote, an
/// escape, or a byte the writer would have escaped. What the scan certifies
/// is therefore exactly "canonical **given** the span is valid UTF-8", and
/// the caller supplies the given.
///
/// The library cannot simply assume it: [`JsonIndex::build`] does no UTF-8
/// validation at all, and only the CLI substitutes invalid input ahead of
/// indexing (`utf8_lossy_document`, `src/bin/succinctly/jq_runner/input_locations.rs`), so a
/// library caller can hand a `JsonCursor` a buffer with any byte in it.
fn scan_json_string_span(
    bytes: &[u8],
    pos: usize,
    specials: &mut SpecialMask,
) -> Option<(usize, usize, usize)> {
    debug_assert_eq!(bytes.get(pos), Some(&b'"'));
    let content_start = pos + 1;
    let mut i = content_start;
    loop {
        // Jump straight to the next byte this arm must decide on (#3340):
        // the plain bytes between are never visited, and no per-string
        // vector entry is paid -- `specials` answers from a 64-byte block it
        // classified once. No special before the end of the buffer is an
        // unterminated string, which is not canonical.
        i = specials.next_special(bytes, i)?;
        match bytes[i] {
            b'"' => return Some((content_start, i, i + 1)),
            b'\\' => i += canonical_escape_len(bytes, i)?,
            // A literal control byte or DEL, which the writer always escapes.
            _ => return None,
        }
    }
}

/// The length of the escape sequence that starts at the `\` at `bytes[i]`
/// (2 for a short escape, 6 for a `\u00XX`), iff it is exactly one
/// [`write_json_body_jq`] would itself emit; `None` otherwise. The escape
/// half of [`scan_json_string_span`]'s accept rule, see its doc comment.
fn canonical_escape_len(bytes: &[u8], i: usize) -> Option<usize> {
    debug_assert_eq!(bytes.get(i), Some(&b'\\'));
    match *bytes.get(i + 1)? {
        b'"' | b'\\' | b'b' | b'f' | b'n' | b'r' | b't' => Some(2),
        b'u' => {
            let hex = bytes.get(i + 2..i + 6)?;
            if !hex
                .iter()
                .all(|h| h.is_ascii_digit() || matches!(h, b'a'..=b'f'))
            {
                return None;
            }
            let cp = hex.iter().fold(0u32, |acc, &h| {
                let digit = if h.is_ascii_digit() {
                    h - b'0'
                } else {
                    h - b'a' + 10
                };
                (acc << 4) | u32::from(digit)
            });
            matches!(cp, 0x00..=0x07 | 0x0B | 0x0E..=0x1F | 0x7F).then_some(6)
        }
        // `/` (never escaped by jq's writer), any other letter, or an
        // unrecognized byte after `\` -- all not canonical.
        _ => None,
    }
}

/// The object-token rule: `{`, then either an immediate `}` or
/// `"key":value` pairs separated by exactly one `,` with no trailing
/// comma, each key checked against [`scan_json_string_span`] and hashed
/// (raw span, undecoded -- see `canonical_compact_jq_span_end`'s own doc
/// comment for why that's sound) to bail on any repeat -- pairwise below
/// [`PAIRWISE_SPAN_SCAN_LIMIT`] keys, through one exactly sized
/// [`KeyHashes::has_repeat`] table per object above it
/// (`scan_canonical_object_wide`). A repeat among the first keys is the table's too when the
/// caller reads the record of one ([`ScanState::value_member_depth`], `pairwise_repeat`, #7355),
/// for the value and, while nothing is recorded yet, for an object further in (#7366).
fn scan_canonical_object(
    bytes: &[u8],
    pos: usize,
    depth: usize,
    scan: &mut ScanState,
) -> Option<usize> {
    debug_assert_eq!(bytes.get(pos), Some(&b'{'));
    let mut i = pos + 1;
    if bytes.get(i) == Some(&b'}') {
        return Some(i + 1);
    }
    // Small-object fast path (#2919 review): up to `PAIRWISE_SPAN_SCAN_LIMIT`
    // keys are compared pairwise via a cheap fingerprint, with no
    // allocation at all. The hash-collecting tier
    // (`scan_canonical_object_wide`) only takes over once an object turns
    // out to have more keys than that; see `PAIRWISE_SPAN_SCAN_LIMIT`'s own
    // doc comment.
    let mut small_spans: [(usize, usize); PAIRWISE_SPAN_SCAN_LIMIT] =
        [(0, 0); PAIRWISE_SPAN_SCAN_LIMIT];
    let mut small_fps: [u64; PAIRWISE_SPAN_SCAN_LIMIT] = [0; PAIRWISE_SPAN_SCAN_LIMIT];
    let mut small_count = 0usize;
    loop {
        if bytes.get(i) != Some(&b'"') {
            return None;
        }
        let (key_start, key_end, after_key) = scan_json_string_span(bytes, i, &mut scan.specials)?;
        let fp = key_span_fingerprint(&bytes[i..after_key]);
        let repeat = (0..small_count).any(|j| {
            let (s, e) = small_spans[j];
            small_fps[j] == fp && bytes[s..e] == bytes[key_start..key_end]
        });
        if repeat {
            // A genuine duplicate key (the spans are compared byte for byte), which no
            // canonical span holds. The rest of the object is scanned by the table tier, so
            // that the keys the repeat shares are recorded for a caller to print from the text
            // (#7355) instead of walking and re-rendering every member.
            return pairwise_repeat(
                bytes,
                pos,
                &small_spans[..small_count],
                (key_start, key_end),
                after_key,
                depth,
                scan,
            );
        }
        if small_count < PAIRWISE_SPAN_SCAN_LIMIT {
            small_fps[small_count] = fp;
            small_spans[small_count] = (key_start, key_end);
            small_count += 1;
        } else {
            // Overflow past the pairwise limit: the rest of the object is
            // the table tier's, seeded with the hashes of what the
            // pairwise scan already collected plus this key (#3333). Whether
            // any two repeat is decided there, once -- including a bare
            // 64-bit hash collision between keys the pairwise scan already
            // proved distinct, which this whole function treats as "bail,
            // don't try to disambiguate" (see `KeyHashes`'s own doc comment
            // on `insert`).
            return pairwise_overflow(
                bytes,
                pos,
                &small_spans[..small_count],
                (key_start, key_end),
                after_key,
                depth,
                scan,
            );
        }
        if bytes.get(after_key) != Some(&b':') {
            return None;
        }
        i = scan_canonical_value(bytes, after_key + 1, depth + 1, scan)?;
        match bytes.get(i) {
            Some(b',') => i += 1,
            Some(b'}') => return Some(i + 1),
            _ => return None,
        }
    }
}

/// The rest of an object [`scan_canonical_object`] found a repeated key in among its first
/// [`PAIRWISE_SPAN_SCAN_LIMIT`] keys, `spans` being the keys before it and `key` the repeat,
/// entered with `after_key` just past it (#7355): [`scan_canonical_object_wide`] from there, with
/// every hash so far. Without it the pairwise tier declined at the key with no record, and every
/// caller walked and re-rendered the whole object, which the same repeat after the pairwise
/// tier did not cost. Out of line and cold, so that the small-object loop keeps no state for it.
#[cold]
#[inline(never)]
fn pairwise_repeat(
    bytes: &[u8],
    pos: usize,
    spans: &[(usize, usize)],
    key: (usize, usize),
    after_key: usize,
    depth: usize,
    scan: &mut ScanState,
) -> Option<usize> {
    // Only a caller that reads the record can use it, and only the first object to decline
    // on its keys: any other scan, and a second such object, is declined at the key as it
    // always was, and not scanned to its end for nothing. An object further in is scanned on
    // as the value is, since the scan then goes on past it (#7366).
    if scan.value_member_depth == 0 || scan.repeated_keys.is_some() {
        return None;
    }
    pairwise_overflow(bytes, pos, spans, key, after_key, depth, scan)
}

/// The rest of an object whose `{` is at `pos`, from the key `key` that [`scan_canonical_object`]
/// handed over to [`scan_canonical_object_wide`] at, `spans` being the keys before it and
/// `after_key` just past it: the key past the pairwise tier (#3333), or one repeating an earlier
/// one (`pairwise_repeat`). The table tier is seeded with every key's [`key_hash`] so far.
///
/// Out of line, so that the pairwise loop's hand-off is a tail call: the table tier does not
/// keep the object's `{`, since a second position live across its loop costs every key (#7310),
/// and a record it makes of the object is given it here, once the tier returns (#7366). With that
/// fill-in after the call in the pairwise loop itself, every object paid 2 instructions more on a
/// 7950X, in the frame the loop had to keep for it.
#[inline(never)]
fn pairwise_overflow(
    bytes: &[u8],
    pos: usize,
    spans: &[(usize, usize)],
    key: (usize, usize),
    after_key: usize,
    depth: usize,
    scan: &mut ScanState,
) -> Option<usize> {
    let mut hashes = Vec::with_capacity(PAIRWISE_SPAN_SCAN_LIMIT * 4);
    for &(s, e) in spans {
        hashes.push(key_hash(&bytes[s..e]));
    }
    hashes.push(key_hash(&bytes[key.0..key.1]));
    let end = scan_canonical_object_wide(bytes, after_key, depth, scan, hashes);
    if scan.repeated_keys.is_some() {
        fill_repeat_start(scan, pos);
    }
    end
}

/// Fills in the `{` at `pos` as the start of the object [`ScanState::repeated_keys`]
/// records, if that is the object whose scan just returned to the frame that scanned its `{`
/// (#7366): an object recorded further in has had its own filled in by then, by its own frame.
#[cold]
#[inline(never)]
fn fill_repeat_start(scan: &mut ScanState, pos: usize) {
    if let Some(record) = &mut scan.repeated_keys {
        if record.start == RepeatedKeys::START_UNKNOWN {
            record.start = pos;
        }
    }
}

/// The rest of an object [`scan_canonical_object`] found wider than
/// [`PAIRWISE_SPAN_SCAN_LIMIT`] keys (#3333), entered with `after_key` just
/// past the key that overflowed the pairwise tier (or, for a caller that reads the record, that
/// repeated an earlier one, `pairwise_repeat`) and `hashes` holding
/// every key's [`key_hash`] up to and including it. Both entries build that list in
/// `pairwise_overflow`.
///
/// Past the pairwise tier the keys' hashes are only *collected*, and one
/// table sized for exactly that many keys settles them at the closing `}`
/// ([`KeyHashes::has_repeat`]). A table grown key by key was 83 Ir per key
/// on a wide object, about half of it rehashing what it had already
/// placed. An object of [`KeyHashes::SATURATING_KEYS`] keys or more, too
/// wide for that table, is settled by [`shared_key_hashes_if_any`] instead, the
/// sort every other batch caller uses past the table's ceiling (#7293).
/// It used to be declined there, which made the scan of its first 786,432
/// keys pure waste: every caller then walks the object, and the walk
/// hashes and sorts every key itself. The list costs 8 bytes per key, as
/// the walk's does.
///
/// A repeat is therefore found at the end of the object rather than at the
/// key. That is the cost of a bail only: the span is declined either way and
/// the re-render that follows is far larger than the rest of one object's
/// scan. An early checkpoint over the first hashes would recover it for a
/// repeat inside them, but charges every no-repeat object just past its width
/// more than it saves, so it was not taken (#4156; `docs/parsing/json.md`,
/// "Rejected: a checkpoint for a front-loaded repeat"). A repeat among the first keys is a
/// different case: the pairwise tier has already found it, so no check is paid for it, and the
/// scan goes on only for a caller that reads the record (#7355).
///
/// A separate function, not a branch in the loop above, so the small-object
/// loop that nearly every object takes keeps no wide-tier state and no
/// per-key test for it.
#[inline(never)]
fn scan_canonical_object_wide(
    bytes: &[u8],
    mut after_key: usize,
    depth: usize,
    scan: &mut ScanState,
    mut hashes: Vec<u64>,
) -> Option<usize> {
    // The members' depth, the one depth the loop needs: also the one the
    // record names, so that no second depth stays live across the loop (with
    // the object's own depth kept for the record, it cost the loop a stack
    // reload per key on a 7950X, #7310).
    let depth = depth + 1;
    loop {
        if bytes.get(after_key) != Some(&b':') {
            return None;
        }
        let mut i = scan_canonical_value(bytes, after_key + 1, depth, scan)?;
        match bytes.get(i) {
            Some(b',') => i += 1,
            Some(b'}') => {
                // Below the table's ceiling the exactly sized table settles the list; at or
                // past it, the sort (#7293). Branched here rather than in a helper so the
                // table's settle stays inlined into this loop, as it was before the sort.
                // A repeat the table finds, and every list past the ceiling,
                // go to the sort, which names the hashes that repeat (#7310).
                if hashes.len() < KeyHashes::SATURATING_KEYS && !KeyHashes::has_repeat(&hashes) {
                    return Some(i + 1);
                }
                return record_repeated_keys(scan, depth, i + 1, sorted_keys_shared(hashes));
            }
            _ => return None,
        }
        if bytes.get(i) != Some(&b'"') {
            return None;
        }
        let (key_start, key_end, next_after_key) =
            scan_json_string_span(bytes, i, &mut scan.specials)?;
        hashes.push(key_hash(&bytes[key_start..key_end]));
        after_key = next_after_key;
    }
}

/// Records an object [`scan_canonical_object_wide`] declines at its closing
/// `}` only because the hashes in `shared` repeat among its keys, its members
/// scanned at `member_depth` and the object ending at `end` (#7310), and
/// declines it; or, when `shared` is empty, certifies it.
///
/// Every member is certified by then, so the record is all a caller needs to
/// skip its own walk of the keys ([`CanonicalScan::RepeatedKeys`]). Out of
/// line and cold, so that the loop's common exit stays as small as it was.
///
/// An object further in than the value the scan was asked about is certified
/// once recorded (#7366): the scan goes on past it, and its caller prints the
/// text around it ([`CanonicalScan::NestedRepeatedKeys`]). Only the first
/// object is recorded, and a scan whose caller does not read the record
/// records none: an object not recorded, a second one or any in such a scan,
/// declines.
#[cold]
#[inline(never)]
fn record_repeated_keys(
    scan: &mut ScanState,
    member_depth: usize,
    end: usize,
    shared: Vec<u64>,
) -> Option<usize> {
    if shared.is_empty() {
        return Some(end);
    }
    if scan.value_member_depth == 0 || scan.repeated_keys.is_some() {
        return None;
    }
    scan.repeated_keys = Some(RepeatedKeys {
        member_depth,
        start: RepeatedKeys::START_UNKNOWN,
        end,
        shared,
    });
    (member_depth > scan.value_member_depth).then_some(end)
}

/// The key hashes that occur more than once, for an object of
/// [`KeyHashes::SATURATING_KEYS`] keys or more (#7293, #7310):
/// [`shared_key_hashes_if_any`]'s sort, since an exactly sized table would outgrow
/// the table's ceiling there and [`KeyHashes::has_repeat`] only answers the
/// conservative `true`. Both are conservative in the same way: two distinct
/// keys sharing a 64-bit hash count as a repeat, which declines the span. The
/// list rather than a yes/no, so that a decline hands the caller the hashes
/// the keys share (#7310). Out of line, so that the sort does not cost
/// `has_repeat` its inlining into `scan_canonical_object_wide`: with both
/// behind one inlined helper the table lost it, and the scan of `wide` 10 MB
/// read 1.8 M more instructions (7950X).
#[inline(never)]
fn sorted_keys_shared(hashes: Vec<u64>) -> Vec<u64> {
    shared_key_hashes_if_any(hashes)
}

/// The array-token rule: `[`, then either an immediate `]` or `value`
/// items separated by exactly one `,` with no trailing comma.
fn scan_canonical_array(
    bytes: &[u8],
    pos: usize,
    depth: usize,
    scan: &mut ScanState,
) -> Option<usize> {
    debug_assert_eq!(bytes.get(pos), Some(&b'['));
    let mut i = pos + 1;
    if bytes.get(i) == Some(&b']') {
        return Some(i + 1);
    }
    loop {
        i = scan_canonical_value(bytes, i, depth + 1, scan)?;
        match bytes.get(i) {
            Some(b',') => i += 1,
            Some(b']') => return Some(i + 1),
            _ => return None,
        }
    }
}

impl<'a, W: AsRef<[u64]> + Clone> DocumentCursor for JsonCursor<'a, W> {
    #[inline]
    fn bridged_key_note(&self, key: &str) -> Option<Option<&crate::jq::KeyNote>> {
        if !self.index.bridge_tokens {
            return None;
        }
        let Some(notes) = &self.index.key_notes else {
            return Some(None);
        };
        Some(JsonCursor::text_position(self).and_then(|offset| notes.at(offset, key)))
    }

    #[inline]
    fn word_keys_may_have_notes(&self) -> bool {
        self.index.bridge_tokens && self.index.key_notes.is_some()
    }

    #[inline]
    fn bridged_key_note_of_value(
        &self,
        key: &str,
        value: &Self::Value,
    ) -> Option<Option<&crate::jq::KeyNote>> {
        match (&self.index.key_notes, value) {
            (Some(notes), StandardJson::String(string)) if self.index.bridge_tokens => {
                Some(notes.at(string.start(), key))
            }
            _ => self.bridged_key_note(key),
        }
    }

    const PROJECTS_MEMBERS: bool = true;

    /// `JsonElements::uncons_cursor` yields the first child, then each
    /// `next_sibling`: the chain is exactly the siblings.
    const RESUMABLE_ELEMENT_SCAN: bool = true;

    #[inline]
    fn next_element(&self) -> Option<Self> {
        JsonCursor::next_sibling(self)
    }

    const STEPS_BACK: bool = true;

    #[inline]
    fn prev_element(&self) -> Option<Self> {
        JsonCursor::prev_sibling(self)
    }

    /// The balanced-parentheses excess at this node's open: a rank lookup.
    #[inline]
    fn tree_depth(&self) -> Option<usize> {
        self.index.bp().depth(self.bp_pos)
    }

    /// Computed once per index and cached there (#8330).
    #[inline]
    fn jq_document_depth_fault(&self) -> Option<&str> {
        crate::jq::document_depth_fault(self)
    }

    type Value = StandardJson<'a, W>;

    #[inline]
    fn value(&self) -> Self::Value {
        JsonCursor::value(self)
    }

    #[inline]
    fn first_child(&self) -> Option<Self> {
        JsonCursor::first_child(self)
    }

    #[inline]
    fn next_sibling(&self) -> Option<Self> {
        JsonCursor::next_sibling(self)
    }

    #[inline]
    fn prev_sibling(&self) -> Option<Self> {
        JsonCursor::prev_sibling(self)
    }

    #[inline]
    fn parent(&self) -> Option<Self> {
        JsonCursor::parent(self)
    }

    /// A JSON object's owned value holds one entry per distinct key, and its
    /// array one element per child: no merge keys, no wrapper nodes (#3483).
    #[inline]
    fn materializes_members_one_to_one(&self) -> bool {
        true
    }

    #[inline]
    fn is_object_or_null_tag(&self) -> bool {
        JsonCursor::is_object_or_null_tag(self)
    }

    fn certified_well_formed(&self, depth: usize) -> bool {
        // The scan counts against the printer's ceiling (384), the walk against its own (256):
        // the walk's `depth` is the scan's `depth` plus the difference (#3909).
        self.canonical_compact_span(
            MAX_VALUE_TREE_DEPTH - crate::jq::eval_generic::MAX_NESTING_DEPTH + depth,
        )
        .is_some()
    }

    fn plain_owned_jq(&self) -> Option<OwnedValue> {
        if !self.is_container() {
            return None;
        }
        let (value, nodes) = crate::jq::parse_plain_at(self.text, self.text_position()?)?;
        // The read holds only where the index nests the container as the text does.
        (self.index.bp().subtree_size(self.bp_pos)? == nodes).then_some(value)
    }

    fn plain_transpose_jq(&self) -> Option<OwnedValue> {
        if !self.is_container() {
            return None;
        }
        let subtree_nodes = self.index.bp().subtree_size(self.bp_pos)?;
        let (value, nodes) =
            crate::jq::parse_plain_transpose_at(self.text, self.text_position()?, subtree_nodes)?;
        // The read holds only where the index nests the container as the text does.
        (subtree_nodes == nodes).then_some(value)
    }

    #[inline]
    fn same_node(&self, other: &Self) -> bool {
        self.bp_pos == other.bp_pos
    }

    #[inline]
    fn is_container(&self) -> bool {
        JsonCursor::is_container(self)
    }

    /// #2072: a JSON cursor is `(text, index, bp_pos)`, and the first two
    /// are the document -- so the BP position alone is the node identity
    /// [`same_node`](DocumentCursor::same_node) just above compares.
    #[inline]
    fn node_id(&self) -> usize {
        self.bp_pos
    }

    /// The matching close parenthesis: every descendant's `bp_pos` lies
    /// strictly between it and this node's own (#3179).
    #[inline]
    fn subtree_end(&self) -> Option<usize> {
        self.index.bp().find_close(self.bp_pos)
    }

    /// Maximum relative excess over this node's balanced-parentheses range,
    /// matching a `first_child`/`next_sibling` walk (#8345).
    #[inline]
    fn subtree_height(&self, cap: usize) -> Option<usize> {
        self.index.bp().subtree_height_capped(self.bp_pos, cap)
    }

    /// #2072: `BalancedParens::is_open` answers `false` past the end of the
    /// vector, so one call rejects both an out-of-range id and a closing
    /// position -- the two ways an id can fail to name a node here.
    #[inline]
    fn at_node_id(&self, id: usize) -> Option<Self> {
        self.index
            .bp()
            .is_open(id)
            .then(|| JsonCursor::from_bp_position(self.index, self.text, id))
    }

    /// #2072: `text` is a borrow of the same buffer the index was built
    /// from, so the index alone identifies the document.
    #[inline]
    fn document_token(&self) -> usize {
        document_token_of(self.index, self.index.bp().len())
    }

    #[inline]
    fn text_position(&self) -> Option<usize> {
        JsonCursor::text_position(self)
    }

    /// `text` is a borrow of the same buffer the index was built from
    /// (#3035; same reasoning as `document_token`'s own doc above).
    #[inline]
    fn doc_text(&self) -> &'a [u8] {
        self.text
    }

    /// JSON is the one format whose semi-index treats `:`/`,` as
    /// interchangeable gap bytes (#1643), so it is the one format that
    /// overrides this (#1677).
    #[inline]
    fn preceding_delimiter_ok(&self, text_pos: usize, expected: Option<u8>) -> bool {
        preceding_gap_ok(self.text, text_pos, expected)
    }

    /// Re-runs the strict validator over this cursor's own document to name
    /// the real syntax error, matching [`JsonFields::malformed_member_error`]'s
    /// own reasoning (#1194) for the sibling delimiter class (#1677).
    #[inline]
    fn malformed_delimiter_error(&self) -> EvalError {
        EvalError::malformed_json_text(self.text)
    }

    #[inline]
    fn following_colon_ok(&self, key_end: usize) -> bool {
        following_gap_ok(self.text, key_end)
    }

    /// #2211: reuses the same `trailing_gap_ok` primitive this module's own
    /// `empty_container_gap_ok` free function already runs for
    /// `stream_json`/`stream_json_pretty`, and `jq_runner/json_printer.rs`'s copy already
    /// runs for `print_json` -- one gap-scanning definition, three entry
    /// points shaped for what each caller already has in hand (this one:
    /// only the container's own cursor and which bracket closes it, no
    /// resolved value or raw span required).
    #[inline]
    fn container_gap_ok(&self, close_char: u8) -> bool {
        match self.text_position() {
            Some(pos) => trailing_gap_ok(self.text, pos + 1, close_char),
            None => true,
        }
    }

    /// #2243: reuses the same `trailing_gap_ok` primitive
    /// [`container_gap_ok`](Self::container_gap_ok) does, just against a
    /// caller-supplied `gap_start` (a real last child's own end) instead of
    /// `self`'s own opening position + 1 -- `self` is only used for its
    /// shared `text` buffer, so any cursor from the same document answers
    /// identically regardless of which node it happens to point at.
    #[inline]
    fn trailing_element_gap_ok(&self, gap_start: usize, close_char: u8) -> bool {
        trailing_gap_ok(self.text, gap_start, close_char)
    }

    /// #5654: see [`DocumentCursor::number_glued_junk`].
    fn number_glued_junk(&self, text_pos: usize) -> bool {
        let text = self.text;
        let mut i = text_pos;
        if matches!(text.get(i), Some(b'-' | b'+')) {
            i += 1;
        }
        let body = i;
        while text.get(i).copied().is_some_and(is_number_span_byte) {
            i += 1;
        }
        i > body
            && text
                .get(i)
                .copied()
                .is_some_and(|b| !jq_literal_boundary(b))
    }

    /// #5683: see [`DocumentCursor::plain_int_at`].
    #[inline]
    fn plain_int_at(&self, text_pos: usize) -> Option<i64> {
        debug_assert_eq!(
            self.text_position(),
            Some(text_pos),
            "plain_int_at reads this cursor's own position"
        );
        let text = self.text;
        let mut i = text_pos;
        let negative = *text.get(i)? == b'-';
        i += usize::from(negative);
        let digits = i;
        while text.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let len = i - digits;
        // `0` alone, or 1-18 digits with no leading zero: the run `i64` holds exactly, and the
        // spelling the general decode reads as the same integer. `-0` is left to it.
        if len == 0 || len > 18 || (text[digits] == b'0' && (len > 1 || negative)) {
            return None;
        }
        // The token ends here: anything else glued on (`1.5`, `1e3`, `12x`) is not this integer.
        if !matches!(
            text.get(i),
            None | Some(b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}')
        ) {
            return None;
        }
        let mut value = 0i64;
        for &b in &text[digits..i] {
            value = value * 10 + i64::from(b - b'0');
        }
        Some(if negative { -value } else { value })
    }

    /// #5654: where this container ends, one past its closing bracket, for the trailing-gap
    /// check after a container that is its parent's last child.
    #[inline]
    fn container_text_end(&self) -> Option<usize> {
        self.container_end_bp()
    }

    #[inline]
    fn line(&self) -> usize {
        JsonCursor::line(self)
    }

    #[inline]
    fn column(&self) -> usize {
        JsonCursor::column(self)
    }

    #[inline]
    fn cursor_at_offset(&self, offset: usize) -> Option<Self> {
        JsonCursor::cursor_at_offset(self, offset)
    }

    #[inline]
    fn cursor_at_position(&self, line: usize, col: usize) -> Option<Self> {
        JsonCursor::cursor_at_position(self, line, col)
    }

    /// #1576: pretty/sort-capable, unlike before -- compact+unsorted+
    /// `Preserve` still takes the cheap verbatim-echo path below (a raw copy
    /// beats re-walking the tree, and it's already atomic: one `write_str`
    /// call, nothing to buffer), everything else recurses through
    /// `stream_json_pretty`. `JqCompat` always recurses, even when
    /// compact: reformatting a number literal (`format_number_jq_compat`)
    /// is a per-node decision the whole-value echo can't make, regardless
    /// of indentation.
    ///
    /// The recursing branch buffers into a local `String` and only copies
    /// to `out` once `stream_json_pretty` fully succeeds (#1576 review):
    /// unlike `YamlCursor`'s own `stream_json`, which streams straight to
    /// `out` and accepts a partial prefix on a later structural failure as
    /// a settled yq-mode trade (`stream_maybe_colored`'s own doc comment,
    /// #1641/#1679), real jq's own architecture parses a document fully
    /// before printing any of it -- confirmed live: `jq -c .` on
    /// `[1,2,,]` prints nothing at all before erroring, not `[1,2`. This
    /// cursor is jq's own JSON writer (unlike `YamlCursor`, which serves
    /// both jq's and yq's JSON-target output), so it needs to match that
    /// per-value atomicity, not YAML's. The buffer costs one value's worth
    /// of memory, not the whole stream's: `.[]`'s own multiple top-level
    /// results still call this once per element (`GenericResult::
    /// stream_json`'s `ManyCursor` arm), so an earlier successfully-
    /// written result stays on `out` even when a later one fails --
    /// matching real jq's own non-atomic-*across*-results streaming.
    #[inline]
    fn stream_json<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
        numbers: JsonConvention,
    ) -> StreamResult {
        // #2209: `preserves_source_values`, not `== Preserve` -- jq mode's
        // `--preserve-input` echoes the source span verbatim exactly as yq
        // does (that is what "preserve" means on this path, and it predates
        // #2209), so it must keep this fast path rather than falling into
        // the re-encoding writer below and losing both the speed and the
        // verbatim spelling.
        //
        if indent.is_compact() && !sort_keys && numbers.preserves_source_values() {
            let Some(bytes) = self.raw_bytes() else {
                return Err(StreamFailure::Fmt);
            };
            // #2985: a jq-escape-table convention (`JqPreserveInput`) can't
            // let a raw DEL byte (`0x7f`) through unescaped -- jq's own
            // escape table re-encodes it, and this path otherwise writes
            // the *entire* raw span verbatim with no per-byte inspection at
            // all. `Preserve` (yq's own, never a jq-escape-table
            // convention) is unaffected and skips the scan entirely. Every
            // *other* byte legal unescaped in JSON source is shared between
            // both escape tables (confirmed by #2591/#2592's own scope), so
            // DEL is the only reason a jq-escape-table convention can't
            // otherwise take this branch unconditionally the way `Preserve`
            // always could.
            //
            // A DEL hit substitutes its escape in place and keeps writing
            // the surrounding bytes verbatim, rather than falling through
            // to the validating writer below: this fast path exists for
            // `--preserve-input`'s *lenient*, non-validating echo (a stray
            // trailing comma still round-trips), and falling back to a real
            // parse would make that leniency depend on whether an unrelated
            // DEL byte happens to also be in the document. Caught by review
            // on the first draft, which did exactly that.
            //
            // Gating on `uses_jq_escape_table()` alone with no byte scan at
            // all (an even earlier draft) has its own failure mode:
            // disabling this fast path for a `JqPreserveInput` span with no
            // DEL at all silently canonicalizes an already-escaped six
            // character source spelling to jq's own two-character short
            // form, breaking
            // `test_preserve_input_keeps_jq_escape_table_2209`'s pinned
            // "verbatim spelling survives" behavior, which predates #2209
            // and has nothing to do with DEL.
            if numbers.del_needs_escaping(bytes) {
                let mut rest = bytes;
                while let Some(pos) = rest.iter().position(|&b| b == 0x7f) {
                    // SAFETY: JSON input is valid UTF-8 (checked during
                    // indexing); DEL (`0x7f`) can never appear as a
                    // continuation byte of a multi-byte sequence, so
                    // splitting here can't cut one in half.
                    let chunk = core::str::from_utf8(&rest[..pos]).map_err(|_| core::fmt::Error)?;
                    out.write_str(chunk)?;
                    out.write_str("\\u007f")?;
                    rest = &rest[pos + 1..];
                }
                let chunk = core::str::from_utf8(rest).map_err(|_| core::fmt::Error)?;
                return Ok(out.write_str(chunk)?);
            }
            // SAFETY: JSON input is valid UTF-8 (checked during indexing)
            let s = core::str::from_utf8(bytes).map_err(|_| core::fmt::Error)?;
            return Ok(out.write_str(s)?);
        }
        // #2608: checked *after* the `--preserve-input` branch above, so
        // that branch's own behavior is completely unchanged -- this is an
        // additional, narrower fast path for the *default* (non-preserve)
        // compact jq-compat render. `numbers == JsonConvention::JqCompat`
        // (not `uses_jq_escape_table()`, which is also true for
        // `JqPreserveInput` -- already handled and returned above) is what
        // keeps this from ever firing for a preserve-input render, and it's
        // also -- see `canonical_compact_jq_span_end`'s own doc comment for
        // the full argument -- what keeps `-a`/`--ascii-output` from ever
        // reaching it: `stream_json` has no ascii parameter at all, and
        // every caller that wants ascii-escaped output routes around this
        // method entirely rather than calling it with `JqCompat`.
        //
        // One scan answers both layouts (#7271 for the indented one, below),
        // and its decline on a wide object's repeated keys hands the
        // re-render the hashes it needs (#7310, below too).
        let scan = if !sort_keys && numbers == JsonConvention::JqCompat {
            self.canonical_compact_scan(0)
        } else {
            CanonicalSpan::Declined
        };
        self.stream_json_from_scan(out, indent, sort_keys, numbers, scan)
    }

    #[inline]
    fn stream_yaml<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        // For JSON->YAML conversion, we need to format as YAML. `sort_keys`
        // (and `indent.unit`, e.g. `--tab`) aren't implemented here for the
        // same reason as `stream_json` above; guard explicitly so a future
        // caller fails safe instead of silently getting unsorted,
        // always-space-indented output.
        if sort_keys {
            return Err(StreamFailure::Fmt);
        }
        stream_json_as_yaml(out, self.value(), 0, indent.width)
    }

    /// Decodes nothing (#2692). A malformed number is an `Error` value since
    /// #3222 and so truthy here, as every value the index cannot read is;
    /// it raises where something reads it. Until then it was a `Number` the
    /// printer rendered as `null`, and this answered falsy for it under the
    /// output's `JsonConvention` to keep `-e` consistent (#1576).
    #[inline]
    fn is_falsy(&self) -> bool {
        !self.value().is_truthy()
    }

    /// [`is_falsy`](Self::is_falsy)'s one `value()`, with the token the index
    /// could not read raising instead of reading as truthy (#7449).
    #[inline]
    fn truthiness(&self) -> Result<bool, EvalError> {
        crate::jq::json_truthiness(&self.value())
    }

    /// #1576: `JsonCursor` now implements both `stream_sequence_*` methods
    /// below (JSON only -- `stream_sequence_yaml` stays at the trait
    /// default; JSON->YAML sequence streaming is a separate, unimplemented
    /// gap, tracked as a follow-up rather than folded into this issue), so a
    /// `LazySeq` whose elements are all still cursors renders straight from
    /// the source document rather than through an `OwnedValue::Array`,
    /// matching what #757 already did for `YamlCursor`.
    #[inline]
    fn supports_sequence_streaming() -> bool {
        true
    }

    fn to_owned_values<S: EvalSemantics>(cursors: &[Self]) -> Result<Vec<OwnedValue>, EvalError> {
        cursors
            .iter()
            .map(|cursor| crate::jq::to_owned_standard_json::<S, W>(&cursor.value()))
            .collect()
    }

    #[inline]
    fn stream_sequence_json<Out: core::fmt::Write>(
        cursors: &[Self],
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
        numbers: JsonConvention,
    ) -> StreamResult {
        stream_json_sequence(
            cursors,
            out,
            0,
            indent.width,
            indent.unit,
            sort_keys,
            numbers,
        )
    }
}

impl<'a, W: AsRef<[u64]> + Clone> JsonCursor<'a, W> {
    /// Like [`DocumentCursor::stream_json`], reusing a [`PreCanonicalScan`]
    /// already computed before [`JsonIndex::build`] so late-failing documents
    /// are not scanned twice.
    #[doc(hidden)]
    pub fn stream_json_with_pre_scan<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
        numbers: JsonConvention,
        pre_scan: PreCanonicalScan<'a>,
    ) -> StreamResult {
        self.stream_json_from_scan(out, indent, sort_keys, numbers, pre_scan.0)
    }

    fn stream_json_from_scan<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
        numbers: JsonConvention,
        scan: CanonicalSpan<'a>,
    ) -> StreamResult {
        if indent.is_compact() {
            if let CanonicalSpan::Echo(span) = scan {
                return Ok(out.write_str(span)?);
            }
        }
        let value = self.value();
        if !empty_container_gap_ok(self, &value) {
            return Err(StreamFailure::Decode(EvalError::malformed_json_text(
                self.text(),
            )));
        }
        if let CanonicalSpan::Echo(span) = scan {
            let mut chunked = ChunkedWrite {
                out,
                buf: String::new(),
            };
            write_reindented(&mut chunked, span, indent.width, indent.unit)?;
            return Ok(chunked.finish()?);
        }
        let mut buf = String::new();
        match (scan, value) {
            (
                CanonicalSpan::RepeatedKeys {
                    start,
                    span,
                    shared,
                },
                StandardJson::Object(fields),
            ) => {
                let text = RepeatText::whole(span, start);
                return stream_scanned_repeats(out, fields, text, &shared, indent, numbers);
            }
            (CanonicalSpan::NestedRepeatedKeys { span, object }, value) => {
                return stream_around_scanned_repeats(
                    out, self, value, span, &object, indent, numbers,
                );
            }
            (_, value) => stream_json_pretty(
                &mut buf,
                value,
                0,
                indent.width,
                indent.unit,
                sort_keys,
                numbers,
                0,
            )?,
        }
        Ok(out.write_str(&buf)?)
    }
}

impl<'a, W: AsRef<[u64]> + Clone> DocumentValue for StandardJson<'a, W> {
    type Cursor = JsonCursor<'a, W>;
    type Fields = JsonFields<'a, W>;
    type Elements = JsonElements<'a, W>;

    #[inline]
    fn is_null(&self) -> bool {
        matches!(
            self,
            StandardJson::Null | StandardJson::Spelled(crate::jq::ScalarKind::Null, _)
        )
    }

    #[inline]
    fn null_spelling(&self) -> Option<&'static str> {
        match self {
            StandardJson::Spelled(crate::jq::ScalarKind::Null, text) => Some(text),
            _ => None,
        }
    }

    #[inline]
    fn as_spelled_bool(&self) -> Option<(bool, Option<&'static str>)> {
        match self {
            StandardJson::Bool(b) => Some((*b, None)),
            StandardJson::Spelled(kind, text) => kind.as_bool().map(|b| (b, Some(*text))),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            StandardJson::Bool(b) => Some(*b),
            StandardJson::Spelled(kind, _) => kind.as_bool(),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            StandardJson::Number(n) => n.as_i64().ok(),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            StandardJson::Number(n) => n.as_f64().ok(),
            _ => None,
        }
    }

    fn bridge_computed_float(&self) -> Option<f64> {
        match self {
            StandardJson::Number(n) => n.bridge_computed_float(),
            _ => None,
        }
    }

    fn bridge_computed_int(&self) -> Option<i64> {
        match self {
            StandardJson::Number(n) => n.bridge_computed_int(),
            _ => None,
        }
    }

    fn number_token_address(&self) -> Option<usize> {
        match self {
            StandardJson::Number(n) => n.token_address(),
            _ => None,
        }
    }

    fn number_text(&self) -> Option<Cow<'_, str>> {
        match self {
            StandardJson::Number(n) => core::str::from_utf8(n.raw_bytes()).ok().map(Cow::Borrowed),
            _ => None,
        }
    }

    fn valid_number_text(&self) -> Option<Cow<'_, str>> {
        match self {
            // #7315: the grammar pass is the UTF-8 check too (`valid_number_str`).
            StandardJson::Number(n) => {
                crate::json::validate::valid_number_str(n.raw_bytes()).map(Cow::Borrowed)
            }
            _ => None,
        }
    }

    fn number_literal(&self) -> Option<Cow<'_, str>> {
        match self {
            StandardJson::Number(n) => {
                // The ordinary document number: no bridge token to decode, and an RFC 8259
                // spelling. Everything else is `lenient_number_literal`.
                if !n.bridge {
                    if let Some(text) = crate::json::validate::valid_number_str(n.raw_bytes()) {
                        return Some(Cow::Borrowed(text));
                    }
                }
                lenient_number_literal(n)
            }
            _ => None,
        }
    }

    fn as_str(&self) -> Option<Cow<'_, str>> {
        match self {
            StandardJson::String(s) => s.as_str().ok(),
            _ => None,
        }
    }

    /// The span's content bytes, quotes stripped, when it carries no
    /// escape -- in which case they *are* the decoded key, so the
    /// duplicate-key probe can hash them without going through `as_str`
    /// (#1514). `raw_and_escaped` reports both from the one scan it makes
    /// for the closing quote, so the escape test is free.
    fn key_raw_unescaped(&self) -> Option<&[u8]> {
        match self {
            StandardJson::String(s) => {
                // `has_del` (#2591) doesn't matter here: this probe hashes
                // the *decoded* content for duplicate-key comparison, and a
                // raw DEL byte's decoded value is itself either way -- the
                // convention-specific re-escaping question it exists for is
                // strictly an output concern.
                let (raw, escaped, _has_del) = s.raw_and_escaped();
                // A well-formed span is `"..."`; anything shorter than the
                // two quotes is a truncated document, and has no content to
                // hand back.
                if escaped || raw.len() < 2 {
                    None
                } else {
                    Some(&raw[1..raw.len() - 1])
                }
            }
            _ => None,
        }
    }

    /// [`key_raw_unescaped`](DocumentValue::key_raw_unescaped) and the span's
    /// end from the one `raw_and_escaped` scan (#3343). An unterminated span
    /// (`raw` not ending in its closing quote) answers `None`, and that guard
    /// is load-bearing: `find_end` stops at the end of the text there, so
    /// `start + raw.len()` would now agree with it, but an unterminated key
    /// must not be answered from this one scan. It takes the two-call path
    /// (#5541).
    #[inline]
    fn key_raw_unescaped_with_end(&self) -> Option<(&[u8], usize)> {
        match self {
            StandardJson::String(s) => {
                let (raw, escaped, _has_del) = s.raw_and_escaped();
                if escaped || raw.len() < 2 || raw[raw.len() - 1] != b'"' {
                    None
                } else {
                    Some((&raw[1..raw.len() - 1], s.start() + raw.len()))
                }
            }
            _ => None,
        }
    }

    fn string_decode_error(&self) -> Option<&'static str> {
        match self {
            StandardJson::String(s) => s.as_str().err().map(JsonError::message),
            _ => None,
        }
    }

    /// One `as_str()` for both answers, where the trait default would run
    /// two (#965 item 10).
    ///
    /// This type does not override `key_string()`, so it inherits
    /// `as_str()` there -- meaning the default `decoded_key_str` decodes the
    /// same span twice on the success path, discarding the first `Cow`
    /// entirely. `JsonString::as_str` caches nothing: each call re-scans for
    /// the closing quote, re-scans for a backslash, re-validates UTF-8, and
    /// for an escaped key allocates a fresh `decode_escapes` buffer.
    ///
    /// `Ok(None)` for a non-`String` key preserves `key_string()`'s `None`
    /// -- the #1194 fault a caller still has to raise on.
    fn decoded_key_str(&self) -> Result<Option<Cow<'_, str>>, &'static str> {
        match self {
            StandardJson::String(s) => s.as_str().map(Some).map_err(JsonError::message),
            _ => Ok(None),
        }
    }

    /// Like [`decoded_key_str`](Self::decoded_key_str), but applies yq's JSON reader key rules on
    /// decode failure (#8511): per-byte U+FFFD substitution for raw invalid UTF-8 (#4536) and
    /// Go-compatible surrogate decoding (`\uD800` -> U+FFFD, valid surrogate pairs joined, #3589),
    /// while still returning `Err` for invalid escape introducers (`\q`) and malformed `\u` hex
    /// digits (`\u00zz`, `\u12`). Only called when `EvalSemantics::RAISE_ON_UNDECODABLE_KEY` is
    /// true (yq mode), leaving `succinctly jq` untouched.
    fn display_key_kind_checked(&self) -> Result<Option<(Cow<'_, str>, bool)>, &'static str> {
        match self {
            StandardJson::String(s) => match s.as_str() {
                Ok(text) => Ok(Some((text, false))),
                Err(JsonError::InvalidUtf8 | JsonError::InvalidUnicodeEscape) => {
                    decode_json_key_yq(s)
                        .map(|text| Some((Cow::Owned(text), false)))
                        .map_err(JsonError::message)
                }
                Err(e) => Err(e.message()),
            },
            _ => Ok(None),
        }
    }

    /// Unlike [`key_raw_unescaped`](Self::key_raw_unescaped), this answers
    /// for an escaped span too -- including one whose escape is invalid --
    /// since it exists only as a display fallback for a key that fails to
    /// *decode* (#1642), not for hashing.
    fn key_raw_source_span(&self) -> Option<&[u8]> {
        match self {
            StandardJson::String(s) => {
                let raw = s.raw_bytes();
                (raw.len() >= 2).then(|| &raw[1..raw.len() - 1])
            }
            // Unreachable as it stands -- `key_display_string`'s only
            // caller (`document.rs`) reaches this method solely behind
            // `string_decode_error().is_some()`, which for this type is
            // itself only `Some` on the `String` arm above -- but the
            // trait's return type is an `Option` and something has to be
            // written here. `None` matches the trait default.
            _ => None,
        }
    }

    /// The two token-shaped variants each already carry their own opening
    /// position (#1643's `JsonString::start`/`JsonNumber::start`), so a
    /// caller that has decoded either can reuse it for #1677's delimiter
    /// check for free.
    fn text_start(&self) -> Option<usize> {
        match self {
            StandardJson::String(s) => Some(s.start()),
            StandardJson::Number(n) => Some(n.start()),
            _ => None,
        }
    }

    /// Only `String`: a key is never a `Number` on a well-formed document,
    /// and this is used for nothing else (#1677).
    fn text_end(&self) -> Option<usize> {
        match self {
            StandardJson::String(s) => Some(s.end()),
            _ => None,
        }
    }

    /// #2243: delegates to this module's own (now-shared) `scalar_end_pos`
    /// free function -- every variant answers `start + its own byte length`
    /// (`s`/`n`'s own `raw_bytes().len()` for `String`/`Number`, a fixed
    /// 4/5/4 for `Bool(true)`/`Bool(false)`/`Null`), trusting the caller's
    /// `start` rather than re-deriving it from `s`/`n`'s own `start()`
    /// (which would be redundant work when `start` is already this same
    /// value's own resolved position, the only way callers ever have one
    /// to pass).
    fn scalar_text_end(&self, start: usize) -> Option<usize> {
        scalar_end_pos(start, self)
    }

    fn as_object(&self) -> Option<Self::Fields> {
        match self {
            StandardJson::Object(fields) => Some(*fields),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<Self::Elements> {
        match self {
            StandardJson::Array(elements) => Some(*elements),
            _ => None,
        }
    }

    fn type_name(&self) -> &'static str {
        match self {
            StandardJson::Null => "null",
            StandardJson::Spelled(kind, _) => kind.type_name(),
            StandardJson::Bool(_) => "boolean",
            StandardJson::Number(_) => "number",
            StandardJson::String(_) => "string",
            StandardJson::Array(_) => "array",
            StandardJson::Object(_) => "object",
            StandardJson::Error(_) => "error",
        }
    }

    fn is_error(&self) -> bool {
        matches!(self, StandardJson::Error(_))
    }

    fn error_message(&self) -> Option<&'static str> {
        match self {
            StandardJson::Error(msg) => Some(msg),
            _ => None,
        }
    }

    /// The container's node while the list still stands at its first child (or the container
    /// was empty), through `whole_container_cursor` (#8332).
    #[inline]
    fn own_cursor(&self) -> Option<JsonCursor<'a, W>> {
        match self {
            StandardJson::Object(fields) => fields.whole_container_cursor(),
            StandardJson::Array(elements) => elements.whole_container_cursor(),
            _ => None,
        }
    }

    /// A scalar: its copy is the value (#8332).
    #[inline]
    fn machine_reads_copy(&self) -> bool {
        matches!(
            self,
            StandardJson::Null
                | StandardJson::Spelled(..)
                | StandardJson::Bool(_)
                | StandardJson::Number(_)
                | StandardJson::String(_)
        )
    }
}

/// `DocumentValue::number_literal` of a number that is not an RFC 8259 spelling read off a
/// document: a reindex bridge token, or one of the lenient spellings jq reads.
///
/// Out of line and cold for the reason `JsonCursor::lenient_number_at` is (#7384): the
/// `number_literal` a fold over a document's numbers calls once per element is then the bridge
/// test and one grammar check.
#[cold]
#[inline(never)]
fn lenient_number_literal<'a>(n: &JsonNumber<'a>) -> Option<Cow<'a, str>> {
    // #1071: the bridge's token for a document `.inf`/`.NaN` stands for
    // the spelling the owned value carried.
    if let Some(literal) = n.bridge_nonfinite_literal() {
        return Some(Cow::Borrowed(literal));
    }
    // #2802: so does the token for a scalar written in a non-JSON spelling.
    if let Some(spelling) = n.bridge_spelling() {
        return Some(Cow::Owned(spelling));
    }
    let bytes = n.raw_bytes();
    if let Some(text) = crate::json::validate::valid_number_str(bytes) {
        return Some(Cow::Borrowed(text));
    }
    // Real jq's own number reader tolerates a redundant
    // leading zero that strict RFC 8259 doesn't (`007` ->
    // `7`, `007e5` -> `7E+5`, `007.500` -> `7.500`) -- #1149,
    // same leniency as `OwnedValue::from_number_bytes`'s own
    // leading-zero handling (shared gate via
    // `strip_redundant_leading_zeros`, since this trait impl
    // has no access to that jq-layer type). Reached by
    // `--argjson`/`--jsonargs` (`parse_json_value`'s own
    // normalize-and-retry validation lets a leading-zero
    // literal survive to materialize here) and this crate's
    // own `.json`-file input path, which both materialize
    // through this generic `DocumentValue` trait rather than
    // `from_number_bytes` directly. `--slurpfile`/`--seq`
    // don't reach this arm at all -- both validate via a
    // stricter path with no leading-zero retry
    // (`parse_json_stream`'s `serde_json::Deserializer`,
    // `parse_json_seq`'s own `validate::validate`), so
    // a leading-zero literal there still errors/is dropped
    // before ever reaching `number_literal()` (confirmed
    // live; pre-existing, out-of-scope gap, unchanged by this
    // fix). Returns the *original*
    // `bytes` here, not the stripped copy the gate check
    // builds -- dropping the redundant zero is purely a
    // display-time concern (`format_number_jq_compat`), not
    // something the stored spelling itself needs to already
    // reflect (matches `from_number_bytes`'s own leading-dot
    // and leading-zero handling, both of which store the
    // original text for the same reason).
    // Real jq's own number reader also accepts a leading `.`
    // (with or without a preceding `-`) when at least one digit
    // follows (`.5` -> `0.5`, `-.5` -> `-0.5`, #1171) -- same
    // leniency as `OwnedValue::from_number_bytes`'s own
    // leading-dot handling, shared gate via `has_leading_dot`.
    // Checked before the leading-zero-strip escape below (no
    // int digits to strip in the first place for a leading-dot
    // token, so the two never compose the way the leading-zero
    // and trailing-dot escapes do) -- missing entirely until
    // #2240's own code review found it: `--argjson` navigating
    // through this generic-evaluator path (not
    // `from_number_bytes`'s own primary document-input path)
    // silently lost precision on a leading-dot literal instead
    // of preserving its spelling, once #2240's own fix let
    // `--argjson` accept one in the first place.
    if crate::json::validate::has_leading_dot(bytes) {
        return core::str::from_utf8(bytes).ok().map(Cow::Borrowed);
    }
    let zero_stripped = crate::json::validate::strip_redundant_leading_zeros(bytes);
    if let Some(stripped) = &zero_stripped {
        if crate::json::validate::is_valid_number(stripped) {
            return core::str::from_utf8(bytes).ok().map(Cow::Borrowed);
        }
    }
    // Real jq's own number reader also tolerates a trailing
    // `.` immediately before an exponent marker (`1.e999` ->
    // `1.0e999`) -- same leniency as
    // `OwnedValue::from_number_bytes`'s own trailing-dot
    // handling (#2220, shared gate via
    // `has_trailing_dot_before_exponent`). Checked against the
    // leading-zero-stripped form above (when one exists), not
    // always `bytes` itself, so the two escapes compose: a
    // token can have both a redundant leading zero *and* a
    // trailing dot before its exponent at once (`007.e999`).
    // Returns the *original* `bytes`, matching every other
    // escape in this function and in `from_number_bytes`.
    let base = zero_stripped.as_deref().unwrap_or(bytes);
    if crate::json::validate::has_trailing_dot_before_exponent(base) {
        return core::str::from_utf8(bytes).ok().map(Cow::Borrowed);
    }
    // A leading `+` (#2877): `+X` is `X` in jq, and the
    // literal is the *unsigned* text, borrowed from the same
    // span one byte in -- the same peel
    // `OwnedValue::from_number_bytes` makes, re-running the
    // four gates above on the unsigned text
    // (`is_preservable_number_literal` names that exact set).
    // decNumber's special words (`nan`, `-Infinity`, ...)
    // deliberately reach none of these gates and return `None`
    // here: they have no JSON spelling to preserve, so the
    // caller's `as_f64` fallback hands back the bare value
    // instead, exactly as `from_number_bytes` does.
    if let Some(text) = n.bridge_signed_overflowed_int() {
        return Some(Cow::Borrowed(text));
    }
    if let Some(unsigned) = crate::json::validate::strip_leading_plus(bytes) {
        if crate::json::validate::is_preservable_number_literal(unsigned) {
            return core::str::from_utf8(unsigned).ok().map(Cow::Borrowed);
        }
    }
    // The semi-index scanner accepts number *spans* more
    // leniently than RFC 8259 beyond just a leading zero
    // (e.g. `1.2.3` — see #966): echoing such text verbatim
    // would produce invalid JSON output. Fall through to
    // `as_i64`/`as_f64` (still lenient, but numerically
    // sound) or `Null`.
    None
}

impl<'a, W: AsRef<[u64]> + Clone> DocumentFields for JsonFields<'a, W> {
    type Value = StandardJson<'a, W>;
    type Cursor = JsonCursor<'a, W>;

    #[inline]
    fn has_resolvable_merge_key(&self) -> bool {
        self.has_copied_merge()
    }

    #[inline]
    fn json_merge_view(&self) -> Option<crate::jq::JsonMergeView> {
        let slot = self.slot.as_ref()?;
        (!slot.index.json_merges.is_empty())
            .then(|| self.json_merge_view_slow(slot.index))
            .flatten()
    }

    fn uncons(&self) -> Option<(DocumentField<Self::Value, Self::Cursor>, Self)> {
        let (field, rest) = JsonFields::uncons(self)?;
        Some((
            DocumentField {
                key: field.key(),
                value: field.value(),
                key_cursor: field.key_cursor(),
                value_cursor: field.value_cursor(),
            },
            rest,
        ))
    }

    #[inline]
    fn uncons_cursors(&self) -> Option<(Self::Cursor, Self::Cursor, Self)> {
        let (field, rest) = JsonFields::uncons(self)?;
        Some((field.key_cursor(), field.value_cursor(), rest))
    }

    /// The inherent `JsonFields::uncons` builds a `JsonField` of two
    /// cursors and materializes nothing, so a key-only walk pays for one
    /// `key()` and no `value()` -- which is the difference between this
    /// and the trait default (#1514).
    fn uncons_key(&self) -> Option<(Self::Value, Self::Cursor, Self)> {
        let (field, rest) = JsonFields::uncons(self)?;
        Some((field.key(), field.key_cursor(), rest))
    }

    fn find(&self, name: &str) -> Result<Option<Self::Value>, EvalError> {
        JsonFields::find(self, name)
    }

    fn find_cursor(&self, name: &str) -> Result<Option<Self::Cursor>, EvalError> {
        JsonFields::find_cursor(self, name)
    }

    #[inline]
    fn find_cursor_counted(&self, name: &str) -> (Result<Option<Self::Cursor>, EvalError>, usize) {
        JsonFields::find_cursor_counted(self, name)
    }

    #[inline]
    fn find_cursors_counted(
        &self,
        names: &[&str],
        found: &mut [Option<Self::Cursor>],
    ) -> (Result<(), EvalError>, usize) {
        JsonFields::find_cursors_counted(self, names, found)
    }

    /// The retained child cursor *is* the next key node (#3913); an exhausted
    /// list, and an empty container's tagged slot (#3180), hold none.
    #[inline]
    fn head_key_cursor(&self) -> Option<Self::Cursor> {
        if self.has_copied_merge() {
            return None;
        }
        self.current()
    }

    fn is_empty(&self) -> bool {
        JsonFields::is_empty(self)
    }

    /// Re-runs the strict validator over this object's own document to name
    /// the real syntax error, rather than the generic wording the trait
    /// default has to settle for (#1194).
    ///
    /// Reachable only once a malformed member has already been found, so a
    /// well-formed document never pays for the pass. The cursor is what makes
    /// this possible here and not in the generic evaluator: `JsonCursor` keeps
    /// the document text, where `DocumentCursor` exposes only a position.
    ///
    /// Falls back to the trait default's shape when the list is somehow empty
    /// -- there is no cursor to read a document from, and inventing a position
    /// would be worse than saying less.
    fn malformed_member_error(&self) -> EvalError {
        match self.current() {
            Some(cursor) => EvalError::malformed_json_text(cursor.text()),
            // #2286: decode_failure, not new -- same always-uncatchable tag
            // the cursor-present arm gets via malformed_json_text, so this
            // fallback doesn't quietly reintroduce the gap for the one case
            // (empty list, no cursor to read) that skips it.
            None => EvalError::decode_failure("Invalid JSON text"),
        }
    }

    /// JSON is the one format that can present an unpaired child, so it is
    /// the one format that overrides this (#1194). See the inherent
    /// [`JsonFields::ends_unpaired`].
    fn ends_unpaired(&self) -> bool {
        JsonFields::ends_unpaired(self)
    }
}

impl<'a, W: AsRef<[u64]> + Clone> DocumentElements for JsonElements<'a, W> {
    type Value = StandardJson<'a, W>;
    type Cursor = JsonCursor<'a, W>;

    fn uncons(&self) -> Option<(Self::Value, Self)> {
        JsonElements::uncons(self)
    }

    fn uncons_cursor(&self) -> Option<(Self::Cursor, Self)> {
        JsonElements::uncons_cursor(self)
    }

    fn get(&self, index: usize) -> Option<Self::Value> {
        JsonElements::get_fast(self, index)
    }

    fn is_empty(&self) -> bool {
        JsonElements::is_empty(self)
    }

    fn all_elements_object_or_null(&self) -> bool {
        JsonElements::all_elements_object_or_null(self)
    }

    fn head_id(&self) -> Option<(usize, usize)> {
        self.current().map(|c| (c.node_id(), c.document_token()))
    }

    /// An element's list is its cursor (`slot` untagged), and a cursor is
    /// `(text, index, bp_pos)`, so the node id rebuilds it exactly.
    fn at_head_id(&self, id: usize) -> Option<Self> {
        let cursor = self.current()?.at_node_id(id)?;
        Some(JsonElements { slot: Some(cursor) })
    }

    /// Re-runs the strict validator, mirroring
    /// [`JsonFields::malformed_member_error`]'s own reasoning (#1194) for
    /// the array delimiter class (#1677).
    fn malformed_element_error(&self) -> EvalError {
        match self.current() {
            Some(cursor) => EvalError::malformed_json_text(cursor.text()),
            // #2286: same fallback fix as JsonFields::malformed_member_error
            // above.
            None => EvalError::decode_failure("Invalid JSON text"),
        }
    }
}

// ============================================================================
// JSON to JSON Streaming Helpers (#1576)
// ============================================================================

/// jq's indented spelling of `span`, a value [`JsonCursor::canonical_compact_span`]
/// certified (#7271): what [`stream_json_pretty`] writes for it with `width` copies of
/// `unit` per level, unsorted, under `JsonConvention::JqCompat`.
///
/// A certified span is exactly the compact render, so the indented render is the same
/// tokens with whitespace between them, and only five bytes decide where it goes, all of
/// them outside strings: an opening bracket starts a new line one level in (an empty
/// container stays `[]`/`{}`), a comma starts a new line at the same level, a closing
/// bracket starts a new line one level out, and a colon becomes `": "`. Strings, numbers
/// and literals are copied as they are, since the certificate says they are already jq's
/// spelling. `pretty_render_of_a_certified_span_is_its_reindentation_7271` checks this
/// against `stream_json_pretty` on generated documents.
#[inline]
fn write_reindented<Out: core::fmt::Write>(
    out: &mut Out,
    span: &str,
    width: usize,
    unit: char,
) -> core::fmt::Result {
    write_reindented_at(out, span, width, unit, 0)
}

/// Static newline + up to 64 spaces / 16 tabs so `write_reindented_at` emits
/// `\n` + indentation in a single `write_str` call for typical depths.
const NEWLINE_SPACES: &str = "\n                                                                ";
const NEWLINE_TABS: &str = "\n\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t";

/// [`write_reindented`] for text that starts `level` levels in, or that leaves
/// some brackets open (#7366): the text around an object written by other
/// means, whose lines are indented from where it starts, as the whole
/// value's would be at that point; or a value or a comma-separated run of
/// members of an object being written at that level (#7346), the caller
/// having written the line break and indentation before it.
#[inline(always)]
fn write_reindented_at<Out: core::fmt::Write + ?Sized>(
    out: &mut Out,
    span: &str,
    width: usize,
    unit: char,
    level: usize,
) -> core::fmt::Result {
    let bytes = span.as_bytes();
    let mut depth = level;
    let mut copied = 0usize;
    let mut i = 0usize;
    let line = |out: &mut Out, depth: usize| -> core::fmt::Result {
        let count = depth * width;
        if unit == ' ' && count < NEWLINE_SPACES.len() {
            return out.write_str(&NEWLINE_SPACES[..=count]);
        }
        if unit == '\t' && count < NEWLINE_TABS.len() {
            return out.write_str(&NEWLINE_TABS[..=count]);
        }
        out.write_char('\n')?;
        write_json_indent(out, count, unit)
    };
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                // A certified string's only escapes are `\x` pairs, so the first unescaped
                // quote ends it.
                i += 1;
                while let Some(at) = bytes[i..].iter().position(|&b| b == b'"' || b == b'\\') {
                    i += at;
                    if bytes[i] == b'"' {
                        break;
                    }
                    i += 2;
                }
                i += 1;
            }
            open @ (b'[' | b'{') => {
                let close = if open == b'[' { b']' } else { b'}' };
                if bytes.get(i + 1) == Some(&close) {
                    out.write_str(&span[copied..i + 2])?;
                    i += 2;
                } else {
                    out.write_str(&span[copied..=i])?;
                    depth += 1;
                    line(out, depth)?;
                    i += 1;
                }
                copied = i;
            }
            close @ (b']' | b'}') => {
                if copied < i {
                    out.write_str(&span[copied..i])?;
                }
                depth -= 1;
                line(out, depth)?;
                out.write_char(close as char)?;
                i += 1;
                copied = i;
            }
            b',' => {
                out.write_str(&span[copied..=i])?;
                line(out, depth)?;
                i += 1;
                copied = i;
            }
            b':' => {
                out.write_str(&span[copied..=i])?;
                out.write_char(' ')?;
                i += 1;
                copied = i;
            }
            _ => i += 1,
        }
    }
    if copied < span.len() {
        out.write_str(&span[copied..])?;
    }
    Ok(())
}

/// The bytes [`ChunkedWrite`] gathers before passing them on: large enough
/// that a render's many small writes reach the real writer as a few large
/// ones, small enough that the output is never held whole (#7271).
const CHUNKED_WRITE_BYTES: usize = 64 * 1024;

/// A writer that passes what it is given on to `out` a chunk of
/// [`CHUNKED_WRITE_BYTES`] at a time (a single write of that size or more goes on by itself,
/// whole, #7356), for a render that is known not to fail
/// and so need not be held back whole (#7271, `JsonCursor::stream_json`).
/// [`ChunkedWrite::finish`] writes what is left.
struct ChunkedWrite<'o, Out: core::fmt::Write> {
    out: &'o mut Out,
    buf: String,
}

impl<Out: core::fmt::Write> ChunkedWrite<'_, Out> {
    fn finish(self) -> core::fmt::Result {
        if self.buf.is_empty() {
            return Ok(());
        }
        self.out.write_str(&self.buf)
    }

    /// Passes the gathered chunk on. Out of line and cold, so that the render's many
    /// write sites inline only the push and the length check, as they do into a `String`.
    #[cold]
    #[inline(never)]
    fn pass_on(&mut self) -> core::fmt::Result {
        self.out.write_str(&self.buf)?;
        self.buf.clear();
        Ok(())
    }

    /// The write that reaches the limit. A write that is itself a chunk's worth goes to `out` as
    /// it is, after the gathered bytes, and is never pushed: gathered, it would have held a 50 MiB
    /// string token a second time (#7356). Any other write joins the buffer and the buffer is
    /// passed on, as every write that reaches the limit always was. Cold for the same reason as
    /// [`Self::pass_on`].
    #[cold]
    #[inline(never)]
    fn pass_on_with(&mut self, s: &str) -> core::fmt::Result {
        if s.len() < CHUNKED_WRITE_BYTES {
            self.buf.push_str(s);
            return self.pass_on();
        }
        if !self.buf.is_empty() {
            self.pass_on()?;
        }
        self.out.write_str(s)
    }
}

impl<Out: core::fmt::Write> core::fmt::Write for ChunkedWrite<'_, Out> {
    #[inline]
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        // The length is checked before the push, so a write of a chunk's worth or more is never
        // gathered: one string token of 50 MiB was held whole here (#7356).
        if self.buf.len() + s.len() >= CHUNKED_WRITE_BYTES {
            return self.pass_on_with(s);
        }
        self.buf.push_str(s);
        Ok(())
    }

    #[inline]
    fn write_char(&mut self, c: char) -> core::fmt::Result {
        self.buf.push(c);
        if self.buf.len() >= CHUNKED_WRITE_BYTES {
            return self.pass_on();
        }
        Ok(())
    }
}

#[cfg(test)]
mod pretty_streaming_tests_7271 {
    use super::*;

    /// Records every write, so a test can tell a render passed on in pieces from one held
    /// back and written whole.
    #[derive(Default)]
    struct Writes(Vec<usize>, String);

    impl core::fmt::Write for Writes {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            self.0.push(s.len());
            self.1.push_str(s);
            Ok(())
        }
    }

    const TWO: IndentSpec = IndentSpec {
        width: 2,
        unit: ' ',
    };

    /// About 200 KB of canonical compact JSON, three chunks' worth of indented output.
    fn certified_doc() -> String {
        let items: Vec<String> = (0..4000)
            .map(|i| {
                format!(
                    r#"{{"id":{i},"n":[1,-2.5,null,true],"s":"é😀\n{}"}}"#,
                    "x".repeat(10)
                )
            })
            .collect();
        format!(r#"{{"xs":[{}]}}"#, items.join(","))
    }

    fn render(json: &[u8], indent: IndentSpec, sort: bool) -> (StreamResult, Writes) {
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let mut out = Writes::default();
        let result = root.stream_json(&mut out, indent, sort, JsonConvention::JqCompat);
        (result, out)
    }

    /// A certified span's indented render reaches the writer in chunks of at most
    /// `CHUNKED_WRITE_BYTES` (plus the write that crossed the line), not as one whole
    /// value, and the text is the one the buffered render writes (`-S` still buffers).
    #[test]
    fn a_certified_span_streams_its_indented_render_in_chunks_7271() {
        let doc = certified_doc();
        assert!(doc.len() > 3 * CHUNKED_WRITE_BYTES / 2);
        let (result, streamed) = render(doc.as_bytes(), TWO, false);
        result.unwrap();
        assert!(streamed.0.len() > 2, "{:?}", streamed.0);
        assert!(streamed.0.iter().all(|&n| n < 2 * CHUNKED_WRITE_BYTES));
        let (result, whole) = render(doc.as_bytes(), TWO, true);
        result.unwrap();
        assert_eq!(whole.0.len(), 1, "-S keeps the whole-value buffer");
        // Every object's keys are already in order, so `-S` renders the same text, whole.
        assert_eq!(streamed.1, whole.1);
        assert!(streamed
            .1
            .starts_with("{\n  \"xs\": [\n    {\n      \"id\": 0,\n      \"n\": [\n        1,"));
        assert!(streamed
            .1
            .ends_with("\"s\": \"é😀\\nxxxxxxxxxx\"\n    }\n  ]\n}"));
    }

    /// One write of a chunk's worth or more goes to the writer as it is, and never into the
    /// buffer: a 50 MiB string token was gathered whole before (#7356). The writes around it keep
    /// their order and the buffer stays below the limit.
    #[test]
    fn a_long_write_bypasses_the_chunk_buffer_7356() {
        let long = "x".repeat(3 * CHUNKED_WRITE_BYTES + 5);
        let mut out = Writes::default();
        let mut chunked = ChunkedWrite {
            out: &mut out,
            buf: String::new(),
        };
        core::fmt::Write::write_str(&mut chunked, "head,").unwrap();
        core::fmt::Write::write_str(&mut chunked, &long).unwrap();
        assert!(
            chunked.buf.capacity() < CHUNKED_WRITE_BYTES,
            "{}",
            chunked.buf.capacity()
        );
        core::fmt::Write::write_str(&mut chunked, ",tail").unwrap();
        chunked.finish().unwrap();
        assert_eq!(out.0, [5, long.len(), 5]);
        assert_eq!(out.1, format!("head,{long},tail"));

        // A write under the limit that reaches it with the buffer's help joins the buffer, and
        // the whole is passed on, as every write that reaches the limit always was.
        let mut out = Writes::default();
        let mut chunked = ChunkedWrite {
            out: &mut out,
            buf: String::new(),
        };
        let part = "y".repeat(CHUNKED_WRITE_BYTES - 3);
        core::fmt::Write::write_str(&mut chunked, &part).unwrap();
        core::fmt::Write::write_str(&mut chunked, "zzzz").unwrap();
        assert_eq!(chunked.buf, "");
        core::fmt::Write::write_str(&mut chunked, "w").unwrap();
        chunked.finish().unwrap();
        assert_eq!(out.0, [part.len() + 4, 1]);

        // The boundaries: a write of exactly the limit with an empty buffer bypasses it; one byte
        // short of it joins the buffer, which a `write_char` then carries to the limit.
        let mut out = Writes::default();
        let mut chunked = ChunkedWrite {
            out: &mut out,
            buf: String::new(),
        };
        let exact = "e".repeat(CHUNKED_WRITE_BYTES);
        core::fmt::Write::write_str(&mut chunked, &exact).unwrap();
        assert!(chunked.buf.is_empty() && chunked.buf.capacity() == 0);
        let short = "s".repeat(CHUNKED_WRITE_BYTES - 1);
        core::fmt::Write::write_str(&mut chunked, &short).unwrap();
        assert_eq!(chunked.buf.len(), short.len());
        core::fmt::Write::write_char(&mut chunked, 'c').unwrap();
        assert_eq!(chunked.buf, "");
        chunked.finish().unwrap();
        assert_eq!(out.0, [exact.len(), CHUNKED_WRITE_BYTES]);
    }

    /// The re-indenter writes what the tree walk writes, for every certified document the
    /// generator draws: nested and empty containers, keys and strings holding the structural
    /// bytes and escaped quotes, every canonical scalar, and each indentation unit and width.
    #[test]
    fn pretty_render_of_a_certified_span_is_its_reindentation_7271() {
        use rand::{RngExt, SeedableRng};
        use rand_chacha::ChaCha8Rng;

        const STRINGS: &[&str] = &[
            "",
            "a",
            "[",
            "]",
            "{",
            "}",
            ",",
            ":",
            "a, b: [c]",
            r#"\""#,
            r"\\",
            r#"\\\""#,
            "é😀",
            r"\n",
            r"\u0000",
            r"\u007f",
            " ",
            "x\u{7f}",
            r"]\u001f,",
            r"\u001f:",
            r"{\u001f",
            r"\u001f}",
        ];
        const SCALARS: &[&str] = &[
            "0", "-1", "42", "3.5", "-0.25", "1e+100", "true", "false", "null",
        ];
        fn value(rng: &mut ChaCha8Rng, depth: u32, out: &mut String) {
            if depth == 0 || rng.random_bool(0.3) {
                if rng.random_bool(0.5) {
                    out.push('"');
                    out.push_str(STRINGS[rng.random_range(0..STRINGS.len())]);
                    out.push('"');
                } else {
                    out.push_str(SCALARS[rng.random_range(0..SCALARS.len())]);
                }
                return;
            }
            let n = rng.random_range(0..5);
            if rng.random_bool(0.5) {
                out.push('[');
                for i in 0..n {
                    if i > 0 {
                        out.push(',');
                    }
                    value(rng, depth - 1, out);
                }
                out.push(']');
            } else {
                out.push('{');
                for i in 0..n {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&format!(
                        r#""k{i}{}":"#,
                        STRINGS[rng.random_range(0..STRINGS.len())]
                    ));
                    value(rng, depth - 1, out);
                }
                out.push('}');
            }
        }

        let mut rng = ChaCha8Rng::seed_from_u64(7271);
        let mut certified = 0;
        for _ in 0..3000 {
            let mut doc = String::new();
            value(&mut rng, 5, &mut doc);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let Some(span) = root.canonical_compact_span(0) else {
                continue;
            };
            certified += 1;
            for indent in [
                TWO,
                IndentSpec {
                    width: 1,
                    unit: ' ',
                },
                IndentSpec {
                    width: 7,
                    unit: ' ',
                },
                IndentSpec {
                    width: 1,
                    unit: '\t',
                },
            ] {
                let mut walked = String::new();
                stream_json_pretty(
                    &mut walked,
                    root.value(),
                    0,
                    indent.width,
                    indent.unit,
                    false,
                    JsonConvention::JqCompat,
                    0,
                )
                .unwrap();
                let mut reindented = String::new();
                write_reindented(&mut reindented, span, indent.width, indent.unit).unwrap();
                assert_eq!(reindented, walked, "{doc}");
            }
        }
        assert!(certified > 1500, "only {certified} documents certified");
    }

    /// Indentation written from a run of the unit is the unit repeated, at every width the
    /// run's length divides unevenly, for spaces, tabs and any other unit.
    #[test]
    fn indent_from_a_run_is_the_unit_repeated_7271() {
        for unit in [' ', '\t', '-'] {
            for n in 0..200 {
                let mut out = String::new();
                write_json_indent(&mut out, n, unit).unwrap();
                assert_eq!(out, unit.to_string().repeat(n), "{n} x {unit:?}");
            }
        }
    }

    /// A fault anywhere, even past the last chunk boundary, makes the scan decline the span,
    /// so the render is held back and nothing at all reaches the writer, as in jq.
    #[test]
    fn a_late_fault_writes_nothing_7271() {
        let doc = certified_doc();
        let late = doc.rfind(r#""id":"#).unwrap() + 5;
        let mut bad = doc.clone().into_bytes();
        bad[late] = b'@';
        let mut trailing = doc.as_bytes()[..doc.len() - 2].to_vec();
        trailing.extend_from_slice(b",]}");
        for json in [bad, trailing] {
            for indent in [
                TWO,
                IndentSpec {
                    width: 1,
                    unit: '\t',
                },
            ] {
                let (result, out) = render(&json, indent, false);
                assert!(result.is_err());
                assert!(out.0.is_empty(), "{:?}", out.0);
            }
        }
    }
}

/// Stream a JSON value as (pretty- or compact-, sorted- or unsorted-) JSON,
/// without materializing an `OwnedValue` -- the pretty-capable counterpart
/// [`JsonCursor::stream_json`] falls back to for anything but the
/// compact+unsorted+`Preserve` case, which echoes raw source bytes instead
/// (cheaper than re-walking the tree to reproduce them unchanged).
///
/// Structurally mirrors [`stream_json_as_yaml`] above (and
/// `YamlCursor::stream_json_value` in `src/yaml/light.rs`, #757's own
/// pretty-capable cursor writer): thread `current_indent`/`indent_spaces`/
/// `unit`/`sort_keys` down through the recursion, write `,`/newline+indent
/// between entries only when `indent_spaces > 0`, collect-and-sort object
/// fields only when `sort_keys`. Simpler than both siblings in one respect:
/// JSON has no tags, aliases or per-position scalar-type resolution to
/// worry about, so this recurses on plain [`StandardJson`] values (not
/// cursors) exactly like [`stream_json_as_yaml`] does.
#[allow(clippy::too_many_arguments)] // STYLE-0004: mirrors stream_owned_value_json_with_at_depth's own suppression; every param is threaded through this function's own recursion.
fn stream_json_pretty<W: AsRef<[u64]> + Clone, Out: core::fmt::Write>(
    out: &mut Out,
    value: StandardJson<'_, W>,
    current_indent: usize,
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
    numbers: JsonConvention,
    depth: usize,
) -> StreamResult {
    // #1576 review: this writer recurses on plain values, not through
    // `to_owned_at_depth`/`to_owned_cursor_at_depth`, so it doesn't get
    // either of those functions' own `assert_nesting_depth` guard for
    // free. Matches `print_json`'s own choice (`src/bin/succinctly/
    // jq_runner/json_printer.rs`, its own doc comment explains why in detail) rather
    // than `to_owned_at_depth`'s: this writer, like `print_json`, already
    // streams partial output before a leaf can fail, so a catchable error
    // is required, not a panic -- and `MAX_VALUE_TREE_DEPTH` (384), not
    // the narrower `MAX_NESTING_DEPTH` (256), is the ceiling every other
    // value-tree consumer (including `print_json`) uses for exactly this
    // reason (#1819).
    if depth >= MAX_VALUE_TREE_DEPTH {
        return Err(StreamFailure::Decode(EvalError::new(
            nesting_depth_exceeded_message(MAX_VALUE_TREE_DEPTH),
        )));
    }
    match value {
        StandardJson::Null => Ok(out.write_str("null")?),
        StandardJson::Spelled(kind, _) => Ok(out.write_str(kind.canonical_text())?),
        StandardJson::Bool(b) => Ok(out.write_str(if b { "true" } else { "false" })?),
        StandardJson::Number(n) => Ok(write_json_number(out, n, numbers)?),
        StandardJson::String(s) => write_json_string_pretty(out, s, numbers),
        StandardJson::Array(elements) => {
            if elements.is_empty() {
                return Ok(out.write_str("[]")?);
            }
            out.write_char('[')?;
            let next_indent = current_indent + indent_spaces;
            let mut first = true;
            let mut rest = elements;
            // Tracks the last element and its position, for the trailing-comma check after the
            // loop (`[1,2,]`): its end is resolved for the last one only (#5654, a container's end
            // is a lookup).
            let mut last_child: Option<(JsonCursor<'_, W>, usize)> = None;
            // Cursor-yielding `uncons_cursor`, not the plain value
            // `Iterator`/`IntoIterator` impl: #1677's missing/doubled
            // `,` check needs each element's own `text_position()`, which
            // only the cursor carries -- `to_owned_at_depth`'s identical
            // array arm (`eval_generic.rs`) is the precedent this mirrors.
            while let Some((elem_cursor, next)) = rest.uncons_cursor() {
                if !first {
                    out.write_char(',')?;
                }
                last_child = None;
                // Resolved once and reused below for both the trailing-gap
                // bookkeeping and the recursive render, instead of a second
                // `elem_cursor.value()` re-deriving the same value (#1576
                // review).
                // #1803: `element_gap_ok_at`, not `element_gap_ok` -- this
                // site needs the resolved `pos` itself for `value_at(pos)`
                // and `scalar_end_pos(pos, ..)` just below, so it cannot
                // give up the position the way the `bool`-only sibling does.
                // Routing through the shared method anyway keeps the
                // `is_first` -> delimiter mapping at one definition.
                let elem_value = if let Some(pos) = elem_cursor.text_position() {
                    if !elem_cursor.element_gap_ok_at(pos, first) {
                        return Err(StreamFailure::Decode(
                            elem_cursor.malformed_delimiter_error(),
                        ));
                    }
                    let elem_value = elem_cursor.value_at(pos);
                    // #1576 review: `stream_json`'s root-only empty-
                    // container check (see `empty_container_gap_ok`) never
                    // reaches a non-root element like this one, so a stray
                    // `,` inside a *nested* empty container (`[{"a": [,]}]`)
                    // needs its own check here, against this element's own
                    // cursor.
                    if !empty_container_gap_ok(&elem_cursor, &elem_value) {
                        return Err(StreamFailure::Decode(EvalError::malformed_json_text(
                            elem_cursor.text(),
                        )));
                    }
                    last_child = Some((elem_cursor, pos));
                    elem_value
                } else {
                    elem_cursor.value()
                };
                first = false;
                rest = next;
                if indent_spaces > 0 {
                    out.write_char('\n')?;
                    write_json_indent(out, next_indent, unit)?;
                }
                stream_json_pretty(
                    out,
                    elem_value,
                    next_indent,
                    indent_spaces,
                    unit,
                    sort_keys,
                    numbers,
                    depth + 1,
                )?;
            }
            // #1676: a trailing `,` (`[1,2,]`), or (#5654) junk after a container that is the
            // last element.
            if let Some((cursor, gap_start)) = last_child
                .and_then(|(cursor, pos)| cursor.last_child_text_end(pos).map(|end| (cursor, end)))
            {
                if !trailing_gap_ok(cursor.text(), gap_start, b']') {
                    return Err(StreamFailure::Decode(EvalError::malformed_json_text(
                        cursor.text(),
                    )));
                }
            }
            if indent_spaces > 0 {
                out.write_char('\n')?;
                write_json_indent(out, current_indent, unit)?;
            }
            Ok(out.write_char(']')?)
        }
        StandardJson::Object(fields) => {
            if fields.is_empty() {
                return Ok(out.write_str("{}")?);
            }
            // The mode's own `COLLAPSE_DUPLICATE_KEYS` rule (true for jq --
            // a repeated key collapses to one field, first position, last
            // value, exactly `IndexMap::insert` semantics; false for
            // `--preserve-input`/yq, every occurrence kept, real yq's own
            // behavior #1008 -- the same axis `numbers` already selects,
            // ADR-0018 rule 5, so `JqCompat` doubles as the collapse flag
            // here too).
            let collapse = numbers == JsonConvention::JqCompat;
            // #2720: the fields are materialized only when the writer
            // genuinely needs all of them in hand before it can write the
            // first, which is `-S` (every key, to sort). Every other
            // object is validated by one key-only walk
            // (`repeat_plan_checked`, #1194/#1677/#2261's checks, the same
            // ones the materializing `effective_fields_checked` runs) and
            // then streamed straight off `uncons` in document order. The
            // materialized path used to be unconditional: a 144-byte
            // `DocumentField` per field, 22.9 MB for perf-guard's 2 MB
            // `wide` fixture, and half of the identity print's
            // instructions on a 7950X.
            //
            // #7311: an object that repeats a key under a collapsing mode
            // streams too. Its plan names the few fields the rule changes
            // (a repeated key's first occurrence takes its last value, and
            // its later occurrences go), found by decoding only the keys
            // whose hash another key shares. Materializing such an object
            // instead peaked at 2.6-2.9 GB for `.` over a 100 MB object of
            // 7.1 M keys with one repeat, where the plan peaks at the
            // 260-370 MB the same object takes without it (7950X, M4 Pro).
            let materialized = if sort_keys {
                let items =
                    effective_fields_checked(&fields, collapse).map_err(StreamFailure::Decode)?;
                // Sort by the *decoded* key, matching `-S`'s meaning
                // everywhere else in this codebase (`write_object_entries`
                // in `src/jq/stream.rs`, `YamlCursor::stream_json_value` in
                // `src/yaml/light.rs`) -- not by the raw source span, which
                // could disagree with decoded order for an escaped key.
                let mut keyed = Vec::with_capacity(items.len());
                for field in items {
                    let StandardJson::String(k) = field.key else {
                        // `effective_fields_checked` already refused any
                        // key that isn't a well-formed `String` token
                        // (#1194's `key_is_malformed`), so this is
                        // unreachable in practice, matching
                        // `stream_json_as_yaml`'s own key arm.
                        keyed.push((String::new(), field));
                        continue;
                    };
                    let key_str = k.as_str().map_err(json_decode_failure)?;
                    keyed.push((key_str.into_owned(), field));
                }
                crate::util::sort::sort_slice_by(&mut keyed, |a, b| a.0.cmp(&b.0));
                Some(
                    keyed
                        .into_iter()
                        .map(|(_, field)| field)
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            };
            let plan = if sort_keys {
                None
            } else {
                repeat_plan_checked(&fields, collapse, false).map_err(StreamFailure::Decode)?
            };
            out.write_char('{')?;
            let next_indent = current_indent + indent_spaces;
            let mut first = true;
            match (materialized, plan) {
                (Some(items), _) => {
                    for field in items {
                        stream_json_field(
                            out,
                            field.key,
                            field.value,
                            &field.value_cursor,
                            first,
                            next_indent,
                            indent_spaces,
                            unit,
                            sort_keys,
                            numbers,
                            depth,
                        )?;
                        first = false;
                    }
                }
                (None, None) => {
                    // The inherent `JsonFields::uncons`, not the trait's:
                    // two cursors per field and nothing decoded until the
                    // writer asks (`key()`/`value()` below), where the trait
                    // wrapper materializes a `DocumentField` up front.
                    let mut walk = fields;
                    while let Some((field, rest)) = JsonFields::uncons(&walk) {
                        stream_json_field(
                            out,
                            field.key(),
                            field.value(),
                            &field.value_cursor(),
                            first,
                            next_indent,
                            indent_spaces,
                            unit,
                            sort_keys,
                            numbers,
                            depth,
                        )?;
                        first = false;
                        walk = rest;
                    }
                }
                (None, Some(plan)) => stream_json_planned_fields(
                    out,
                    fields,
                    plan,
                    next_indent,
                    indent_spaces,
                    unit,
                    numbers,
                    depth,
                )?,
            }
            if indent_spaces > 0 {
                out.write_char('\n')?;
                write_json_indent(out, current_indent, unit)?;
            }
            Ok(out.write_char('}')?)
        }
        // Unlike `stream_json_as_yaml`'s identical-looking arm below (a
        // pre-existing, unrelated writer this fix intentionally leaves
        // alone), silently substituting `null` here is a real regression
        // for this writer specifically (#1576 review): before this writer
        // existed, every `map`/`sort`/etc. result reached `to_owned_cursor`
        // (via the `OwnedValue::Array` fallback), which already raises a
        // proper `#1194`-class diagnostic for a structurally malformed
        // member/element (confirmed live: `map(.)` on
        // `[1, {"bad": xyz123}]` reports "unexpected character" and exits
        // 5 through that path) -- `map(.)` never used to silently emit
        // `null` for this, so this writer must not start doing that either
        // now that it renders `map`'s cursors directly. `EvalError::new`
        // with `msg` isn't as specific as `to_owned_cursor`'s own
        // `malformed_member_error`/`malformed_element_error` (this writer
        // recurses on plain values, not cursors+fields, so that richer
        // context isn't available here) -- but a real error is what
        // matters: the caller (`GenericResult::stream_json`'s `LazySeq`
        // arm) discards this writer's own partial output rather than the
        // whole document silently reading back as valid JSON with a
        // fabricated `null`. #2286: `decode_failure`, not `new` -- matches
        // this same function's `malformed_json_text`-tagged arms just above
        // (same uncatchable #1194 error class), and keeps this arm
        // consistent with every other `StandardJson::Error` site fixed by
        // #2286.
        StandardJson::Error(msg) => Err(StreamFailure::Decode(EvalError::decode_failure(msg))),
    }
}

/// The fields of an object that repeats a key, for [`stream_json_pretty`]'s
/// object arm: its streaming walk, asking `plan` what becomes of each field
/// (#7311), never under `-S`.
///
/// Out of line and cold, so that the writer every value recurses through
/// keeps the size it had; see `plan_repeats` (`src/jq/document.rs`) for what
/// keeping it in line cost.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)] // STYLE-0004: stream_json_pretty's own ambients, which this loop threads through.
fn stream_json_planned_fields<W: AsRef<[u64]> + Clone, Out: core::fmt::Write>(
    out: &mut Out,
    fields: JsonFields<'_, W>,
    mut plan: RepeatPlan<JsonCursor<'_, W>>,
    next_indent: usize,
    indent_spaces: usize,
    unit: char,
    numbers: JsonConvention,
    depth: usize,
) -> StreamResult {
    let mut first = true;
    let mut walk = fields;
    let mut at = 0usize;
    while let Some((field, rest)) = JsonFields::uncons(&walk) {
        walk = rest;
        at += 1;
        let (value, value_cursor) = match plan.fate(at - 1) {
            FieldFate::Unchanged => (field.value(), field.value_cursor()),
            FieldFate::Value(cursor) => (cursor.value(), cursor),
            FieldFate::Dropped => continue,
        };
        stream_json_field(
            out,
            field.key(),
            value,
            &value_cursor,
            first,
            next_indent,
            indent_spaces,
            unit,
            false,
            numbers,
            depth,
        )?;
        first = false;
    }
    Ok(())
}

/// Where an object [`stream_scanned_repeats`] prints sits (#7346, #7366): its
/// own text, and the certified text of the value around it.
#[derive(Clone, Copy, Debug)]
struct RepeatText<'s> {
    /// The object's text, which the scan certified member by member.
    span: &'s str,
    /// Where `span` starts in the document.
    start: usize,
    /// The value's text before the object; empty when the object is the value.
    before: &'s str,
    /// The value's text after the object; empty when the object is the value.
    after: &'s str,
    /// How many levels in the object is, 0 when it is the value.
    level: usize,
}

impl<'s> RepeatText<'s> {
    /// An object that is the whole value being printed.
    fn whole(span: &'s str, start: usize) -> Self {
        Self {
            span,
            start,
            before: "",
            after: "",
            level: 0,
        }
    }
}

/// The unsorted `JqCompat` print, compact or indented, of an object the
/// canonical scan certified member by member and declined only because the
/// hashes in `shared` repeat among its keys (#7310,
/// [`CanonicalSpan::RepeatedKeys`]), with the certified text around it when it
/// sits inside the value being printed (#7366,
/// [`stream_around_scanned_repeats`]), all written from `text` (#7346).
///
/// Such an object is well formed, the scan has hashed every key and found
/// which hashes repeat, and since its span is valid UTF-8 every key decodes:
/// everything the object arm's `repeat_plan_checked` takes a key-only walk
/// for. So the plan is built from the scan's list straight away, and from the
/// object's text ([`text_repeat_plan`], #7350): a byte loop over its members,
/// where walking the index over every field cost about 470 instructions a
/// member over the echo.
///
/// Every member is certified, so each run of members the plan leaves alone is
/// already its own compact render, and a planned field is its first
/// occurrence's key and its last occurrence's value, both certified too. The
/// object is cut into those pieces of its span ([`cut_planned_text`]) and
/// written from them ([`write_planned_piece`]), without walking or rendering
/// the members between the plan's steps: as they stand for `-c`, and
/// re-indented otherwise, through [`ChunkedWrite`], which passes a run of a
/// chunk's worth or more on by itself (#7356), so the output is never held
/// whole. The text around the object is written the same way. The cut is
/// checked whole before anything
/// is written, and after that only the writer can fail, so nothing is written
/// that a decline would have to retract (`evaluate_m2_fast_path`'s fall back
/// to the general path relies on that). Walking and re-rendering every member
/// instead took about 3x the time of the same object without the repeat,
/// which is echoed.
///
/// An object the text walk leaves alone is planned by the fields' walk instead
/// ([`repeat_plan_from_shared`], comparing each key under the scan's own hash,
/// [`raw_key_hash`], and recording where each step lies), and written from its
/// text the same way; one whose plan is too dense to keep its spans, or has no
/// plan, is written by that walk ([`stream_planned_object`]), with the text
/// around it, whole into a buffer, as a declined value is.
///
/// Out of line and cold: it is the rare branch of [`JsonCursor::stream_json`],
/// whose echo arms are the common ones.
#[cold]
#[inline(never)]
fn stream_scanned_repeats<W: AsRef<[u64]> + Clone, Out: core::fmt::Write>(
    out: &mut Out,
    fields: JsonFields<'_, W>,
    text: RepeatText<'_>,
    shared: &[u64],
    indent: IndentSpec,
    numbers: JsonConvention,
) -> StreamResult {
    let RepeatText {
        span,
        start,
        before,
        after,
        level,
    } = text;
    let at = |value: &usize| Some(*value);
    let position_of = match text_repeat_plan(span, start, shared) {
        TextPlan::Plan(plan) => {
            if cut_planned_text(&plan, at, span, start, &mut |_| Ok(())).is_some() {
                return write_planned_text(out, &plan, at, text, indent);
            }
            Some(JsonCursor::text_position as PositionOf<_>) // patchcov: coverage tolerate-line reason="unreachable: a text plan's spans come from the text it cuts (#7350); kept so a mismatch takes the fields' walk"
        }
        // The walk would give its spans up at the same field.
        TextPlan::Dense => None,
        // The walk would find no plan either: the object arm writes it.
        TextPlan::NoPlan => {
            let mut buf = String::new();
            write_around(&mut buf, before, 0, indent)?;
            stream_planned_object(&mut buf, fields, None, indent, numbers, level)?;
            write_around(&mut buf, after, level, indent)?;
            return Ok(out.write_str(&buf)?);
        }
        TextPlan::Walk => Some(JsonCursor::text_position as PositionOf<_>),
    };
    let plan = repeat_plan_from_shared(&fields, shared, raw_key_hash, position_of);
    let at = JsonCursor::text_position;
    match plan {
        Some(plan) if cut_planned_text(&plan, at, span, start, &mut |_| Ok(())).is_some() => {
            write_planned_text(out, &plan, at, text, indent)
        }
        plan => {
            let mut buf = String::new();
            write_around(&mut buf, before, 0, indent)?;
            stream_planned_object(&mut buf, fields, plan, indent, numbers, level)?;
            write_around(&mut buf, after, level, indent)?;
            Ok(out.write_str(&buf)?)
        }
    }
}

/// Writes the object [`stream_scanned_repeats`] prints from its text, with the
/// text around it, by `plan`, whose values are found in the text by `at`
/// (#7346, #7350). The caller has cut the same plan from the same text once
/// already, so the cut cannot fail here and only the writer can.
fn write_planned_text<C: Copy, Out: core::fmt::Write>(
    out: &mut Out,
    plan: &RepeatPlan<C>,
    at: impl Fn(&C) -> Option<usize>,
    text: RepeatText<'_>,
    indent: IndentSpec,
) -> StreamResult {
    let RepeatText {
        span,
        start,
        before,
        after,
        level,
    } = text;
    let mut chunked = ChunkedWrite {
        out,
        buf: String::new(),
    };
    let mut first = true;
    write_around(&mut chunked, before, 0, indent)?;
    let written = cut_planned_text(plan, at, span, start, &mut |piece| {
        write_planned_piece(&mut chunked, piece, &mut first, indent, level)
    })
    .map(|written| {
        written
            .and_then(|()| write_around(&mut chunked, after, level, indent))
            .and_then(|()| chunked.finish())
    });
    // The caller cut the same plan from the same text.
    written
        .unwrap_or(Err(core::fmt::Error))
        .map_err(StreamFailure::from)
}

/// The certified text around an object [`stream_scanned_repeats`] prints
/// (#7366): as it stands for `-c`, and otherwise re-indented from `level`, the
/// level it starts at ([`write_reindented_at`]).
fn write_around<Out: core::fmt::Write + ?Sized>(
    out: &mut Out,
    text: &str,
    level: usize,
    indent: IndentSpec,
) -> core::fmt::Result {
    if text.is_empty() {
        Ok(())
    } else if indent.is_compact() {
        out.write_str(text)
    } else {
        write_reindented_at(out, text, indent.width, indent.unit, level)
    }
}

/// An object [`stream_scanned_repeats`] does not write from its text, written
/// by its plan's walk ([`stream_json_planned_fields`], #7310): most of its
/// fields have a step (`StepSpan::DENSE_FROM`), so its text plan gave up its
/// spans, or its text did not cut. With no plan at all, because the
/// shared hashes are a bare collision between different keys, the object arm
/// writes it, which costs that rare object its key walk.
fn stream_planned_object<W: AsRef<[u64]> + Clone, Out: core::fmt::Write>(
    out: &mut Out,
    fields: JsonFields<'_, W>,
    plan: Option<RepeatPlan<JsonCursor<'_, W>>>,
    indent: IndentSpec,
    numbers: JsonConvention,
    level: usize,
) -> StreamResult {
    let Some(plan) = plan else {
        return stream_json_pretty(
            out,
            StandardJson::Object(fields),
            level * indent.width,
            indent.width,
            indent.unit,
            false,
            numbers,
            level,
        );
    };
    out.write_char('{')?;
    stream_json_planned_fields(
        out,
        fields,
        plan,
        (level + 1) * indent.width,
        indent.width,
        indent.unit,
        numbers,
        level,
    )?;
    if indent.width > 0 {
        out.write_char('\n')?;
        write_json_indent(out, level * indent.width, indent.unit)?;
    }
    Ok(out.write_char('}')?)
}
/// The repeat plan of an object the canonical scan certified member by member
/// and declined only because the hashes in `shared` repeat among its keys
/// ([`CanonicalSpan::RepeatedKeys`]), found from its text `span`, which starts
/// at byte `start` of the document (#7350). Each step's value is where that
/// value starts in the document, and each step's span ([`StepSpan`]) the
/// positions of its key, its value and the next field's key, as
/// [`cut_planned_text`] reads them ([`TextPlan::Plan`]). Otherwise it says why
/// there is none: no key repeats, the shared hashes being a bare collision
/// ([`TextPlan::NoPlan`]); the plan is too dense to keep its spans
/// ([`TextPlan::Dense`]); or the members are long ([`TEXT_WALK_MEMBER_BYTES`])
/// or `span` is not the certified object it should be ([`TextPlan::Walk`]),
/// which leaves the object to the fields' walk, recording the same spans from
/// the index (`repeat_plan_from_shared`'s `position_of`).
///
/// The members are cut as the scan certified them ([`certified_value_end`]):
/// a string at its first unescaped quote, found a word at a time
/// ([`word_special_mask`]), a container by [`container_end`], and a number or
/// a literal at its member's `,`. No cut reads past a budget of
/// [`TEXT_WALK_MEMBER_BYTES`] a member, with 64 members' worth to spare, so an
/// object of long members is handed over after at most that much text, however
/// few its members. Each key is hashed between its quotes as the
/// scan hashed it ([`key_hash`] of the raw span, escapes as written), and only
/// a key whose hash is in `shared` is handed to the duplicate-key rule
/// ([`RepeatPlanBuilder`], the one `repeat_plan_checked` builds with), under
/// its raw spelling. Within one certified object that groups keys exactly as
/// their decoded spellings do ([`raw_key_hash`]): the scan certifies a key only
/// when it is spelled the one way jq's writer spells it, so two keys have the
/// same raw span exactly when they decode to the same string.
///
/// Walking the index instead (`uncons_key` and `uncons` over every member,
/// [`repeat_plan_from_shared`]) cost about 470 instructions a member over the
/// echo on the 100 MB `wide` object, whose members are about 14 bytes of text
/// (M4 Pro).
fn text_repeat_plan(span: &str, start: usize, shared: &[u64]) -> TextPlan {
    text_plan_or_walk(span, start, shared).unwrap_or(TextPlan::Walk)
}

/// What [`text_repeat_plan`] made of an object (#7350).
enum TextPlan {
    /// The plan, its spans found in the text.
    Plan(RepeatPlan<usize>),
    /// No key repeats: the shared hashes are a bare collision between
    /// different keys, which the fields' walk would find too (it groups keys
    /// as this walk does), so the object goes to the object arm.
    NoPlan,
    /// More than half the fields have a step ([`StepSpan::dense`]): the fields'
    /// walk would give up its spans at the same field, so it need not record
    /// them.
    Dense,
    /// No plan from the text: the object is left to the fields' walk, which
    /// records its spans.
    Walk,
}

#[cfg(test)]
impl TextPlan {
    /// The plan, when there is one.
    fn plan(self) -> Option<RepeatPlan<usize>> {
        match self {
            Self::Plan(plan) => Some(plan),
            Self::NoPlan | Self::Dense | Self::Walk => None,
        }
    }
}

/// [`text_repeat_plan`], `None` for [`TextPlan::Walk`]: a cut that failed,
/// because `span` is not a certified object or a member ran past the budget.
fn text_plan_or_walk(span: &str, start: usize, shared: &[u64]) -> Option<TextPlan> {
    let bytes = span.as_bytes();
    let close = bytes.len().checked_sub(1)?;
    if bytes.first() != Some(&b'{') || bytes[close] != b'}' || close == 1 {
        return None;
    }
    // The members, without the closing brace, so that no cut runs past it.
    let text = &bytes[..close];
    let mut plan = RepeatPlanBuilder::default();
    let mut spans: Vec<StepSpan> = Vec::new();
    // Whether the last step waits for the position of the next field's key.
    let mut awaiting_next = false;
    let mut at = 0usize;
    // The first byte of the member being cut: its key's opening quote.
    let mut key = 1usize;
    loop {
        // No cut reads past this: members longer than that on average are
        // cheaper walked, and the walk takes the object.
        let budget = (at + 65).saturating_mul(TEXT_WALK_MEMBER_BYTES);
        let window = &text[..text.len().min(budget)];
        let key_end = certified_string_end(window, key)?;
        if window.get(key_end) != Some(&b':') {
            return None;
        }
        let (name_start, name_end) = (key + 1, key_end - 1);
        if core::mem::take(&mut awaiting_next) {
            // Set only once a step has been pushed.
            spans.last_mut()?.next = start + key;
        }
        let value = key_end + 1;
        let value_end = certified_value_end(window, value)?;
        // A number or literal that ran to the end of the window may run on.
        if value_end == window.len() && window.len() < text.len() {
            return None;
        }
        let hash = key_hash(&text[name_start..name_end]);
        if shared.binary_search(&hash).is_ok() {
            plan.field_hashed(
                at,
                hash,
                Cow::Borrowed(span.get(name_start..name_end)?),
                start + value,
            );
            spans.push(StepSpan {
                key: start + key,
                value: start + value,
                next: StepSpan::LAST,
            });
            awaiting_next = true;
            if StepSpan::dense(spans.len(), at + 1, false) {
                return Some(TextPlan::Dense);
            }
        }
        at += 1;
        match bytes[value_end] {
            b',' => key = value_end + 1,
            _ if value_end == close => break,
            _ => return None,
        }
    }
    if StepSpan::dense(spans.len(), at, true) {
        return Some(TextPlan::Dense);
    }
    Some(plan.finish(spans).map_or(TextPlan::NoPlan, TextPlan::Plan))
}

/// One past the closing quote of the certified string whose opening quote is
/// `text[at]` ([`text_repeat_plan`]): a certified string's only escapes are
/// pairs of a backslash and one byte, so its first unescaped quote ends it,
/// the rule [`write_reindented_at`] cuts by. `None` when `text[at]` is not a
/// quote or the string does not close in `text`.
///
/// The strings this sees are short, since an object of long members is left to
/// the fields' walk ([`TEXT_WALK_MEMBER_BYTES`]), so it searches a word at a
/// time rather than through the scan's block mask ([`scan_json_string_span`]),
/// which read 25 M more instructions than a byte-at-a-time search on the 10 MB
/// repeat row (7950X).
fn certified_string_end(text: &[u8], at: usize) -> Option<usize> {
    if text.get(at) != Some(&b'"') {
        return None;
    }
    let mut i = at + 1;
    loop {
        i = string_special(text, i)?;
        match text[i] {
            b'"' => return Some(i + 1),
            b'\\' => i += 2,
            // A raw control byte, which no certified string holds.
            _ => return None,
        }
    }
}

/// The first `"`, backslash or control byte in `text` at or after `from`,
/// eight bytes at a time by [`word_special_mask`], the scan's own word test
/// ([`certified_string_end`]). A byte at a time cost about 7 instructions a
/// byte, which made the text walk lose to the fields' walk over 256-byte
/// strings (+17% to +29%, both chips).
fn string_special(text: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while let Some(chunk) = text.get(i..i + 8) {
        let word = u64::from_le_bytes(<[u8; 8]>::try_from(chunk).ok()?);
        let hit = word_special_mask(word);
        if hit != 0 {
            return Some(i + (hit.trailing_zeros() / 8) as usize);
        }
        i += 8;
    }
    let rest = text.get(i..)?;
    rest.iter()
        .position(|&b| b == b'"' || b == b'\\' || b < 0x20)
        .map(|at| i + at)
}

/// Where the certified value that starts at `text[at]` ends, `text` being an
/// object's members without its closing `}` ([`text_repeat_plan`]): one past
/// its last byte, which is its member's `,` or the end of `text`. A string is
/// cut by [`certified_string_end`], a container by [`container_end`], and a
/// number or a literal runs to its member's `,`. `None` when the value is
/// empty, does not close in `text`, or a number or literal runs into a byte no
/// member's value holds there.
fn certified_value_end(text: &[u8], at: usize) -> Option<usize> {
    match *text.get(at)? {
        b'"' => certified_string_end(text, at),
        b'{' | b'[' => container_end(text, at),
        _ => {
            let rest = text.get(at..)?;
            match rest
                .iter()
                .position(|&b| matches!(b, b',' | b':' | b'"' | b'[' | b']' | b'{' | b'}'))
            {
                Some(0) => None,
                Some(len) => (rest[len] == b',').then_some(at + len),
                None => Some(text.len()),
            }
        }
    }
}

/// The member length past which [`text_repeat_plan`] leaves an object to the
/// fields' walk: no cut reads past this many bytes a member, with 64 members'
/// worth to spare, so a few huge members are handed over as soon as many long
/// ones are, and never read whole. The text walk reads
/// every byte of a member, about 1.5 instructions a byte for a string
/// ([`string_special`]), and the fields' walk costs about 470 a member
/// whatever its length, so long members are cheaper walked: over members of
/// about 270 bytes (256-byte strings) the text walk read 6% more instructions
/// than the walk (7950X, 512 bytes here), and over 1 KB and 2 KB strings it was
/// 2% to 5% slower (M4 Pro, #7350).
const TEXT_WALK_MEMBER_BYTES: usize = 256;

/// One piece of a planned object's text (#7346, [`cut_planned_text`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlannedPiece<'s> {
    /// The object's opening brace.
    Open,
    /// Members written as they stand: their text, with the commas between
    /// them and none at either end.
    Run(&'s str),
    /// A repeated key's first occurrence, `key` (its quoted text), written with
    /// its last occurrence's `value` (that value's text).
    Field { key: &'s str, value: &'s str },
    /// The object's closing brace.
    Close,
}

/// Cuts an object's certified text `span`, which starts at byte `start` of the
/// document, into the pieces its plan writes (#7346), handing each to `emit`
/// in order: the runs between the plan's steps, and each step's field unless
/// it is dropped. `None`, before `emit` sees anything past where it went
/// wrong, when the plan has no spans or a span is not where a member of
/// `span` would be; a caller that must not write part of an object cuts once
/// with an `emit` that writes nothing first. `Some` with `emit`'s first error
/// otherwise.
///
/// Each step's span gives three positions ([`StepSpan`]), so a field's end is
/// the comma before the next key or the closing brace, with no value read to
/// find it, and a planned value's text runs from its own position to the end
/// of the field it came from, a later step's, found by its position.
fn cut_planned_text<'s, C: Copy>(
    plan: &RepeatPlan<C>,
    value_at: impl Fn(&C) -> Option<usize>,
    span: &'s str,
    start: usize,
    emit: &mut dyn FnMut(PlannedPiece<'s>) -> core::fmt::Result,
) -> Option<core::fmt::Result> {
    let bytes = span.as_bytes();
    let close = span.len().checked_sub(1)?;
    if bytes.first() != Some(&b'{') || bytes.get(close) != Some(&b'}') {
        return None;
    }
    let local = |at: usize| at.checked_sub(start).filter(|&at| at < close);
    // Where the field of `step` ends: the comma before the next key, or the
    // closing brace.
    let field_end = |step: &StepSpan| -> Option<usize> {
        if step.next == StepSpan::LAST {
            return Some(close);
        }
        let end = local(step.next)?.checked_sub(1)?;
        (bytes.get(end) == Some(&b',')).then_some(end)
    };
    let spans = plan.spans();
    let pieces = |emit: &mut dyn FnMut(PlannedPiece<'s>) -> core::fmt::Result| {
        emit(PlannedPiece::Open).ok()?;
        // The first byte of the next member not yet cut.
        let mut next = 1usize;
        for (step, value) in plan.spanned_steps()? {
            let field_start = local(step.key)?;
            if field_start < next {
                return None; // patchcov: coverage tolerate-line reason="defensive: a plan's spans come from the same certified text it cuts, so a field never starts before the cut and always has its colon; kept so a mismatch declines rather than slicing wrong (#7346)"
            }
            if field_start > next {
                // The run ends at the comma before this field.
                if bytes.get(field_start - 1) != Some(&b',') {
                    return None;
                }
                emit(PlannedPiece::Run(span.get(next..field_start - 1)?)).ok()?;
            }
            if let Some(value) = value {
                let colon = local(step.value)?.checked_sub(1)?;
                if colon <= field_start || bytes.get(colon) != Some(&b':') {
                    return None; // patchcov: coverage tolerate-line reason="defensive: a plan's spans come from the same certified text it cuts, so a field never starts before the cut and always has its colon; kept so a mismatch declines rather than slicing wrong (#7346)"
                }
                let at = value_at(&value)?;
                let from = spans.binary_search_by_key(&at, |span| span.value).ok()?;
                let value = span.get(local(at)?..field_end(&spans[from])?)?;
                emit(PlannedPiece::Field {
                    key: span.get(field_start..colon)?,
                    value,
                })
                .ok()?;
            }
            next = match field_end(&step)? {
                end if end == close => close,
                end => end + 1,
            };
        }
        if next < close {
            emit(PlannedPiece::Run(span.get(next..close)?)).ok()?;
        }
        emit(PlannedPiece::Close).ok()?;
        Some(())
    };
    // `emit`'s error stops the cut where it happened; `pieces` answers `None`
    // for it as for a misplaced span, so it is kept apart here.
    let mut failed = Ok(());
    let cut = pieces(&mut |piece| {
        let written = emit(piece);
        if written.is_err() {
            failed = written;
        }
        written
    });
    match (cut, failed) {
        (_, Err(e)) => Some(Err(e)),
        (Some(()), Ok(())) => Some(Ok(())),
        (None, Ok(())) => None,
    }
}

/// Writes one piece of a planned object ([`cut_planned_text`]) as jq prints
/// it, the object being `level` levels in: compact when `indent` is, otherwise
/// with its members indented one level further and its `}` at `level`
/// (#7346). `first` says no member has been written yet. Each piece's text is
/// certified, so a run is already its compact render and is re-indented as
/// [`write_reindented`] re-indents a whole span.
fn write_planned_piece<Out: core::fmt::Write + ?Sized>(
    out: &mut Out,
    piece: PlannedPiece<'_>,
    first: &mut bool,
    indent: IndentSpec,
    level: usize,
) -> core::fmt::Result {
    let text = match piece {
        PlannedPiece::Open => return out.write_char('{'),
        PlannedPiece::Close => {
            if !indent.is_compact() {
                out.write_char('\n')?;
                write_json_indent(out, level * indent.width, indent.unit)?;
            }
            return out.write_char('}');
        }
        PlannedPiece::Run(run) => {
            member_line(out, first, indent, level)?;
            run
        }
        PlannedPiece::Field { key, value } => {
            member_line(out, first, indent, level)?;
            out.write_str(key)?;
            out.write_str(if indent.is_compact() { ":" } else { ": " })?;
            value
        }
    };
    if indent.is_compact() {
        out.write_str(text)
    } else {
        write_reindented_at(out, text, indent.width, indent.unit, level + 1)
    }
}

/// The separator and, when indented, the line a member of a planned object
/// `level` levels in starts with ([`write_planned_piece`]).
fn member_line<Out: core::fmt::Write + ?Sized>(
    out: &mut Out,
    first: &mut bool,
    indent: IndentSpec,
    level: usize,
) -> core::fmt::Result {
    if !core::mem::take(first) {
        out.write_char(',')?;
    }
    if !indent.is_compact() {
        out.write_char('\n')?;
        write_json_indent(out, (level + 1) * indent.width, indent.unit)?;
    }
    Ok(())
}

/// The unsorted `JqCompat` print, compact or indented, of a value the
/// canonical scan certified but for one object inside it, which it declined
/// only because some of its keys' hashes repeat (#7366,
/// [`CanonicalSpan::NestedRepeatedKeys`]): `span`, the text of the value at
/// `cursor`.
///
/// The text before the object and the text after it are already their compact
/// render, as a certified span's is, so they are written as they stand (or
/// re-indented, [`write_reindented_at`]), and the object is written from its
/// text and its plan, as a value that is such an object is
/// ([`stream_scanned_repeats`], #7346). Before #7366, the scan stopped at that
/// object, and every member of every value around it was walked and
/// re-rendered.
///
/// The object is found in the index by where it starts
/// ([`JsonCursor::cursor_at_offset`]). A cursor that is not at that `{`, which
/// a certified span should never give, has the value printed by
/// [`stream_json_pretty`], whole into a buffer, as a declined value is.
///
/// Out of line and cold: it is the rare branch of [`JsonCursor::stream_json`],
/// whose echo arms are the common ones.
#[cold]
#[inline(never)]
fn stream_around_scanned_repeats<W: AsRef<[u64]> + Clone, Out: core::fmt::Write>(
    out: &mut Out,
    cursor: &JsonCursor<'_, W>,
    value: StandardJson<'_, W>,
    span: &str,
    object: &NestedRepeat,
    indent: IndentSpec,
    numbers: JsonConvention,
) -> StreamResult {
    let found = cursor
        .text_position()
        .and_then(|value_start| value_start.checked_add(object.start))
        .and_then(|at| {
            let found = cursor.cursor_at_offset(at)?;
            (found.text_position() == Some(at)).then_some((at, found))
        })
        .and_then(|(at, found)| match found.value() {
            StandardJson::Object(fields) => Some((at, fields)),
            _ => None,
        });
    let (Some((start, fields)), Some(before), Some(object_span), Some(after)) = (
        found,
        span.get(..object.start),
        span.get(object.start..object.end),
        span.get(object.end..),
    ) else {
        debug_assert!(false, "a certified span's recorded object is in the index"); // patchcov: coverage tolerate-line reason="unreachable: a certified span's recorded object is in the index (#7366); kept so a mismatch prints the value whole, as a declined value is (#7346)"
        let mut buf = String::new(); // patchcov: coverage tolerate-line reason="unreachable: a certified span's recorded object is in the index (#7366); kept so a mismatch prints the value whole, as a declined value is (#7346)"
        #[rustfmt::skip]
        stream_json_pretty(&mut buf, value, 0, indent.width, indent.unit, false, numbers, 0)?; // patchcov: coverage tolerate-line reason="unreachable: a certified span's recorded object is in the index (#7366); kept so a mismatch prints the value whole, as a declined value is (#7346)"
        return Ok(out.write_str(&buf)?); // patchcov: coverage tolerate-line reason="unreachable: a certified span's recorded object is in the index (#7366); kept so a mismatch prints the value whole, as a declined value is (#7346)"
    };
    let text = RepeatText {
        span: object_span,
        start,
        before,
        after,
        level: object.level,
    };
    stream_scanned_repeats(out, fields, text, &object.shared, indent, numbers)
}
/// One object member of [`stream_json_pretty`]'s object arm -- the
/// separator, indentation, key, `:`, the nested-empty-container check and
/// the value's own recursive render -- shared by its materialized and
/// streaming loops (#2720) so the two cannot drift.
#[allow(clippy::too_many_arguments)] // STYLE-0004: stream_json_pretty's own ambients, plus the field
fn stream_json_field<W: AsRef<[u64]> + Clone, Out: core::fmt::Write>(
    out: &mut Out,
    key: StandardJson<'_, W>,
    value: StandardJson<'_, W>,
    value_cursor: &JsonCursor<'_, W>,
    first: bool,
    next_indent: usize,
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
    numbers: JsonConvention,
    depth: usize,
) -> StreamResult {
    if !first {
        out.write_char(',')?;
    }
    if indent_spaces > 0 {
        out.write_char('\n')?;
        write_json_indent(out, next_indent, unit)?;
    }
    if let StandardJson::String(k) = key {
        write_json_string_pretty(out, k, numbers)?;
    } else {
        out.write_str("\"\"")?;
    }
    out.write_str(if indent_spaces > 0 { ": " } else { ":" })?;
    // #1576 review: same nested-empty-container gap as the array arm (see
    // `empty_container_gap_ok`'s doc comment) -- `stream_json`'s root-only
    // check never reaches a field's value here, so `{"a": {"b": {,}}}`
    // needs its own check against this field's own value cursor.
    if !empty_container_gap_ok(value_cursor, &value) {
        return Err(StreamFailure::Decode(EvalError::malformed_json_text(
            value_cursor.text(),
        )));
    }
    stream_json_pretty(
        out,
        value,
        next_indent,
        indent_spaces,
        unit,
        sort_keys,
        numbers,
        depth + 1,
    )
}

/// Write a JSON string value using `numbers`'s escaping convention
/// (`write_json_body_jq`/`write_json_body_yq`).
///
/// Zero-copy fast path: a span with no `\` escape needs no re-encoding
/// under yq's own convention (`Preserve`), which agrees with source on
/// every byte legal unescaped in JSON -- but a jq-escape-table convention
/// (`JqCompat`/`JqPreserveInput`) diverges from that at exactly one such
/// byte, DEL (`0x7f`, #2591: `jq::escape`'s own
/// `conventions_differ_at_exactly_five_code_points` names all five
/// differences -- three within the control-character range this comment's
/// own claim is scoped to, plus two multi-byte separators, #1982, that are
/// out of scope for a single-*byte* fast path like this one; the other two
/// control-range differences, backspace/form-feed, always arrive
/// pre-escaped with a `\` and so never reach this fast path at all).
/// `del_unsafe` below is what keeps such a span containing a raw DEL byte
/// off this path (#2591/#2985 -- the three sibling call sites in
/// `src/bin/succinctly/jq_runner/json_printer.rs`'s own `print_json`, tracked in #2592,
/// and this function's own `JqPreserveInput` gap, tracked in #2985, are
/// both fixed now too).
fn write_json_string_pretty<Out: core::fmt::Write>(
    out: &mut Out,
    s: JsonString<'_>,
    numbers: JsonConvention,
) -> StreamResult {
    let (raw, escaped, has_del) = s.raw_and_escaped();
    // #2591: a raw DEL byte needs no backslash to be legal JSON source, but
    // jq's own escape table (unlike yq's -- `Preserve`) still escapes it on
    // output. The two conventions agree on every *other* byte legal
    // unescaped in source, so this is the one case the fast path below
    // can't take unconditionally under a jq-escape-table convention.
    // `has_del` comes free from `raw_and_escaped`'s own existing scan
    // (already visiting every byte of the span to find a backslash), so
    // this check costs nothing beyond what that scan already pays for
    // every span, escaped or not.
    //
    // #2985: keyed on `uses_jq_escape_table()`, not `== JqCompat` -- the
    // latter silently excluded `JqPreserveInput`, which also uses jq's
    // escape table (#2209) despite preserving source *values*, so a raw
    // DEL echoed through unescaped under `--preserve-input` pretty-printing
    // (`succinctly jq` with no `-c`), unlike real jq, which escapes it
    // there too.
    let del_unsafe = has_del && numbers.uses_jq_escape_table();
    // Unlike `print_json`'s own zero-copy check (`std::io::Write`, which
    // passes bytes through unvalidated), this writer is `core::fmt::Write`
    // -- a `str`-oriented trait -- so invalid UTF-8 in an unescaped span
    // can't just be blasted through. Falling through to the decode-and-
    // escape path below on that specific failure (rather than surfacing a
    // bare `core::fmt::Error` right here) keeps this a proper diagnosable
    // decode failure via `json_decode_failure`, matching #1615 -- not a
    // second, worse way for the same class of bad input to go undiagnosed.
    if !escaped && !del_unsafe {
        if let Ok(text) = core::str::from_utf8(raw) {
            return Ok(out.write_str(text)?);
        }
    }
    let decoded = s.as_str().map_err(json_decode_failure)?;
    out.write_char('"')?;
    // #2209: keyed on the escape-table axis alone, never on
    // `== Preserve`. jq mode's `--preserve-input` (`JqPreserveInput`)
    // preserves numbers and duplicate keys but keeps *jq's* table --
    // selecting yq's here was the divergence that issue fixed.
    if numbers.uses_jq_escape_table() {
        write_json_body_jq(out, &decoded)?;
    } else {
        write_json_body_yq(out, &decoded)?;
    }
    Ok(out.write_char('"')?)
}

/// Write a JSON number literal per `numbers`'s convention -- `Preserve`
/// echoes the source spelling verbatim (#1008, matching
/// `real_output_finite_literal` in `src/jq/stream.rs`); `JqCompat`
/// canonicalizes it via `format_number_jq_compat`, matching real jq's own
/// reader/writer and the jq CLI's existing non-streaming `print_json`
/// (`formatter.format_raw_number`, `src/bin/succinctly/output.rs`).
///
/// JSON source numbers are always finite (the grammar has no NaN/Infinity
/// literal), unlike `OwnedValue`'s `NumberLiteral`, which can hold a
/// *computed* infinite/NaN float from arithmetic -- so this needs none of
/// `stream_owned_value_json_with`'s infinite-value handling.
///
/// #1576 review: mirrors `JqCompatFormatter`/`PreserveFormatter::
/// format_raw_number` (`src/bin/succinctly/jq_runner/json_printer.rs`) exactly, rather
/// than the narrower `is_valid_number`-only gate an earlier revision of
/// this function used -- that gate rejected a leading-dot span (`.500`)
/// outright, where real jq (and this crate's own `print_json`) accepts it
/// (`.500` -> `0.500`, #1171) via `OwnedValue::from_number_bytes`'s own
/// prepend-`0`-and-reparse leniency. `Preserve` doesn't validate at all
/// (`PreserveFormatter`'s own contract: echo the source spelling
/// unconditionally, matching real yq's #1008 convention even for text
/// that isn't a valid number at all); only `JqCompat` needs the fallback
/// chain, since only it ever reformats.
fn write_json_number<Out: core::fmt::Write>(
    out: &mut Out,
    n: JsonNumber<'_>,
    numbers: JsonConvention,
) -> core::fmt::Result {
    let raw = n.raw_bytes();
    match numbers {
        // #2209: both source-preserving conventions echo the spelling
        // verbatim -- they differ only in escape table, which is no
        // concern of a number literal's.
        JsonConvention::Preserve | JsonConvention::JqPreserveInput => {
            let text = core::str::from_utf8(raw).map_err(|_| core::fmt::Error)?;
            out.write_str(text)
        }
        JsonConvention::JqCompat => {
            // #2206: echo the source span when the formatter would hand
            // back exactly these bytes. `format_number_jq_compat` returns
            // an owned `String` unconditionally, so without this every
            // number in the document costs an allocation purely to
            // reproduce itself -- several hundred thousand of them on a
            // 10 MB array, and the single reason `-c .data` could not
            // reach the raw-echo fast path's throughput (that path renders
            // the same document 4x faster; measured on both a 7950X and an
            // M4 Pro, #2206).
            //
            // `is_jq_canonical_number` answers "certainly unchanged" only,
            // and is pinned against the formatter by
            // `is_jq_canonical_number_agrees_with_the_formatter_2206`.
            // Ahead of `is_valid_number` on purpose: the predicate proves
            // RFC-validity itself, so a `true` skips both that scan and the
            // formatter's allocation. Ordering it *after* the gate instead
            // leaves the scan in place and measures as a net loss (#2206).
            // ASCII digits only, so the span is valid UTF-8 by construction.
            if is_jq_canonical_number(raw) {
                if let Ok(text) = core::str::from_utf8(raw) {
                    return out.write_str(text);
                }
            }
            if crate::json::validate::is_valid_number(raw) {
                return out.write_str(&format_number_jq_compat(raw));
            }
            // #966/#1171: the semi-index scanner accepts a number *span*
            // more leniently than RFC 8259 (leading zeros, a leading dot,
            // a malformed trailing shape like `1.2.3`). Sanitize via the
            // same fallback every other "raw bytes -> number" conversion
            // in this crate uses, instead of reformatting invalid text.
            // `JqCompat` is jq's own output convention, so the literal
            // model is jq's too (#2936) -- only the sanitized value of a
            // lenient span is printed from the double here, never a
            // preserved literal's.
            match OwnedValue::from_json_number::<JqSemantics>(&n) {
                OwnedValue::Int(i) => write!(out, "{i}"),
                OwnedValue::Float(f) => {
                    if f.is_finite() {
                        write!(out, "{f}")
                    } else {
                        out.write_str(nonfinite_display_string::<JqSemantics>(f))
                    }
                }
                // A leading-dot span (`.5`, `-.5`): `from_number_bytes`
                // preserves its spelling as a `NumberLiteral` here instead
                // of degrading to a plain `Float`, so trailing zeros
                // survive (`.500` -> `0.500`, not `0.5`) -- route it
                // through the same jq-compat reformatting a strictly-valid
                // span gets above, via the literal's own text.
                // A NaN spelling (`NaN`, `-nan`) is a parse instance (#3309),
                // whose literal text is not a number spelling: jq prints `null`.
                OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if f.is_nan() => {
                    out.write_str("null")
                }
                OwnedValue::NumberLiteral(_, literal) => {
                    out.write_str(&format_number_jq_compat(literal.as_bytes()))
                }
                _ => out.write_str("null"),
            }
        }
    }
}

/// Stream `cursors` as a single JSON array, one element per cursor, without
/// materializing an `OwnedValue` for any of them (#1576, mirroring #757's
/// `stream_json_sequence`/`stream_yaml_sequence` in `src/yaml/light.rs`).
///
/// Each cursor renders via its own `.value()` through [`stream_json_pretty`]
/// -- cursors need not be siblings or share an index, since this is what
/// renders a `map` chain's drained output (`LazySeq::drain_atomic`), where
/// each element is wherever its own sub-expression navigated to.
fn stream_json_sequence<W: AsRef<[u64]> + Clone, Out: core::fmt::Write>(
    cursors: &[JsonCursor<'_, W>],
    out: &mut Out,
    current_indent: usize,
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
    numbers: JsonConvention,
) -> StreamResult {
    if cursors.is_empty() {
        return Ok(out.write_str("[]")?);
    }
    out.write_char('[')?;
    let next_indent = current_indent + indent_spaces;
    let mut first = true;
    for cursor in cursors {
        if !first {
            out.write_char(',')?;
        }
        first = false;
        if indent_spaces > 0 {
            out.write_char('\n')?;
            write_json_indent(out, next_indent, unit)?;
        }
        stream_json_pretty(
            out,
            cursor.value(),
            next_indent,
            indent_spaces,
            unit,
            sort_keys,
            numbers,
            // Each cursor is its own independent root (#757's own
            // reasoning: "cursors need not be siblings"), so depth restarts
            // at 0 per element -- matching `JsonCursor::stream_json`'s own
            // top-level call, not a continuation of some shared ancestry.
            0,
        )?;
    }
    if indent_spaces > 0 {
        out.write_char('\n')?;
        write_json_indent(out, current_indent, unit)?;
    }
    Ok(out.write_char(']')?)
}

/// Write `spaces` copies of `unit` -- the JSON-to-JSON pretty writer's own
/// indent primitive, distinct from [`write_json_yaml_indent`] below (which
/// is JSON-to-*YAML*'s and always uses a space, since `JsonCursor::stream_yaml`
/// doesn't honor `--tab` either -- see its own doc comment).
///
/// Written as slices of a run of the unit rather than a character at a time
/// (#7271 review): a writer with work per call, such as the chunked writer of a
/// streamed pretty render, otherwise pays it once per byte of indentation,
/// which on a document 250 levels deep is most of the output.
fn write_json_indent<Out: core::fmt::Write + ?Sized>(
    out: &mut Out,
    spaces: usize,
    unit: char,
) -> core::fmt::Result {
    const SPACES: &str = "                                                                ";
    const TABS: &str = "\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t";
    let run = match unit {
        ' ' => SPACES,
        '\t' => TABS,
        _ => {
            for _ in 0..spaces {
                out.write_char(unit)?;
            }
            return Ok(());
        }
    };
    let mut left = spaces;
    while left > 0 {
        let take = left.min(run.len());
        out.write_str(&run[..take])?;
        left -= take;
    }
    Ok(())
}

// ============================================================================
// JSON to YAML Streaming Helpers
// ============================================================================

/// Stream a JSON value as YAML.
fn stream_json_as_yaml<W: AsRef<[u64]> + Clone, Out: core::fmt::Write>(
    out: &mut Out,
    value: StandardJson<'_, W>,
    current_indent: usize,
    indent_spaces: usize,
) -> StreamResult {
    match value {
        StandardJson::Null => Ok(out.write_str("null")?),
        StandardJson::Spelled(kind, _) => Ok(out.write_str(kind.canonical_text())?),
        StandardJson::Bool(b) => Ok(out.write_str(if b { "true" } else { "false" })?),
        StandardJson::Number(n) => {
            // Try integer first, then float
            if let Ok(i) = n.as_i64() {
                Ok(write!(out, "{i}")?)
            } else if let Ok(f) = n.as_f64() {
                if f.is_nan() || f.is_infinite() {
                    Ok(out.write_str(crate::jq::nonfinite_yaml_spelling(f))?)
                } else {
                    Ok(write!(out, "{f}")?)
                }
            } else {
                Ok(out.write_str("null")?)
            }
        }
        StandardJson::String(s) => {
            // Decoded content, not `raw_bytes()` -- the latter includes the
            // source's surrounding quotes and escape sequences verbatim,
            // which would then get YAML-quoted a second time on top.
            // #1615: a scalar that will not decode raises a *diagnosable*
            // decode failure here. Before, this was a bare `core::fmt::Error`
            // -- which the CLI could only report as a generic write failure,
            // the "bare, undiagnosed abort" the design doc named as the reason
            // Stage 6 was deferred rather than attempted.
            let str_val = s.as_str().map_err(json_decode_failure)?;
            Ok(stream_json_string_as_yaml(out, &str_val)?)
        }
        StandardJson::Array(elements) => {
            if elements.is_empty() {
                return Ok(out.write_str("[]")?);
            }
            if indent_spaces == 0 {
                // Flow style
                out.write_char('[')?;
                let mut first = true;
                for elem in elements {
                    if !first {
                        out.write_str(", ")?;
                    }
                    first = false;
                    stream_json_as_yaml(out, elem, 0, 0)?;
                }
                Ok(out.write_char(']')?)
            } else {
                // Block style
                let mut first = true;
                for elem in elements {
                    if !first {
                        out.write_char('\n')?;
                        write_json_yaml_indent(out, current_indent)?;
                    }
                    first = false;
                    out.write_str("- ")?;
                    if is_json_container(&elem) {
                        out.write_char('\n')?;
                        write_json_yaml_indent(out, current_indent + indent_spaces)?;
                        stream_json_as_yaml(
                            out,
                            elem,
                            current_indent + indent_spaces,
                            indent_spaces,
                        )?;
                    } else {
                        stream_json_as_yaml(
                            out,
                            elem,
                            current_indent + indent_spaces,
                            indent_spaces,
                        )?;
                    }
                }
                Ok(())
            }
        }
        StandardJson::Object(fields) => {
            if fields.is_empty() {
                return Ok(out.write_str("{}")?);
            }
            if indent_spaces == 0 {
                // Flow style
                out.write_char('{')?;
                let mut first = true;
                for field in fields {
                    if !first {
                        out.write_str(", ")?;
                    }
                    first = false;
                    // Key -- decoded content, not `raw_bytes()` (see the
                    // scalar `String` arm above for why).
                    if let StandardJson::String(k) = field.key() {
                        let key_str = k.as_str().map_err(json_decode_failure)?;
                        stream_json_string_as_yaml(out, &key_str)?;
                    } else {
                        out.write_str("\"\"")?;
                    }
                    out.write_str(": ")?;
                    stream_json_as_yaml(out, field.value(), 0, 0)?;
                }
                Ok(out.write_char('}')?)
            } else {
                // Block style
                let mut first = true;
                for field in fields {
                    if !first {
                        out.write_char('\n')?;
                        write_json_yaml_indent(out, current_indent)?;
                    }
                    first = false;
                    // Key -- decoded content, not `raw_bytes()` (see the
                    // scalar `String` arm above for why).
                    if let StandardJson::String(k) = field.key() {
                        let key_str = k.as_str().map_err(json_decode_failure)?;
                        stream_json_string_as_yaml(out, &key_str)?;
                    } else {
                        out.write_str("\"\"")?;
                    }
                    out.write_char(':')?;
                    let val = field.value();
                    if is_json_container(&val) {
                        out.write_char('\n')?;
                        write_json_yaml_indent(out, current_indent + indent_spaces)?;
                        stream_json_as_yaml(
                            out,
                            val,
                            current_indent + indent_spaces,
                            indent_spaces,
                        )?;
                    } else {
                        out.write_char(' ')?;
                        stream_json_as_yaml(
                            out,
                            val,
                            current_indent + indent_spaces,
                            indent_spaces,
                        )?;
                    }
                }
                Ok(())
            }
        }
        // A *structural* malformation (#1194's class), not a decode failure:
        // left writing `null` exactly as before. #1615 is scoped to scalars
        // that fail to *decode*; whether this arm should raise too is the same
        // open question #1194 tracks for every other `StandardJson::Error`
        // site, and answering it here alone would split that decision across
        // two issues.
        StandardJson::Error(_) => Ok(out.write_str("null")?),
    }
}

/// Check if a JSON value is a non-empty container.
fn is_json_container<W: AsRef<[u64]> + Clone>(value: &StandardJson<'_, W>) -> bool {
    match value {
        StandardJson::Array(elements) => !elements.is_empty(),
        StandardJson::Object(fields) => !fields.is_empty(),
        _ => false,
    }
}

/// Write indentation spaces.
fn write_json_yaml_indent<Out: core::fmt::Write>(
    out: &mut Out,
    spaces: usize,
) -> core::fmt::Result {
    for _ in 0..spaces {
        out.write_char(' ')?;
    }
    Ok(())
}

/// Stream a JSON string value as YAML with smart quoting.
fn stream_json_string_as_yaml<Out: core::fmt::Write>(out: &mut Out, s: &str) -> core::fmt::Result {
    if s.is_empty() {
        return out.write_str("''");
    }

    // Check if we need quoting
    if needs_json_yaml_quoting(s) {
        stream_json_yaml_double_quoted(out, s)
    } else {
        out.write_str(s)
    }
}

/// Check if a JSON string needs quoting when output as YAML.
fn needs_json_yaml_quoting(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }

    let bytes = s.as_bytes();

    // Check first character
    let first = bytes[0];
    if matches!(
        first,
        b'-' | b'?'
            | b':'
            | b','
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'#'
            | b'&'
            | b'*'
            | b'!'
            | b'|'
            | b'>'
            | b'\''
            | b'"'
            | b'%'
            | b'@'
            | b'`'
    ) {
        return true;
    }

    // Check for leading/trailing whitespace
    if bytes[0] == b' ' || bytes[bytes.len() - 1] == b' ' {
        return true;
    }

    // Check for special values
    let lower = s.to_lowercase();
    if matches!(
        lower.as_str(),
        "null" | "~" | "true" | "false" | "yes" | "no" | "on" | "off" | ".inf" | "-.inf" | ".nan"
    ) {
        return true;
    }

    // Check if it looks like a number
    if looks_like_json_yaml_number(s) {
        return true;
    }

    // Check for special characters
    for b in bytes {
        if *b < 0x20 || *b == b':' || *b == b'#' {
            return true;
        }
    }

    false
}

/// Check if a string looks like a number.
fn looks_like_json_yaml_number(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }

    let bytes = s.as_bytes();
    let mut i = 0;

    // Optional sign
    if bytes[i] == b'-' || bytes[i] == b'+' {
        i += 1;
        if i >= bytes.len() {
            return false;
        }
    }

    // Must have at least one digit
    if !bytes[i].is_ascii_digit() {
        return false;
    }

    // Check remaining
    let mut has_dot = false;
    let mut has_exp = false;
    while i < bytes.len() {
        match bytes[i] {
            b'0'..=b'9' => {}
            b'.' if !has_dot && !has_exp => has_dot = true,
            b'e' | b'E' if !has_exp => {
                has_exp = true;
                if i + 1 < bytes.len() && (bytes[i + 1] == b'-' || bytes[i + 1] == b'+') {
                    i += 1;
                }
            }
            _ => return false,
        }
        i += 1;
    }

    true
}

/// Stream a double-quoted YAML string.
fn stream_json_yaml_double_quoted<Out: core::fmt::Write>(
    out: &mut Out,
    s: &str,
) -> core::fmt::Result {
    out.write_char('"')?;

    for ch in s.chars() {
        match ch {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            c if (c as u32) < 0x20 => {
                let b = c as u8;
                out.write_str("\\x")?;
                const HEX: &[u8; 16] = b"0123456789abcdef";
                out.write_char(HEX[(b >> 4) as usize] as char)?;
                out.write_char(HEX[(b & 0xf) as usize] as char)?;
            }
            c => out.write_char(c)?,
        }
    }

    out.write_char('"')
}

#[cfg(test)]
mod tests;
