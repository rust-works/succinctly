//! A per-array element index, so reading a document array more than once is
//! O(1) per read instead of O(length) (#4035).
//!
//! `.users[0]`, `.[5]` and `$root.nodes[.from]` resolve through
//! [`DocumentElements::len_checked`] before they fetch the element: the walk
//! normalizes a negative index and raises yq's own out-of-range error, and it
//! is also where the malformed-delimiter checks live (a missing or doubled
//! `,`, a trailing stray one, #1677, #2261, #2594). That is free for one read
//! and quadratic for a program that uses a document array as a lookup table,
//! because every read walks the whole array again, and the element itself is
//! then another sibling walk to the index.
//!
//! # Why it cannot change an answer
//!
//! - [`ElementIndex::build`] is the same walk `len_checked` makes, with the
//!   same checks, that also records each element's node id. **Any anomaly
//!   refuses the build** (the first element, any element, or the trailing
//!   delimiter fails its gap check) and the caller runs the walk it always
//!   ran, which raises exactly what it always raised. So an index exists only
//!   for an array the walk would not have raised on for *any* index, and then
//!   the length is the number of elements the build walked and the element at
//!   `k` is the node `ids[k]` names -- what `get_cursor(k)` returns.
//! - No value is decoded: validation stays "where something reads it"
//!   (#2692), as it was.
//!
//! # When one is built
//!
//! Not on first sight, and not on second. A walk of [`WIDE_ELEMENTS`] or more
//! registers the array, the next *length* lookup walks again and counts, and
//! the third builds the index (an element lookup never does). An index costs
//! one walk and the ids it keeps, so building it on the second lookup made an
//! array read exactly twice slower than the two walks it replaced (+5% to +9%
//! on `.[] | [.[3], .[4]]` over 20,000 hundred-element arrays); on the third
//! it replaces a walk with its price and every later read is O(1). An array
//! that is small, or read twice, never costs more than the walks it always
//! cost; a refused build is remembered so it is not retried, and so is an
//! eviction, as in [`super::key_index`].
//!
//! # Element reads with no length lookup: a prefix (#4162)
//!
//! The path-context index step (`.[$i] | ... | key`, `getpath([$i]) | ... | key`)
//! reads a non-negative index with no length lookup, so it never reached the
//! rule above and each read walked to its index: a loop over a wide array was
//! quadratic in either order. Building the whole index on an element read
//! would walk the whole array where the reads walk only to their indexes
//! (three reads near the front of a 1M-element array would walk 1M elements),
//! so such an array gets an [`ElementPrefix`] instead: the ids of the elements
//! the reads have walked past, and where that walk stopped. A read inside it
//! is answered from the ids; a read beyond it resumes the walk there and
//! records as it goes. It never walks further than the plain reads would, and
//! no element twice, so a loop over `n` elements is O(n) ascending or
//! descending.
//!
//! It cannot change an answer: `get_cursor(k)` is `k` `uncons_cursor` steps
//! from the head with no checks, and a prefix is the same steps split across
//! reads, resumed from the list [`DocumentElements::at_head_id`] rebuilds (a
//! cursor is its document plus a node, so the rebuilt list is the list the
//! walk left). Because it makes no checks, a prefix never answers a length.
//!
//! A first element read at [`WIDE_ELEMENTS`] or more registers the array, the
//! second walks, and the third starts the prefix: recording costs a push per
//! element and the ids' allocation, so starting on the second read made
//! `path(.[90], .[91])` over 20,000 arrays 10-14% slower than its two walks.
//! It starts only while element reads run two ahead of length lookups. The
//! value route makes a length lookup before each element read, so it never
//! does, and stays on the rule above; a length lookup that finds a prefix hands
//! the array back to it. A prefix counts against the same limits as an index,
//! charged for the ids it holds; retired, its array walks element reads for
//! good but can still be indexed by the length route. Only a walk that found
//! its element registers an array, so a read past the end of a short one does
//! not.
//!
//! # Past the cap: a sample (#8354)
//!
//! An index or a prefix holds at most [`MAX_INDEXED_ELEMENTS`] ids (8 bytes
//! each, 16 MiB), which is also the budget of the memo as a whole. An array
//! with more elements than that was refused an index and its prefix stopped
//! recording there, so every read of it walked: a loop of positional reads
//! (`[.[length - 1 - range(0; length)]]`, `range(0; length) as $i | .[$i]`)
//! went from 13.6 G instructions at 2,000,000 elements to more than 847 G at
//! 2,200,000. Past the cap both now keep a sample instead ([`Positions`]): the
//! list at every `2^k`-th element, `k` the least that fits (2 elements apart
//! at 3,000,000, 8 at 16,000,000). A read walks from the sample before it, at
//! most `2^k - 1` steps, and the block it walked is kept, so a loop over the
//! array in either order still walks each element a bounded number of times
//! and a random read costs `2^k` steps, not the array. It cannot change an
//! answer for the reason a prefix cannot: a read from a sample is the walk's
//! own steps, resumed from the list [`DocumentElements::at_head_id`] rebuilds.
//!
//! When two or more wide arrays together exceed the budget (whether each is
//! sampled past the cap or exact above half of it), the memo coarsens the
//! largest active index or prefix (doubling its stride, and turning an exact
//! one into a stride-2 sample if needed) instead of retiring older ones to
//! walk for good (#8373). A single large array keeps its full [`cap`]
//! resolution; up to four large arrays share the budget cleanly, and retirement
//! happens only when the slot limit is reached or every active entry is already
//! down to one id.
//!
//! # Scope
//!
//! The memo lives only inside an evaluation's scope ([`memo::enter`], opened
//! beside `key_index`'s and `slot_memo`'s) and is consulted only for that
//! document's own cursors; see `key_index` for why the document token is not
//! enough on its own. `no_std` has no `thread_local!`, so there the memo
//! never exists and every read is the walk.

#![cfg_attr(not(feature = "std"), allow(dead_code))]

#[cfg(not(test))]
use alloc::{boxed::Box, vec::Vec};

use core::ops::Range;

use super::document::{trailing_element_gap_ok, DocumentCursor, DocumentElements};
use super::error::EvalError;

/// A walk of at least this many elements registers an array as wide. Below it
/// the walk is cheaper than the thread-local probe plus a build.
pub(crate) const WIDE_ELEMENTS: usize = 64;

/// The most ids one index or prefix holds, 8 bytes each. An array with more
/// elements than this is sampled: the ids of every `2^k`-th element, `k` the
/// least that fits (#8354).
pub(crate) const MAX_INDEXED_ELEMENTS: usize = 1 << 21;

/// [`MAX_INDEXED_ELEMENTS`], unless the CLI's tests set another ([`set_cap`]).
#[cfg(not(test))]
static CAP_SET: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(MAX_INDEXED_ELEMENTS);

