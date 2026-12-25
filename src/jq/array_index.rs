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
mod tests;