/// Have an index or a prefix hold at most `cap` ids (at least one) where it
/// holds [`MAX_INDEXED_ELEMENTS`], so an array of a few hundred elements is
/// sampled (#8354). The CLI sets it from `SUCCINCTLY_DEBUG_ARRAY_INDEX_CAP`,
/// for its tests, which read arrays past the cap by every route without
/// building millions of elements.
#[doc(hidden)]
pub fn set_cap(cap: usize) {
    #[cfg(not(test))]
    CAP_SET.store(cap.max(1), core::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    CAP.with(|c| c.set(cap.max(1)));
}

/// The most ids one index or prefix holds, and the memo's budget:
/// [`MAX_INDEXED_ELEMENTS`] unless [`set_cap`] (or, in a unit test,
/// [`lower_cap`]) set another.
#[inline(always)]
fn cap() -> usize {
    #[cfg(test)]
    {
        CAP.with(core::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        CAP_SET.load(core::sync::atomic::Ordering::Relaxed)
    }
}

/// What an element read found in an index.
pub(crate) enum Element<C> {
    /// The element's cursor.
    Found(C),
    /// An index past the end.
    Past,
}

/// No block walked yet ([`Sample::block`]).
const NO_BLOCK: usize = usize::MAX;

/// Where the first [`count`](Self::count) elements of one array are, for an
/// [`ElementIndex`] (all of them) and an [`ElementPrefix`] (those its reads
/// walked past), as the walk that recorded them found them.
///
/// While they fit in [`cap`] ids, the node id of every element. Past that, a
/// sample (#8354, [`Sample`]): the [`DocumentElements::head_id`] of the list
/// standing at every `2^shift`-th element, `shift` the least that fits, and a
/// read walks from the sample before it to its element. The block of `2^shift`
/// elements a read walked is kept, so a loop over the array in either order
/// walks each block once: O(1) per read, as below the cap, where a random read
/// costs at most `2^shift` steps. A sample is a head id rather than the
/// element's own id because the walk resumes from a list, and a YAML list
/// stands at a `-` wrapper its element is not.
///
/// Below the cap it is the vector of ids it was before sampling plus one
/// pointer: the memo moves its entry on every read, and with the sample's
/// state inline an entry grew from 48 bytes to 96, which cost 2-3% on a loop
/// of reads of an array of 200,000 to 2,000,000 elements (#8354 review).
struct Positions {
    /// No sample: the node id of element `k` at `k`, every recorded element.
    /// A sample: the head id of the list standing at element `k << shift` at
    /// `k`.
    ids: Vec<usize>,
    /// The sample's state, once the elements outgrew [`cap`].
    sample: Option<Box<Sample>>,
}

/// The state of a [`Positions`] past the cap (#8354).
struct Sample {
    /// log2 of the stride between recorded elements, at least 1.
    shift: u32,
    /// The elements recorded.
    count: usize,
    /// The number of the block of `2^shift` elements a read last walked
    /// ([`NO_BLOCK`] for none), and its elements' node ids.
    block: usize,
    block_ids: Vec<usize>,
}

impl Positions {
    /// Empty, recording every `2^shift`-th element.
    fn new(shift: u32) -> Self {
        Self {
            ids: Vec::new(),
            sample: (shift > 0).then(|| {
                Box::new(Sample {
                    shift,
                    count: 0,
                    block: NO_BLOCK,
                    block_ids: Vec::new(),
                })
            }),
        }
    }

    /// The least shift at which `len` elements fit in `cap` ids.
    fn shift_for(len: usize, cap: usize) -> u32 {
        let mut shift = 0;
        while len.div_ceil(1 << shift) > cap {
            shift += 1;
        }
        shift
    }

    /// The elements recorded.
    #[inline]
    fn count(&self) -> usize {
        match &self.sample {
            None => self.ids.len(),
            Some(sample) => sample.count,
        }
    }

    /// log2 of the stride between recorded elements: 0 while each is.
    #[cfg(test)]
    fn shift(&self) -> u32 {
        self.sample.as_ref().map_or(0, |s| s.shift)
    }

    /// The ids it holds, which is what the memo's budget charges: never more
    /// than [`cap`]. The room they take is within twice that (they grow
    /// geometrically, never past room for `cap`, and a coarsening gives back
    /// what they no longer use), as an index's always was; charging the room
    /// instead charged a prefix of more than half the cap the whole budget,
    /// which retired every other index (#8354 review). The walked block, at
    /// most `2^shift` ids (8 at 16,000,000 elements), is not charged.
    fn held(&self) -> usize {
        self.ids.len()
    }

    /// Record `cursor`, the element the list `at` stands at, as element
    /// [`count`](Self::count) of the array whose whole list is `whole`. The
    /// ids never take room for more than `cap`: the stride doubles before an
    /// id that would not fit is pushed.
    #[inline(always)]
    fn record<E: DocumentElements>(&mut self, whole: &E, at: &E, cursor: &E::Cursor, cap: usize) {
        if self.sample.is_none() && self.ids.len() < cap {
            push_within(&mut self.ids, cursor.node_id(), cap);
        } else {
            self.record_sampled(whole, at, cap);
        }
    }

    /// [`record`](Self::record) past the cap, out of line: below it, the build
    /// loop holds only the push it held before sampling.
    #[inline(never)]
    fn record_sampled<E: DocumentElements>(&mut self, whole: &E, at: &E, cap: usize) {
        if self.sample.is_none() {
            self.coarsen(whole);
        }
        let due = |s: &Self| {
            s.sample
                .as_ref()
                .is_some_and(|s| s.count & ((1 << s.shift) - 1) == 0)
        };
        if due(self) {
            if self.ids.len() >= cap {
                self.coarsen(whole);
            }
            if due(self) {
                // A list standing at an element has a head; an id that names
                // no node only sends the reads of its block to the walk.
                push_within(
                    &mut self.ids,
                    at.head_id().map_or(usize::MAX, |(id, _)| id),
                    cap,
                );
            }
        }
        if let Some(sample) = &mut self.sample {
            sample.count += 1;
        }
    }

    /// Double the stride of an already-sampled [`Positions`] without walking
    /// the document: keeps every other sample and frees the room they no
    /// longer use (#8373).
    fn coarsen_sampled(ids: &mut Vec<usize>, sample: &mut Sample) {
        let mut k = 0usize;
        ids.retain(|_| {
            k += 1;
            k & 1 == 1
        });
        sample.shift += 1;
        sample.block = NO_BLOCK;
        sample.block_ids = Vec::new();
        ids.shrink_to_fit();
    }

    /// Double the stride to free ids for another array in the memo (#8373).
    /// An already-sampled index drops every other sample in place; an exact
    /// index rebuilds its list at `head` from `document_elements` so even
    /// elements' list head ids can be recorded (a YAML element's id is not its
    /// list's head). Returns `false` only if `head` does not resolve.
    fn coarsen_in_memo<E: DocumentElements>(&mut self, document_elements: &E, head: usize) -> bool {
        if let Some(sample) = &mut self.sample {
            Self::coarsen_sampled(&mut self.ids, sample);
            return true;
        }
        let Some(whole) = document_elements.at_head_id(head) else {
            return false; // patchcov: coverage tolerate-line reason="defensive: every entry in the scope came from a head_id of this document"
        };
        self.coarsen(&whole);
        true
    }

    /// Double the stride: keep every other sample, or, from every element's
    /// own id, walk the recorded elements again for the heads of the even
    /// ones (a YAML element's id is not its list's head). The second happens
    /// once per array, for a walk of [`cap`] elements. The room the ids no
    /// longer use is given back.
    #[cold]
    #[inline(never)]
    fn coarsen<E: DocumentElements>(&mut self, whole: &E) {
        match &mut self.sample {
            None => {
                let count = self.ids.len();
                self.ids.clear();
                let mut list = *whole;
                for k in 0..count {
                    if k & 1 == 0 {
                        self.ids
                            .push(list.head_id().map_or(usize::MAX, |(id, _)| id));
                    }
                    if let Some((_, rest)) = list.uncons_cursor() {
                        list = rest;
                    }
                }
                note_walked(count);
                self.sample = Some(Box::new(Sample {
                    shift: 1,
                    count,
                    block: NO_BLOCK,
                    block_ids: Vec::new(),
                }));
                self.ids.shrink_to_fit();
            }
            Some(sample) => Self::coarsen_sampled(&mut self.ids, sample),
        }
    }

    /// The cursor of recorded element `index` of the array whose whole list
    /// is `whole`; `None` when it is not recorded or an id does not resolve
    /// (the caller then walks).
    #[inline]
    fn get<E: DocumentElements>(&mut self, whole: &E, index: usize) -> Option<E::Cursor> {
        match &mut self.sample {
            // Every recorded element has its id: `ids` ends where they do.
            None => whole.uncons_cursor()?.0.at_node_id(*self.ids.get(index)?),
            Some(sample) => sample.get(&self.ids, whole, index),
        }
    }

    /// The cursors of recorded elements `range`, or `None` when the range runs
    /// past them or an id does not resolve (the caller then walks).
    fn range<E: DocumentElements>(&self, whole: &E, range: Range<usize>) -> Option<Vec<E::Cursor>> {
        let Some(sample) = &self.sample else {
            let (head, _) = whole.uncons_cursor()?;
            return self
                .ids
                .get(range)?
                .iter()
                .map(|id| head.at_node_id(*id))
                .collect();
        };
        if range.end > sample.count {
            return None;
        }
        let mut list = whole.at_head_id(*self.ids.get(range.start >> sample.shift)?)?;
        let skip = range.start & ((1 << sample.shift) - 1);
        for _ in 0..skip {
            list = list.uncons_cursor()?.1;
        }
        let mut cursors = Vec::with_capacity(range.len());
        for _ in range.clone() {
            let (cursor, rest) = list.uncons_cursor()?;
            cursors.push(cursor);
            list = rest;
        }
        note_walked(skip + range.len());
        Some(cursors)
    }
}

impl Sample {
    /// [`Positions::get`] from a sample whose head ids are `ids`, out of line:
    /// an array this long is rare, and the common read stays as small as it
    /// was before sampling.
    #[inline(never)]
    fn get<E: DocumentElements>(
        &mut self,
        ids: &[usize],
        whole: &E,
        index: usize,
    ) -> Option<E::Cursor> {
        if index >= self.count {
            return None;
        }
        let block = index >> self.shift;
        let at = index & ((1 << self.shift) - 1);
        // The cached block may be a prefix's last one, walked while it was
        // partial and extended since: walk it again when it stops short of
        // `index` (#8354 review). Its ids are the walk's, so the ones it holds
        // stay right.
        if self.block != block || at >= self.block_ids.len() {
            self.block = NO_BLOCK;
            self.block_ids.clear();
            let start = block << self.shift;
            let end = (start + (1 << self.shift)).min(self.count);
            self.block_ids.reserve_exact(end - start);
            let mut list = whole.at_head_id(*ids.get(block)?)?;
            for _ in start..end {
                let (cursor, rest) = list.uncons_cursor()?;
                self.block_ids.push(cursor.node_id());
                list = rest;
            }
            note_walked(end - start);
            self.block = block;
        }
        whole
            .uncons_cursor()?
            .0
            .at_node_id(*self.block_ids.get(at)?)
    }
}

/// Where every element of one array is, in document order ([`Positions`]).
pub(crate) struct ElementIndex {
    at: Positions,
}

impl ElementIndex {
    /// Index the elements `elements` still holds, or `None` when the array is
    /// anything but plainly well-formed (see the module doc: a refusal sends
    /// the caller to the walk, which says what is wrong). The checks are
    /// [`DocumentElements::len_checked`]'s, in the same order.
    #[cfg(test)]
    pub(crate) fn build<E: DocumentElements>(elements: &E, len: usize) -> Option<Self> {
        Self::build_within(elements, len, cap())
    }

    /// `len` is the length a walk of this list found, to choose the stride and
    /// size the ids: a wrong guess costs a reallocation, or a second walk of
    /// `cap` elements when the array proves longer than `cap`
    /// ([`Positions::coarsen`]).
    #[cfg(test)]
    fn build_within<E: DocumentElements>(elements: &E, len: usize, cap: usize) -> Option<Self> {
        Self::build_with_shift(elements, len, Positions::shift_for(len, cap), cap)
    }

    /// Index the elements `elements` still holds starting at `shift` (at least
    /// `Positions::shift_for(len, cap)`), so an array built alongside other
    /// active indexes in the memo can start at its shared stride without first
    /// allocating at a finer one (#8373). Returns `None` when the array is
    /// anything but plainly well-formed (the checks are
    /// [`DocumentElements::len_checked`]'s, in the same order).
    fn build_with_shift<E: DocumentElements>(
        elements: &E,
        len: usize,
        shift: u32,
        cap: usize,
    ) -> Option<Self> {
        let mut at = Positions::new(shift);
        at.ids.reserve_exact(len.div_ceil(1 << shift).min(cap));
        let mut elems = *elements;
        let mut is_first = true;
        let mut last = None;
        while let Some((cursor, rest)) = elems.uncons_cursor() {
            if !cursor.element_gap_ok(is_first) {
                return None;
            }
            at.record(elements, &elems, &cursor, cap);
            last = Some(cursor);
            elems = rest;
            is_first = false;
        }
        note_walked(at.count());
        if let Some(last) = last {
            if !trailing_element_gap_ok(&last, b']') {
                return None;
            }
        }
        Some(Self { at })
    }

    pub(crate) fn len(&self) -> usize {
        self.at.count()
    }

    /// The ids it holds, for the memo's budget.
    fn held(&self) -> usize {
        self.at.held()
    }

    /// The cursors of elements `range` of the array `elements` heads, or
    /// `None` when the range runs past the end or an id does not resolve (the
    /// caller then walks).
    fn range<E: DocumentElements>(
        &self,
        elements: &E,
        range: Range<usize>,
    ) -> Option<Vec<E::Cursor>> {
        self.at.range(elements, range)
    }

    /// The cursor of element `index` of the array `elements` heads, or
    /// [`Element::Past`] past the end; `None` when an id does not resolve (the
    /// caller then walks).
    fn get<E: DocumentElements>(
        &mut self,
        elements: &E,
        index: usize,
    ) -> Option<Element<E::Cursor>> {
        if self.at.sample.is_none() {
            // The read of every loop below the cap, as it was before sampling.
            let (head, _) = elements.uncons_cursor()?;
            return match self.at.ids.get(index) {
                Some(id) => head.at_node_id(*id).map(Element::Found),
                None => Some(Element::Past),
            };
        }
        if index >= self.at.count() {
            return Some(Element::Past);
        }
        self.at.get(elements, index).map(Element::Found)
    }
}

/// Push `id`, growing `ids` (when full) geometrically, by its length or 64
/// ids, and never past room for `cap` ids (#8354). `ids` holds fewer than
/// `cap` ids.
#[inline(always)]
fn push_within(ids: &mut Vec<usize>, id: usize, cap: usize) {
    if ids.len() == ids.capacity() {
        grow_within(ids, cap);
    }
    ids.push(id);
}

#[cold]
#[inline(never)]
fn grow_within(ids: &mut Vec<usize>, cap: usize) {
    let len = ids.len();
    ids.reserve_exact(len.max(64).min(cap.saturating_sub(len)).max(1));
}

/// [`ElementPrefix::frontier`] once the walk has reached the end of the array.
/// No list has it for its head id: ids are node numbers.
const COMPLETE: usize = usize::MAX;

/// Where an array's first elements are ([`Positions`]), as element reads
/// walked them, and the list the walk stopped at (#4162; see the module doc).
/// Answers element reads only, never a length.
pub(crate) struct ElementPrefix {
    at: Positions,
    /// The [`DocumentElements::head_id`] of the list after the last recorded
    /// element, or [`COMPLETE`] once the walk has reached the end of the
    /// array: not an `Option`, which would make the memo's entry, which it
    /// moves on every read, 8 bytes larger (#8354 review).
    frontier: usize,
}

impl ElementPrefix {
    /// An empty prefix of the list whose head id is `head`.
    pub(crate) fn new(head: usize) -> Self {
        Self {
            at: Positions::new(0),
            frontier: head,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.at.count()
    }

    /// The ids it holds, for the memo's budget.
    fn held(&self) -> usize {
        self.at.held()
    }

    /// Whether the walk has reached the end of the array, so the prefix is
    /// the whole array and every read beyond it is past the end.
    fn is_complete(&self) -> bool {
        self.frontier == COMPLETE
    }

    /// The cursor of element `index` of the array `elements` heads, extending
    /// the walk to it when it lies past the prefix, or [`Element::Past`] past
    /// the end; `None` when an id does not resolve (the caller then walks).
    pub(crate) fn get<E: DocumentElements>(
        &mut self,
        elements: &E,
        index: usize,
    ) -> Option<Element<E::Cursor>> {
        let count = self.at.count();
        if index < count {
            return self.at.get(elements, index).map(Element::Found);
        }
        if self.is_complete() {
            return Some(Element::Past);
        }
        let mut list = elements.at_head_id(self.frontier)?;
        let cap = cap();
        let mut steps = index + 1 - count;
        let mut last = None;
        if self.at.sample.is_none() {
            // Every element's id while they fit, as before sampling: the ids
            // move into a local for the walk, so the loop does not store the
            // vector's length back through `self` on every push.
            // No reserve for the run: an ascending loop extends by one element
            // a read, and room reserved for exactly that reallocated on every
            // read (#8354 review); `push_within` grows geometrically.
            let run = steps.min(cap.saturating_sub(self.at.ids.len()));
            let mut ids = core::mem::take(&mut self.at.ids);
            let mut walked = 0;
            while walked < run {
                let Some((cursor, rest)) = list.uncons_cursor() else {
                    break;
                };
                push_within(&mut ids, cursor.node_id(), cap);
                note_recorded();
                last = Some(cursor);
                list = rest;
                walked += 1;
            }
            self.at.ids = ids;
            // The rest, past the cap, through `record`; none when the array
            // ended first.
            steps = if walked < run { 0 } else { steps - walked };
        }
        for _ in 0..steps {
            let Some((cursor, rest)) = list.uncons_cursor() else {
                break;
            };
            self.at.record(elements, &list, &cursor, cap);
            note_recorded();
            last = Some(cursor);
            list = rest;
        }
        if self.at.count() > index {
            self.frontier = list.head_id().map_or(COMPLETE, |(id, _)| id);
            last.map(Element::Found)
        } else {
            self.frontier = COMPLETE;
            Some(Element::Past)
        }
    }
}

#[cfg(test)]
std::thread_local! {
    static RECORDED: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static WALKED: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    static CAP: core::cell::Cell<usize> = const { core::cell::Cell::new(MAX_INDEXED_ELEMENTS) };
}

/// Elements recorded by every prefix so far, for the tests that pin that a
/// loop over an array walks each element once.
#[cfg(test)]
pub(crate) fn recorded() -> usize {
    RECORDED.with(core::cell::Cell::get)
}

#[inline(always)]
fn note_recorded() {
    #[cfg(test)]
    RECORDED.with(|r| r.set(r.get() + 1));
}

/// Element steps walked by every read through this module so far, the index
/// and prefix walks and the plain walks it falls back to, for the tests that
/// pin a loop of reads as linear in the array's length (#8354).
#[cfg(test)]
pub(crate) fn walked() -> usize {
    WALKED.with(core::cell::Cell::get)
}

#[inline(always)]
fn note_walked(_steps: usize) {
    #[cfg(test)]
    WALKED.with(|w| w.set(w.get() + _steps));
}

/// Lower [`cap`] to `cap` on this thread until the guard drops, so a test
/// samples an array of a few hundred elements.
#[cfg(test)]
pub(crate) fn lower_cap(cap: usize) -> impl Drop {
    struct Restore(usize);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAP.with(|c| c.set(self.0));
        }
    }
    Restore(CAP.with(|c| c.replace(cap)))
}

/// [`DocumentElements::len_checked`] for a caller inside an evaluation: the
/// same answer, from an [`ElementIndex`] once the array has proved wide.
///
/// A drop-in for `len_checked` and nothing more: it does **not** make the
/// zero-element `[,]` check (`empty_elements_tail_gap_ok`), which `len_checked`
/// cannot make either and which every caller makes first. (An index is only
/// ever built for an array of [`WIDE_ELEMENTS`] or more, so the two never meet,
/// but a caller must not rely on that.)
#[inline]
pub(crate) fn len_checked_memoized<E: DocumentElements>(elements: &E) -> Result<usize, EvalError> {
    if let Some(len) = memo::len(elements) {
        return Ok(len);
    }
    let len = elements.len_checked()?;
    note_walked(len);
    if len >= WIDE_ELEMENTS {
        memo::note_wide(elements, len);
    }
    Ok(len)
}

/// [`DocumentElements::get_cursor`] for a caller inside an evaluation, from an
/// [`ElementIndex`] when one exists (never building one), or from an
/// [`ElementPrefix`] when element reads have outnumbered length lookups.
#[inline]
pub(crate) fn get_cursor_memoized<E: DocumentElements>(
    elements: &E,
    index: usize,
) -> Option<E::Cursor> {
    match memo::get(elements, index) {
        Read::Answered(Element::Found(cursor)) => Some(cursor),
        Read::Answered(Element::Past) => None,
        Read::Walk => walk_to(elements, index),
        Read::Unregistered => {
            let found = walk_to(elements, index);
            // Only a walk that found its element proves the array wide: a read
            // past the end of a short array proves nothing, and registering
            // one would let the length route index a small array.
            if found.is_some() {
                memo::note_wide_read(elements);
            }
            found
        }
    }
}

/// [`DocumentElements::get_cursor`], counted ([`walked`]) when it finds its
/// element (a read past the end walks a length the walk does not report).
#[inline(always)]
fn walk_to<E: DocumentElements>(elements: &E, index: usize) -> Option<E::Cursor> {
    let found = elements.get_cursor(index);
    if found.is_some() {
        note_walked(index + 1);
    }
    found
}

/// What the memo says about one element read.
pub(crate) enum Read<C> {
    /// An index or a prefix answered it.
    Answered(Element<C>),
    /// Walk; the array is registered (or never will be from this read).
    Walk,
    /// Walk, and the read is wide but the array is not registered: register
    /// it if the walk finds the element.
    Unregistered,
}

/// The cursors of elements `range` of `elements`, in order: the elements
/// `collect_values()[range]` holds, without visiting an element past the range
/// or collecting the array (#4287). `range` must lie within the length
/// [`len_checked_memoized`] found for this list.
///
/// From an [`ElementIndex`] when one exists, in one lookup; otherwise one walk
/// that steps over the elements before `range.start`. Never builds, and
/// decodes nothing: the caller decodes what it converts.
pub(crate) fn cursors_in_range<E: DocumentElements>(
    elements: &E,
    range: Range<usize>,
) -> Vec<E::Cursor> {
    if range.is_empty() {
        return Vec::new();
    }
    if let Some(cursors) = memo::range(elements, range.clone()) {
        return cursors;
    }
    let mut cursors = Vec::with_capacity(range.len());
    let mut elems = *elements;
    for _ in 0..range.start {
        let Some((_, rest)) = elems.uncons_cursor() else {
            return cursors; // patchcov: coverage tolerate-line reason="defensive: `range` lies within the length a walk of this list found"
        };
        elems = rest;
    }
    while cursors.len() < range.len() {
        let Some((cursor, rest)) = elems.uncons_cursor() else {
            break; // patchcov: coverage tolerate-line reason="defensive: `range` lies within the length a walk of this list found"
        };
        cursors.push(cursor);
        elems = rest;
    }
    note_walked(range.end);
    cursors
}

/// The elements a slice of `elements` holds (#4287), as a buffer of cursors
/// and the range of it that is the slice: `resolve` turns the length into the
/// slice's range, and `window`, when the bounds name one without the length
/// (both non-negative), is a range the slice lies within.
///
/// [`len_checked_memoized`] and [`cursors_in_range`] in one: an indexed array
/// is answered from its index, and any other is walked **once**, with
/// `len_checked`'s checks (and its error), keeping the cursors of `window` (of
/// every element when there is none) and registering a wide array as that
/// walk would. Measured on a million-element array, a length walk and then a
/// second walk to the range cost a one-shot `.[:-1]` 5% over the single
/// collecting walk it replaced, and decoding every kept element cost `.[-2:]`
/// 5%; so nothing is decoded here, and the range is handed back rather than
/// copied out.
pub(crate) fn slice_cursors<E: DocumentElements>(
    elements: &E,
    window: Option<Range<usize>>,
    resolve: impl FnOnce(usize) -> Range<usize>,
) -> Result<(Vec<E::Cursor>, Range<usize>), EvalError> {
    let whole = |cursors: Vec<E::Cursor>| {
        let all = 0..cursors.len();
        (cursors, all)
    };
    if let Some(len) = memo::len(elements) {
        return Ok(whole(cursors_in_range(elements, resolve(len))));
    }
    let keep = window.unwrap_or(0..usize::MAX);
    let (kept, count) = walk_keeping(elements, &keep)?;
    let range = resolve(count);
    if range.is_empty() {
        return Ok(whole(Vec::new()));
    }
    let kept_range = range
        .start
        .checked_sub(keep.start)
        .zip(range.end.checked_sub(keep.start))
        .map(|(from, to)| from..to)
        .filter(|local| local.end <= kept.len());
    match kept_range {
        Some(local) => Ok((kept, local)),
        // A window names a range its bounds resolve within, so the kept cursors
        // cover it; a miss is a bug the tests must see, and a release build
        // still answers it by walking.
        // patchcov: coverage tolerate reason="unreachable: a window names a range its bounds resolve within, so the kept cursors always cover it"
        None => {
            debug_assert!(false, "the window {keep:?} does not cover {range:?}");
            Ok(whole(cursors_in_range(elements, range)))
        } // patchcov: coverage end
    }
}

/// [`slice_cursors`]' walk of an array the memo has no length for: every element, with
/// `len_checked`'s checks (and its error), keeping the cursors of the elements `keep` names, and
/// registering a wide array; the kept cursors and the length.
fn walk_keeping<E: DocumentElements>(
    elements: &E,
    keep: &Range<usize>,
) -> Result<(Vec<E::Cursor>, usize), EvalError> {
    let mut kept = Vec::new();
    let mut count = 0usize;
    let mut elems = *elements;
    let mut last = None;
    while let Some((cursor, rest)) = elems.uncons_cursor() {
        if !cursor.element_gap_ok(count == 0) {
            return Err(elements.malformed_element_error());
        }
        if keep.contains(&count) {
            kept.push(cursor);
        }
        count += 1;
        last = Some(cursor);
        elems = rest;
    }
    if let Some(last) = last {
        if !trailing_element_gap_ok(&last, b']') {
            return Err(elements.malformed_element_error());
        }
    }
    note_walked(count);
    if count >= WIDE_ELEMENTS {
        memo::note_wide(elements, count);
    }
    Ok((kept, count))
}

/// What [`slice_cursors_or_whole`] answers: the cursors, the range of them that is the slice, and
/// whether they are every element's.
pub(crate) type CursorsOrWhole<C> = (Vec<C>, Range<usize>, bool);

/// [`slice_cursors`] for a slice of an array that may be read whole (#8432): cursors and the
/// range of them that is the slice, and `true` when they are every element's because `whole`
/// holds for the length and the slice's range. `window`, as for `slice_cursors`, is a range the
/// slice lies within when its bounds name one without the length.
///
/// An indexed array hands out every element's cursors only when `whole` holds, and the range's
/// otherwise. Any other is walked once, keeping `window`'s cursors (every element's without one),
/// and walked again for every element's when `whole` holds and the first walk kept a window
/// only; that second walk is paid once per array read whole. The memo is asked for the length
/// once, as `slice_cursors` asks it: a lookup counts toward building an index, so a second one
/// could answer where the first did not.
pub(crate) fn slice_cursors_or_whole<E: DocumentElements>(
    elements: &E,
    window: Option<Range<usize>>,
    resolve: impl FnOnce(usize) -> Range<usize>,
    whole: impl FnOnce(usize, &Range<usize>) -> bool,
) -> Result<CursorsOrWhole<E::Cursor>, EvalError> {
    if let Some(len) = memo::len(elements) {
        let range = resolve(len);
        return Ok(if whole(len, &range) {
            (cursors_in_range(elements, 0..len), range, true)
        } else {
            let cursors = cursors_in_range(elements, range);
            let all = 0..cursors.len();
            (cursors, all, false)
        });
    }
    let keep = window.unwrap_or(0..usize::MAX);
    let (kept, len) = walk_keeping(elements, &keep)?;
    let range = resolve(len);
    if whole(len, &range) {
        let cursors = if keep.start == 0 && kept.len() == len {
            kept
        } else {
            cursors_in_range(elements, 0..len)
        };
        return Ok((cursors, range, true));
    }
    if range.is_empty() {
        return Ok((Vec::new(), 0..0, false));
    }
    let local = range
        .start
        .checked_sub(keep.start)
        .zip(range.end.checked_sub(keep.start))
        .map(|(from, to)| from..to)
        .filter(|local| local.end <= kept.len());
    Ok(match local {
        Some(local) => (kept, local, false),
        // A window names a range its bounds resolve within, so the kept cursors cover it.
        // patchcov: coverage tolerate reason="unreachable: a window names a range its bounds resolve within, so the kept cursors always cover it"
        None => {
            debug_assert!(false, "the window {keep:?} does not cover {range:?}");
            let cursors = cursors_in_range(elements, range);
            let all = 0..cursors.len();
            (cursors, all, false)
        } // patchcov: coverage end
    })
}

#[cfg(feature = "std")]
pub(crate) mod memo {
    use std::cell::{Cell, RefCell};

    use super::{DocumentElements, ElementIndex, ElementPrefix, Positions, Read, WIDE_ELEMENTS};
    use crate::jq::value::ArrayVec;

    /// Arrays remembered at once, indexed or not. Least recently used first.
    const ENTRIES: usize = 16;
    /// Indexes kept at once.
    const INDEXES: usize = 4;
    /// The length lookup that builds is the one after this many walks of the
    /// array (the registering one included): the third lookup.
    const BUILD_AT: u8 = 2;
    /// Element reads beyond the length lookups that walk before a prefix
    /// starts: the registering read and one more, so the third records.
    const PREFIX_AFTER: u8 = 2;
    /// `Seen::reads` of an array whose prefix was evicted: element reads walk
    /// and never start another (no second chance, as for an index), while
    /// length lookups still count toward building an index. Counting reads
    /// never gets near it: a prefix starts by `PREFIX_AFTER` past the lookups.
    const NO_PREFIX: u8 = u8::MAX;

    enum Kind {
        /// Wide walks have been seen, this many length lookups of them so far
        /// (counting the one that registered it), for an array of this many
        /// elements (0 when only element reads have walked it): the third
        /// lookup builds, sized from the length. `reads` counts element reads;
        /// the one that puts them [`PREFIX_AFTER`] past the lookups starts a
        /// prefix, unless they are [`NO_PREFIX`].
        Seen {
            lookups: u8,
            len: usize,
            reads: u8,
        },
        /// Element reads with no length lookup to build from (#4162).
        Prefix(ElementPrefix),
        /// Always walk: the build was refused (malformed), or the index was
        /// evicted (an evicted array is not given a second chance,
        /// for the reason `key_index` gives).
        Refused,
        Indexed(ElementIndex),
    }

    struct Entry {
        /// The node id of the first element of the list this entry describes.
        head: usize,
        kind: Kind,
    }

    struct State {
        document: usize,
        entries: Vec<Entry>,
        /// The arrays of the document read whole for their slices (#8432), least recently used
        /// first: the head id of each one's elements' list, the value, whose windows every slice
        /// of the array is, and whether the array has proved to be read again ([`keep_whole`]).
        whole: Vec<Kept>,
        /// The head ids of arrays let go from [`Self::whole`] (#8443), at most [`GHOSTS`], the
        /// least recently let go first: one read whole again is a loop over several arrays.
        ghosts: Vec<usize>,
        /// Elements copied out of each array by slices not served from [`Self::whole`] since it
        /// was last read whole (#8432 review), by head id, at most [`ENTRIES`] arrays, the least
        /// recently copied first: once an array's count reaches its length, its next slice reads
        /// it whole, so a loop of narrow slices copies at most about one and a half arrays.
        copied: Vec<(usize, usize)>,
    }

    thread_local! {
        static MEMO: RefCell<Option<State>> = const { RefCell::new(None) };
        /// A Bloom filter over the heads of the open scope's entries (one bit
        /// per head, from [`bit`]): zero while the scope holds none, which is
        /// the one load every lookup of an evaluation that has seen no wide
        /// array makes, and a cheap reject for the small arrays read after one
        /// has. A stale bit (an evicted entry) only costs a probe.
        static BLOOM: Cell<u64> = const { Cell::new(0) };
    }

    /// The filter bit of the list whose first element has node id `id`.
    #[inline(always)]
    fn bit(id: usize) -> u64 {
        1 << ((id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58)
    }

    fn bloom_of(entries: &[Entry]) -> u64 {
        entries.iter().fold(0, |b, e| b | bit(e.head))
    }

    // Every read moves an entry out of `entries` and back, and the sample's
    // state held inline doubled an entry from 48 bytes to 96, which cost 2-3%
    // on loops of reads of arrays below the cap (#8354 review). Past the cap
    // the state is boxed, so an entry stays the size it had before sampling.
    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(core::mem::size_of::<Entry>() <= 48);

    #[cfg(test)]
    thread_local! {
        static WORK: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    }

    /// Indexes built, and lookups an index answered, for the tests that pin
    /// the memo's cost.
    #[cfg(test)]
    pub(crate) fn work() -> (usize, usize) {
        WORK.with(Cell::get)
    }

    /// `(active_entries, total_held_ids)` in the live scope, for the tests
    /// that pin how multiple arrays share the memo's budget (#8373).
    #[cfg(test)]
    pub(crate) fn budget_state() -> (usize, usize) {
        MEMO.with(|m| {
            m.borrow().as_ref().map_or((0, 0), |s| {
                s.entries.iter().fold((0, 0), |(c, h), e| {
                    if e.is_active() {
                        (c + 1, h + e.held())
                    } else {
                        (c, h)
                    }
                })
            })
        })
    }

    /// `f`'s index work, left out of the counts `work` reports: for a debug-only check that reads
    /// what the shipped route does not (#8413's range check of a bridged slice's window), so a test
    /// pins the shipped route's work in both profiles. Outside the tests, `f()`.
    ///
    /// Only the counts are restored, not the memo: what `f` reads still moves an array's entry
    /// (`Seen` toward a build, or a build itself), so a debug build can answer a later read from
    /// an index the shipped route would build later or never. Answers are the same either way;
    /// a test pinning when the index is built must read only arrays `f` does not. Restoring the
    /// memo would mean cloning its indexes per call, which is the quadratic debug-build cost
    /// #8413 removed.
    #[cfg(debug_assertions)]
    #[inline(always)]
    pub(crate) fn uncounted<R>(f: impl FnOnce() -> R) -> R {
        #[cfg(test)]
        let counted = WORK.with(Cell::get);
        let result = f();
        #[cfg(test)]
        WORK.with(|w| w.set(counted));
        result
    }

    #[inline(always)]
    fn note_build() {
        #[cfg(test)]
        WORK.with(|w| w.set((w.get().0 + 1, w.get().1)));
    }

    #[inline(always)]
    fn note_hit() {
        #[cfg(test)]
        WORK.with(|w| w.set((w.get().0, w.get().1 + 1)));
    }

    enum Restore {
        Nothing,
        Previous(Option<State>),
    }

    pub(crate) struct Guard(Restore);

    impl Drop for Guard {
        fn drop(&mut self) {
            if let Restore::Previous(previous) = std::mem::replace(&mut self.0, Restore::Nothing) {
                BLOOM.with(|b| b.set(previous.as_ref().map_or(0, |s| bloom_of(&s.entries))));
                MEMO.with(|m| *m.borrow_mut() = previous);
            }
        }
    }

    impl Guard {
        /// Exchange the live scope with the one this guard replaced (#6666): the guard's own
        /// scope is kept aside, intact, while the replaced one answers, and a second call puts
        /// them back. A no-op for a guard that opened nothing.
        pub(crate) fn swap(&mut self) {
            if let Restore::Previous(held) = &mut self.0 {
                MEMO.with(|m| {
                    let mut m = m.borrow_mut();
                    std::mem::swap(&mut *m, held);
                    BLOOM.with(|b| b.set(m.as_ref().map_or(0, |s| bloom_of(&s.entries))));
                });
            }
        }
    }

    /// Open the scope for evaluations over `document`: a no-op while one is
    /// already open for it, a nested scope (restored on drop) otherwise.
    pub(crate) fn enter(document: usize) -> Guard {
        MEMO.with(|m| {
            let mut m = m.borrow_mut();
            if m.as_ref().is_some_and(|s| s.document == document) {
                return Guard(Restore::Nothing);
            }
            BLOOM.with(|b| b.set(0));
            Guard(Restore::Previous(m.replace(State {
                document,
                entries: Vec::new(),
                whole: Vec::new(),
                ghosts: Vec::new(),
                copied: Vec::new(),
            })))
        })
    }

    /// An array read whole for its slices (#8432): the head id of its elements' list, the value,
    /// the bytes of document text it was read from, and whether it has proved to be read again:
    /// kept again after being let go (#8443).
    struct Kept {
        head: usize,
        items: ArrayVec,
        bytes: usize,
        again: bool,
    }

    /// The most arrays [`keep_whole`] keeps at once (#8443).
    const WHOLE_ARRAYS: usize = 16;

    /// The most head ids [`keep_whole`] remembers of arrays it let go (#8443).
    const GHOSTS: usize = 2 * WHOLE_ARRAYS;

    /// The least [`whole_budget`] allows, in elements and in bytes of document text.
    const WHOLE_FLOOR: (usize, usize) = (1 << 16, 1 << 20);

    /// What the arrays kept whole may hold between them (#8443), in elements and in bytes of
    /// document text, when the largest of them holds `largest`: twice the largest, so what is
    /// held stays within a small multiple of what one array read whole holds, and at least
    /// [`WHOLE_FLOOR`], so a loop over a few arrays of modest size keeps them all. Bytes as well
    /// as elements, because sixteen arrays of 64 objects of 1,000 fields each are 1,024 elements
    /// and 59 MB (the #8451 review).
    fn whole_budget(largest: (usize, usize)) -> (usize, usize) {
        (
            largest.0.saturating_mul(2).max(WHOLE_FLOOR.0),
            largest.1.saturating_mul(2).max(WHOLE_FLOOR.1),
        )
    }

    /// The array whose elements are the list `elements`, read whole by [`keep_whole`] since the
    /// document's scope opened (#8432), or `None`. A hit makes the array the most recently used.
    /// It does not prove the array is read again: slicing one array twice before moving on
    /// (`.[] | .[1:], .[2:]`) is not a loop over several, and pinning every such array held all
    /// sixteen of a 59 MB document at once (223 MB against 104, the #8451 review).
    ///
    /// The scope is the document's evaluation, so the value lives no longer than the document it
    /// was read from.
    pub(crate) fn whole<E: DocumentElements>(elements: &E) -> Option<ArrayVec> {
        let (id, document) = elements.head_id()?;
        MEMO.with(|m| {
            let mut m = m.borrow_mut();
            let kept = &mut m.as_mut().filter(|s| s.document == document)?.whole;
            let at = kept.iter().rposition(|k| k.head == id)?;
            let last = kept.len() - 1;
            if at != last {
                kept[at..].rotate_left(1);
            }
            Some(kept[last].items.clone())
        })
    }

    /// Keep `items`, the array whose elements are the list `elements`, for [`whole`] to hand
    /// back, as the most recently used (#8443).
    ///
    /// An array read whole once is let go when the next one is kept, so a document of many arrays
    /// each sliced (once or more) in turn holds one at a time, as before #8443. One that has
    /// proved to be read again -- kept again after being let go, which is a loop that slices
    /// several arrays in turn -- stays while at most [`WHOLE_ARRAYS`] arrays are kept and they
    /// hold at most [`whole_budget`], the least recently used let go first. The array just kept
    /// always stays. Nothing is kept outside a scope for the list's document, or for a list with
    /// no identity. `bytes` is the document text `items` was read from.
    pub(crate) fn keep_whole<E: DocumentElements>(elements: &E, items: &ArrayVec, bytes: usize) {
        let Some((id, document)) = elements.head_id() else {
            return;
        };
        MEMO.with(|m| {
            let mut m = m.borrow_mut();
            let Some(state) = m.as_mut().filter(|s| s.document == document) else {
                return;
            };
            let again = match state.ghosts.iter().position(|&head| head == id) {
                Some(at) => {
                    state.ghosts.remove(at);
                    true
                }
                None => false,
            };
            let let_go = |head: usize, ghosts: &mut Vec<usize>| {
                if ghosts.len() == GHOSTS {
                    ghosts.remove(0);
                }
                ghosts.push(head);
            };
            let mut kept = core::mem::take(&mut state.whole);
            kept.retain(|k| {
                let stays = k.head != id && k.again;
                if !stays && k.head != id {
                    let_go(k.head, &mut state.ghosts);
                }
                stays
            });
            kept.push(Kept {
                head: id,
                items: items.clone(),
                bytes,
                again,
            });
            loop {
                let size = |k: &Kept| (k.items.len(), k.bytes);
                let held = kept
                    .iter()
                    .map(size)
                    .fold((0_usize, 0_usize), |(e, b), (ke, kb)| {
                        (e + ke, b.saturating_add(kb))
                    });
                let largest = kept
                    .iter()
                    .map(size)
                    .fold((0, 0), |(e, b), (ke, kb)| (e.max(ke), b.max(kb)));
                let budget = whole_budget(largest);
                if kept.len() == 1
                    || (kept.len() <= WHOLE_ARRAYS && held.0 <= budget.0 && held.1 <= budget.1)
                {
                    break;
                }
                let_go(kept.remove(0).head, &mut state.ghosts);
            }
            state.whole = kept;
            state.copied.retain(|&(head, _)| head != id);
        });
    }

    /// The elements slices have copied out of the array whose elements are the list `elements`
    /// since it was last read whole ([`note_copied`]); 0 outside a scope for its document.
    pub(crate) fn copied<E: DocumentElements>(elements: &E) -> usize {
        let Some((id, document)) = elements.head_id() else {
            return 0;
        };
        MEMO.with(|m| {
            m.borrow()
                .as_ref()
                .filter(|s| s.document == document)
                .and_then(|s| s.copied.iter().find(|&&(head, _)| head == id))
                .map_or(0, |&(_, count)| count)
        })
    }

    /// Count `count` more elements copied out of the array whose elements are the list
    /// `elements` by a slice ([`copied`]).
    pub(crate) fn note_copied<E: DocumentElements>(elements: &E, count: usize) {
        let Some((id, document)) = elements.head_id() else {
            return;
        };
        MEMO.with(|m| {
            let mut m = m.borrow_mut();
            let Some(state) = m.as_mut().filter(|s| s.document == document) else {
                return;
            };
            let previous = match state.copied.iter().position(|&(head, _)| head == id) {
                Some(at) => state.copied.remove(at).1,
                None => {
                    if state.copied.len() == ENTRIES {
                        state.copied.remove(0);
                    }
                    0
                }
            };
            state.copied.push((id, previous.saturating_add(count)));
        });
    }

    /// The length of the list `elements`, if an index (built now, on the
    /// third length lookup of a wide array) can say; `None` means "walk".
    #[inline]
    pub(crate) fn len<E: DocumentElements>(elements: &E) -> Option<usize> {
        let bloom = BLOOM.with(Cell::get);
        if bloom == 0 {
            return None;
        }
        length(elements, bloom)
    }

    /// Element `index` of the list `elements`, when an index or a prefix can
    /// say, else whether to walk and register. Starts or extends a prefix
    /// (#4162); never builds an index.
    #[inline]
    pub(crate) fn get<E: DocumentElements>(elements: &E, index: usize) -> Read<E::Cursor> {
        let bloom = BLOOM.with(Cell::get);
        if bloom == 0 {
            return unregistered(index);
        }
        element(elements, bloom, index)
    }

    /// A read of an array the memo holds no entry for.
    #[inline(always)]
    fn unregistered<C>(index: usize) -> Read<C> {
        if index >= WIDE_ELEMENTS {
            Read::Unregistered
        } else {
            Read::Walk
        }
    }

    /// The cursors of elements `range` of the list `elements`, when an
    /// existing index can say, else `None` to walk. Never builds.
    #[inline]
    pub(crate) fn range<E: DocumentElements>(
        elements: &E,
        range: core::ops::Range<usize>,
    ) -> Option<Vec<E::Cursor>> {
        let bloom = BLOOM.with(Cell::get);
        if bloom == 0 {
            return None;
        }
        indexed_range(elements, bloom, range)
    }

    #[inline(never)]
    fn indexed_range<E: DocumentElements>(
        elements: &E,
        bloom: u64,
        range: core::ops::Range<usize>,
    ) -> Option<Vec<E::Cursor>> {
        let (id, document) = elements.head_id()?;
        if bloom & bit(id) == 0 {
            return None;
        }
        MEMO.with(|m| {
            let mut m = m.borrow_mut();
            let state = m.as_mut().filter(|s| s.document == document)?;
            let at = state.entries.iter().rposition(|e| e.head == id)?;
            let last = state.entries.len() - 1;
            let found = match &state.entries[at].kind {
                Kind::Indexed(index) => index.range(elements, range),
                // Only an index answers a range: a prefix is a run of reads a
                // walk is serving, and a slice must not start or extend one.
                Kind::Seen { .. } | Kind::Prefix(_) | Kind::Refused => None,
            };
            if at != last {
                state.entries[at..].rotate_left(1);
            }
            if found.is_some() {
                note_hit();
            }
            found
        })
    }

    #[inline(never)]
    fn length<E: DocumentElements>(elements: &E, bloom: u64) -> Option<usize> {
        let (id, document) = elements.head_id()?;
        if bloom & bit(id) == 0 {
            return None;
        }
        MEMO.with(|m| {
            let mut m = m.borrow_mut();
            let state = m.as_mut().filter(|s| s.document == document)?;
            let at = state.entries.iter().rposition(|e| e.head == id)?;
            let last = state.entries.len() - 1;
            if let Kind::Indexed(index) = &state.entries[at].kind {
                let len = index.len();
                if at != last {
                    state.entries[at..].rotate_left(1);
                }
                note_hit();
                return Some(len);
            }
            if matches!(state.entries[at].kind, Kind::Refused) {
                if at != last {
                    state.entries[at..].rotate_left(1);
                }
                return None;
            }
            let mut entry = state.entries.remove(at);
            let mut built = false;
            match entry.kind {
                Kind::Seen {
                    lookups,
                    len,
                    reads,
                } => {
                    if lookups < BUILD_AT {
                        entry.kind = Kind::Seen {
                            lookups: lookups + 1,
                            len,
                            reads,
                        };
                    } else {
                        let shift = prepare_build(&mut state.entries, elements, len);
                        entry.kind = match ElementIndex::build_with_shift(
                            elements,
                            len,
                            shift,
                            super::cap(),
                        ) {
                            Some(index) => {
                                note_build();
                                built = true;
                                Kind::Indexed(index)
                            }
                            None => Kind::Refused, // patchcov: coverage tolerate-line reason="defensive: an array registers only after a walk that succeeded, and the build makes that walk's checks, so it never refuses one"
                        };
                    }
                }
                // A length lookup of an array element reads were walking: the
                // prefix cannot answer it (it makes no checks), so the array
                // goes back to the length route, this lookup counting as the
                // one that registers it there.
                Kind::Prefix(_) => {
                    entry.kind = Kind::Seen {
                        lookups: 1,
                        len: 0,
                        reads: 0,
                    };
                }
                Kind::Refused | Kind::Indexed(_) => {}
            }
            let found = match &entry.kind {
                Kind::Indexed(index) => {
                    note_hit();
                    Some(index.len())
                }
                _ => None,
            };
            state.entries.push(entry);
            if built {
                make_room(&mut state.entries, elements);
            }
            found
        })
    }

    #[inline(never)]
    fn element<E: DocumentElements>(elements: &E, bloom: u64, index: usize) -> Read<E::Cursor> {
        let Some((id, document)) = elements.head_id() else {
            return Read::Walk;
        };
        if bloom & bit(id) == 0 {
            return unregistered(index);
        }
        MEMO.with(|m| {
            let mut m = m.borrow_mut();
            let Some(state) = m.as_mut().filter(|s| s.document == document) else {
                return Read::Walk;
            };
            let Some(at) = state.entries.iter().rposition(|e| e.head == id) else {
                return unregistered(index);
            };
            let last = state.entries.len() - 1;
            let in_place = match &mut state.entries[at].kind {
                Kind::Indexed(ix) => Some(ix.get(elements, index)),
                Kind::Prefix(prefix) if index < prefix.len() || prefix.is_complete() => {
                    Some(prefix.get(elements, index))
                }
                Kind::Refused => Some(None),
                _ => None,
            };
            if let Some(found) = in_place {
                if at != last {
                    state.entries[at..].rotate_left(1);
                }
                return match found {
                    Some(element) => {
                        note_hit();
                        Read::Answered(element)
                    }
                    None => Read::Walk,
                };
            }
            let mut entry = state.entries.remove(at);
            if let Kind::Seen {
                lookups,
                len,
                reads,
            } = entry.kind
            {
                let reads = reads.saturating_add(1);
                if reads == NO_PREFIX || reads <= lookups.saturating_add(PREFIX_AFTER) {
                    // Read once or twice, the length route is serving this
                    // array (a length lookup came before every element read),
                    // or its prefix was evicted: walk, as #4035 does.
                    entry.kind = Kind::Seen {
                        lookups,
                        len,
                        reads,
                    };
                    state.entries.push(entry);
                    return Read::Walk;
                }
                // Free an excess slot before extending; budget coarsening runs
                // below once the extension's held id count is known.
                retire_excess_slots(&mut state.entries, 1);
                entry.kind = Kind::Prefix(ElementPrefix::new(id));
            }
            let mut extended = false;
            let found = match &mut entry.kind {
                Kind::Indexed(ix) => ix.get(elements, index),
                Kind::Prefix(prefix) if index < prefix.len() || prefix.is_complete() => {
                    prefix.get(elements, index)
                }
                Kind::Prefix(prefix) => {
                    let found = prefix.get(elements, index);
                    // Charged for what it holds now, not for `index`, which a
                    // read past the end of a short array overstates.
                    extended = true;
                    found
                }
                Kind::Seen { .. } | Kind::Refused => None,
            };
            state.entries.push(entry);
            if extended {
                make_room(&mut state.entries, elements);
            }
            match found {
                Some(element) => {
                    note_hit();
                    Read::Answered(element)
                }
                None => Read::Walk,
            }
        })
    }

    impl Entry {
        fn is_active(&self) -> bool {
            matches!(self.kind, Kind::Indexed(_) | Kind::Prefix(_))
        }

        fn held(&self) -> usize {
            match &self.kind {
                Kind::Indexed(ix) => ix.held(),
                Kind::Prefix(p) => p.held(),
                Kind::Seen { .. } | Kind::Refused => 0,
            }
        }

        fn positions_mut(&mut self) -> Option<&mut Positions> {
            match &mut self.kind {
                Kind::Indexed(ix) => Some(&mut ix.at),
                Kind::Prefix(p) => Some(&mut p.at),
                Kind::Seen { .. } | Kind::Refused => None, // patchcov: coverage tolerate-line reason="defensive: callers only coarsen active entries with held() > 1"
            }
        }

        /// Retire an active entry: an index becomes [`Kind::Refused`] and a
        /// prefix becomes `Seen` with [`NO_PREFIX`] (so the length route can
        /// still index the array). Returns the number of ids freed.
        fn retire(&mut self) -> usize {
            let (size, retired) = match &self.kind {
                Kind::Indexed(ix) => (ix.held(), Kind::Refused),
                Kind::Prefix(p) => (
                    p.held(),
                    Kind::Seen {
                        lookups: 0,
                        len: 0,
                        reads: NO_PREFIX,
                    },
                ),
                Kind::Seen { .. } | Kind::Refused => return 0, // patchcov: coverage tolerate-line reason="defensive: callers only retire active entries"
            };
            self.kind = retired;
            size
        }
    }

    /// Retire the least recently used active entries until `incoming` more
    /// fit within [`INDEXES`].
    fn retire_excess_slots(entries: &mut [Entry], incoming: usize) {
        let mut count = entries.iter().filter(|e| e.is_active()).count();
        for entry in entries.iter_mut() {
            if count + incoming <= INDEXES {
                return;
            }
            if entry.is_active() {
                entry.retire();
                count -= 1;
            }
        }
    }

    /// Coarsen the active entry in `entries` holding the most ids (more than
    /// one; oldest first on a tie), or retire the oldest active entry when
    /// every active entry is already down to one id (#8373). Returns the
    /// number of ids freed, or `None` if no active entry remains.
    fn free_one_step<E: DocumentElements>(entries: &mut [Entry], elements: &E) -> Option<usize> {
        let best = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.held() > 1)
            .max_by(|(i, a), (j, b)| a.held().cmp(&b.held()).then(j.cmp(i)))
            .map(|(i, e)| (i, e.held()));

        if let Some((at, before)) = best {
            let head = entries[at].head;
            if entries[at]
                .positions_mut()
                .is_some_and(|p| p.coarsen_in_memo(elements, head))
            {
                return Some(before - entries[at].held());
            }
            return Some(entries[at].retire()); // patchcov: coverage tolerate-line reason="defensive: coarsen_in_memo only fails if an entry's head_id no longer resolves"
        }
        let oldest = entries.iter().position(Entry::is_active)?;
        Some(entries[oldest].retire())
    }

    /// Free an excess slot, then choose the initial stride for a new index of
    /// `len` elements and coarsen (or, at tiny caps, retire) existing entries
    /// until they fit in [`cap`] together (#8373).
    ///
    /// On a tie with the incoming (not-yet-built) index, raising its stride
    /// goes first: that costs nothing and avoids re-walking an exact existing
    /// index or reallocating its ids.
    fn prepare_build<E: DocumentElements>(entries: &mut [Entry], elements: &E, len: usize) -> u32 {
        retire_excess_slots(entries, 1);

        let budget = super::cap();
        let mut shift = Positions::shift_for(len, budget);
        let mut in_held = len.div_ceil(1 << shift);
        let mut held: usize = entries.iter().map(Entry::held).sum();

        while held + in_held > budget {
            let max_existing = entries
                .iter()
                .map(Entry::held)
                .filter(|&h| h > 1)
                .max()
                .unwrap_or(0);
            if in_held > 1 && in_held >= max_existing {
                shift += 1;
                in_held = len.div_ceil(1 << shift);
                continue;
            }
            let Some(freed) = free_one_step(entries, elements) else {
                break; // patchcov: coverage tolerate-line reason="defensive: in_held <= budget, so freeing all existing entries always fits"
            };
            held -= freed;
        }
        shift
    }

    /// Keep at most [`INDEXES`] active entries and at most [`cap`] ids across
    /// them (#8373): excess slots retire the oldest active entries; over the
    /// id budget, coarsen the largest active entry (oldest first on a tie),
    /// retiring the oldest only when every active entry is already down to one
    /// id.
    fn make_room<E: DocumentElements>(entries: &mut [Entry], elements: &E) {
        retire_excess_slots(entries, 0);

        let budget = super::cap();
        let mut held: usize = entries.iter().map(Entry::held).sum();
        while held > budget {
            let Some(freed) = free_one_step(entries, elements) else {
                break; // patchcov: coverage tolerate-line reason="defensive: held > budget >= 1 implies at least one active entry"
            };
            held -= freed;
        }
    }

    /// Add an entry for the list whose head id is `id`, dropping the oldest
    /// when the memo is full.
    fn register(state: &mut State, id: usize, kind: Kind) {
        if state.entries.len() >= ENTRIES {
            state.entries.remove(0);
        }
        state.entries.push(Entry { head: id, kind });
        BLOOM.with(|b| b.set(b.get() | bit(id)));
    }

    /// Remember that an element read walked `elements` past
    /// [`WIDE_ELEMENTS`] and found its element, so later element reads of the
    /// same list count toward a prefix.
    pub(crate) fn note_wide_read<E: DocumentElements>(elements: &E) {
        let Some((id, document)) = elements.head_id() else {
            return; // patchcov: coverage tolerate-line reason="unreachable: a list whose walk just found an element has a head"
        };
        MEMO.with(|m| {
            let mut m = m.borrow_mut();
            let Some(state) = m.as_mut().filter(|s| s.document == document) else {
                return;
            };
            if state.entries.iter().any(|e| e.head == id) {
                return; // patchcov: coverage tolerate-line reason="defensive: `element` answers Unregistered only when no entry exists, and nothing registers between that probe and the walk"
            }
            register(
                state,
                id,
                Kind::Seen {
                    lookups: 0,
                    len: 0,
                    reads: 1,
                },
            );
        });
    }

    /// Remember that a walk of `elements` was wide, so the next length lookup
    /// of the same list counts toward building an index.
    pub(crate) fn note_wide<E: DocumentElements>(elements: &E, len: usize) {
        let Some((id, document)) = elements.head_id() else {
            return; // patchcov: coverage tolerate-line reason="unreachable: a list that just walked to a length of WIDE_ELEMENTS or more has a head"
        };
        MEMO.with(|m| {
            let mut m = m.borrow_mut();
            let Some(state) = m.as_mut().filter(|s| s.document == document) else {
                return;
            };
            if let Some(entry) = state.entries.iter_mut().find(|e| e.head == id) {
                // Registered by element reads, or handed back from a prefix,
                // before any length was known: keep it to size the build.
                if let Kind::Seen { len: known, .. } = &mut entry.kind {
                    *known = len;
                }
                return;
            }
            register(
                state,
                id,
                Kind::Seen {
                    lookups: 1,
                    len,
                    reads: 0,
                },
            );
        });
    }
}

/// `no_std` has no `thread_local!`: the memo never exists, every read walks.
#[cfg(not(feature = "std"))]
pub(crate) mod memo {
    use super::DocumentElements;

    pub(crate) struct Guard;

    impl Guard {
        // The memo does not exist without `std`: nothing to set aside.
        #[allow(clippy::unused_self, clippy::needless_pass_by_ref_mut)]
        pub(crate) fn swap(&mut self) {}
    }

    pub(crate) fn enter(_document: usize) -> Guard {
        Guard
    }

    pub(crate) fn whole<E: DocumentElements>(_elements: &E) -> Option<crate::jq::value::ArrayVec> {
        None
    }

    pub(crate) fn keep_whole<E: DocumentElements>(
        _elements: &E,
        _items: &crate::jq::value::ArrayVec,
        _bytes: usize,
    ) {
    }

    pub(crate) fn copied<E: DocumentElements>(_elements: &E) -> usize {
        0
    }

    pub(crate) fn note_copied<E: DocumentElements>(_elements: &E, _count: usize) {}

    pub(crate) fn len<E: DocumentElements>(_elements: &E) -> Option<usize> {
        None
    }

    pub(crate) fn get<E: DocumentElements>(_elements: &E, _index: usize) -> super::Read<E::Cursor> {
        super::Read::Walk
    }

    pub(crate) fn note_wide_read<E: DocumentElements>(_elements: &E) {}

    pub(crate) fn range<E: DocumentElements>(
        _elements: &E,
        _range: core::ops::Range<usize>,
    ) -> Option<alloc::vec::Vec<E::Cursor>> {
        None
    }

    pub(crate) fn note_wide<E: DocumentElements>(_elements: &E, _len: usize) {}

    #[cfg(debug_assertions)]
    pub(crate) fn uncounted<R>(f: impl FnOnce() -> R) -> R {
        f()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jq::document::DocumentValue;
    use crate::json::JsonIndex;

    fn wide_array(elements: usize) -> String {
        let body: Vec<String> = (0..elements).map(|i| format!("{{\"i\":{i}}}")).collect();
        format!("[{}]", body.join(","))
    }

    /// Run `check` over the root array of `doc`.
    fn with_root_array(doc: &str, check: impl FnOnce(&crate::json::light::JsonElements<'_>)) {
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let elements = root.value().as_array().expect("an array document");
        check(&elements);
    }

    /// What an element read answered, comparable across the walk and the
    /// index: the node's id, or `None` past the end.
    fn shown<C: DocumentCursor>(c: Option<C>) -> Option<usize> {
        c.map(|c| c.node_id())
    }

    #[test]
    fn index_agrees_with_the_walk_on_every_index_and_past_the_end_4035() {
        let doc = wide_array(130);
        with_root_array(&doc, |elements| {
            let mut index = ElementIndex::build(elements, 0).expect("a well-formed array indexes");
            assert_eq!(Ok(index.len()), elements.len_checked());
            for k in 0..135 {
                assert_eq!(
                    index.get(elements, k).map(|e| match e {
                        Element::Found(c) => Some(c.node_id()),
                        Element::Past => None,
                    }),
                    Some(shown(elements.get_cursor(k))),
                    "element {k}"
                );
            }
        });
    }

    #[test]
    fn build_refuses_what_the_walk_raises_on_4035() {
        for doc in ["[1,2,]", "[1,,2]", "[,1,2]", "[1,2,3,tru]", "[,]"] {
            with_root_array(doc, |elements| {
                if elements.len_checked().is_err() {
                    assert!(ElementIndex::build(elements, 0).is_none(), "{doc}");
                }
            });
        }
        // At least the trailing comma is one the walk raises on, so the pin
        // above is not vacuous.
        with_root_array("[1,2,]", |elements| {
            assert!(elements.len_checked().is_err());
            assert!(ElementIndex::build(elements, 0).is_none());
        });
    }

    /// The build is a copy of `len_checked`'s loop, so the module's "cannot
    /// change an answer" argument rests on the two agreeing. Pin it over every
    /// arrangement of up to four elements (scalar, malformed scalar, empty and
    /// string members) with every separator, leading and trailing delimiter
    /// the semi-index will accept: an index exists exactly when the walk
    /// succeeds, with the walk's length.
    #[test]
    fn build_succeeds_exactly_when_len_checked_does_4035() {
        let members = ["1", "tru", "[]", "\"a\"", "{\"k\":1}"];
        let mut checked = 0;
        for count in 0..=4usize {
            let mut picks = vec![0usize; count];
            loop {
                let els: Vec<&str> = picks.iter().map(|i| members[*i]).collect();
                for joiner in [",", ",,", " ", ""] {
                    for lead in ["", ","] {
                        for trail in ["", ",", ",,", " ,"] {
                            let doc = format!("[{lead}{}{trail}]", els.join(joiner));
                            let index = JsonIndex::build(doc.as_bytes());
                            let root = index.root(doc.as_bytes());
                            let elements = root.value().as_array().expect("an array document");
                            let walked = elements.len_checked();
                            let built = ElementIndex::build(&elements, 0);
                            assert_eq!(
                                built.as_ref().map(ElementIndex::len),
                                walked.as_ref().ok().copied(),
                                "{doc}"
                            );
                            checked += 1;
                        }
                    }
                }
                // Advance the odometer.
                let mut at = count;
                loop {
                    if at == 0 {
                        break;
                    }
                    at -= 1;
                    picks[at] += 1;
                    if picks[at] < members.len() {
                        break;
                    }
                    picks[at] = 0;
                    if at == 0 {
                        at = usize::MAX;
                        break;
                    }
                }
                if count == 0 || at == usize::MAX {
                    break;
                }
            }
        }
        assert!(checked > 1000, "the sweep covered {checked} documents");
    }

    /// #8354: an array longer than the cap is indexed by a sample, which
    /// holds no more ids than the cap and answers every element read, range
    /// and length as the walk does, whatever length the build was told (the
    /// right one, none, or a short one, which samples only once the walk
    /// passes the cap).
    #[test]
    fn an_array_longer_than_the_cap_is_sampled_and_agrees_with_the_walk_8354() {
        let n = 103;
        let doc = wide_array(n);
        with_root_array(&doc, |elements| {
            let walked: Vec<_> = (0..n + 2).map(|k| shown(elements.get_cursor(k))).collect();
            for cap in [1, 2, 3, 7, 50, 102, 103, 500] {
                for hint in [n, 0, cap, n / 2] {
                    let mut index = ElementIndex::build_within(elements, hint, cap)
                        .expect("a well-formed array indexes");
                    assert_eq!(index.len(), n, "cap {cap} hint {hint}");
                    assert!(index.held() <= cap, "cap {cap} hint {hint}");
                    let sampled = cap < n;
                    assert_eq!(index.at.shift() > 0, sampled, "cap {cap} hint {hint}");
                    // Ascending, descending and strided, past the end too.
                    let order = (0..n + 2).chain((0..n + 2).rev()).chain((0..n).step_by(13));
                    for k in order {
                        let found = index.get(elements, k).map(|e| match e {
                            Element::Found(c) => Some(c.node_id()),
                            Element::Past => None,
                        });
                        assert_eq!(found, Some(walked[k]), "cap {cap} hint {hint} element {k}");
                    }
                    for range in [0..n, 0..1, 5..9, n - 1..n, 17..64, 3..3] {
                        let ids = index
                            .range(elements, range.clone())
                            .map(|cs| cs.iter().map(DocumentCursor::node_id).collect::<Vec<_>>());
                        let expected: Vec<_> =
                            walked[range.clone()].iter().flatten().copied().collect();
                        assert_eq!(ids, Some(expected), "cap {cap} hint {hint} range {range:?}");
                    }
                    assert!(index.range(elements, 100..n + 1).is_none());
                }
            }
        });
    }

    /// #4287: the slice's one walk makes `len_checked`'s checks: it raises
    /// exactly where that walk does, and otherwise holds what
    /// `collect_values()[range]` holds, with a window and without one.
    #[test]
    fn slice_cursors_raises_exactly_when_len_checked_does_4287() {
        use crate::jq::slice::SliceBounds;
        for doc in [
            "[]",
            "[1]",
            "[1,2,3]",
            "[,]",
            "[,1]",
            "[1,]",
            "[1,,2]",
            "[1 2]",
            "[1,2,",
            "[1,2 ,]",
            "[tru,1]",
            "[[1 2],3]",
            "[1,{\"k\":1},[]]",
        ] {
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let elements = root.value().as_array().expect("an array document");
            let walked = elements.len_checked().map_err(|e| format!("{e:?}"));
            for (start, end) in [
                (None, None),
                (Some(1), Some(2)),
                (Some(0), Some(9)),
                (Some(-1), None),
            ] {
                let bounds = SliceBounds::from_literals(start, end);
                let window = match (start.unwrap_or(0), end) {
                    (from, Some(to)) if from >= 0 && to >= 0 => {
                        Some(from as usize..to.max(from) as usize)
                    }
                    _ => None,
                };
                let sliced = slice_cursors(&elements, window, |len| bounds.resolve(len))
                    .map(|(cursors, range)| {
                        cursors[range]
                            .iter()
                            .map(DocumentCursor::value)
                            .collect::<Vec<_>>()
                    })
                    .map_err(|e| format!("{e:?}"));
                match (&walked, sliced) {
                    (Ok(len), Ok(values)) => {
                        let collected = elements.collect_values();
                        assert_eq!(
                            values.len(),
                            bounds.resolve(*len).len(),
                            "{doc} {start:?}:{end:?}"
                        );
                        assert_eq!(
                            format!("{values:?}"),
                            format!("{:?}", &collected[bounds.resolve(collected.len())]),
                            "{doc} {start:?}:{end:?}"
                        );
                    }
                    // Both raise, the same error; a walk that succeeds where the
                    // slice raises (or the reverse) is `Some` against `None`.
                    (walk, slice) => assert_eq!(walk.as_ref().err(), slice.err().as_ref(), "{doc}"),
                }
            }
        }
    }

    #[cfg(feature = "std")]
    mod memo_flow {
        use super::*;

        fn lens(doc: &str, times: usize) -> Vec<Result<usize, String>> {
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            (0..times)
                .map(|_| len_checked_memoized(&elements).map_err(|e| format!("{e:?}")))
                .collect()
        }

        #[test]
        fn a_wide_array_builds_on_its_third_length_lookup_4035() {
            let doc = wide_array(WIDE_ELEMENTS * 2);
            let before = memo::work();
            let answers = lens(&doc, 6);
            let (builds, hits) = memo::work();
            assert_eq!(builds - before.0, 1, "one build, not one per lookup");
            assert_eq!(hits - before.1, 4, "every lookup after the building one");
            assert!(answers.iter().all(|a| *a == Ok(WIDE_ELEMENTS * 2)));
        }

        /// #6666: a nested scope can be set aside, so the scope it replaced answers, and put back
        /// intact: the index it built is still there, and the flag every lookup reads follows
        /// each swap (a stale flag would answer from the wrong scope, or never ask).
        #[test]
        fn a_scope_set_aside_keeps_its_index_and_hands_the_replaced_one_back_6666() {
            let outer_doc = wide_array(WIDE_ELEMENTS * 2);
            let outer_index = JsonIndex::build(outer_doc.as_bytes());
            let outer = outer_index.root(outer_doc.as_bytes());
            let inner_doc = wide_array(WIDE_ELEMENTS * 3);
            let inner_index = JsonIndex::build(inner_doc.as_bytes());
            let inner = inner_index.root(inner_doc.as_bytes());
            let outer_elements = outer.value().as_array().expect("an array document");
            let inner_elements = inner.value().as_array().expect("an array document");

            let _outer_scope = memo::enter(outer.document_token());
            for _ in 0..3 {
                assert!(len_checked_memoized(&outer_elements).is_ok());
            }
            let mut inner_scope = memo::enter(inner.document_token());
            for _ in 0..3 {
                assert!(len_checked_memoized(&inner_elements).is_ok());
            }
            // Both indexes are built; only the live scope's answers.
            assert_eq!(memo::len(&inner_elements), Some(WIDE_ELEMENTS * 3));
            assert_eq!(
                memo::len(&outer_elements),
                None,
                "the outer scope is not live"
            );

            inner_scope.swap();
            assert_eq!(memo::len(&outer_elements), Some(WIDE_ELEMENTS * 2));
            assert_eq!(
                memo::len(&inner_elements),
                None,
                "the inner scope is set aside"
            );
            inner_scope.swap();
            let before = memo::work();
            assert_eq!(
                memo::len(&inner_elements),
                Some(WIDE_ELEMENTS * 3),
                "kept, not rebuilt"
            );
            assert_eq!(memo::len(&outer_elements), None);
            assert_eq!(
                memo::work().0,
                before.0,
                "no index was built by the swap back"
            );
            drop(inner_scope);
            assert_eq!(
                memo::len(&outer_elements),
                Some(WIDE_ELEMENTS * 2),
                "restored on drop"
            );
            // A guard that opened nothing (the scope was already open) has nothing to set aside.
            let mut same = memo::enter(outer.document_token());
            same.swap();
            assert_eq!(memo::len(&outer_elements), Some(WIDE_ELEMENTS * 2));
        }

        #[test]
        fn element_reads_use_the_index_but_never_build_one_4035() {
            let doc = wide_array(WIDE_ELEMENTS * 2);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let before = memo::work();
            // One read: length (registers) then the element (walks).
            assert!(len_checked_memoized(&elements).is_ok());
            let walked = shown(elements.get_cursor(7));
            assert_eq!(shown(get_cursor_memoized(&elements, 7)), walked);
            assert_eq!(memo::work(), before, "a single read builds nothing");
            // The second read still walks: an array read twice must not pay
            // for an index it would use once.
            assert!(len_checked_memoized(&elements).is_ok());
            assert_eq!(memo::work(), before, "two reads build nothing");
            // The third builds (length), and the element read after it hits.
            assert!(len_checked_memoized(&elements).is_ok());
            let (builds, hits) = memo::work();
            assert_eq!(builds - before.0, 1);
            for k in [0usize, 7, 255, 256, 1000] {
                assert_eq!(
                    shown(get_cursor_memoized(&elements, k)),
                    shown(elements.get_cursor(k)),
                    "element {k}"
                );
            }
            assert!(memo::work().1 - hits >= 5, "the index answered the reads");
        }

        #[test]
        fn a_small_array_is_never_registered_4035() {
            let doc = wide_array(WIDE_ELEMENTS - 1);
            let before = memo::work();
            let answers = lens(&doc, 6);
            assert_eq!(memo::work(), before);
            assert!(answers.iter().all(|a| *a == Ok(WIDE_ELEMENTS - 1)));
        }

        #[test]
        fn an_array_read_once_is_never_indexed_4035() {
            let doc = wide_array(WIDE_ELEMENTS * 4);
            let before = memo::work();
            lens(&doc, 1);
            assert_eq!(memo::work(), before);
        }

        #[test]
        fn a_malformed_array_is_walked_every_time_and_raises_every_time_4035() {
            // Wide, and malformed in each place the walk checks: the walk
            // raises, so the array is never registered (only a walk that
            // succeeded registers one), and it keeps raising what it raised.
            // `build_refuses_what_the_walk_raises_on_4035` pins the build's own
            // checks, which this path never reaches. Scalar elements: the walk
            // checks the delimiters around those.
            let body: Vec<String> = (0..WIDE_ELEMENTS * 2).map(|i| i.to_string()).collect();
            let mid = body.len() / 2;
            let docs = [
                format!("[{},]", body.join(",")),
                format!("[{},,{}]", body[..mid].join(","), body[mid..].join(",")),
                format!("[,{}]", body.join(",")),
            ];
            for doc in docs {
                let before = memo::work();
                let answers = lens(&doc, 5);
                assert_eq!(
                    memo::work(),
                    before,
                    "a malformed array is neither built nor answered"
                );
                assert!(answers.iter().all(Result::is_err), "{answers:?}");
            }
        }

        #[test]
        fn more_wide_arrays_than_slots_stay_correct_and_bounded_4035() {
            // Twenty wide arrays in one scope: more than the four indexes and the
            // sixteen entries the memo keeps, so retirements and the oldest
            // entries falling out both happen. Every answer is the walk's,
            // whichever arrays happen to hold an index.
            let inner = wide_array(WIDE_ELEMENTS + 3);
            let doc = format!("[{}]", vec![inner; 20].join(","));
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            assert_eq!(arrays.len(), 20);
            let check = |n: usize, round: usize| {
                let elements = &arrays[n];
                assert_eq!(
                    len_checked_memoized(elements).map_err(|e| format!("{e:?}")),
                    Ok(WIDE_ELEMENTS + 3),
                    "array {n} round {round}"
                );
                assert_eq!(
                    shown(get_cursor_memoized(elements, 5)),
                    shown(elements.get_cursor(5)),
                    "array {n} round {round}"
                );
            };
            let before = memo::work();
            // Six arrays read in turn, five times each: six builds against four
            // slots, so the oldest indexes are retired as the newer are built.
            for n in 0..6 {
                for round in 0..5 {
                    check(n, round);
                }
            }
            let (builds, _) = memo::work();
            assert_eq!(builds - before.0, 6, "each array built once");
            // The retired ones are walked for good, and still right.
            for round in 5..8 {
                check(0, round);
                check(1, round);
            }
            assert_eq!(memo::work().0, builds, "a retired array is not rebuilt");
            // Twenty registrations overflow the sixteen entries the memo keeps.
            for n in 6..20 {
                check(n, 0);
            }
            check(0, 9);
            check(19, 9);
        }

        /// #4287: a slice's range read holds what `collect_values()[range]`
        /// holds, for ranges at the head, the tail, the middle, one element
        /// wide and empty, while the array is walked and once it is indexed;
        /// it reads from the index once there is one, and never builds one.
        #[test]
        fn cursors_in_range_agrees_with_the_collected_slice_4287() {
            use crate::jq::eval_generic::to_owned_all;
            use crate::jq::JqSemantics;
            let n = WIDE_ELEMENTS * 2;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let collected = elements.collect_values();
            let owned = |values: &[_]| to_owned_all::<JqSemantics, _>(values).unwrap();
            let ranges = [0..n, 0..1, 0..8, n - 8..n, n - 1..n, 40..48, 5..5, n..n];
            let check = |phase: &str| {
                for range in ranges.clone() {
                    assert_eq!(
                        owned(
                            &cursors_in_range(&elements, range.clone())
                                .iter()
                                .map(DocumentCursor::value)
                                .collect::<Vec<_>>()
                        ),
                        owned(&collected[range.clone()]),
                        "{phase}: {range:?}"
                    );
                }
            };
            let before = memo::work();
            check("walked");
            assert_eq!(memo::work(), before, "a range read builds nothing");
            // Three length lookups build the index (the length the slice reads).
            for _ in 0..3 {
                assert_eq!(len_checked_memoized(&elements).ok(), Some(n));
            }
            let (builds, hits) = memo::work();
            assert_eq!(builds - before.0, 1);
            check("indexed");
            let (builds_after, hits_after) = memo::work();
            assert_eq!(builds_after, builds, "a range read builds nothing");
            // One hit per non-empty range: the walk is gone.
            let read = ranges.iter().filter(|r| !r.is_empty()).count();
            assert_eq!(hits_after - hits, read, "every range came from the index");
        }

        /// #4287: a range of an array the memo has registered but not indexed,
        /// or of a list it holds no entry for, is walked: the memo answers a
        /// range only from an index, and builds nothing.
        #[test]
        fn a_range_without_an_index_is_walked_and_builds_nothing_4287() {
            use crate::jq::eval_generic::to_owned_all;
            use crate::jq::JqSemantics;
            let n = WIDE_ELEMENTS * 2;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let collected = elements.collect_values();
            let owned = |values: &[_]| to_owned_all::<JqSemantics, _>(values).unwrap();
            let values_of = |cursors: Vec<_>| {
                cursors
                    .iter()
                    .map(DocumentCursor::value)
                    .collect::<Vec<_>>()
            };
            // One length lookup registers the array; it is not yet indexed.
            assert_eq!(len_checked_memoized(&elements).ok(), Some(n));
            let work = memo::work();
            assert_eq!(
                owned(&values_of(cursors_in_range(&elements, 3..9))),
                owned(&collected[3..9])
            );
            // The tail has another head than the registered array.
            let (_, rest) = elements.uncons().expect("a first element");
            assert_eq!(
                owned(&values_of(cursors_in_range(&rest, 0..4))),
                owned(&collected[1..5])
            );
            assert_eq!(memo::work(), work, "neither range built or hit an index");
        }

        /// #4287: a slice's single walk registers a wide array as a length walk
        /// does, so the third slice of one array builds its index and every
        /// later one reads from it; the answers never change.
        #[test]
        fn slices_build_the_index_on_the_third_and_read_from_it_after_4287() {
            use crate::jq::eval_generic::to_owned_all;
            use crate::jq::slice::SliceBounds;
            use crate::jq::JqSemantics;
            let n = WIDE_ELEMENTS * 2;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let collected = elements.collect_values();
            let before = memo::work();
            let mut slices = 0;
            for round in 0..6 {
                for (start, end, window) in [
                    (Some(40), Some(48), Some(40..48)),
                    (Some(-3), None, None),
                    (None, Some(-120), None),
                    (Some(5), Some(2), Some(5..5)),
                ] {
                    let bounds = SliceBounds::from_literals(start, end);
                    let (cursors, range) =
                        slice_cursors(&elements, window, |len| bounds.resolve(len)).unwrap();
                    let values: Vec<_> = cursors[range].iter().map(DocumentCursor::value).collect();
                    let values = &values[..];
                    assert_eq!(
                        to_owned_all::<JqSemantics, _>(values).unwrap(),
                        to_owned_all::<JqSemantics, _>(&collected[bounds.resolve(n)]).unwrap(),
                        "round {round}: {start:?}:{end:?}"
                    );
                    slices += 1;
                    let (builds, _) = memo::work();
                    assert_eq!(
                        builds - before.0,
                        usize::from(slices >= 3),
                        "slice {slices}"
                    );
                }
            }
            assert!(
                memo::work().1 - before.1 >= 15,
                "the later slices read the index"
            );
        }

        #[test]
        fn a_partly_consumed_list_is_not_answered_from_the_whole_arrays_index_4035() {
            let doc = wide_array(WIDE_ELEMENTS * 2);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            for _ in 0..3 {
                assert!(len_checked_memoized(&elements).is_ok());
            }
            let (_, rest) = elements.uncons().expect("a first element");
            // The tail has one element fewer, whatever the whole array's
            // index says, round after round.
            let walked = rest.len_checked().map_err(|e| format!("{e:?}"));
            for round in 0..4 {
                assert_eq!(
                    len_checked_memoized(&rest).map_err(|e| format!("{e:?}")),
                    walked,
                    "round {round}"
                );
            }
        }

        /// Every element read of `order` over `elements` through the memo, in
        /// one scope, against the walk; returns the elements the prefixes
        /// recorded.
        fn element_loop<E: DocumentElements>(
            elements: &E,
            token: usize,
            order: impl Iterator<Item = usize>,
        ) -> usize {
            let _scope = memo::enter(token);
            let before = recorded();
            for k in order {
                assert_eq!(
                    shown(get_cursor_memoized(elements, k)),
                    shown(elements.get_cursor(k)),
                    "element {k}"
                );
            }
            recorded() - before
        }

        #[test]
        fn an_element_read_loop_walks_each_element_once_in_either_order_4162() {
            let n = 300;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let elements = root.value().as_array().expect("an array document");
            let token = root.document_token();
            // Past the end on both sides of the loop, too.
            let ascending = element_loop(&elements, token, (0..n).chain([n, n + 7]));
            let descending = element_loop(&elements, token, (0..n).rev().chain([n, n + 7]));
            // Ascending: below WIDE_ELEMENTS nothing is registered, the first
            // wide read registers, the second walks, the third records up to
            // itself, and each later read extends by one: every element at
            // most once.
            assert!(ascending > 0 && ascending <= n, "ascending {ascending}");
            // Descending: the first read registers, the second walks, the
            // third records the array up to itself, every later read is a hit,
            // and the reads past the end record the rest on their way there.
            assert_eq!(descending, n, "descending");
        }

        #[test]
        fn a_yaml_sequence_resumes_its_walk_where_it_stopped_4162() {
            // Block items whose value starts on the next line (the list stands
            // at the `-` wrapper, the element is its child), nested and flow
            // sequences, nulls, block scalars and comments: the frontier must
            // rebuild the list the walk left, not the element it resolved to.
            let items = [
                "- a\n",
                "-\n  k: 1\n  j: 2\n",
                "- [1, 2]\n",
                "- - x\n  - y\n",
                "-\n",
                "- |\n  text\n",
                "- # note\n  m: 3\n",
                "- {f: 1}\n",
            ];
            let yaml: String = (0..150).map(|i| items[i % items.len()]).collect();
            let index = crate::yaml::YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
            let root = index.root(yaml.as_bytes());
            let elements = root
                .first_child()
                .expect("document content")
                .value()
                .as_array()
                .expect("a sequence");
            assert_eq!(elements.len(), 150);
            let token = root.document_token();
            let ascending = element_loop(&elements, token, (0..152).chain([3, 99]));
            let descending = element_loop(&elements, token, (0..152).rev());
            let strided = element_loop(&elements, token, (0..150).step_by(7).rev());
            assert!(ascending > 0 && ascending <= 150, "ascending {ascending}");
            assert!(
                descending > 0 && descending <= 150,
                "descending {descending}"
            );
            assert!(strided > 0 && strided <= 150, "strided {strided}");
        }

        #[test]
        fn an_array_read_twice_records_nothing_and_thrice_records_once_4162() {
            let doc = wide_array(WIDE_ELEMENTS * 4);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let k = WIDE_ELEMENTS + 36;
            let (before, work) = (recorded(), memo::work());
            assert_eq!(
                shown(get_cursor_memoized(&elements, k)),
                shown(elements.get_cursor(k))
            );
            assert_eq!((recorded(), memo::work()), (before, work), "read once");
            assert_eq!(
                shown(get_cursor_memoized(&elements, k)),
                shown(elements.get_cursor(k))
            );
            assert_eq!((recorded(), memo::work()), (before, work), "read twice");
            assert_eq!(
                shown(get_cursor_memoized(&elements, k)),
                shown(elements.get_cursor(k))
            );
            assert_eq!(recorded() - before, k + 1, "the third read records");
            assert_eq!(memo::work().0, work.0, "and builds no index");
            // A fourth read inside the prefix walks nothing and is a hit.
            let hits = memo::work().1;
            assert_eq!(
                shown(get_cursor_memoized(&elements, 5)),
                shown(elements.get_cursor(5))
            );
            assert_eq!(recorded() - before, k + 1);
            assert_eq!(memo::work().1 - hits, 1);
        }

        #[test]
        fn a_short_read_of_an_unregistered_array_never_registers_it_4162() {
            let doc = wide_array(WIDE_ELEMENTS * 4);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let (before, work) = (recorded(), memo::work());
            for round in 0..3 {
                for k in 0..WIDE_ELEMENTS {
                    assert_eq!(
                        shown(get_cursor_memoized(&elements, k)),
                        shown(elements.get_cursor(k)),
                        "element {k} round {round}"
                    );
                }
            }
            assert_eq!((recorded(), memo::work()), (before, work));
        }

        /// The value route reads the length before every element: it must stay
        /// on #4035's rule (build on the third length lookup) and never record.
        #[test]
        fn a_length_lookup_before_each_element_read_never_starts_a_prefix_4162() {
            let doc = wide_array(WIDE_ELEMENTS * 4);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let (before, work) = (recorded(), memo::work());
            for round in 0..6 {
                assert_eq!(
                    len_checked_memoized(&elements).map_err(|e| format!("{e:?}")),
                    Ok(WIDE_ELEMENTS * 4)
                );
                let k = 200 - round;
                assert_eq!(
                    shown(get_cursor_memoized(&elements, k)),
                    shown(elements.get_cursor(k)),
                    "round {round}"
                );
            }
            assert_eq!(recorded(), before, "nothing recorded");
            assert_eq!(
                memo::work().0 - work.0,
                1,
                "built once, on the third lookup"
            );
        }

        #[test]
        fn a_length_lookup_hands_a_prefix_back_to_the_index_4162() {
            let doc = wide_array(WIDE_ELEMENTS * 4);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let work = memo::work();
            for k in [200, 150, 100] {
                assert_eq!(
                    shown(get_cursor_memoized(&elements, k)),
                    shown(elements.get_cursor(k))
                );
            }
            // Three length lookups: the first hands the prefix back, the third
            // builds; every one answers the walk's length.
            for _ in 0..3 {
                assert_eq!(
                    len_checked_memoized(&elements).map_err(|e| format!("{e:?}")),
                    Ok(WIDE_ELEMENTS * 4)
                );
            }
            assert_eq!(memo::work().0 - work.0, 1);
            let recorded_before = recorded();
            for k in [250, 3, WIDE_ELEMENTS * 4] {
                assert_eq!(
                    shown(get_cursor_memoized(&elements, k)),
                    shown(elements.get_cursor(k))
                );
            }
            assert_eq!(recorded(), recorded_before, "the index answers");
        }

        /// One length lookup ahead of a loop of element reads (`.[-1]`, then
        /// `.[$i]` in a path context) must not leave the loop walking.
        #[test]
        fn an_element_loop_after_one_length_lookup_still_records_4162() {
            let n = WIDE_ELEMENTS * 4;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            assert!(len_checked_memoized(&elements).is_ok());
            let before = recorded();
            for k in (0..n).rev() {
                assert_eq!(
                    shown(get_cursor_memoized(&elements, k)),
                    shown(elements.get_cursor(k)),
                    "element {k}"
                );
            }
            // Three walks (two ahead of the one lookup), then the fourth
            // records up to itself and every later read is a hit.
            assert_eq!(recorded() - before, n - 3);
        }

        /// A read far past the end of a prefixed array records to the end of
        /// the array and no further (#8354 dropped the cap that sent a read
        /// past `MAX_INDEXED_ELEMENTS` to the walk: a prefix past the cap
        /// samples), and the prefix then answers every read, near or far.
        #[test]
        fn a_far_read_records_to_the_end_and_the_prefix_answers_after_4162() {
            let n = WIDE_ELEMENTS * 4;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            for _ in 0..3 {
                assert!(get_cursor_memoized(&elements, 100).is_some());
            }
            let before = recorded();
            assert!(get_cursor_memoized(&elements, MAX_INDEXED_ELEMENTS).is_none());
            assert_eq!(recorded() - before, n - 101, "the rest of the array, once");
            let (before, hits) = (recorded(), memo::work().1);
            for k in [100, 50, 0, n - 1] {
                assert_eq!(
                    shown(get_cursor_memoized(&elements, k)),
                    shown(elements.get_cursor(k))
                );
            }
            assert!(get_cursor_memoized(&elements, MAX_INDEXED_ELEMENTS + 5).is_none());
            assert_eq!(recorded(), before);
            assert_eq!(memo::work().1 - hits, 5, "the prefix answers them all");
        }

        /// Review of #4162: a wide-index read past the end of a short array
        /// proves nothing about its width, so it must not register the array
        /// (which would let the length route index a small array and take a
        /// slot).
        #[test]
        fn a_read_past_the_end_of_a_short_array_never_registers_it_4162() {
            let doc = wide_array(10);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let (before, work) = (recorded(), memo::work());
            for _ in 0..4 {
                assert!(get_cursor_memoized(&elements, WIDE_ELEMENTS + 36).is_none());
                assert_eq!(
                    len_checked_memoized(&elements).map_err(|e| format!("{e:?}")),
                    Ok(10)
                );
            }
            assert_eq!((recorded(), memo::work()), (before, work));
        }

        /// Review of #4162: a prefix is charged for what it recorded, not for
        /// the index read, so a read far past the end of a short array does
        /// not retire the other arrays' indexes.
        #[test]
        fn a_far_read_past_the_end_retires_no_other_index_4162() {
            let a = wide_array(WIDE_ELEMENTS * 2);
            let b = wide_array(WIDE_ELEMENTS + 3);
            let doc = format!("[{a},{b}]");
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            let builds = memo::work().0;
            for _ in 0..3 {
                assert!(len_checked_memoized(&arrays[0]).is_ok());
            }
            assert_eq!(memo::work().0 - builds, 1, "array a is indexed");
            for _ in 0..3 {
                assert!(get_cursor_memoized(&arrays[1], WIDE_ELEMENTS + 1).is_some());
            }
            assert!(get_cursor_memoized(&arrays[1], MAX_INDEXED_ELEMENTS - 1).is_none());
            // a's index still answers its length: a retired one would walk.
            let hits = memo::work().1;
            assert_eq!(
                len_checked_memoized(&arrays[0]).map_err(|e| format!("{e:?}")),
                Ok(WIDE_ELEMENTS * 2)
            );
            assert_eq!(memo::work().1 - hits, 1);
        }

        #[test]
        fn more_prefixes_than_slots_retire_the_oldest_and_stay_right_4162() {
            let inner = wide_array(WIDE_ELEMENTS + 3);
            let doc = format!("[{}]", vec![inner; 8].join(","));
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            let read = |n: usize, k: usize| {
                assert_eq!(
                    shown(get_cursor_memoized(&arrays[n], k)),
                    shown(arrays[n].get_cursor(k)),
                    "array {n} element {k}"
                );
            };
            // Eight prefixes against four slots.
            for n in 0..8 {
                for k in [WIDE_ELEMENTS + 2, WIDE_ELEMENTS, 1] {
                    read(n, k);
                }
            }
            // The retired walk for good and record nothing; the newest are
            // still answered from their prefixes.
            let before = recorded();
            for k in [WIDE_ELEMENTS + 1, 0] {
                read(0, k);
                read(1, k);
            }
            assert_eq!(recorded(), before, "a retired prefix is not restarted");
            let hits = memo::work().1;
            read(7, WIDE_ELEMENTS + 1);
            assert_eq!(memo::work().1 - hits, 1);
            // A retired prefix leaves the length route open (review of #4162):
            // three length lookups index the array, as they would have before
            // element reads ever touched it.
            let builds = memo::work().0;
            for _ in 0..3 {
                assert_eq!(
                    len_checked_memoized(&arrays[0]).map_err(|e| format!("{e:?}")),
                    Ok(WIDE_ELEMENTS + 3)
                );
            }
            assert_eq!(memo::work().0 - builds, 1);
            read(0, WIDE_ELEMENTS + 2);
        }

        /// An exhausted list has no head to look up: an element read of an
        /// empty array, while another array is registered, walks.
        #[test]
        fn an_empty_array_read_walks_while_another_is_registered_4162() {
            let doc = format!("[{},[]]", wide_array(WIDE_ELEMENTS + 3));
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            assert!(get_cursor_memoized(&arrays[0], WIDE_ELEMENTS + 1).is_some());
            let (before, work) = (recorded(), memo::work());
            for _ in 0..3 {
                assert!(get_cursor_memoized(&arrays[1], WIDE_ELEMENTS + 1).is_none());
            }
            assert_eq!((recorded(), memo::work()), (before, work));
        }

        /// A list of another document than the open scope's walks, records
        /// nothing, and leaves the scope's own entries answering.
        #[test]
        fn a_read_of_another_document_walks_and_records_nothing_4162() {
            let doc = wide_array(WIDE_ELEMENTS + 3);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let other = JsonIndex::build(doc.as_bytes());
            let other_root = other.root(doc.as_bytes());
            assert_ne!(root.document_token(), other_root.document_token());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let foreign = other_root.value().as_array().expect("an array document");
            let k = WIDE_ELEMENTS + 1;
            assert!(get_cursor_memoized(&elements, k).is_some());
            let (before, work) = (recorded(), memo::work());
            for _ in 0..3 {
                assert_eq!(
                    shown(get_cursor_memoized(&foreign, k)),
                    shown(foreign.get_cursor(k))
                );
            }
            assert_eq!((recorded(), memo::work()), (before, work));
            // The scope's array still counts its reads: two more start a prefix.
            for _ in 0..2 {
                assert!(get_cursor_memoized(&elements, k).is_some());
            }
            assert_eq!(recorded() - before, k + 1);
        }

        /// With no scope open there is nowhere to register: wide reads walk
        /// every time and never record.
        #[test]
        fn wide_reads_outside_a_scope_walk_and_record_nothing_4162() {
            let doc = wide_array(WIDE_ELEMENTS + 3);
            with_root_array(&doc, |elements| {
                let k = WIDE_ELEMENTS + 1;
                let (before, work) = (recorded(), memo::work());
                for _ in 0..4 {
                    assert_eq!(
                        shown(get_cursor_memoized(elements, k)),
                        shown(elements.get_cursor(k))
                    );
                }
                assert_eq!((recorded(), memo::work()), (before, work));
            });
        }

        /// An array whose entry was dropped for a newer one keeps its filter
        /// bit: its next wide read probes, finds no entry, and registers it
        /// afresh, so two more reads start its prefix.
        #[test]
        fn an_evicted_array_registers_again_on_its_next_wide_read_4162() {
            let inner = wide_array(WIDE_ELEMENTS + 3);
            let doc = format!("[{}]", vec![inner; 17].join(","));
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            let k = WIDE_ELEMENTS + 1;
            for array in &arrays {
                assert!(get_cursor_memoized(array, k).is_some());
            }
            let before = recorded();
            // Two reads of the evicted first array: a fresh entry would have
            // started its prefix on the second.
            for _ in 0..2 {
                assert_eq!(
                    shown(get_cursor_memoized(&arrays[0], k)),
                    shown(arrays[0].get_cursor(k))
                );
            }
            assert_eq!(recorded(), before, "re-registered, not resumed");
            assert!(get_cursor_memoized(&arrays[0], k).is_some());
            assert_eq!(recorded() - before, k + 1, "the third read records");
        }

        /// The value route's read of element `k` of `elements`: a length
        /// lookup, then the element (what `.[$i]` does).
        fn value_read<E: DocumentElements>(elements: &E, k: usize) -> Option<usize> {
            let len = len_checked_memoized(elements).expect("a well-formed array");
            assert!(k < len);
            shown(get_cursor_memoized(elements, k))
        }

        /// #8354: past the cap, a loop of value-route reads (a length lookup
        /// and an element each, `[.[length - 1 - range(0; length)]]`) walked
        /// the whole array for every read, about n^2 / 2 element steps in all;
        /// a sampled index answers the loop in a few walks of the array, in
        /// any order.
        #[test]
        fn value_reads_past_the_cap_walk_the_array_a_bounded_number_of_times_8354() {
            let _cap = lower_cap(40);
            let n = 1000;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let elements = root.value().as_array().expect("an array document");
            let expected: Vec<_> = (0..n).map(|k| shown(elements.get_cursor(k))).collect();
            let builds = memo::work().0;
            let orders: [(&str, Vec<usize>); 4] = [
                ("descending", (0..n).rev().collect()),
                ("ascending", (0..n).collect()),
                ("strided", (0..n).step_by(7).rev().collect()),
                ("again", (0..n).rev().collect()),
            ];
            for (name, order) in orders {
                let before = walked();
                for k in order {
                    assert_eq!(value_read(&elements, k), expected[k], "{name} {k}");
                }
                // The first loop walks the array for its first two lookups,
                // their two element reads and the build; every loop then
                // walks each block of the sample at most once.
                let steps = walked() - before;
                assert!(
                    steps <= 6 * n,
                    "{name}: {steps} element steps for {n} reads"
                );
            }
            assert_eq!(memo::work().0 - builds, 1, "one index");
        }

        /// #8354: the path route's element reads (no length lookup) past the
        /// cap walked from the array's head each time once the prefix stopped
        /// recording at the cap; a prefix past it samples, so the loop is
        /// linear in either order.
        #[test]
        fn element_reads_past_the_cap_walk_the_array_a_bounded_number_of_times_8354() {
            let _cap = lower_cap(40);
            let n = 1000;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let elements = root.value().as_array().expect("an array document");
            let token = root.document_token();
            for (name, order) in [
                ("descending", (0..n).rev().collect::<Vec<_>>()),
                ("ascending", (0..n).collect()),
                ("strided", (0..n).step_by(7).rev().collect()),
            ] {
                let before = walked();
                element_loop(&elements, token, order.into_iter().chain([n, n + 7]));
                let steps = walked() - before;
                assert!(
                    steps <= 6 * n,
                    "{name}: {steps} element steps for {n} reads"
                );
            }
        }

        /// #8354: a sample is a list's head id, not its element's, so a YAML
        /// sequence whose items are `-` wrappers resolved to their values reads
        /// the same past the cap as the walk, on both routes.
        #[test]
        fn a_yaml_sequence_past_the_cap_reads_as_the_walk_8354() {
            let _cap = lower_cap(10);
            let items = [
                "- a\n",
                "-\n  k: 1\n  j: 2\n",
                "- [1, 2]\n",
                "- - x\n  - y\n",
                "-\n",
                "- |\n  text\n",
                "- # note\n  m: 3\n",
                "- {f: 1}\n",
            ];
            let n = 150;
            let yaml: String = (0..n).map(|i| items[i % items.len()]).collect();
            let index = crate::yaml::YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
            let root = index.root(yaml.as_bytes());
            let elements = root
                .first_child()
                .expect("document content")
                .value()
                .as_array()
                .expect("a sequence");
            let token = root.document_token();
            element_loop(&elements, token, (0..n + 2).rev());
            element_loop(&elements, token, (0..n + 2).chain([3, 99]));
            element_loop(&elements, token, (0..n).step_by(7).rev());
            let _scope = memo::enter(token);
            let builds = memo::work().0;
            for k in (0..n).rev().chain(0..n).chain((0..n).step_by(11)) {
                assert_eq!(
                    value_read(&elements, k),
                    shown(elements.get_cursor(k)),
                    "{k}"
                );
            }
            assert_eq!(memo::work().0 - builds, 1, "one index");
        }

        /// #8354: an index or prefix past the cap holds no more than the cap's
        /// ids, so the memo's budget still bounds what it keeps.
        #[test]
        fn a_sample_holds_no_more_ids_than_the_cap_8354() {
            let _cap = lower_cap(40);
            let n = 1000;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let elements = root.value().as_array().expect("an array document");
            let mut prefix = ElementPrefix::new(elements.head_id().expect("a head").0);
            for k in 0..n {
                assert!(matches!(prefix.get(&elements, k), Some(Element::Found(_))));
                assert!(prefix.held() <= 40, "{} ids at element {k}", prefix.held());
            }
            assert!(matches!(prefix.get(&elements, n), Some(Element::Past)));
            assert_eq!(prefix.len(), n);
            let index = ElementIndex::build(&elements, n).expect("indexes");
            assert_eq!((index.len(), index.held()), (n, 32));
            assert_eq!(
                Positions::shift_for(MAX_INDEXED_ELEMENTS, MAX_INDEXED_ELEMENTS),
                0
            );
            assert_eq!(
                Positions::shift_for(MAX_INDEXED_ELEMENTS + 1, MAX_INDEXED_ELEMENTS),
                1
            );
            assert_eq!(Positions::shift_for(3_000_000, MAX_INDEXED_ELEMENTS), 1);
            assert_eq!(Positions::shift_for(16_000_000, MAX_INDEXED_ELEMENTS), 3);
        }

        /// Review of #8354: a prefix's last block is partial, and a read
        /// inside it cached only the ids the prefix held then; a read past the
        /// prefix extended the block, and a re-read of a newly recorded element
        /// in it indexed past the cached ids (a panic). Every cap whose stride
        /// leaves the last block partial, and every order of re-reads.
        #[test]
        fn a_partial_block_reread_after_an_extension_reads_as_the_walk_8354() {
            let n = 1000;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let elements = root.value().as_array().expect("an array document");
            let head = elements.head_id().expect("a head").0;
            let reads: [&[usize]; 3] = [
                &[100, 97, 105, 103],
                &[500, 499, 501, 501, 502, 503, 503],
                &[64, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 65, 71],
            ];
            for cap in 1..=41 {
                let _cap = lower_cap(cap);
                for order in reads {
                    let mut prefix = ElementPrefix::new(head);
                    for &k in order {
                        let found = match prefix.get(&elements, k) {
                            Some(Element::Found(c)) => Some(c.node_id()),
                            Some(Element::Past) => None,
                            None => shown(elements.get_cursor(k)),
                        };
                        assert_eq!(
                            found,
                            shown(elements.get_cursor(k)),
                            "cap {cap} {order:?} {k}"
                        );
                    }
                }
            }
        }

        /// Review of #8354: a sample is charged the ids it holds, never more
        /// than the cap, and the room it has allocated stays within the cap and
        /// within twice what it holds (plus a first allocation), however the
        /// prefix or the index grew: a sample that kept the room its
        /// every-element ids grew to held twice the cap.
        #[test]
        fn a_sample_is_charged_for_the_memory_it_holds_8354() {
            let n = 5000;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let elements = root.value().as_array().expect("an array document");
            let head = elements.head_id().expect("a head").0;
            for cap in [1, 5, 40, 64, 333, 1000] {
                let _cap = lower_cap(cap);
                let mut prefix = ElementPrefix::new(head);
                for k in (0..n).chain((0..n).rev()) {
                    assert!(matches!(prefix.get(&elements, k), Some(Element::Found(_))));
                    let at = &prefix.at;
                    assert!(
                        at.ids.capacity() <= cap,
                        "cap {cap} k {k}: {}",
                        at.ids.capacity()
                    );
                    assert!(
                        at.ids.capacity() <= 2 * at.ids.len() + 64,
                        "cap {cap} k {k}: {} for {}",
                        at.ids.capacity(),
                        at.ids.len()
                    );
                    assert_eq!(prefix.held(), at.ids.len(), "cap {cap} k {k}");
                    assert!(prefix.held() <= cap, "cap {cap} k {k}");
                    let block = at.sample.as_ref().map_or(0, |s| s.block_ids.capacity());
                    assert!(block <= 1 << at.shift(), "cap {cap} k {k}");
                }
                for hint in [0, cap, n] {
                    let index = ElementIndex::build_within(&elements, hint, cap).expect("indexes");
                    assert!(index.at.ids.capacity() <= cap, "cap {cap} hint {hint}");
                    assert_eq!(index.held(), index.at.ids.len(), "cap {cap} hint {hint}");
                    assert!(index.held() <= cap, "cap {cap} hint {hint}");
                }
            }
        }

        /// Review of #8354: the block cache against every mutation of a sample
        /// (an extension through `record`, a coarsening, a refill after a read
        /// elsewhere), by pseudo-random reads that wander around the prefix's
        /// frontier, jump back, and run past the end, through the memo and
        /// straight on a prefix and an index, at caps small enough to coarsen
        /// many times.
        #[test]
        fn wandering_reads_of_a_sample_read_as_the_walk_8354() {
            let n = 700;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let elements = root.value().as_array().expect("an array document");
            let head = elements.head_id().expect("a head").0;
            let walked: Vec<_> = (0..n + 5).map(|k| shown(elements.get_cursor(k))).collect();
            for cap in (1..=9).chain([16, 40, 333]) {
                let _cap = lower_cap(cap);
                let mut seed = 0x9E37_79B9_u64 ^ cap as u64;
                let mut next = |m: usize| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    (seed >> 33) as usize % m
                };
                let mut prefix = ElementPrefix::new(head);
                let mut built = ElementIndex::build_within(&elements, 0, cap).expect("indexes");
                let mut at = 0usize;
                for step in 0..3000 {
                    at = match next(10) {
                        0 => next(n + 5),
                        1..=3 => (at + next(4)).min(n + 4),
                        4..=5 => at.saturating_sub(next(3)),
                        _ => at,
                    };
                    let want = walked[at];
                    let from_prefix = match prefix.get(&elements, at) {
                        Some(Element::Found(c)) => Some(c.node_id()),
                        Some(Element::Past) => None,
                        None => panic!("cap {cap} step {step}: the prefix sent {at} to the walk"),
                    };
                    assert_eq!(
                        from_prefix, want,
                        "prefix, cap {cap} step {step} element {at}"
                    );
                    let from_index = match built.get(&elements, at) {
                        Some(Element::Found(c)) => Some(c.node_id()),
                        Some(Element::Past) => None,
                        None => panic!("cap {cap} step {step}: the index sent {at} to the walk"),
                    };
                    assert_eq!(
                        from_index, want,
                        "index, cap {cap} step {step} element {at}"
                    );
                    assert!(prefix.at.ids.len() <= cap && built.at.ids.len() <= cap);
                }
            }
        }

        /// Review of #8354: an ascending loop of path-context reads extends the
        /// prefix by one element a read, and reserving room for that one
        /// element each time reallocated the ids on every read (20,000 for
        /// 20,000 reads), which copies on a platform that cannot grow in place.
        /// The ids grow geometrically instead.
        #[test]
        fn an_ascending_prefix_loop_grows_its_ids_geometrically_8354() {
            let n = 20_000;
            let doc = wide_array(n);
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let elements = root.value().as_array().expect("an array document");
            let mut prefix = ElementPrefix::new(elements.head_id().expect("a head").0);
            let (mut changes, mut room) = (0, prefix.at.ids.capacity());
            for k in 0..n {
                assert!(matches!(prefix.get(&elements, k), Some(Element::Found(_))));
                if prefix.at.ids.capacity() != room {
                    changes += 1;
                    room = prefix.at.ids.capacity();
                }
            }
            assert!(changes <= 12, "{changes} reallocations for {n} reads");
        }

        /// Review of #8354: a prefix is charged the ids it holds, not the room
        /// it grew, which reached the whole budget for an array of more than
        /// half the cap and retired every other index for good.
        #[test]
        fn a_prefix_is_charged_what_it_holds_and_retires_no_index_that_fits_8354() {
            let _cap = lower_cap(16_384);
            let a = wide_array(3000);
            let b = wide_array(9000);
            let doc = format!("[{a},{b}]");
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            let builds = memo::work().0;
            for _ in 0..3 {
                assert!(len_checked_memoized(&arrays[0]).is_ok());
            }
            assert_eq!(memo::work().0 - builds, 1, "array a is indexed");
            for _ in 0..3 {
                assert_eq!(
                    shown(get_cursor_memoized(&arrays[1], 8999)),
                    shown(arrays[1].get_cursor(8999))
                );
            }
            let hits = memo::work().1;
            assert_eq!(
                len_checked_memoized(&arrays[0]).map_err(|e| format!("{e:?}")),
                Ok(3000)
            );
            assert_eq!(memo::work().1 - hits, 1, "a's index still answers");
        }

        /// #8373: two arrays past the cap, read in alternation, coarsen to
        /// share the budget instead of retiring the older one to walk for good.
        /// At `lower_cap(40)`, 2,000 interleaved reads of two 1,000-element
        /// arrays previously walked 1,505,509 steps (vs ~6,000 for one array).
        #[test]
        fn two_arrays_past_the_cap_read_in_alternation_walk_linear_steps_8373() {
            let _cap = lower_cap(40);
            let n = 1000;
            let doc = format!("[{},{}]", wide_array(n), wide_array(n));
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            let expected: Vec<Vec<_>> = arrays
                .iter()
                .map(|a| (0..n).map(|k| shown(a.get_cursor(k))).collect())
                .collect();

            // Measure one array alone first so we pin both single-array
            // unchanged resolution and two-array linear scaling against it.
            let single_steps = {
                let _scope = memo::enter(root.document_token());
                let before = walked();
                for k in (0..n).rev() {
                    assert_eq!(value_read(&arrays[0], k), expected[0][k]);
                }
                assert_eq!(
                    memo::budget_state(),
                    (1, 32),
                    "single array keeps its full shift=5, 32-id resolution"
                );
                walked() - before
            };

            let _scope = memo::enter(root.document_token());
            let builds = memo::work().0;
            for (name, order) in [
                ("descending", (0..n).rev().collect::<Vec<_>>()),
                ("ascending", (0..n).collect()),
                ("strided", (0..n).step_by(7).rev().collect()),
            ] {
                let before = walked();
                for k in order {
                    assert_eq!(value_read(&arrays[0], k), expected[0][k], "{name} a[{k}]");
                    assert_eq!(value_read(&arrays[1], k), expected[1][k], "{name} b[{k}]");
                }
                let steps = walked() - before;
                assert!(
                    steps <= 2 * single_steps + n,
                    "{name}: {steps} steps for 2*{n} reads (single={single_steps})"
                );
            }
            assert_eq!(memo::work().0 - builds, 2, "both arrays built once");
            let (active, held) = memo::budget_state();
            assert_eq!(active, 2, "neither array retired");
            assert!(held <= 40, "held {held} exceeds budget 40");

            // Out-of-bounds and slice reads on both coarsened indexes agree
            // with the walk.
            for (i, a) in arrays.iter().enumerate() {
                assert_eq!(get_cursor_memoized(a, n).map(|c| c.node_id()), None);
                let slice: Vec<_> = cursors_in_range(a, 17..45)
                    .iter()
                    .map(|c| Some(c.node_id()))
                    .collect();
                assert_eq!(slice, expected[i][17..45], "slice of array {i}");
            }
        }

        /// #8373: two arrays below the cap whose combined exact indexes exceed
        /// it (like two 1.2M-element arrays at 2^21) coarsen into sampled
        /// indexes instead of retiring the older one. Covers both one-sided
        /// coarsening (600 + 600 at cap 1000) and coarsening an already-built
        /// exact index (900 + 900 at cap 1000, and cap == len at cap 100).
        #[test]
        fn two_arrays_below_cap_summing_over_budget_coarsen_not_retire_8373() {
            for (cap, n) in [(1000, 600), (1000, 900), (100, 100)] {
                let _cap = lower_cap(cap);
                let doc = format!("[{},{}]", wide_array(n), wide_array(n));
                let index = JsonIndex::build(doc.as_bytes());
                let root = index.root(doc.as_bytes());
                let _scope = memo::enter(root.document_token());
                let outer = root.value().as_array().expect("an array document");
                let arrays: Vec<_> = outer
                    .collect_values()
                    .iter()
                    .map(|v| v.as_array().expect("an inner array"))
                    .collect();
                let expected: Vec<Vec<_>> = arrays
                    .iter()
                    .map(|a| (0..n).map(|k| shown(a.get_cursor(k))).collect())
                    .collect();

                let builds = memo::work().0;
                let before = walked();
                for k in (0..n).rev() {
                    assert_eq!(
                        value_read(&arrays[0], k),
                        expected[0][k],
                        "cap {cap} n {n} a[{k}]"
                    );
                    assert_eq!(
                        value_read(&arrays[1], k),
                        expected[1][k],
                        "cap {cap} n {n} b[{k}]"
                    );
                }
                let steps = walked() - before;
                assert_eq!(
                    memo::work().0 - builds,
                    2,
                    "cap {cap} n {n}: both built once"
                );
                let (active, held) = memo::budget_state();
                assert_eq!(active, 2, "cap {cap} n {n}: neither retired");
                assert!(held <= cap, "cap {cap} n {n}: held {held} > cap");
                assert!(
                    steps <= 16 * n,
                    "cap {cap} n {n}: {steps} steps for 2*{n} reads"
                );
            }
        }

        /// #8373: coarsening an exact YAML sequence index from another sequence
        /// in the same document must rebuild the older sequence's `-` wrapper
        /// head ids, not its resolved element ids.
        #[test]
        fn two_yaml_sequences_coarsen_exact_to_sampled_in_alternation_8373() {
            let _cap = lower_cap(200);
            let items = [
                "  - a\n",
                "  -\n    k: 1\n    j: 2\n",
                "  - [1, 2]\n",
                "  - |\n    text\n",
                "  - # note\n    m: 3\n",
            ];
            let n = 180;
            let seq: String = (0..n).map(|i| items[i % items.len()]).collect();
            let yaml = format!("a:\n{seq}b:\n{seq}");
            let index = crate::yaml::YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
            let root = index.root(yaml.as_bytes());
            let map = root
                .first_child()
                .expect("document content")
                .value()
                .as_object()
                .expect("a mapping");
            let a = map.find("a").expect("a").as_array().expect("sequence a");
            let b = map.find("b").expect("b").as_array().expect("sequence b");
            let expected_a: Vec<_> = (0..n).map(|k| shown(a.get_cursor(k))).collect();
            let expected_b: Vec<_> = (0..n).map(|k| shown(b.get_cursor(k))).collect();

            let _scope = memo::enter(root.document_token());
            let builds = memo::work().0;
            for k in (0..n).rev().chain((0..n).step_by(5)) {
                assert_eq!(value_read(&a, k), expected_a[k], "a[{k}]");
                assert_eq!(value_read(&b, k), expected_b[k], "b[{k}]");
            }
            assert_eq!(memo::work().0 - builds, 2);
            let (active, held) = memo::budget_state();
            assert_eq!(active, 2, "both YAML sequences stayed indexed");
            assert!(held <= 200, "held {held} > 200");
        }

        /// #8373: three and four large arrays read in alternation share the
        /// budget (up to the 4-slot limit) without retiring one another.
        #[test]
        fn three_and_four_arrays_past_the_cap_share_budget_in_alternation_8373() {
            let _cap = lower_cap(40);
            let n = 1000;
            for count in [3usize, 4] {
                let doc = format!("[{}]", vec![wide_array(n); count].join(","));
                let index = JsonIndex::build(doc.as_bytes());
                let root = index.root(doc.as_bytes());
                let _scope = memo::enter(root.document_token());
                let outer = root.value().as_array().expect("an array document");
                let arrays: Vec<_> = outer
                    .collect_values()
                    .iter()
                    .map(|v| v.as_array().expect("an inner array"))
                    .collect();
                let expected: Vec<Vec<_>> = arrays
                    .iter()
                    .map(|a| (0..n).map(|k| shown(a.get_cursor(k))).collect())
                    .collect();

                let builds = memo::work().0;
                let before = walked();
                for k in (0..n).rev() {
                    for i in 0..count {
                        assert_eq!(
                            value_read(&arrays[i], k),
                            expected[i][k],
                            "{count} arrays: [{i}][{k}]"
                        );
                    }
                }
                let steps = walked() - before;
                assert_eq!(memo::work().0 - builds, count);
                let (active, held) = memo::budget_state();
                assert_eq!(active, count, "all {count} arrays stay indexed");
                assert!(held <= 40, "held {held} > 40");
                assert!(
                    steps <= count * 8 * n,
                    "{count} arrays: {steps} steps for {count}*{n} reads"
                );
            }
        }

        /// #8373: interleaved path-context prefix reads (no length lookups)
        /// across two arrays coarsen to share the budget, both past the cap
        /// and when two exact prefixes together exceed it.
        #[test]
        fn interleaved_prefixes_coarsen_to_share_budget_8373() {
            for (cap, n) in [(40, 1000), (1000, 900)] {
                let _cap = lower_cap(cap);
                let doc = format!("[{},{}]", wide_array(n), wide_array(n));
                let index = JsonIndex::build(doc.as_bytes());
                let root = index.root(doc.as_bytes());
                let outer = root.value().as_array().expect("an array document");
                let arrays: Vec<_> = outer
                    .collect_values()
                    .iter()
                    .map(|v| v.as_array().expect("an inner array"))
                    .collect();
                let expected: Vec<Vec<_>> = arrays
                    .iter()
                    .map(|a| (0..n).map(|k| shown(a.get_cursor(k))).collect())
                    .collect();

                for (name, order) in [
                    ("descending", (0..n).rev().collect::<Vec<_>>()),
                    ("ascending", (0..n).collect()),
                ] {
                    let _scope = memo::enter(root.document_token());
                    let before_walked = walked();
                    let before_recorded = recorded();
                    for k in order {
                        assert_eq!(
                            shown(get_cursor_memoized(&arrays[0], k)),
                            expected[0][k],
                            "cap {cap} {name} a[{k}]"
                        );
                        assert_eq!(
                            shown(get_cursor_memoized(&arrays[1], k)),
                            expected[1][k],
                            "cap {cap} {name} b[{k}]"
                        );
                    }
                    let (active, held) = memo::budget_state();
                    assert_eq!(active, 2, "cap {cap} {name}: both prefixes stay active");
                    assert!(held <= cap, "cap {cap} {name}: held {held} > {cap}");
                    let steps = walked() - before_walked;
                    let rec = recorded() - before_recorded;
                    assert!(steps <= 16 * n, "cap {cap} {name}: {steps} walked steps");
                    assert!(rec <= 2 * n, "cap {cap} {name}: {rec} recorded elements");
                }
            }
        }

        /// #8373: when the cap is too small for every active array to hold even
        /// one id (e.g. cap=1 with 2 arrays, or cap=2 with 3 arrays), the memo
        /// coarsens down to 1 id per array first and only then retires the
        /// oldest active entry.
        #[test]
        fn tiny_cap_retires_only_when_every_active_entry_is_at_one_id_8373() {
            let n = 100;
            let doc = format!("[{}]", vec![wide_array(n); 3].join(","));
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            let expected: Vec<Vec<_>> = arrays
                .iter()
                .map(|a| (0..n).map(|k| shown(a.get_cursor(k))).collect())
                .collect();

            // cap = 2: two arrays both fit at 1 id each; a third retires the first.
            {
                let _cap = lower_cap(2);
                let _scope = memo::enter(root.document_token());
                for round in 0..4 {
                    assert_eq!(value_read(&arrays[0], round), expected[0][round]);
                    assert_eq!(value_read(&arrays[1], round), expected[1][round]);
                }
                assert_eq!(memo::budget_state(), (2, 2), "both fit at 1 id each");
                for (round, &want) in expected[2].iter().enumerate().take(4) {
                    assert_eq!(value_read(&arrays[2], round), want);
                }
                assert_eq!(memo::budget_state(), (2, 2), "third retires the first");
                // Retired first array still answers accurately by walking.
                assert_eq!(value_read(&arrays[0], 50), expected[0][50]);
            }

            // cap = 1: two arrays cannot both hold 1 id, so the first retires.
            {
                let _cap = lower_cap(1);
                let _scope = memo::enter(root.document_token());
                for (round, &want) in expected[0].iter().enumerate().take(4) {
                    assert_eq!(value_read(&arrays[0], round), want);
                }
                assert_eq!(memo::budget_state(), (1, 1));
                for (round, &want) in expected[1].iter().enumerate().take(4) {
                    assert_eq!(value_read(&arrays[1], round), want);
                }
                assert_eq!(memo::budget_state(), (1, 1));
                assert_eq!(value_read(&arrays[0], 50), expected[0][50]);
                assert_eq!(value_read(&arrays[1], 50), expected[1][50]);
            }

            // cap = 1 on the prefix route as well.
            {
                let _cap = lower_cap(1);
                let _scope = memo::enter(root.document_token());
                for k in [80, 75, 70] {
                    assert_eq!(shown(get_cursor_memoized(&arrays[0], k)), expected[0][k]);
                }
                assert_eq!(memo::budget_state(), (1, 1));
                for k in [80, 75, 70] {
                    assert_eq!(shown(get_cursor_memoized(&arrays[1], k)), expected[1][k]);
                }
                assert_eq!(memo::budget_state(), (1, 1));
                assert_eq!(shown(get_cursor_memoized(&arrays[0], 50)), expected[0][50]);
                assert_eq!(shown(get_cursor_memoized(&arrays[1], 50)), expected[1][50]);
            }
        }
    }
}
