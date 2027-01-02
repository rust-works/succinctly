#![allow(unsafe_code)] // from_utf8_unchecked on validated UTF-8 in the transcoder
#![allow(clippy::items_after_test_module)] // STYLE-0004: helper items intentionally follow `mod tests` in this file
//! YamlCursor - Lazy YAML navigation using the semi-index.
//!
//! This module provides a cursor-based API for navigating YAML structures
//! without fully parsing the YAML text. Values are only decoded when explicitly
//! requested.

#[cfg(not(test))]
use alloc::{
    borrow::Cow, collections::BTreeMap, collections::BTreeSet, format, rc::Rc, string::String,
    string::ToString, vec::Vec,
};

#[cfg(test)]
use std::borrow::Cow;
#[cfg(test)]
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::rc::Rc;
#[cfg(test)]
use std::string::ToString;

use core::sync::atomic::{AtomicBool, Ordering};

use super::block_unicode::{any_break_len, decode_block_unicode, unicode_break_len};
use super::encode_style::{
    flow_plain_needs_single_quotes, go_yaml_block_scalar, go_yaml_explicit_key_scalar,
    go_yaml_key_is_simple, go_yaml_multiline_scalar, go_yaml_single_quoted_line_feed,
    go_yaml_unicode_separator_scalar, has_unwritable_char, has_unwritable_char_in_block,
    opens_block_scalar, write_go_yaml_double_quoted, write_go_yaml_single_quoted,
    write_go_yaml_string,
};
use super::flow_layout::{flow_continuation, render_flow, FlowItem};
use super::index::YamlIndex;
use super::line_break::{
    blank_line_between, crlf_comment_blank_between, is_line_break, line_break_len,
};
use super::scalar::{
    could_be_null_or_bool, is_non_specific_tag, is_overflowed_int_literal,
    is_preservable_float_literal, is_spelled_int, is_zero_padded_with_8_or_9,
    preservable_float_literal_text, resolve_plain, resolve_plain_sourced, resolve_plain_yq,
    resolve_tagged, underscored_float_value, whole_float_as_int, yq_tagged_no_match,
    ResolvedScalar,
};
use super::{
    decode_yaml_big_u_escape, decode_yaml_fixed_escape, decode_yaml_u_escape_strict,
    decode_yaml_x_escape, parse_yaml_hex, starts_inline_seq_entry, starts_seq_entry,
};
use crate::text::stream_region::{RegionGuard, StreamRegion};

/// Which nodes the result being streamed as YAML holds (#8492). A result that is one node holds
/// what starts at or after its root (its floor); a result that is a list of nodes (`map`, yq's
/// slice alone) holds those nodes, each from when it is written (#8765). An alias whose anchor is
/// on a node the result does not hold could not be read back (`unknown anchor`); the writer writes
/// the node instead, and a node written from outside the result (for a list, from outside the
/// element being written) carries none of its own anchors (they could re-declare a name
/// the result uses: `&n [old]` inside the copy would capture a later `*n` meant for the result's
/// `&n [new]`). While no result is set, every node is held. A thread's own value, since results are
/// streamed on several threads at once in tests. Without `std` there is no thread-local, and every
/// alias is written as `*name`.
///
/// It also records the nodes outside the result that this result has written with an anchor
/// (`&name {...}`): a later alias to one is written as `*name` again, so a chain of nodes that each
/// name the last twice (#7224) is written once per link, not 2^depth times. Each such node gets
/// a name of its own, which no node inside the result has: its anchor's name when that is free,
/// else the name with the first free `__1`, `__2`, ... suffix. Falling back to no anchor instead
/// made a chain whose names the result re-declares exponential again.
#[cfg(any(test, feature = "std"))]
mod alias_floor {
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::format;
    use std::rc::Rc;
    use std::string::String;

    /// One result's state: see the module doc.
    #[derive(Default)]
    pub(super) struct Floor {
        /// The result root's bp position (0: none set).
        root: usize,
        /// The nodes of a result that is a list of them, rather than one node. `None` for one
        /// node, which `root` stands for.
        list: Option<List>,
        /// The anchor names on nodes inside the result, read once, when first needed.
        inside: Option<HashSet<String>>,
        /// The name given to each node from outside the result, by its bp position.
        given: HashMap<usize, Rc<str>>,
        /// The names in `given`.
        taken: HashSet<Rc<str>>,
        /// For a name whose suffixed forms were tried, the next suffix to try.
        next_suffix: HashMap<String, usize>,
    }

    /// A result that is a list of nodes.
    struct List {
        /// Each node's `open..=close`, in the order the nodes are written.
        elements: std::vec::Vec<(usize, usize)>,
        /// How many of `elements` have been started.
        started: usize,
        /// For a list out of document order, or with a node inside another. `None` for a list in
        /// document order, whose started nodes `elements` can be searched for.
        unordered: Option<Unordered>,
    }

    struct Unordered {
        /// The nodes written so far.
        written: super::ExplodedNodes,
        /// Nodes an alias may never name: their anchor's name is on another node of the list too,
        /// which could be written between the anchor and the alias.
        ambiguous: std::collections::BTreeSet<usize>,
    }

    impl List {
        /// Whether the node at `bp_pos` is on a node written so far that an alias may name.
        fn named_by_alias(&self, bp_pos: usize) -> bool {
            match &self.unordered {
                Some(u) => u.written.contains(bp_pos) && !u.ambiguous.contains(&bp_pos),
                None => {
                    let started = &self.elements[..self.started];
                    let after = started.partition_point(|&(open, _)| open <= bp_pos);
                    after > 0 && bp_pos <= started[after - 1].1
                }
            }
        }

        /// Whether the node at `bp_pos` is on the element being written.
        fn in_current(&self, bp_pos: usize) -> bool {
            self.elements[..self.started]
                .last()
                .is_some_and(|&(open, close)| (open..=close).contains(&bp_pos))
        }
    }

    std::thread_local! {
        static FLOOR: RefCell<Floor> = RefCell::new(Floor::default());
    }

    /// Whether a result is set at all: with none, no node is [`outside`] it.
    pub(super) fn active() -> bool {
        FLOOR.with(|f| {
            let f = f.borrow();
            f.root != 0 || f.list.is_some()
        })
    }

    /// Whether an alias to the node at `bp_pos` has no anchor to name in the output so far.
    pub(super) fn outside(bp_pos: usize) -> bool {
        FLOOR.with(|f| {
            let f = f.borrow();
            match &f.list {
                Some(list) => !list.named_by_alias(bp_pos),
                None => bp_pos < f.root,
            }
        })
    }

    /// Whether the node at `bp_pos` is written as itself, not as a copy in place of an alias, so
    /// it keeps its own anchor. In a list that is a node of the element being written: a copy from
    /// anywhere else could re-declare a name between another anchor and its alias.
    pub(super) fn part(bp_pos: usize) -> bool {
        FLOOR.with(|f| {
            let f = f.borrow();
            match &f.list {
                Some(list) => list.in_current(bp_pos),
                None => bp_pos >= f.root,
            }
        })
    }

    /// Records that the list's next node is being written.
    pub(super) fn writing() {
        FLOOR.with(|f| {
            if let Some(list) = f.borrow_mut().list.as_mut() {
                list.started += 1;
                if let Some(u) = list.unordered.as_mut() {
                    if let Some(&(open, close)) = list.elements.get(list.started - 1) {
                        u.written.add(open, close);
                    }
                }
            }
        });
    }

    /// Starts a result at `floor`, returning the state it replaces.
    pub(super) fn enter(floor: usize) -> Floor {
        FLOOR.with(|f| {
            f.replace(Floor {
                root: floor,
                ..Floor::default()
            })
        })
    }

    /// [`enter`] for a result that is a list of nodes, none written yet: `elements` as
    /// [`List`] holds them, and `ambiguous` for a list out of document order.
    pub(super) fn enter_list(
        elements: std::vec::Vec<(usize, usize)>,
        ambiguous: Option<std::collections::BTreeSet<usize>>,
    ) -> Floor {
        FLOOR.with(|f| {
            f.replace(Floor {
                list: Some(List {
                    elements,
                    started: 0,
                    unordered: ambiguous.map(|ambiguous| Unordered {
                        written: super::ExplodedNodes::default(),
                        ambiguous,
                    }),
                }),
                ..Floor::default()
            })
        })
    }

    pub(super) fn leave(previous: Floor) {
        FLOOR.with(|f| f.replace(previous));
    }

    /// The name the node at `target` was written with in this result, so `*name` names it.
    pub(super) fn named(target: usize) -> Option<Rc<str>> {
        FLOOR.with(|f| f.borrow().given.get(&target).cloned())
    }

    /// Gives the node at `target`, whose anchor is `name`, a name no node inside the result has
    /// (`inside` lists those from the `open..=close` spans of a list result, or else from the
    /// result's root, and is read once per result) and no other outside node was given:
    /// `name` itself when it is free, else `name__k` for the first free `k`. The name is taken
    /// before the node is written, so a node copied inside it cannot take it as well.
    pub(super) fn give_name<'n>(
        name: &str,
        target: usize,
        inside: impl FnOnce(Result<std::vec::Vec<(usize, usize)>, usize>) -> std::vec::Vec<&'n str>,
    ) -> Option<Rc<str>> {
        FLOOR.with(|f| {
            let mut f = f.borrow_mut();
            let f = &mut *f;
            let (list, root) = (&f.list, f.root);
            let inside = f.inside.get_or_insert_with(|| {
                let spans = match list {
                    Some(list) => Ok(list.elements.clone()),
                    None => Err(root),
                };
                inside(spans).into_iter().map(String::from).collect()
            });
            let free = |n: &str| !inside.contains(n) && !f.taken.contains(n);
            let given: Rc<str> = if free(name) {
                Rc::from(name)
            } else {
                let k = f.next_suffix.entry(String::from(name)).or_insert(1);
                loop {
                    let candidate = format!("{name}__{k}");
                    *k += 1;
                    if free(&candidate) {
                        break Rc::from(candidate);
                    }
                }
            };
            f.taken.insert(Rc::clone(&given));
            f.given.insert(target, Rc::clone(&given));
            Some(given)
        })
    }
}

#[cfg(not(any(test, feature = "std")))]
mod alias_floor {
    #[derive(Default)]
    pub(super) struct Floor;

    pub(super) fn active() -> bool {
        false
    }

    pub(super) fn outside(_bp_pos: usize) -> bool {
        false
    }

    pub(super) fn part(_bp_pos: usize) -> bool {
        true
    }

    pub(super) fn writing() {}

    pub(super) fn enter(_floor: usize) -> Floor {
        Floor
    }

    pub(super) fn enter_list(
        _elements: alloc::vec::Vec<(usize, usize)>,
        _ambiguous: Option<alloc::collections::BTreeSet<usize>>,
    ) -> Floor {
        Floor
    }

    pub(super) fn leave(_previous: Floor) {}

    pub(super) fn named(_target: usize) -> Option<alloc::rc::Rc<str>> {
        None
    }

    pub(super) fn give_name<'n>(
        _name: &str,
        _target: usize,
        _inside: impl FnOnce(Result<alloc::vec::Vec<(usize, usize)>, usize>) -> alloc::vec::Vec<&'n str>,
    ) -> Option<alloc::rc::Rc<str>> {
        None
    }
}

/// The nodes yq's JSON encoder has exploded, as the bp ranges they cover (#8669). [`alias_floor`]
/// keeps the written nodes of a list out of document order in one too (#8765).
///
/// yq explodes each result in place as it writes it: an alias becomes a copy of the node it names
/// *as that node stands*. A node it has not reached still holds its `<<` entries, which the copy
/// writes as ordinary members, unmerged and unrefused. One it has reached has been merged.
#[derive(Default)]
struct ExplodedNodes(alloc::collections::BTreeMap<usize, usize>);

impl ExplodedNodes {
    fn contains(&self, bp_pos: usize) -> bool {
        self.0
            .range(..=bp_pos)
            .next_back()
            .is_some_and(|(_, &close)| bp_pos <= close)
    }

    /// Adds the range `open..=close`, joining the ranges it touches: sibling nodes are adjacent in
    /// bp, so a result of every element stays one range.
    fn add(&mut self, mut open: usize, mut close: usize) {
        if let Some((&before, &end)) = self.0.range(..=open).next_back() {
            if end >= close {
                return;
            }
            if end + 1 >= open {
                open = before;
            }
        }
        while let Some((&next, &end)) = self.0.range(open..).next() {
            if next > close.saturating_add(1) {
                break;
            }
            close = close.max(end);
            self.0.remove(&next);
        }
        self.0.insert(open, close);
    }
}

/// The [`ExplodedNodes`] of the results already written, kept while a [`JsonResultRun`] is held.
/// Without `std`, or with no run held, each result is judged by itself.
#[cfg(any(test, feature = "std"))]
mod json_run {
    use super::ExplodedNodes;
    use core::cell::RefCell;

    std::thread_local! {
        static RUN: RefCell<Option<ExplodedNodes>> = const { RefCell::new(None) };
    }

    pub(super) fn replace(run: Option<ExplodedNodes>) -> Option<ExplodedNodes> {
        RUN.with(|cell| cell.replace(run))
    }

    /// The run's nodes, for one result to read and add to; [`put`] returns them.
    pub(super) fn take() -> ExplodedNodes {
        RUN.with(|cell| {
            cell.borrow_mut()
                .as_mut()
                .map(core::mem::take)
                .unwrap_or_default()
        })
    }

    pub(super) fn put(exploded: ExplodedNodes) {
        RUN.with(|cell| {
            if let Some(run) = cell.borrow_mut().as_mut() {
                *run = exploded;
            }
        });
    }
}

#[cfg(not(any(test, feature = "std")))]
mod json_run {
    use super::ExplodedNodes;

    pub(super) fn replace(_run: Option<ExplodedNodes>) -> Option<ExplodedNodes> {
        None
    }

    pub(super) fn take() -> ExplodedNodes {
        ExplodedNodes::default()
    }

    pub(super) fn put(_exploded: ExplodedNodes) {}
}

/// What the JSON writer knows while it writes one result (#8669).
struct JsonWalk {
    /// Where the result's own nodes start and end; empty where the result is a copy of them.
    own: (usize, usize),
    /// What was exploded before it, and by the merges written so far.
    exploded: ExplodedNodes,
    /// Whether the node being written was reached through an alias.
    aliased: bool,
    /// What the `<<` refusal checks of the mappings written so far have walked (#8670).
    merge: MergeWalk,
}

/// What the `<<` refusal walks of one result have looked at, so that no node is walked twice
/// (#8670). A walk that finds a refusal ends the result, so everything recorded here holds none.
#[derive(Default)]
struct MergeWalk {
    /// The merge sources walked ([`first_refused_merge_source`]'s `descend`).
    sources: alloc::collections::BTreeSet<usize>,
    /// The mappings with a `<<` whose walk ([`first_refused_merge_source`]) found nothing: the
    /// ones the writer checks, so the set grows with the merges, not the mappings. Kept apart from
    /// `sources`: under the default reading a source's own `<<` is an ordinary member, so a source
    /// is walked otherwise than a mapping written in place.
    cleared: alloc::collections::BTreeSet<usize>,
}

impl JsonWalk {
    /// For the result rooted at `root`. `in_place` is a node of the document, which later results
    /// then find exploded; an element of a constructed sequence is a copy, and is not.
    fn new<W: AsRef<[u64]>>(root: &YamlCursor<'_, W>, in_place: bool) -> Self {
        let mut walk = Self {
            own: (0, usize::MAX),
            exploded: ExplodedNodes::default(),
            aliased: false,
            merge: MergeWalk::default(),
        };
        // Without an alias nothing asks, so nothing is looked up.
        if root.index.has_aliases() {
            // #9696: an alias in a copy names the document's node, not the copy beside it, so what
            // the copy holds is no more exploded than any other node of the document.
            walk.own = if in_place { bp_range(root) } else { (1, 0) };
            walk.exploded = json_run::take();
            if in_place {
                walk.exploded.add(walk.own.0, walk.own.1);
            }
        }
        walk
    }

    fn is_exploded(&self, bp_pos: usize) -> bool {
        (self.own.0..=self.own.1).contains(&bp_pos) || self.exploded.contains(bp_pos)
    }

    fn explode<W: AsRef<[u64]>>(&mut self, node: &YamlCursor<'_, W>) {
        let (open, close) = bp_range(node);
        self.exploded.add(open, close);
    }
}

impl Drop for JsonWalk {
    fn drop(&mut self) {
        if self.own.1 != usize::MAX {
            json_run::put(core::mem::take(&mut self.exploded));
        }
    }
}

fn bp_range<W: AsRef<[u64]>>(node: &YamlCursor<'_, W>) -> (usize, usize) {
    let close = node.index.bp().find_close(node.bp_pos);
    (node.bp_pos, close.unwrap_or(node.bp_pos))
}

/// Held by a caller that writes several results of one document as JSON, so that a later result
/// sees the nodes an earlier one wrote as yq does (#8669). One run per document.
#[doc(hidden)]
#[must_use]
pub struct JsonResultRun {
    previous: Option<ExplodedNodes>,
}

impl JsonResultRun {
    /// Starts a document's results, putting the enclosing run back on drop.
    pub fn enter() -> Self {
        Self {
            previous: json_run::replace(Some(ExplodedNodes::default())),
        }
    }
}

impl Drop for JsonResultRun {
    fn drop(&mut self) {
        json_run::replace(self.previous.take());
    }
}

/// Sets the [`alias_floor`] to one result's root while it streams, and puts back the one it
/// replaced (#8492). A document with no alias sets nothing.
struct AliasFloorGuard {
    previous: Option<alias_floor::Floor>,
}

impl AliasFloorGuard {
    fn enter<W: AsRef<[u64]>>(root: &YamlCursor<'_, W>) -> Self {
        Self {
            previous: root
                .index
                .has_aliases()
                .then(|| alias_floor::enter(root.bp_pos)),
        }
    }

    /// [`Self::enter`] for a result that is a list of nodes (`map`'s, yq's slice alone, #8444,
    /// #8765), each of which the writer then reports with [`alias_floor::writing`]: an alias stays
    /// `*name` only when its anchor is on a node already reported. A list that holds no alias
    /// sets nothing, so every anchor of its nodes is written as usual.
    ///
    /// A list in document order with no node inside another (a subsequence of the document)
    /// cannot rebind a name between an anchor and its alias. Any other list can, so there an
    /// anchor whose name two of the list's nodes carry is never named.
    fn enter_list<W: AsRef<[u64]>>(nodes: &[YamlCursor<'_, W>]) -> Self {
        let none = Self { previous: None };
        let Some(index) = nodes.first().map(|node| node.index) else {
            return none;
        };
        // Cheaply first: no alias from the first listed node on means none in the list. One
        // before its `open`, so that a listed node that is itself an alias counts.
        let before = nodes.iter().map(|node| node.bp_pos).min().unwrap_or(0);
        let before = before.saturating_sub(1);
        if !index.has_aliases() || !index.has_alias_between(before, usize::MAX) {
            return none;
        }
        let mut elements = alloc::vec::Vec::with_capacity(nodes.len());
        let (mut in_order, mut past, mut end) = (true, 0, 0);
        for node in nodes {
            let close = index.bp().find_close(node.bp_pos).unwrap_or(node.bp_pos);
            in_order &= node.bp_pos >= past;
            past = close + 1;
            end = end.max(close);
            elements.push((node.bp_pos, close));
        }
        if !index.has_alias_between(before, end + 1) {
            return none;
        }
        let ambiguous = (!in_order).then(|| {
            let mut ambiguous = alloc::collections::BTreeSet::new();
            let mut seen = alloc::collections::BTreeMap::new();
            for &(open, close) in &elements {
                for (bp_pos, name) in index.anchors_between(open, close) {
                    match seen.insert(name, bp_pos) {
                        Some(other) if other != bp_pos => ambiguous.extend([other, bp_pos]),
                        _ => {}
                    }
                }
            }
            ambiguous
        });
        Self {
            previous: Some(alias_floor::enter_list(elements, ambiguous)),
        }
    }
}

impl Drop for AliasFloorGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            alias_floor::leave(previous);
        }
    }
}

// ============================================================================
// YamlCursor: Position in the YAML structure
// ============================================================================

/// A cursor pointing to a position in the YAML structure.
///
/// Cursors are lightweight (just a position integer) and cheap to copy.
/// Navigation methods return new cursors without mutation.
#[derive(Debug)]
pub struct YamlCursor<'a, W = Vec<u64>> {
    /// The original YAML text
    text: &'a [u8],
    /// Reference to the index
    index: &'a YamlIndex<W>,
    /// Position in the BP vector (0 = root)
    bp_pos: usize,
}

/// The bp position of the first document's content node: the virtual root
/// sequence opens at 0 and its first child follows immediately (#2795).
pub(super) const FIRST_DOCUMENT_BP: usize = 1;

impl<W> Clone for YamlCursor<'_, W> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<W> Copy for YamlCursor<'_, W> {}

impl<'a, W: AsRef<[u64]>> YamlCursor<'a, W> {
    /// Create a new cursor at the given BP position.
    #[inline]
    pub fn new(index: &'a YamlIndex<W>, text: &'a [u8], bp_pos: usize) -> Self {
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

    /// Check if this cursor points to a structural container (mapping or sequence).
    ///
    /// Containers are nodes that have children AND have a valid TY bit.
    /// This distinguishes real containers from item wrappers and other BP nodes.
    /// Note: for empty containers (like `[]` or `{}`), the text-based check in
    /// `value()` handles them before calling `is_container()`.
    #[inline]
    pub fn is_container(&self) -> bool {
        // Use the containers bitvector to check if this BP position has a TY entry.
        // Containers are mappings and sequences; sequence items and scalars are not.
        self.index.is_container(self.bp_pos)
    }

    /// Get the byte position in the YAML text.
    ///
    /// Uses the direct BP-to-text mapping for O(1) lookup.
    pub fn text_position(&self) -> Option<usize> {
        #[cfg(test)]
        TEXT_POSITION_CALLS.with(|calls| calls.set(calls.get() + 1));
        self.index.bp_to_text_pos(self.bp_pos)
    }

    /// The offset `line`/`column` report: the node's first `&anchor`/`!tag`
    /// token when it has one, else the value's first byte (#2712), which is
    /// where yq anchors a node's position. Kept apart from
    /// [`Self::text_position`], which `at_offset`, `yq-locate` and the
    /// streaming writers need to keep pointing at the value.
    #[inline]
    fn metadata_position(&self) -> usize {
        self.index
            .property_start(self.bp_pos)
            .or_else(|| self.text_position())
            .unwrap_or(0)
    }

    /// Get the text end byte offset for this node.
    ///
    /// For scalars, returns the end position. For containers, returns 0.
    #[inline]
    pub fn text_end_position(&self) -> Option<usize> {
        self.index.bp_to_text_end_pos(self.bp_pos)
    }

    /// Navigate to the first child.
    #[inline]
    pub fn first_child(&self) -> Option<Self> {
        let new_pos = self.index.bp().first_child(self.bp_pos)?;
        Some(YamlCursor {
            text: self.text,
            index: self.index,
            bp_pos: new_pos,
        })
    }

    /// Navigate to the next sibling.
    #[inline]
    pub fn next_sibling(&self) -> Option<Self> {
        let new_pos = self.index.bp().next_sibling(self.bp_pos)?;
        Some(YamlCursor {
            text: self.text,
            index: self.index,
            bp_pos: new_pos,
        })
    }

    /// Navigate to the previous sibling.
    #[inline]
    pub fn prev_sibling(&self) -> Option<Self> {
        let new_pos = self.index.bp().prev_sibling(self.bp_pos)?;
        Some(YamlCursor {
            text: self.text,
            index: self.index,
            bp_pos: new_pos,
        })
    }

    /// Write the standalone head comment of the node at `bp` (#2795) --
    /// see [`write_head_comment_lines`] for the layout. One branch and no
    /// lookup at all on a document without standalone comments, which is
    /// what keeps this off the comment-free streaming path's profile.
    #[inline]
    fn write_head_comments_at<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: &str,
        bp: usize,
    ) -> core::fmt::Result {
        if !self.index.has_standalone_comments() {
            return Ok(());
        }
        write_head_comment_lines(
            out,
            indent,
            self.text,
            self.index.get_head_comments(bp),
            self.header_end(),
            self.index.after_bom(),
            self.index.head_comment_glue_at(bp),
        )
    }

    /// [`Self::write_head_comments_at`]'s foot counterpart -- see
    /// [`write_foot_comment_lines`], whose "did it write anything" answer
    /// this forwards.
    #[inline]
    fn write_foot_comments_at<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: &str,
        bp: usize,
    ) -> Result<bool, core::fmt::Error> {
        if !self.index.has_standalone_comments() {
            return Ok(false);
        }
        write_foot_comment_lines(
            out,
            indent,
            self.text,
            self.index.get_foot_comments(bp),
            self.index.foot_comment_glue_at(bp),
        )
    }

    /// Write a mapping entry's standalone foot comments: any foot attached to its value node
    /// (from a body foot after a first-marker detached key foot, #7089) prints first, separated
    /// from the key's own foot by a blank line.
    fn write_entry_foot_comments_at<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: &str,
        key_bp: usize,
        value_bp: usize,
    ) -> Result<bool, core::fmt::Error> {
        let val_had = self.write_foot_comments_at(out, indent, value_bp)?;
        if val_had && !self.index.get_foot_comments(key_bp).is_empty() {
            out.write_char('\n')?;
        }
        let key_had = self.write_foot_comments_at(out, indent, key_bp)?;
        Ok(val_had || key_had)
    }

    /// [`Self::write_head_comments_at`] for a sequence item, reading both
    /// the resolved content node's own bp and, when it differs, the bare
    /// `-` wrapper's (#2811 review, factored out of three near-identical
    /// call sites in the sequence-streaming loop below): a sequence item's
    /// standalone comments live on the item's content node, or on a bare
    /// `-` wrapper's own node when the value deferred to the next line --
    /// read both when they differ, since a real `-`/deferred-value split
    /// only shows up as two distinct bps.
    #[inline]
    fn write_item_head_comments_at<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: &str,
        raw_bp: usize,
        cursor_bp: usize,
    ) -> core::fmt::Result {
        self.write_head_comments_at(out, indent, cursor_bp)?;
        if raw_bp != cursor_bp {
            self.write_head_comments_at(out, indent, raw_bp)?;
        }
        Ok(())
    }

    /// Write a sequence item's standalone head comments together with a bare `- # d` wrapper's
    /// trailing comment (`dash_span`), ordered by source position (#8783).
    ///
    /// Comments above the dash print before `# d`, and comments between the dash and the value
    /// (`- # d` / `  # h` / `  [1]`) print after `# d`, keeping any blank line between `# d` and
    /// `# h` (`- # d` / `` / `  # h` / `  [1]` -> `# d\n\n# h\n`).
    fn write_item_head_comments_with_dash<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: &str,
        raw_bp: usize,
        cursor_bp: usize,
        dash_span: Option<(u32, u32)>,
    ) -> core::fmt::Result {
        let Some(dash) = dash_span else {
            return self.write_item_head_comments_at(out, indent, raw_bp, cursor_bp);
        };
        let cursor_ranges = if self.index.has_standalone_comments() {
            self.index.get_head_comments(cursor_bp)
        } else {
            &[]
        };
        let raw_ranges = if raw_bp != cursor_bp && self.index.has_standalone_comments() {
            self.index.get_head_comments(raw_bp)
        } else {
            &[]
        };
        if cursor_ranges.is_empty() && raw_ranges.is_empty() {
            if let Ok(line) = core::str::from_utf8(&self.text[dash.0 as usize..dash.1 as usize]) {
                out.write_str(line)?;
                out.write_char('\n')?;
                out.write_str(indent)?;
            }
            return Ok(());
        }
        let mut combined: Vec<(u32, u32)> =
            Vec::with_capacity(cursor_ranges.len() + raw_ranges.len() + 1);
        combined.extend_from_slice(cursor_ranges);
        combined.extend_from_slice(raw_ranges);
        combined.push(dash);
        combined.sort_unstable_by_key(|&(start, _)| start);
        write_head_comment_lines(
            out,
            indent,
            self.text,
            &combined,
            self.header_end(),
            self.index.after_bom(),
            None,
        )
    }

    /// Whether a sequence item has a foot comment, on its content node or its bare `-` wrapper's
    /// (the two positions [`Self::write_item_foot_comments_at`] writes from, #5058).
    #[inline]
    fn item_owns_foot(&self, raw_bp: usize, cursor_bp: usize) -> bool {
        self.index.has_standalone_comments()
            && (!self.index.get_foot_comments(cursor_bp).is_empty()
                || (raw_bp != cursor_bp && !self.index.get_foot_comments(raw_bp).is_empty()))
    }

    /// [`Self::write_item_head_comments_at`]'s foot counterpart -- ORs
    /// together the two "did it write anything" answers, matching how each
    /// original call site combined them with `|=`.
    #[inline]
    fn write_item_foot_comments_at<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: &str,
        raw_bp: usize,
        cursor_bp: usize,
    ) -> Result<bool, core::fmt::Error> {
        let mut wrote = self.write_foot_comments_at(out, indent, cursor_bp)?;
        if raw_bp != cursor_bp {
            wrote |= self.write_foot_comments_at(out, indent, raw_bp)?;
        }
        Ok(wrote)
    }

    /// Where the first document's verbatim header ends (#2795): standalone
    /// comment lines starting before this offset were printed by
    /// [`write_yq_header`] and must not print again as any node's head.
    #[inline]
    pub(super) fn header_end(&self) -> usize {
        self.index.yq_header(|| yq_header_len(self.text)).0
    }

    /// Whether this is a document whose `null` is written by no text at all (#8682).
    pub(super) fn is_null_without_text(&self) -> bool {
        self.is_document_content()
            && (matches!(self.value(), YamlValue::Null) || self.is_textless_tagged_scalar())
    }

    /// A document that is only a tag or an anchor and a tag (`!foo`, `&a !!str`): no scalar text
    /// follows the properties, so yq reads the comments below as its foot, as for a `null` (#8751).
    fn is_textless_tagged_scalar(&self) -> bool {
        !self.is_container()
            && self.alias().is_none()
            && self.text_position().is_some_and(|pos| {
                self.text_end_position().is_none_or(|end| end <= pos)
                    && self.text.get(pos.saturating_sub(1)..pos).is_some()
            })
    }

    /// Where the blank lines under a comment block ending at `block_end` are counted to, for a
    /// node at `pos`. Where the header ends at a blank line ending in a lone `\r`, a block in it is
    /// followed by the header's lines only: that line and what follows are the document's, whose
    /// blank lines yq drops (#8617).
    fn blank_lines_end(&self, block_end: usize, pos: usize) -> usize {
        let header_end = self.header_end();
        let cut_at_lone_cr = block_end < header_end
            && header_end < pos
            && opens_content_after_lone_cr(&self.text[header_end..]);
        if cut_at_lone_cr {
            header_end
        } else {
            pos
        }
    }

    /// Whether this cursor is a document's content node -- a direct child
    /// of the virtual root sequence (#2795). The node the parser keys a
    /// document's own head/foot comments on.
    #[inline]
    fn is_document_content(&self) -> bool {
        self.bp_pos != 0 && self.index.bp().parent(self.bp_pos) == Some(0)
    }

    /// Whether the text was read as yq reads an input that began with a byte-order mark (#7089):
    /// it sets no header aside, so a comment ahead of the first document's content is that node's
    /// own head comment.
    #[inline]
    pub fn follows_byte_order_mark(&self) -> bool {
        self.index.after_bom()
    }

    /// Navigate to the parent.
    #[inline]
    pub fn parent(&self) -> Option<Self> {
        let new_pos = self.index.bp().parent(self.bp_pos)?;
        Some(YamlCursor {
            text: self.text,
            index: self.index,
            bp_pos: new_pos,
        })
    }

    /// Get the YAML value at this cursor position.
    pub fn value(&self) -> YamlValue<'a, W> {
        // Special case: the root (bp_pos=0) is always the virtual document sequence,
        // even if it's empty (no documents). Check it explicitly FIRST before
        // looking at text bytes, since the root's text_position may point to the
        // first document's content (like a flow mapping starting with '{').
        if self.bp_pos == 0 {
            // Root is always a sequence (of documents)
            return YamlValue::Sequence(YamlElements::from_sequence_cursor(*self));
        }

        // Check if this is a container FIRST - this takes priority over text-based detection.
        // This is important for mappings where the key is an alias (e.g., `*alias : value`),
        // which would otherwise be detected as an alias by looking at the leading `*`.
        // Note: containers have TY entries and are never seq_items.
        if self.is_container() {
            // Determine if mapping or sequence using the TY bits
            if self.index.is_sequence_at_bp(self.bp_pos) {
                return YamlValue::Sequence(YamlElements::from_sequence_cursor(*self));
            }
            return YamlValue::Mapping(YamlFields::from_mapping_cursor(*self));
        }

        // Compute open_idx once — reused for both text_pos and text_end_pos
        // to avoid a redundant rank1 in the unquoted scalar path.
        let open_idx = self.index.bp_to_open_idx(self.bp_pos);
        let Some(text_pos) = self.index.text_pos_by_open_idx(open_idx) else {
            return YamlValue::Error("invalid cursor position");
        };

        // text_pos == self.text.len() is used as a sentinel for null values
        // (e.g., explicit keys without values: `? key` with no `: value`)
        if text_pos >= self.text.len() {
            return self.value_of_empty_node();
        }

        // Check for sequence item wrapper (non-container node starting with "- ").
        // Sequence items delegate to their first child's value. Uses the
        // already-computed text_pos to avoid redundant lookups.
        if starts_seq_entry(self.text, text_pos) {
            if let Some(child) = self.first_child() {
                return child.value();
            }

            // Childless. Two different shapes reach here (#332):
            //
            //   * a genuine empty block sequence item (`-`, `- `, `- # comment`). The
            //     parser opens the wrapper while positioned *at* the `-` and never records
            //     an end for it, so the lookup below yields `None` (dense storage) or a
            //     stale earlier scalar's end at or before the dash (compact storage).
            //
            //   * a plain scalar that merely *begins* `- `, which is what `[- x]` and
            //     `a: - x` produce in the library loader (`YamlIndex::build`; yq mode
            //     refuses both, #6413/#6355). Invalid YAML — the strict validator rejects
            //     both — but the parser records a real trimmed end past the content, and
            //     dropping that content silently is a worse failure mode than preserving
            //     the text.
            //
            // So `end > text_pos` means "this node has an extent of its own". Cold path:
            // only reached when a `- `-prefixed node has no BP child, i.e. for empty
            // sequence items. Every `- x` short-circuits above with zero extra work.
            if !self.childless_seq_entry_has_own_extent(open_idx, text_pos) {
                return YamlValue::Null;
            }
            // Otherwise fall through and decode `- …` as the plain scalar it is.
        }

        // Check for alias (only for non-container nodes)
        let byte = self.text[text_pos];
        if byte == b'*' {
            return self.parse_alias_value(text_pos);
        }

        // Check for a property (anchor and/or tag) - if present, skip past it
        // to get the actual value. Anchors look like: &anchor_name value
        let effective_text_pos = if matches!(byte, b'&' | b'!') {
            self.skip_properties_and_whitespace(text_pos)
        } else {
            text_pos
        };

        // If we're past the end after skipping the property, this is a null -- unless a tag
        // other than `!!null` decides the kind (#6291): `!!str` at the end of the text is the
        // empty string, as it is when a following line ends the node.
        if effective_text_pos >= self.text.len() {
            return self.value_of_empty_node();
        }

        let byte = self.text[effective_text_pos];

        // Check for flow containers by looking at the text
        // (empty flow containers may not have children, so check text first)
        if byte == b'[' {
            // Flow sequence (unwrap a collection-key wrapper node, whose sole child is the flow
            // sequence container with its own TY bit; #8585).
            let target = self.collection_key_container().unwrap_or(*self);
            return YamlValue::Sequence(YamlElements::from_sequence_cursor(target));
        }
        if byte == b'{' {
            // Flow mapping (unwrap a collection-key wrapper node, whose sole child is the flow
            // mapping container with its own TY bit; #8585).
            let target = self.collection_key_container().unwrap_or(*self);
            return YamlValue::Mapping(YamlFields::from_mapping_cursor(target));
        }

        // Note: block-style sequences (`- item`) never reach this point. Real
        // sequence containers carry TY bits and are handled by the `is_container()`
        // check above; sequence-item wrapper nodes are caught by the inline `- `
        // check after `text_pos` is computed. Both cases return before here.

        // Check for block-style mapping (content that looks like a key: value)
        // This heuristic is for nodes that don't have TY bits (like item wrappers).
        // A block mapping's first child is a key node, which has a sibling (the value).
        // Key nodes don't have BP children - they're just open/close pairs.
        // We detect a mapping by:
        // 1. Has a first_child (the key)
        // 2. That first_child has a next_sibling (the value)
        // 3. The text at first_child's position is not '-' (not a sequence)
        if let Some(first_child) = self.first_child() {
            if first_child.next_sibling().is_some() {
                // First child has a sibling - this could be a mapping (key, value)
                if let Some(first_child_text_pos) = first_child.text_position() {
                    if first_child_text_pos < self.text.len() {
                        let first_byte = self.text[first_child_text_pos];
                        // If first child text doesn't start with '-', this is a mapping key
                        if first_byte != b'-' {
                            return YamlValue::Mapping(YamlFields::from_mapping_cursor(*self));
                        }
                    }
                }
            }
        }

        // Scalar value
        match self.text[effective_text_pos] {
            b'"' => YamlValue::String(YamlString::DoubleQuoted {
                text: self.text,
                start: effective_text_pos,
                json_sourced: self.index.canonicalize_numbers(),
            }),
            b'\'' => YamlValue::String(YamlString::SingleQuoted {
                text: self.text,
                start: effective_text_pos,
            }),
            b'|' => {
                // Block literal scalar
                let (chomping, explicit_indent) = self.parse_block_header(effective_text_pos);
                YamlValue::String(YamlString::BlockLiteral {
                    text: self.text,
                    indicator_pos: effective_text_pos,
                    chomping,
                    explicit_indent,
                    unicode: self
                        .index
                        .block_scalar_holds_unicode_break(effective_text_pos),
                })
            }
            b'>' => {
                // Block folded scalar
                let (chomping, explicit_indent) = self.parse_block_header(effective_text_pos);
                YamlValue::String(YamlString::BlockFolded {
                    text: self.text,
                    indicator_pos: effective_text_pos,
                    chomping,
                    explicit_indent,
                    unicode: self
                        .index
                        .block_scalar_holds_unicode_break(effective_text_pos),
                })
            }
            _ => {
                // Unquoted (plain) scalar - may span multiple lines
                // Use pre-computed end position for O(1) lookup.
                // Reuses open_idx computed above to skip redundant rank1.
                let end = self
                    .index
                    .text_end_pos_by_open_idx(open_idx)
                    .filter(|&e| e >= effective_text_pos)
                    .unwrap_or(effective_text_pos);

                // Compute base_indent only if needed for multi-line scalar decoding
                // For single-line scalars (no newlines), base_indent doesn't matter
                let base_indent = if end > effective_text_pos
                    && self.text[effective_text_pos..end].contains(&b'\n')
                {
                    // Multi-line scalar - compute base indent from line start
                    self.compute_scalar_base_indent(effective_text_pos)
                } else {
                    // Single-line scalar - base_indent is unused
                    0
                };

                YamlValue::String(YamlString::Unquoted {
                    text: self.text,
                    start: effective_text_pos,
                    end,
                    base_indent,
                    json_sourced: self.index.canonicalize_numbers(),
                    yq_numbers: self.index.yq_numbers(),
                })
            }
        }
    }

    /// The value of a node that has no text of its own, because the text ends first.
    ///
    /// A null, unless an explicit tag other than `!!null` decides the kind (#6291): then the empty
    /// string, as for the same node followed by another line (`resolve_tagged`'s empty-text rule).
    /// The non-specific tag (`!`, [`is_non_specific_tag`]) decides no kind and stays null (#6942).
    /// Two shapes reach here: a tag with nothing after it (`!!str` as the whole document, or the
    /// last value of the text), and the sentinel for an explicit key without a value (`? key`),
    /// which is no tagged node and so stays null (pinned in `tests/yq_cli/i6291.rs`).
    #[cold]
    fn value_of_empty_node(&self) -> YamlValue<'a, W> {
        match self.index.get_tag(self.bp_pos) {
            Some(tag) if tag != "!!null" && !is_non_specific_tag(tag) => {
                YamlValue::String(YamlString::Unquoted {
                    text: self.text,
                    start: self.text.len(),
                    end: self.text.len(),
                    base_indent: 0,
                    json_sourced: self.index.canonicalize_numbers(),
                    yq_numbers: self.index.yq_numbers(),
                })
            }
            _ => YamlValue::Null,
        }
    }

    /// Does a childless `- `-prefixed node cover text of its own past the indicator?
    ///
    /// Split out of [`Self::value`] and marked cold so the discrimination it performs
    /// (#332) stays off the path every sequence item walks: `value` is recursive and
    /// sits under `yq`'s whole read path, and inlining this made it 1-2% slower on
    /// sequence-heavy documents even though the branch itself is never taken there.
    #[cold]
    #[inline(never)]
    fn childless_seq_entry_has_own_extent(&self, open_idx: usize, text_pos: usize) -> bool {
        self.index
            .text_end_pos_by_open_idx(open_idx)
            .is_some_and(|end| end > text_pos)
    }

    /// Resolve a totally bare `-` sequence-item wrapper cursor to the cursor
    /// of its deferred (next-line) value.
    ///
    /// [`YamlElements::uncons_cursor`] deliberately leaves a bare `-` cursor
    /// pointed at the wrapper node rather than unwrapping it — `corpus_stats`
    /// counts bare-dash items by the cursor's position, so the wrapper must
    /// stay visible there. Everything else that reads a *property* of the
    /// item's value — its container-ness, fields/elements, anchor, explicit
    /// tag, style, or trailing comment — needs the wrapped value's own
    /// cursor instead, the same way [`Self::value`] already delegates to it
    /// for classification. Left unresolved, all of those read the wrapper's
    /// own BP node instead: it never carries a TY bit (so `is_container()` is
    /// always `false` regardless of what it wraps) and has exactly one
    /// child — the deferred value itself — so `first_child()` on it returns
    /// the mapping/sequence node in place of its own first field (#835).
    ///
    /// [`Self::anchor`], [`Self::explicit_tag`], [`Self::style`], and the
    /// `line_comment*` family deliberately do **not** call this internally
    /// (each reads `self.bp_pos`/`self.index` directly — see their own doc
    /// comments) since they're called on the hot per-field/per-item render
    /// path where the caller already resolved `self`; paying to resolve
    /// again there measured as a real streaming regression. Their callers
    /// resolve at their own cursor's extraction point instead — see
    /// `YamlElements`' `DocumentElements` impl. [`Self::first_child`]
    /// likewise does **not** self-resolve (this method's own `first_child()`
    /// call below would recurse), so a caller walking a value's
    /// fields/elements via `first_child()` — [`is_yaml_cursor_container`],
    /// [`Self::stream_yaml_value`]'s `Mapping` arm, `merge_sources`,
    /// [`Self::write_leading_anchor`] — must still call this explicitly.
    ///
    /// A no-op for every other cursor shape: already a container (including
    /// a same-line "compact" item, which `uncons_cursor` already unwraps), a
    /// scalar, or a childless/empty item — all return `self` unchanged.
    #[inline]
    fn resolve_bare_seq_item(&self) -> Self {
        if self.is_container() {
            return *self;
        }
        match self.text_position() {
            Some(text_pos) if starts_seq_entry(self.text, text_pos) => {
                self.first_child().unwrap_or(*self)
            }
            _ => *self,
        }
    }

    /// If `self` is a TY-less key-wrapper node around a flow collection mapping key (`{? {q: 1}: x}`,
    /// `{? [1]: x}`, `{{q: 1}: x}`, `[1]: x`, etc.), return the inner flow container cursor (#8585).
    #[inline]
    fn collection_key_container(&self) -> Option<Self> {
        if self.bp_pos == 0 || self.is_container() || self.is_alias() {
            return None;
        }
        let child = self.first_child().filter(YamlCursor::is_container)?;
        if child.next_sibling().is_some() {
            return None;
        }
        let text_pos = self.text_position()?;
        if text_pos >= self.text.len() || starts_seq_entry(self.text, text_pos) {
            return None;
        }
        Some(child)
    }

    /// If `self` is the inner flow container of a TY-less mapping-key wrapper node
    /// (`{? &k {q: 1}: x}`, `? !t [1]\n: x\n`), return the wrapper cursor (#8585).
    #[inline]
    fn key_wrapper_parent(&self) -> Option<Self> {
        if !self.is_container() {
            return None;
        }
        let parent = YamlCursor::parent(self)?;
        parent
            .collection_key_container()
            .is_some_and(|inner| inner.bp_pos == self.bp_pos)
            .then_some(parent)
    }

    /// The item wrapper this cursor is the content of, when it is an element of a
    /// sequence (#6736): `- a` / `# c` / `- b` has the `# c` on `b`'s content node, which is where a
    /// cursor handed out by `.[]`, `map(.)` or `sort` stands, so the comments between items are
    /// written from it. `None` for a mapping value, a document's own content and the root, none of
    /// which has a sequence item's head and foot to write.
    fn sequence_item_wrapper(&self) -> Option<Self> {
        // One flag on a document without a comment, which is what keeps this off its profile.
        if !self.index.has_comments() {
            return None;
        }
        let wrapper = self.parent()?;
        if wrapper.bp_pos == 0 || !self.index.is_seq_item(self.text, wrapper.bp_pos) {
            return None;
        }
        if wrapper.resolve_bare_seq_item().bp_pos != self.bp_pos {
            return None;
        }
        let owner = wrapper.parent()?;
        (owner.bp_pos != 0 && owner.is_container()).then_some(wrapper)
    }

    /// The span of the comment on the bare `-` of the sequence item this node is the value of, when
    /// it sits on the dash line ahead of the value (`- # m` / `  a: 1`): the comment yq moves off the
    /// dash (#4256, #7034). `None` for every other node, a same-line `- x # c` included.
    fn dash_line_comment_span(&self) -> Option<(usize, usize)> {
        if !self.index.has_comments() {
            return None;
        }
        let wrapper = self.parent()?;
        if wrapper.bp_pos == 0 || wrapper.resolve_bare_seq_item().bp_pos != self.bp_pos {
            return None;
        }
        let &(start, end) = self.index.get_line_comments(wrapper.bp_pos).first()?;
        ((start as usize) < self.text_position()?).then_some((start as usize, end as usize))
    }

    /// The comment on the bare `-` of an item whose block mapping or sequence value has this node as
    /// its first key or element (#7034), `#` and all, with the byte offset its text ends at: yq makes
    /// it that first child's head comment (`- # m` / `  a: 1` is `.[0].a | key | head_comment` =
    /// `"m"`), where the item itself has none. A flow value and a scalar value take the comment as
    /// their own head instead ([`Self::dash_comment_of_scalar_item`]). `None` for every other node.
    fn dash_comment_of_first_child(&self) -> Option<(&str, usize)> {
        // One flag on a document without a comment, which is what keeps this off its profile.
        if !self.index.has_comments() {
            return None;
        }
        let parent = self.parent()?;
        // A sequence element stands under its item wrapper; a mapping key right under the mapping.
        let (container, first) = match self.sequence_item_wrapper_of_value() {
            Some(wrapper) => {
                let sequence = wrapper.parent()?;
                (sequence, sequence.first_child()?.bp_pos == wrapper.bp_pos)
            }
            None => (parent, parent.first_child()?.bp_pos == self.bp_pos),
        };
        if !first
            || container.bp_pos == 0
            || !container.is_container()
            || container.style() == "flow"
        {
            return None;
        }
        let (start, end) = container.dash_line_comment_span()?;
        Some((core::str::from_utf8(&self.text[start..end]).ok()?, end))
    }

    /// The `-` wrapper of the sequence item this node is the value of, else `None`.
    fn sequence_item_wrapper_of_value(&self) -> Option<Self> {
        let wrapper = self.parent()?;
        (wrapper.bp_pos != 0
            && self.index.is_seq_item(self.text, wrapper.bp_pos)
            && wrapper.resolve_bare_seq_item().bp_pos == self.bp_pos)
            .then_some(wrapper)
    }

    /// Whether yq's head comment of this node, whose comment block ends at `block_end`, ends in a
    /// line break (#7034): one or more blank lines, and nothing else, lie between the block and the
    /// node. A sequence element is measured to its `-` when the block lies above the dash (`# c` /
    /// `` / `- v` has a blank line; `# c` / `-` / `  - v` has none), and to its value when the block
    /// follows the dash (`- # c` / `` / `  v`). yq's YAML writer prints no blank line there, so this
    /// is the comment's text only, which the caller adds unless its lines already end in a blank
    /// entry (a node at column 0 keeps the blank lines themselves, #4093).
    fn head_comment_break_after(&self, block_end: usize) -> bool {
        let Some(text_pos) = self.text_position() else {
            return false;
        };
        let own = self
            .index
            .property_start(self.bp_pos)
            .filter(|&p| p >= block_end && p < text_pos)
            .unwrap_or(text_pos);
        let pos = match self
            .sequence_item_wrapper_of_value()
            .and_then(|wrapper| wrapper.text_position())
        {
            Some(dash) if block_end <= dash => dash,
            _ => own,
        };
        let pos = self.blank_lines_end(block_end, pos);
        block_end < pos
            && self.text[block_end..pos]
                .iter()
                .all(u8::is_ascii_whitespace)
            && (blank_lines_between(self.text, block_end, pos) > 0
                || crlf_comment_blank_between(self.text, block_end, pos))
            || self.blank_line_before_first_marker(block_end, pos)
    }

    /// Behind a byte-order mark, the block above a first document's `---` marker keeps the line break a
    /// blank line leaves under it in yq's head comment of the node under the marker (#7084: `# c` /
    /// blank / `---` / `a: 1` is `c\n` on `.a`'s key), where the marker itself is no part of the text.
    fn blank_line_before_first_marker(&self, block_end: usize, pos: usize) -> bool {
        if !self.index.after_bom() || block_end >= pos {
            return false;
        }
        let gap = &self.text[block_end..pos];
        let mut marker = None;
        let mut at = 0;
        for line in gap.split(|&b| b == b'\n') {
            if let Some(&first) = line.iter().find(|b| !matches!(b, b' ' | b'\t' | b'\r')) {
                if marker.is_some() && first == b'#' {
                    // Comments under the marker that moved to the node's foot or were dropped
                    // before a flow collection (#7089) still lie in `gap`.
                } else if marker.is_none() && is_marker_line(line) {
                    marker = Some(at);
                } else {
                    return false;
                }
            }
            at += line.len() + 1;
        }
        marker.is_some_and(|marker| {
            blank_lines_between(self.text, block_end, block_end + marker) > 0
                || crlf_comment_blank_between(self.text, block_end, block_end + marker)
        })
    }

    /// The comment on the bare `-` of the sequence item this cursor is the value of (#4256):
    /// `- # own` / `  c: 2`. It lives on the item's wrapper node, which a navigation such as
    /// `.a[1]` steps past, so it is read from the parent: the parent is that wrapper exactly when
    /// resolving it lands on this cursor. `None` for every other node.
    pub fn dash_wrapper_comment(&self) -> Option<String> {
        let wrapper = self.parent()?;
        let comment = wrapper.line_comment_raw()?;
        (wrapper.resolve_bare_seq_item().bp_pos == self.bp_pos).then(|| comment.to_string())
    }

    /// Raw byte span of [`Self::dash_wrapper_comment`], for ordering it against standalone head
    /// comments above and below the dash (#8783).
    fn dash_wrapper_comment_span(&self) -> Option<(u32, u32)> {
        let wrapper = self.parent()?;
        let span = *self.index.get_line_comments(wrapper.bp_pos).first()?;
        (wrapper.resolve_bare_seq_item().bp_pos == self.bp_pos).then_some(span)
    }

    /// Whether `write_leading_anchor` ends this container's anchor/tag with a line break: it has
    /// one and is not flow style (a flow container's `&x [..]` stays on one line).
    fn anchor_or_tag_on_own_line(&self) -> bool {
        let this = self.resolve_bare_seq_item();
        this.is_container()
            && (this.anchor().is_some() || this.explicit_tag_at(None).is_some())
            && this.style() != "flow"
    }

    /// Parse an alias value from text position.
    fn parse_alias_value(&self, text_pos: usize) -> YamlValue<'a, W> {
        // Extract anchor name from text (skip the `*`)
        let start = text_pos + 1;
        let mut end = start;
        while end < self.text.len() {
            match self.text[end] {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' => end += 1,
                _ => break,
            }
        }

        let anchor_name = match core::str::from_utf8(&self.text[start..end]) {
            Ok(s) => s,
            Err(_) => return YamlValue::Error("invalid UTF-8 in anchor name"),
        };

        // Resolve the alias to its target. For an index from `YamlIndex::build`
        // this is always `Some`: an alias naming an anchor that is not in scope
        // fails the build (#372), so no alias node reaches here unresolved.
        // `resolve_alias` stays fallible because it is public and takes an
        // arbitrary BP position, which need not be an alias at all.
        let target = self.index.resolve_alias(self.bp_pos, self.text);

        YamlValue::Alias {
            anchor_name,
            target,
        }
    }

    /// Follows a chain of `Alias` nodes to its final non-alias *value*,
    /// iteratively rather than recursively (#1191 code review, fixing a
    /// real stack-overflow DoS in `as_str()`'s own alias resolution -- see
    /// `MAX_ALIAS_CHAIN_DEPTH`'s doc comment for the full rationale). `self`
    /// need not itself be an alias -- returns `self.value()` unchanged
    /// (zero hops) if it isn't, so a call site can invoke this
    /// unconditionally on a resolved `Alias` target rather than checking
    /// first. Returns the resolved value directly rather than a cursor to
    /// it, since every call site wants the value and the loop's own
    /// exit check has already computed it once -- returning a cursor here
    /// would make each call site recompute the same `.value()` a second
    /// time (#1191 code review, efficiency finding: this is a real,
    /// unconditional cost on every aliased call, not just long chains).
    ///
    /// Returns `None` only for a dangling (unresolvable) target.
    /// `#[track_caller]`, matching this crate's convention for every other
    /// panicking depth guard -- though today's one call site is inside an
    /// `Option::and_then` closure, which stops a `#[track_caller]` location
    /// from propagating any further than that closure's own call to this
    /// method, not out to whatever external code ultimately triggered it.
    #[track_caller]
    pub(crate) fn resolve_alias_chain(&self) -> Option<YamlValue<'a, W>> {
        let mut current = *self;
        let mut depth = 0usize;
        loop {
            let value = current.value();
            let YamlValue::Alias { target, .. } = value else {
                return Some(value);
            };
            assert_depth(depth, MAX_ALIAS_CHAIN_DEPTH);
            depth += 1;
            current = target?;
        }
    }

    /// Follows a chain of `Alias` nodes to the *cursor* of its final
    /// non-alias target, iteratively rather than recursively (#1193, PR
    /// #1314) -- the cursor-returning sibling of `resolve_alias_chain`
    /// above (a private method, not linkable from this public one), for
    /// callers that need to re-invoke a cursor method on the
    /// resolved target (`stream_json_value`, `write_json_to`, `tag`)
    /// rather than just the resolved value. `self` need not itself be an
    /// alias -- returns `self` unchanged (zero hops) if it isn't.
    ///
    /// Deliberately its own loop, not composed with `resolve_alias_chain`
    /// in *either* direction, both for the same reason (avoiding a
    /// redundant `.value()` call -- `#1191`'s own review already
    /// established this cost is real and unconditional, not just on long
    /// chains): `resolve_alias_chain` couldn't hand back a cursor even if
    /// asked (its loop discards `current` once it has computed
    /// `current.value()`, by design), and this method can't be *defined*
    /// via `resolve_alias_chain().map(|_| cursor)` either, for the same
    /// reason in reverse -- there is no cursor left to map from by the
    /// time that method returns.
    ///
    /// This method's own call sites (6 as of #1645's `is_falsy`) still pay
    /// a version of that same cost: each calls `resolved.<method>(...)`,
    /// and every one of those methods opens with its own
    /// `match self.value() {...}` -- so `.value()` on the terminal cursor
    /// is computed once by this loop's exit check (and discarded) and once
    /// more by the method the caller invokes. Unlike `resolve_alias_chain`'s
    /// callers, there is no way to avoid this without threading an
    /// already-computed `YamlValue` through otherwise-cursor-only method
    /// signatures -- accepted as a real but small (non-chain-scaling) cost,
    /// not benchmarked separately from the fix as a whole.
    ///
    /// A `pub`, not `pub(crate)`, visibility (unlike its sibling): the CLI's
    /// own materializing walk (`yaml_to_owned_value` in
    /// `src/bin/succinctly/yq_runner.rs`, a separate binary crate) called
    /// this directly until #2664 folded it onto the library's walk, and its
    /// alias-write gate calls it since #9321.
    ///
    /// Returns `None` only for a dangling (unresolvable) target. Panics
    /// past `MAX_ALIAS_CHAIN_DEPTH` (both private, not linkable from this
    /// public method), mirroring every other depth ceiling in this crate
    /// via the shared `assert_depth` -- the loop itself costs O(1) stack
    /// regardless of chain length, so this bound exists purely to cap the
    /// CPU time one call can be forced to spend on a pathologically long,
    /// adversarially crafted chain. `#[track_caller]`, matching
    /// `resolve_alias_chain`'s own convention (and this crate's general
    /// one, #1020 code review) so a panic through any of this method's 5
    /// call sites is attributable rather than collapsing to this shared
    /// loop's own line.
    #[track_caller]
    pub fn resolve_alias_target_cursor(&self) -> Option<Self> {
        let mut current = *self;
        let mut depth = 0usize;
        while let YamlValue::Alias { target, .. } = current.value() {
            assert_depth(depth, MAX_ALIAS_CHAIN_DEPTH);
            depth += 1;
            current = target?;
        }
        Some(current)
    }

    /// Whether an alias stands anywhere inside this node (#9321). The node itself being one does
    /// not count.
    pub fn holds_alias(&self) -> bool {
        self.index
            .bp()
            .find_close(self.bp_pos)
            .is_some_and(|close| self.index.has_alias_between(self.bp_pos, close))
    }

    /// Skip past a leading `&anchor` and/or `!tag` (either order, each at
    /// most once) and any following whitespace.
    ///
    /// Anchor syntax: `&name` where name can contain alphanumerics, underscores,
    /// hyphens, and colons.
    ///
    /// A key's or value's BP node can be opened *before* its property is
    /// consumed (`record_key_tag`/`record_key_anchor`'s `bp_pos - 1`
    /// convention in `parser.rs`), so the node's recorded text span still
    /// starts at the property text — this is where that gets stripped away
    /// at decode time. `parser.rs`'s `parse_node_properties` is the
    /// parse-time analogue for nodes whose BP opens *after* property
    /// consumption (#224 generalized this from anchor-only).
    ///
    /// Returns the position of the first non-whitespace character after the
    /// last property, or the end of text if nothing follows.
    fn skip_properties_and_whitespace(&self, start: usize) -> usize {
        let mut pos = start;
        loop {
            match self.text.get(pos) {
                Some(b'&') => {
                    // Use the parser's anchor scanner so a mapping colon (`&a: |2-`) stops the
                    // anchor name rather than being consumed into it (#8822).
                    pos = super::simd::parse_anchor_name(self.text, pos + 1);
                }
                Some(b'!') => {
                    let (end, _) = super::parser::scan_tag_extent(self.text, pos);
                    pos = end;
                }
                _ => break,
            }
            while pos < self.text.len() && matches!(self.text[pos], b' ' | b'\t') {
                pos += 1;
            }
        }
        pos
    }

    /// Parse block scalar header (chomping and explicit indentation indicators).
    /// Returns (ChompingIndicator, Option<explicit_indent>).
    fn parse_block_header(&self, indicator_pos: usize) -> (ChompingIndicator, Option<u8>) {
        let mut pos = indicator_pos + 1;
        let mut chomping = ChompingIndicator::Clip;
        let mut explicit_indent = None;

        // Check next 2 characters for chomping and indent indicators
        for _ in 0..2 {
            if pos >= self.text.len() {
                break;
            }
            match self.text[pos] {
                b'-' => {
                    chomping = ChompingIndicator::Strip;
                    pos += 1;
                }
                b'+' => {
                    chomping = ChompingIndicator::Keep;
                    pos += 1;
                }
                b'1'..=b'9' => {
                    explicit_indent = Some(self.text[pos] - b'0');
                    pos += 1;
                }
                _ => break,
            }
        }
        (chomping, explicit_indent)
    }

    fn compute_line_indent_static(text: &[u8], pos: usize) -> usize {
        // Find start of line
        let mut line_start = pos;
        while line_start > 0 && !is_line_break(text[line_start - 1]) {
            line_start -= 1;
        }

        // Count spaces at start of line (tabs don't count as indentation in YAML)
        let mut indent = 0;
        while line_start + indent < text.len() && text[line_start + indent] == b' ' {
            indent += 1;
        }
        indent
    }

    /// Compute base indent for multi-line plain scalar decoding.
    /// Returns the indent of the current line (spaces at start of line).
    /// This is a simplified version used when we already have the end position.
    fn compute_scalar_base_indent(&self, value_pos: usize) -> usize {
        // Find start of current line
        let mut line_start = value_pos;
        while line_start > 0 && !is_line_break(self.text[line_start - 1]) {
            line_start -= 1;
        }

        // Compute line indent (spaces at start of line)
        Self::compute_line_indent_static(self.text, line_start)
    }

    /// Check if a position is inside a flow context (inside `[]` or `{}`).
    /// Returns true if there's an unmatched `[` or `{` before the position.
    ///
    /// No longer dead code as of #434: `find_scalar_end` (a live path) calls
    /// this directly.
    fn is_in_flow_context(&self, pos: usize) -> bool {
        // Find start of line containing pos
        let mut line_start = pos;
        while line_start > 0 && !is_line_break(self.text[line_start - 1]) {
            line_start -= 1;
        }

        // Fast path: check if current line has any flow markers at all.
        // If no [ or { on this line, and we're not continuing from a previous line's
        // flow context, we can skip the expensive scan.
        let has_flow_marker_on_line = self.text[line_start..pos]
            .iter()
            .any(|&b| matches!(b, b'[' | b'{'));

        // If no flow markers on this line, check if we need to look back.
        // A multiline flow context would have a flow marker on a previous line.
        if !has_flow_marker_on_line {
            // Quick check: scan back at most 256 bytes for any [ or {
            // If there are no flow openers in the recent context, we're not in flow.
            let quick_start = line_start.saturating_sub(256);
            let found_opener = self.text[quick_start..line_start]
                .iter()
                .any(|&b| matches!(b, b'[' | b'{'));
            if !found_opener {
                return false;
            }
        }

        // Full scan needed - there might be flow context
        // Scan back up to 4KB or start of text
        let scan_start = if line_start > 4096 {
            let mut start = line_start.saturating_sub(4096);
            while start > 0 && !is_line_break(self.text[start - 1]) {
                start -= 1;
            }
            start
        } else {
            0
        };

        let mut depth = 0i32;
        let mut in_double_quote = false;
        let mut in_single_quote = false;
        let mut i = scan_start;

        while i < pos {
            let byte = self.text[i];

            if in_double_quote {
                if byte == b'\\' && i + 1 < pos {
                    i += 2;
                    continue;
                }
                if byte == b'"' {
                    in_double_quote = false;
                }
            } else if in_single_quote {
                if byte == b'\'' {
                    if i + 1 < pos && self.text[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    in_single_quote = false;
                }
            } else {
                match byte {
                    b'"' => in_double_quote = true,
                    b'\'' => in_single_quote = true,
                    b'[' | b'{' => depth += 1,
                    b']' | b'}' => depth -= 1,
                    _ => {}
                }
            }
            i += 1;
        }

        depth > 0
    }

    /// Find the end of a single-line unquoted scalar (stops at a line break).
    fn find_scalar_end(&self, start: usize) -> usize {
        // ns-plain-char only reserves `,`/`]`/`}` inside a flow collection; in
        // block context they're ordinary scalar content (e.g. `note: a, b`).
        // Breaking on them unconditionally made this function (used only by
        // `at_offset`/`yq-locate`) truncate any block-context scalar
        // containing one of these bytes, while `syq`/`yq` printed the value
        // in full — an eval/locate divergence in the #370 shape, just
        // reached via flow-indicator bytes instead of a missing tab (#434).
        let in_flow = self.is_in_flow_context(start);
        let mut end = start;
        while end < self.text.len() {
            match self.text[end] {
                // Block context delimiters
                b'\n' | b'\r' => break,
                b'#' => {
                    // # preceded by white space is a comment; otherwise it's
                    // part of the scalar (ns-plain-char admits a `#` that is
                    // not preceded by white space, e.g. `a#b`).
                    if end > start && matches!(self.text[end - 1], b' ' | b'\t') {
                        break;
                    }
                    end += 1;
                }
                // Flow context delimiters - only terminate in flow context
                b',' | b']' | b'}' if in_flow => break,
                b':' => {
                    // Colon followed by white space, a line break, or EOF ends
                    // the scalar. The tab is not optional: this is the same
                    // terminator set `parse_unquoted_key` uses, and dropping it
                    // here made `a:\t1` — legal YAML — report a byte range that
                    // ran to end of input (#370).
                    if end + 1 >= self.text.len() {
                        // Colon at EOF - this is a key separator
                        break;
                    }
                    if matches!(self.text[end + 1], b' ' | b'\t' | b'\n' | b'\r') {
                        break;
                    }
                    end += 1;
                }
                _ => end += 1,
            }
        }
        // Trim trailing white space, tab included: this re-derives the extent
        // the parser already trimmed, so the two must agree on what separation
        // is, or `yq-locate` reports `a\t` for a key `yq` prints as `a` (#370).
        while end > start && matches!(self.text[end - 1], b' ' | b'\t' | b'\r') {
            end -= 1;
        }
        end
    }

    /// Get children of this cursor for traversal.
    #[inline]
    pub fn children(&self) -> YamlChildren<'a, W> {
        YamlChildren {
            current: self.first_child(),
        }
    }

    /// Get the raw bytes for this YAML value.
    pub fn raw_bytes(&self) -> Option<&'a [u8]> {
        let start = self.text_position()?;
        let end = if self.is_container() {
            // For containers, find the closing position
            let close_bp = self.index.bp().find_close(self.bp_pos)?;
            let close_rank = self.index.bp().rank1(close_bp);
            self.index.ib_select1_from(close_rank, close_rank / 8)? + 1
        } else {
            // For scalars, find the value end
            match self.text.get(start)? {
                b'"' => self.find_double_quote_end(start),
                b'\'' => self.find_single_quote_end(start),
                _ => self.find_scalar_end(start),
            }
        };
        Some(&self.text[start..end.min(self.text.len())])
    }

    fn find_double_quote_end(&self, start: usize) -> usize {
        let mut i = start + 1;
        while i < self.text.len() {
            match self.text[i] {
                b'"' => return i + 1,
                b'\\' => i += 2,
                _ => i += 1,
            }
        }
        self.text.len()
    }

    fn find_single_quote_end(&self, start: usize) -> usize {
        let mut i = start + 1;
        while i < self.text.len() {
            if self.text[i] == b'\'' {
                if i + 1 < self.text.len() && self.text[i + 1] == b'\'' {
                    i += 2; // Escaped single quote
                } else {
                    return i + 1;
                }
            } else {
                i += 1;
            }
        }
        self.text.len()
    }

    /// Convert this YAML value directly to a JSON string.
    ///
    /// This streams directly from the YAML cursor to JSON output without
    /// building an intermediate DOM. Much more efficient than converting
    /// to OwnedValue first.
    ///
    /// Note: This outputs the raw structure including the document wrapper array.
    /// For yq-style output (unwrapping single documents), use `to_json_document()`.
    pub fn to_json(&self) -> String {
        let mut output = String::new();
        self.write_json_to(&mut output);
        output
    }

    /// Convert YAML to JSON, unwrapping single documents.
    ///
    /// If the root is a single-document array `[doc]`, returns just `doc` as JSON.
    /// If there are multiple documents, returns the array `[doc1, doc2, ...]`.
    /// This matches yq's behavior.
    pub fn to_json_document(&self) -> String {
        let mut output = String::new();

        // Check if this is the root document array with a single document
        if self.bp_pos == 0 {
            if let YamlValue::Sequence(elements) = self.value() {
                if let Some((first_cursor, rest)) = elements.uncons_cursor() {
                    if rest.uncons_cursor().is_none() {
                        // Single document - output it directly without array
                        // wrapper. Via the cursor, not the extracted
                        // `YamlValue`: the document's own tag lives on its
                        // cursor's `bp_pos` (#224).
                        first_cursor.write_json_to(&mut output);
                        return output;
                    }
                }
            }
        }

        // Multiple documents or not at root - output as-is
        self.write_json_to(&mut output);
        output
    }

    /// Stream YAML as JSON directly to a writer without intermediate String allocation.
    ///
    /// This is the most memory-efficient way to output JSON for large YAML files.
    /// Uses `core::fmt::Write` for `no_std` compatibility.
    ///
    /// # Example
    /// ```ignore
    /// use std::io::Write;
    /// let mut output = Vec::new();
    /// // Wrap std::io::Write in a fmt::Write adapter
    /// struct FmtWriter<W>(W);
    /// impl<W: std::io::Write> core::fmt::Write for FmtWriter<W> {
    ///     fn write_str(&mut self, s: &str) -> core::fmt::Result {
    ///         self.0.write_all(s.as_bytes()).map_err(|_| core::fmt::Error)
    ///     }
    /// }
    /// cursor.stream_json(&mut FmtWriter(&mut output), IndentSpec::COMPACT, false).unwrap();
    /// ```
    ///
    /// - `indent`: indentation width/unit (`IndentSpec::COMPACT` for compact)
    /// - `sort_keys`: sort mapping keys before writing (`-S`/`--sort-keys`)
    ///
    /// An alias to a node outside this one is written as that node is, its `<<` entries unmerged,
    /// as yq writes it (#8669); [`Self::to_json`] merges through it.
    pub fn stream_json<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        let mut walk = JsonWalk::new(self, true);
        precheck_json_merge_sources(*self, &mut walk)?;
        self.stream_json_value(out, 0, indent.width, indent.unit, sort_keys, &mut walk)
    }

    /// Stream YAML as JSON, unwrapping single documents (matches yq behavior).
    ///
    /// If the root is a single-document array `[doc]`, outputs just `doc` as JSON.
    /// If there are multiple documents, outputs the array `[doc1, doc2, ...]`.
    ///
    /// - `indent`: indentation width/unit (`IndentSpec::COMPACT` for compact)
    /// - `sort_keys`: sort mapping keys before writing (`-S`/`--sort-keys`)
    pub fn stream_json_document<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        // Check if this is the root document array with a single document
        if self.bp_pos == 0 {
            if let YamlValue::Sequence(elements) = self.value() {
                if let Some((first_cursor, rest)) = elements.uncons_cursor() {
                    if rest.uncons_cursor().is_none() {
                        // Single document - output it directly without array
                        // wrapper. Via the cursor, not the extracted
                        // `YamlValue`: the document's own tag lives on its
                        // cursor's `bp_pos` (#224).
                        let mut walk = JsonWalk::new(&first_cursor, true);
                        precheck_json_merge_sources(first_cursor, &mut walk)?;
                        return first_cursor.stream_json_value(
                            out,
                            0,
                            indent.width,
                            indent.unit,
                            sort_keys,
                            &mut walk,
                        );
                    }
                }
            }
        }

        // Multiple documents or not at root - output as-is
        let mut walk = JsonWalk::new(self, true);
        precheck_json_merge_sources(*self, &mut walk)?;
        self.stream_json_value(out, 0, indent.width, indent.unit, sort_keys, &mut walk)
    }

    /// Stream this cursor's value as YAML.
    ///
    /// - `indent`: indentation width/unit (`IndentSpec::COMPACT` for flow style)
    /// - `sort_keys`: sort mapping keys before writing (`-S`/`--sort-keys`)
    ///
    /// This enables M2.5 streaming optimization for YAML output format,
    /// allowing navigation query results to be written directly without
    /// materializing OwnedValue.
    pub fn stream_yaml<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        // `self` is a navigated query result here (see this method's own
        // doc comment) and so can itself be an unresolved bare-`-`
        // sequence-item wrapper (e.g. `.[0]` on a document whose item 0
        // uses the dash-alone style) — resolve once and reuse for both
        // calls below, rather than relying on `stream_yaml_value`'s
        // `Mapping` arm to notice on every recursive call (#835).
        let self_ = self.resolve_bare_seq_item();
        let _alias_floor = AliasFloorGuard::enter(&self_);
        self_.write_leading_anchor(out)?;
        self_.stream_yaml_value(out, "", indent.width, indent.unit, sort_keys, false)
    }

    /// Like [`Self::stream_yaml`], but also appends this cursor's own
    /// trailing comment (#710) - for callers displaying this cursor's value
    /// as an entire document (identity), as opposed to a bare navigated
    /// result. `stream_yaml_value`'s Mapping/Sequence arms already append
    /// each *child's* own comment as they recurse, but nothing does that for
    /// the outermost value, since every recursive call goes straight to the
    /// private `stream_yaml_value` rather than back through a public entry
    /// point.
    ///
    /// This must stay separate from `stream_yaml` rather than folded into
    /// it: real `yq` keeps a comment when redisplaying the whole document
    /// unmodified, but drops it when the very same node is extracted alone
    /// via field/index navigation (`.a` on `a: 1 # keep this` outputs a bare
    /// `1`, no comment - verified against the pinned real `yq` binary).
    /// `stream_yaml_as_document` (not the bare `stream_yaml`) is what
    /// `GenericResult::stream_yaml`'s `OneCursor`/`ManyCursor` arms actually
    /// call for those navigated results too (#793a), so both the whole
    /// document and a navigated field/index share the exact same root
    /// special-casing below - a bare `stream_yaml` call is only reached by
    /// paths that were never a query result's own top level to begin with.
    ///
    /// Scalar/null/alias document roots are excluded even here: verified
    /// against the pinned real `yq` binary, a bare scalar document
    /// (`42 # trailing`) drops its own trailing comment from output, even
    /// though `line_comment` still returns it - real `yq`'s own quirk, not a
    /// succinctly gap, so replicated rather than "fixed" into a new
    /// divergence. Only `Mapping`/`Sequence` roots (e.g. `[1, 2, 3] # c`)
    /// keep it.
    ///
    /// A scalar root also drops all of its own *styling* (quotes, `|`/`>`
    /// block-scalar indicators) - issue #852, verified against the pinned
    /// real `yq` binary: `printf '"hi"\n' | yq '.'` prints bare `hi`, and
    /// `printf 'a: "hi"\nb: 1\n' | yq '.a'` prints bare `hi` too, even
    /// though the very same string nested under a key keeps its quotes.
    /// Unlike the comment case, this applies to every ambiguous case too
    /// (a quoted `"true"`/`"- foo"` root prints bare `true`/`- foo`, not
    /// re-quoted for safety) - there's no sibling content at the document
    /// root for an unquoted `true`/`- foo` to be confused with, so nothing
    /// needs protecting. `Null`/`Alias` roots have no style to drop in the
    /// first place (`null`/`*name` render identically either way), so only
    /// `String` needs its own branch here instead of going through
    /// `stream_yaml_value`'s normal quoting logic at all.
    pub fn stream_yaml_as_document<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        // See `stream_yaml` (#835): resolve once, reuse throughout, rather
        // than relying on each downstream read to notice a bare-dash
        // wrapper on its own.
        let self_ = self.resolve_bare_seq_item();
        // Standalone comments around a *document* (#2795): its leading
        // block prints above it and its foot (below) prints after it, but
        // only when the result is a document's own content node -- a
        // navigated child (`yq '.a'` on `# h\na: 1`) prints without its
        // head or foot, measured against real yq. The *first* document
        // additionally re-emits the verbatim header real yq's default
        // `--header-preprocess` slurps (blank lines and an explicit `---`
        // included, see `yq_header_len`), which covers its leading comment
        // block too -- the returned offset keeps the block from printing
        // twice -- for *every* document, since the header runs past a
        // leading `---` and can swallow a second document's own leading
        // block (`#c1\n---\n# c2\nb: 2` is one header in real yq; #2795's
        // fuzz caught `# c2` printing twice). A JSON-sourced index
        // (`-p json`) never has a header: real yq only preprocesses one
        // for its YAML decoder.
        let is_document = self_.is_document_content();
        // A scalar/null/alias root's head is only kept on the *first*
        // document -- the `--header-preprocess` header covers that case
        // regardless of kind. A later document's scalar root drops its
        // head entirely, not just its foot (verified against pinned yq:
        // `1\n---\n# lead\n42\n# foot\n` prints `1\n---\n42`, dropping
        // `# lead` too, where a first-document scalar root keeps its head
        // -- `# lead\n1\n# foot\n` prints `# lead\n1`). A collection root
        // keeps both on every document (see the `is_collection_root` guard
        // on the foot below). Resolving the alias target here (rather than
        // after printing the value, as before) just moves an existing,
        // side-effect-free computation earlier so its kind is known before
        // deciding whether to print the head at all.
        let resolved = self_.resolve_alias_target_cursor().unwrap_or(self_);
        // #8492: the result is the node printed, the alias's target for an alias root.
        let _alias_floor = AliasFloorGuard::enter(&resolved);
        let value = resolved.value();
        let is_collection_root = matches!(value, YamlValue::Mapping(_) | YamlValue::Sequence(_));
        let mut dash_span: Option<(u32, u32)> = None;
        // #8498: a collection that is a sequence item keeps the item's head and foot comments when
        // it is printed as its own result; a scalar item's are dropped, as yq drops them. Held as
        // the wrapper's and the item's own positions: the comments stay on an alias item.
        let item = if !is_document && is_collection_root {
            self_
                .sequence_item_wrapper()
                .map(|wrapper| (wrapper.bp_pos, self_.bp_pos))
        } else {
            None
        };
        if is_document {
            self_.write_document_head(out, is_collection_root)?;
        } else if is_collection_root {
            // #4256: a container that is a bare-dash item's value prints the comment after its
            // dash as a head line (`.a[1]` on `- # own` / `  c: 2` is `# own` / `c: 2` in yq);
            // a scalar item's comment is dropped, as yq drops it.
            dash_span = self_.dash_wrapper_comment_span();
            // yq puts a block container's anchor/tag line *above* those comments, and a flow
            // container's comments above its `&x [..]` line.
            if !self_.anchor_or_tag_on_own_line() {
                if let Some((wrapper_bp, item_bp)) = item {
                    self_.write_item_head_comments_with_dash(
                        out,
                        "",
                        wrapper_bp,
                        item_bp,
                        dash_span.take(),
                    )?;
                } else {
                    // #8783: a non-document collection outside a block sequence (a flow value
                    // below its key, anchored/tagged/aliased included, or a flow-sequence
                    // element) prints its own head comments above it.
                    self_.write_head_comments_at(out, "", self_.bp_pos)?;
                }
            }
        }
        // #1350 code review: `write_leading_anchor` must run *before*
        // resolving a root alias below, not after -- the target's own
        // `&anchor` belongs to the target's own identity, not to this
        // alias's. Resolving first and then calling `write_leading_anchor`
        // on the resolved cursor printed the *target's* anchor as if it
        // were this result's own (`succinctly yq '.b'` on `a: &x {k: 1}` /
        // `b: *x` streamed a spurious leading `&x`, where `-P '.b'` -- and
        // real yq's own root-alias handling, see the #763 comment below --
        // print none). An alias node itself never carries an anchor of its
        // own (#1374 rejects `&anchor *alias` at parse time), so calling
        // this on the pre-resolution cursor is always a no-op when `self_`
        // is an alias, exactly as needed.
        self_.write_leading_anchor(out)?;
        if self_.anchor_or_tag_on_own_line() {
            if let Some((wrapper_bp, item_bp)) = item {
                self_.write_item_head_comments_with_dash(
                    out,
                    "",
                    wrapper_bp,
                    item_bp,
                    dash_span.take(),
                )?;
            }
        }
        // #8783: fallback for a flow collection whose deferred lines are not recorded on the node
        // itself (e.g. inside a flow mapping, `{a:\n  # h\n  []}`).
        if !is_document
            && is_collection_root
            && item.is_none()
            && resolved.style() == "flow"
            && self_.alias().is_none()
            && self_.anchor().is_none()
            && self_.explicit_tag_at(None).is_none()
        {
            for line in resolved.deferred_head_comment_lines() {
                out.write_str(&line)?;
                out.write_char('\n')?;
            }
        }
        // #1350: a bare alias *root* (`succinctly yq '.b'` on `b: *x`) used
        // to stream `*x` literally -- unlike every non-root alias, which
        // `stream_yaml_value` resolves normally as part of its parent. A
        // root `*name` can never survive `enforce_anchor_soundness` (the DOM
        // path this is meant to agree with, per that function's own doc
        // comment): its `&name` would have to sit inside the alias's own
        // subtree, which is impossible (a cyclic anchor is rejected at
        // index build). So the DOM path always resolves a root alias to its
        // target instead of printing the mark, and this streaming path
        // should too. `resolve_alias_target_cursor` is a no-op (single
        // `.value()` check, no chain walk) when `self_` isn't an alias.
        // Already resolved above (`resolved`/`value`) to decide whether to
        // print the head comment; reused here rather than resolved twice.
        let orig_self = self_;
        let self_ = resolved;
        if let YamlValue::String(s) = &value {
            // #5416: yq prints a scalar result bare, with no YAML around it to color.
            let _region = RegionGuard::enter(StreamRegion::RawScalar);
            // #1615: this root-scalar shortcut bypasses `stream_yaml_value`/
            // `stream_yaml_string_value` entirely (see this function's own doc
            // comment), so it needs its own copy of their decode-failure
            // check too -- otherwise the single most common navigated shape,
            // `yq '.b'` on an undecodable scalar, keeps printing `""` at exit
            // 0 while `yq -o=json '.b'` on the same document raises. This is a
            // *value* position (the whole output is this scalar), so it
            // raises; the mapping-key convention (#1642) does not apply.
            let str_val = s.as_str().map_err(decode_failure)?;
            // #996: this root-scalar shortcut bypasses `stream_yaml_value`/
            // `stream_yaml_string_value` entirely (see this function's own
            // doc comment on why -- #852's "a scalar root drops its own
            // styling"), so it needs its own copy of the same
            // canonicalize-aware check, or a JSON-sourced float navigated
            // out as a standalone result (`.b`, not nested under a parent
            // Mapping/Sequence) would echo its raw spelling unchanged.
            //
            // `s.is_unquoted()` gating is required, not optional: `s` here
            // is any `YamlValue::String` regardless of quoting style, and
            // `resolve_plain` documents itself as only meaningful for a
            // plain (unquoted) scalar. Without this check, a genuinely
            // quoted JSON *string* that happens to look numeric (`"1.50"`)
            // got its quotes silently dropped and its type corrupted into
            // a bare float (`1.5`) -- caught in review before merge.
            if s.is_unquoted() {
                if let Some(number) = json_sourced_canonical_float(
                    resolve_plain(&str_val),
                    &str_val,
                    self_.index.canonicalize_numbers(),
                ) {
                    return Ok(number.write(out)?);
                }
            }
            out.write_str(&str_val)?;
        } else if !matches!(value, YamlValue::Null) {
            // #2795 review: a `Null` reaching this point is never an
            // explicit `null`/`~` keyword (those decode as `YamlValue::String`
            // and take the arm above, preserving their raw spelling) -- per
            // `YamlCursor::value`'s own doc comment, `Null` is produced only
            // when there is genuinely no source text at this position
            // (`text_pos >= self.text.len()`), i.e. a synthesized-absent
            // document root: `end_document`'s null for a bare `---`/comment-
            // only stream with nothing after it. Real yq's printer omits the
            // value line entirely for that document (`# c\n` under `.` prints
            // just `# c`, `---\n` prints just `---`), never the literal text
            // `null` -- confirmed live against v4.53.3. A `Null` nested
            // *inside* a container (`a: [null, 1]`) never reaches this
            // function at all (it streams through `stream_yaml_value`'s own
            // block/flow loops), so this only ever suppresses a whole-result
            // synthesized absence, not a real nested null.
            self_.stream_yaml_value(out, "", indent.width, indent.unit, sort_keys, false)?;
        }
        if is_collection_root {
            let alias_comment = (orig_self.bp_pos != self_.bp_pos)
                .then(|| orig_self.line_comment_raw())
                .flatten();
            if let Some(alias_comment) = alias_comment {
                // #8483: an expanded root alias keeps its own line comment (agreeing with
                // `NodeMeta::drop_alias(true)` on the DOM route): inline on a flow collection
                // (`{p: 1} # line of alias`), and on its own line below a block collection so it
                // does not collide with the last child's line. Without a comment of its own, it
                // falls back to the target's line comment as before (#8521).
                if self_.style() == "flow" {
                    write_node_line_comments(out, "", &orig_self)?;
                } else {
                    out.write_char('\n')?;
                    out.write_str(alias_comment)?;
                    let further = orig_self.line_comments_raw().skip(1);
                    write_extra_line_comments(out, "", further, false)?;
                }
            } else {
                write_node_line_comments(out, "", &self_)?;
            }
            // The document's own foot comment (#2795): a block at the end
            // of the document that a blank line detached from its last
            // key/item. Real yq prints it after a collection root only --
            // a scalar root's foot is silently dropped (`# lead\n42\n# foot`
            // prints `# lead\n42`, measured), so it is inside this guard.
            if is_document {
                // #5416: yq adds these to the text it colors, in grey of its own.
                let _region = RegionGuard::enter(StreamRegion::TrailingContent);
                self_.write_foot_comments_at(out, "", self_.bp_pos)?;
            } else if let Some((wrapper_bp, item_bp)) = item {
                self_.write_item_foot_comments_at(out, "", wrapper_bp, item_bp)?;
            } else {
                orig_self.write_foot_comments_at(out, "", orig_self.bp_pos)?;
            }
        }
        Ok(())
    }

    /// What stands above a document's own content: the header yq slurps off the first document,
    /// then its leading comment block. `keep_head` writes that block wherever the document stands;
    /// without it only the first document writes it, and not behind a byte-order mark, where no
    /// header holds the block and a printed scalar root drops it as a later document's does
    /// (#7084). A printed collection keeps it, and so does an encoded scalar (#8662).
    fn write_document_head<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        keep_head: bool,
    ) -> core::fmt::Result {
        let is_first_document = self.bp_pos == FIRST_DOCUMENT_BP;
        if is_first_document {
            // #5416: yq keeps this header apart from the document, so a colorizer must too.
            let _region = RegionGuard::enter(StreamRegion::LeadingContent);
            write_yq_header(out, self.text, self.index)?;
        }
        if (is_first_document && !self.index.after_bom()) || keep_head {
            self.write_head_comments_at(out, "", self.bp_pos)?;
        }
        Ok(())
    }

    /// True when [`Self::stream_yaml_as_document`]'s entire identity output
    /// for this cursor is exactly its verbatim-header reproduction, with no
    /// value line following it: the first document's own root has genuinely
    /// no source text (comment-only/blank-only input, or a bare `---`/`...`
    /// marker with nothing after it, both of which parse to a synthesized
    /// `YamlValue::Null`, per `value`'s own doc comment). The header's own
    /// captured line break already supplies this document's trailing
    /// newline in that case, so the identity streaming path's own
    /// per-document terminator (`stream_cursor!` in `yq_runner.rs`) must be
    /// skipped -- adding it on top double-terminates, printing a spurious
    /// blank line real yq never has (confirmed live: `# c\n` and `---\n`
    /// both round-trip through `.` byte-for-byte only when the terminator is
    /// skipped here). A later document's own empty `---` has no such header
    /// to fold into and keeps the ordinary terminator (verified: `a: 1\n---\n`
    /// prints `a: 1\n---\n\n` in real yq, the blank line coming from the
    /// terminator alone) -- `bp_pos == FIRST_DOCUMENT_BP` is what tells the
    /// two apart. A first document with no header at all (`%TAG ! t:` /
    /// `---`, a lone `&a`, or any text behind a byte-order mark, #5357) has
    /// nothing to supply the line break and keeps the terminator too (#8664).
    pub fn is_header_only_document(&self) -> bool {
        let self_ = self.resolve_bare_seq_item();
        if !(self_.is_document_content()
            && self_.bp_pos == FIRST_DOCUMENT_BP
            && self_.header_end() > 0)
        {
            return false;
        }
        let resolved = self_.resolve_alias_target_cursor().unwrap_or(self_);
        match resolved.value() {
            YamlValue::Null => true,
            // #8790: a tag-only document (`!foo`, `!!str`, `&a !!str`) or an empty scalar
            // (`""`, `''`, `|`) writes zero body bytes when unwrapped, so the header's own
            // line break already ends the document, as for a textless `null`.
            YamlValue::String(s) => {
                resolved.is_textless_tagged_scalar() || s.as_str().is_ok_and(|text| text.is_empty())
            }
            _ => false,
        }
    }

    /// The head of a document whose own sequence is the result, reordered (#4926): the verbatim
    /// header the first document carries and the comment block above the sequence, which yq keeps
    /// on top of `sort`, `reverse` and `unique` because it reorders the sequence node in place.
    /// Nothing for any other cursor (a navigated node, a mapping, a scalar), which has no head
    /// of its own to keep. The items stream afterwards from their own cursors.
    pub fn stream_reordered_sequence_head<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
    ) -> StreamResult {
        let self_ = self.resolve_bare_seq_item();
        if !self_.is_document_content() {
            return Ok(());
        }
        let resolved = self_.resolve_alias_target_cursor().unwrap_or(self_);
        if !matches!(resolved.value(), YamlValue::Sequence(_)) {
            return Ok(());
        }
        if self_.bp_pos == FIRST_DOCUMENT_BP {
            write_yq_header(out, self_.text, self_.index)?;
        }
        self_.write_head_comments_at(out, "", self_.bp_pos)?;
        Ok(())
    }

    /// The foot of a document whose own sequence is the result, reordered (#5053): the comments
    /// below the sequence, which stay below it whichever item ends up last.
    /// [`Self::stream_reordered_sequence_head`]'s counterpart, written once the items are.
    pub fn stream_reordered_sequence_foot<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
    ) -> core::fmt::Result {
        let self_ = self.resolve_bare_seq_item();
        if self_.is_document_content() && matches!(self_.value(), YamlValue::Sequence(_)) {
            let _region = RegionGuard::enter(StreamRegion::TrailingContent);
            self_.write_foot_comments_at(out, "", self_.bp_pos)?;
        }
        Ok(())
    }

    /// The head of a scalar or null document whose result is the document's own node, as `map(.)`
    /// answers it (#7099): the verbatim header the first document carries and the comment block
    /// above the scalar, which yq keeps on top of the result. A later document has none (yq drops
    /// its head comment), and nothing for any other cursor (a navigated node, a mapping, a
    /// sequence), whose result is the replay's, or for a document after a byte-order mark, whose
    /// comments are the first node's (#6762).
    pub fn stream_scalar_document_head<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
    ) -> StreamResult {
        let self_ = self.resolve_bare_seq_item();
        // The line break the reader stands in for an input with no document (`-n`, empty input,
        // empty front matter) is no header: yq prints the result alone.
        if !self_.is_document_content()
            || self_.bp_pos != FIRST_DOCUMENT_BP
            || self_.index.after_bom()
            || self_.index.synthesized_empty()
        {
            return Ok(());
        }
        let resolved = self_.resolve_alias_target_cursor().unwrap_or(self_);
        if matches!(
            resolved.value(),
            YamlValue::Sequence(_) | YamlValue::Mapping(_)
        ) {
            return Ok(());
        }
        // The header and the head comments, each in the region a colorizer keeps apart (#5416).
        self_.write_document_head(out, false)?;
        Ok(())
    }

    /// Stream YAML, unwrapping single documents (matches yq behavior).
    ///
    /// If the root is a single-document array `[doc]`, outputs just `doc` as YAML.
    pub fn stream_yaml_document<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        // Check if this is the root document array with a single document
        if self.bp_pos == 0 {
            if let YamlValue::Sequence(elements) = self.value() {
                if let Some((cursor, rest)) = elements.uncons_cursor() {
                    if rest.is_empty() {
                        // Single document - output it directly without array
                        // wrapper. `stream_yaml_as_document` (not
                        // `stream_yaml`/`stream_yaml_value`) so the
                        // document's own trailing comment, if any, is
                        // included too (#710); it writes the leading anchor
                        // itself, matching `stream_yaml`.
                        return cursor.stream_yaml_as_document(out, indent, sort_keys);
                    }
                }
            }
        }

        // Multiple documents or not at root - output as-is. See
        // `stream_yaml` (#835): resolve once, reuse for both calls.
        let self_ = self.resolve_bare_seq_item();
        let _alias_floor = AliasFloorGuard::enter(&self_);
        self_.write_leading_anchor(out)?;
        self_.stream_yaml_value(out, "", indent.width, indent.unit, sort_keys, false)
    }

    /// Write this cursor's own `&anchor` before streaming it as a YAML root.
    ///
    /// `stream_yaml_value`'s nested mapping/sequence loops write a value's
    /// anchor themselves (before recursing) since they know whether it's
    /// following a `key:`/`- ` prefix that needs a trailing space, or opening
    /// a block container that needs a trailing newline instead. A cursor
    /// streamed as the top-level root (whole document, or a query result via
    /// `stream_yaml`) has no such prefix, so it needs the same anchor written
    /// here first — otherwise its own anchor is silently dropped (#712).
    ///
    /// Only containers get this treatment: real yq (v4.53.3) drops a bare
    /// scalar's own anchor when the scalar itself is the top-level output
    /// (`printf '&x 1' | yq '.'` -> `1`, no anchor), while a mapping/sequence
    /// in the same position keeps its anchor (`item: &x\n  a: 1` selected via
    /// `.item` -> `&x\na: 1`). Nested scalar anchors (a mapping field's or
    /// sequence element's *value*) are unaffected — those go through the
    /// `stream_yaml_value` loops above, not this function.
    ///
    /// Uses `is_container()` rather than `is_yaml_cursor_container()`: the
    /// latter also requires a non-empty `first_child()`, which is right for
    /// choosing block-vs-inline layout but wrong here — an *empty* container
    /// still keeps its own anchor (`item: &x {}` selected via `.item` ->
    /// `&x {}`, verified against yq v4.53.3), it just always renders inline
    /// (`{}`/`[]` are the only way to write an empty mapping/sequence, so the
    /// `style() != "flow"` check below still picks the right separator).
    fn write_leading_anchor<Out: core::fmt::Write>(&self, out: &mut Out) -> core::fmt::Result {
        // A top-level query result can itself be an unresolved bare-`-`
        // sequence-item wrapper (e.g. `.[0]` on a document whose item 0
        // uses the dash-alone style) — resolve first, or `is_container()`
        // always reads `false` off the wrapper's own (TY-less) BP node
        // regardless of what it wraps, silently dropping its anchor (#835).
        let self_ = self.resolve_bare_seq_item();
        let key_inner = self_.collection_key_container();
        if self_.is_container() || key_inner.is_some() {
            // #4088: the tag rides the same line as the anchor (`&x !Foo [1]`),
            // and stands alone when there is no anchor (`!!seq [1]`) -- a
            // container's own tag is written by whoever writes its anchor,
            // since `stream_yaml_value_at`'s container arms write neither.
            let anchor = self_
                .anchor()
                .or_else(|| key_inner.as_ref().and_then(YamlCursor::anchor));
            let tag = self_
                .explicit_tag_at(None)
                .or_else(|| key_inner.as_ref().and_then(|c| c.explicit_tag_at(None)));
            if anchor.is_some() || tag.is_some() {
                if let Some(anchor) = anchor {
                    out.write_char('&')?;
                    out.write_str(anchor)?;
                    if tag.is_some() {
                        out.write_char(' ')?;
                    }
                }
                if let Some(tag) = tag {
                    out.write_str(tag)?;
                }
                if self_.style() != "flow" {
                    return out.write_char('\n');
                }
                return out.write_char(' ');
            }
        }
        Ok(())
    }

    /// Internal: stream this cursor's value as YAML.
    ///
    /// - `indent`: the exact indent *string* to write at the start of this
    ///   value's own subsequent block-style lines (not a `usize`
    ///   repetition count) — needed because a real-yq "compact"
    ///   block-sequence item's continuation offset ([`COMPACT_DASH_WIDTH`]
    ///   literal ASCII spaces) and an ordinary `unit`-based nesting step
    ///   have to interleave in the exact chronological order they were
    ///   nested (#785); see [`deeper_yaml_indent`]/[`compact_yaml_indent`],
    ///   which build the two kinds of "one level deeper" string this
    ///   recurses with.
    /// - `unit`: the character repeated `indent_spaces` times per
    ///   *ordinary* (non-compact) indentation level (`' '` normally, `'\t'`
    ///   for `--tab`).
    /// - `sort_keys`: sort each mapping's fields before writing (`-S`).
    ///   `YamlField` is `Copy`, so materializing a mapping's fields into a
    ///   `Vec` is cheap — cursor structs only, no value data — and is done
    ///   unconditionally so the sorted and unsorted cases share one loop
    ///   body; the `Vec` is only actually sorted when `-S` is requested.
    /// - `known_not_flow`: `true` when the caller already resolved
    ///   `self.style() != "flow"` for this exact cursor (the #785
    ///   compact-rendering gate in the `Sequence` arm below and in
    ///   `stream_yaml_sequence` both do), letting this call skip
    ///   re-deriving it — `style()` walks `text_position()`
    ///   (`bp_to_text_pos`) plus a byte scan, not free work to repeat
    ///   twice per element on this crate's flagship streaming path.
    ///   `false` everywhere else, which re-derives it as before.
    #[allow(clippy::too_many_arguments)] // STYLE-0004: every param is threaded through this function's own recursion; a struct would hide the 1:1 relationship each has to a specific rendering decision
    fn stream_yaml_value<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: &str,
        indent_spaces: usize,
        unit: char,
        sort_keys: bool,
        known_not_flow: bool,
    ) -> StreamResult {
        let mut held_key = None;
        self.stream_yaml_value_at(
            None,
            out,
            indent,
            indent_spaces,
            unit,
            sort_keys,
            known_not_flow,
            None,
            None,
            false,
            &mut held_key,
        )
    }

    /// [`stream_yaml_value`], for a caller that has already resolved this
    /// cursor's own value (#1114) -- e.g. `write_deferred_value`, which must
    /// resolve it anyway to classify absence via `is_deferred_value_absent_at`,
    /// then immediately triggered a second, redundant resolve here on the
    /// common (non-absent) path: `value()` is a real cost on this crate's
    /// flagship streaming path (container/text-position checks, a byte scan,
    /// and -- for a property-prefixed value -- skipping past the anchor/tag),
    /// not free work to pay for twice per node. `known_value` skips this
    /// function's own initial `self.value()` resolve when `Some`; a `None`
    /// behaves exactly like [`stream_yaml_value`].
    ///
    /// `block_digit` is the indentation indicator a block scalar here needs when its first line
    /// starts with a blank: the column of its content less the column of the node it hangs from.
    /// A mapping value's is one indent step and a sequence item's two (`- ` is two wide whatever
    /// `-I` is); a reader that counts from the other column takes the content for something else
    /// or refuses the block (#8750). `None` where the caller does not know it: the step.
    ///
    /// `embed_flow_head` places this flow collection's own head comment lines inside its opening
    /// bracket (`a: [\n  # h\n  1]`, `a: {\n  # h\n}`) when written as a mapping value (#8783).
    ///
    /// `held_key` is go-yaml's `emitter.key_line_comment` slot (#8999): a mapping key's trailing
    /// comment whose value is a flow collection, alias or commented scalar waits here for the next
    /// block-mapping entry that can take it, or is dropped at the end of the document.
    #[allow(clippy::too_many_arguments)] // STYLE-0004: every param is threaded through this function's own recursion (it's `stream_yaml_value`'s own body, plus `known_value`); a struct would hide the 1:1 relationship each has to a specific rendering decision
    fn stream_yaml_value_at<Out: core::fmt::Write>(
        &self,
        known_value: Option<YamlValue<'a, W>>,
        out: &mut Out,
        indent: &str,
        indent_spaces: usize,
        unit: char,
        sort_keys: bool,
        known_not_flow: bool,
        nested_flow: Option<(&str, &str, usize)>,
        block_digit: Option<usize>,
        embed_flow_head: bool,
        held_key: &mut Option<Self>,
    ) -> StreamResult {
        match known_value.unwrap_or_else(|| self.value()) {
            YamlValue::Null => Ok(out.write_str("null")?),
            YamlValue::String(s) => {
                // YAML output (unlike JSON) has tag syntax, so an explicit
                // tag is preserved verbatim rather than dropped - matching
                // real `yq`, which re-emits `!!str 1`/`!!int "5"`/`!custom v`
                // as-is rather than only letting the tag affect resolution
                // (#224).
                //
                // #2619: `self` -- the match subject just above -- is
                // already proven non-`Alias` by having matched `String`
                // here, so `explicit_tag_at(None)` skips straight to the
                // non-alias fallback with no second `value()` resolve.
                if let Some(tag) = self.explicit_tag_at(None) {
                    out.write_str(tag)?;
                    out.write_char(' ')?;
                } else if is_plain_merge_scalar(&s) {
                    // yq resolves a plain `<<` to `!!merge` wherever it sits and writes the tag
                    // (`a: !!merge <<`, `[!!merge <<]`, #5833), as the key writer does for a
                    // merge key.
                    out.write_str("!!merge ")?;
                }
                // A source-level block literal (`|`) or folded (`>`) scalar
                // has no branch in `stream_yaml_string_value` at all - it
                // only sees `s`'s *quoting-relevant* `YamlString` variant,
                // never this cursor's own text position, so it always
                // smart-quotes the decoded value instead (and a decoded
                // value with raw embedded newlines always needs quoting,
                // so it always comes out double-quoted with `\n` escapes -
                // #836). `s`'s own enum discriminant already distinguishes
                // block-literal/folded from every other source style - it's
                // exactly what `stream_yaml_string_value`'s own `_`
                // fallback arm below matches on - so there's no need for
                // the separately-resolved-from-text `self.style()` (its own
                // doc comment already flags it as non-free: re-derived from
                // the cursor's text position on every call).
                let folded = match &s {
                    YamlString::BlockLiteral { .. } => Some(false),
                    YamlString::BlockFolded { .. } => Some(true),
                    _ => None,
                };
                if let Some(folded) = folded {
                    // `indent_spaces == 0` (flow/compact context, reached
                    // via `write_yaml_child_inline`) can't represent a
                    // block scalar syntactically - YAML has no way to
                    // write `|`/`>` inside `[...]`/`{...}`. An empty
                    // `indent` means this is a *bare* top-level/navigated
                    // scalar result (`stream_yaml`/`stream_yaml_document`
                    // call `stream_yaml_value(out, "", ...)` directly, with
                    // no parent mapping/sequence loop to have computed a
                    // "one level deeper" indent first, unlike every nested
                    // call site) - content re-emitted at that empty indent
                    // would have zero structural indentation, which isn't
                    // valid block-scalar content at all and silently
                    // decodes back to nothing on re-parse. Both fall
                    // through to quoting, matching what this exact
                    // position already did pre-#836 (lossless, if not
                    // byte-identical to real yq's own further step of
                    // dropping styling entirely for a bare scalar root -
                    // a separate, pre-existing gap, #852).
                    if indent_spaces != 0 && !indent.is_empty() {
                        if let Ok(decoded) = s.as_str() {
                            // A line ending in a literal trailing space is
                            // invisible and fragile in block form (many
                            // editors strip it on save) - real yq falls
                            // back to a quoted string whenever any line has
                            // one, rather than risk it, and this matches
                            // that rather than diverging (verified against
                            // the pinned oracle: a trailing *tab* is fine
                            // and stays block-styled, only a trailing space
                            // disqualifies, #836).
                            let has_trailing_space =
                                decoded.split('\n').any(|line| line.ends_with(' '));
                            // Real yq also always quotes a block scalar
                            // containing a supplementary-plane character
                            // (U+10000+, e.g. most emoji) rather than keep
                            // it block-styled (verified against the pinned
                            // oracle); the quoted form is spelled `\U` like
                            // real yq's (#4850). So does any character the emitter will not
                            // write raw (DEL, U+FEFF, a C1 control, ...), which an astral
                            // character is one of (#4858).
                            let unwritable = has_unwritable_char_in_block(&decoded);
                            let explicit_indent = block_scalar_indent_hint(
                                &decoded,
                                block_digit.unwrap_or(indent_spaces),
                            )
                            .ok();
                            if let Some(explicit_indent) = explicit_indent {
                                if !decoded.is_empty() && !has_trailing_space && !unwritable {
                                    return Ok(stream_yaml_block_scalar(
                                        out,
                                        &decoded,
                                        indent,
                                        explicit_indent,
                                        folded,
                                    )?);
                                }
                            }
                            // Disqualified, but already decoded above -
                            // avoid decoding `s` a second time inside
                            // `stream_yaml_string_value` below for exactly
                            // the same result.
                            return Ok(stream_yaml_block_scalar_quoted(out, &decoded)?);
                        }
                    }
                }
                // #1615/#8511: value position (`is_key: false`), so any undecodable scalar raises.
                //
                // #3587: block context (a bare scalar root has none), where a JSON string
                // holding a line break can be a literal block.
                // #8750: the step is the indentation indicator of a block here, so it is the
                // column of the content less that of its owner, as for a source block scalar.
                let block = (indent_spaces != 0 && !indent.is_empty())
                    .then_some((indent, block_digit.unwrap_or(indent_spaces)));
                // #6737: a comment after a plain scalar the source folded across lines is written
                // after the value (and a comment on its key's line moves there), which a literal
                // block would take as a line of its own text. A document with trailing comments keeps the
                // quoted spelling for such a scalar; yq puts the comment on the block's header
                // (`|- # c`). Head and foot comments are written on lines of their own and stay.
                let block = block.filter(|_| {
                    !(matches!(s, YamlString::Unquoted { .. })
                        && self.index.has_line_comments()
                        && s.raw_bytes().contains(&b'\n')
                        && s.as_str().is_ok_and(|text| text.contains('\n')))
                });
                stream_yaml_string_value(
                    out,
                    &s,
                    self.index.canonicalize_numbers(),
                    false,
                    block,
                    false,
                )
            }
            YamlValue::Mapping(_) => {
                // A bare `-` sequence-item wrapper (dash-alone-then-indented
                // source style) reaches this arm still pointed at the
                // wrapper node, not the mapping it defers to — `self.value()`
                // above already delegated through it to classify as
                // `Mapping`, but `self` itself would be unchanged.
                // `first_child()` doesn't resolve through a wrapper on its
                // own (unlike `style()`/`anchor()`/`explicit_tag()`/the
                // `line_comment*` family, which all do internally), so a raw
                // `self.first_child()` here would read the wrapper's one
                // child - the mapping node itself - instead of the mapping's
                // own first *key* (#835). Not needed here, though: every
                // caller of `stream_yaml_value` already hands it a resolved
                // `self` - `stream_yaml`/`stream_yaml_as_document`/
                // `stream_yaml_document` resolve their own top-level query
                // result once, and `YamlElements::uncons_resolved_cursor`
                // resolves a sequence item's cursor once at extraction -
                // specifically so this hot per-node path (unlike those,
                // reached once per mapping field too) can stay a plain,
                // non-resolving `first_child()`/`style()` rather than
                // re-resolving on every field.
                //
                // Raw (merge-unaware) walk, not `self.value()`'s merge-resolved
                // fields: re-serializing to YAML must preserve a literal `<<`
                // key rather than silently expanding it (issue #712) — merge
                // resolution stays reserved for field *lookup* (`find`,
                // `keys()`, ...), which still goes through `from_mapping_cursor`.
                let mapping_node = self.collection_key_container().unwrap_or(*self);
                let mut fields = YamlFields::raw(mapping_node.first_child());
                // #8492: unless a `<<` merges a node the result does not hold. `<<: *b` would name
                // an anchor the output lacks, and the node in its place (`<<: {x: 1}`) is not read
                // as a merge by yq or here, so the mapping is written with the merge resolved, as
                // the fields `-o=json` lists, so that the text reads back as that value. A `<<` with
                // an alias to a node that is not a mapping merges nothing to resolve to, so the
                // mapping keeps its own fields and the `<<` entry is written as the node (#8444).
                // #8502: a source's own `<<` is copied into that list as data, and written as the
                // node it names it merges nothing either, so it is resolved too.
                if merges_from_outside_result(self, &fields) && merge_aliases_name_mappings(&fields)
                {
                    if let YamlValue::Mapping(merged) = self.value() {
                        fields = merged.rendered_for_json().with_source_merges_resolved();
                    }
                }
                if fields.is_empty() {
                    if embed_flow_head {
                        if let Some((continuation, _)) = flow_comment_layout(
                            indent,
                            indent_spaces,
                            unit,
                            nested_flow,
                            block_digit,
                        ) {
                            let head = head_comment_lines_with_blanks(
                                self.text,
                                self.index.get_head_comments(self.bp_pos),
                                self.index.after_bom(),
                                self.index.head_comment_glue_at(self.bp_pos),
                            );
                            if !head.is_empty() {
                                out.write_char('{')?;
                                for line in &head {
                                    out.write_char('\n')?;
                                    if !line.is_empty() {
                                        out.write_str(&continuation)?;
                                        out.write_str(line)?;
                                    }
                                }
                                return Ok(out.write_str("\n}")?);
                            }
                        }
                    }
                    return Ok(out.write_str("{}")?);
                }
                if indent_spaces == 0 || (!known_not_flow && self.style() == "flow") {
                    let mut items: Vec<_> = fields.collect();
                    if sort_keys {
                        let mut keyed: Vec<_> = items
                            .into_iter()
                            .map(|field| (field.key().key_string(), field))
                            .collect();
                        crate::util::sort::sort_slice_by(&mut keyed, |a, b| a.0.cmp(&b.0));
                        items = keyed.into_iter().map(|(_, field)| field).collect();
                    }
                    // #6334: as for a flow sequence, an entry's own comment is laid out after its
                    // comma.
                    if let Some((continuation, owner)) =
                        flow_comment_layout(indent, indent_spaces, unit, nested_flow, block_digit)
                            .filter(|_| {
                                embed_flow_head
                                    || (self.index.has_comments()
                                        && items.iter().any(|field| {
                                            field.value_cursor().line_comment_raw().is_some()
                                                || (!field.value_cursor().is_container()
                                                    && field
                                                        .key_cursor()
                                                        .line_comments_raw()
                                                        .next()
                                                        .is_some()
                                                    && field
                                                        .key_cursor()
                                                        .collection_key_container()
                                                        .is_none())
                                                || field
                                                    .key_cursor()
                                                    .head_comment_raw()
                                                    .next()
                                                    .is_some()
                                                || field
                                                    .key_cursor()
                                                    .foot_comment_raw()
                                                    .next()
                                                    .is_some()
                                                || (!field.value_cursor().is_container()
                                                    && field
                                                        .value_cursor()
                                                        .head_comment_raw()
                                                        .next()
                                                        .is_some())
                                        }))
                            })
                    {
                        let child_flow = if indent_spaces != 0 {
                            Some((indent, indent_spaces))
                        } else {
                            nested_flow.map(|(items, _, step)| (items, step))
                        };
                        let mut entries = Vec::with_capacity(items.len());
                        for field in &items {
                            let mut text = String::new();
                            write_yaml_field_key(&mut text, *field, true, sort_keys)?;
                            text.push_str(": ");
                            write_yaml_child_inline(
                                &mut text,
                                field.value_cursor(),
                                unit,
                                sort_keys,
                                child_flow,
                            )?;
                            entries.push(flow_item_of(
                                text,
                                field.value_cursor(),
                                field.value_cursor(),
                                field.key_cursor(),
                            ));
                        }
                        if embed_flow_head {
                            if let Some(first) = entries.first_mut() {
                                if first.head.is_empty() {
                                    first.head = head_comment_lines_with_blanks(
                                        self.text,
                                        self.index.get_head_comments(self.bp_pos),
                                        self.index.after_bom(),
                                        self.index.head_comment_glue_at(self.bp_pos),
                                    );
                                }
                            }
                        }
                        let rendered = render_flow('{', '}', entries, &continuation, &owner);
                        return Ok(out.write_str(&rendered)?);
                    }
                    // Flow style
                    out.write_char('{')?;
                    let last_index = items.len() - 1;
                    for (i, field) in items.into_iter().enumerate() {
                        if i != 0 {
                            out.write_str(", ")?;
                        }
                        write_yaml_field_key(out, field, true, sort_keys)?;
                        out.write_str(": ")?;
                        write_yaml_child_inline(
                            out,
                            field.value_cursor(),
                            unit,
                            sort_keys,
                            if indent_spaces != 0 {
                                Some((indent, indent_spaces))
                            } else {
                                nested_flow.map(|(items, _, step)| (items, step))
                            },
                        )?;
                        if i == last_index {
                            let value_cursor = field.value_cursor();
                            let key_cursor = field.key_cursor();
                            let comment = value_cursor.line_comment_raw().or_else(|| {
                                if value_cursor.is_container()
                                    || key_cursor.collection_key_container().is_some()
                                {
                                    None
                                } else {
                                    key_cursor.line_comments_raw().next()
                                }
                            });
                            write_flow_last_item_comment(out, comment, indent)?;
                        }
                    }
                    Ok(out.write_char('}')?)
                } else {
                    // Block style
                    let mut first = true;
                    let mut items: Vec<_> = fields.collect();
                    if sort_keys {
                        let mut keyed: Vec<_> = items
                            .into_iter()
                            .map(|field| (field.key().key_string(), field))
                            .collect();
                        crate::util::sort::sort_slice_by(&mut keyed, |a, b| a.0.cmp(&b.0));
                        items = keyed.into_iter().map(|(_, field)| field).collect();
                    }
                    // Standalone comments live on the *key* of a mapping
                    // entry (#798): its head prints above the key line at
                    // this mapping's indent, its foot below the whole
                    // entry, and a foot is followed by one blank line when
                    // another entry follows it (#2795; see
                    // `write_foot_comment_lines`).
                    let mut prev_had_foot = false;
                    // Whether any line of the document is long enough to hold a key go-yaml
                    // writes as `? key` (#4950); asked once per mapping, so the usual document
                    // keeps the key writer it always had.
                    let long_keys_possible = self.index.may_have_long_key(self.text);
                    for (field_idx, &field) in items.iter().enumerate() {
                        if !first {
                            if prev_had_foot {
                                out.write_char('\n')?;
                            }
                            out.write_char('\n')?;
                            out.write_str(indent)?;
                        }
                        first = false;
                        let key_cursor = field.key_cursor();
                        self.write_head_comments_at(out, indent, key_cursor.bp_pos)?;
                        let explicit_key = if long_keys_possible {
                            write_yaml_block_field_key_checked(
                                out,
                                field,
                                indent,
                                indent_spaces,
                                unit,
                                sort_keys,
                            )?
                        } else {
                            write_yaml_block_field_key(
                                out,
                                field,
                                indent,
                                indent_spaces,
                                unit,
                                sort_keys,
                            )?
                        };
                        out.write_char(':')?;
                        // Check if value needs newline
                        let value = field.value_cursor();
                        if self.index.has_line_comments()
                            && !self.index.get_line_comments(key_cursor.bp_pos).is_empty()
                        {
                            *held_key = Some(key_cursor);
                        }
                        if is_yaml_cursor_container(&value) && value.style() != "flow" {
                            // The key's own trailing comment(s) (#765) -- or a key comment held
                            // from an earlier flow/alias/commented-scalar entry (#8999) -- then
                            // the anchor/tag: with none, both go on this
                            // line via the shared `write_anchor_tag` helper
                            // #1077/#1113's scalar/absent branch also uses;
                            // with any, the first is written inline, then
                            // the anchor/tag move to their own line at
                            // column 0 -- this branch stops hand-writing
                            // (and dropping) the tag, and stops mis-placing
                            // the anchor after the comment instead of on
                            // its own line (#1132). Inline rather than
                            // through the shared helper (#1828): this is
                            // the only one of its four original callers
                            // that ever had a comment to place.
                            // #2619: `value` is already proven non-`Alias`
                            // by the `is_yaml_cursor_container(&value)`
                            // guard above (a structural check -- an alias
                            // node is never a container), so both
                            // `explicit_tag()` calls below skip a second
                            // resolve via `explicit_tag_at(None)`.
                            //
                            // A container value never has a same-line
                            // comment of its own (its content, if any,
                            // starts on the next line), so the key can hold
                            // up to two here (#1085): a comment floated onto
                            // it from an earlier anchor's deferred value,
                            // and its own genuine comment. The first entry
                            // renders inline exactly as a single comment
                            // always did; any further entries render as
                            // their own `#` lines at this key's own indent,
                            // via `write_extra_line_comments`, before the
                            // anchor/tag -- matching the oracle
                            // (`b: # floated\n  # own\n    c: 1`).
                            let mut key_comment_written = false;
                            if let Some(comment_key) = held_key.take() {
                                let mut key_comments = comment_key.line_comments_raw();
                                if let Some(first) = key_comments.next() {
                                    key_comment_written = true;
                                    write_line_comment(out, Some(first))?;
                                    write_extra_line_comments(out, indent, key_comments, true)?;
                                    // Same anchor/tag rendering as the `else`
                                    // arm below, differing only in its leading
                                    // separator: a newline here, because the
                                    // key's own `#` comment has just been
                                    // written and the anchor/tag cannot share
                                    // that line; a space there (#1448).
                                    write_anchor_tag_sep(
                                        out,
                                        '\n',
                                        value.anchor(),
                                        value.explicit_tag_at(None),
                                    )?;
                                }
                            }
                            if !key_comment_written {
                                write_anchor_tag(out, value.anchor(), value.explicit_tag_at(None))?;
                            }
                            // #1485/#1881: rounded up from the field's own
                            // (compact-adjusted) column.
                            let mut child_indent = deeper_yaml_indent(indent, indent_spaces, unit);
                            // #10238: under yq's `-c` a sequence under a key stands two columns
                            // back. Only the encoders reach this: `-c` output is not streamed.
                            if !explicit_key
                                && unit == ' '
                                && crate::jq::presentation_src::compact_seq_indent(indent_spaces)
                                && self.index.is_sequence_at_bp(value.bp_pos)
                            {
                                child_indent.truncate(child_indent.len().saturating_sub(2));
                            }
                            // An anchor, a tag or a comment on the `:` line keeps the first entry
                            // off it (#4950: `? key` / `: &a` / `  a: 1`, `? key` / `: # c` /
                            // `  a: 1`).
                            // `? key` / `: a: 1`: the value's first entry shares the `:` line
                            // (#3587), at the column its own continuation lines are at (#6738),
                            // unless there is no room for a blank (`explicit_key_lead_blanks`),
                            // when it goes on a line of its own, as yq's does. Under `--tab`
                            // (`unit != ' '`), space padding cannot align with `\t` continuation
                            // lines (and a 1-tab step had `pad == 0`, gluing `:- x` to `:`,
                            // #8797), so the entry starts on the next line at `child_indent`.
                            let pad = if unit == ' ' {
                                explicit_key_lead_blanks(indent, &child_indent)
                            } else {
                                0
                            };
                            if explicit_key
                                && !key_comment_written
                                && value.anchor().is_none()
                                && value.explicit_tag_at(None).is_none()
                                && pad > 0
                            {
                                for _ in 0..pad {
                                    out.write_char(' ')?;
                                }
                            } else {
                                out.write_char('\n')?;
                                out.write_str(&child_indent)?;
                            }
                            value.stream_yaml_value_at(
                                None,
                                out,
                                &child_indent,
                                indent_spaces,
                                unit,
                                sort_keys,
                                true,
                                None,
                                None,
                                false,
                                held_key,
                            )?;
                            write_line_comment(out, value.line_comment_raw())?;
                            prev_had_foot =
                                self.write_foot_comments_at(out, indent, key_cursor.bp_pos)?;
                        } else {
                            // #1077: a deferred value that materializes as
                            // nothing at all writes no value token here,
                            // but can still have an anchor/tag to write, so
                            // it can't just skip straight to the comment.
                            // See `write_deferred_value`'s own doc comment
                            // for the byte-for-byte spacing rule. This
                            // covers the explicit-key-comment-with-absent-
                            // value shape too (`? k # c\n: &anc`, #1113) --
                            // an earlier, narrower special case for that
                            // shape (added by #765) wrote the key's comment
                            // without ever consulting the value's own
                            // anchor/tag; once #1077 taught this general
                            // path about anchors/tags, the special case
                            // became redundant with it (verified: deleting
                            // it changes no test outcome) and was removed.
                            //
                            // #1485/#1881: same step as the container
                            // branch above.
                            let child_indent = deeper_yaml_indent(indent, indent_spaces, unit);
                            // #8783: comment lines written between `key:` and a deferred value
                            // below it live on `value`'s own head slot. Non-empty flow
                            // collections and empty `{}` embed them inside the opening bracket;
                            // scalars, aliases and empty `[]` emit them below the entry unless
                            // the next sibling key has its own head comment.
                            let value_head_ranges = if self.index.has_standalone_comments() {
                                self.index.get_head_comments(value.bp_pos)
                            } else {
                                &[]
                            };
                            let value_has_head = !value_head_ranges.is_empty();
                            let value_embeds_head = value_has_head
                                && !value.is_alias()
                                && value.is_container()
                                && value.style() == "flow"
                                && !matches!(value.value(), YamlValue::Sequence(elems) if elems.is_empty());
                            // #8999: go-yaml holds a key's line comment in `emitter.key_line_comment`
                            // across a flow collection, alias or commented scalar; only a
                            // commentless scalar takes it here (on the header for a block scalar,
                            // #8749, or after the value otherwise).
                            let value_line_comment = if self.index.has_line_comments() {
                                value.line_comment_raw()
                            } else {
                                None
                            };
                            let mut taken_key_comment = None;
                            let mut header_key_comment = None;
                            if held_key.is_some()
                                && value_line_comment.is_none()
                                && !value.is_alias()
                            {
                                match value.style() {
                                    "flow" if value.is_container() => {}
                                    "literal" | "folded" => header_key_comment = held_key.take(),
                                    _ => taken_key_comment = held_key.take(),
                                }
                            }
                            let mut header_written = false;
                            if let Some(comment_key) = header_key_comment {
                                let mut comments = comment_key.line_comments_raw();
                                if let Some(first) = comments.next() {
                                    write_with_header_comment(out, first, |buf| {
                                        write_deferred_value(
                                            buf,
                                            &value,
                                            &child_indent,
                                            indent.chars().count(),
                                            indent_spaces,
                                            unit,
                                            sort_keys,
                                        )
                                    })?;
                                    write_extra_line_comments(out, indent, comments, false)?;
                                    header_written = true;
                                }
                            }
                            let header_comment = if header_written {
                                true
                            } else if value_embeds_head {
                                write_anchor_tag(out, value.anchor(), value.explicit_tag_at(None))?;
                                out.write_char(' ')?;
                                value.stream_yaml_value_at(
                                    None,
                                    out,
                                    &child_indent,
                                    indent_spaces,
                                    unit,
                                    sort_keys,
                                    false,
                                    None,
                                    Some(
                                        child_indent
                                            .chars()
                                            .count()
                                            .saturating_sub(indent.chars().count()),
                                    ),
                                    true,
                                    &mut None,
                                )?;
                                false
                            } else {
                                write_deferred_value_with_header_comment(
                                    out,
                                    &value,
                                    &child_indent,
                                    indent.chars().count(),
                                    indent_spaces,
                                    unit,
                                    sort_keys,
                                )?
                            };
                            // The value's own comment takes priority; fall back to `taken_key_comment`
                            // (this key's own comment or a held key comment from an earlier flow,
                            // alias or commented-scalar entry, #795/#1085/#8999). When the value has
                            // its own comment, `held_key` stays waiting for a later mapping entry, or
                            // drops at EOF (`a: &anc # floated\n  b: # own\n    1 # inner` -> `b: 1 # inner`).
                            match value_line_comment {
                                // On the header line already (a block scalar, #5001).
                                Some(_) if header_comment => {}
                                Some(_) => write_node_line_comments(out, indent, &value)?,
                                None if header_comment => {}
                                None => {
                                    if let Some(comment_key) = taken_key_comment {
                                        let mut key_comments = comment_key.line_comments_raw();
                                        if let Some(first) = key_comments.next() {
                                            write_line_comment(out, Some(first))?;
                                            write_extra_line_comments(
                                                out,
                                                indent,
                                                key_comments,
                                                true,
                                            )?;
                                        }
                                    }
                                }
                            }
                            prev_had_foot = self.write_entry_foot_comments_at(
                                out,
                                indent,
                                key_cursor.bp_pos,
                                value.bp_pos,
                            )?;
                            if value_has_head && !value_embeds_head {
                                let next_has_head = items.get(field_idx + 1).is_some_and(|next| {
                                    !self
                                        .index
                                        .get_head_comments(next.key_cursor().bp_pos)
                                        .is_empty()
                                });
                                if !next_has_head {
                                    let lines = head_comment_lines_with_blanks(
                                        self.text,
                                        value_head_ranges,
                                        self.index.after_bom(),
                                        None,
                                    );
                                    if !lines.is_empty() {
                                        if prev_had_foot {
                                            out.write_char('\n')?;
                                        }
                                        for line in lines {
                                            out.write_char('\n')?;
                                            if !line.is_empty() {
                                                out.write_str(indent)?;
                                                out.write_str(&line)?;
                                            }
                                        }
                                        prev_had_foot = false;
                                    }
                                }
                            }
                        }
                    }
                    Ok(())
                }
            }
            YamlValue::Sequence(elements) => {
                if elements.is_empty() {
                    return Ok(out.write_str("[]")?);
                }
                // `style()` (#835) resolves through a bare `-` wrapper
                // itself, so `self.style()` here already sees a flow-style
                // deferred value (e.g. `-\n  [1, 2]\n`) correctly.
                if indent_spaces == 0 || (!known_not_flow && self.style() == "flow") {
                    // #6334: an element's own comment breaks the line, which go-yaml lays out
                    // after the comma and before the next element.
                    if let Some((continuation, owner)) =
                        flow_comment_layout(indent, indent_spaces, unit, nested_flow, block_digit)
                            .filter(|_| {
                                embed_flow_head
                                    || (self.index.has_comments()
                                        && flow_elements_have_comment(elements))
                            })
                    {
                        let child_flow = if indent_spaces != 0 {
                            Some((indent, indent_spaces))
                        } else {
                            nested_flow.map(|(items, _, step)| (items, step))
                        };
                        let mut items = Vec::new();
                        let mut elems = elements;
                        while let Some((cursor, rest)) = elems.uncons_cursor() {
                            let mut text = String::new();
                            write_yaml_child_inline(
                                &mut text, cursor, unit, sort_keys, child_flow,
                            )?;
                            items.push(flow_item_of(text, cursor, cursor, cursor));
                            elems = rest;
                        }
                        if embed_flow_head {
                            if let Some(first) = items.first_mut() {
                                if first.head.is_empty() {
                                    first.head = head_comment_lines_with_blanks(
                                        self.text,
                                        self.index.get_head_comments(self.bp_pos),
                                        self.index.after_bom(),
                                        self.index.head_comment_glue_at(self.bp_pos),
                                    );
                                }
                            }
                        }
                        let rendered = render_flow('[', ']', items, &continuation, &owner);
                        return Ok(out.write_str(&rendered)?);
                    }
                    // Flow style
                    out.write_char('[')?;
                    let mut first = true;
                    let mut elems = elements;
                    while let Some((cursor, rest)) = elems.uncons_cursor() {
                        if !first {
                            out.write_str(", ")?;
                        }
                        first = false;
                        write_yaml_child_inline(
                            out,
                            cursor,
                            unit,
                            sort_keys,
                            if indent_spaces != 0 {
                                Some((indent, indent_spaces))
                            } else {
                                nested_flow.map(|(items, _, step)| (items, step))
                            },
                        )?;
                        if rest.is_empty() {
                            let comment = cursor.line_comment_raw();
                            write_flow_last_item_comment(out, comment, indent)?;
                        }
                        elems = rest;
                    }
                    Ok(out.write_char(']')?)
                } else {
                    // Block style
                    let mut first = true;
                    let mut elems = elements;
                    // `uncons_raw_cursor` + an explicit
                    // `resolve_bare_seq_item`, rather than
                    // `uncons_resolved_cursor` directly: this loop needs
                    // both the true, never-unwrapped wrapper cursor -- to
                    // read a bare item's own trailing comment off the
                    // wrapper's bp (#1079; `uncons_cursor`'s own inline
                    // heuristic isn't good enough here, see
                    // `uncons_raw_cursor`'s doc comment) -- and the
                    // resolved value cursor for the
                    // `is_yaml_cursor_container`/`first_child`-shaped
                    // properties it already read here before (#835). Same
                    // one resolve per element either way.
                    // Standalone comments on a sequence item (#798) live on
                    // the item's content node (or on a bare `-` wrapper's
                    // own node when the value deferred to the next line --
                    // read both when they differ); head above the `- `,
                    // foot below the item, one blank line after a foot when
                    // another item follows (#2795; see the mapping loop).
                    let mut prev_had_foot = false;
                    while let Some((raw, rest)) = elems.uncons_raw_cursor() {
                        let cursor = raw.resolve_bare_seq_item();
                        if !first {
                            if prev_had_foot {
                                out.write_char('\n')?;
                            }
                            out.write_char('\n')?;
                            out.write_str(indent)?;
                        }
                        first = false;
                        // A comment captured on a bare `-` wrapper itself
                        // (#1079) -- only present when this item really was
                        // a bare wrapper whose value deferred to the next
                        // line; `raw.line_comment_raw()` reads
                        // `raw.bp_position()` directly without resolving
                        // (see `resolve_bare_seq_item`'s doc comment above,
                        // corrected in this same change), so comparing
                        // positions is what tells a real deferred item
                        // apart from an already-compact one (`- x` on one
                        // line, where `uncons_cursor` already returns the
                        // value's own cursor and the two positions are
                        // equal).
                        let wrapper_comment_span = (raw.bp_position() != cursor.bp_position())
                            .then(|| {
                                self.index
                                    .get_line_comments(raw.bp_position())
                                    .first()
                                    .copied()
                            })
                            .flatten();
                        let wrapper_comment = (raw.bp_position() != cursor.bp_position())
                            .then(|| raw.line_comment_raw())
                            .flatten();
                        // A non-empty, non-flow mapping/sequence value
                        // renders in real yq's "compact" form: `- ` shares
                        // its line with the value's own first field/element,
                        // and the rest of the value's own content aligns
                        // under that first line's content — i.e.
                        // `compact_yaml_indent(indent)`, [`COMPACT_DASH_WIDTH`]
                        // more literal ASCII spaces than the current level
                        // already has (never `deeper_yaml_indent`'s
                        // `unit`-based step, which can differ under
                        // `-I`/`--tab`) (#785). `stream_yaml_value`'s own
                        // Mapping/Sequence loops already skip the leading
                        // indent for their first field/element (only 2nd+
                        // write `indent` before their own content), so
                        // simply writing `- ` here and recursing with the
                        // new indent string is enough — no separate
                        // "compact" rendering path needed.
                        //
                        // An anchor written directly on the item's own line
                        // (`- &x\n  ...`) occupies that slot instead, so the
                        // value stays deferred to its own line in that case,
                        // matching real yq. (An anchor sharing the first
                        // key's own line, e.g. `- &x a: 1`, isn't captured
                        // by `cursor.anchor()` here at all — a separate,
                        // pre-existing gap, out of scope for #785.)
                        let style = cursor.style();
                        if is_yaml_cursor_container(&cursor) && style != "flow" {
                            self.write_item_head_comments_at(
                                out,
                                indent,
                                raw.bp_position(),
                                cursor.bp_position(),
                            )?;
                            let anchor = cursor.anchor();
                            // #2619: `is_yaml_cursor_container` above already
                            // proves `cursor` isn't `Alias` (structural, an
                            // alias node is never a container), so `None`
                            // skips a second resolve.
                            let tag = cursor.explicit_tag_at(None);
                            if let Some(comment) = wrapper_comment {
                                // #1079: the item's own trailing comment
                                // (no anchor -- `wrapper_comment` and a
                                // property-prefixed item are mutually
                                // exclusive; the parser only captures this
                                // slot when `had_property == false`) stays
                                // on the dash's own line, then the
                                // container's content starts on the next
                                // one -- same shape as the anchor/tag arm
                                // below, comment in place of `&anchor`/
                                // `!!tag`.
                                out.write_char('-')?;
                                out.write_char(' ')?;
                                out.write_str(comment)?;
                                out.write_char('\n')?;
                                let child_indent = compact_yaml_indent(indent);
                                out.write_str(&child_indent)?;
                                cursor.stream_yaml_value_at(
                                    None,
                                    out,
                                    &child_indent,
                                    indent_spaces,
                                    unit,
                                    sort_keys,
                                    true,
                                    None,
                                    None,
                                    false,
                                    held_key,
                                )?;
                            } else if anchor.is_some() || tag.is_some() {
                                out.write_char('-')?;
                                write_anchor_tag(out, anchor, tag)?;
                                out.write_char('\n')?;
                                // Same "compact" rule as the non-anchored `else`
                                // arm below: the value's own content aligns
                                // under the `- ` prefix's width, not a full
                                // indent step (#1362 -- the anchor/tag prefix
                                // occupies the `- ` slot on its own line, but
                                // that doesn't change how deep its value nests).
                                //
                                // #1485 (code review), #1881: a stacked compact
                                // chain (`- - b: ...`) needs no base forwarded
                                // down it: each nested mapping rounds up from
                                // its own column (`deeper_yaml_indent`), which is
                                // `2 * depth` after the compact steps -- the rule
                                // that puts `c`/`d` at 8/12 under `-I=4` and at
                                // 6/9 under `-I=3` (yq v4.53.3).
                                let child_indent = compact_yaml_indent(indent);
                                out.write_str(&child_indent)?;
                                cursor.stream_yaml_value_at(
                                    None,
                                    out,
                                    &child_indent,
                                    indent_spaces,
                                    unit,
                                    sort_keys,
                                    true,
                                    None,
                                    None,
                                    false,
                                    held_key,
                                )?;
                            } else {
                                out.write_str("- ")?;
                                let child_indent = compact_yaml_indent(indent);
                                cursor.stream_yaml_value_at(
                                    None,
                                    out,
                                    &child_indent,
                                    indent_spaces,
                                    unit,
                                    sort_keys,
                                    true,
                                    None,
                                    None,
                                    false,
                                    held_key,
                                )?;
                            }
                            write_node_line_comments(out, indent, &cursor)?;
                            prev_had_foot = self.write_item_foot_comments_at(
                                out,
                                indent,
                                raw.bp_position(),
                                cursor.bp_position(),
                            )?;
                        } else {
                            // #1077: mirrors the mapping-field branch above
                            // -- see `write_deferred_value`'s own doc
                            // comment for the byte-for-byte spacing rule.
                            //
                            // #1485: every `- ` item is individually
                            // "compact" in real yq, deferred scalar values
                            // included -- `compact_yaml_indent`, not
                            // `deeper_yaml_indent`, is the right step here.
                            //
                            // #1079/#8783: a bare `- # d` item's own comment
                            // prints above `-` in source order with any
                            // standalone comments above the dash and between
                            // the dash and its value (`# d` before `# h`).
                            self.write_item_head_comments_with_dash(
                                out,
                                indent,
                                raw.bp_position(),
                                cursor.bp_position(),
                                wrapper_comment_span,
                            )?;
                            out.write_char('-')?;
                            let child_indent = compact_yaml_indent(indent);
                            let header_comment = if self
                                .item_owns_foot(raw.bp_position(), cursor.bp_position())
                                && cursor.style() == "flow"
                                && matches!(cursor.value(), YamlValue::Mapping(fields) if !fields.is_empty())
                            {
                                // #5058: go-yaml writes a `,` before the `}` of a non-empty flow
                                // mapping that owns a foot comment (`- {a: 1,}`).
                                let mut rendered = String::new();
                                let header_comment = write_deferred_value_with_header_comment(
                                    &mut rendered,
                                    &cursor,
                                    &child_indent,
                                    indent.chars().count(),
                                    indent_spaces,
                                    unit,
                                    sort_keys,
                                )?;
                                if rendered.ends_with('}') && !rendered.contains('\n') {
                                    rendered.insert(rendered.len() - 1, ',');
                                }
                                out.write_str(&rendered)?;
                                header_comment
                            } else {
                                write_deferred_value_with_header_comment(
                                    out,
                                    &cursor,
                                    &child_indent,
                                    indent.chars().count(),
                                    indent_spaces,
                                    unit,
                                    sort_keys,
                                )?
                            };
                            // A bare `- # c` item with nothing at all after
                            // it shares its bp with the wrapper -- same as
                            // a genuine compact scalar (`- foo # own`),
                            // since neither opens a separate child node.
                            // The parser floats such a comment onto another
                            // node's head/foot rather than parking it here
                            // (#1079), and does the same for one whose only
                            // value is a tag or anchor on the next line
                            // (#2835).
                            if !header_comment {
                                write_node_line_comments(out, indent, &cursor)?;
                            }
                            prev_had_foot = self.write_item_foot_comments_at(
                                out,
                                indent,
                                raw.bp_position(),
                                cursor.bp_position(),
                            )?;
                        }
                        elems = rest;
                    }
                    Ok(())
                }
            }
            YamlValue::Alias {
                anchor_name,
                target,
            } => {
                // #8492: an alias whose anchor is not in the result names a node the output does
                // not hold, so the node is written in its place, in flow style, which fits any
                // position an alias does (`- *x`, `k: *x`, the value of a `<<` merge key). yq
                // writes `*name`, which neither tool can read back (rule 4(a)).
                if let Some(target) = target.filter(|t| alias_floor::outside(t.bp_pos)) {
                    if let Some(name) = alias_floor::named(target.bp_pos) {
                        out.write_char('*')?;
                        return Ok(out.write_str(&name)?);
                    }
                    if let Some(name) = name_copy(target.index, anchor_name, target.bp_pos) {
                        out.write_char('&')?;
                        out.write_str(&name)?;
                        out.write_char(' ')?;
                    }
                    return target.stream_yaml_value(out, "", 0, unit, sort_keys, false);
                }
                // Preserve the alias literally rather than resolving to the
                // target's value — an unmodified/re-serialized document must
                // keep `*name` verbatim, matching real yq (issue #712).
                out.write_char('*')?;
                Ok(out.write_str(anchor_name)?)
            }
            YamlValue::Error(_) => Ok(out.write_str("null")?),
        }
    }

    /// Internal: stream this cursor's value as JSON.
    ///
    /// - `indent_spaces`: Spaces per indentation level (0 for compact)
    /// - `unit`: the character repeated `indent_spaces` times per level
    ///   (`' '` normally, `'\t'` for `--tab`).
    /// - `sort_keys`: sort each mapping's fields before writing (`-S`). See
    ///   `stream_yaml_value`'s doc comment for why materializing into a
    ///   `Vec<YamlField>` is cheap even when unsorted.
    ///
    /// **No nesting-depth guard, deliberately (#2187).** This recurses once per
    /// nesting level and checks neither `MAX_NESTING_DEPTH` nor
    /// `MAX_VALUE_TREE_DEPTH`, so `.`, `.[]` and `map(.)` stream a document the
    /// materializing builtins (`sort`, `to_entries`, ...) refuse past 256 levels,
    /// as real yq does. The recursion is bounded by the input rather than
    /// unbounded: block nesting to depth `d` costs at least `d * (d + 1) / 2`
    /// bytes of indentation, so depth grows as the square root of the document
    /// size (a 1 GiB document tops out near 46k levels), and flow/compact-inline
    /// nesting stops at the parser's own 128. 20,000 levels (a 200 MB document)
    /// streamed in a live run, well inside the 256 MiB evaluation-thread stack.
    /// A guard here would make `yq . deep.yaml` fail where yq succeeds, for no
    /// safety gain; `test_m2_streaming_lazyseq_streams_past_materialization_ceiling_2187`
    /// pins the behaviour.
    ///
    /// A node reached through an alias that yq has not exploded is written as it is (#8669).
    #[inline(always)]
    fn stream_json_value<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        current_indent: usize,
        indent_spaces: usize,
        unit: char,
        sort_keys: bool,
        walk: &mut JsonWalk,
    ) -> StreamResult {
        // #6867: every level a non-finite scalar's failure passes through adds yq's own wrap, so
        // the message carries one per node from the scalar up to the written root. Nothing runs
        // on the success path.
        self.stream_json_node(out, current_indent, indent_spaces, unit, sort_keys, walk)
            .map_err(wrap_non_finite_marshal_failure)
    }

    fn stream_json_node<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        current_indent: usize,
        indent_spaces: usize,
        unit: char,
        sort_keys: bool,
        walk: &mut JsonWalk,
    ) -> StreamResult {
        match self.value() {
            YamlValue::Null => Ok(out.write_str("null")?),
            YamlValue::String(s) => {
                // An explicit core-schema tag (`!!str`, `!!int`, …) forces
                // resolution regardless of quoting style - `!!int "5"` is the
                // number 5, not the string "5" - so it's checked before the
                // direct transcoding optimization below, which otherwise
                // always treats a quoted/block scalar as a string (#224).
                //
                // #2619: `self.value()` above already proved `self` isn't
                // `Alias` by matching `String`, so `None` skips a second
                // resolve entirely.
                if let Some(explicit) = self.explicit_tag_at(None) {
                    if let Ok(str_val) = s.as_str() {
                        if explicit == "!!float" {
                            reject_tagged_non_finite_float(&str_val)?;
                        }
                        if matches!(explicit, "!!int" | "!<tag:yaml.org,2002:int>") {
                            reject_tagged_invalid_int(&str_val)?;
                        }
                        if let Some(resolved) = resolve_tagged(&str_val, explicit) {
                            reject_non_finite_json_scalar(resolved, &str_val)?;
                            return Ok(stream_resolved_scalar_as_json(
                                out,
                                resolved,
                                &str_val,
                                self.index.canonicalize_numbers(),
                            )?);
                        }
                    }
                }
                // #7141: an integer go-yaml types `!!int` that does not fit `i64`, or a plain
                // underscore-run `!!float` Go's `ParseFloat` rejects, is yq's encoding failure.
                // Checked on the source bytes first, ahead of direct transcoding.
                if matches!(s, YamlString::Unquoted { .. })
                    && !self.index.canonicalize_numbers()
                    && (may_spell_a_large_integer(s.raw_bytes())
                        || may_spell_bad_underscored_float(s.raw_bytes()))
                {
                    if let Ok(text) = s.as_str() {
                        reject_int_past_i64(&text)?;
                        reject_underscored_float(&text)?;
                    }
                }
                // Direct transcoding optimization
                // #1615: a scalar that will not decode raises here rather
                // than degrading to a silent `null`, matching what every
                // *materializing* route (`--arg`, `-P`, `to_entries`,
                // `length`) has already done since #1247. Reported after the
                // transcode attempt rather than before it, deliberately:
                // pre-checking would mean decoding every string twice on the
                // P9 streaming fast path (a 2.3x win) to serve an input shape
                // that is almost always absent. The cost is that a partial
                // prefix of *this* scalar may already have reached `out` --
                // the same truncate-then-diagnose trade #1641 and #1679
                // settled for their own streaming sites, and strictly better
                // than the well-formed-but-wrong document it replaces.
                match stream_yaml_string_to_json(out, &s) {
                    Ok(true) => Ok(()), // Written directly as JSON string
                    Ok(false) => match s.as_str() {
                        Ok(str_val) => {
                            if s.is_unquoted() {
                                // Plain scalar - resolve per the core schema
                                let canonicalize = self.index.canonicalize_numbers();
                                let resolved = s.resolve_plain_scalar(&str_val);
                                reject_non_finite_json_scalar(resolved, &str_val)?;

                                Ok(stream_resolved_scalar_as_json(
                                    out,
                                    resolved,
                                    &str_val,
                                    canonicalize,
                                )?)
                            } else {
                                // Block scalars are always strings
                                Ok(stream_json_string(out, &str_val)?)
                            }
                        }
                        Err(e) => Err(decode_failure(e)),
                    },
                    // Already a `StreamFailure`: a writer failure stays `Fmt`
                    // rather than being reported as a decode failure (#1615).
                    Err(e) => Err(e),
                }
            }
            YamlValue::Mapping(fields) => {
                let raw = walk.aliased && !walk.is_exploded(self.bp_pos);
                let fields = if raw {
                    // #8669: its `<<` entries are members like any other.
                    YamlFields::raw(self.resolve_bare_seq_item().first_child())
                } else {
                    // The views of a merged mapping differ whenever one of its `<<` aliases names
                    // no mapping, so an ordinary merge is not looked at twice.
                    if matches!(fields.inner, FieldsInner::Merged { views_differ, .. }
                        if views_differ || merge_anchor_to_spec())
                        && self.index.merge_rendering_aliases_only()
                    {
                        reject_merge_alias_to_non_mapping(*self, &mut walk.merge)?;
                    }
                    // #4983: a mapping renders through yq's rendering expansion, not the iteration
                    // one. Pass `walk` so a merge source already exploded earlier in the same
                    // JSON result/run contributes its exploded members (#8669, #8740).
                    fields.rendered_for_json_in(walk)
                };
                if fields.is_empty() {
                    return Ok(out.write_str("{}")?);
                }
                out.write_char('{')?;
                let next_indent = current_indent + indent_spaces;
                let mut first = true;
                let mut items: Vec<_> = fields.into_iter().collect();
                if sort_keys {
                    let mut keyed: Vec<_> = items
                        .into_iter()
                        .map(|field| (field.key().key_string(), field))
                        .collect();
                    crate::util::sort::sort_slice_by(&mut keyed, |a, b| a.0.cmp(&b.0));
                    items = keyed.into_iter().map(|(_, field)| field).collect();
                }
                for field in items {
                    if !first {
                        out.write_char(',')?;
                    }
                    first = false;
                    if indent_spaces > 0 {
                        out.write_char('\n')?;
                        write_yaml_indent(out, next_indent, unit)?;
                    }

                    // Write key (#8511: undecodable keys raise instead of printing `""`; #4536
                    // JSON-sourced invalid-UTF-8 keys keep U+FFFD substitution; complex keys keep
                    // #222's `""`.)
                    if let YamlValue::String(s) = field.key() {
                        match stream_yaml_string_to_json(out, &s) {
                            Ok(true) => {} // Written directly
                            Ok(false) => match s.as_str() {
                                Ok(key_str) => stream_json_string(out, &key_str)?,
                                Err(e) => return Err(decode_failure(e)),
                            },
                            Err(StreamFailure::Decode(e)) => {
                                match json_key_with_replacement_chars(&s) {
                                    Some(text) => stream_json_string(out, &text)?,
                                    None => return Err(StreamFailure::Decode(e)),
                                }
                            }
                            Err(e) => return Err(e),
                        }
                    } else {
                        let key = field.key();
                        // A complex key's own `<<` entries are refused here, where the encoder
                        // reaches the key (#8646): the mapping's check above covers only a
                        // mapping that merges, and the key itself is written as "". Not in what
                        // an alias names, which yq writes as it is (#8669).
                        if !raw
                            && self.index.merge_rendering_aliases_only()
                            && self.index.may_have_merge_keys(self.text)
                            && matches!(key, YamlValue::Mapping(_) | YamlValue::Sequence(_))
                        {
                            reject_merge_in_complex_key(
                                complex_key_node(field.key_cursor),
                                &mut walk.merge,
                            )?;
                        }
                        // Alias/complex key (#222): resolve alias-to-scalar, else "" for complex
                        // keys; raise if an alias resolves to an undecodable string (#8511).
                        let key_str = key.checked_key_string().map_err(decode_failure)?;
                        stream_json_string(out, &key_str)?;
                    }

                    out.write_str(if indent_spaces > 0 { ": " } else { ":" })?;
                    let value = field.value_cursor();
                    // #8669: by default yq merges a source by exploding its values where they
                    // stand. Under the spec flag it merges copies.
                    if !raw
                        && value.bp_pos < self.bp_pos
                        && self.index.has_aliases()
                        && !merge_anchor_to_spec()
                    {
                        walk.explode(&value);
                    }
                    value.stream_json_value(
                        out,
                        next_indent,
                        indent_spaces,
                        unit,
                        sort_keys,
                        walk,
                    )?;
                }
                if indent_spaces > 0 {
                    out.write_char('\n')?;
                    write_yaml_indent(out, current_indent, unit)?;
                }
                Ok(out.write_char('}')?)
            }
            YamlValue::Sequence(elements) => {
                if elements.is_empty() {
                    return Ok(out.write_str("[]")?);
                }
                out.write_char('[')?;
                let next_indent = current_indent + indent_spaces;
                let mut first = true;
                let mut rest = elements;
                // `uncons_resolved_cursor`, not `uncons_cursor`: the
                // recursive `stream_json_value` call's own `explicit_tag()`
                // (String arm) doesn't resolve a bare `-` sequence-item
                // wrapper itself, so an unresolved cursor here would
                // silently drop an explicit tag on a bare-dash-deferred
                // scalar in JSON output (#835).
                while let Some((cursor, next)) = rest.uncons_resolved_cursor() {
                    if !first {
                        out.write_char(',')?;
                    }
                    first = false;
                    rest = next;
                    if indent_spaces > 0 {
                        out.write_char('\n')?;
                        write_yaml_indent(out, next_indent, unit)?;
                    }
                    // Recurse via the cursor, not the extracted `YamlValue`:
                    // an element's own tag lives on its cursor's `bp_pos`,
                    // which a bare `YamlValue` has already lost (#224).
                    cursor.stream_json_value(
                        out,
                        next_indent,
                        indent_spaces,
                        unit,
                        sort_keys,
                        walk,
                    )?;
                }
                if indent_spaces > 0 {
                    out.write_char('\n')?;
                    write_yaml_indent(out, current_indent, unit)?;
                }
                Ok(out.write_char(']')?)
            }
            YamlValue::Alias { target, .. } => {
                // Resolve the *entire* chain first (#1193), not just this
                // one hop: the resolved cursor's own `.value()` is
                // guaranteed non-`Alias`, so this recursive call terminates
                // in exactly one more step regardless of chain length.
                //
                // The node, not `stream_json_value`: the alias and its target are one node to yq's
                // encoder, so the target adds no marshal-failure wrap of its own (#6867).
                match target.and_then(|t| t.resolve_alias_target_cursor()) {
                    Some(resolved) => {
                        // #8669: what the alias names is written as it is where yq has not
                        // reached it.
                        let outer = core::mem::replace(&mut walk.aliased, true);
                        let written = resolved.stream_json_node(
                            out,
                            current_indent,
                            indent_spaces,
                            unit,
                            sort_keys,
                            walk,
                        );
                        walk.aliased = outer;
                        written
                    }
                    None => Ok(out.write_str("null")?),
                }
            }
            YamlValue::Error(_) => Ok(out.write_str("null")?),
        }
    }

    /// Write this YAML value as JSON to a string buffer.
    fn write_json_to(&self, output: &mut String) {
        match self.value() {
            YamlValue::Null => output.push_str("null"),
            YamlValue::String(s) => {
                // An explicit core-schema tag forces resolution regardless of
                // quoting style - see the mirrored check in `stream_json_value` (#224).
                //
                // #2619: `self.value()` above already proved `self` isn't
                // `Alias` by matching `String`, so `None` skips a second
                // resolve entirely.
                if let Some(explicit) = self.explicit_tag_at(None) {
                    if let Ok(str_val) = s.as_str() {
                        if let Some(resolved) = resolve_tagged(&str_val, explicit) {
                            write_resolved_scalar_as_json(
                                output,
                                resolved,
                                &str_val,
                                self.index.canonicalize_numbers(),
                            );
                            return;
                        }
                    }
                }
                // Direct transcoding optimization (avoids intermediate allocation for quoted strings)
                match write_yaml_string_to_json(output, &s) {
                    Ok(true) => {} // Written directly as JSON string
                    Ok(false) => {
                        if let Ok(str_val) = s.as_str() {
                            if s.is_unquoted() {
                                // Plain scalar - resolve per the core schema
                                write_yaml_scalar_as_json(
                                    output,
                                    s.resolve_plain_scalar(&str_val),
                                    &str_val,
                                    self.index.canonicalize_numbers(),
                                );
                            } else {
                                // Block scalars are always strings
                                write_json_string(output, &str_val);
                            }
                        } else {
                            output.push_str("null");
                        }
                    }
                    Err(_) => output.push_str("null"),
                }
            }
            YamlValue::Mapping(fields) => {
                // #4983: a mapping renders through yq's rendering expansion, not the iteration one.
                let fields = fields.rendered_for_json();
                output.push('{');
                let mut first = true;
                for field in fields {
                    if !first {
                        output.push(',');
                    }
                    first = false;

                    // Write key - try direct transcoding first
                    if let YamlValue::String(s) = field.key() {
                        match write_yaml_string_to_json(output, &s) {
                            Ok(true) => {} // Written directly
                            Ok(false) | Err(_) => {
                                // Fall back to original path
                                if let Ok(key_str) = s.as_str() {
                                    write_json_string(output, &key_str);
                                } else {
                                    output.push_str("\"\"");
                                }
                            }
                        }
                    } else {
                        // Alias/complex key (#222): resolve alias-to-scalar,
                        // else "" — the entry is kept, never dropped
                        write_json_string(output, &field.key().key_string());
                    }

                    output.push(':');

                    // Write value by recursing on the cursor
                    field.value_cursor().write_json_to(output);
                }
                output.push('}');
            }
            YamlValue::Sequence(elements) => {
                output.push('[');
                let mut first = true;
                let mut rest = elements;
                // `uncons_resolved_cursor`, not `uncons_cursor`: see the
                // matching comment in `stream_json_value`'s `Sequence` arm
                // (#835) - `write_json_to`'s own String arm has the same
                // unresolved `explicit_tag()` dependency.
                while let Some((cursor, next)) = rest.uncons_resolved_cursor() {
                    if !first {
                        output.push(',');
                    }
                    first = false;
                    rest = next;

                    // Recurse via the cursor, not `write_yaml_value_as_json`
                    // on the extracted `YamlValue`: an element's own tag
                    // lives on its cursor's `bp_pos`, which a bare
                    // `YamlValue` has already lost (#224).
                    cursor.write_json_to(output);
                }
                output.push(']');
            }
            YamlValue::Alias { target, .. } => {
                // See `stream_json_value`'s matching `Alias` arm (#1193):
                // resolve the whole chain first so this call terminates in
                // exactly one more step regardless of chain length.
                match target.and_then(|t| t.resolve_alias_target_cursor()) {
                    Some(resolved) => resolved.write_json_to(output),
                    None => output.push_str("null"),
                }
            }
            YamlValue::Error(_) => output.push_str("null"),
        }
    }

    // =========================================================================
    // YAML Metadata Access
    // =========================================================================

    /// Get the anchor name for this node, if any.
    ///
    /// Returns the anchor name (without the `&` prefix) if this node was
    /// defined with an anchor, e.g., `&myanchor value` returns `"myanchor"`.
    ///
    /// Note: For alias nodes (`*name`), this returns `None`. Use `alias()` to
    /// get the referenced anchor name for alias nodes.
    ///
    /// # Example
    /// ```ignore
    /// let yaml = b"default: &def value";
    /// let index = YamlIndex::build(yaml).unwrap();
    /// // Navigate to the anchored value and call .anchor()
    /// ```
    /// Deliberately does **not** resolve a bare `-` sequence-item wrapper
    /// itself (see `resolve_bare_seq_item`'s doc comment internally):
    /// this is called for essentially every node on `stream_yaml_value`'s
    /// hot per-field/per-item render path, where `self` is *already*
    /// guaranteed resolved by the caller, and paying the resolve cost again
    /// here measured as a real streaming regression. Callers that can't
    /// make that guarantee (arbitrary navigation, e.g. the generic `anchor`
    /// jq/yq builtin reached via `.[n]`) resolve at their own cursor's
    /// extraction point instead — see `YamlElements`' `DocumentElements`
    /// impl and `resolve_bare_seq_item`'s doc comment for the full list.
    #[inline]
    pub fn anchor(&self) -> Option<&str> {
        if let Some(anchor) = self.index.get_anchor_name(self.bp_pos) {
            // #8492: a node streamed from outside the result is a copy written in place of an
            // alias, and carries no anchor of its own ([`alias_floor`]).
            return alias_floor::part(self.bp_pos).then_some(anchor);
        }
        // #8585: an anchor on a flow collection mapping key (`{? &k {q: 1}: x}`) lives on the
        // TY-less key-wrapper node, so expose it when positioned on the inner container too.
        if self.index.has_anchors() {
            if let Some(wrapper) = self.key_wrapper_parent() {
                if let Some(anchor) = wrapper.index.get_anchor_name(wrapper.bp_pos) {
                    return alias_floor::part(wrapper.bp_pos).then_some(anchor);
                }
            }
        }
        None
    }

    /// Get the explicit YAML tag written on this node in the source
    /// (`"!!str"`, `"!custom"`, `"!<tag:example.com,2000:foo>"`, …).
    ///
    /// Returns `None` if the node has no explicit tag. Distinct from
    /// [`Self::tag`], which returns an *inferred* type label derived from the
    /// value's shape rather than the source text, and never reflects an
    /// explicit tag even when one is present (#224).
    ///
    /// # Example
    /// ```ignore
    /// let yaml = b"a: !!str 1";
    /// let index = YamlIndex::build(yaml).unwrap();
    /// // Navigate to the value and call .explicit_tag() to get Some("!!str")
    /// ```
    /// See [`Self::anchor`]'s doc comment: deliberately does not resolve a
    /// bare `-` sequence-item wrapper itself, for the same hot-path
    /// performance reason.
    ///
    /// Dereferences through an alias to the anchor definition's own tag
    /// (`x: &a !!str 1` / `y: *a` — `.y`'s cursor has no tag at its own
    /// `bp_pos`, since a YAML alias node cannot itself carry a tag; the tag
    /// lives on the anchor it points to). Mirrors every other alias-transparent
    /// accessor on this type (`as_bool`/`as_i64`/`as_f64`/`as_object`/
    /// `as_array`/`type_name` below, and `stream_json_value`'s `Alias` arm) —
    /// `explicit_tag` was the one left out (#903 review).
    #[inline]
    pub fn explicit_tag(&self) -> Option<&str> {
        // A document with no explicit tag anywhere has none at an alias's
        // target either, so skip the `value()` decode this would otherwise
        // pay just to learn whether the node is an alias (#3533: the null
        // tests that now consult the tag run on every scalar they reach).
        if !self.index.has_explicit_tags() {
            return None;
        }
        self.explicit_tag_at(Some(&self.value()))
    }

    /// Sibling of [`Self::explicit_tag`] for a caller that already knows
    /// whether this cursor is an alias, without paying for a fresh
    /// [`Self::value`] call just to make that same check again.
    ///
    /// `pub(crate)`: the CLI's own materializing walk used to call this from
    /// a separate crate (#2621), until #2664 folded it onto the library's.
    ///
    /// **Not a general-purpose default -- passing `None` is only safe when
    /// the caller can already prove this cursor isn't
    /// [`YamlValue::Alias`]** (a matched `YamlValue::String`/`Null`/etc. on
    /// this same cursor's own [`Self::value`], or a structural check such
    /// as [`Self::is_container`] -- a container position can never be an
    /// alias -- never by assumption). Unless you already have such a
    /// proof in hand, call [`Self::explicit_tag`] instead. Passing `None`
    /// without that proof does not panic: on an actual alias node it
    /// silently returns the wrong tag (the alias node's own absent one,
    /// rather than resolving through to the anchor's), which is a real,
    /// hard-to-notice correctness bug, not a crash you'd catch in testing.
    ///
    /// Pass `Some(&resolved)` when a prior [`Self::value`] call already
    /// produced it, or `None` only once that non-alias proof holds.
    ///
    /// The non-specific tag (`!`, `!<!>`, [`is_non_specific_tag`]) is no tag here: it names no kind,
    /// so yq reads the node as untagged and drops the `!` from its output (#6948). Every reader and
    /// every writer of a node's explicit tag goes through this, so a node marked only by it is the
    /// node without the mark.
    #[inline]
    pub(crate) fn explicit_tag_at(&self, known_value: Option<&YamlValue<'a, W>>) -> Option<&str> {
        if let Some(YamlValue::Alias { target, .. }) = known_value {
            // Not `target.and_then(|t| t.explicit_tag())`: `t` is a local
            // `YamlCursor` moved into the closure, so a call through `&t`
            // ties the returned `&str` to that closure-local borrow even
            // though the string data itself lives for `'a`. Read through
            // `t.index` (a `Copy` `&'a YamlIndex<W>`) directly instead, so
            // the elided lifetime resolves to `'a`, matching every other
            // `Alias` arm in this file that recurses via the cursor itself
            // rather than a getter call on it.
            return (*target)
                .and_then(|t| t.index.get_tag(t.bp_pos))
                .filter(|tag| !is_non_specific_tag(tag));
        }
        self.index
            .get_tag(self.bp_pos)
            .filter(|tag| !is_non_specific_tag(tag))
            .or_else(|| {
                // #8585: a tag on a flow collection mapping key (`{? !t {q: 1}: x}`) lives on the
                // TY-less key-wrapper node, so expose it when positioned on the inner container too.
                self.index
                    .has_explicit_tags()
                    .then(|| {
                        self.key_wrapper_parent()
                            .and_then(|w| w.index.get_tag(w.bp_pos))
                            .filter(|tag| !is_non_specific_tag(tag))
                    })
                    .flatten()
            })
    }

    /// Get the raw byte range of this node's *first* trailing same-line
    /// comment and decode it as UTF-8, distinguishing "no comment"
    /// (`Ok(None)`) from "comment present but not valid UTF-8" (`Err(_)`) —
    /// the shared decode point for [`Self::line_comment_raw`] (tolerant:
    /// invalid bytes collapse to `None`, for output/write paths that must
    /// keep rendering the rest of the document) and
    /// [`Self::line_comment_checked`] (strict: invalid bytes surface as an
    /// error, issue #797).
    ///
    /// "First" differs from "only" at a mapping key that has both a floated
    /// anchor comment and its own genuine comment (#1085), and at a flow
    /// collection or any node inside one, which also takes comments deferred
    /// past an empty value (#6334) and the one on the line of a comma below it
    /// (#9970). A caller that writes or copies the comment of such a node needs
    /// every entry: [`Self::line_comments_raw`].
    /// See [`Self::anchor`]'s doc comment: deliberately does not resolve a
    /// bare `-` sequence-item wrapper itself, for the same hot-path
    /// performance reason.
    #[inline]
    fn line_comment_raw_checked(&self) -> Result<Option<&str>, core::str::Utf8Error> {
        let span = self
            .index
            .get_line_comments(self.bp_pos)
            .first()
            .copied()
            .or_else(|| {
                // #8585: a trailing comment on a flow collection mapping key (`? {q: 1} # cmt`)
                // lives on the inner flow container, so expose it on the key-wrapper cursor too.
                self.index
                    .has_line_comments()
                    .then(|| {
                        self.collection_key_container().and_then(|inner| {
                            inner.index.get_line_comments(inner.bp_pos).first().copied()
                        })
                    })
                    .flatten()
            });
        let Some((start, end)) = span else {
            return Ok(None);
        };
        core::str::from_utf8(&self.text[start as usize..end as usize]).map(Some)
    }

    /// Get the raw trailing same-line comment for this node, `#` and all,
    /// exactly as it appears in the source (issue #710).
    ///
    /// Returns `None` if this node has no trailing comment *or* if the
    /// comment bytes aren't valid UTF-8 — this tolerant getter is for
    /// output/write paths that must keep rendering the rest of the document
    /// either way; use [`Self::line_comment_checked`] where "absent" and
    /// "invalid" need to be told apart (issue #797). Used by the write
    /// path, which re-emits the bytes verbatim after a single normalized
    /// space (matching real `yq`'s output, verified empirically: the gap
    /// before `#` is normalized to one space, but everything from `#`
    /// onward — including internal/trailing whitespace — is preserved
    /// as-is). See [`Self::line_comment`] for the stripped getter form.
    #[inline]
    pub fn line_comment_raw(&self) -> Option<&str> {
        self.line_comment_raw_checked().ok().flatten()
    }

    /// Get this node's trailing same-line comment text (the `line_comment`
    /// jq builtin, issue #710), with the leading `#` and at most one
    /// following space stripped — matching real `yq`: `# keep this` →
    /// `"keep this"`, but `#keep this` (no space after `#`) → `"#keep this"`
    /// unchanged, since there's nothing to strip.
    ///
    /// Returns `None` if this node has no trailing comment; the builtin
    /// itself maps that to `""`, matching real `yq`. Invalid UTF-8 also
    /// collapses to `None` here — use [`Self::line_comment_checked`] to
    /// tell the two apart (issue #797).
    #[inline]
    pub fn line_comment(&self) -> Option<&str> {
        let raw = self.line_comment_raw()?;
        // `raw` always starts with '#'. Only strip it (plus one following
        // space) when a space actually follows — otherwise the '#' is part
        // of the text with nothing to strip, e.g. `#keep this` stays
        // `"#keep this"` unchanged (verified against real `yq`).
        Some(raw.strip_prefix("# ").unwrap_or(raw))
    }

    /// #4268: the `# c` of a scalar sequence item written `- # c` / `    value`. The parser keys it
    /// as the item's line comment (the wrapper and a scalar value share one node), but it sits
    /// *before* the value, which is where yq reads a head comment from; an ordinary trailing
    /// comment (`- value # c`) follows the value and stays a line comment.
    fn dash_comment_of_scalar_item(&self) -> Option<(usize, usize, &str)> {
        // The cheapest test first: almost no item's wrapper holds a comment.
        let wrapper = self.parent()?;
        let &(start, end) = self.index.get_line_comments(wrapper.bp_pos).first()?;
        let wrapper_pos = wrapper.text_position()?;
        // Only the `-` wrapper of a sequence item, and only when this node is its value.
        if !starts_seq_entry(self.text, wrapper_pos)
            || wrapper.first_child()?.bp_pos != self.bp_pos
            || (start as usize) >= self.text_position()?
        {
            return None;
        }
        // A block mapping or sequence value keeps its comment on the dash line (#4231), not as
        // its head; a flow collection and a scalar take it as their head, as in yq.
        if self.is_container() && self.style() != "flow" {
            return None;
        }
        let raw = core::str::from_utf8(&self.text[start as usize..end as usize]).ok()?;
        Some((start as usize, end as usize, raw))
    }

    /// The comment lines between a value written below its key or dash and what introduces it
    /// (`a:` / `  # h` / `  x`, or `- # h` / `  x`). yq holds them as the node's head comment, so
    /// `to_yaml` of the node writes them (#8694). The index keeps them where the document's own
    /// writers print them, on what follows the value, so they are read from the text.
    ///
    /// For a scalar or alias these are its whole head. For a flow collection they are the ones its
    /// writer does not print itself: not the comment on the dash, nor a line the node, its dash or
    /// its first entry holds. A line the node holds as its foot is left out of both.
    ///
    /// Empty for a key, for a document's content (whose head the index has), for a block
    /// collection (whose first entry holds such lines), for the pair of a flow sequence (`[k: v]`,
    /// likewise) and for a null with no text.
    ///
    /// Only the text between the node before this one and this one is read, so no line of a
    /// scalar is taken for a comment and encoding every node of a document stays linear.
    fn deferred_head_comment_lines(&self) -> Vec<String> {
        let node = self.resolve_bare_seq_item();
        let collection = node.is_container();
        // Not `has_comments`: the index records no comment for some of these (`{a:` / `# h` / `[]}`).
        if (collection && node.style() != "flow")
            || node.is_document_content()
            || matches!(node.value(), YamlValue::Null)
        {
            return Vec::new();
        }
        let text = node.text;
        let Some(pos) = node.text_position().filter(|&pos| pos <= text.len()) else {
            return Vec::new();
        };
        if collection && !matches!(text.get(pos), Some(b'[' | b'{')) {
            return Vec::new();
        }
        // A value with no text of its own, only an anchor or a tag (`a:` / `  # h` / `  !!str`),
        // has no head comment in yq.
        if !collection
            && node.alias().is_none()
            && node.text_end_position().is_none_or(|end| end <= pos)
        {
            return Vec::new();
        }
        // A key is followed by its `:`.
        let end = match node.alias() {
            Some(name) => Some(pos + 1 + name.len()),
            None => node.text_end_position().filter(|&end| end > pos),
        };
        let is_key = end
            .and_then(|end| text.get(end..))
            .is_some_and(|rest| rest.iter().find(|&&b| !matches!(b, b' ' | b'\t')) == Some(&b':'));
        if is_key {
            return Vec::new();
        }
        // Where the node before this one in the document ends, or starts if it has no end.
        let bp = node.index.bp();
        let mut before = node.bp_pos;
        while before > 0 {
            before -= 1;
            if bp.is_open(before) {
                break;
            }
        }
        let before = YamlCursor::new(node.index, text, before);
        let from = before
            .text_position()
            .unwrap_or(0)
            .max(before.text_end_position().unwrap_or(0));
        let Some(gap) = text.get(from..pos) else {
            return Vec::new();
        };
        // Blanks and the node's anchor and tag only.
        let properties_only = |bytes: &[u8]| {
            bytes
                .split(u8::is_ascii_whitespace)
                .all(|word| matches!(word.first(), None | Some(b'&' | b'!')))
        };
        // The first piece ends the line of the node before, the last leads this node's line.
        let mut pieces = gap.split(|&b| b == b'\n');
        let mut line_above = pieces.next().unwrap_or_default();
        if !pieces.next_back().is_some_and(properties_only) {
            return Vec::new();
        }
        // A collection's writer prints what its item's bare `-` holds as well (#8498, #4256),
        // and a flow collection's what its first entry holds, inside it.
        let wrapper = node.sequence_item_wrapper().filter(|_| collection);
        let holds = |ranges: &[(u32, u32)], at: usize| {
            ranges.iter().any(|&(start, _)| start as usize == at)
        };
        let printed_elsewhere = |at: usize| {
            holds(node.index.get_foot_comments(node.bp_pos), at)
                || holds(node.index.get_head_comments(node.bp_pos), at)
                || collection
                    && [wrapper, node.first_child()]
                        .into_iter()
                        .flatten()
                        .any(|holder| holds(holder.index.get_head_comments(holder.bp_pos), at))
        };
        // Built from the value upwards, then reversed.
        let mut lines: Vec<String> = Vec::new();
        let mut blank = false;
        // How many of `lines` are below the topmost line of the node's own anchor or tag.
        let mut below_property = 0;
        let push = |lines: &mut Vec<String>, blank: &mut bool, comment: &[u8]| {
            if let Ok(comment) = core::str::from_utf8(comment) {
                if core::mem::take(blank) && !lines.is_empty() {
                    lines.push(String::new());
                }
                lines.push(comment.to_string());
            }
        };
        for piece in pieces.rev() {
            // Without the indent and a CRLF's `\r`; yq keeps the blanks after the comment.
            let mut line = piece.strip_suffix(b"\r").unwrap_or(piece);
            while let Some((first, rest)) = line.split_first() {
                if !first.is_ascii_whitespace() {
                    break;
                }
                line = rest;
            }
            if line.is_empty() {
                blank = true;
            } else if line[0] == b'#' {
                // `line` is a subslice of `text`.
                if !printed_elsewhere(line.as_ptr() as usize - text.as_ptr() as usize) {
                    push(&mut lines, &mut blank, line);
                }
            } else if properties_only(line) {
                below_property = lines.len();
            } else {
                line_above = line;
                break;
            }
        }
        // The index holds the whole head of a flow sequence's element, so a comment read here is the
        // foot of the element before it, or no node's, unless the element's anchor or tag is above
        // it (#6334).
        if !lines.is_empty()
            && !ends_in_property(line_above)
            && node.parent().is_some_and(|parent| {
                parent.style() == "flow" && matches!(parent.value(), YamlValue::Sequence(_))
            })
        {
            lines.truncate(below_property);
        }
        lines.reverse();
        lines
    }

    /// The standalone `#` comment lines directly above this node — its
    /// *head* comment (#798) — raw, `#` and all, one entry per line in
    /// source order. Empty when there are none.
    ///
    /// A line whose bytes aren't valid UTF-8 is skipped, matching
    /// [`Self::line_comment_raw`]'s tolerance: these getters serve output
    /// paths that must keep rendering the rest of the document.
    #[inline]
    pub fn head_comment_raw(&self) -> impl Iterator<Item = &str> {
        Self::decode_comment_lines(self.text, self.index.get_head_comments(self.bp_pos))
    }

    /// [`Self::head_comment_raw`]'s counterpart for the lines directly
    /// *below* this node — its *foot* comment (#798).
    #[inline]
    pub fn foot_comment_raw(&self) -> impl Iterator<Item = &str> {
        Self::decode_comment_lines(self.text, self.index.get_foot_comments(self.bp_pos))
    }

    /// The foot lines of a later document's content (#8760, #8788), with the blank lines between
    /// them (at most one per run).
    #[must_use]
    pub fn foot_comment_lines_within_document(&self) -> Vec<String> {
        let ranges = self.index.get_foot_comments(self.bp_pos);
        if ranges.is_empty() {
            return Vec::new();
        }
        let mut lines =
            head_comment_lines_with_blanks(self.text, ranges, self.index.after_bom(), None);
        // A block of blank lines is one blank (#8788): `null` / blank / `# f` / blank / `# g`.
        lines.dedup_by(|next, prev| next.is_empty() && prev.is_empty());
        lines
    }

    /// Shared decode for [`Self::head_comment_raw`]/[`Self::foot_comment_raw`].
    #[inline]
    fn decode_comment_lines<'t>(
        text: &'t [u8],
        ranges: &'t [(u32, u32)],
    ) -> impl Iterator<Item = &'t str> {
        ranges.iter().filter_map(move |&(start, end)| {
            core::str::from_utf8(&text[start as usize..end as usize]).ok()
        })
    }

    /// This node's head comment with each line's leading `#` and at most one
    /// following space stripped (#798) — the same `"# "`-only rule
    /// [`Self::line_comment`] applies, so `#\ttabbed` and a bare `#` come
    /// back verbatim, matching real yq.
    #[inline]
    pub fn head_comment(&self) -> impl Iterator<Item = &str> {
        self.head_comment_raw()
            .map(|raw| raw.strip_prefix("# ").unwrap_or(raw))
    }

    /// [`Self::head_comment`]'s counterpart for the foot comment (#798).
    #[inline]
    pub fn foot_comment(&self) -> impl Iterator<Item = &str> {
        self.foot_comment_raw()
            .map(|raw| raw.strip_prefix("# ").unwrap_or(raw))
    }

    /// Get this node's trailing same-line comment, distinguishing "no
    /// comment" (`Ok(None)`) from "comment present but not valid UTF-8"
    /// (`Err(_)`) — unlike [`Self::line_comment`], which silently collapses
    /// both to `None`, indistinguishable from each other (issue #797).
    /// Mirrors `parse_alias_value`'s `YamlValue::Error` handling of the
    /// identical situation for an invalid-UTF-8 anchor name.
    #[inline]
    pub fn line_comment_checked(&self) -> Result<Option<&str>, core::str::Utf8Error> {
        match self.line_comment_raw_checked()? {
            Some(raw) => Ok(Some(raw.strip_prefix("# ").unwrap_or(raw))),
            None => Ok(None),
        }
    }

    /// This node's trailing same-line comment(s), raw, `#` and all, one
    /// entry per comment in source order (#1085). Usually zero or one
    /// entry, like [`Self::line_comment_raw`]; a mapping key can hold two —
    /// a comment floated onto it from an earlier anchor's deferred value,
    /// then its own genuine same-line comment, in that order (matching the
    /// oracle: `.a.b | key | line_comment` joins them `"floated\nown"`) — and a
    /// node of a flow collection any number (see `line_comment_raw_checked`).
    ///
    /// A line whose bytes aren't valid UTF-8 is skipped, matching
    /// [`Self::line_comment_raw`]'s tolerance: these getters serve output
    /// paths that must keep rendering the rest of the document.
    #[inline]
    pub fn line_comments_raw(&self) -> impl Iterator<Item = &str> {
        Self::decode_comment_lines(self.text, self.index.get_line_comments(self.bp_pos))
    }

    /// [`Self::line_comments_raw`] with each entry's leading `#` and at most
    /// one following space stripped, the same `"# "`-only rule
    /// [`Self::line_comment`] applies.
    #[inline]
    pub fn line_comments(&self) -> impl Iterator<Item = &str> {
        self.line_comments_raw()
            .map(|raw| raw.strip_prefix("# ").unwrap_or(raw))
    }

    /// Get the anchor name that this alias references.
    ///
    /// Returns the anchor name (without the `*` prefix) if this node is an alias,
    /// e.g., `*myanchor` returns `Some("myanchor")`.
    ///
    /// Returns `None` if this node is not an alias. This matches yq's `alias` function.
    ///
    /// # Example
    /// ```ignore
    /// let yaml = b"default: &def value\nref: *def";
    /// let index = YamlIndex::build(yaml).unwrap();
    /// // Navigate to ref and call .alias() to get "def"
    /// ```
    #[inline]
    pub fn alias(&self) -> Option<&str> {
        self.index.get_alias_anchor_name(self.bp_pos)
    }

    /// Check if this node is an alias.
    #[inline]
    pub fn is_alias(&self) -> bool {
        self.index.is_alias(self.bp_pos)
    }

    /// Get the 1-based line number of this node's position in the YAML text.
    ///
    /// Returns the line number where this value starts, or where its first
    /// `&anchor`/`!tag` starts when it has one (#2712), as yq does. Line numbers
    /// are 1-based to match common editor conventions and yq's `line` function.
    ///
    /// `0` on an index [`YamlIndex::mark_json_sourced`] marked (#4382): yq decodes JSON input
    /// without keeping positions, so `line` and `column` of any node read from it are `0`.
    ///
    /// # Example
    ///
    /// ```
    /// use succinctly::yaml::YamlIndex;
    ///
    /// let yaml = b"name: Alice\nage: 30";
    /// let index = YamlIndex::build(yaml).unwrap();
    /// let root = index.root(yaml);
    ///
    /// // Root mapping is on line 1
    /// assert_eq!(root.line(), 1);
    /// ```
    #[inline]
    pub fn line(&self) -> usize {
        if self.index.canonicalize_numbers() {
            return 0;
        }
        let offset = self.metadata_position();
        let (line, _column) = self.index.to_line_column(offset, self.text);
        line
    }

    /// Get the 1-based column number of this node's position in the YAML text.
    ///
    /// Returns the column number where this value starts, or where its first
    /// `&anchor`/`!tag` starts when it has one (#2712). Column numbers are 1-based
    /// to match common editor conventions and yq's `column` function, and count
    /// characters (Unicode scalar values), not bytes, as yq does (#4364).
    ///
    /// # Example
    ///
    /// ```
    /// use succinctly::yaml::YamlIndex;
    ///
    /// let yaml = b"name: Alice\nage: 30";
    /// let index = YamlIndex::build(yaml).unwrap();
    /// let root = index.root(yaml);
    ///
    /// // Root mapping starts at column 1
    /// assert_eq!(root.column(), 1);
    /// ```
    #[inline]
    pub fn column(&self) -> usize {
        if self.index.canonicalize_numbers() {
            return 0;
        }
        let offset = self.metadata_position();
        let (_line, column) = self.index.to_line_char_column(offset, self.text);
        column
    }

    /// `line` as yq numbers it (#4363): yq's header preprocessing slurps the leading blank,
    /// comment, directive and `---` lines off the input and parses the rest, so every node's line
    /// is counted from the first content line, in every document of the stream. The inherent
    /// [`Self::line`] stays the editor line, which `yq-locate`, `at_offset` and the library API use.
    fn yq_line(&self) -> usize {
        if let Some((line, _)) = self.yq_empty_document_position() {
            return line;
        }
        // The empty document the CLI makes up (an input with none, and `-n`, #7052) holds no
        // content to number: yq's empty node is on line 0.
        if self.index.canonicalize_numbers() || self.index.synthesized_empty() {
            return 0;
        }
        self.yq_line_at(self.yq_mark_position())
    }

    /// `line` as yq numbers the byte offset `offset`.
    fn yq_line_at(&self, offset: usize) -> usize {
        let (line, _) = self.index.to_line_column(offset, self.text);
        let (lines, _) = self
            .index
            .yq_preamble(|| yq_position_preamble(self.text, self.index.slurped_header()));
        (line.saturating_sub(lines) + self.yq_unicode_breaks_before(offset, lines)).max(1)
    }

    /// `column` as yq numbers it (#4363): the content of a `--- 42` line starts at column 1, the
    /// `---` and the blanks after it being part of the slurped header.
    fn yq_column(&self) -> usize {
        if let Some((_, column)) = self.yq_empty_document_position() {
            return column;
        }
        if self.index.canonicalize_numbers() || self.index.synthesized_empty() {
            return 0;
        }
        // go-yaml marks an empty block sequence item's null one column past its `-` (#8663).
        let past_dash = usize::from(self.is_empty_block_sequence_item());
        self.yq_column_at(self.yq_mark_position()) + past_dash
    }

    /// `column` as yq numbers the byte offset `offset`.
    fn yq_column_at(&self, offset: usize) -> usize {
        // After a NEL, LS or PS on this line, the column counts from there (#8703).
        let breaks = self.index.unicode_break_ends(self.text);
        let before = breaks.partition_point(|&end| end <= offset);
        if let Some(&start) = breaks[..before].last() {
            let (_, byte_column) = self.index.to_line_column(offset, self.text);
            if start + byte_column > offset + 1 {
                let characters = self.text[start..offset]
                    .iter()
                    .filter(|byte| (**byte & 0xC0) != 0x80)
                    .count();
                return 1 + characters;
            }
        }
        let (line, column) = self.index.to_line_char_column(offset, self.text);
        let (lines, columns) = self
            .index
            .yq_preamble(|| yq_position_preamble(self.text, self.index.slurped_header()));
        if columns == 0 || line != lines + 1 {
            return column;
        }
        column.saturating_sub(columns).max(1)
    }

    /// Whether this node is the null of an empty block sequence item (`- ` with nothing after it,
    /// #8663), which yq places one column past its `-`: go-yaml marks the empty scalar with the end
    /// of the `-` token. The parser writes no node for such an item but its wrapper, at the `-`
    /// itself, so that is where [`Self::column`] puts it. An item with a property (`- !!str`) is
    /// numbered at the property instead, and one whose value is on a later line has that value as
    /// its child.
    fn is_empty_block_sequence_item(&self) -> bool {
        self.text_position()
            .is_some_and(|pos| starts_seq_entry(self.text, pos))
            && self.index.property_start(self.bp_pos).is_none()
            && !self.is_container()
            && self.first_child().is_none()
    }

    /// Where go-yaml marks this node: [`Self::metadata_position`], past any NEL, LS or PS it
    /// starts with, which go-yaml reads as a break before the node and the index keeps as part of
    /// it (`<NEL>k: 1`, #8703). A node with only a comment or a `\n` or `\r` after them (an empty
    /// value written there) stays where it is.
    fn yq_mark_position(&self) -> usize {
        let start = self.metadata_position();
        let mut offset = start;
        loop {
            match unicode_break_len(self.text, offset) {
                0 => break,
                len => offset += len,
            }
            while matches!(self.text.get(offset), Some(b' ' | b'\t')) {
                offset += 1;
            }
        }
        if matches!(self.text.get(offset), None | Some(b'\n' | b'\r' | b'#')) {
            start
        } else {
            offset
        }
    }

    /// How many NEL, LS and PS breaks go-yaml counts before `offset` (#8703): those below the
    /// `lines` lines of header, which yq slurps by `\n` alone and so never numbers.
    fn yq_unicode_breaks_before(&self, offset: usize, lines: usize) -> usize {
        let breaks = self.index.unicode_break_ends(self.text);
        if breaks.is_empty() {
            return 0;
        }
        let content = self
            .index
            .to_offset(lines + 1, 1, self.text)
            .unwrap_or(self.text.len());
        let before = breaks.partition_point(|&end| end <= offset);
        before - breaks[..before].partition_point(|&end| end <= content)
    }

    /// yq's `line` and `column` of an empty document's null (#8618), or `None` for any other node.
    ///
    /// go-yaml marks an empty document's scalar at the start of the token after it: the next
    /// `---`, a `...`, a directive, or the end of the stream, which it puts at the start of the
    /// line after the last one (`a: 1` / `---` has its second document at `[3,1]`). The null is
    /// written at the end of the text, so [`Self::line`] does not say where. A document that no
    /// token marks is at `[0,0]`: the one made up for a stream that holds none, and one whose text
    /// up to its end is all header yq slurps (`---` / `# c`), which leaves go-yaml no document.
    fn yq_empty_document_position(&self) -> Option<(usize, usize)> {
        let end = self.index.empty_document_end(self.bp_pos)?;
        // `--- !!null` is a node of its own, numbered at its property.
        if self.index.property_start(self.bp_pos).is_some() {
            return None;
        }
        let end = match end {
            super::parser::EmptyDocument::EndsAt(end) => end,
            super::parser::EmptyDocument::MarkedAt(at) => return Some(self.yq_offset_position(at)),
            super::parser::EmptyDocument::MadeUp => return Some((0, 0)),
        };
        // `--- # c` is header here whether or not the index is marked slurped
        // (`YamlIndex::mark_slurped_header`): the unmarked texts that read a header are transcoded
        // ones, which never open with a marker comment.
        // Only the first document can be all header: every later one has a document before it.
        // Asking that first also keeps a stream of many empty documents from rescanning its head.
        if self.index.yq_reads_header()
            && self.index.bp().first_child(0) == Some(self.bp_pos)
            && yq_header_holds_all(&self.text[..end], true)
        {
            return Some((0, 0));
        }
        let line = if end >= self.text.len() {
            // The line after the last one, which a text that ends in a NEL, LS or PS reaches
            // by counting that break below (#8703).
            let ends_in_break =
                self.index.unicode_break_ends(self.text).last() == Some(&self.text.len());
            self.index.to_line_column(self.text.len(), self.text).0 + usize::from(!ends_in_break)
        } else {
            self.index.to_line_column(end, self.text).0
        };
        let (lines, _) = self
            .index
            .yq_preamble(|| yq_position_preamble(self.text, self.index.slurped_header()));
        let breaks = self.yq_unicode_breaks_before(end.min(self.text.len()), lines);
        Some(((line.saturating_sub(lines) + breaks).max(1), 1))
    }

    /// yq's `line` and `column` of the byte offset `at`, which go-yaml marks a node with no text
    /// at (#8709). The end of the text is on the last line, or after a final line break on the next.
    fn yq_offset_position(&self, at: usize) -> (usize, usize) {
        // A final `\n` or `\r` opens a line the index does not hold.
        if at >= self.text.len() && matches!(self.text.last(), Some(b'\n' | b'\r')) {
            return (self.yq_line_at(self.text.len()) + 1, 1);
        }
        (self.yq_line_at(at), self.yq_column_at(at))
    }

    /// Whether this is the root node of one of the stream's documents.
    fn is_document_start(&self) -> bool {
        self.bp_pos != 0
            && self
                .index
                .document_starts()
                .binary_search(&self.bp_pos)
                .is_ok()
    }

    /// Get the 0-indexed document position in a multi-document stream.
    ///
    /// Returns the document index (0 for first document, 1 for second, etc.)
    /// for multi-document YAML files. For single-document files, returns 0.
    ///
    /// This navigates up to find the document-level ancestor (direct child of
    /// the implicit root sequence), then counts preceding siblings to determine
    /// the document index.
    ///
    /// # Example
    ///
    /// ```ignore
    /// use succinctly::yaml::YamlIndex;
    ///
    /// let yaml = b"---\nname: Alice\n---\nname: Bob";
    /// let index = YamlIndex::build(yaml).unwrap();
    /// let root = index.root(yaml);
    ///
    /// // Navigate to first document's content
    /// if let Some(doc1) = root.first_child() {
    ///     assert_eq!(doc1.document_index(), Some(0));
    /// }
    /// ```
    pub fn document_index(&self) -> Option<usize> {
        // If we're at the root (bp_pos=0), there's no document index
        if self.bp_pos == 0 {
            return None;
        }

        // A document's root is found in the list without climbing to the stream's node (#2427).
        if let Ok(document) = self.index.document_starts().binary_search(&self.bp_pos) {
            return Some(document);
        }

        // A document's subtree is contiguous in BP order and follows its root, so the document
        // holding any other node is the last whose root comes before it: a binary search of the
        // list, not a climb of one `enclose` per level to the stream's node (#4871; ADR-0030 P2,
        // #5429, where `--eval-all` asks it of every node whose presentation it resolves). A list
        // with no document (a root with no children) answers `None`, as the climb did.
        let starts = self.index.document_starts();
        if starts.is_empty() {
            return None;
        }
        Some(
            starts
                .partition_point(|&start| start <= self.bp_pos)
                .saturating_sub(1),
        )
    }

    /// Whether this scalar may hold presentation, read over its own line where that is enough
    /// ([`YamlIndex::scalar_may_hold_presentation`], #5429).
    #[must_use]
    pub fn scalar_may_hold_presentation(&self) -> bool {
        self.index
            .scalar_may_hold_presentation(self.text, self.bp_pos)
    }

    /// Get the style of this node.
    ///
    /// Returns the YAML style indicator:
    /// - `""` for block style (the default for most values)
    /// - `"flow"` for flow mappings `{}` or sequences `[]`
    /// - `"double"` for double-quoted strings
    /// - `"single"` for single-quoted strings
    /// - `"literal"` for literal block scalars `|`
    /// - `"folded"` for folded block scalars `>`
    ///
    /// Note: This is a simplified implementation that infers style from
    /// the text representation rather than preserving original metadata.
    /// It skips a leading anchor (`&name`) but not an explicit tag; explicit
    /// tags are currently rejected by the parser entirely, so this is not
    /// reachable today, but would need addressing alongside tag support.
    /// See [`Self::anchor`]'s doc comment: deliberately does not resolve a
    /// bare `-` sequence-item wrapper itself, for the same hot-path
    /// performance reason (this method already re-derives from text on
    /// every call, so an unconditional resolve here is doubly costly).
    /// Left unresolved, the wrapper's own text position is the `-`
    /// indicator itself, which never matches any style byte below, so an
    /// already-unresolved caller sees no style for the value it wraps
    /// rather than the value's real one (#835) — callers that can't
    /// guarantee `self` is already resolved must resolve first themselves.
    pub fn style(&self) -> &'static str {
        // JSON has exactly one syntactic style for every container/string --
        // it isn't a deliberate style choice the way YAML's block/flow or
        // plain/quoted distinction is. Reporting it here would make the
        // writer "preserve" flow style/quoting on every JSON-sourced node
        // regardless of what the query did, which is not what real yq does:
        // JSON -> YAML output always uses YAML's own default (block
        // collections, unquoted scalars where safe) rather than echoing
        // JSON's own `{}`/`""` syntax back (#1398). Style detection stays
        // meaningful for JSON-sourced *output*'s number canonicalization
        // sibling, `canonicalize_numbers` -- this only suppresses the style
        // string itself.
        if self.index.canonicalize_numbers() {
            return "";
        }
        let Some(text_pos) = self.text_position() else {
            return "";
        };

        if text_pos >= self.text.len() {
            return "";
        }

        // Skip a leading property (anchor and/or tag) if present
        let effective_pos = if matches!(self.text[text_pos], b'&' | b'!') {
            self.skip_properties_and_whitespace(text_pos)
        } else {
            text_pos
        };

        if effective_pos >= self.text.len() {
            return "";
        }

        match self.text[effective_pos] {
            // #6889: a block collection begins where its first key does, so a quoted key there is
            // the key's quote, not the collection's style (yq answers `""` for the mapping).
            b'"' | b'\'' if self.is_container() => "",
            b'"' => "double",
            b'\'' => "single",
            b'|' => "literal",
            b'>' => "folded",
            // A mapping keyed by a flow collection (`[a, b]: v`) begins where
            // its first key does, so it reads `[`/`{` here without being a
            // flow node itself (#1188). A real flow container opens on its own
            // delimiter, one byte before its first child.
            b'{' | b'[' => {
                if self.is_container()
                    && self
                        .first_child()
                        .is_some_and(|child| child.text_position() == Some(text_pos))
                {
                    ""
                } else {
                    "flow"
                }
            }
            // #6891: the single `k: v` pair of a flow sequence (`[cron: "40 1 * * *"]`) is a mapping
            // of its own that begins at its key; yq reports it as flow, as it does `{k: v}`.
            _ if self.is_container() && self.is_flow_sequence_element() => "flow",
            _ => "",
        }
    }

    /// Whether this node's parent is a flow sequence (`[...]`) that holds it as an element.
    fn is_flow_sequence_element(&self) -> bool {
        let Some(parent) = self.parent() else {
            return false;
        };
        // A document's parent is the virtual sequence of documents, whose text position is the
        // first document's: when that one opens with `[`, a later block document is no flow
        // element (#6986).
        if parent.bp_pos == 0 {
            return false;
        }
        let Some(pos) = parent.text_position() else {
            return false;
        };
        let pos = if matches!(parent.text.get(pos), Some(b'&' | b'!')) {
            parent.skip_properties_and_whitespace(pos)
        } else {
            pos
        };
        parent.is_container() && parent.text.get(pos) == Some(&b'[')
    }

    /// Get the YAML type tag for this node.
    ///
    /// Returns the inferred YAML type tag based on the value type:
    /// - `"!!null"` for null values
    /// - `"!!bool"` for boolean values (true/false)
    /// - `"!!int"` for integer values
    /// - `"!!float"` for floating-point values
    /// - `"!!str"` for string values
    /// - `"!!seq"` for sequences (arrays)
    /// - `"!!map"` for mappings (objects)
    ///
    /// Note: This is the tag of the node's *resolved* value, not necessarily
    /// its literal source text. One of the 5 core-schema tags (`!!str`,
    /// `!!null`, `!!bool`, `!!int`, `!!float`) written explicitly in the
    /// source forces that resolution (`!!str 1` returns `"!!str"`, not the
    /// `"!!int"` the bare content would infer); any other explicit tag (a
    /// custom tag, `!!seq`, `!!map`, …) does not change it, and this falls
    /// through to inferring from the content instead. Use
    /// [`Self::explicit_tag`] for the literal source-level tag text, which is
    /// `None` unless one was actually written (#224).
    pub fn tag(&self) -> &'static str {
        match self.value() {
            YamlValue::Null => "!!null",
            YamlValue::String(s) => {
                // #2619: `self.value()` above already proved `self` isn't
                // `Alias` by matching `String`, so `None` skips a second
                // resolve entirely.
                if let Some(explicit) = self.explicit_tag_at(None) {
                    if let Ok(str_val) = s.as_str() {
                        if let Some(resolved) = resolve_tagged(&str_val, explicit) {
                            return resolved.tag();
                        }
                    }
                }
                // No explicit tag, or not one of the 5 core-schema tags -
                // infer type from plain scalars per the YAML 1.2 core
                // schema; quoted/block scalars are always strings.
                if s.is_unquoted() {
                    if let Ok(str_val) = s.as_str() {
                        return s.resolve_plain_scalar(&str_val).tag();
                    }
                }
                "!!str"
            }
            YamlValue::Mapping(_) => "!!map",
            YamlValue::Sequence(_) => "!!seq",
            YamlValue::Alias { target, .. } => {
                // Return the tag of the fully-resolved target (#1193): see
                // `stream_json_value`'s matching `Alias` arm.
                match target.and_then(|t| t.resolve_alias_target_cursor()) {
                    Some(resolved) => resolved.tag(),
                    // `target` is always `Some` for a `YamlIndex::build`-produced
                    // index (see `parse_alias_value`), so this arm is unreachable
                    // defense in depth; its hit status flips with instrumentation
                    // rather than with any test, hence the marker (#1374 follow-up).
                    None => "!!null", // patchcov: coverage tolerate-line reason="unreachable: an alias target is never None for a built index (#1374)"
                }
            }
            YamlValue::Error(_) => "!!null",
        }
    }

    /// Get the kind of this node.
    ///
    /// Returns the structural kind of the node:
    /// - `"scalar"` for scalar values (strings, numbers, booleans, null)
    /// - `"seq"` for sequences (arrays)
    /// - `"map"` for mappings (objects)
    /// - `"alias"` for unexploded alias references (`*name`)
    ///
    /// Note: This matches yq's `kind` function which reports aliases as a distinct kind.
    pub fn kind(&self) -> &'static str {
        // Check if this is an alias first (before resolving the value)
        if self.is_alias() {
            return "alias";
        }
        // A container's kind is in the type bits: building its value would read all of a
        // mapping's keys for a merge key just to say `map` (#4866).
        if self.bp_pos != 0 && self.is_container() {
            // yq reads an explicit `!!null` on a collection as the null it names, which is a
            // scalar (`i: !!null {a: 1}`).
            if self.index.has_explicit_tags() && self.explicit_tag_at(None) == Some("!!null") {
                return "scalar";
            }
            return if self.index.is_sequence_at_bp(self.bp_pos) {
                "seq"
            } else {
                "map"
            };
        }
        match self.value() {
            YamlValue::Null | YamlValue::String(_) => "scalar",
            YamlValue::Sequence(_) => "seq",
            YamlValue::Mapping(_) => "map",
            YamlValue::Alias { .. } => "alias",
            YamlValue::Error(_) => "scalar",
        }
    }

    /// Get a reference to the underlying YAML index.
    #[inline]
    pub fn index(&self) -> &YamlIndex<W> {
        self.index
    }

    /// Whether a node below this one, at any depth, has a comment (a line, head or foot comment);
    /// this node's own do not count (#6986).
    #[inline]
    #[must_use]
    pub fn has_comment_below(&self) -> bool {
        self.index.has_comment_below(self.bp_pos)
    }

    /// Get a reference to the underlying YAML text.
    #[inline]
    pub fn text(&self) -> &'a [u8] {
        self.text
    }

    /// Create a cursor at the specified byte offset (0-indexed).
    ///
    /// Returns `None` if:
    /// - The offset is out of bounds
    /// - The offset doesn't correspond to a valid node
    ///
    /// This enables position-based navigation in jq queries via `at_offset(n)`.
    ///
    /// Note: For consistency with how yq evaluates expressions, if the offset
    /// lands on the document root sequence wrapper in a single-document file,
    /// this returns the document content instead of the wrapper.
    pub fn cursor_at_offset(&self, offset: usize) -> Option<Self> {
        if offset >= self.text.len() {
            return None;
        }

        // Get the rank at this position (count of IB bits in [0, offset))
        let rank = self.index.ib_rank1(offset);

        // Determine which structural element contains this offset
        let struct_text_pos = if let Some(struct_pos) = self.index.ib_select1(rank) {
            if struct_pos == offset {
                // We're exactly at a structural position - use this one
                struct_pos
            } else if rank > 0 {
                // We're inside a value - the containing node started at the previous IB bit
                self.index.ib_select1(rank - 1)?
            } else {
                return None;
            }
        } else if rank > 0 {
            self.index.ib_select1(rank - 1)?
        } else {
            return None;
        };

        // Find the BP position for this text position using binary search
        let bp_pos = self.index.find_bp_at_text_pos(struct_text_pos)?;

        let cursor = YamlCursor {
            text: self.text,
            index: self.index,
            bp_pos,
        };

        // For consistency with yq evaluation: if we land on the document root
        // sequence wrapper (bp_pos == 0, which is a sequence), navigate to
        // the first document's content. This matches how yq '.' works.
        if bp_pos == 0 && self.index.is_sequence_at_bp(0) {
            // Navigate to first document content (skip sequence wrapper)
            cursor.first_child()
        } else {
            Some(cursor)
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

/// Write a string with JSON escaping into a `String`.
///
/// The buffered face of [`stream_json_string`], which owns the single
/// implementation. Kept as its own function so the ten `&mut String` call
/// sites don't each have to discard an error that cannot happen.
#[inline]
fn write_json_string(output: &mut String, s: &str) {
    // `String`'s `fmt::Write` impl forwards to `push_str` and always returns
    // `Ok`, so there is no error to propagate -- the same reasoning
    // `jq::escape::escape_json_body` states for the other side of this same
    // generic/buffered split.
    let _ = stream_json_string(output, s);
}

// ============================================================================
// Direct YAML→JSON Transcoding (Zero-Copy for Escaped Strings)
// ============================================================================

/// Write a JSON character escape sequence to output.
/// Helper for direct transcoding functions.
///
/// Everything >= 0x20 except U+2028/U+2029 (which yq always escapes, see
/// `stream_json_escape`) -- including C1 controls 0x80-0x9F and higher
/// codepoints -- streams as raw UTF-8, matching `stream_json_escape`'s policy
/// and yq's own output: JSON only requires escaping `"`, `\`, and C0
/// controls. An earlier version of this function additionally re-escaped
/// non-ASCII characters as `\u00XX`/`\uXXXX`, which diverged from
/// `stream_json_escape`/yq for any string reached through this non-streaming
/// transcode path (#532) -- a divergence that already had to be corrected
/// twice before this collapsed onto one definition (#1823), the same
/// pattern #1638 fixed for `write_resolved_scalar_as_json`/
/// `stream_resolved_scalar_as_json`.
#[inline]
fn write_json_escape(output: &mut String, ch: char) {
    // `String`'s `fmt::Write` impl forwards to `push_str`/`push` and always
    // returns `Ok`, so there is no error to propagate -- the same reasoning
    // `write_json_string` states for its own generic/buffered split above.
    let _ = stream_json_escape(output, ch);
}

/// Scan a run of literal spaces/tabs starting at `i`.
///
/// Returns the end of the run and whether the run is immediately followed by
/// a literal line break — in which case YAML line folding (spec 7.3) discards
/// the run. Escaped whitespace (`\t`, `\ `) never reaches this helper: escape
/// arms emit it directly, so it is always preserved as content.
///
/// `json_sourced` (#3380): never reports "at a break" -- a raw `\r`/`\n`
/// never folds for JSON-sourced content (see [`transcode_double_quoted_to_json`]'s
/// own doc comment), so there is no fold ahead for a whitespace run to be
/// discarded before.
#[inline]
fn scan_ws_run(bytes: &[u8], i: usize, json_sourced: bool) -> (usize, bool) {
    let mut j = i;
    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
        j += 1;
    }
    (
        j,
        !json_sourced && j < bytes.len() && is_line_break(bytes[j]),
    )
}

/// Transcode a double-quoted YAML string directly to JSON output.
/// Avoids intermediate String allocation by decoding YAML escapes and
/// re-encoding as JSON escapes in a single pass.
///
/// `json_sourced` (#3380): a raw, unescaped `\r`/`\n` byte is a genuine
/// multi-line-source line break in real YAML, so folding it per YAML 7.3 is
/// correct there -- but the same byte inside a *JSON* string value is just
/// literal content the source never intended as a fold candidate (JSON
/// strings are always one physical line; the byte only reaches here because
/// `-p=json` input is parsed by this same YAML-flow-grammar reader, #996).
/// Confirmed live against yq v4.53.3: it preserves the byte losslessly
/// rather than folding it. When set, a raw `\r`/`\n` is JSON-escaped as
/// ordinary content instead, matching every other raw control byte this
/// function already preserves (tab, U+00A0, ...).
fn transcode_double_quoted_to_json(
    output: &mut String,
    bytes: &[u8],
    json_sourced: bool,
) -> Result<(), YamlStringError> {
    output.push('"');
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() {
                    return Err(YamlStringError::InvalidEscape);
                }
                i += 1;
                match bytes[i] {
                    // YAML escapes that map directly to JSON escapes
                    b'n' => output.push_str("\\n"),
                    b'r' => output.push_str("\\r"),
                    b't' | b'\t' => output.push_str("\\t"),
                    b'"' => output.push_str("\\\""),
                    b'\\' => output.push_str("\\\\"),
                    b'/' => output.push('/'),
                    b' ' => output.push(' '),
                    b'\'' if !json_sourced => output.push('\''), // go-yaml (#8759)
                    // YAML escapes that need JSON \uXXXX encoding
                    b'0' => output.push_str("\\u0000"),
                    b'a' => output.push_str("\\u0007"), // bell
                    b'b' => output.push_str("\\u0008"), // backspace
                    b'v' => output.push_str("\\u000b"), // vertical tab
                    b'f' => output.push_str("\\u000c"), // form feed
                    b'e' => output.push_str("\\u001b"), // escape
                    // \N and \_ are C1/Latin-1 codepoints that yq streams as
                    // raw UTF-8 (not JSON-escaped) — route through
                    // write_json_escape so they get the same treatment as
                    // any other char >= 0x20 (#532).
                    b'N' => write_json_escape(output, '\u{0085}'), // next line
                    b'_' => write_json_escape(output, '\u{00a0}'), // non-breaking space
                    // \L and \P are always JSON-escaped by yq, even as raw
                    // literal bytes — not merely because write_json_escape
                    // treats them as "control" codepoints (it doesn't).
                    // Keep them hardcoded rather than routing through
                    // write_json_escape.
                    b'L' => output.push_str("\\u2028"), // line separator
                    b'P' => output.push_str("\\u2029"), // paragraph separator
                    b'\n' | b'\r' => {
                        // Escaped line break - skip entirely, CRLF included
                        i += line_break_len(bytes, i);
                        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                            i += 1;
                        }
                        continue;
                    }
                    b'x' => {
                        // \xNN - 2 hex digits (shared with parser, #8801)
                        let (ch, last) =
                            decode_yaml_x_escape(bytes, i).ok_or(YamlStringError::InvalidEscape)?;
                        let val = u32::from(ch);
                        if (0x20..=0x7F).contains(&val) && val != 0x22 && val != 0x5C {
                            output.push(ch);
                        } else {
                            write_json_escape(output, ch);
                        }
                        i = last;
                    }
                    b'u' => {
                        // \uNNNN - 4 hex digits
                        let (ch, last) = decode_u_escape(bytes, i, json_sourced)?;
                        write_json_escape(output, ch);
                        i = last;
                    }
                    b'U' => {
                        // \UNNNNNNNN - 8 hex digits (shared with parser, #8801)
                        let (ch, last) = decode_yaml_big_u_escape(bytes, i)
                            .ok_or(YamlStringError::InvalidEscape)?;
                        write_json_escape(output, ch);
                        i = last;
                    }
                    _ => return Err(YamlStringError::InvalidEscape),
                }
                i += 1;
            }
            b if is_line_break(b) && json_sourced => {
                // #3380: literal content, not a fold candidate -- see this
                // function's own doc comment.
                write_json_escape(output, b as char);
                i += 1;
            }
            b'\r' | b'\n' => {
                // Line folding: handle newlines - fold to space or preserve empty lines
                i = transcode_fold_line_break_to_json(bytes, i, output);
            }
            b'"' => {
                // Quote inside string needs escaping
                output.push_str("\\\"");
                i += 1;
            }
            b'\t' => {
                // Literal whitespace run: folded away before a literal line
                // break, otherwise content (tabs escaped for JSON)
                let (j, at_break) = scan_ws_run(bytes, i, json_sourced);
                if !at_break {
                    for &b in &bytes[i..j] {
                        if b == b'\t' {
                            output.push_str("\\t");
                        } else {
                            output.push(' ');
                        }
                    }
                }
                i = j;
            }
            b if b < 0x20 => {
                // Control character needs escaping
                write_json_escape(output, b as char);
                i += 1;
            }
            _ => {
                // Regular content - copy until we hit special char
                let start = i;
                while i < bytes.len() {
                    let b = bytes[i];
                    if matches!(b, b'\\' | b'\n' | b'\r' | b'"') || b < 0x20 {
                        break;
                    }
                    i += 1;
                }
                // Trailing literal whitespace folds away before a literal
                // line break (the span can only end in spaces; tabs break it)
                let mut end = i;
                if i < bytes.len() {
                    let (j, at_break) = scan_ws_run(bytes, i, json_sourced);
                    if at_break {
                        while end > start && bytes[end - 1] == b' ' {
                            end -= 1;
                        }
                        i = j;
                    }
                }
                // Copy the safe span
                let chunk = core::str::from_utf8(&bytes[start..end])
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
                // `String`'s `fmt::Write` never fails (see `write_json_string`).
                let _ = crate::jq::escape::write_json_span_yq(output, chunk);
            }
        }
    }

    output.push('"');
    Ok(())
}

/// Transcode a single-quoted YAML string directly to JSON output.
fn transcode_single_quoted_to_json(
    output: &mut String,
    bytes: &[u8],
) -> Result<(), YamlStringError> {
    output.push('"');
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'\'' if i + 1 < bytes.len() && bytes[i + 1] == b'\'' => {
                // '' -> ' (no JSON escaping needed for single quote)
                output.push('\'');
                i += 2;
            }
            b'\r' | b'\n' => {
                // Line folding
                i = transcode_fold_line_break_to_json(bytes, i, output);
            }
            b'"' => {
                // Quote needs escaping in JSON
                output.push_str("\\\"");
                i += 1;
            }
            b'\\' => {
                // Backslash needs escaping in JSON
                output.push_str("\\\\");
                i += 1;
            }
            b'\t' => {
                // Literal whitespace run: folded away before a literal line
                // break, otherwise content (tabs escaped for JSON)
                let (j, at_break) = scan_ws_run(bytes, i, false);
                if !at_break {
                    for &b in &bytes[i..j] {
                        if b == b'\t' {
                            output.push_str("\\t");
                        } else {
                            output.push(' ');
                        }
                    }
                }
                i = j;
            }
            b if b < 0x20 => {
                // Control character needs escaping
                write_json_escape(output, b as char);
                i += 1;
            }
            _ => {
                // Regular content - copy until we hit special char
                let start = i;
                while i < bytes.len() {
                    let b = bytes[i];
                    if matches!(b, b'\n' | b'\r' | b'"' | b'\\') || b < 0x20 {
                        break;
                    }
                    // Check for '' escape
                    if b == b'\'' && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        break;
                    }
                    i += 1;
                }
                // Trailing literal whitespace folds away before a literal
                // line break (the span can only end in spaces; tabs break it)
                let mut end = i;
                if i < bytes.len() {
                    let (j, at_break) = scan_ws_run(bytes, i, false);
                    if at_break {
                        while end > start && bytes[end - 1] == b' ' {
                            end -= 1;
                        }
                        i = j;
                    }
                }
                let chunk = core::str::from_utf8(&bytes[start..end])
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
                // `String`'s `fmt::Write` never fails (see `write_json_string`).
                let _ = crate::jq::escape::write_json_span_yq(output, chunk);
            }
        }
    }

    output.push('"');
    Ok(())
}

/// Handle line folding during direct transcoding.
/// Returns the new position after processing the line break(s).
/// Trailing literal whitespace before the break is handled by the callers
/// (folded away per YAML 7.3); escaped whitespace already in `output` is
/// content and must not be trimmed here.
fn transcode_fold_line_break_to_json(bytes: &[u8], mut i: usize, output: &mut String) -> usize {
    // Skip the first line break
    i += line_break_len(bytes, i);

    // Count empty lines
    let mut empty_lines = 0;
    loop {
        // Skip whitespace at start of line
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }

        // Check if this is an empty line
        if i < bytes.len() && is_line_break(bytes[i]) {
            empty_lines += 1;
            i += line_break_len(bytes, i);
        } else {
            break;
        }
    }

    // Output the folded result
    if empty_lines == 0 {
        // Single line break -> space
        output.push(' ');
    } else {
        // Empty lines -> newlines (per YAML spec, no leading space)
        for _ in 0..empty_lines {
            output.push_str("\\n");
        }
    }

    i
}

/// Write a YamlString directly to JSON output, avoiding intermediate allocation
/// for strings that need escape decoding.
///
/// Returns true if the string was written as a JSON string (quoted),
/// false if it should be treated as a scalar for type detection.
///
/// **All-or-nothing on failure.** The transcoders push the opening `"` -- and
/// whatever prefix they already converted -- into `output` before they can
/// discover a bad escape, and every caller's `Err(_)` arm then appends its own
/// `null`/`""` fallback after it. The two concatenated into JSON that no parser
/// could read (`{"b": "xnull}` for a value, `{"a"": 1}` for a key, both at exit
/// 0 -- #1247). Rewinding to the entry length here fixes every call site at
/// once instead of asking each to remember; the value still degrades to the
/// caller's fallback, it just no longer corrupts the document around it.
fn write_yaml_string_to_json(
    output: &mut String,
    s: &YamlString<'_>,
) -> Result<bool, YamlStringError> {
    let mark = output.len();
    let result = write_yaml_string_to_json_at(output, s);
    if result.is_err() {
        output.truncate(mark);
    }
    result
}

/// The body of [`write_yaml_string_to_json`], which owns the rollback. Never
/// call this directly -- a partial write escaping it is the bug above.
fn write_yaml_string_to_json_at(
    output: &mut String,
    s: &YamlString<'_>,
) -> Result<bool, YamlStringError> {
    match s {
        YamlString::DoubleQuoted {
            text,
            start,
            json_sourced,
        } => {
            let end = YamlString::find_double_quote_end(text, *start);
            let bytes = &text[*start + 1..end - 1]; // Strip quotes

            // Check if we need decoding (has escapes or newlines)
            if double_quoted_is_verbatim(bytes, *json_sourced) {
                // Fast path: no decoding needed, just JSON-escape
                let s = core::str::from_utf8(bytes).map_err(|_| YamlStringError::InvalidUtf8)?;
                write_json_string(output, s);
            } else if !json_sourced && double_quoted_needs_decoder(bytes) {
                // U+0085/U+2028/U+2029 fold as go-yaml reads them (#4913), and a break after an
                // escaped break is kept (#6067). Rare, so decode and escape rather than teach the
                // transcoder a second kind of break.
                write_json_string(output, &decode_double_quoted(bytes, false)?);
            } else {
                // Transcode directly: YAML escapes → JSON escapes
                transcode_double_quoted_to_json(output, bytes, *json_sourced)?;
            }
            Ok(true) // Always a string, no type detection
        }
        YamlString::SingleQuoted { text, start } => {
            let end = YamlString::find_single_quote_end(text, *start);
            let bytes = &text[*start + 1..end - 1]; // Strip quotes

            // Check if we need decoding (has '' or newlines)
            if single_quoted_is_verbatim(bytes) {
                // Fast path: no decoding needed, just JSON-escape
                let s = core::str::from_utf8(bytes).map_err(|_| YamlStringError::InvalidUtf8)?;
                write_json_string(output, s);
            } else if holds_unicode_scalar_break(bytes) {
                // See the double-quoted arm (#4913).
                write_json_string(output, &decode_single_quoted(bytes)?);
            } else {
                // Transcode directly
                transcode_single_quoted_to_json(output, bytes)?;
            }
            Ok(true) // Always a string, no type detection
        }
        YamlString::BlockLiteral { .. } | YamlString::BlockFolded { .. } => {
            // Block scalars are always strings (yq/JSON semantics): no type
            // detection, and empty content is "" rather than null (#222)
            let decoded = s.as_str()?;
            write_json_string(output, &decoded);
            Ok(true)
        }
        YamlString::Unquoted { .. } => {
            // Plain scalars need type detection
            // Return false to signal caller should use the original path
            Ok(false)
        }
    }
}

/// Fast integer to string formatting without allocation.
///
/// Generic over the sink so the streaming JSON writer gets the same
/// hand-rolled digit loop the buffered one always had -- it used to fall back
/// to `write!(out, "{n}")` and the whole `core::fmt` machinery behind it
/// (#965).
#[inline]
fn write_i64<W: core::fmt::Write>(output: &mut W, mut n: i64) -> core::fmt::Result {
    if n == 0 {
        return output.write_char('0');
    }

    if n < 0 {
        output.write_char('-')?;
        // Handle MIN value specially to avoid overflow
        if n == i64::MIN {
            return output.write_str("9223372036854775808");
        }
        n = -n;
    }

    // Buffer for digits (max 19 digits for i64)
    let mut buf = [0u8; 20];
    let mut i = buf.len();

    while n > 0 {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }

    // SAFETY: buf contains only ASCII digits
    output.write_str(unsafe { core::str::from_utf8_unchecked(&buf[i..]) })
}

/// Formats a finite `f64`, always keeping a fractional part.
///
/// A scalar that [`resolve_plain`] typed as `!!float` must not be emitted as an
/// integer: `1.0` is a float, and printing it as `1` changes its type on a
/// round trip (issue #169). Rust's `Display` for `f64` drops the `.0` from
/// whole values and never uses exponent notation, so the absence of a `.` is
/// the only case needing repair.
///
/// Shared with the streaming writer and the `yq` CLI's printers as their
/// common fallback for a *nested* (non-root) computed float, where real
/// yq instead emits an explicit `!!float` tag to keep the value's type
/// unambiguous -- a mechanism succinctly's YAML emitters don't have (see
/// [`format_float_yq_yaml`]'s doc comment, issue #949). A root-position
/// scalar routes through [`format_float_yq_yaml`] instead, matching real
/// yq's own root-only decimal-point-dropping rule.
#[must_use]
pub fn format_float_with_fraction(f: f64) -> String {
    // #2542: Rust's shortest-round-trip formatter and real yq's own dtoa
    // (Go's `strconv.FormatFloat`) can disagree on the rare exact decimal
    // tie -- see `crate::jq::correct_shortest_decimal_tiebreak`'s own doc
    // comment, which this and every other yq float formatter below share.
    let mut buf = crate::jq::correct_shortest_decimal_tiebreak(f, float_display_string(f), 0);
    if !buf.as_bytes().contains(&b'.') {
        buf.push_str(".0");
    }
    buf
}

/// `f`'s shortest round-trip digits as a `String` sized for them up front (#4915): `f.to_string()`
/// starts at 8 bytes and grows to 16 and 32 for a 17-digit float, two reallocations per number.
fn float_display_string(f: f64) -> String {
    use core::fmt::Write;
    let mut out = String::with_capacity(32);
    // Writing to a `String` cannot fail.
    let _ = write!(out, "{f}");
    out
}

/// A fixed buffer for the text of one ordinary-magnitude float, so printing it allocates nothing
/// (#4915). 40 bytes holds the longest `f64` `Display` text below yq's scientific threshold.
struct StackText {
    buf: [u8; 40],
    len: usize,
}

impl StackText {
    fn new() -> Self {
        Self {
            buf: [0; 40],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        // Only `write_str` fills it, and only with whole `&str`s.
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl core::fmt::Write for StackText {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.len + s.len();
        if end > self.buf.len() {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Write `f` the way [`format_float_yq`] spells it, without building a `String` for the common
/// case (#4915): an ordinary magnitude whose shortest digits contain a point. The tie-break
/// correction ([`crate::jq::correct_shortest_decimal_tiebreak`]) can only rewrite such a number
/// when its last digit is `3` -- it needs the last digit odd, and a tie at `k` fractional digits
/// needs `5^k | 2n - 1`, hence `n % 5 == 3`, hence a last digit of `3` -- so every other number is
/// printed as formatted. A scientific magnitude is written by [`write_float_yq_scientific`] (#4923)
/// and a whole number takes [`format_float_yq`] itself, so the two cannot disagree.
fn write_float_yq<W: core::fmt::Write>(out: &mut W, f: f64) -> core::fmt::Result {
    if yq_float_is_scientific(f) {
        return write_float_yq_scientific(out, f);
    }
    let mut text = StackText::new();
    if core::fmt::write(&mut text, format_args!("{f}")).is_ok() {
        let s = text.as_str();
        if s.as_bytes().contains(&b'.') {
            let tie = s.as_bytes().last() == Some(&b'3')
                && crate::jq::shortest_decimal_is_wrong_tie(f, s, 0);
            return write_decimal_digits(out, s, tie);
        }
    }
    out.write_str(&format_float_yq(f))
}

/// `digits` (ASCII, non-empty when `tie`), with its last digit one lower when it is the wrong side
/// of a tie ([`crate::jq::shortest_decimal_is_wrong_tie`]): what
/// [`crate::jq::correct_shortest_decimal_tiebreak`] does to an owned `String`, written without one.
fn write_decimal_digits<W: core::fmt::Write>(
    out: &mut W,
    digits: &str,
    tie: bool,
) -> core::fmt::Result {
    match digits.as_bytes().split_last() {
        Some((&last, _)) if tie => {
            let (head, _) = digits.split_at(digits.len() - 1);
            out.write_str(head)?;
            out.write_char(char::from(last - 1))
        }
        _ => out.write_str(digits),
    }
}

/// [`format_float_yq`]'s scientific branch, written straight into `out` (#4923): the shortest
/// digits and exponent come from `{f:e}` into a stack buffer, the tie-break correction is asked
/// as a question about those digits ([`crate::jq::shortest_decimal_is_wrong_tie`]) rather than
/// run on an owned `String`, and the `e+NN` spelling is written piece by piece. A value the stack
/// buffer cannot hold (none: `{f:e}` is at most 24 bytes) takes [`format_float_yq`] itself.
fn write_float_yq_scientific<W: core::fmt::Write>(out: &mut W, f: f64) -> core::fmt::Result {
    let mut text = StackText::new();
    if core::fmt::write(&mut text, format_args!("{f:e}")).is_ok() {
        if let Some((mantissa, exp_str)) = text.as_str().split_once('e') {
            if let Ok(exp) = exp_str.parse::<i32>() {
                let tie = crate::jq::shortest_decimal_is_wrong_tie(f, mantissa, exp.into());
                write_decimal_digits(out, mantissa, tie)?;
                // The spelling `format_float_yq_with` gives the exponent: a sign, then at least
                // two digits.
                let sign = if exp < 0 { '-' } else { '+' };
                return write!(out, "e{sign}{:02}", exp.unsigned_abs());
            }
        }
    }
    out.write_str(&format_float_yq(f))
}

/// Renders a computed (non-literal-preserved) `f64` the way real yq does:
/// decimal for everyday magnitudes, scientific notation once the value's
/// decimal exponent is `>= 6` or `<= -5`.
///
/// Only for a value with no source literal left to preserve because it was
/// actually computed (arithmetic) -- **not** for JSON-sourced input
/// (#996): real yq's JSON-input convention is a plain re-serialize through
/// bare `f64` `Display` with no scientific-notation threshold at all (see
/// the private `json_sourced_canonical_float` helper, which the M2
/// streaming formatters use instead of this function for that case --
/// confirmed against a baseline
/// build of unmodified `main`, an extreme-magnitude JSON-sourced float
/// like `1e100` renders as a 100+-digit decimal expansion on `-o json`
/// today, not `1e+100`; #996 matches that existing baseline rather than
/// independently improving on it). A YAML-sourced identity/navigation
/// output keeps its own source spelling regardless of magnitude and must
/// never route through this function either -- confirmed against real yq
/// v4.53.3: `12345678901234567890123` (a decimal literal) stays fully
/// expanded on identity, while the equivalent *computed* magnitude
/// switches to scientific notation (#997).
///
/// The threshold and the `e+NN`/`e-NN` (lowercase, signed, exponent padded
/// to at least 2 digits) spelling are both oracle-verified against real yq;
/// this is yq's own fixed-magnitude threshold, distinct from jq mode's own
/// digit-count threshold (`jq_float_is_scientific`/`jq_bare_float_display`,
/// `src/jq/value.rs`, #2456) -- both reformat a genuinely computed float,
/// just at different magnitudes and via a different rule shape.
///
/// Lives here (not in the CLI binary) rather than only in
/// `src/bin/succinctly/output.rs`, which now re-exports this under the
/// same name, so its YAML-output sibling ([`format_float_yq_yaml`]) and
/// the M2 streaming writer (`src/jq/stream.rs`) can share the threshold
/// logic without duplicating it.
///
/// `f` must be finite -- like [`format_float_with_fraction`], this has no
/// JSON/YAML-specific spelling for NaN/Infinity to fall back on, so every
/// caller must special-case those first.
#[must_use]
pub fn format_float_yq(f: f64) -> String {
    format_float_yq_with(f, format_float_with_fraction)
}

/// The YAML-output sibling of [`format_float_yq`], for a computed float at
/// **document-root scalar position only**.
///
/// Same magnitude threshold and scientific-notation spelling, but everyday
/// magnitudes render at their shortest (`2`, not `2.0`) rather than with a
/// forced decimal point.
///
/// Real yq's computed-float convention genuinely differs by *output*
/// format at root position specifically: `. + 1` on YAML-sourced `1.0`
/// prints `2` on YAML output but `2.0` on JSON output (compact and pretty
/// always agree with each other, just not with YAML) -- confirmed against
/// real yq v4.53.3 (issue #949). Nested (any object field, array element,
/// or `-i` in-place edit), real yq keeps this same shortest spelling but
/// precedes it with an explicit `!!float` tag whenever the spelling would
/// read back as an int (`a: !!float 2`) -- see
/// [`format_float_yq_yaml_nested`], which wraps this function to do
/// exactly that (#1090). This function itself always drops the point and
/// never emits a tag, so it is the *root-position* formatter; callers own
/// the root-vs-nested choice (see the `depth`-gated call sites in
/// `src/bin/succinctly/yq_runner.rs` and `src/jq/stream.rs`).
///
/// `f` must be finite, like [`format_float_yq`].
#[must_use]
pub fn format_float_yq_yaml(f: f64) -> String {
    // #2542: same tie-break correction as `format_float_with_fraction`.
    format_float_yq_with(f, |f| {
        crate::jq::correct_shortest_decimal_tiebreak(f, f.to_string(), 0)
    })
}

/// [`format_float_yq_yaml`] for a computed float at any **nested**
/// (non-document-root) YAML position, prefixed with an explicit `!!float `
/// tag whenever the bare spelling would read back as an int.
///
/// Real yq's rule here is a pure function of the node's *text*, not of how
/// the value was produced: it emits the tag exactly when re-resolving the
/// spelling it is about to print would not yield `!!float`. Oracle-verified
/// against yq v4.53.3 over a 41-value sweep -- `1`, `0`, `-1`, `1000`,
/// `100000` are tagged; `2.5`, `0.5`, `1e+06`, `1e-05`, `1e+10`, `1e+300`
/// are not, their own `.`/`e` already being unambiguous. Placement is
/// style-insensitive: block mapping, flow mapping (`{a: !!float 2}`) and
/// block sequence (`- !!float 2`) all take the same unconditional prefix.
///
/// That text-only rule is why no value-provenance tracking is needed to
/// match yq here, despite the shape of the problem suggesting otherwise:
/// `OwnedValue`'s existing `Float`-versus-`NumberLiteral` split already
/// draws the same line, since `into_plain_number` drops a `NumberLiteral`'s
/// spelling on exactly the arithmetic that makes yq start tagging.
///
/// Document-root scalars are excluded because real yq suppresses *every*
/// tag there, not just this one (`echo '!!str 5' | yq '.'` prints a bare
/// `5`) -- callers keep making that root-vs-nested choice themselves via
/// [`format_float_yq_yaml`], exactly as before (#949).
///
/// `f` must be finite, like [`format_float_yq_yaml`].
#[must_use]
pub fn format_float_yq_yaml_nested(f: f64) -> String {
    let spelling = format_float_yq_yaml(f);
    if super::scalar::needs_explicit_float_tag_in_yaml(&spelling) {
        format!("!!float {spelling}")
    } else {
        spelling
    }
}

/// Shared magnitude-threshold logic behind [`format_float_yq`] and
/// [`format_float_yq_yaml`]: scientific notation (`e+NN`/`e-NN`) once the
/// value's decimal exponent is `>= 6` or `<= -5`, otherwise
/// `ordinary_magnitude` -- the only place the two conventions actually
/// differ (whole-number decimal-point handling), so this is where the
/// threshold and exponent spelling stay oracle-verified in exactly one
/// place rather than two.
fn format_float_yq_with(f: f64, ordinary_magnitude: impl FnOnce(f64) -> String) -> String {
    debug_assert!(
        f.is_finite(),
        "format_float_yq_with requires a finite value; NaN/Infinity have no \
         JSON/YAML spelling here and must be special-cased by the caller"
    );
    if !yq_float_is_scientific(f) {
        return ordinary_magnitude(f);
    }
    // Only the scientific branch needs the exponential rendering, so the
    // `format!` stays inside it: `yq_float_is_scientific` decides
    // arithmetically, and an everyday-magnitude value never pays for a
    // string it would immediately discard.
    let sci = format!("{f:e}");
    let (mantissa, exp_str) = sci
        .split_once('e')
        .expect("Rust's exponential formatter always includes a lowercase 'e'");
    let exp: i32 = exp_str
        .parse()
        .expect("exponent from Rust's exponential formatter is always a valid i32");
    // #2542: unlike jq mode's own scientific threshold (only reachable at
    // magnitudes where `e >= 0` in `correct_shortest_decimal_tiebreak`'s own
    // sense, which provably excludes a tie -- see that function's doc
    // comment), yq's fixed `>= 1e6` threshold is *not* high enough to rule
    // this out: a value like `1e10` is well past yq's threshold but nowhere
    // near `2^52`, so the same tie-break correction applies here too.
    let mantissa =
        crate::jq::correct_shortest_decimal_tiebreak(f, mantissa.to_string(), exp.into());
    let sign = if exp < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", exp.abs())
}

/// Whether real yq would spell `f` in scientific notation rather than decimally.
///
/// The one definition of yq's magnitude threshold (#2438): everything that
/// formats a computed float ([`format_float_yq`], [`format_float_yq_yaml`],
/// and the private `format_float_yq_with` they share) and everything that
/// has to *decide* on the threshold rather than format with it asks this.
/// The rule used to be
/// written out twice -- once here and once as the reindex bridge's
/// unconditional [`format_float_with_fraction`] fallback in
/// `OwnedValue::to_json_for_reindex` (`src/jq/value.rs`) -- so a computed
/// float above the threshold came out of `[...]`/`,` as a 100-digit decimal
/// expansion where a bare one printed `1e+100`.
///
/// A document-sourced float that reaches `OwnedValue` with no preservable
/// source literal left (a YAML integer-shaped scalar too big for `i64`, or
/// a tag-forced `!!float 100000000000000000000`) needs the full decimal
/// spelling real yq gives it, while a *computed* float of the very same
/// magnitude needs scientific -- oracle-confirmed against yq v4.53.3, which
/// answers `[100000000000000000000.0]` for `-o json '[.a]'` on
/// `a: 99999999999999999999` and `[1e+20]` for `-o json '[1e20 * 1]'`. No
/// threshold rule can tell those apart, so provenance is recorded at the
/// document boundary instead: [`crate::jq::OwnedValue::from_document_float`]
/// uses this to bake the decimal spelling in as a literal exactly where yq
/// keeps one,
/// which frees the reindex bridge to apply the threshold to everything left
/// (#2438).
///
/// Stated arithmetically rather than by reading the exponent back out of
/// `format!("{f:e}")`, which is where the rule started: this now runs on the
/// DOM decode path for *every* document float
/// (`to_owned_at_depth` -> [`crate::jq::OwnedValue::from_document_float`]),
/// so the string form charged a float-heavy document one allocation per
/// number just to learn that the number was ordinary.
///
/// The two agree exactly. `{:e}`'s exponent is that of the shortest decimal
/// that round-trips to `f`, so `exp` lands in `-4..6` precisely when
/// `1e-4 <= |f| < 1e6` (`0.0`/`-0.0` print as `0e0`, exponent `0`, and are
/// ordinary). Neither boundary can be crossed by the shortest-repr rounding:
/// printing a double just below `1e6` as `1e6` would round-trip to a
/// *different* double, and `1e-4` itself is the nearest double to 10^-4, so
/// it prints as `1e-4` while the double below it prints as
/// `9.999999999999999e-5`. Pinned by
/// `yq_float_is_scientific_agrees_with_the_exponent_it_replaces`, which
/// keeps the `{:e}` form as the test oracle over both boundaries, their
/// neighbouring doubles, the extremes, and a few hundred pseudorandom
/// values.
///
/// `f` must be finite, like [`format_float_yq`].
#[must_use]
pub fn yq_float_is_scientific(f: f64) -> bool {
    debug_assert!(
        f.is_finite(),
        "yq_float_is_scientific requires a finite value; NaN/Infinity have no \
         JSON/YAML spelling here and must be special-cased by the caller"
    );
    let magnitude = f.abs();
    magnitude != 0.0 && !(1e-4..1e6).contains(&magnitude)
}

/// A JSON-sourced number as yq's JSON decoder produced it, ready to print
/// (#996, #3577): an integer for a whole-valued float, else the float itself.
#[derive(Clone, Copy)]
enum CanonicalNumber {
    Int(i64),
    Float(f64),
}

impl CanonicalNumber {
    /// Print the number: an integer exactly, a float the way yq prints a
    /// float it decoded from JSON (#3576): shortest digits, scientific past
    /// its magnitude threshold (`1e+20`, `-1e-07`). A float reaching here is
    /// never whole inside `i64`'s range -- that is an integer, above -- so
    /// [`format_float_yq`]'s forced decimal point never applies.
    #[inline]
    fn write<W: core::fmt::Write>(self, out: &mut W) -> core::fmt::Result {
        match self {
            Self::Int(i) => write_i64(out, i),
            Self::Float(f) => write_float_yq(out, f),
        }
    }
}

/// If `canonicalize` and `resolved` is a finite `Float`, the number to print
/// instead of the scalar's own source-text spelling -- matching the DOM path's
/// `to_owned_canonicalizing_numbers`/`OwnedValue::from_number_literal_plain`
/// baseline for JSON-sourced input (#996); a float that stays a float prints
/// through [`format_float_yq`] (#3576). `None`
/// otherwise: the caller falls back to its own literal-preserving logic
/// unchanged, which covers every non-JSON-sourced case (`canonicalize`
/// false), every non-`Float` scalar, and non-finite floats (JSON has no
/// `.inf`/`.nan`/`NaN` literal to begin with, so this is unreachable
/// through `canonicalize`'s only caller, but is still the semantically
/// correct answer if it weren't).
///
/// A whole-valued float is an integer (#3577, #3574): yq's JSON decoder turns
/// `2.0`, `1e2`, `-0.0` and `1234567890123456789.0` into the integers `2`,
/// `100`, `0` and `1234567890123456768` (Go's saturating `int64` round trip,
/// [`whole_float_as_int`], the one definition the cursor route's typing
/// [`resolve_plain_sourced`] and the DOM route's
/// `OwnedValue::from_number_literal_plain` share). Printed through `f64`
/// `Display` instead, a float past `2^53` pads zeros (`...456800`) where yq
/// prints the integer's exact digits, and a zero keeps its sign.
///
/// An integer written with a leading zero after its optional `-` (`007`,
/// `-00`, #10206), and `-0`, resolve to an `Int` that the literal-preserving
/// callers would echo as written, so those are answered here too, from the
/// source text `str_val`. Every other integer spelling, a plain `0` included,
/// stays on the callers' own cheaper path.
///
/// The single point every canonicalize-aware call site routes through
/// (`stream_resolved_scalar_as_json`/`write_resolved_scalar_as_json`,
/// `stream_yaml_string_value`, `stream_yaml_as_document`'s scalar-root
/// shortcut) -- extracted after code review on #996 found three
/// independently-hand-copied versions of the same check, one of them
/// missing the `is_unquoted()` gate its siblings had (a genuinely quoted
/// JSON string that merely looked numeric, e.g. `"1.50"`, was silently
/// reinterpreted as a bare float). Callers still own their own
/// `is_unquoted()`/quoting-style checks -- this only answers "is the
/// *value*, once you've already decided it's eligible, a number that needs
/// canonicalizing."
#[inline]
fn json_sourced_canonical_float(
    resolved: ResolvedScalar,
    str_val: &str,
    canonicalize: bool,
) -> Option<CanonicalNumber> {
    match resolved {
        ResolvedScalar::Float(f) if canonicalize && f.is_finite() => {
            Some(match whole_float_as_int(f) {
                Some(i) => CanonicalNumber::Int(i),
                None => CanonicalNumber::Float(f),
            })
        }
        ResolvedScalar::Int(i)
            if canonicalize && matches!(str_val.as_bytes(), [b'-', b'0', ..] | [b'0', _, ..]) =>
        {
            Some(CanonicalNumber::Int(i))
        }
        _ => None,
    }
}

/// Fast YAML scalar to JSON conversion.
///
/// The buffered face of [`stream_resolved_scalar_as_json`]. `resolved` is the caller's
/// [`YamlString::resolve_plain_scalar`]; this function only
/// maps the resolution onto the JSON output buffer. Numeric values are
/// emitted from the parsed value, never echoed from the source text
/// (hex/octal like `0x2A` must appear as `42` in JSON).
#[inline]
fn write_yaml_scalar_as_json(
    output: &mut String,
    resolved: ResolvedScalar,
    str_val: &str,
    canonicalize: bool,
) {
    let _ = stream_resolved_scalar_as_json(output, resolved, str_val, canonicalize);
}

/// Write an already-resolved scalar as JSON into a `String`.
///
/// The buffered face of [`stream_resolved_scalar_as_json`], which owns the
/// single implementation and documents every arm. See
/// [`write_json_string`] for why the error is discarded rather than
/// propagated.
#[inline]
fn write_resolved_scalar_as_json(
    output: &mut String,
    resolved: ResolvedScalar,
    str_val: &str,
    canonicalize: bool,
) {
    let _ = stream_resolved_scalar_as_json(output, resolved, str_val, canonicalize);
}

// ============================================================================
// Streaming JSON Output (core::fmt::Write based)
// ============================================================================

/// Stream a string as a quoted, JSON-escaped value.
///
/// The single string writer for both sinks: the buffered twin
/// [`write_json_string`] is a wrapper over this. It used to be the other way
/// round -- the buffered one carried the SIMD escape scan (O3, #87) and this
/// one ran a scalar byte-at-a-time loop, so the streaming YAML->JSON path
/// (P9's hot path) never got the optimization and a change to the escape
/// convention could only ever reach one of them (#965).
///
/// The body is `jq::escape::write_json_body_yq`, the one definition of yq's
/// convention, SIMD scan and U+2028/U+2029 escaping included. This function
/// was a separate copy of it until #2663 (#1638 had kept the fork because
/// `#[inline]` on the shared body cost jq's `arrays keys_unsorted` 13.9% on a
/// 7950X). Re-measured under the pinned release profile (one codegen unit,
/// fat LTO), on a 7950X and an M4 Pro, the executed instructions of every jq
/// row are identical with or without the fork, with or without `#[inline]` on
/// the shared body: the 13.9% was code layout, not inlining (see
/// `docs/parsing/yaml.md`, O3). The fork had also drifted -- it never learned
/// the separator escaping #1982 added to the shared body (#2607).
#[inline]
fn stream_json_string<Out: core::fmt::Write>(out: &mut Out, s: &str) -> core::fmt::Result {
    out.write_char('"')?;
    crate::jq::escape::write_json_body_yq(out, s)?;
    out.write_char('"')
}

/// Stream a JSON character escape sequence.
#[inline]
fn stream_json_escape<Out: core::fmt::Write>(out: &mut Out, ch: char) -> core::fmt::Result {
    match ch {
        '"' => out.write_str("\\\""),
        '\\' => out.write_str("\\\\"),
        '\n' => out.write_str("\\n"),
        '\r' => out.write_str("\\r"),
        '\t' => out.write_str("\\t"),
        c if (c as u32) < 0x20 => {
            out.write_str("\\u00")?;
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let b = c as u8;
            out.write_char(HEX[(b >> 4) as usize] as char)?;
            out.write_char(HEX[(b & 0xf) as usize] as char)
        }
        // U+2028/U+2029 are the one pair of code points >= 0x20 yq always
        // escapes, whatever spelling the source used (`write_json_body_yq`,
        // #1982): a `\u2028` or `\U00002028` escape decodes to one and
        // reaches this function, so it has to agree with the raw-byte route
        // (#2663).
        '\u{2028}' => out.write_str("\\u2028"),
        '\u{2029}' => out.write_str("\\u2029"),
        // Everything else >= 0x20 (including C1 controls 0x80-0x9F and higher
        // codepoints) streams as raw UTF-8, matching `stream_json_string`'s
        // policy and yq's own output: JSON only requires escaping `"`, `\`,
        // and C0 controls. An earlier version of this function additionally
        // re-escaped non-ASCII characters as `\u00XX`/`\uXXXX`, which
        // diverged from `stream_json_string` and from yq for any string
        // reached through this char-by-char escape-decode path (#532).
        c => out.write_char(c),
    }
}

/// Stream transcode a double-quoted YAML string to JSON.
///
/// `json_sourced` (#3380): see [`transcode_double_quoted_to_json`]'s own
/// doc comment -- this is its streaming twin and must stay in sync.
fn stream_transcode_double_quoted_to_json<Out: core::fmt::Write>(
    out: &mut Out,
    bytes: &[u8],
    json_sourced: bool,
) -> Result<(), YamlStringError> {
    out.write_char('"')
        .map_err(|_| YamlStringError::InvalidUtf8)?;
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() {
                    return Err(YamlStringError::InvalidEscape);
                }
                i += 1;
                match bytes[i] {
                    b'n' => out
                        .write_str("\\n")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'r' => out
                        .write_str("\\r")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b't' | b'\t' => out
                        .write_str("\\t")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'"' => out
                        .write_str("\\\"")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'\\' => out
                        .write_str("\\\\")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'/' => out
                        .write_char('/')
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b' ' => out
                        .write_char(' ')
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    // go-yaml (#8759)
                    b'\'' if !json_sourced => out
                        .write_char('\'')
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'0' => out
                        .write_str("\\u0000")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'a' => out
                        .write_str("\\u0007")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'b' => out
                        .write_str("\\u0008")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'v' => out
                        .write_str("\\u000b")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'f' => out
                        .write_str("\\u000c")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'e' => out
                        .write_str("\\u001b")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    // \N and \_ are C1/Latin-1 codepoints that yq streams as
                    // raw UTF-8 (not JSON-escaped) — route through
                    // stream_json_escape so they get the same treatment as
                    // any other char >= 0x20 (#532).
                    b'N' => stream_json_escape(out, '\u{0085}')
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'_' => stream_json_escape(out, '\u{00a0}')
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    // \L and \P are always JSON-escaped by yq, even as raw
                    // literal bytes — not merely because stream_json_escape
                    // treats them as "control" codepoints (it doesn't). Keep
                    // them hardcoded rather than routing through
                    // stream_json_escape.
                    b'L' => out
                        .write_str("\\u2028")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'P' => out
                        .write_str("\\u2029")
                        .map_err(|_| YamlStringError::InvalidUtf8)?,
                    b'\n' | b'\r' => {
                        // Escaped line break - skip entirely, CRLF included
                        i += line_break_len(bytes, i);
                        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                            i += 1;
                        }
                        continue;
                    }
                    b'x' => {
                        let (ch, last) =
                            decode_yaml_x_escape(bytes, i).ok_or(YamlStringError::InvalidEscape)?;
                        let val = u32::from(ch);
                        if (0x20..=0x7F).contains(&val) && val != 0x22 && val != 0x5C {
                            out.write_char(ch)
                                .map_err(|_| YamlStringError::InvalidUtf8)?;
                        } else {
                            stream_json_escape(out, ch)
                                .map_err(|_| YamlStringError::InvalidUtf8)?;
                        }
                        i = last;
                    }
                    b'u' => {
                        let (ch, last) = decode_u_escape(bytes, i, json_sourced)?;
                        stream_json_escape(out, ch).map_err(|_| YamlStringError::InvalidUtf8)?;
                        i = last;
                    }
                    b'U' => {
                        let (ch, last) = decode_yaml_big_u_escape(bytes, i)
                            .ok_or(YamlStringError::InvalidEscape)?;
                        stream_json_escape(out, ch).map_err(|_| YamlStringError::InvalidUtf8)?;
                        i = last;
                    }
                    _ => return Err(YamlStringError::InvalidEscape),
                }
                i += 1;
            }
            b if is_line_break(b) && json_sourced => {
                // #3380: literal content, not a fold candidate -- see this
                // function's own doc comment.
                stream_json_escape(out, b as char).map_err(|_| YamlStringError::InvalidUtf8)?;
                i += 1;
            }
            b'\r' | b'\n' => {
                i = stream_transcode_fold_line_break(bytes, i, out)?;
            }
            b'"' => {
                out.write_str("\\\"")
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
                i += 1;
            }
            b'\t' => {
                // Literal whitespace run: folded away before a literal line
                // break, otherwise content (tabs escaped for JSON)
                let (j, at_break) = scan_ws_run(bytes, i, json_sourced);
                if !at_break {
                    for &b in &bytes[i..j] {
                        if b == b'\t' {
                            out.write_str("\\t")
                                .map_err(|_| YamlStringError::InvalidUtf8)?;
                        } else {
                            out.write_char(' ')
                                .map_err(|_| YamlStringError::InvalidUtf8)?;
                        }
                    }
                }
                i = j;
            }
            b if b < 0x20 => {
                stream_json_escape(out, b as char).map_err(|_| YamlStringError::InvalidUtf8)?;
                i += 1;
            }
            _ => {
                let start = i;
                while i < bytes.len() {
                    let b = bytes[i];
                    if matches!(b, b'\\' | b'\n' | b'\r' | b'"') || b < 0x20 {
                        break;
                    }
                    i += 1;
                }
                // Trailing literal whitespace folds away before a literal
                // line break (the span can only end in spaces; tabs break it)
                let mut end = i;
                if i < bytes.len() {
                    let (j, at_break) = scan_ws_run(bytes, i, json_sourced);
                    if at_break {
                        while end > start && bytes[end - 1] == b' ' {
                            end -= 1;
                        }
                        i = j;
                    }
                }
                let chunk = core::str::from_utf8(&bytes[start..end])
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
                crate::jq::escape::write_json_span_yq(out, chunk)
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
            }
        }
    }

    out.write_char('"')
        .map_err(|_| YamlStringError::InvalidUtf8)?;
    Ok(())
}

/// Stream transcode a single-quoted YAML string to JSON.
fn stream_transcode_single_quoted_to_json<Out: core::fmt::Write>(
    out: &mut Out,
    bytes: &[u8],
) -> Result<(), YamlStringError> {
    out.write_char('"')
        .map_err(|_| YamlStringError::InvalidUtf8)?;
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'\'' if i + 1 < bytes.len() && bytes[i + 1] == b'\'' => {
                out.write_char('\'')
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
                i += 2;
            }
            b'\r' | b'\n' => {
                i = stream_transcode_fold_line_break(bytes, i, out)?;
            }
            b'"' => {
                out.write_str("\\\"")
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
                i += 1;
            }
            b'\\' => {
                out.write_str("\\\\")
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
                i += 1;
            }
            b'\t' => {
                // Literal whitespace run: folded away before a literal line
                // break, otherwise content (tabs escaped for JSON)
                let (j, at_break) = scan_ws_run(bytes, i, false);
                if !at_break {
                    for &b in &bytes[i..j] {
                        if b == b'\t' {
                            out.write_str("\\t")
                                .map_err(|_| YamlStringError::InvalidUtf8)?;
                        } else {
                            out.write_char(' ')
                                .map_err(|_| YamlStringError::InvalidUtf8)?;
                        }
                    }
                }
                i = j;
            }
            b if b < 0x20 => {
                stream_json_escape(out, b as char).map_err(|_| YamlStringError::InvalidUtf8)?;
                i += 1;
            }
            _ => {
                let start = i;
                while i < bytes.len() {
                    let b = bytes[i];
                    if matches!(b, b'\'' | b'\n' | b'\r' | b'"' | b'\\') || b < 0x20 {
                        break;
                    }
                    i += 1;
                }
                // Trailing literal whitespace folds away before a literal
                // line break (the span can only end in spaces; tabs break it)
                let mut end = i;
                if i < bytes.len() {
                    let (j, at_break) = scan_ws_run(bytes, i, false);
                    if at_break {
                        while end > start && bytes[end - 1] == b' ' {
                            end -= 1;
                        }
                        i = j;
                    }
                }
                let chunk = core::str::from_utf8(&bytes[start..end])
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
                crate::jq::escape::write_json_span_yq(out, chunk)
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
            }
        }
    }

    out.write_char('"')
        .map_err(|_| YamlStringError::InvalidUtf8)?;
    Ok(())
}

/// Stream fold line break for quoted strings.
fn stream_transcode_fold_line_break<Out: core::fmt::Write>(
    bytes: &[u8],
    mut i: usize,
    out: &mut Out,
) -> Result<usize, YamlStringError> {
    let mut newlines = 0;

    while i < bytes.len() && is_line_break(bytes[i]) {
        i += line_break_len(bytes, i);
        newlines += 1;

        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
    }

    if newlines == 1 {
        out.write_char(' ')
            .map_err(|_| YamlStringError::InvalidUtf8)?;
    } else {
        for _ in 1..newlines {
            out.write_str("\\n")
                .map_err(|_| YamlStringError::InvalidUtf8)?;
        }
    }

    Ok(i)
}

/// Stream YAML string to JSON output.
/// Returns true if written as a quoted string, false if type detection needed.
/// #1615: returns [`StreamFailure`], not `YamlStringError`, so a failure of
/// the real `out` writer stays [`StreamFailure::Fmt`] instead of being
/// laundered into a data diagnostic. Every `out.write_*` here used to
/// `map_err(|_| YamlStringError::InvalidUtf8)`, which was harmless while both
/// ends collapsed to `fmt::Error` -- but once a `YamlStringError` began
/// carrying a *message* to the user, that mapping turned a broken pipe into
/// `Error: invalid UTF-8 in string`, blaming the document for the reader
/// hanging up. The `stream_transcode_*` calls keep mapping to `Decode`: their
/// `out` is a local `String`, so their own write arms are unreachable and any
/// error they return is genuinely about the scalar.
fn stream_yaml_string_to_json<Out: core::fmt::Write>(
    out: &mut Out,
    s: &YamlString<'_>,
) -> Result<bool, StreamFailure> {
    match s {
        YamlString::DoubleQuoted {
            text,
            start,
            json_sourced,
        } => {
            let end = YamlString::find_double_quote_end(text, *start);
            let bytes = &text[*start + 1..end - 1];

            if double_quoted_is_verbatim(bytes, *json_sourced) {
                let s = core::str::from_utf8(bytes)
                    .map_err(|_| decode_failure(YamlStringError::InvalidUtf8))?;
                stream_json_string(out, s)?;
            } else if !json_sourced && double_quoted_needs_decoder(bytes) {
                // U+0085/U+2028/U+2029 fold as go-yaml reads them (#4913), and a break after an
                // escaped break is kept (#6067): decode, then escape.
                let decoded = decode_double_quoted(bytes, false).map_err(decode_failure)?;
                stream_json_string(out, &decoded)?;
            } else {
                // `Out` cannot be rewound the way `write_yaml_string_to_json`'s
                // `String` can, so transcode into a scratch buffer and commit
                // only once it succeeds (#1247). Only this branch pays the
                // allocation: the fast path above decodes before it writes.
                // `bytes.len()` is a tight lower bound on the transcoded
                // length (escapes shrink; JSON escaping can grow it a
                // little), so reserving it up front avoids the realloc
                // chain `String::new()` would pay for (#1622).
                let mut committed = String::with_capacity(bytes.len() + 2);
                stream_transcode_double_quoted_to_json(&mut committed, bytes, *json_sourced)
                    .map_err(decode_failure)?;
                out.write_str(&committed)?;
            }
            Ok(true)
        }
        YamlString::SingleQuoted { text, start } => {
            let end = YamlString::find_single_quote_end(text, *start);
            let bytes = &text[*start + 1..end - 1];

            if single_quoted_is_verbatim(bytes) {
                let s = core::str::from_utf8(bytes)
                    .map_err(|_| decode_failure(YamlStringError::InvalidUtf8))?;
                stream_json_string(out, s)?;
            } else if holds_unicode_scalar_break(bytes) {
                let decoded = decode_single_quoted(bytes).map_err(decode_failure)?;
                stream_json_string(out, &decoded)?;
            } else {
                // Same commit-on-success rollback as the double-quoted arm
                // above (#1247), with the same capacity hint (#1622).
                let mut committed = String::with_capacity(bytes.len() + 2);
                stream_transcode_single_quoted_to_json(&mut committed, bytes)
                    .map_err(decode_failure)?;
                out.write_str(&committed)?;
            }
            Ok(true)
        }
        YamlString::BlockLiteral { .. } | YamlString::BlockFolded { .. } => {
            // Block scalars are always strings (yq/JSON semantics): no type
            // detection, and empty content is "" rather than null (#222)
            let decoded = s.as_str().map_err(decode_failure)?;
            stream_json_string(out, &decoded)?;
            Ok(true)
        }
        YamlString::Unquoted { .. } => Ok(false),
    }
}

/// yq's own wrap around a failing node's JSON encoding, one per level (#6867).
const MARSHAL_FAILURE_WRAP: &str =
    "json: error calling MarshalJSON for type *yqlib.CandidateNode: ";

/// The start of `encoding/json`'s refusal of a non-finite number (#7115).
const UNSUPPORTED_VALUE_FAILURE: &str = "json: unsupported value: ";

/// The start of the failure itself, before the scalar's text.
const PARSE_FLOAT_FAILURE: &str = "strconv.ParseFloat: parsing ";

/// The start of the failure for an integer past `i64` (#7141).
const PARSE_INT_FAILURE: &str = "strconv.ParseInt: parsing ";

/// The failure real yq raises for a document `.inf`/`.nan` scalar written as JSON (#6867): its
/// encoder parses the scalar's own text as a float and fails (`strconv.ParseFloat: parsing
/// ".inf": invalid syntax`, v4.53.3). The streaming writers used to print `null`, which hid it.
///
/// Checked on the `Float` arm only, so a scalar of any other kind pays nothing.
#[inline]
fn reject_non_finite_json_scalar(
    resolved: ResolvedScalar,
    str_val: &str,
) -> Result<(), StreamFailure> {
    match resolved {
        ResolvedScalar::Float(f) if !f.is_finite() => {
            Err(StreamFailure::Decode(EvalError::decode_failure(format!(
                "{PARSE_FLOAT_FAILURE}\"{str_val}\": invalid syntax"
            ))))
        }
        _ => Ok(()),
    }
}

/// The one prefilter of [`int_past_i64_failure`] (#7141): 18 bytes (`0x8000000000000000`), a digit first,
/// and only the characters an unsigned integer spelling holds, so a timestamp or an id with a `-` or a
/// `:` is ruled out on its bytes, before any text is decoded or copied.
#[inline]
fn may_spell_a_large_integer(bytes: &[u8]) -> bool {
    bytes.len() >= 18
        && bytes[0].is_ascii_digit()
        && bytes
            .iter()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b'_' | b'x' | b'X' | b'o' | b'O'))
}

/// The failure yq's JSON encoder raises for a plain scalar go-yaml types `!!int` that does not fit a
/// signed 64-bit integer (#7141), or `None` for any other text.
///
/// go-yaml resolves an unsigned integer it can read with `ParseUint` (base 0: `0x`, `0o`, `0b`, a
/// leading `0` for octal, any `_` dropped) as `!!int` up to 2^64 - 1, and yq's JSON encoder then calls
/// `ParseInt` on the node's text, which refuses 2^63 and above (`strconv.ParseInt: parsing
/// "9223372036854775808": value out of range`; the text is the digits alone for `0x` and `0o`, and a
/// binary one, or `0O` in capitals, is `invalid syntax` with the prefix kept). A sign makes it a float and 2^64 and above too,
/// which print as numbers.
///
/// The first byte and the length rule out almost every scalar before anything is parsed.
#[cold]
#[inline(never)]
pub(crate) fn int_past_i64_failure(text: &str) -> Option<String> {
    if !may_spell_a_large_integer(text.as_bytes()) {
        return None;
    }
    let plain: alloc::string::String = text.chars().filter(|&c| c != '_').collect();
    let lower = plain.to_ascii_lowercase();
    // `shown` is the text as Go reports it, in the case it was written in.
    let (radix, digits, shown): (u32, &str, &str) = if let Some(rest) = lower.strip_prefix("0x") {
        (16, rest, &plain[2..])
    } else if let Some(rest) = lower.strip_prefix("0o") {
        // yq strips a lower-case `0o` only: `0O17` reaches `ParseInt` whole, which refuses it.
        let shown = if plain.starts_with("0O") {
            plain.as_str()
        } else {
            &plain[2..]
        };
        (8, rest, shown)
    } else if let Some(rest) = lower.strip_prefix("0b") {
        (2, rest, plain.as_str())
    } else if let Some(rest) = lower.strip_prefix('0') {
        (8, rest, plain.as_str())
    } else {
        (10, lower.as_str(), plain.as_str())
    };
    if digits.is_empty() {
        return None;
    }
    let mut value: u128 = 0;
    for c in digits.chars() {
        let digit = c.to_digit(radix)?;
        value = value * u128::from(radix) + u128::from(digit);
        if value > u128::from(u64::MAX) {
            return None;
        }
    }
    if value <= i64::MAX as u128 {
        return None;
    }
    let quoted = crate::jq::go_quote_bytes(shown.as_bytes());
    Some(if radix == 2 || plain.starts_with("0O") {
        alloc::format!("{PARSE_INT_FAILURE}{quoted}: invalid syntax")
    } else {
        alloc::format!("{PARSE_INT_FAILURE}{quoted}: value out of range")
    })
}

/// [`int_past_i64_failure`] as the writer's failure.
#[inline]
fn reject_int_past_i64(text: &str) -> Result<(), StreamFailure> {
    match int_past_i64_failure(text) {
        Some(message) => Err(StreamFailure::Decode(EvalError::decode_failure(message))),
        None => Ok(()),
    }
}

/// Prefilter for [`underscored_float_failure`] (#7141): the shortest rejected spelling is 3 bytes
/// (`08_`, `1._`, `1_.`), opens with a digit or sign, and holds an underscore.
#[inline]
fn may_spell_bad_underscored_float(bytes: &[u8]) -> bool {
    bytes.len() >= 3 && matches!(bytes[0], b'0'..=b'9' | b'+' | b'-') && bytes.contains(&b'_')
}

/// The failure yq's `ParseFloat` raises for a plain scalar go-yaml types `!!float` whose
/// underscore placement Go's `strconv.ParseFloat` rejects (`9223372036854775808__0`, `1_.2`,
/// `1._2`, `1_e5`, `1.5_`, `08_`), or `None` for any other text (#7141).
#[cold]
#[inline(never)]
pub(crate) fn underscored_float_failure(text: &str) -> Option<String> {
    if !may_spell_bad_underscored_float(text.as_bytes())
        || super::scalar::underscores_sit_between_digits(text)
        || super::encode_style::go_yaml_resolved_tag(text) != "!!float"
    {
        return None;
    }
    let quoted = crate::jq::go_quote_bytes(text.as_bytes());
    Some(alloc::format!(
        "{PARSE_FLOAT_FAILURE}{quoted}: invalid syntax"
    ))
}

/// [`underscored_float_failure`] as the writer's failure.
#[inline]
fn reject_underscored_float(text: &str) -> Result<(), StreamFailure> {
    match underscored_float_failure(text) {
        Some(message) => Err(StreamFailure::Decode(EvalError::decode_failure(message))),
        None => Ok(()),
    }
}

/// The failure yq's `parseInt64` raises for an explicit `!!int` scalar that `resolve_tagged`
/// leaves as a string (#7141).
#[cold]
#[inline(never)]
pub(crate) fn tagged_int_failure(text: &str) -> String {
    let plain: alloc::string::String = text.chars().filter(|&c| c != '_').collect();
    let (radix, rest) = if let Some(digits) = plain
        .strip_prefix("0x")
        .or_else(|| plain.strip_prefix("0X"))
    {
        (16, digits)
    } else if let Some(digits) = plain.strip_prefix("0o") {
        (8, digits)
    } else {
        (10, plain.as_str())
    };
    let digits = rest.strip_prefix(['+', '-']).unwrap_or(rest);
    let mut value: u64 = 0;
    let mut reason = if digits.is_empty() {
        "invalid syntax"
    } else {
        "value out of range"
    };
    for c in digits.chars() {
        let Some(digit) = c.to_digit(radix) else {
            reason = "invalid syntax";
            break;
        };
        let Some(next) = value
            .checked_mul(u64::from(radix))
            .and_then(|v| v.checked_add(u64::from(digit)))
        else {
            break;
        };
        value = next;
    }
    let quoted = crate::jq::go_quote_bytes(rest.as_bytes());
    alloc::format!("{PARSE_INT_FAILURE}{quoted}: {reason}")
}

/// Refuses an explicit `!!int` scalar whose text yq's `parseInt64` rejects (#7141).
#[inline]
fn reject_tagged_invalid_int(text: &str) -> Result<(), StreamFailure> {
    if matches!(resolve_tagged(text, "!!int"), Some(ResolvedScalar::Str))
        && crate::yaml::spelled_int_value(text).is_none()
    {
        return Err(StreamFailure::Decode(EvalError::decode_failure(
            tagged_int_failure(text),
        )));
    }
    Ok(())
}

/// The failure yq's JSON encoder raises for a scalar forced to `!!float` whose text Go's
/// `strconv.ParseFloat` does not read as a finite number (#7115), or `None` for text it does.
///
/// `ParseFloat` takes `inf`, `infinity` and `nan` in any case (`+Inf`/`-Inf` follow the sign, `NaN`
/// has none), so `!!float inf` is `+Inf` and `encoding/json` refuses it (`json: unsupported value:
/// +Inf`). A signed `nan`, an empty or non-numeric text (`abc`, `true`, `~`, ` inf`, a block scalar's
/// trailing line break) and a hexadecimal, octal or binary integer (`0x10`) are its syntax error,
/// as the plain `.inf` is (#6867), and a decimal past the range of a double (`1e999`) its range error.
/// A decimal number is read by the grammar `ParseFloat` has (`1_0` is `10`, `.5`, `5.`, `1e3`); a
/// hexadecimal float (`0x1p4`, yq `16.0`) is left to the writer, which prints its text.
///
/// Called only for the explicit `!!float` tag, so a scalar of any other kind pays nothing.
#[cold]
#[inline(never)]
pub(crate) fn tagged_float_failure(text: &str) -> Option<String> {
    // Go's `%q`: a line break or a control character is escaped.
    let quoted = crate::jq::go_quote_bytes(text.as_bytes());
    let syntax = || alloc::format!("{PARSE_FLOAT_FAILURE}{quoted}: invalid syntax");
    let (negative, signed, rest) = match text.as_bytes().first() {
        Some(b'+') => (false, true, &text[1..]),
        Some(b'-') => (true, true, &text[1..]),
        _ => (false, false, text),
    };
    let lower = rest.to_ascii_lowercase();
    match lower.as_str() {
        "inf" | "infinity" => {
            return Some(alloc::format!(
                "{UNSUPPORTED_VALUE_FAILURE}{}Inf",
                if negative { "-" } else { "+" }
            ));
        }
        "nan" if !signed => return Some(alloc::format!("{UNSUPPORTED_VALUE_FAILURE}NaN")),
        _ => {}
    }
    if let Some(prefixed) = lower.strip_prefix('0') {
        if prefixed.starts_with(['x', 'o', 'b']) {
            return if prefixed.starts_with('x') && prefixed.contains('p') {
                None
            } else {
                Some(syntax())
            };
        }
    }
    // [digits][.digits][e[sign]digits], at least one digit before the exponent, an `_` only
    // between two digits.
    let bytes = lower.as_bytes();
    let mut at = 0;
    let digits = |at: &mut usize| {
        let start = *at;
        while *at < bytes.len()
            && (bytes[*at].is_ascii_digit()
                || (bytes[*at] == b'_'
                    && *at > start
                    && bytes.get(*at + 1).is_some_and(u8::is_ascii_digit)
                    && bytes[*at - 1].is_ascii_digit()))
        {
            *at += 1;
        }
        *at - start
    };
    let mut mantissa = digits(&mut at);
    if bytes.get(at) == Some(&b'.') {
        at += 1;
        mantissa += digits(&mut at);
    }
    let mut well_formed = mantissa > 0;
    if well_formed && matches!(bytes.get(at), Some(b'e')) {
        at += 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        well_formed = digits(&mut at) > 0;
    }
    if !well_formed || at != bytes.len() {
        return Some(syntax());
    }
    let cleaned: alloc::string::String = lower.chars().filter(|&c| c != '_').collect();
    match cleaned.parse::<f64>() {
        Ok(value) if value.is_infinite() => Some(alloc::format!(
            "{PARSE_FLOAT_FAILURE}{quoted}: value out of range"
        )),
        _ => None,
    }
}

/// [`tagged_float_failure`] as the writer's failure.
fn reject_tagged_non_finite_float(text: &str) -> Result<(), StreamFailure> {
    match tagged_float_failure(text) {
        Some(message) => Err(StreamFailure::Decode(EvalError::decode_failure(message))),
        None => Ok(()),
    }
}

/// Adds one level of yq's marshal-failure wrap to a [`reject_non_finite_json_scalar`] failure as
/// it passes up through a node, the scalar's own included (#6867); any other failure passes
/// unchanged.
#[cold]
fn wrap_non_finite_marshal_failure(failure: StreamFailure) -> StreamFailure {
    match failure {
        StreamFailure::Decode(e)
            if e.message.starts_with(MARSHAL_FAILURE_WRAP)
                || e.message.starts_with(PARSE_FLOAT_FAILURE)
                || e.message.starts_with(PARSE_INT_FAILURE)
                || e.message.starts_with(UNSUPPORTED_VALUE_FAILURE) =>
        {
            StreamFailure::Decode(EvalError::decode_failure(format!(
                "{MARSHAL_FAILURE_WRAP}{}",
                e.message
            )))
        }
        other => other,
    }
}

/// Stream an already-resolved scalar as JSON.
///
/// The single implementation behind both sinks --
/// [`write_resolved_scalar_as_json`] is this function's `&mut String` face.
/// They used to be two independent `match`es over [`ResolvedScalar`], kept in
/// lockstep by hand, so a new variant or another literal-fidelity fix like
/// #918 had to be applied twice and could silently reach only one (#965).
///
/// `str_val` is the original source text, used for the `Str` case (and only if
/// `resolved` didn't come from resolving it, e.g. tag-forced `!!str` on
/// non-string content), and for a preservable `Float` literal (#993).
///
/// `canonicalize` (#996) is
/// [`YamlIndex::canonicalize_numbers`](super::index::YamlIndex::canonicalize_numbers)
/// -- when set, a `Float` always re-serializes through `f64` (real yq's
/// JSON-input convention) instead of preserving `str_val`'s own spelling,
/// which only makes sense for genuine YAML source text.
fn stream_resolved_scalar_as_json<Out: core::fmt::Write>(
    out: &mut Out,
    resolved: ResolvedScalar,
    str_val: &str,
    canonicalize: bool,
) -> core::fmt::Result {
    // #996: real yq never preserves a JSON-sourced float's literal
    // spelling -- `1.50` becomes `1.5`, `1e2` becomes `100` -- matching
    // `OwnedValue::to_json`'s own bare `write!(out, "{f}")` for the DOM
    // path's already-canonicalized `Float` variant (`to_owned_canonicalizing_numbers`
    // in `yq_runner.rs`). Checked before the literal-preserving arms
    // below, which exist only for genuine YAML source text.
    if let Some(number) = json_sourced_canonical_float(resolved, str_val, canonicalize) {
        return number.write(out);
    }
    match resolved {
        ResolvedScalar::Null => out.write_str("null"),
        ResolvedScalar::Bool(true) => out.write_str("true"),
        ResolvedScalar::Bool(false) => out.write_str("false"),
        ResolvedScalar::Int(n) => write_i64(out, n),
        // Echo the source text (or a normalized, JSON-safe variant of it,
        // #954) when it's already safe to preserve (`number_literal()`
        // below uses the same predicate for the DOM path) -- this is what
        // keeps a trailing zero (`1.50`) intact; `format_float_with_fraction`
        // only reconstructs the value's shortest round-trip spelling,
        // which silently drops it (#993). No separate `is_finite()` check
        // needed here: `resolved` is only ever constructed by
        // `resolve_plain`/`resolve_tagged`, which never produce a
        // non-finite `Float` -- `parse_float` rejects an
        // overflowing/underflowing literal to `Str` upstream, before this
        // arm is reached. `is_preservable_float_literal`'s digit cap does
        // NOT bound magnitude (#1008): a 4-digit `1e400` sails through it
        // trivially, so it must not be relied on for finiteness. Not
        // `write!(out, "{f}")` either way: that drops the `.0` from a
        // whole float.
        ResolvedScalar::Float(_) if is_preservable_float_literal(str_val) => out.write_str(str_val),
        ResolvedScalar::Float(f) => match preservable_float_literal_text(str_val) {
            // yq's encoder writes a float that is not JSON number syntax as `FormatFloat` (#1356):
            // `+1e5` is `100000.0`, `1.e5` the same, `.5e3` is `500.0`.
            Some(_) if f.is_finite() => out.write_str(&format_float_with_fraction(f)),
            Some(normalized) => out.write_str(&normalized),
            None if f.is_finite() => out.write_str(&format_float_with_fraction(f)),
            // JSON cannot represent the `.inf`/`.nan` family.
            None => out.write_str("null"),
        },
        ResolvedScalar::Str => stream_json_string(out, str_val),
    }
}

// ============================================================================
// YamlChildren: Iterator over children
// ============================================================================

/// Iterator over child cursors.
#[derive(Debug)]
pub struct YamlChildren<'a, W = Vec<u64>> {
    current: Option<YamlCursor<'a, W>>,
}

impl<W> Clone for YamlChildren<'_, W> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<W> Copy for YamlChildren<'_, W> {}

impl<'a, W: AsRef<[u64]>> Iterator for YamlChildren<'a, W> {
    type Item = YamlCursor<'a, W>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let cursor = self.current?;
        self.current = cursor.next_sibling();
        Some(cursor)
    }
}

// ============================================================================
// YamlValue: The value type
// ============================================================================

/// A YAML value with lazy decoding.
#[derive(Clone, Debug)]
pub enum YamlValue<'a, W = Vec<u64>> {
    /// A YAML null value (empty entry)
    Null,
    /// A YAML string (various quote styles)
    String(YamlString<'a>),
    /// A YAML mapping (object-like)
    Mapping(YamlFields<'a, W>),
    /// A YAML sequence (array-like)
    Sequence(YamlElements<'a, W>),
    /// An alias referencing an anchored value (`*anchor_name`)
    Alias {
        /// The anchor name being referenced
        anchor_name: &'a str,
        /// Cursor to the referenced value (if resolvable)
        target: Option<YamlCursor<'a, W>>,
    },
    /// An error encountered during navigation
    Error(&'static str),
}

// ============================================================================
// YamlFields: Immutable iteration over mapping fields
// ============================================================================

/// Immutable "list" of YAML mapping fields.
///
/// The common case (`Direct`) walks the mapping's direct BP children lazily,
/// with no allocation. When the mapping contains a merge key (`<<`), fields
/// are resolved once into an ordered `Merged` list, deduplicated by key
/// (`KeyPositions`), per YAML's merge-key semantics (see
/// [`resolve_merge_keys`]) and shared via `Rc` so cloning during iteration
/// stays O(1) rather than re-copying the list at every step.
#[derive(Debug)]
enum FieldsInner<'a, W> {
    Direct(Option<YamlCursor<'a, W>>),
    Merged {
        entries: Rc<Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>)>>,
        /// Whether the iteration and rendering views of this mapping can differ: some `<<` lists two or more
        /// sources (#4983). With one source (the common `<<: *base`) they are the same list, and
        /// [`YamlFields::rendered`] reuses it instead of resolving the merge again.
        views_differ: bool,
        /// The mapping's first key, so `find`/`find_cursor` can walk its own
        /// fields in document order and answer a name the way yq's path
        /// traversal does (#1318, #2478). `entries` alone can't: it is the
        /// one-hop view, which folds a `<<: [a, b]` sequence in reverse and
        /// lets two sources' own `<<` keys collapse into one literal `"<<"`
        /// entry, discarding one source's chain.
        ///
        /// `Rc`-boxed rather than inline: a bare cursor widens `YamlFields`,
        /// which `LazySeq`'s size pin (#1973) counts.
        first_key: Rc<Option<YamlCursor<'a, W>>>,
        index: usize,
    },
}

impl<W> Clone for FieldsInner<'_, W> {
    fn clone(&self) -> Self {
        match self {
            FieldsInner::Direct(c) => FieldsInner::Direct(*c),
            FieldsInner::Merged {
                entries,
                views_differ,
                first_key,
                index,
            } => FieldsInner::Merged {
                entries: entries.clone(),
                views_differ: *views_differ,
                first_key: first_key.clone(),
                index: *index,
            },
        }
    }
}

/// Immutable "list" of YAML mapping fields. See `FieldsInner` (private) for
/// the two representations this wraps.
#[derive(Debug)]
pub struct YamlFields<'a, W = Vec<u64>> {
    inner: FieldsInner<'a, W>,
}

// Manual, unconditional (no `W: Clone` bound) impl: `#[derive(Clone)]` would
// require `W: Clone`, which isn't in scope in the generic `W: AsRef<[u64]>`
// contexts this type is used in — and method resolution would then silently
// fall back to the blanket `impl Clone for &T`, cloning the *reference*
// rather than the value (a real Rust footgun caught by a type mismatch at
// the first `self.clone()` call site that reassigned the result).
impl<W> Clone for YamlFields<'_, W> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<'a, W: AsRef<[u64]>> YamlFields<'a, W> {
    /// Create a new YamlFields from a mapping cursor.
    pub fn from_mapping_cursor(mapping_cursor: YamlCursor<'a, W>) -> Self {
        let key_cursor = mapping_cursor.first_child();
        // No `<<` anywhere in the text means no merge key to find, and finding that out
        // otherwise reads every key of the mapping (#4102). A JSON-sourced index has none, and
        // says so here too (#3600).
        if !mapping_cursor
            .index
            .may_have_merge_keys(mapping_cursor.text)
        {
            return Self {
                inner: FieldsInner::Direct(key_cursor),
            };
        }
        match resolve_merge_keys(key_cursor, MergeView::Iteration) {
            Some((entries, views_differ)) => Self {
                inner: FieldsInner::Merged {
                    entries: Rc::new(entries),
                    views_differ,
                    first_key: Rc::new(key_cursor),
                    index: 0,
                },
            },
            None => Self {
                inner: FieldsInner::Direct(key_cursor),
            },
        }
    }

    /// The mapping's own entries, in document order, with a `<<` merge key left as the ordinary
    /// key it is spelled as: what yq's `keys`, `length` and `has` list (#3556). A
    /// mapping without a merge key is its own listing. [`find`](Self::find) and iteration keep
    /// the merged view, which is what a value read wants.
    pub(crate) fn listed(&self) -> Self {
        match &self.inner {
            FieldsInner::Direct(_) => self.clone(),
            FieldsInner::Merged { first_key, .. } => Self::raw(**first_key),
        }
    }

    /// The fields as yq's rendering reads them (`-o json`, `tojson`, a value nested in another, #4983): a
    /// sequence of sources folded in reverse. [`from_mapping_cursor`](Self::from_mapping_cursor)'s
    /// list is the iteration (`MergeView::Iteration`: `.[]`, `.[] | key`); a mapping without a merge key reads
    /// the same either way.
    pub(crate) fn rendered(&self) -> Self {
        // #10175: a materialized `from_yaml` value keeps a quoted `"<<"` as the ordinary key it is
        // (`keys`, YAML output), unless a real merge key shares the mapping.
        let json = matches!(
            &self.inner,
            FieldsInner::Merged { first_key, .. }
                if (**first_key).is_some_and(|key| key.index.owned_merges_aliases_only)
                    && Self::raw(**first_key)
                        .any(|f| is_spec_merge_key(&f.key_cursor, &f.key()))
        );
        self.rendered_as(if json {
            MergeView::JsonRendering
        } else {
            MergeView::Rendering
        })
    }

    /// [`rendered`](Self::rendered) for a JSON writer (#4987): when the index says so
    /// ([`YamlIndex::render_merges_through_aliases_only`]), a `<<` source written in place contributes
    /// nothing, as in yq's JSON encoder. A value materialized for a write keeps [`rendered`](Self::rendered)'s
    /// list instead: a write expands the merge, and dropping a source there would drop its keys from the
    /// document.
    pub(crate) fn rendered_for_json(&self) -> Self {
        self.rendered_as(MergeView::JsonRendering)
    }

    /// [`rendered_for_json`](Self::rendered_for_json) with the active [`JsonWalk`], so a merge
    /// source already exploded earlier in the same result/run contributes its exploded members
    /// (dropping or expanding its own `"<<"` as yq's in-place explode does, #8740).
    fn rendered_for_json_in(&self, walk: &JsonWalk) -> Self {
        self.rendered_as_in(MergeView::JsonRendering, Some(walk))
    }

    /// This list with each aliased `<<` entry in it replaced by the members it names (#8502).
    ///
    /// Such an entry is a merged source's own `<<`, which the rendering copies in as data. A YAML
    /// writer cannot keep it: its alias names a node outside the result, and the node written in
    /// its place (`<<: {x: 1}`) merges nothing when read back. Its members are added under the
    /// keys the list does not already hold, so every other key reads as before; of a sequence of
    /// sources the earlier-listed wins. The DOM writer's `splice_unresolved_merges` is the same
    /// rule over an owned value.
    fn with_source_merges_resolved(self) -> Self {
        // `--yaml-fix-merge-anchor-to-spec` resolves a source's `<<` already.
        if merge_anchor_to_spec() {
            return self;
        }
        let FieldsInner::Merged {
            ref entries,
            views_differ,
            ref first_key,
            index,
        } = self.inner
        else {
            return self;
        };
        match resolve_source_merges(&entries[index..], 0, &mut BTreeMap::new()) {
            Some(entries) => Self {
                inner: FieldsInner::Merged {
                    entries: Rc::new(entries),
                    views_differ,
                    first_key: first_key.clone(),
                    index: 0,
                },
            },
            None => self,
        }
    }

    fn rendered_as(&self, view: MergeView) -> Self {
        self.rendered_as_in(view, None)
    }

    fn rendered_as_in(&self, view: MergeView, exploded: Option<&JsonWalk>) -> Self {
        match &self.inner {
            FieldsInner::Direct(_) => self.clone(),
            // The same list when no `<<` has two sources to order differently.
            FieldsInner::Merged {
                views_differ: false,
                ..
            } => self.clone(),
            FieldsInner::Merged { first_key, .. } => {
                match resolve_merge_keys_in(**first_key, view, exploded) {
                    Some((entries, views_differ)) => Self {
                        inner: FieldsInner::Merged {
                            entries: Rc::new(entries),
                            views_differ,
                            first_key: first_key.clone(),
                            index: 0,
                        },
                    },
                    None => self.clone(),
                }
            }
        }
    }

    /// Raw (merge-unaware) cons-list over a mapping's direct children.
    ///
    /// Used internally by [`resolve_merge_keys`] to walk a mapping's own
    /// fields, and to enumerate a merge source's own fields (which are
    /// copied verbatim, not recursively re-resolved — see that function's
    /// doc comment).
    fn raw(first_key: Option<YamlCursor<'a, W>>) -> Self {
        Self {
            inner: FieldsInner::Direct(first_key),
        }
    }

    /// Check if there are no more fields.
    #[inline]
    pub fn is_empty(&self) -> bool {
        match &self.inner {
            FieldsInner::Direct(c) => c.is_none(),
            FieldsInner::Merged { entries, index, .. } => *index >= entries.len(),
        }
    }

    /// Get the first field and the remaining fields.
    pub fn uncons(&self) -> Option<(YamlField<'a, W>, Self)> {
        match &self.inner {
            FieldsInner::Direct(key_cursor) => {
                let key_cursor = (*key_cursor)?;
                let value_cursor = key_cursor.next_sibling()?;

                let rest = Self {
                    inner: FieldsInner::Direct(value_cursor.next_sibling()),
                };

                let field = YamlField {
                    key_cursor,
                    value_cursor,
                };

                Some((field, rest))
            }
            FieldsInner::Merged {
                entries,
                views_differ,
                first_key,
                index,
            } => {
                let &(key_cursor, value_cursor) = entries.get(*index)?;

                let rest = Self {
                    inner: FieldsInner::Merged {
                        entries: entries.clone(),
                        views_differ: *views_differ,
                        first_key: first_key.clone(),
                        index: index + 1,
                    },
                };

                let field = YamlField {
                    key_cursor,
                    value_cursor,
                };

                Some((field, rest))
            }
        }
    }

    /// Find a field by name.
    ///
    /// YAML permits duplicate mapping keys; per YAML 1.2 and to match `yq`,
    /// the last matching entry wins (see issue #174). A `Merged` list is
    /// deduplicated by key, so this loop is a no-op scan for it. (A
    /// fallback-spelled key -- a complex key is spelled `""` -- is deduplicated
    /// by identity, so several can share that spelling in the list, but only a
    /// decoded string key is ever matched here, so they change nothing, #3467.)
    ///
    /// On a mapping with a merge key the lookup is yq's traversal, not the
    /// collapsed view: the last write wins — see `traverse_fields`.
    pub fn find(&self, name: &str) -> Option<YamlValue<'a, W>> {
        self.find_at_depth(name, 0)
    }

    fn find_at_depth(&self, name: &str, depth: usize) -> Option<YamlValue<'a, W>> {
        self.find_cursor_at_depth(name, depth).map(|c| c.value())
    }

    /// Find a field by name and return a cursor to its value.
    ///
    /// Same last-duplicate-key-wins semantics as [`find`](Self::find) — kept
    /// as a separate loop rather than reusing `find` so the returned cursor
    /// (needed for `line`/`column`) doesn't require re-navigating.
    ///
    /// On a mapping with a merge key the lookup is yq's traversal, not the
    /// collapsed view: the last write wins — see `traverse_fields`.
    pub fn find_cursor(&self, name: &str) -> Option<YamlCursor<'a, W>> {
        self.find_cursor_at_depth(name, 0)
    }

    fn find_cursor_at_depth(&self, name: &str, depth: usize) -> Option<YamlCursor<'a, W>> {
        if let FieldsInner::Merged { first_key, .. } = &self.inner {
            // A lookup of `"<<"` matches the mapping's own key (plain merge key or quoted
            // `"<<"`), never a merged source's `"<<"` entry (#8740).
            if name == "<<" {
                return YamlFields::raw(**first_key).walk_for(name).0;
            }
            return if merge_anchor_to_spec() {
                Self::traverse_fields_spec(**first_key, name, depth, &mut BTreeMap::new())
            } else {
                Self::traverse_fields(**first_key, name, depth, &mut BTreeMap::new())
            };
        }
        self.walk_for(name).0
    }

    /// The last field of this list whose key is `name`, and how many fields the walk visited
    /// (#4003: the count is what shows the evaluator a mapping is wide). The one loop
    /// [`find_cursor`](Self::find_cursor) and the counted trait lookup both run, so a key the
    /// walk matches is matched the same way wherever it is asked.
    fn walk_for(&self, name: &str) -> (Option<YamlCursor<'a, W>>, usize) {
        let mut fields = self.clone();
        let mut result = None;
        let mut walked = 0usize;
        while let Some((field, rest)) = fields.uncons() {
            walked += 1;
            // Same undecodable-key skip as `JsonFields::find` in
            // `src/json/light.rs` -- see that function for the full
            // rationale (#1247). A mapping key that fails to decode is
            // skipped rather than ending the search, so it can no longer
            // hide valid later fields from lookup.
            if field_key_is_named(&field.key(), name) {
                result = Some(field.value_cursor());
            }
            fields = rest;
        }
        (result, walked)
    }

    /// Look `name` up the way yq's path traversal does (#1318, #2478): walk
    /// the mapping's own fields in document order, and at a `<<` field walk
    /// its sources in listed order, each source recursively (so a source's
    /// own nested `<<` is followed too). Every hit overwrites the last, so
    /// the *last* writer wins -- an own key after a `<<` beats it, a `<<`
    /// after an own key beats that, and in `<<: [a, b]` the later-listed `b`
    /// beats `a`.
    ///
    /// This is not the precedence of the collapsed view in `entries`, where a
    /// `<<` sequence is folded in reverse and the earlier-listed source wins
    /// (`resolve_merge_keys`). yq disagrees with itself between the two (for
    /// `z: {<<: [*a, *b, *c]}` with `x` in all three, `.z.x` is `c`'s while
    /// `-o=json '.z'` prints `a`'s), so each keeps its own rule (verified
    /// live against yq v4.53.3).
    ///
    /// `merge_sources` cannot form a cycle (`YamlIndex::build` rejects
    /// alias cycles before any traversal runs — `validate_alias_acyclicity`
    /// in `src/yaml/index.rs`), but nothing bounds a long *acyclic* chain
    /// of sibling merges, so `depth` is checked against the same
    /// `MAX_ALIAS_CHAIN_DEPTH` ceiling `resolve_alias_chain` uses for the
    /// same class of hazard, purely as a stack-safety limit.
    ///
    /// `seen` holds what each source mapping (by position) answered for `name`, so a source named by
    /// many `<<` lists is walked once: without it a chain of merges that each name the one before twice
    /// took 2^depth time (#7224).
    fn traverse_fields(
        first_key: Option<YamlCursor<'a, W>>,
        name: &str,
        depth: usize,
        seen: &mut BTreeMap<usize, Option<YamlCursor<'a, W>>>,
    ) -> Option<YamlCursor<'a, W>> {
        assert_depth(depth, MAX_ALIAS_CHAIN_DEPTH);
        let mut result = None;
        for field in YamlFields::raw(first_key) {
            let key = field.key();
            if is_spec_merge_key(&field.key_cursor, &key) {
                for source in traversal_sources(field.value_cursor) {
                    let answer = match seen.get(&source.bp_pos) {
                        Some(answer) => *answer,
                        None => {
                            let answer =
                                Self::traverse_fields(source.first_child(), name, depth + 1, seen);
                            seen.insert(source.bp_pos, answer);
                            answer
                        }
                    };
                    if let Some(hit) = answer {
                        result = Some(hit);
                    }
                }
            } else if field_key_is_named(&key, name) {
                result = Some(field.value_cursor);
            }
        }
        result
    }
}

impl<'a, W: AsRef<[u64]>> YamlFields<'a, W> {
    /// [`traverse_fields`](Self::traverse_fields) under `--yaml-fix-merge-anchor-to-spec`: yq walks
    /// the `<<` keys first, the last-written first and each one's sources last-listed first (a
    /// source's own `<<` included), and the own fields after them, so the last hit of that walk is
    /// the answer: an own key beats every merged member, and of two sources the earlier-listed wins.
    ///
    /// `seen` holds what each source mapping (by position) answered for `name`, so a source named
    /// by many `<<` lists is walked once: without it `<<: [*a, *a]` nested a few dozen deep is
    /// exponential.
    fn traverse_fields_spec(
        first_key: Option<YamlCursor<'a, W>>,
        name: &str,
        depth: usize,
        seen: &mut BTreeMap<usize, Option<YamlCursor<'a, W>>>,
    ) -> Option<YamlCursor<'a, W>> {
        assert_depth(depth, MAX_ALIAS_CHAIN_DEPTH);
        let fields: Vec<(YamlField<'a, W>, bool, bool)> = YamlFields::raw(first_key)
            .map(|field| {
                let key = field.key();
                (
                    field,
                    is_spec_merge_key(&field.key_cursor, &key),
                    field_key_is_named(&key, name),
                )
            })
            .collect();
        let mut result = None;
        for (field, _, _) in fields.iter().rev().filter(|(_, is_merge, _)| *is_merge) {
            for source in spec_walk_order(field.value_cursor) {
                let hit = match seen.get(&source.bp_pos) {
                    Some(hit) => *hit,
                    None => {
                        let hit =
                            Self::traverse_fields_spec(source.first_child(), name, depth + 1, seen);
                        seen.insert(source.bp_pos, hit);
                        hit
                    }
                };
                if hit.is_some() {
                    result = hit;
                }
            }
        }
        for (field, is_merge, named) in &fields {
            if !is_merge && *named {
                result = Some(field.value_cursor);
            }
        }
        result
    }
}

impl<'a, W: AsRef<[u64]>> Iterator for YamlFields<'a, W> {
    type Item = YamlField<'a, W>;

    fn next(&mut self) -> Option<Self::Item> {
        let (field, rest) = self.uncons()?;
        *self = rest;
        Some(field)
    }
}

/// Resolve YAML merge keys (`<<`) into an ordered field list, deduplicated by
/// key: an ordinary key by its spelling, a fallback-spelled one by identity
/// (`KeyPositions`, #3467).
///
/// Returns `None` when the mapping has no merge key at all, so the common
/// case stays a single forward pass with no `Vec`/`BTreeMap` allocation
/// beyond the small `seen` buffer described below. Otherwise resolves per
/// mikefarah/yq v4.53.3's actual (non-spec-compliant, but oracle-pinned —
/// see `docs/parsing/yaml.md`) behavior, verified empirically against that
/// binary:
///
/// - Fields are combined with "insert or update" semantics: a new key is
///   appended at the end; a key that already exists has its *value*
///   overwritten in place, keeping its original position. This single rule,
///   applied to the mapping's own keys in document order and interleaved
///   with each `<<`'s expansion at the point it occurs, reproduces both
///   "own key after `<<` wins" and "merge after own key wins" — yq applies
///   whichever writes last, textually, without `<<` getting special
///   priority (issue #171).
/// - `<<: [a, b, ...]` merges multiple sources. Per the merge-key spec, an
///   earlier-listed source must win value conflicts against a later one, so
///   the list is folded in *reverse*: applying `b` then `a` with the same
///   insert-or-update rule makes `a`'s value win while `b`'s unique keys
///   still claim the earlier positions (empirically confirmed: position
///   comes from whichever source is folded first, value from whichever is
///   folded last).
/// - A merge source's own fields are taken verbatim: a `<<` key nested
///   inside a source is copied as an ordinary key, not expanded recursively.
///   This merged *view* (what `keys`/`has`/`to_entries`/`.[]`/`-o json` see)
///   is not recursed for the merged-in mapping's own merge key — but name
///   *traversal* is: `YamlFields::find`/`find_cursor` walk the mapping's
///   own fields and recurse into every source's `<<`, last write wins
///   (`traverse_fields`, #1318, #2478).
/// - An invalid merge value (null, scalar, an alias that doesn't resolve to
///   a mapping, or a non-mapping sequence element) contributes nothing
///   rather than erroring, matching yq's silent-skip behavior.
///
/// # Why this decodes each key exactly once
///
/// A `YamlCursor::value()` call is not a free re-read: for a non-container
/// node it consults `AdvancePositions`/`CompactEndPositions`
/// (`src/yaml/advance_positions.rs`, `src/yaml/end_positions.rs`), each of
/// which keeps a single *document-wide* sequential cursor optimized for
/// monotonically increasing access (amortized O(1)). A first version of this
/// function scanned the mapping once with `.any()` to check for a merge key,
/// then — merge key or not — walked it again from the start to build the
/// result. Decoding the same key a second time is a backward jump against
/// that shared cursor, which falls back to `get_random`; that fallback
/// resets the incremental IB-scan state to the very start of the document's
/// index instead of to the resumed position, so the *next* sequential call
/// has to rescan from position zero to catch back up — O(current document
/// position), paid on every mapping regardless of whether it had a merge
/// key. Over N sibling mappings (an array of flat records — one of the most
/// common real-world YAML/JSON shapes) that turns an O(N) document walk into
/// O(N²) (#171 review).
///
/// So: walk forward exactly once, buffering each already-decoded
/// `YamlValue` (not just the cursor) in `seen` as we go. If a later field
/// turns out to be a merge key, `seen`'s entries are folded into the
/// deduplicated result using the value already in hand — never re-derived
/// via a second `.value()` call on an earlier cursor. If no merge key is
/// ever found, `seen` is simply dropped and `None` is returned; the
/// `Vec`/`BTreeMap` used for deduplication are allocated only once a merge
/// key is confirmed to exist.
fn resolve_merge_keys<W: AsRef<[u64]>>(
    first_key: Option<YamlCursor<'_, W>>,
    view: MergeView,
) -> Option<(MergedEntries<'_, W>, bool)> {
    resolve_merge_keys_in(first_key, view, None)
}

fn resolve_merge_keys_in<'a, W: AsRef<[u64]>>(
    first_key: Option<YamlCursor<'a, W>>,
    view: MergeView,
    exploded: Option<&JsonWalk>,
) -> Option<(MergedEntries<'a, W>, bool)> {
    // `--yaml-fix-merge-anchor-to-spec` (#7025): yq reads a `<<` by other rules, and in both views
    // the two listings differ as soon as a mapping has one.
    if merge_anchor_to_spec() {
        return resolve_merge_keys_spec(first_key, view, 0, &mut BTreeMap::new())
            .map(|entries| (entries, true));
    }
    let mut ctx = MergeCtx {
        view,
        memo: IterationSources::new(),
        exploded,
    };
    resolve_merge_keys_memo(first_key, &mut ctx)
}

/// The field list of each source mapping already resolved under one [`MergeView`], by position
/// (#7201): a source that several `<<` lists name is resolved once, so a chain of merges that each
/// name the last twice stays linear.
type IterationSources<'a, W> = BTreeMap<usize, Rc<MergedEntries<'a, W>>>;

struct MergeCtx<'a, 'b, W> {
    view: MergeView,
    memo: IterationSources<'a, W>,
    exploded: Option<&'b JsonWalk>,
}

fn resolve_merge_keys_memo<'a, W: AsRef<[u64]>>(
    first_key: Option<YamlCursor<'a, W>>,
    ctx: &mut MergeCtx<'a, '_, W>,
) -> Option<(MergedEntries<'a, W>, bool)> {
    let view = ctx.view;
    let mut fields = YamlFields::raw(first_key);
    let mut seen: Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>, YamlValue<'a, W>)> = Vec::new();
    let mut has_non_merging_merge_key = false;

    loop {
        let Some((field, rest)) = fields.uncons() else {
            // A mapping holding only a quoted / `!!str` `"<<"` stays a `Merged` listing with
            // `views_differ: true`, so `rendered_for_json()` can still merge it in default mode
            // while `Iteration` and `Rendering` read it as an ordinary key without collapsing
            // duplicate keys (#8740).
            return has_non_merging_merge_key
                .then(|| (seen.into_iter().map(|(k, v, _)| (k, v)).collect(), true));
        };
        let key_value = field.key_cursor.value();

        if view.merges(&field.key_cursor, &key_value) {
            let mut entries: Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>)> =
                Vec::with_capacity(seen.len() + 1);
            let mut positions = KeyPositions::default();
            let collapse_collections = view == MergeView::Iteration;
            let mut views_differ = has_non_merging_merge_key;
            // #6851 / #8482: the rendering lists an own key written after a `<<` where that own
            // key stands, so the last source of the `<<` (and any earlier own key of the same name)
            // leaves it out.
            let replaced = (view != MergeView::Iteration)
                .then(|| own_keys_after_merge(&rest, view))
                .flatten();
            for (key, value, key_value) in seen {
                if let Some(replaced) = &replaced {
                    let (name, is_fallback) = key_value.key_string_kind();
                    if !is_fallback && replaced.contains(name.as_ref()) {
                        continue;
                    }
                }
                views_differ |= upsert_field(
                    &mut entries,
                    &mut positions,
                    key,
                    value,
                    &key_value,
                    collapse_collections,
                );
            }
            views_differ |= merge_key_field(
                &mut entries,
                &mut positions,
                &field,
                &key_value,
                replaced.as_ref(),
                ctx,
            );

            fields = rest;
            while let Some((field, rest)) = fields.uncons() {
                let key_value = field.key_cursor.value();
                if view.merges(&field.key_cursor, &key_value) {
                    let later_replaced = (view != MergeView::Iteration)
                        .then(|| own_keys_after_merge(&rest, view))
                        .flatten();
                    views_differ |= merge_key_field(
                        &mut entries,
                        &mut positions,
                        &field,
                        &key_value,
                        later_replaced.as_ref(),
                        ctx,
                    );
                } else {
                    if is_merge_key_value(&key_value) {
                        views_differ = true;
                    }
                    // The iteration upserts such a key onto the slot of the member it replaces (or
                    // of an own key of the same name before the `<<`), so the two views differ once
                    // an own key lands on a slot (#6851).
                    if view == MergeView::Iteration && !views_differ {
                        let (name, is_fallback) = key_value.key_string_kind();
                        views_differ =
                            !is_fallback && positions.by_name.contains_key(name.as_ref());
                    }
                    views_differ |= upsert_field(
                        &mut entries,
                        &mut positions,
                        field.key_cursor,
                        field.value_cursor,
                        &key_value,
                        collapse_collections,
                    );
                }
                fields = rest;
            }

            return Some((entries, views_differ));
        }

        if is_merge_key_value(&key_value) {
            has_non_merging_merge_key = true;
        }
        seen.push((field.key_cursor, field.value_cursor, key_value));
        fields = rest;
    }
}

/// The names of all own (non-merge) keys written after a `<<` (#6851, #8482), or `None` when
/// no own key follows.
///
/// In yq's rendering, the last source expanded for a `<<` (the sole source of `<<: *g`, or `*a`
/// in `<<: [*a, *b]` walked in reverse) skips any key that appears as a later own key, and any
/// earlier own key of the same name before the first `<<` is skipped too, so the later own key
/// stands where it was written (unless an earlier-walked source of a multi-source `<<` already
/// claimed a slot for it).
fn own_keys_after_merge<W: AsRef<[u64]>>(
    rest: &YamlFields<'_, W>,
    view: MergeView,
) -> Option<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for field in rest.clone() {
        let key_value = field.key_cursor.value();
        if view.merges(&field.key_cursor, &key_value) {
            continue;
        }
        let (name, is_fallback) = key_value.key_string_kind();
        if !is_fallback {
            names.insert(name.into_owned());
        }
    }
    (!names.is_empty()).then_some(names)
}

/// Expand one `<<` field into `entries`, returning whether the views of the mapping can differ.
///
/// A `<<` that contributes no field (its value is a scalar, `null`, an alias to a sequence of
/// scalars, a sequence with no mapping in it, or an empty mapping) stays an ordinary entry of the
/// rendering (#6318): yq keeps the key as written, so a write that rebuilds the mapping from that
/// list would otherwise drop the key and its value from the document. The iteration (`.[]`, which yq
/// leaves empty there) and the JSON rendering (which skips it, as yq's JSON encoder does) do not
/// list it, so the views differ once one is found.
fn merge_key_field<'a, W: AsRef<[u64]>>(
    entries: &mut Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>)>,
    positions: &mut KeyPositions,
    field: &YamlField<'a, W>,
    key_value: &YamlValue<'a, W>,
    replaced: Option<&BTreeSet<String>>,
    ctx: &mut MergeCtx<'a, '_, W>,
) -> bool {
    // #8444: a `<<` holding an alias to a node that is not a mapping is written as that node in YAML
    // (`!!merge <<: [{p: 1}, 5]`), which yq reads back as a `<<` written in place and leaves out of
    // its JSON. The JSON rendering leaves it out whole too, so `-o=json` prints what reading the YAML
    // output back prints; yq itself refuses the alias form (#8510). The other views merge what they
    // can (`*m` of `[*m, *n]`), so the views differ.
    let names_mappings = merge_value_aliases_name_mappings(field.value_cursor);
    if ctx.view == MergeView::JsonRendering && !names_mappings {
        return true;
    }
    let (views_differ, contributed) =
        merge_field_into(entries, positions, field.value_cursor, replaced, ctx);
    if contributed {
        return views_differ || !names_mappings;
    }
    if ctx.view == MergeView::Rendering {
        upsert_field(
            entries,
            positions,
            field.key_cursor,
            field.value_cursor,
            key_value,
            false,
        );
    }
    true
}

/// Whether any mapping read so far gave a [`JsonMergeView`](crate::jq::JsonMergeView).
static MERGE_VIEW_RECORDED: AtomicBool = AtomicBool::new(false);

/// Whether a value can hold a [`JsonMergeView`](crate::jq::JsonMergeView) at all: `false` until a
/// mapping gives the first one, so an encoder walks no value for one in a run that reads none (#5521).
#[inline]
pub(crate) fn merge_view_recorded() -> bool {
    MERGE_VIEW_RECORDED.load(Ordering::Relaxed)
}

#[cold]
#[inline(never)]
fn yaml_json_merge_view_cold<'a, W: AsRef<[u64]> + Clone>(
    first_key: Option<YamlCursor<'a, W>>,
    entries: &[(YamlCursor<'a, W>, YamlCursor<'a, W>)],
) -> Option<crate::jq::JsonMergeView> {
    let key = first_key?;
    if merge_anchor_to_spec()
        || !key.index.merge_rendering_aliases_only()
        || key.index.owned_merges_aliases_only
        || YamlFields::raw(Some(key)).any(|r| {
            is_merge_key_value(&r.key()) && !merge_value_aliases_name_mappings(r.value_cursor)
        })
    {
        return None;
    }
    let (json_entries, _) = resolve_merge_keys_in(Some(key), MergeView::JsonRendering, None)?;
    let has_quoted_merge = YamlFields::raw(Some(key)).any(|r| {
        let k = r.key();
        is_merge_key_value(&k) && !is_spec_merge_key(&r.key_cursor, &k)
    });
    let live =
        |list: &[(YamlCursor<'a, W>, YamlCursor<'a, W>)]| -> BTreeMap<String, YamlCursor<'a, W>> {
            list.iter()
                .filter_map(|(k, v)| {
                    let (n, fb) = k.value().key_string_kind();
                    (!fb).then(|| (n.into_owned(), *v))
                })
                .collect()
        };
    let (render_live, json_map) = (live(entries), live(&json_entries));
    let mut diff = Vec::new();
    for (name, rv) in render_live {
        if name == "<<" && has_quoted_merge {
            continue;
        }
        match json_map.get(&name) {
            None => diff.push((name.into_boxed_str(), None)),
            Some(jv) if rv.bp_pos != jv.bp_pos => {
                use crate::jq::{eval_generic::to_owned_yaml_cursor, YqSemantics};
                let mut v = to_owned_yaml_cursor::<YqSemantics, _>(jv).ok()?;
                v.apply_json_merge_views();
                let t = v.to_json_for_reindex::<YqSemantics>().ok()?;
                diff.push((name.into_boxed_str(), Some(t.into_boxed_str())));
            }
            Some(_) => {}
        }
    }
    if diff.is_empty() {
        return None;
    }
    MERGE_VIEW_RECORDED.store(true, Ordering::Relaxed);
    Some(crate::jq::JsonMergeView(diff))
}

/// Whether `field` is a `<<` that [`resolve_source_merges`] can replace by its members: it names
/// a source by alias, and every alias in it names a mapping.
fn is_resolvable_merge<W: AsRef<[u64]>>(
    key_cursor: YamlCursor<'_, W>,
    value_cursor: YamlCursor<'_, W>,
) -> bool {
    is_spec_merge_key(&key_cursor, &key_cursor.value())
        && merge_value_aliases_name_mappings(value_cursor)
        && merge_sources_tagged(value_cursor)
            .iter()
            .any(|(_, alias)| *alias)
}

/// [`YamlFields::with_source_merges_resolved`]'s list, or `None` when `fields` holds no `<<` to
/// resolve. `resolved` holds each source's own list by position, so a chain of merges that each
/// name the last twice stays linear (as in [`resolve_merge_keys_memo`]), and `depth` bounds a long
/// chain of sources against the same ceiling as an alias chain.
fn resolve_source_merges<'a, W: AsRef<[u64]>>(
    fields: &[(YamlCursor<'a, W>, YamlCursor<'a, W>)],
    depth: usize,
    resolved: &mut IterationSources<'a, W>,
) -> Option<MergedEntries<'a, W>> {
    assert_depth(depth, MAX_ALIAS_CHAIN_DEPTH);
    if !fields
        .iter()
        .any(|(key, value)| is_resolvable_merge(*key, *value))
    {
        return None;
    }
    // The keys the list holds beside the `<<` keep their values. Their position says nothing about
    // which side of the source's `<<` they were written on: the rendering has folded them.
    let listed: BTreeSet<String> = fields
        .iter()
        .filter(|(key, value)| !is_resolvable_merge(*key, *value))
        .filter_map(|(key, _)| {
            let key_value = key.value();
            let (name, is_fallback) = key_value.key_string_kind();
            (!is_fallback).then(|| name.into_owned())
        })
        .collect();
    let mut entries = Vec::with_capacity(fields.len());
    let mut positions = KeyPositions::default();
    for (key, value) in fields.iter().copied() {
        if !is_resolvable_merge(key, value) {
            upsert_field(
                &mut entries,
                &mut positions,
                key,
                value,
                &key.value(),
                false,
            );
            continue;
        }
        for source in merge_sources(value).into_iter().rev() {
            let members = match resolved.get(&source.bp_pos) {
                Some(members) => members.clone(),
                None => {
                    let raw: MergedEntries<'a, W> = YamlFields::raw(source.first_child())
                        .map(|field| (field.key_cursor, field.value_cursor))
                        .collect();
                    let members =
                        Rc::new(resolve_source_merges(&raw, depth + 1, resolved).unwrap_or(raw));
                    resolved.insert(source.bp_pos, members.clone());
                    members
                }
            };
            for (key, value) in members.iter().copied() {
                let key_value = key.value();
                let (name, is_fallback) = key_value.key_string_kind();
                if !is_fallback && listed.contains(name.as_ref()) {
                    continue;
                }
                upsert_field(&mut entries, &mut positions, key, value, &key_value, false);
            }
        }
    }
    Some(entries)
}

/// Where a merged mapping's entry for a key lives, so a later field with the
/// same key overwrites it in place instead of appending a second one.
///
/// An ordinary key is the same key as another with the same decoded spelling.
/// A *fallback-spelled* key (complex `? [1]`, an undecodable string, a
/// non-string alias) is spelled `""` (#222), and that shared spelling says
/// nothing about identity, so it is looked up by [`FallbackKey`] instead and
/// never by name (#3467).
#[derive(Default)]
struct KeyPositions {
    by_name: BTreeMap<String, usize>,
    by_identity: BTreeMap<FallbackKey, usize>,
}

/// What makes two fallback-spelled keys the same key, since their spelling
/// cannot.
///
/// - `Content`: a sequence key made only of scalars, nested sequences and
///   aliases to those, or an alias naming a scalar or such a sequence, by its
///   rendering (`[1]`, `5`; see [`complex_key_content`]). Renderings are JSON
///   text, and a sequence's starts with `[` while a scalar's never does, so the
///   two cannot be mistaken for each other. Nothing in a rendered key can
///   collapse to `""`, so equal renderings are equal keys. A merged-in `? [1]`
///   and a local `? [1]` are one key, and the local one wins as it always did.
/// - `Node`: anything else (a mapping used as a key at any depth, a sequence
///   too large to render, an undecodable string, a dangling alias) is the same
///   key only if it is the *same node*: the index of its own BP node, or of the
///   node an alias key names. That covers the same source mapping reached
///   twice (`<<: [*a, *a]`) and two uses of one anchor as a key; two different
///   nodes that merely look alike stay two entries, and a materializer then
///   refuses them instead of silently keeping one.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum FallbackKey {
    Content(String),
    Node(usize),
}

/// How deep [`complex_key_content`] looks into a complex key before giving up
/// and falling back to node identity. A complex key is a rarity; one nested
/// this far is not worth rendering.
const COMPLEX_KEY_CONTENT_MAX_DEPTH: usize = 16;

/// How many nodes [`complex_key_content`] renders before giving up. Depth bounds
/// nesting, not work: an alias used as an element names its whole target again,
/// so a few anchored sequences each listing the last twelve times
/// (`l1: &l1 [*l0, ... x12]`, `l2: &l2 [*l1, ... x12]`, ...) expand to 12^n
/// nodes from a few hundred bytes. A real complex key has a handful of nodes.
/// Only a rendered node counts (a scalar, a `null`, a sequence); an alias hop is
/// free, because the node it names is counted, so the same content costs the
/// same whether it is written inline or through an alias.
const COMPLEX_KEY_CONTENT_MAX_NODES: usize = 64;

/// A rendering of a complex key, when it is safe to compare keys by it.
///
/// Safe means nothing in the key is itself spelled `""`: it is a sequence of
/// scalars, nested sequences and aliases to those, every scalar decodes, no
/// alias dangles, and it is small (see [`COMPLEX_KEY_CONTENT_MAX_NODES`]).
/// Anything else answers `None` and the caller falls back to node identity,
/// because two different keys that render alike would be equated -- the silent
/// drop this exists to prevent.
///
/// A **mapping** used as a key, at any depth, is never rendered: comparing two
/// would mean matching their fields whatever the order, over keys that may be
/// spelled `""` themselves. One nested in a sequence key must not be compared
/// by content when the same mapping at the root is not.
///
/// Rendered from the collection itself, not from the node a flow collection key
/// stands inside: an alias key names the collection (#8684).
fn complex_key_content<W: AsRef<[u64]>>(key: &YamlCursor<'_, W>) -> Option<String> {
    fn sequence<W: AsRef<[u64]>>(
        elements: YamlElements<'_, W>,
        out: &mut String,
        depth: usize,
        budget: &mut usize,
    ) -> bool {
        out.push('[');
        let mut first = true;
        let mut rest = elements;
        while let Some((element, next)) = rest.uncons_resolved_cursor() {
            if !first {
                out.push(',');
            }
            first = false;
            if !node(element, out, depth + 1, budget) {
                return false;
            }
            rest = next;
        }
        out.push(']');
        true
    }

    fn node<W: AsRef<[u64]>>(
        cursor: YamlCursor<'_, W>,
        out: &mut String,
        depth: usize,
        budget: &mut usize,
    ) -> bool {
        if depth > COMPLEX_KEY_CONTENT_MAX_DEPTH {
            return false;
        }
        // The node being rendered costs one; an alias hop costs nothing.
        let mut spend = || {
            if *budget == 0 {
                return false;
            }
            *budget -= 1;
            true
        };
        match cursor.value() {
            YamlValue::Null => {
                out.push_str("null");
                spend()
            }
            YamlValue::String(s) => {
                if s.as_str().is_err() {
                    return false;
                }
                cursor.write_json_to(out);
                spend()
            }
            YamlValue::Sequence(elements) => spend() && sequence(elements, out, depth, budget),
            YamlValue::Alias {
                target: Some(target),
                ..
            } => node(target, out, depth + 1, budget),
            YamlValue::Mapping(_) | YamlValue::Alias { target: None, .. } | YamlValue::Error(_) => {
                false
            }
        }
    }

    let mut rendered = String::new();
    let mut budget = COMPLEX_KEY_CONTENT_MAX_NODES;
    let rendered_ok = match key_collection(*key).unwrap_or(*key).value() {
        YamlValue::Sequence(elements) => sequence(elements, &mut rendered, 0, &mut budget),
        // An alias used as a key (`*k : v`) is the key it names, so two uses
        // of one anchor are one key.
        YamlValue::Alias {
            target: Some(target),
            ..
        } => node(target, &mut rendered, 1, &mut budget),
        _ => false,
    };
    rendered_ok.then_some(rendered)
}

/// A merged mapping's resolved `(key, value)` cursor pairs.
type MergedEntries<'a, W> = Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>)>;

/// Which of yq's two readings of a merged mapping a field list is (#4983).
///
/// yq renders a mapping (`-o json`, `tojson`, a nested value) and iterates it (`.[]`, `.[] | key`)
/// through different expansions of the same `<<`: with `a: {x: 1, z: 9}` and `b: {y: 2, z: 8}`,
/// `<<: [*a, *b]` renders `{"y":2,"z":9,"x":1}` and iterates `x, z, y` with `z` = 8.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MergeView {
    /// A sequence folded in reverse (see [`merge_field_into`]).
    Rendering,
    /// [`Rendering`](Self::Rendering) for a JSON writer: on an index that renders only alias sources
    /// (#4987), a source written in place is left out.
    JsonRendering,
    /// Every source, in listed order, each field upserting in place.
    Iteration,
}

impl MergeView {
    /// Whether `key_cursor`/`key_value` merges under this view (#8740).
    ///
    /// yq's traversal and YAML DOM (`Iteration` and `Rendering`) follow a merge only by its YAML
    /// tag (`is_spec_merge_key`), so quoted `"<<"` / `'<<'`, block-scalar `<<`, and `!!str <<` are
    /// ordinary string keys. yq's default JSON encoder (`JsonRendering` without
    /// `--yaml-fix-merge-anchor-to-spec`) still checks key text (`is_merge_key_value`).
    fn merges<W: AsRef<[u64]>>(
        self,
        key_cursor: &YamlCursor<'_, W>,
        key_value: &YamlValue<'_, W>,
    ) -> bool {
        match self {
            Self::Iteration | Self::Rendering => is_spec_merge_key(key_cursor, key_value),
            Self::JsonRendering => is_merge_key_value(key_value),
        }
    }
}

/// Expand one `<<` field's merge sources into `entries`/`positions`, returning whether the two views
/// of it can differ: it has two or more sources, or the index renders only alias sources (#4987) and
/// one is an inline mapping.
///
/// For [`MergeView::Rendering`], reverse the source list so an earlier-listed source (higher merge-spec
/// priority) is applied last and wins value conflicts, while a later-listed
/// source's unique keys still claim the earlier positions (see
/// `resolve_merge_keys`'s doc comment).
fn merge_field_into<'a, W: AsRef<[u64]>>(
    entries: &mut Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>)>,
    positions: &mut KeyPositions,
    value_cursor: YamlCursor<'a, W>,
    replaced: Option<&BTreeSet<String>>,
    ctx: &mut MergeCtx<'a, '_, W>,
) -> (bool, bool) {
    let view = ctx.view;
    let tagged = merge_sources_tagged(value_cursor);
    // #4987: yq's rendering expands only an alias source; an index that says so drops the rest from
    // that view, which is then not the iteration's list even for a lone source.
    let aliases_only = value_cursor.index.merge_rendering_aliases_only();
    let mut views_differ =
        tagged.len() > 1 || (aliases_only && tagged.iter().any(|(_, alias)| !alias));
    let drop_inline = aliases_only && view == MergeView::JsonRendering;
    // #4983: in listed order, each field upserting, as yq's iteration walks them. #9361: that walk
    // may end before the last mapping listed, and follows an alias to a list.
    let walked: Vec<_> = traversal_sources(value_cursor).collect();
    views_differ |= walked.len() != tagged.len();
    let sources: Vec<_> = match view {
        MergeView::Rendering | MergeView::JsonRendering => tagged
            .into_iter()
            .rev()
            .filter(|(_, alias)| *alias || !drop_inline)
            .map(|(source, _)| source)
            .collect(),
        MergeView::Iteration => walked,
    };
    let mut contributed = false;
    let source_count = sources.len();
    for (src_idx, source) in sources.into_iter().enumerate() {
        let is_last_source = src_idx + 1 == source_count;
        // #7201: yq's iteration (`doTraverseMap`) walks a source's own `<<` too, so the source's
        // members stand where its merge puts them and its own keys upsert over them. Under
        // `JsonRendering`, a source already exploded earlier in the same result/run also yields
        // its exploded members (#8669, #8740), while an unexploded source's fields are taken
        // verbatim.
        let expand_source = view == MergeView::Iteration
            || (view == MergeView::JsonRendering
                && ctx
                    .exploded
                    .is_some_and(|walk| walk.is_exploded(source.bp_pos)));
        let collapse_collections = view == MergeView::Iteration;
        if expand_source {
            if let Some(listed) = resolved_source_entries(source, ctx) {
                // The rendering lists an unexploded source's `<<` as an entry, so the views differ.
                views_differ = true;
                for (key_cursor, value_cursor) in listed.iter().copied() {
                    contributed = true;
                    let key_value = key_cursor.value();
                    if is_last_source {
                        if let Some(replaced) = replaced {
                            let (name, is_fallback) = key_value.key_string_kind();
                            if !is_fallback && replaced.contains(name.as_ref()) {
                                continue;
                            }
                        }
                    }
                    views_differ |= upsert_field(
                        entries,
                        positions,
                        key_cursor,
                        value_cursor,
                        &key_value,
                        collapse_collections,
                    );
                }
                continue;
            }
        }
        for source_field in YamlFields::raw(source.first_child()) {
            contributed = true;
            let key_value = source_field.key_cursor.value();
            if is_last_source {
                if let Some(replaced) = replaced {
                    let (name, is_fallback) = key_value.key_string_kind();
                    if !is_fallback && replaced.contains(name.as_ref()) {
                        continue;
                    }
                }
            }
            views_differ |= upsert_field(
                entries,
                positions,
                source_field.key_cursor,
                source_field.value_cursor,
                &key_value,
                collapse_collections,
            );
        }
    }
    (views_differ, contributed)
}

/// A source mapping's field list under `ctx.view` when the source itself has a `<<` or quoted
/// `"<<"` (#7201, #8740); `None` for a source without one, whose plain fields are read as before.
fn resolved_source_entries<'a, W: AsRef<[u64]>>(
    source: YamlCursor<'a, W>,
    ctx: &mut MergeCtx<'a, '_, W>,
) -> Option<Rc<MergedEntries<'a, W>>> {
    if let Some(listed) = ctx.memo.get(&source.bp_pos) {
        return Some(listed.clone());
    }
    let (listed, _) = resolve_merge_keys_memo(source.first_child(), ctx)?;
    let listed = Rc::new(listed);
    ctx.memo.insert(source.bp_pos, listed.clone());
    Some(listed)
}

/// Whether `succinctly yq` runs under yq's `--yaml-fix-merge-anchor-to-spec` (#7025). A process-wide
/// setting, as yq's `ConfiguredYamlPreferences` is: the reading of a `<<` is a property of the run,
/// not of one mapping, and the evaluator may read a document from another thread than the one that
/// parsed the flag.
static MERGE_ANCHOR_TO_SPEC: AtomicBool = AtomicBool::new(false);

/// Read every `<<` the way yq does under `--yaml-fix-merge-anchor-to-spec`: an own key beats a merged
/// one wherever the `<<` is written, and of two merged sources the earlier-listed wins.
///
/// Process-wide and meant to be set once, before the first document is read (the CLI sets it from the
/// flag); the library default is yq's legacy reading, which `succinctly yq` follows without the flag.
pub fn set_merge_anchor_to_spec(on: bool) {
    MERGE_ANCHOR_TO_SPEC.store(on, Ordering::Relaxed);
}

/// Whether [`set_merge_anchor_to_spec`] is on.
pub fn merge_anchor_to_spec() -> bool {
    MERGE_ANCHOR_TO_SPEC.load(Ordering::Relaxed)
}

/// Whether `tag` resolves to YAML's `!!merge` tag (verbatim or short form).
#[must_use]
pub fn is_merge_tag(tag: &str) -> bool {
    reported_tag(tag) == "!!merge"
}

/// Whether a mapping key is a YAML merge key by its tag: either explicitly tagged `!!merge` with
/// decoded text `<<`, or an untagged plain scalar `<<` (#8638, #8740).
///
/// Quoted `"<<"` / `'<<'`, block scalars (`|-` / `>-` decoding to `<<`), and keys tagged anything
/// else (`!!str <<`, `!custom <<`) are string keys, not merge keys.
fn is_spec_merge_key<W: AsRef<[u64]>>(
    key_cursor: &YamlCursor<'_, W>,
    key_value: &YamlValue<'_, W>,
) -> bool {
    let YamlValue::String(s) = key_value else {
        return false;
    };
    if !matches!(s.as_str(), Ok(ref v) if v == "<<") {
        return false;
    }
    let explicit = if key_cursor.index.has_explicit_tags() {
        key_cursor
            .explicit_tag_at(None)
            .filter(|tag| !is_non_specific_tag(tag))
    } else {
        None
    };
    match explicit {
        Some(tag) => is_merge_tag(tag),
        None => matches!(s, YamlString::Unquoted { .. }),
    }
}

/// What a node is, decided without `value()` where the node is a container: `value()` of a
/// mapping that merges resolves its whole field list at once, and a chain of merges that
/// name each other twice would resolve each link once per mention (#7224), under the default reading too.
enum MergeNode<'a, W> {
    Mapping,
    Sequence(YamlElements<'a, W>),
    Other,
}
fn classify_merge_node<W: AsRef<[u64]>>(cursor: YamlCursor<'_, W>) -> MergeNode<'_, W> {
    if cursor.bp_pos != 0 && cursor.is_container() {
        return if cursor.index.is_sequence_at_bp(cursor.bp_pos) {
            MergeNode::Sequence(YamlElements::from_sequence_cursor(cursor))
        } else {
            MergeNode::Mapping
        };
    }
    match cursor.value() {
        YamlValue::Mapping(_) => MergeNode::Mapping,
        YamlValue::Sequence(sequence) => MergeNode::Sequence(sequence),
        _ => MergeNode::Other,
    }
}

/// A `<<` value's sources in listed order, as yq's traversal reads them (`traverseMergeAnchor`): a
/// mapping, an alias to one, or a sequence of those. `None` marks a sequence element that is not a
/// mapping, which ends the walk where it is reached (yq's `return nil`): under
/// `--yaml-fix-merge-anchor-to-spec` that walk starts from the back, so the sources listed after the
/// element still contribute and those before it do not. Any other value names no source.
fn spec_merge_sources<W: AsRef<[u64]>>(
    value_cursor: YamlCursor<'_, W>,
) -> Vec<Option<YamlCursor<'_, W>>> {
    /// The anchored node an alias names, or the node itself.
    fn through_alias<W: AsRef<[u64]>>(cursor: YamlCursor<'_, W>) -> Option<YamlCursor<'_, W>> {
        if !cursor.is_alias() {
            return Some(cursor);
        }
        match cursor.value() {
            YamlValue::Alias {
                target: Some(target),
                ..
            } => Some(target),
            _ => None,
        }
    }
    fn as_mapping<W: AsRef<[u64]>>(cursor: YamlCursor<'_, W>) -> Option<YamlCursor<'_, W>> {
        let target = through_alias(cursor)?;
        match classify_merge_node(target) {
            MergeNode::Mapping if target.bp_pos == cursor.bp_pos => {
                Some(cursor.resolve_bare_seq_item())
            }
            MergeNode::Mapping => Some(target),
            _ => None,
        }
    }
    let mut sources = Vec::new();
    let Some(target) = through_alias(value_cursor) else {
        return sources;
    };
    match classify_merge_node(target) {
        MergeNode::Mapping => sources.push(Some(target)),
        MergeNode::Sequence(sequence) => {
            let mut rest = sequence;
            while let Some((cursor, tail)) = rest.uncons_resolved_cursor() {
                sources.push(as_mapping(cursor));
                rest = tail;
            }
        }
        MergeNode::Other => {}
    }
    sources
}

/// The sources of one `<<` yq's traversal (`.[]`, `.a`, `.a*`) reads, in the order it walks them: as
/// listed, up to the first element that is not a mapping, where yq's `traverseMergeAnchor` returns
/// (#9361). An alias to a list is followed. Rendering ([`merge_sources`]) goes on past such an
/// element, and does not follow such an alias.
fn traversal_sources<W: AsRef<[u64]>>(
    value_cursor: YamlCursor<'_, W>,
) -> impl Iterator<Item = YamlCursor<'_, W>> {
    spec_merge_sources(value_cursor)
        .into_iter()
        .map_while(|source| source)
}

/// The sources of one `<<` in the order yq's traversal walks them under
/// `--yaml-fix-merge-anchor-to-spec`: last listed first, stopping at the first non-mapping element
/// reached that way. Each source overwrites what an earlier-walked one put in, so the earliest-listed
/// source wins a conflict.
fn spec_walk_order<W: AsRef<[u64]>>(
    value_cursor: YamlCursor<'_, W>,
) -> impl Iterator<Item = YamlCursor<'_, W>> {
    spec_merge_sources(value_cursor)
        .into_iter()
        .rev()
        .map_while(|source| source)
}

/// One `<<` source's fields under `--yaml-fix-merge-anchor-to-spec`: its own resolved list when it
/// merges too, its plain fields otherwise.
///
/// `resolved` holds each source mapping (by position) already listed, so a source named by many `<<`
/// lists is resolved once: without it `<<: [*a, *a]` nested a few dozen deep is exponential.
fn spec_source_fields<'a, W: AsRef<[u64]>>(
    source: YamlCursor<'a, W>,
    view: MergeView,
    depth: usize,
    resolved: &mut SpecResolved<'a, W>,
) -> Rc<MergedEntries<'a, W>> {
    if let Some(entries) = resolved.get(&source.bp_pos) {
        return entries.clone();
    }
    let entries = Rc::new(
        resolve_merge_keys_spec(source.first_child(), view, depth, resolved).unwrap_or_else(|| {
            YamlFields::raw(source.first_child())
                .map(|f| (f.key_cursor, f.value_cursor))
                .collect()
        }),
    );
    resolved.insert(source.bp_pos, entries.clone());
    entries
}

/// The listings [`spec_source_fields`] has resolved so far, by source position.
type SpecResolved<'a, W> = BTreeMap<usize, Rc<MergedEntries<'a, W>>>;

/// A mapping's fields under `--yaml-fix-merge-anchor-to-spec`, both of yq's expansions of them.
///
/// The iteration (`.[]`, `.[] | key`: yq's `doTraverseMap`) walks every `<<` first, the last-written
/// one first and each one's sources last-listed first, a source's own `<<` included; the own fields
/// then upsert in place, so an own key beats a merged one wherever the `<<` stands. The rendering
/// (`-o json`, `tojson`, `explode`: `fixedReconstructAliasedMap`) lists the fields in document order
/// and, where a `<<` stands, the members of each source (itself rendered) whose key is neither an own
/// key of the mapping nor listed already. Returns `None` for a mapping without a `<<`.
fn resolve_merge_keys_spec<'a, W: AsRef<[u64]>>(
    first_key: Option<YamlCursor<'a, W>>,
    view: MergeView,
    depth: usize,
    resolved: &mut SpecResolved<'a, W>,
) -> Option<MergedEntries<'a, W>> {
    assert_depth(depth, MAX_ALIAS_CHAIN_DEPTH);
    let mut fields: Vec<(YamlField<'a, W>, bool, YamlValue<'a, W>)> = Vec::new();
    let mut merges = false;
    for field in YamlFields::raw(first_key) {
        let key_value = field.key();
        let is_merge = is_spec_merge_key(&field.key_cursor, &key_value);
        merges |= is_merge;
        fields.push((field, is_merge, key_value));
    }
    if !merges {
        return None;
    }
    let mut entries: MergedEntries<'a, W> = Vec::new();
    if view == MergeView::Iteration {
        let mut positions = KeyPositions::default();
        for (field, _, _) in fields.iter().rev().filter(|(_, is_merge, _)| *is_merge) {
            for source in spec_walk_order(field.value_cursor) {
                let source_fields =
                    spec_source_fields(source, MergeView::Iteration, depth + 1, resolved);
                for &(key, value) in source_fields.iter() {
                    let key_value = key.value();
                    upsert_field(&mut entries, &mut positions, key, value, &key_value, true);
                }
            }
        }
        for (field, is_merge, key_value) in &fields {
            if !is_merge {
                upsert_field(
                    &mut entries,
                    &mut positions,
                    field.key_cursor,
                    field.value_cursor,
                    key_value,
                    true,
                );
            }
        }
        return Some(entries);
    }
    // The rendering: the names a source member may not take. A `<<` source key counts as an own key
    // of the mapping, as yq's `getContentValueByKey` reads `node.Content` whole.
    let own_names: BTreeSet<String> = fields
        .iter()
        .map(|(_, _, key_value)| key_value.key_string().into_owned())
        .collect();
    let mut listed: BTreeSet<String> = BTreeSet::new();
    for (field, is_merge, key_value) in &fields {
        if !is_merge {
            listed.insert(key_value.key_string().into_owned());
            entries.push((field.key_cursor, field.value_cursor));
            continue;
        }
        for source in spec_merge_sources(field.value_cursor).into_iter().flatten() {
            let source_fields = spec_source_fields(source, view, depth + 1, resolved);
            let mut added: Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>, String)> = Vec::new();
            for &(key, value) in source_fields.iter() {
                let name = key.value().key_string().into_owned();
                if !own_names.contains(&name) && !listed.contains(&name) {
                    added.push((key, value, name));
                }
            }
            for (key, value, name) in added {
                listed.insert(name);
                entries.push((key, value));
            }
        }
    }
    Some(entries)
}

/// Insert a field by name, or overwrite an existing entry's value in place.
///
/// `key_value` is the key's already-decoded value, passed in rather than
/// re-derived from `key` — see `resolve_merge_keys`'s doc comment for why a
/// second `YamlCursor::value()` call on an already-visited key is expensive.
///
/// When `collapse_collections` is set (`MergeView::Iteration`, #7354), a
/// sequence or mapping key shares the `""` slot in `positions.by_name` with
/// plain `""` keys and every other collection key — matching yq's traversal,
/// which keys members by their key node's text (empty for a collection) — so
/// later plain `""` and collection keys overwrite each other in document order
/// instead of plain `""` jumping back ahead of an intervening collection key.
/// Returns `true` when this field took that path, so the caller marks
/// `views_differ` and rendering views (`MergeView::Rendering`,
/// `MergeView::JsonRendering`) keep #3467's separate `by_identity` entries.
fn upsert_field<'a, W: AsRef<[u64]>>(
    entries: &mut Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>)>,
    positions: &mut KeyPositions,
    key: YamlCursor<'a, W>,
    value: YamlCursor<'a, W>,
    key_value: &YamlValue<'a, W>,
    collapse_collections: bool,
) -> bool {
    if collapse_collections && matches!(key_value, YamlValue::Mapping(_) | YamlValue::Sequence(_)) {
        match positions.by_name.get("") {
            Some(&pos) => entries[pos] = (key, value),
            None => {
                positions.by_name.insert(String::new(), entries.len());
                entries.push((key, value));
            }
        }
        return true;
    }
    let (name, is_fallback) = key_value.key_string_kind();
    // #3467: a fallback spelling is never a duplicate (#1385). A complex key
    // (`? [1]`) is spelled `""` (#222), so two different ones -- or one and a
    // genuine `"": z` -- shared a name here and the later one silently
    // replaced the earlier, dropping a merged-in entry from the mapping before
    // any display-keyed map existed for #2519's collision guard to see. Both
    // entries stay now: a stream of the mapping shows both, and a materializer
    // raises "object key \"\" is ambiguous" instead of losing one. What *is*
    // the same key still overrides: a complex key of plain content against an
    // equal one, and the same node reached twice (see `FallbackKey`).
    if is_fallback {
        let identity = if let Some(content) = complex_key_content(&key) {
            FallbackKey::Content(content)
        } else {
            // An alias used as a key names its target, so two uses of one
            // anchor are one key, whichever node each use sits at.
            FallbackKey::Node(match key_value {
                YamlValue::Alias {
                    target: Some(target),
                    ..
                } => target.bp_pos,
                // The collection, which is the node an alias names (#8684).
                _ => key_collection(key).map_or(key.bp_pos, |collection| collection.bp_pos),
            })
        };
        match positions.by_identity.get(&identity) {
            Some(&pos) => entries[pos] = (key, value),
            None => {
                positions.by_identity.insert(identity, entries.len());
                entries.push((key, value));
            }
        }
        return false;
    }
    let name = name.into_owned();
    match positions.by_name.get(&name) {
        Some(&pos) => entries[pos] = (key, value),
        None => {
            positions.by_name.insert(name, entries.len());
            entries.push((key, value));
        }
    }
    false
}

/// Whether `s` is a plain `<<`, which YAML resolves to the `!!merge` tag in any position (#5833).
/// A quoted `"<<"` is a string. Compares the raw bytes: a plain scalar spelled `<<` has no
/// escapes or folding to decode.
pub(crate) fn is_plain_merge_scalar(s: &YamlString<'_>) -> bool {
    matches!(s, YamlString::Unquoted { .. }) && s.raw_bytes() == b"<<"
}

/// Whether a `<<` field of `mapping` merges an aliased node outside the result being
/// streamed (#8492, [`alias_floor`]): the alias itself, or one in a `<<` sequence. Nothing is read
/// when no result has set a floor (the document has no alias) or the text holds no `<<`.
fn merges_from_outside_result<W: AsRef<[u64]>>(
    mapping: &YamlCursor<'_, W>,
    fields: &YamlFields<'_, W>,
) -> bool {
    if !alias_floor::active() || !mapping.index.may_have_merge_keys(mapping.text) {
        return false;
    }
    let outside = |cursor: YamlCursor<'_, W>| {
        cursor
            .index
            .get_alias_target(cursor.bp_pos)
            .is_some_and(alias_floor::outside)
    };
    fields.clone().any(|field| {
        if !is_spec_merge_key(&field.key_cursor, &field.key()) {
            return false;
        }
        let value = field.value_cursor();
        if outside(value) {
            return true;
        }
        let YamlValue::Sequence(mut items) = value.value() else {
            return false;
        };
        while let Some((item, rest)) = items.uncons_resolved_cursor() {
            if outside(item) {
                return true;
            }
            items = rest;
        }
        false
    })
}

/// yq's JSON encoder refuses a mapping whose own `<<` holds an alias that names a node which is not
/// a mapping (#8510), naming that node's tag: the first such `<<` entry, and of a `<<` sequence's
/// aliases the last, as yq folds them. A `<<` of a merge source is written as it is.
///
/// Under `--yaml-fix-merge-anchor-to-spec` only an unquoted `<<` (untagged or `!!merge`) merges,
/// every source that is not a mapping is refused, written in place or not, the first in listed
/// order, and an alias to a sequence is walked like a sequence written there.
#[cold]
#[inline(never)]
fn reject_merge_alias_to_non_mapping<W: AsRef<[u64]>>(
    mapping: YamlCursor<'_, W>,
    walked: &mut MergeWalk,
) -> Result<(), StreamFailure> {
    refuse_merge_source(first_refused_merge_source(
        mapping,
        merge_anchor_to_spec(),
        walked,
    ))
}

/// yq's JSON encoder refuses a bad `<<` inside a complex key (`? {<<: true} : 1`) as it does one
/// in a value (#8646), though the key is written as `""`: the writer never streams the key's
/// nodes, so their `<<` entries are looked at here, when the key is reached in document order.
#[cold]
#[inline(never)]
fn reject_merge_in_complex_key<W: AsRef<[u64]>>(
    key: YamlCursor<'_, W>,
    walked: &mut MergeWalk,
) -> Result<(), StreamFailure> {
    refuse_merge_source(refused_in_plain_node(key, merge_anchor_to_spec(), walked))
}

/// Pre-check a JSON result's subtree for refused `<<` merge sources before writing any bytes
/// (#8740): nested bad `"<<"` / `<<` entries inside non-merging outer containers (e.g.
/// `a: {y: {"<<": *x}}`) must exit 1 with empty stdout rather than writing a partial `{"y":`
/// prefix, while populating `walk.merge.cleared` so the streaming pass never walks them again.
fn precheck_json_merge_sources<W: AsRef<[u64]>>(
    cursor: YamlCursor<'_, W>,
    walk: &mut JsonWalk,
) -> Result<(), StreamFailure> {
    if cursor.index.merge_rendering_aliases_only() && cursor.index.may_have_merge_keys(cursor.text)
    {
        refuse_merge_source(refused_in_plain_node(
            cursor.resolve_bare_seq_item(),
            merge_anchor_to_spec(),
            &mut walk.merge,
        ))?;
    }
    Ok(())
}

/// The encoder's error for a refused `<<` source of tag `tag`.
fn refuse_merge_source(tag: Option<String>) -> Result<(), StreamFailure> {
    match tag {
        Some(tag) => Err(StreamFailure::Decode(EvalError::decode_failure(
            alloc::format!(
                "can only use merge anchors with maps (!!map) or sequences (!!seq) of maps, \
                 but got sequence containing {tag}"
            ),
        ))),
        None => Ok(()),
    }
}

/// The node a complex key holds. A flow collection used as a key (`? {a: 1}`, `{[1]: 2}`) sits
/// inside a key node of its own (the parser opens the key's node, then the collection's), so that
/// wrapper's fields are empty and its elements are one level too deep; a block one is the key
/// node itself.
fn complex_key_node<W: AsRef<[u64]>>(key: YamlCursor<'_, W>) -> YamlCursor<'_, W> {
    if key.is_container() {
        return key;
    }
    match key.first_child() {
        Some(child) if child.is_container() && child.next_sibling().is_none() => child,
        _ => key,
    }
}

/// The tag refused inside a node the encoder writes as it is: an ordinary field's value, or a
/// complex key ([`complex_key_node`]). That is a mapping's own and nested `<<` entries, or those of a sequence's elements,
/// in document order. An alias is not followed: yq's encoder writes what an alias names without
/// merging it, so a bad `<<` only the alias reaches is not refused there (#8638), under either
/// reading.
fn refused_in_plain_node<W: AsRef<[u64]>>(
    node: YamlCursor<'_, W>,
    spec: bool,
    walked: &mut MergeWalk,
) -> Option<String> {
    if node.is_alias() {
        return None;
    }
    match classify_merge_node(node) {
        MergeNode::Mapping => first_refused_merge_source(node, spec, walked),
        MergeNode::Sequence(mut items) => {
            while let Some((item, rest)) = items.uncons_cursor() {
                if let Some(tag) = refused_in_plain_node(item.resolve_bare_seq_item(), spec, walked)
                {
                    return Some(tag);
                }
                items = rest;
            }
            None
        }
        MergeNode::Other => None,
    }
}

/// The tag refused inside an ordinary field, which yq's encoder reaches key first: a complex key's
/// nodes, then the value's. `key` is the field's decoded key.
fn refused_in_plain_field<W: AsRef<[u64]>>(
    field: &YamlField<'_, W>,
    key: &YamlValue<'_, W>,
    spec: bool,
    walked: &mut MergeWalk,
) -> Option<String> {
    // Only a complex key holds nodes to walk; a flow one is a wrapper with no container bit, so
    // it is told by its value.
    let complex = matches!(key, YamlValue::Mapping(_) | YamlValue::Sequence(_));
    complex
        .then(|| refused_in_plain_node(complex_key_node(field.key_cursor), spec, walked))
        .flatten()
        .or_else(|| refused_in_plain_node(field.value_cursor(), spec, walked))
}

/// The tag [`reject_merge_alias_to_non_mapping`] reports for `mapping`, if its `<<` entries name a
/// source that is not a mapping.
///
/// Under the spec flag a source that is a mapping is walked in turn, depth first and in listed
/// order, because yq's encoder refuses a `<<` that holds a non-mapping at any depth of the merge
/// chain (#8631). `walked` lives for the whole result ([`MergeWalk`]): it holds the sources already
/// visited, so a source reached twice (or one that merges itself) is looked at once, and the
/// mappings with a `<<` already cleared.
///
/// Under either reading an ordinary field's complex key and value are walked first, where they come
/// before the `<<` ([`refused_in_plain_node`]), as yq's encoder reaches them in document order.
///
/// A mapping with a `<<` whose walk found nothing is not walked again in the same result (#8670):
/// the writer checks every merged mapping it reaches, and the walk of an outer one has covered the
/// inner ones already, so a chain of nested merged mappings would otherwise cost the square of its depth. Only
/// what a walk skipped as visited can hide a refusal from it, and that node's own walk, still
/// running or ended, either names the refusal, ending the result, or finds none.
fn first_refused_merge_source<W: AsRef<[u64]>>(
    mapping: YamlCursor<'_, W>,
    spec: bool,
    walked: &mut MergeWalk,
) -> Option<String> {
    let mapping = mapping.resolve_bare_seq_item();
    let at = mapping.bp_pos;
    if walked.cleared.contains(&at) {
        return None;
    }
    #[cfg(test)]
    merge_walk_count::bump();
    /// The node `source` names, following aliases without `value()` of a mapping, which resolves
    /// its whole field list (#7224).
    fn named<W: AsRef<[u64]>>(mut node: YamlCursor<'_, W>) -> Option<YamlCursor<'_, W>> {
        while node.is_alias() {
            let YamlValue::Alias {
                target: Some(target),
                ..
            } = node.value()
            else {
                return None; // patchcov: coverage tolerate-line reason="unreachable: an alias target is never None for a built index (#1374)"
            };
            node = target;
        }
        Some(node)
    }
    let refused = |source: YamlCursor<'_, W>| -> Option<String> {
        let node = named(source)?;
        (!matches!(classify_merge_node(node), MergeNode::Mapping)).then(|| merge_source_tag(node))
    };
    // The refusal inside a source that is a mapping. Under the spec flag, its own `<<` entries
    // and fields. Under the default reading yq writes the source's members as they are, its own
    // `<<` an ordinary member, so only what is inside them is refused (#8646).
    let descend = |source: YamlCursor<'_, W>, walked: &mut MergeWalk| -> Option<String> {
        let node = named(source)?;
        if !matches!(classify_merge_node(node), MergeNode::Mapping)
            || !walked.sources.insert(node.bp_pos)
        {
            return None;
        }
        if spec {
            return first_refused_merge_source(node, spec, walked);
        }
        YamlFields::raw(node.resolve_bare_seq_item().first_child())
            .find_map(|field| refused_in_plain_field(&field, &field.key(), spec, walked))
    };
    // The refused one of a sequence's sources. Under the default reading only an alias counts,
    // and yq folds them last listed first, so the last one that is refused, or that holds a
    // refusal, is named.
    let among = |mut items: YamlElements<'_, W>, walked: &mut MergeWalk| -> Option<String> {
        let mut aliases = Vec::new();
        while let Some((item, rest)) = items.uncons_cursor() {
            let item = item.resolve_bare_seq_item();
            if spec {
                // The first source in listed order, a mapping's own `<<` counting at its place.
                if let Some(found) = refused(item).or_else(|| descend(item, walked)) {
                    return Some(found);
                }
            } else if item.is_alias() {
                aliases.push(item);
            }
            items = rest;
        }
        aliases
            .into_iter()
            .rev()
            .find_map(|item| refused(item).or_else(|| descend(item, walked)))
    };
    let mut merged = false;
    for field in YamlFields::raw(mapping.first_child()) {
        let key = field.key();
        let merges = if spec {
            is_spec_merge_key(&field.key_cursor, &key)
        } else {
            is_merge_key_value(&key)
        };
        merged |= merges;
        if !merges {
            // yq's encoder reaches an ordinary field's key and then its value before a later `<<`
            // of this mapping, so a refusal inside either is the one named (#8638, #8646).
            if let Some(tag) = refused_in_plain_field(&field, &key, spec, walked) {
                return Some(tag);
            }
            continue;
        }
        let value = field.value_cursor();
        let tag = if value.is_alias() {
            match named(value).map(classify_merge_node) {
                Some(MergeNode::Sequence(items)) if spec => among(items, walked),
                _ => refused(value).or_else(|| descend(value, walked)),
            }
        } else {
            match classify_merge_node(value) {
                MergeNode::Sequence(items) => among(items, walked),
                _ if spec => refused(value).or_else(|| descend(value, walked)),
                _ => None,
            }
        };
        if tag.is_some() {
            return tag;
        }
    }
    // Only a mapping with a `<<` is checked by the writer, so only one is worth recording.
    if merged {
        walked.cleared.insert(at);
    }
    None
}

/// How many mappings [`first_refused_merge_source`] has walked on this thread (#8670).
#[cfg(test)]
mod merge_walk_count {
    use core::cell::Cell;

    std::thread_local! {
        static COUNT: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn bump() {
        COUNT.with(|count| count.set(count.get() + 1));
    }

    pub(super) fn take() -> usize {
        COUNT.with(|count| count.replace(0))
    }
}

/// The tag yq gives a node that is not a mapping: the written one, else what go-yaml resolves.
fn merge_source_tag<W: AsRef<[u64]>>(node: YamlCursor<'_, W>) -> String {
    if let Some(tag) = node.explicit_tag() {
        return reported_tag(tag);
    }
    match node.value() {
        YamlValue::String(s) if s.is_unquoted() => match s.as_str() {
            Ok(text) => crate::yaml::go_yaml_resolved_tag(&text).into(),
            Err(_) => "!!str".into(),
        },
        _ => node.tag().into(),
    }
}

/// Normalise an explicit YAML tag to the form yq reports.
///
/// A verbatim tag becomes what it spells, a core tag uses its `!!` form
/// (`!<tag:yaml.org,2002:binary>` is `!!binary`, `!<!foo>` is `!foo`, #5836), and `%XX` escapes
/// are decoded (`!x%21` is `!x!`, #8757). Escapes go-yaml would refuse stay as written.
#[must_use]
pub fn reported_tag(tag: &str) -> String {
    let decoded = |text: &str| -> String {
        let mut uri = Vec::with_capacity(text.len());
        match super::parser::decode_tag_escapes(text, &mut uri) {
            Ok(()) => String::from_utf8(uri).unwrap_or_else(|_| text.into()),
            Err(_) => text.into(),
        }
    };
    match tag
        .strip_prefix("!<")
        .and_then(|rest| rest.strip_suffix('>'))
    {
        Some(spelled) => {
            let spelled = decoded(spelled);
            match spelled.strip_prefix("tag:yaml.org,2002:") {
                Some(core) => alloc::format!("!!{core}"),
                None => spelled,
            }
        }
        None => decoded(tag),
    }
}

/// Whether every alias a `<<` field of the mapping holds (the value itself, or an element of a `<<`
/// sequence) names a mapping (#8444). One that names a scalar, a sequence or nothing merges no
/// member, so a mapping resolved through it would lose the `<<` entry without a trace.
fn merge_aliases_name_mappings<W: AsRef<[u64]>>(fields: &YamlFields<'_, W>) -> bool {
    fields.clone().all(|field| {
        !is_spec_merge_key(&field.key_cursor, &field.key())
            || merge_value_aliases_name_mappings(field.value_cursor())
    })
}

/// Whether every alias in a `<<` value (the value itself, or an element of a `<<` sequence) names a
/// mapping (#8444).
fn merge_value_aliases_name_mappings<W: AsRef<[u64]>>(value: YamlCursor<'_, W>) -> bool {
    let names_mapping = |cursor: YamlCursor<'_, W>| {
        !cursor.is_alias()
            || matches!(
                cursor.value(),
                YamlValue::Alias { target: Some(target), .. }
                    if matches!(classify_merge_node(target), MergeNode::Mapping)
            )
    };
    if value.is_alias() {
        return names_mapping(value);
    }
    let MergeNode::Sequence(mut items) = classify_merge_node(value) else {
        return true;
    };
    while let Some((item, rest)) = items.uncons_resolved_cursor() {
        if !names_mapping(item) {
            return false;
        }
        items = rest;
    }
    true
}

/// Is this key's already-decoded value spelled `"<<"`?
///
/// Used by `MergeView::JsonRendering` (and `views_differ` detection) because
/// mikefarah/yq's default JSON encoder expands or drops `"<<"` by key text even
/// when quoted (`"<<"`) or `!!str`-tagged, whereas traversal and the YAML DOM
/// check the key's tag via [`is_spec_merge_key`] (#8740).
fn is_merge_key_value<W: AsRef<[u64]>>(key_value: &YamlValue<'_, W>) -> bool {
    matches!(key_value, YamlValue::String(s) if matches!(s.as_str(), Ok(ref v) if v == "<<"))
}

/// Resolve a `<<` value to the ordered list of mapping sources it names.
///
/// Handles a direct inline mapping, an alias to a mapping, or a sequence
/// mixing either (each element resolved the same way). Anything else
/// (null, scalar, an alias to a non-mapping, or a non-mapping sequence
/// element) yields no sources — merging from it is a silent no-op, matching
/// yq rather than erroring.
fn merge_sources<W: AsRef<[u64]>>(value_cursor: YamlCursor<'_, W>) -> Vec<YamlCursor<'_, W>> {
    let mut sources = Vec::new();
    for_each_merge_source(value_cursor, |source, _| sources.push(source));
    sources
}

/// [`merge_sources`] with, for each source, whether it was spelled as an alias (`<<: *a`, or
/// `*a` in a sequence) rather than as a mapping in place (#4987).
fn merge_sources_tagged<W: AsRef<[u64]>>(
    value_cursor: YamlCursor<'_, W>,
) -> Vec<(YamlCursor<'_, W>, bool)> {
    let mut sources = Vec::new();
    for_each_merge_source(value_cursor, |source, via_alias| {
        sources.push((source, via_alias));
    });
    sources
}

/// The one walk behind [`merge_sources`] and [`merge_sources_tagged`], so the two cannot disagree on
/// which values name a source.
fn for_each_merge_source<'a, W: AsRef<[u64]>>(
    value_cursor: YamlCursor<'a, W>,
    mut push: impl FnMut(YamlCursor<'a, W>, bool),
) {
    fn as_mapping<W: AsRef<[u64]>>(cursor: YamlCursor<'_, W>) -> bool {
        matches!(classify_merge_node(cursor), MergeNode::Mapping)
    }
    /// The mapping an alias names, if it names one.
    fn alias_to_mapping<W: AsRef<[u64]>>(cursor: YamlCursor<'_, W>) -> Option<YamlCursor<'_, W>> {
        if !cursor.is_alias() {
            return None;
        }
        match cursor.value() {
            YamlValue::Alias {
                target: Some(target),
                ..
            } if as_mapping(target) => Some(target),
            _ => None,
        }
    }

    // The kind of a node is read off the index, not by `value()`, which resolves a merging mapping's
    // whole field list: a chain of merges naming each link twice took 2^depth time (#7224).
    if let Some(target) = alias_to_mapping(value_cursor) {
        push(target, true);
        return;
    }
    if value_cursor.is_alias() {
        return;
    }
    match classify_merge_node(value_cursor) {
        MergeNode::Mapping => push(value_cursor, false),
        MergeNode::Sequence(elements) => {
            let mut rest = elements;
            // Resolved, so that a bare `-` item (the value on the next line) is its content:
            // left on the wrapper, an alias there was no alias (#8626) and a mapping's
            // `first_child()` was the mapping itself (#835).
            while let Some((cursor, tail)) = rest.uncons_resolved_cursor() {
                if let Some(target) = alias_to_mapping(cursor) {
                    push(target, true);
                } else if !cursor.is_alias() && as_mapping(cursor) {
                    push(cursor, false);
                }
                rest = tail;
            }
        }
        MergeNode::Other => {}
    }
}

/// Whether `cursor`'s document may hold a merge key (`<<`) (#8020).
///
/// The owned value expands one into the mapping that holds it. This is the same proof
/// [`collect_merged_members`] and the mapping reads take, so `false` means none and `true` only
/// that one might.
#[must_use]
pub fn may_hold_merge_keys<W: AsRef<[u64]>>(cursor: YamlCursor<'_, W>) -> bool {
    cursor.index.may_have_merge_keys(cursor.text)
}

/// The line and column of each node that is the value of a `<<` merge key, or lies in one written in
/// place, and whether that `<<` merges anything (#10210).
///
/// One that merges nothing (`<<: 5`, `<<: [1]`, `<<: {}`, an alias of a scalar) is an ordinary entry
/// of the rendering. An alias is not followed: what it names stands elsewhere.
#[cold]
#[inline(never)]
#[doc(hidden)]
#[must_use]
pub fn merge_value_positions<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
) -> BTreeMap<(i64, i64), bool> {
    let mut found = BTreeMap::new();
    let mut pending = alloc::vec![(cursor, None::<bool>)];
    while let Some((node, merges)) = pending.pop() {
        if let Some(merges) = merges {
            // The trait's, which count lines as the `line` builtin does.
            let line = DocumentCursor::line(&node) as i64;
            found.insert((line, DocumentCursor::column(&node) as i64), merges);
        }
        match classify_merge_node(node) {
            MergeNode::Mapping => {
                for field in YamlFields::raw(node.first_child()) {
                    let value = field.value_cursor;
                    let merges = if merges != Some(true)
                        && is_spec_merge_key(&field.key_cursor, &field.key())
                    {
                        let sources = merge_sources(value);
                        Some(sources.iter().any(|source| source.first_child().is_some()))
                    } else {
                        merges
                    };
                    pending.push((value, merges));
                }
            }
            MergeNode::Sequence(mut items) => {
                while let Some((item, rest)) = items.uncons_resolved_cursor() {
                    pending.push((item, merges));
                    items = rest;
                }
            }
            MergeNode::Other => {}
        }
    }
    found
}

/// Which scalars spelled non-canonically `cursor`'s document holds, of the kinds asked for (#8020):
/// `(bools, nulls)`.
///
/// A boolean spelled `True`, `TRUE`, `False` or `FALSE`, plain or under any explicit tag (`!Foo
/// True`), or a `null` spelled `~`, `Null`, `NULL` or left empty. yq reads such a scalar by its
/// text (`True == true` is false there, and `~ | tostring` is `"~"`, an empty value's `""`), where
/// the owned value and the cursor read the value it resolved to. A kind not asked for answers `false`; the walk visits
/// every value at most once, without recursion, and stops when every kind asked for is found.
#[doc(hidden)]
#[must_use]
pub fn holds_spelled_scalars<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    want_bools: bool,
    want_nulls: bool,
) -> (bool, bool) {
    let (mut bools, mut nulls) = (false, false);
    let mut pending = alloc::vec![cursor];
    while (want_bools && !bools) || (want_nulls && !nulls) {
        let Some(node) = pending.pop() else { break };
        match node.value() {
            YamlValue::Null => nulls |= want_nulls,
            YamlValue::String(text) => {
                let spelled = text.as_str().ok();
                let spelled = spelled.as_deref();
                if want_bools
                    && matches!(spelled, Some("True" | "TRUE" | "False" | "FALSE"))
                    && (text.is_unquoted() || node.explicit_tag().is_some())
                {
                    bools = true;
                }
                if want_nulls
                    && text.is_unquoted()
                    && matches!(spelled, Some("" | "~" | "Null" | "NULL"))
                {
                    nulls = true;
                }
            }
            YamlValue::Mapping(_) => {
                pending.extend(YamlFields::raw(node.first_child()).map(|f| f.value_cursor()));
            }
            YamlValue::Sequence(elements) => {
                let mut rest = elements;
                while let Some((element, next)) = rest.uncons_cursor() {
                    pending.push(element);
                    rest = next;
                }
            }
            YamlValue::Alias { .. } | YamlValue::Error(_) => {}
        }
    }
    (bools, nulls)
}

/// Collects `(anchor_def_path, [alias_paths...])` for every anchor in the document `cursor` roots
/// that has at least one alias, in declaration order (#8281).
///
/// Mirrors `to_owned_with_comments`'s recursion, including `as_object_rendered()` for `<<` merge
/// keys (#8503) and `uncons_resolved_cursor()` for bare-dash deferred sequence items (#835).
/// Tracks each declaration separately so a redeclared anchor name (`b: &a 1 / c: *a / e: &a 2 /
/// f: *a`) pairs each alias with its own preceding declaration.
/// The pairing is by the node an alias names, not by the name: a merged mapping's copy of an anchored
/// member spells its `&name` again after a later node has taken it (#9879).
#[allow(clippy::type_complexity)] // STYLE-0004: matches AliasTable::from_groups's established pair shape
pub fn collect_alias_groups<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
) -> Vec<(Vec<crate::jq::OwnedValue>, Vec<Vec<crate::jq::OwnedValue>>)> {
    use crate::jq::OwnedValue;

    fn walk<W: AsRef<[u64]> + Clone>(
        cursor: YamlCursor<'_, W>,
        path: &mut Vec<OwnedValue>,
        current_def: &mut BTreeMap<usize, usize>,
        groups: &mut Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)>,
    ) {
        // `anchor()` returns `None` for alias nodes, so an alias is never mistaken for its own
        // definition here.
        if cursor.anchor().is_some() {
            let idx = groups.len();
            groups.push((path.clone(), Vec::new()));
            current_def.insert(cursor.bp_pos, idx);
        }
        match cursor.value() {
            val @ YamlValue::Mapping(_) => {
                // Walk the rendered view (`MergeView::Rendering`), matching `OwnedValue` so a
                // nested merge's copied `"<<"` alias stays synced when its base is mutated (#8503).
                if let Some(fields) = val.as_object_rendered() {
                    for field in fields {
                        path.push(OwnedValue::String(
                            field.key().key_string().into_owned().into(),
                        ));
                        walk(field.value_cursor(), path, current_def, groups);
                        path.pop();
                    }
                }
            }
            YamlValue::Sequence(elements) => {
                let mut idx = 0i64;
                let mut rest = elements;
                // `uncons_resolved_cursor`, not `uncons_cursor`, so bare-dash deferred anchored
                // items do not miss their anchor (#835).
                while let Some((elem_cursor, next_rest)) = rest.uncons_resolved_cursor() {
                    path.push(OwnedValue::Int(idx));
                    walk(elem_cursor, path, current_def, groups);
                    path.pop();
                    idx += 1;
                    rest = next_rest;
                }
            }
            YamlValue::Alias {
                target: Some(target),
                ..
            } => {
                if let Some(&group_idx) = current_def.get(&target.bp_pos) {
                    groups[group_idx].1.push(path.clone());
                }
            }
            _ => {}
        }
    }

    let mut current_def: BTreeMap<usize, usize> = BTreeMap::new();
    let mut groups: Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)> = Vec::new();
    let mut path = Vec::new();
    walk(cursor, &mut path, &mut current_def, &mut groups);
    groups.retain(|(_, aliases)| !aliases.is_empty());
    groups
}

/// The members `<<` merges bring into the mappings of the document `cursor` roots, each with the
/// position of the node a write through it lands on and the node its value is copied from (#6785).
///
/// yq finds a merged key by the last source that holds it and renders the value of the first
/// (`.item.z` writes `b`'s `z` while `item` shows `a`'s, for `<<: [*a, *b]` and both holding `z`),
/// so the two homes are read off the two listings ([`YamlFields`] iterates the first;
/// its rendering is the second). A member whose node has no position of its own in the
/// document (a `<<` source written in place) is left out: there is no other node to write.
///
/// Empty, and cheap, for a document whose text has no `<<` at all.
pub fn collect_merged_members<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
) -> Vec<crate::jq::MergedMember> {
    collect_merge_info(cursor).0
}

/// Collects both the merged members ([`collect_merged_members`], #6785) and the raw merge layouts
/// of every merging mapping (#8482) in a single walk of `cursor`.
pub fn collect_merge_info<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
) -> (Vec<crate::jq::MergedMember>, Vec<crate::jq::MergedMapping>) {
    let (members, mut mappings) = collect_merge_info_with_overridden(cursor);
    for mapping in &mut mappings {
        mapping.overridden.clear();
    }
    (members, mappings)
}

/// [`collect_merge_info`] with each mapping's [`overridden`](crate::jq::MergedMapping::overridden)
/// members, which are right only until the filter writes to the mapping (#9310).
pub fn collect_merge_info_with_overridden<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
) -> (Vec<crate::jq::MergedMember>, Vec<crate::jq::MergedMapping>) {
    use crate::jq::OwnedValue;

    struct Pending {
        member: Vec<OwnedValue>,
        write_node: usize,
        render_node: Option<usize>,
        /// Every source node holding the key, in listed order.
        holders: Vec<usize>,
    }

    struct PendingSource {
        bp_pos: usize,
        keys: Vec<String>,
    }

    enum PendingSlot {
        Own(String),
        Merge(Vec<PendingSource>),
    }

    struct PendingMapping {
        mapping: Vec<OwnedValue>,
        slots: Vec<PendingSlot>,
        is_sequence: bool,
        list_alias_bp: Option<usize>,
        overridden: Vec<crate::jq::OverriddenMember>,
    }

    fn step(key: &YamlField<'_, impl AsRef<[u64]>>) -> OwnedValue {
        OwnedValue::String(key.key().key_string().into_owned().into())
    }

    fn source_key_order<'a, W: AsRef<[u64]>>(
        source: YamlCursor<'a, W>,
        spec_mode: bool,
        spec_resolved: &mut SpecResolved<'a, W>,
    ) -> Vec<String> {
        let mut keys = Vec::new();
        let mut seen = BTreeSet::new();
        if spec_mode {
            let fields = spec_source_fields(source, MergeView::Rendering, 0, spec_resolved);
            for &(key, _) in fields.iter() {
                let (name, is_fallback) = key.value().key_string_kind();
                if !is_fallback {
                    let owned = name.into_owned();
                    if seen.insert(owned.clone()) {
                        keys.push(owned);
                    }
                }
            }
        } else {
            for field in YamlFields::raw(source.first_child()) {
                let (name, is_fallback) = field.key().key_string_kind();
                if !is_fallback {
                    let owned = name.into_owned();
                    if seen.insert(owned.clone()) {
                        keys.push(owned);
                    }
                }
            }
        }
        keys
    }

    /// Whether no anchor, alias or merge key is at or below `cursor`, so that no write to another
    /// part of the document can change it.
    fn stands_alone<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>) -> bool {
        if cursor.index.get_anchor_name(cursor.bp_pos).is_some() {
            return false;
        }
        match cursor.value() {
            YamlValue::Alias { .. } => false,
            YamlValue::Mapping(fields) => fields.listed().all(|field| {
                !is_spec_merge_key(&field.key_cursor, &field.key())
                    && stands_alone(field.key_cursor)
                    && stands_alone(field.value_cursor)
            }),
            YamlValue::Sequence(mut rest) => {
                while let Some((element, next)) = rest.uncons_resolved_cursor() {
                    if !stands_alone(element) {
                        return false;
                    }
                    rest = next;
                }
                true
            }
            _ => true,
        }
    }

    /// The members of its own that a mapping's rendering (`rendered`, each key's value node) reads
    /// from a merge source instead (#9310). One that shares a node with the rest of the document is
    /// left out, because the value kept here would miss a write to that node.
    fn overridden_members<W: AsRef<[u64]> + Clone>(
        fields: &YamlFields<'_, W>,
        rendered: &BTreeMap<String, usize>,
    ) -> Vec<crate::jq::OverriddenMember> {
        // By name, so that the last of a repeated key counts, as in the rendering.
        let mut own = BTreeMap::new();
        for field in fields.listed() {
            let key = field.key();
            let (name, is_fallback) = key.key_string_kind();
            if !is_fallback && !is_spec_merge_key(&field.key_cursor, &key) {
                own.insert(name.into_owned(), field);
            }
        }
        own.into_iter()
            .filter(|(name, field)| {
                rendered
                    .get(name)
                    .is_some_and(|node| *node != field.value_cursor.bp_pos)
                    && stands_alone(field.key_cursor)
                    && stands_alone(field.value_cursor)
            })
            .filter_map(|(key, field)| {
                use crate::jq::{eval_generic::to_owned_yaml_cursor, YqSemantics};
                Some(crate::jq::OverriddenMember {
                    key,
                    value: to_owned_yaml_cursor::<YqSemantics, _>(&field.value_cursor).ok()?,
                    nodes: (field.key_cursor.bp_pos, field.value_cursor.bp_pos),
                })
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn walk<'a, W: AsRef<[u64]> + Clone>(
        cursor: YamlCursor<'a, W>,
        path: &mut Vec<OwnedValue>,
        homes: &mut BTreeMap<usize, Vec<OwnedValue>>,
        pending: &mut Vec<Pending>,
        pending_mappings: &mut Vec<PendingMapping>,
        by_name: &mut BTreeMap<usize, BTreeMap<String, usize>>,
        spec_mode: bool,
        spec_resolved: &mut SpecResolved<'a, W>,
    ) {
        match cursor.value() {
            YamlValue::Mapping(fields) => {
                // Record the raw merge layout of any mapping holding a real `<<` merge (#8482).
                let mut raw_slots: Vec<PendingSlot> = Vec::new();
                let mut has_merge_slot = false;
                let mut has_seq_merge = false;
                let mut list_alias_bp = None;
                for raw_field in fields.listed() {
                    let key_value = raw_field.key();
                    let is_merge = is_spec_merge_key(&raw_field.key_cursor, &key_value);
                    if is_merge {
                        let vc = raw_field.value_cursor;
                        let raw_val = vc.value();
                        let is_seq = matches!(raw_val, YamlValue::Sequence(_));
                        let alias_seq_bp = match raw_val {
                            YamlValue::Alias {
                                target: Some(t), ..
                            } => matches!(vc.resolve_alias_chain(), Some(YamlValue::Sequence(_)))
                                .then_some(t.bp_pos),
                            _ => None,
                        };
                        let srcs: Vec<YamlCursor<'a, W>> = if spec_mode {
                            spec_merge_sources(raw_field.value_cursor)
                                .into_iter()
                                .flatten()
                                .collect()
                        } else if alias_seq_bp.is_some() {
                            let mut s: Vec<_> = traversal_sources(raw_field.value_cursor).collect();
                            s.reverse();
                            s
                        } else {
                            let mut s: Vec<_> = merge_sources_tagged(raw_field.value_cursor)
                                .into_iter()
                                .map(|(src, _)| src)
                                .collect();
                            s.reverse();
                            s
                        };
                        if srcs.is_empty() && alias_seq_bp.is_none() {
                            raw_slots.push(PendingSlot::Own("<<".into()));
                        } else {
                            has_merge_slot = true;
                            has_seq_merge |= is_seq;
                            list_alias_bp = list_alias_bp.or(alias_seq_bp);
                            let pending_srcs = srcs
                                .into_iter()
                                .map(|src| PendingSource {
                                    bp_pos: src.bp_pos,
                                    keys: source_key_order(src, spec_mode, spec_resolved),
                                })
                                .collect();
                            raw_slots.push(PendingSlot::Merge(pending_srcs));
                        }
                    } else {
                        let (name, is_fallback) = key_value.key_string_kind();
                        if !is_fallback {
                            raw_slots.push(PendingSlot::Own(name.into_owned()));
                        }
                    }
                }
                // Only a key listed before a `<<` can be overridden, and only in yq's own reading.
                let may_override = has_merge_slot
                    && !spec_mode
                    && raw_slots
                        .iter()
                        .skip_while(|slot| matches!(slot, PendingSlot::Merge(_)))
                        .any(|slot| matches!(slot, PendingSlot::Merge(_)));
                let layout_at = pending_mappings.len();
                if has_merge_slot {
                    pending_mappings.push(PendingMapping {
                        mapping: path.clone(),
                        slots: raw_slots,
                        is_sequence: has_seq_merge,
                        list_alias_bp,
                        overridden: Vec::new(),
                    });
                }

                // The rendering reads each key from another source than the iteration does only
                // where a `<<` lists several, so it is built for those mappings alone.
                let mut rendered: Option<BTreeMap<String, usize>> = None;
                let mut sources: Option<Vec<YamlCursor<'a, W>>> = None;
                for field in fields.clone() {
                    let value = field.value_cursor();
                    path.push(step(&field));
                    let merged = value
                        .document_parent()
                        .is_none_or(|parent| parent.bp_pos != cursor.bp_pos);
                    if merged {
                        // A key spelled by a fallback (a complex key) names no member.
                        let (_, fallback) = field.key().key_string_kind();
                        if !fallback {
                            let render = rendered.get_or_insert_with(|| {
                                fields
                                    .rendered()
                                    .map(|f| {
                                        (f.key().key_string().into_owned(), f.value_cursor().bp_pos)
                                    })
                                    .collect()
                            });
                            let name = field.key().key_string();
                            let sources = sources.get_or_insert_with(|| {
                                fields
                                    .listed()
                                    .filter(|f| is_spec_merge_key(&f.key_cursor, &f.key()))
                                    .flat_map(|f| {
                                        if spec_mode {
                                            spec_merge_sources(f.value_cursor())
                                                .into_iter()
                                                .flatten()
                                                .collect()
                                        } else {
                                            let ms = merge_sources(f.value_cursor());
                                            if ms.is_empty() {
                                                traversal_sources(f.value_cursor()).collect()
                                            } else {
                                                ms
                                            }
                                        }
                                    })
                                    .collect()
                            });
                            // One listing per source, however many keys and mappings ask (#8769).
                            let holders = sources
                                .iter()
                                .filter_map(|source| {
                                    by_name
                                        .entry(source.bp_pos)
                                        .or_insert_with(|| source_values_by_name(source))
                                        .get(&*name)
                                        .copied()
                                })
                                .collect();
                            pending.push(Pending {
                                member: path.clone(),
                                write_node: value.bp_pos,
                                render_node: render.get(&*name).copied(),
                                holders,
                            });
                        }
                    } else {
                        homes.entry(value.bp_pos).or_insert_with(|| path.clone());
                        walk(
                            value,
                            path,
                            homes,
                            pending,
                            pending_mappings,
                            by_name,
                            spec_mode,
                            spec_resolved,
                        );
                    }
                    path.pop();
                }
                if let Some(rendered) = rendered.filter(|_| may_override) {
                    pending_mappings[layout_at].overridden = overridden_members(&fields, &rendered);
                }
            }
            YamlValue::Sequence(elements) => {
                let mut idx = 0i64;
                let mut rest = elements;
                while let Some((element, next)) = rest.uncons_resolved_cursor() {
                    path.push(OwnedValue::Int(idx));
                    homes.entry(element.bp_pos).or_insert_with(|| path.clone());
                    walk(
                        element,
                        path,
                        homes,
                        pending,
                        pending_mappings,
                        by_name,
                        spec_mode,
                        spec_resolved,
                    );
                    path.pop();
                    idx += 1;
                    rest = next;
                }
            }
            _ => {}
        }
    }

    if !cursor.index.may_have_merge_keys(cursor.text) {
        return (Vec::new(), Vec::new());
    }
    let spec_mode = merge_anchor_to_spec();
    let mut homes = BTreeMap::new();
    let mut pending = Vec::new();
    let mut pending_mappings = Vec::new();
    homes.insert(cursor.bp_pos, Vec::new());
    let mut by_name = BTreeMap::new();
    let mut spec_resolved = BTreeMap::new();
    walk(
        cursor,
        &mut Vec::new(),
        &mut homes,
        &mut pending,
        &mut pending_mappings,
        &mut by_name,
        spec_mode,
        &mut spec_resolved,
    );
    let members = pending
        .into_iter()
        .filter_map(|p| {
            let write_home = homes.get(&p.write_node)?.clone();
            // The rendering lists every key the iteration does, so the first holder is found; the
            // write home stands in for the one source that is not a node of its own, and for a
            // member read through an alias to a list, which the rendering does not expand (#9361).
            let render_home = p
                .render_node
                .and_then(|node| homes.get(&node))
                .unwrap_or(&write_home)
                .clone();
            // The other sources holding the key, in the order they would show through if the
            // first lost it. A source that is not a node of its own (written in place) has no home.
            let fallbacks = p
                .holders
                .iter()
                .filter(|node| Some(**node) != p.render_node)
                .filter_map(|node| homes.get(node).cloned())
                .collect();
            Some(crate::jq::MergedMember {
                member: p.member,
                write_home,
                render_home,
                fallbacks,
            })
        })
        .collect();
    let mappings = pending_mappings
        .into_iter()
        .map(|pm| crate::jq::MergedMapping {
            mapping: pm.mapping,
            slots: pm
                .slots
                .into_iter()
                .map(|slot| match slot {
                    PendingSlot::Own(k) => crate::jq::MergedSlot::Own(k),
                    PendingSlot::Merge(srcs) => crate::jq::MergedSlot::Merge(
                        srcs.into_iter()
                            .map(|src| {
                                let path = homes.get(&src.bp_pos).cloned();
                                crate::jq::MergedSource {
                                    inline: path.is_none(),
                                    path,
                                    keys: src.keys,
                                }
                            })
                            .collect(),
                    ),
                })
                .collect(),
            spec_mode,
            is_sequence: pm.is_sequence,
            list_alias: pm.list_alias_bp.and_then(|bp| homes.get(&bp).cloned()),
            overridden: pm.overridden,
        })
        .collect();
    (members, mappings)
}

// ============================================================================
// YamlField: A single key-value pair
// ============================================================================

/// A single field in a YAML mapping.
#[derive(Debug)]
pub struct YamlField<'a, W = Vec<u64>> {
    key_cursor: YamlCursor<'a, W>,
    value_cursor: YamlCursor<'a, W>,
}

impl<W> Clone for YamlField<'_, W> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<W> Copy for YamlField<'_, W> {}

/// Whether a mapping field's key is the one `name` addresses. A decoded string key
/// matches its text. A non-scalar key (a sequence or mapping) is spelled `""` -- the
/// string yq collapses it to when it renders JSON -- so `.[""]` reaches its entry
/// (#2822); a scalar that is not a string never matches.
#[inline]
fn field_key_is_named<W: AsRef<[u64]>>(key: &YamlValue<'_, W>, name: &str) -> bool {
    field_key_address(key).is_some_and(|k| k == name)
}

/// The name that addresses a mapping field's key, which [`field_key_is_named`] compares: `None`
/// for a key no name reaches.
#[inline]
fn field_key_address<'k, W: AsRef<[u64]>>(key: &'k YamlValue<'_, W>) -> Option<Cow<'k, str>> {
    match key {
        YamlValue::String(key) => match key.as_str() {
            Ok(k) => Some(k),
            // A JSON key with invalid UTF-8 is addressed by its substituted text (#4536).
            Err(_) => json_key_with_replacement_chars(key).map(Cow::Owned),
        },
        YamlValue::Mapping(_) | YamlValue::Sequence(_) => Some(Cow::Borrowed("")),
        _ => None,
    }
}

/// For each name that addresses a key of the mapping `source`, the position of the value of the
/// last key that does: what `field_key_is_named` finds, for every name at once (#8769).
fn source_values_by_name<W: AsRef<[u64]>>(source: &YamlCursor<'_, W>) -> BTreeMap<String, usize> {
    let mut names = BTreeMap::new();
    for field in YamlFields::raw(source.first_child()) {
        if let Some(name) = field_key_address(&field.key()) {
            names.insert(name.into_owned(), field.value_cursor().bp_pos);
        }
    }
    names
}

impl<'a, W: AsRef<[u64]>> YamlField<'a, W> {
    /// Get the field key.
    #[inline]
    pub fn key(&self) -> YamlValue<'a, W> {
        self.key_cursor.value()
    }

    /// Get the field value.
    #[inline]
    pub fn value(&self) -> YamlValue<'a, W> {
        self.value_cursor.value()
    }

    /// Get the value cursor directly.
    #[inline]
    pub fn value_cursor(&self) -> YamlCursor<'a, W> {
        self.value_cursor
    }

    /// Get the key cursor directly.
    ///
    /// This allows raw-byte access to the key without decoding through
    /// `YamlValue` first.
    #[inline]
    pub fn key_cursor(&self) -> YamlCursor<'a, W> {
        self.key_cursor
    }
}

// ============================================================================
// YamlElements: Immutable iteration over sequence elements
// ============================================================================

/// Immutable "list" of YAML sequence elements.
#[derive(Debug)]
pub struct YamlElements<'a, W = Vec<u64>> {
    /// Cursor pointing to the current element, or None if exhausted
    element_cursor: Option<YamlCursor<'a, W>>,
}

impl<W> Clone for YamlElements<'_, W> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<W> Copy for YamlElements<'_, W> {}

impl<'a, W: AsRef<[u64]>> YamlElements<'a, W> {
    /// Create a new YamlElements from a sequence cursor.
    pub fn from_sequence_cursor(sequence_cursor: YamlCursor<'a, W>) -> Self {
        Self {
            element_cursor: sequence_cursor.first_child(),
        }
    }

    /// Check if there are no more elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.element_cursor.is_none()
    }

    /// Get the cursor for the first element and the remaining elements.
    ///
    /// This returns the cursor directly, which is useful when you need to
    /// call cursor methods like `to_json()` without going through YamlValue.
    pub fn uncons_cursor(&self) -> Option<(YamlCursor<'a, W>, Self)> {
        let element_cursor = self.element_cursor?;

        let rest = YamlElements {
            element_cursor: element_cursor.next_sibling(),
        };

        // For a block sequence, element_cursor points at the item wrapper node (at the
        // `-`) and the value lives in its first child; unwrap so callers that use the
        // cursor *positionally* — `is_yaml_cursor_container`, which decides block-vs-inline
        // YAML layout — see the content rather than the wrapper. For flow sequences,
        // virtual root sequences, and document containers the element IS the value.
        //
        // Deliberately `starts_inline_seq_entry`, not the wider `starts_seq_entry` that
        // `value()` uses: a bare `-` stays pointed at the wrapper, which is what
        // `corpus_stats`'s bare-dash counting reads. Value decoding is the same either way.
        //
        // A childless wrapper is returned as-is: `value()` decides whether it is an empty
        // sequence item (null) or a plain scalar that merely begins `- ` (#332).
        //
        // `YamlCursor::unwrap_seq_entry` is the same rule for `next_element` to step with (#2784);
        // it is a copy and not a call because a call here cost 21 instructions per element of every
        // sequence walk even with `#[inline]`. `next_element_walks_the_element_and_member_chains_2784`
        // pins the two to the same chain.
        if element_cursor.is_container() {
            Some((element_cursor, rest))
        } else if element_cursor
            .text_position()
            .is_some_and(|text_pos| starts_inline_seq_entry(element_cursor.text, text_pos))
        {
            Some((element_cursor.first_child().unwrap_or(element_cursor), rest))
        } else {
            Some((element_cursor, rest))
        }
    }

    /// Like [`Self::uncons_cursor`], but also resolves a totally bare `-`
    /// item (the one shape `uncons_cursor` deliberately leaves pointed at
    /// its sequence-item wrapper, for `corpus_stats`'s positional counting)
    /// through to its deferred value's own cursor.
    ///
    /// This is the right choice for every caller that goes on to read a
    /// *property* of the item's value — its container-ness, fields/elements,
    /// style, anchor, tag, or comment — rather than the item's own text
    /// position: `stream_yaml_value`'s `Sequence` arm uses this so the
    /// cursor it hands to `is_yaml_cursor_container` and recurses into is
    /// already resolved, letting both stay their cheap, non-resolving form
    /// instead of re-resolving per call — `is_yaml_cursor_container` runs
    /// once per rendered node on this crate's flagship `yq` streaming path,
    /// so paying `resolve_bare_seq_item`'s cost there unconditionally (most
    /// nodes are mapping fields, never wrappers in the first place) measured
    /// as a ~2x streaming regression on a mapping-heavy corpus; resolving
    /// once here instead, only for cursors that can actually be wrappers,
    /// recovers it (#835).
    #[inline]
    pub fn uncons_resolved_cursor(&self) -> Option<(YamlCursor<'a, W>, Self)> {
        let (cursor, rest) = self.uncons_cursor()?;
        Some((cursor.resolve_bare_seq_item(), rest))
    }

    /// Like [`Self::uncons_cursor`], but never applies its same-line
    /// "inline" heuristic ([`starts_inline_seq_entry`]) — always returns
    /// the element exactly as stored, before any unwrapping.
    ///
    /// `uncons_cursor`'s heuristic only checks the byte immediately after
    /// the `-` (a space or tab), which is true for `- # comment` just as
    /// much as for `- foo` — a trailing comment with nothing else on the
    /// line is not "content on the same line" in the sense that heuristic
    /// means, but it satisfies the check anyway, so `uncons_cursor` already
    /// unwraps past the wrapper for that shape before a caller ever sees
    /// it. A caller that needs the wrapper's own bp itself — to read a
    /// comment captured there when the value is genuinely deferred
    /// (#1079) — needs this instead, then can call
    /// [`YamlCursor::resolve_bare_seq_item`] itself for the resolved
    /// value; that method's own `starts_seq_entry` check (unlike
    /// `starts_inline_seq_entry`) doesn't need to distinguish same-line
    /// from deferred at all — it unwraps whenever the wrapper structurally
    /// has a child, which is the same outcome `uncons_cursor` +
    /// `resolve_bare_seq_item` (i.e. [`Self::uncons_resolved_cursor`])
    /// already produces for every other cursor shape.
    #[inline]
    pub(crate) fn uncons_raw_cursor(&self) -> Option<(YamlCursor<'a, W>, Self)> {
        let element_cursor = self.element_cursor?;
        let rest = YamlElements {
            element_cursor: element_cursor.next_sibling(),
        };
        Some((element_cursor, rest))
    }

    /// Get the first element and the remaining elements.
    pub fn uncons(&self) -> Option<(YamlValue<'a, W>, Self)> {
        // Delegate rather than re-deriving the sequence-item unwrap: this used to be a
        // third open-coded copy of the `- ` test with its own acceptance set (#332).
        let (cursor, rest) = self.uncons_cursor()?;
        Some((cursor.value(), rest))
    }

    /// Get element by index.
    pub fn get(&self, index: usize) -> Option<YamlValue<'a, W>> {
        let mut cursor = self.element_cursor?;
        for _ in 0..index {
            cursor = cursor.next_sibling()?;
        }
        // `value()` performs the sequence-item unwrap itself, so no `- ` test is needed
        // here — this site used to carry one that omitted the whitespace check entirely.
        Some(cursor.value())
    }
}

impl<'a, W: AsRef<[u64]>> Iterator for YamlElements<'a, W> {
    type Item = YamlValue<'a, W>;

    fn next(&mut self) -> Option<Self::Item> {
        let (elem, rest) = self.uncons()?;
        *self = rest;
        Some(elem)
    }
}

// ============================================================================
// YamlString: Lazy string decoding
// ============================================================================

/// Chomping indicator for block scalars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChompingIndicator {
    /// Clip (default): single trailing newline
    Clip,
    /// Strip (`-`): no trailing newlines
    Strip,
    /// Keep (`+`): preserve all trailing newlines
    Keep,
}

/// A YAML string value with different encoding styles.
#[derive(Clone, Debug)]
pub enum YamlString<'a> {
    /// Double-quoted string (escapes need decoding)
    DoubleQuoted {
        text: &'a [u8],
        start: usize,
        /// Set from `YamlIndex::canonicalize_numbers` (`pub(crate)`, so not
        /// linked here) at construction (#996: JSON is a syntactic subset
        /// of YAML's flow grammar, so `-p=json` input still parses as a
        /// double-quoted scalar here). A raw, unescaped `\r`/`\n` byte inside a genuine
        /// YAML double-quoted scalar is a real multi-line-source line
        /// break that YAML 7.3's folding rule must collapse to a space --
        /// but the same byte inside a *JSON* string value is just literal
        /// content the source never intended as a fold candidate at all
        /// (confirmed live against yq v4.53.3: it preserves the byte
        /// losslessly). This flag lets `as_str`'s decode and the M2 JSON
        /// transcoders (`light.rs`'s `transcode_double_quoted_to_json`/
        /// `stream_transcode_double_quoted_to_json`) skip YAML's fold for
        /// exactly this case instead of applying it unconditionally (#3380).
        json_sourced: bool,
    },
    /// Single-quoted string (' needs unescaping)
    SingleQuoted { text: &'a [u8], start: usize },
    /// Unquoted (plain) string - may span multiple lines
    Unquoted {
        text: &'a [u8],
        start: usize,
        end: usize,
        /// Base indentation level for detecting continuation lines
        base_indent: usize,
        /// Set from `YamlIndex::canonicalize_numbers` at construction, as
        /// [`YamlString::DoubleQuoted`]'s is: this text is JSON, which this
        /// crate parses with the YAML grammar. It decides how a plain
        /// scalar resolves where yq's two decoders differ -- `-0` is a float
        /// in a YAML document and the integer zero in JSON (#3445); see
        /// [`YamlString::resolve_plain_scalar`].
        json_sourced: bool,
        /// Set from `YamlIndex::yq_numbers` at construction: the text is a document
        /// `succinctly yq` reads, whose numbers take go-yaml's spellings too (#8594).
        yq_numbers: bool,
    },
    /// Block literal scalar (`|`): preserves newlines
    BlockLiteral {
        text: &'a [u8],
        indicator_pos: usize,
        chomping: ChompingIndicator,
        /// Explicit indentation indicator (1-9), or None for auto-detect
        explicit_indent: Option<u8>,
        /// Whether the scalar holds NEL, LS or PS, which end a line to go-yaml as `\n` does (#6369)
        unicode: bool,
    },
    /// Block folded scalar (`>`): folds newlines to spaces
    BlockFolded {
        text: &'a [u8],
        indicator_pos: usize,
        chomping: ChompingIndicator,
        /// Explicit indentation indicator (1-9), or None for auto-detect
        explicit_indent: Option<u8>,
        /// Whether the scalar holds NEL, LS or PS, which end a line to go-yaml as `\n` does (#6369)
        unicode: bool,
    },
}

impl<'a> YamlString<'a> {
    /// Returns true if this is an unquoted (plain) scalar.
    /// Unquoted scalars like `null`, `~`, or empty values should be treated
    /// as YAML null, while quoted or block scalars should remain strings.
    pub fn is_unquoted(&self) -> bool {
        matches!(self, YamlString::Unquoted { .. })
    }

    /// Resolve this plain scalar's text (`str_val`, from [`Self::as_str`])
    /// per the YAML 1.2 core schema, as yq's decoder for this scalar's source
    /// would (#3445).
    ///
    /// [`resolve_plain`] alone reads `-0` as the integer zero, which is what
    /// yq's JSON decoder does. Its YAML decoder (go-yaml) resolves exactly
    /// `-0` as a float that keeps its sign, so a YAML document's `-0` goes
    /// through [`resolve_plain_sourced`] with this scalar's own source flag.
    #[inline]
    pub fn resolve_plain_scalar(&self, str_val: &str) -> ResolvedScalar {
        match self {
            YamlString::Unquoted {
                json_sourced: false,
                yq_numbers: true,
                ..
            } => resolve_plain_yq(str_val),
            YamlString::Unquoted { json_sourced, .. } => {
                resolve_plain_sourced(str_val, *json_sourced)
            }
            _ => resolve_plain_sourced(str_val, false),
        }
    }

    /// Get the raw bytes of the string (including quotes if applicable).
    pub fn raw_bytes(&self) -> &'a [u8] {
        match self {
            YamlString::DoubleQuoted { text, start, .. } => {
                let end = Self::find_double_quote_end(text, *start);
                &text[*start..end]
            }
            YamlString::SingleQuoted { text, start } => {
                let end = Self::find_single_quote_end(text, *start);
                &text[*start..end]
            }
            YamlString::Unquoted {
                text, start, end, ..
            } => &text[*start..*end],
            YamlString::BlockLiteral {
                text,
                indicator_pos,
                chomping,
                explicit_indent,
                unicode,
            }
            | YamlString::BlockFolded {
                text,
                indicator_pos,
                chomping,
                explicit_indent,
                unicode,
            } => {
                let (_, content_end) = Self::find_block_content_range(
                    text,
                    *indicator_pos,
                    *chomping,
                    *explicit_indent,
                    *unicode,
                );
                &text[*indicator_pos..content_end]
            }
        }
    }

    /// Whether this source single-quoted scalar may hold a line feed: its source spans a line, the
    /// only way a `\n` gets into one (an empty line; a single break folds to a space, #6058). A lone
    /// CR breaks a line too.
    #[must_use]
    pub(crate) fn may_hold_line_feed(&self) -> bool {
        matches!(self, Self::SingleQuoted { .. })
            && self.raw_bytes().iter().any(|&b| matches!(b, b'\n' | b'\r'))
    }

    /// Whether this source scalar may hold U+2028 or U+2029, by a scan of its source bytes for the
    /// lead byte `0xE2` (a single- or un-quoted scalar has no escape that spells either, so the
    /// bytes are all there is; every other style is `false`). A cheap filter ahead of a decode
    /// that would otherwise run for every flow item (#4865). The scan covers the scalar's own
    /// span, never the whole document buffer `text` it sits in: a scan to the end of `text`
    /// made `sort_by` over N block records O(N^2) (#4939).
    #[must_use]
    pub(crate) fn may_hold_unicode_line_separator(&self) -> bool {
        match self {
            Self::SingleQuoted { .. } | Self::Unquoted { .. } => self.raw_bytes().contains(&0xE2),
            _ => false,
        }
    }

    /// Decode the string value.
    ///
    /// Returns a `Cow::Borrowed` for strings without escapes,
    /// or a `Cow::Owned` for strings that need escape decoding.
    pub fn as_str(&self) -> Result<Cow<'a, str>, YamlStringError> {
        match self {
            YamlString::DoubleQuoted {
                text,
                start,
                json_sourced,
            } => {
                let end = Self::find_double_quote_end(text, *start);
                let bytes = &text[*start + 1..end - 1]; // Strip quotes
                                                        // Need decoding if contains escapes or newlines (multiline folding)
                if double_quoted_is_verbatim(bytes, *json_sourced) {
                    let s =
                        core::str::from_utf8(bytes).map_err(|_| YamlStringError::InvalidUtf8)?;
                    Ok(Cow::Borrowed(s))
                } else {
                    decode_double_quoted(bytes, *json_sourced).map(Cow::Owned)
                }
            }
            YamlString::SingleQuoted { text, start } => {
                let end = Self::find_single_quote_end(text, *start);
                let bytes = &text[*start + 1..end - 1]; // Strip quotes
                                                        // Need decoding if contains escaped quotes or newlines (multiline folding)
                if single_quoted_is_verbatim(bytes) {
                    let s =
                        core::str::from_utf8(bytes).map_err(|_| YamlStringError::InvalidUtf8)?;
                    Ok(Cow::Borrowed(s))
                } else {
                    decode_single_quoted(bytes).map(Cow::Owned)
                }
            }
            YamlString::Unquoted {
                text,
                start,
                end,
                base_indent,
                ..
            } => {
                let bytes = &text[*start..*end];
                // Need folding if contains newlines (multiline plain scalar)
                if plain_is_verbatim(bytes) {
                    let s =
                        core::str::from_utf8(bytes).map_err(|_| YamlStringError::InvalidUtf8)?;
                    Ok(Cow::Borrowed(s))
                } else {
                    decode_plain_scalar(bytes, *base_indent).map(Cow::Owned)
                }
            }
            YamlString::BlockLiteral {
                text,
                indicator_pos,
                chomping,
                explicit_indent,
                unicode,
            } => decode_block_literal(text, *indicator_pos, *chomping, *explicit_indent, *unicode),
            YamlString::BlockFolded {
                text,
                indicator_pos,
                chomping,
                explicit_indent,
                unicode,
            } => decode_block_folded(text, *indicator_pos, *chomping, *explicit_indent, *unicode),
        }
    }

    fn find_double_quote_end(text: &[u8], start: usize) -> usize {
        let mut i = start + 1;
        while i < text.len() {
            match text[i] {
                b'"' => return i + 1,
                b'\\' => i += 2,
                _ => i += 1,
            }
        }
        text.len()
    }

    fn find_single_quote_end(text: &[u8], start: usize) -> usize {
        let mut i = start + 1;
        while i < text.len() {
            if text[i] == b'\'' {
                if i + 1 < text.len() && text[i + 1] == b'\'' {
                    i += 2;
                } else {
                    return i + 1;
                }
            } else {
                i += 1;
            }
        }
        text.len()
    }

    /// How far a block scalar's content lines are indented, or `None` when the
    /// block has no content lines at all.
    ///
    /// `content_start` is the first byte after the indicator line's break.
    ///
    /// `None` covers two shapes that have to be treated alike: nothing but empty
    /// lines from here to EOF, and a first line no more indented than the block's
    /// own key — a sibling, a dedented item, or a comment — which ends the block
    /// before it starts. Either way everything inside the block is `l-empty`,
    /// whose leading whitespace is indentation and not content.
    ///
    /// One definition on purpose. [`Self::find_block_content_range`] uses it to
    /// decide where the content ends and the decoders use it to decide what to
    /// strip; while those were separate copies they disagreed, because the
    /// decoders' copy dropped the `> base_indent` test and so stripped nothing
    /// from a block that a comment line had ended (#344).
    fn block_content_indent(
        text: &[u8],
        indicator_pos: usize,
        content_start: usize,
        explicit_indent: Option<u8>,
    ) -> Option<usize> {
        // The base indent is the mapping key's (for `key: |`) or the line's.
        // For `- key: |`, the key is at indent 2 (after `- `), not 0.
        // A header on a line of its own (`-` / `  >` / `  text`, #4259) is measured against
        // the block that owns it, which can be no less indented than the header itself.
        let base_indent = Self::own_line_header_parent_indent(text, indicator_pos)
            .unwrap_or_else(|| Self::compute_key_indent(text, indicator_pos));

        // Explicit indentation: content is at base_indent + N spaces.
        if let Some(indent) = explicit_indent {
            return Some(base_indent + indent as usize);
        }

        // Auto-detect from the first non-empty line.
        // The indent is the widest of the leading blank lines and the first content line, as
        // go-yaml has it and `Parser::detect_block_content_indent` does (#6381, #6393).
        // go-yaml never gives a block scalar an indent of 0, so on a document-start line (`--- |`)
        // a first line at column 0 ends the scalar there, as the parser has it: a `#` line is a
        // comment and `--- |` / `#c` is `""`, and the parser refuses other text below a later
        // document's marker (#8239).
        // Comments followed by indented text keep the zero indent they had: yq refuses that text
        // below a later document's `--- |`, but under `--front-matter` the first comment joins the
        // header line (#6276) and the text is the scalar's, so neither reading is taken here.
        match Self::detect_block_indent(text, content_start) {
            Some((indent, widest_blank))
                if indent > base_indent
                    || (indent == 0
                        && Self::is_document_start_line(text, indicator_pos)
                        && Self::column0_comments_lead_to_indented_line(text, content_start)) =>
            {
                Some(indent.max(widest_blank))
            }
            _ => None,
        }
    }

    /// Find content range for a block scalar.
    /// Returns (content_start, content_end). `unicode` is the scalar's own flag (#6369): it reads
    /// NEL, LS and PS as line breaks, as go-yaml does; every other scalar is read as before.
    fn find_block_content_range(
        text: &[u8],
        indicator_pos: usize,
        chomping: ChompingIndicator,
        explicit_indent: Option<u8>,
        unicode: bool,
    ) -> (usize, usize) {
        let (start, end) = if unicode {
            Self::find_block_content_range_impl::<true>(
                text,
                indicator_pos,
                chomping,
                explicit_indent,
            )
        } else {
            Self::find_block_content_range_impl::<false>(
                text,
                indicator_pos,
                chomping,
                explicit_indent,
            )
        };
        (start, end)
    }

    /// The range of a block scalar's content. `UNICODE` reads NEL, LS and PS as line breaks too
    /// (#6369); without it this is the `\n`-and-`\r` reader every scalar without those breaks gets.
    fn find_block_content_range_impl<const UNICODE: bool>(
        text: &[u8],
        indicator_pos: usize,
        chomping: ChompingIndicator,
        explicit_indent: Option<u8>,
    ) -> (usize, usize) {
        // The width of the break at `pos` in this reading, or 0.
        #[inline(always)]
        fn break_at<const UNICODE: bool>(text: &[u8], pos: usize) -> usize {
            if UNICODE {
                any_break_len(text, pos)
            } else {
                line_break_len(text, pos)
            }
        }
        // Skip indicator and modifiers to find the end of the indicator line
        let mut pos = indicator_pos + 1;
        if UNICODE {
            // The header line ends at NEL, LS and PS too (#6820): `a: |<NEL>  x` has its text next.
            while pos < text.len() && any_break_len(text, pos) == 0 {
                pos += 1;
            }
        } else {
            while pos < text.len() && !is_line_break(text[pos]) {
                pos += 1;
            }
        }
        if pos >= text.len() {
            return (pos, pos); // Empty block scalar
        }
        pos += break_at::<UNICODE>(text, pos); // Skip the line break

        let content_start = pos;

        let content_indent =
            match Self::block_content_indent(text, indicator_pos, content_start, explicit_indent) {
                Some(indent) => indent,
                None => {
                    // Content is not more indented than the indicator line, so the block has
                    // no content lines. All that can remain is `l-keep-empty(n)` — a run of
                    // empty lines that only keep chomping preserves (YAML 1.2 §8.1.1.2).
                    // The break that ended the indicator line is *not* one of them: it
                    // belongs to the header's `s-b-comment`, so a block with no empty lines
                    // is `""`, not `"\n"` (#344).
                    if chomping == ChompingIndicator::Keep {
                        // Find all trailing newlines/empty lines from content_start
                        let mut end = content_start;
                        while end < text.len() {
                            // Count spaces
                            let mut spaces = 0;
                            while end + spaces < text.len() && text[end + spaces] == b' ' {
                                spaces += 1;
                            }
                            // Spaces running to EOF are not an `l-empty`: that production
                            // ends in `b-as-line-feed`, and there is no break here to feed.
                            if end + spaces >= text.len() {
                                break;
                            }
                            let break_len = break_at::<UNICODE>(text, end + spaces);
                            if break_len == 0 {
                                // Non-empty line at same or lower indent = end of block
                                break;
                            }
                            end += spaces + break_len;
                        }
                        // `end == content_start` means zero empty lines, which under keep
                        // is `""`. Reaching back past `content_start` to borrow the
                        // indicator line's own terminator would fabricate a break the
                        // scalar never had (#344).
                        return (content_start, end);
                    }
                    return (content_start, content_start);
                }
            };

        // Find end of block scalar content
        let mut last_content_end = pos;
        let mut has_content = false;

        while pos < text.len() {
            let line_start = pos;

            // Count spaces at start of line
            let mut line_indent = 0;
            while pos < text.len() && text[pos] == b' ' {
                line_indent += 1;
                pos += 1;
            }

            // Check what's on this line
            if pos >= text.len() {
                // EOF after spaces - if indent >= content_indent, these spaces are content
                // (a line with only spaces that ends at EOF)
                if line_indent >= content_indent {
                    // The spaces themselves are content (after stripping indent)
                    // pos is at EOF, last_content_end should be set to include this line
                    last_content_end = pos;
                    has_content = true;
                }
                break;
            }

            let break_len = break_at::<UNICODE>(text, pos);
            if break_len > 0 {
                // A line of spaces past the indent has the extra spaces as its text (go-yaml eats
                // spaces only up to the indent column): content, not an empty line (#6393).
                if line_indent > content_indent {
                    last_content_end = pos;
                    has_content = true;
                }
                // Empty line - include in content area
                pos += break_len;
            } else {
                // A dedent ends the block, and so does a `---` or `...` marker at column 0, which
                // can only be read as content of a zero-indented scalar on a `--- |` line: go-yaml
                // ends every scalar at a marker, so `--- |` / `...` is `""` and the document ends
                // there (#8230).
                if line_indent < content_indent
                    || (line_indent == 0
                        && matches!(text.get(pos..pos + 3), Some(b"---" | b"..."))
                        && crate::yaml::is_seq_indicator_next_at(text, pos + 3))
                {
                    pos = line_start;
                    break;
                }

                // Content line - skip to end
                if UNICODE {
                    while pos < text.len() && any_break_len(text, pos) == 0 {
                        pos += 1;
                    }
                } else {
                    while pos < text.len() && !is_line_break(text[pos]) {
                        pos += 1;
                    }
                }
                last_content_end = pos;
                has_content = true;

                pos += break_at::<UNICODE>(text, pos);
            }
        }

        // Apply chomping
        let content_end = match chomping {
            ChompingIndicator::Strip => last_content_end,
            ChompingIndicator::Clip => {
                // Clip: Include exactly one trailing newline if there was content
                if has_content {
                    // Include one newline after last content
                    last_content_end + break_at::<UNICODE>(text, last_content_end)
                } else {
                    last_content_end
                }
            }
            ChompingIndicator::Keep => pos, // Include all trailing newlines
        };

        (content_start, content_end)
    }

    /// The indent of the block that owns a block scalar whose header is the first thing on
    /// its line (`a:` / `  >` / `  text`, `-` / `  |` / `  text`, #4259; 0 for the document's
    /// root node, #5075), or `None` when something else comes first on the line (`key: |`,
    /// `- |`, `--- |`) and [`Self::compute_key_indent`] applies.
    ///
    /// YAML measures the content against that parent, not against the header's own line, so
    /// `a:` / `  >` / `  text` has content at the header's indent. The parent is read off the
    /// nearest earlier line that is neither blank nor a comment via
    /// [`crate::yaml::parser::block_line_owner_indent`]: the key's column, or the innermost
    /// `-`, `?`, or `:` marker's column (#6490, #8798).
    fn own_line_header_parent_indent(text: &[u8], indicator_pos: usize) -> Option<usize> {
        let mut line_start = indicator_pos;
        while line_start > 0 && !is_line_break(text[line_start - 1]) {
            line_start -= 1;
        }
        // Node properties (`&x`, `!!str`) may precede the header on its line (#4271); anything
        // else (`key: |`, `- |`) is the same-line form.
        if !crate::yaml::parser::only_node_properties(&text[line_start..indicator_pos]) {
            return None;
        }
        let mut end = line_start;
        while end > 0 {
            // `end` is the start of a line: the one before it ends at the break that precedes.
            let mut prev_end = end - 1;
            if prev_end > 0 && text[prev_end] == b'\n' && text[prev_end - 1] == b'\r' {
                prev_end -= 1;
            }
            let mut prev_start = prev_end;
            while prev_start > 0 && !is_line_break(text[prev_start - 1]) {
                prev_start -= 1;
            }
            let line = &text[prev_start..prev_end];
            // A `--- ` ahead of a `-` or `?` marker is stripped by yq's header slurp, so
            // columns on that line are measured from after the marker (#6996, #8822).
            let line = &line[crate::yaml::parser::leading_marker_offset(line)..];
            let indent = line.iter().take_while(|&&b| b == b' ').count();
            let rest = &line[indent..];
            end = prev_start;
            if rest.is_empty() || rest[0] == b'#' {
                continue;
            }
            // A line of node properties alone belongs to the value below it (#4271).
            if crate::yaml::parser::only_node_properties(rest) {
                continue;
            }
            // A `---` that is indented is a document marker in the head of a yq stream (#6859), and the
            // node below it is the document's root, as for a `---` at column 0.
            if indent > 0
                && rest.starts_with(b"---")
                && rest[3..].iter().all(|&b| b == b' ' || b == b'\t')
            {
                return Some(0);
            }
            return Some(crate::yaml::parser::block_line_owner_indent(indent, rest));
        }
        // Nothing above the header but blank lines, comments and node properties: it is the
        // document's root node, whose parent is the document itself. Its content needs only to
        // be indented more than column 0, wherever the header sits (#5075).
        Some(0)
    }

    /// Compute the column of the block structure owning a same-line block scalar header:
    /// a mapping key's column (`key: |`, `-  key: |`, `: key: |`), an explicit `?` or `:`
    /// marker's column (`-  ? |`, `: ? |`, `: |`), or the innermost sequence dash's column
    /// (`- |`, `-  -  |`, `: - |`) (#7114, #7130, #8786, #8798).
    fn compute_key_indent(text: &[u8], indicator_pos: usize) -> usize {
        // Find start of line
        let mut line_start = indicator_pos;
        while line_start > 0 && !is_line_break(text[line_start - 1]) {
            line_start -= 1;
        }

        // A `--- ` ahead of a `-` or `?` marker is not counted, as the parser does not (#6996, #8822).
        line_start += crate::yaml::parser::marker_line_offset(text, indicator_pos);

        // Skip leading spaces
        let mut pos = line_start;
        while pos < indicator_pos && text[pos] == b' ' {
            pos += 1;
        }

        let line_indent = pos - line_start;
        let before = text.get(pos..indicator_pos).unwrap_or_default();
        crate::yaml::parser::block_line_owner_indent(line_indent, before)
    }

    /// Check if the block-scalar header at `pos` is the document's own node: on a line that begins
    /// with a `---` marker, with nothing between the marker and the header but node properties
    /// (`--- >`, `--- !!str |`, `--- &a >`). YAML allows such a scalar a zero indent; go-yaml does
    /// not, so its column-0 text is refused (`Parser::refuse_column0_text_below_marker_header`,
    /// #8239).
    ///
    /// A marker is `---` followed by white space, a line break or the end of the text, as
    /// `Parser::marker_prefix` has it. A key that merely starts with `---` (`----: >`, `---a: >`)
    /// is no marker: reading it as one lets the empty scalar's content sit at column 0 and swallows
    /// the entries below it (#6976). A header that follows a key, a `- ` or a flow key on the marker
    /// line (`--- x: >`, `--- - >`, `--- [a]: >`) belongs to that node, not to the document, and
    /// is no better off (#6978).
    pub(crate) fn is_document_start_line(text: &[u8], pos: usize) -> bool {
        // Find start of line
        let mut line_start = pos;
        while line_start > 0
            && !is_line_break(text[line_start - 1])
            && !super::block_unicode::ends_with_unicode_break(text, line_start)
        {
            line_start -= 1;
        }

        // Check if line starts with "---" (optionally preceded by spaces)
        let mut check_pos = line_start;
        while check_pos < text.len() && text[check_pos] == b' ' {
            check_pos += 1;
        }

        // Check for "---", then for what ends a marker: the module's one terminator set, which the
        // parser's `marker_prefix` is pinned to as well.
        let after_marker = check_pos + 3;
        let between = text.get(after_marker..pos).unwrap_or_default();
        text.get(check_pos..after_marker) == Some(b"---")
            && crate::yaml::is_seq_indicator_next_at(text, after_marker)
            && crate::yaml::parser::only_node_properties(between)
            // `only_node_properties` sets a trailing ` #` comment aside; a header after one is
            // inside the comment, not a header.
            && !between
                .windows(2)
                .any(|pair| matches!(pair[0], b' ' | b'\t') && pair[1] == b'#')
    }

    /// Detect content indentation from first non-empty line.
    /// Returns None if no content lines found, Some((first content line's indent, the widest blank
    /// line before it)) otherwise: go-yaml's indent is the larger of the two (#6381).
    /// Note: indent can be 0 for content at column 0.
    fn detect_block_indent(text: &[u8], start: usize) -> Option<(usize, usize)> {
        let mut pos = start;
        // The widest blank line before the first content line.
        let mut widest_blank = 0;

        loop {
            if pos >= text.len() {
                return None;
            }

            // Count spaces
            let mut indent = 0;
            while pos < text.len() && text[pos] == b' ' {
                indent += 1;
                pos += 1;
            }

            if pos >= text.len() {
                return None;
            }

            match text[pos] {
                b'\n' | b'\r' => {
                    widest_blank = widest_blank.max(indent);
                    pos += line_break_len(text, pos);
                }
                // NEL, LS and PS end an empty line as `\n` does (#6369).
                0xC2 | 0xE2 if unicode_break_len(text, pos) > 0 => {
                    widest_blank = widest_blank.max(indent);
                    pos += unicode_break_len(text, pos);
                }
                // Note: '#' is NOT treated as a comment here because this function
                // is used for block scalar content detection, where '#' is content.
                _ => {
                    return Some((indent, widest_blank));
                }
            }
        }
    }

    /// Whether the first line from `pos` that is neither blank nor a `#` comment is indented
    /// (#8239). `pos` starts a line whose text sits at column 0. The parser skips column-0 comments
    /// under a document's root block scalar (`Parser::detect_block_content_indent`) and takes the
    /// next line as the content; an indented `#` line there is a comment to go-yaml, whose scalar
    /// ended at the first comment (`--- >` / `#c` / ` #c` is `""`).
    fn column0_comments_lead_to_indented_line(text: &[u8], mut pos: usize) -> bool {
        loop {
            let indent = text[pos..].iter().take_while(|&&b| b == b' ').count();
            pos += indent;
            let Some(&first) = text.get(pos) else {
                return false;
            };
            let blank = any_break_len(text, pos);
            if blank > 0 {
                pos += blank;
            } else if first == b'#' {
                while pos < text.len() && any_break_len(text, pos) == 0 {
                    pos += 1;
                }
            } else {
                return indent > 0;
            }
        }
    }
}

/// Errors that can occur during string decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YamlStringError {
    /// Invalid UTF-8 in string
    InvalidUtf8,
    /// Invalid escape sequence
    InvalidEscape,
}

impl YamlStringError {
    /// The human-readable reason, as a `&'static str`.
    ///
    /// Split out of [`Display`](core::fmt::Display) (which now defers to it)
    /// for the same reason as [`JsonError::message`](crate::json::light::JsonError::message):
    /// one definition shared with the formatter instead of the same strings
    /// restated at an allocation-free call site.
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidUtf8 => "invalid UTF-8 in string",
            Self::InvalidEscape => "invalid escape sequence",
        }
    }
}

impl core::fmt::Display for YamlStringError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message())
    }
}

/// Decode a double-quoted YAML string, handling escapes and line folding.
///
/// Line folding rules for double-quoted strings:
/// - A single line break becomes a space (unless escaped with \)
/// - Multiple consecutive line breaks: first becomes space, rest become \n
/// - Leading whitespace on continuation lines is trimmed
/// - `\` at end of line escapes the line break entirely (no space added)
///
/// `json_sourced` (#3380): a raw, unescaped `\r`/`\n` byte is a genuine
/// multi-line-source line break in real YAML, so folding it per the rules
/// above is correct there -- but the same byte inside a *JSON* string value
/// is just literal content the source never intended as a fold candidate
/// (JSON strings are always one physical line; the byte only reaches here
/// because `-p=json` input is parsed by this same YAML-flow-grammar reader,
/// #996). Confirmed live against yq v4.53.3: it preserves the byte
/// losslessly rather than folding it. When set, a raw `\r`/`\n` is pushed
/// as one literal character instead, matching every other raw control byte
/// this function already preserves verbatim (tab, U+00A0, ...).
fn decode_double_quoted(bytes: &[u8], json_sourced: bool) -> Result<String, YamlStringError> {
    let mut result = String::with_capacity(bytes.len());
    // A JSON-sourced scalar never folds (#3380), so U+0085/U+2028/U+2029 in one are content.
    let unicode = !json_sourced && holds_unicode_scalar_break(bytes);
    let mut i = 0;
    // Whether the text just before `i` is an escaped line break and the blanks after it: go-yaml
    // is then at the start of a line, so a literal break that follows is kept, not folded (#6067).
    let mut after_escaped_break = false;

    while i < bytes.len() {
        let carried = core::mem::take(&mut after_escaped_break);
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() {
                    return Err(YamlStringError::InvalidEscape);
                }
                i += 1;
                match bytes[i] {
                    b'\n' | b'\r' => {
                        // Escaped line break - skip it entirely (no space added),
                        // CRLF included. Also skip leading whitespace on next line.
                        i += line_break_len(bytes, i);
                        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                            i += 1;
                        }
                        after_escaped_break = true;
                        continue; // Don't increment i again at end of loop
                    }
                    0xC2 | 0xE2 if scalar_break(bytes, i, unicode).is_some() => {
                        // An escaped U+0085/U+2028/U+2029 continues the line the same way (#4913).
                        i += scalar_break(bytes, i, unicode).map_or(0, |b| b.width);
                        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                            i += 1;
                        }
                        after_escaped_break = true;
                        continue;
                    }
                    b'x' => {
                        let (c, last) =
                            decode_yaml_x_escape(bytes, i).ok_or(YamlStringError::InvalidEscape)?;
                        result.push(c);
                        i = last;
                    }
                    b'u' => {
                        // \uNNNN - 4 hex digits
                        let (c, last) = decode_u_escape(bytes, i, json_sourced)?;
                        result.push(c);
                        i = last;
                    }
                    b'U' => {
                        let (c, last) = decode_yaml_big_u_escape(bytes, i)
                            .ok_or(YamlStringError::InvalidEscape)?;
                        result.push(c);
                        i = last;
                    }
                    b => {
                        let c = decode_yaml_fixed_escape(b, json_sourced)
                            .ok_or(YamlStringError::InvalidEscape)?;
                        result.push(c);
                    }
                }
                i += 1;
            }
            b if is_line_break(b) && json_sourced => {
                // #3380: literal content, not a fold candidate -- see this
                // function's own doc comment.
                result.push(b as char);
                i += 1;
            }
            _ if scalar_break(bytes, i, unicode).is_some() => {
                // Line folding: handle newlines
                let run = if carried {
                    FoldRun::AfterEscapedBreak
                } else {
                    FoldRun::Ordinary
                };
                i = fold_quoted_line_break(bytes, i, unicode, run, &mut result);
            }
            _ => {
                // Regular content - copy until we hit escape or newline
                let start = i;
                while i < bytes.len()
                    && bytes[i] != b'\\'
                    && scalar_break(bytes, i, unicode).is_none()
                {
                    i += 1;
                }
                // Trailing literal whitespace folds away before a literal
                // line break; escaped whitespace was pushed by the escape
                // arms and is never trimmed. Never trimmed when
                // `json_sourced`: there is no fold ahead to trim for (#3380).
                let mut end = i;
                if !json_sourced && scalar_break(bytes, i, unicode).is_some() {
                    while end > start && matches!(bytes[end - 1], b' ' | b'\t') {
                        end -= 1;
                    }
                }
                let chunk = core::str::from_utf8(&bytes[start..end])
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
                result.push_str(chunk);
            }
        }
    }

    Ok(result)
}

/// Decode the `\uNNNN` escape whose `u` is at `bytes[at]`, returning the
/// character and the index of the last byte the escape consumed (the caller
/// steps past it). The one definition behind the three double-quoted decoders
/// ([`decode_double_quoted`], [`transcode_double_quoted_to_json`] and the
/// streaming one), which each used to carry their own copy.
///
/// `json_sourced` (#3589): a JSON string spells a character outside the BMP as
/// a surrogate pair, which YAML's grammar has no escape for. yq reads JSON with
/// Go's `encoding/json`, so a JSON-sourced scalar decodes the way that does
/// ([`json_surrogate_escape`]); a YAML document's lone surrogate stays the
/// error go-yaml raises.
#[inline]
fn decode_u_escape(
    bytes: &[u8],
    at: usize,
    json_sourced: bool,
) -> Result<(char, usize), YamlStringError> {
    if !json_sourced {
        return decode_yaml_u_escape_strict(bytes, at).ok_or(YamlStringError::InvalidEscape);
    }
    let rest = bytes.get(at + 1..).ok_or(YamlStringError::InvalidEscape)?;
    if rest.len() < 4 {
        return Err(YamlStringError::InvalidEscape);
    }
    let codepoint = parse_yaml_hex(&rest[..4]).ok_or(YamlStringError::InvalidEscape)?;
    let last = at + 4;
    if (0xD800..=0xDFFF).contains(&codepoint) {
        let (c, consumed) = json_surrogate_escape(codepoint, &bytes[last + 1..]);
        return Ok((c, last + consumed));
    }
    let c = char::from_u32(codepoint).ok_or(YamlStringError::InvalidEscape)?;
    Ok((c, last))
}

/// A JSON `\uXXXX` escape that is a UTF-16 surrogate, decoded as Go's
/// `encoding/json` does (#3589): a high half (`first` in `D800..=DBFF`)
/// followed *immediately* by an escaped low half (`DC00..=DFFF`) is one
/// character outside the BMP; every other surrogate, a lone half or a high
/// half followed by anything else, is U+FFFD, and the text after it decodes
/// normally.
///
/// `first` is the escape just read; `rest` is the text after it. Returns the
/// character and how many bytes of `rest` it consumed (the six of the second
/// escape for a pair, none otherwise).
///
/// The pair arithmetic is also in `json::light`'s `decode_escapes` and `jq::eval`'s
/// `parse_json_string_value`, which are other readers with their own policy for a
/// lone surrogate (an error, where Go's, and so this one, is U+FFFD).
fn json_surrogate_escape(first: u32, rest: &[u8]) -> (char, usize) {
    let low = match rest {
        [b'\\', b'u', hex @ ..] if first < 0xDC00 && hex.len() >= 4 => {
            parse_yaml_hex(&hex[..4]).filter(|low| (0xDC00..=0xDFFF).contains(low))
        }
        _ => None,
    };
    match low {
        Some(low) => (
            char::from_u32(0x1_0000 + ((first - 0xD800) << 10) + (low - 0xDC00))
                .unwrap_or('\u{FFFD}'),
            6,
        ),
        None => ('\u{FFFD}', 0),
    }
}

/// A line break inside a quoted or flow scalar, as go-yaml's scanner reads one (#4913).
///
/// `\n`, a lone `\r` and `\r\n` are one break; so is U+0085 (`C2 85`), which go-yaml normalises to
/// `\n` and folds like one. U+2028 and U+2029 (`E2 80 A8`/`E2 80 A9`) are breaks to the scanner
/// too, but it keeps them in the value (`separator`): the blanks beside one are trimmed as beside
/// any break, and it is never folded to a space.
#[derive(Clone, Copy)]
struct ScalarBreak {
    /// Width in bytes.
    width: usize,
    /// U+2028/U+2029, which stay in the decoded value.
    separator: bool,
}

/// The line break at `bytes[i]`, if any. `unicode` is whether U+0085/U+2028/U+2029 count, which
/// the decoders settle once per scalar with [`holds_unicode_scalar_break`] so that a scalar
/// without one pays a single predictable branch here.
#[inline]
fn scalar_break(bytes: &[u8], i: usize, unicode: bool) -> Option<ScalarBreak> {
    match *bytes.get(i)? {
        b'\n' => Some(ScalarBreak {
            width: 1,
            separator: false,
        }),
        b'\r' => Some(ScalarBreak {
            width: if bytes.get(i + 1) == Some(&b'\n') {
                2
            } else {
                1
            },
            separator: false,
        }),
        0xC2 if unicode && bytes.get(i + 1) == Some(&0x85) => Some(ScalarBreak {
            width: 2,
            separator: false,
        }),
        0xE2 if unicode
            && bytes.get(i + 1) == Some(&0x80)
            && matches!(bytes.get(i + 2), Some(0xA8 | 0xA9)) =>
        {
            Some(ScalarBreak {
                width: 3,
                separator: true,
            })
        }
        _ => None,
    }
}

impl ScalarBreak {
    /// What this break, the one at `bytes[i]`, leaves in a decoded value once it is not the first
    /// of its run: `\n` for the ASCII spellings and U+0085, itself for U+2028/U+2029.
    #[inline]
    fn kept(self, bytes: &[u8], i: usize) -> char {
        if self.separator {
            separator_char(bytes, i)
        } else {
            '\n'
        }
    }
}

/// The character of the U+2028/U+2029 whose bytes start at `bytes[i]`.
#[inline]
fn separator_char(bytes: &[u8], i: usize) -> char {
    if bytes[i + 2] == 0xA8 {
        '\u{2028}'
    } else {
        '\u{2029}'
    }
}

/// Whether `bytes` holds U+0085, U+2028 or U+2029 (#4913): the one test every decoder and every
/// "does this body need decoding" gate asks, so that they cannot disagree.
///
/// The lead bytes `0xC2` and `0xE2` are tried first with `contains` (a `memchr`), which a body
/// without either pays and nothing more; a hit is then confirmed against the whole sequence, since
/// both lead bytes are common (`©`, `…`, `—`, `€`). The hot gates reach this only for a body with a
/// non-ASCII byte ([`body_is_verbatim`]).
#[inline]
fn holds_unicode_scalar_break(bytes: &[u8]) -> bool {
    if !bytes.contains(&0xC2) && !bytes.contains(&0xE2) {
        return false;
    }
    let mut i = 0;
    while i + 1 < bytes.len() {
        if matches!(bytes[i], 0xC2 | 0xE2) && scalar_break(bytes, i, true).is_some() {
            return true;
        }
        i += 1;
    }
    false
}

/// Whether a double-quoted body has a line break after an escaped one (`z\⏎⏎ x`), with only blanks
/// between them. go-yaml keeps every break of such a run (the escaped break leaves it at the start
/// of a line, so the first break after it is not folded to a space), where an ordinary run drops
/// the first and keeps the rest (#6067).
fn holds_break_after_escaped_break(bytes: &[u8]) -> bool {
    // An escaped break and a break after it: two breaks, and a body with a backslash and no
    // ASCII line break holds at most Unicode ones, which `holds_unicode_scalar_break` has already
    // sent to the decoder. Most escape-only scalars (`\"`, `\n`, `\t`) stop at these two probes.
    if !bytes.contains(&b'\\') || !(bytes.contains(&b'\n') || bytes.contains(&b'\r')) {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            i += 1;
            continue;
        }
        i += 1;
        // `bytes[i]` is what the backslash escapes; only a break there is an escaped break.
        let Some(escaped) = scalar_break(bytes, i, true) else {
            i += 1;
            continue;
        };
        i += escaped.width;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if scalar_break(bytes, i, true).is_some() {
            return true;
        }
    }
    false
}

/// Whether the double-quoted transcoders must hand a body to [`decode_double_quoted`]: it holds a
/// kind of break they do not fold ([`holds_unicode_scalar_break`], #4913) or a break after an
/// escaped one ([`holds_break_after_escaped_break`], #6067). One definition for both callers.
fn double_quoted_needs_decoder(bytes: &[u8]) -> bool {
    holds_unicode_scalar_break(bytes) || holds_break_after_escaped_break(bytes)
}

const SWAR_LOW: u64 = 0x0101_0101_0101_0101;
const SWAR_HIGH: u64 = 0x8080_8080_8080_8080;

/// The high bit of each byte of `w` that is zero, and nothing else when none is (exact as a
/// yes/no: the classic `haszero`).
#[inline(always)]
fn zero_bytes(w: u64) -> u64 {
    w.wrapping_sub(SWAR_LOW) & !w & SWAR_HIGH
}

/// Whether a quoted or plain body is its own text, in one pass (#4913): it holds neither
/// `special` (the quote or backslash that needs unescaping), nor a line break to fold (`\n`,
/// `\r`, and when `unicode` U+0085/U+2028/U+2029).
///
/// This is the gate of every reader of a scalar, run for every scalar of a document, so it is one
/// pass eight bytes at a time that also notes whether any byte is non-ASCII; only a body that
/// has one pays for [`holds_unicode_scalar_break`]. The gate used to be three `contains` passes
/// (`special`, `\n`, `\r`), and five once the lead bytes of the three characters were added,
/// which timed +5% (up to +11%) on all 12 rows of an interleaved A/B on both a 7950X and an M4 Pro
/// (#4913); this one pass is faster than the original three on both.
#[inline]
fn body_is_verbatim(bytes: &[u8], special: u8, unicode: bool) -> bool {
    let special_word = SWAR_LOW * u64::from(special);
    let lf_word = SWAR_LOW * u64::from(b'\n');
    let cr_word = SWAR_LOW * u64::from(b'\r');
    // Whether a word holds one of the three bytes, as the bits of its non-ASCII bytes too.
    let load = |chunk: &[u8]| {
        let mut word = [0u8; 8];
        word.copy_from_slice(chunk);
        u64::from_ne_bytes(word)
    };
    let hit =
        |w: u64| zero_bytes(w ^ special_word) | zero_bytes(w ^ lf_word) | zero_bytes(w ^ cr_word);
    let mut non_ascii = 0u64;
    if bytes.len() >= 8 {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let w = load(chunk);
            if hit(w) != 0 {
                return false;
            }
            non_ascii |= w & SWAR_HIGH;
        }
        if !chunks.remainder().is_empty() {
            // The last eight bytes again, overlapping the last chunk: it re-tests a few bytes
            // rather than looping over the 1-7 that are left.
            let w = load(&bytes[bytes.len() - 8..]);
            if hit(w) != 0 {
                return false;
            }
            non_ascii |= w & SWAR_HIGH;
        }
    } else {
        for &b in bytes {
            if b == special || b == b'\n' || b == b'\r' {
                return false;
            }
            non_ascii |= u64::from(b & 0x80);
        }
    }
    !(unicode && non_ascii != 0 && holds_unicode_scalar_break(bytes))
}

/// Whether a single-quoted body is its own text: no `''` pair to unescape and no line break to
/// fold. The gate of every single-quoted reader, one definition so that they agree (#4913).
#[inline]
fn single_quoted_is_verbatim(bytes: &[u8]) -> bool {
    body_is_verbatim(bytes, b'\'', true)
}

/// Whether a double-quoted body is its own text: no escape and no line break to fold. A
/// JSON-sourced scalar never folds, so U+0085/U+2028/U+2029 in one are content (#3380, #4913).
#[inline]
fn double_quoted_is_verbatim(bytes: &[u8], json_sourced: bool) -> bool {
    body_is_verbatim(bytes, b'\\', !json_sourced)
}

/// Whether a plain body is its own text: no line break to fold (#4913).
#[inline]
fn plain_is_verbatim(bytes: &[u8]) -> bool {
    body_is_verbatim(bytes, b'\n', true)
}

/// Decode a single-quoted YAML string, handling '' escapes and line folding.
///
/// Line folding rules for single-quoted strings:
/// - A single line break becomes a space
/// - Multiple consecutive line breaks: first becomes space, rest become \n
/// - Leading whitespace on continuation lines is trimmed
/// - U+0085 folds like `\n`; U+2028/U+2029 are kept (see [`ScalarBreak`])
fn decode_single_quoted(bytes: &[u8]) -> Result<String, YamlStringError> {
    let mut result = String::with_capacity(bytes.len());
    let unicode = holds_unicode_scalar_break(bytes);
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'\'' if i + 1 < bytes.len() && bytes[i + 1] == b'\'' => {
                // '' -> '
                result.push('\'');
                i += 2;
            }
            _ if scalar_break(bytes, i, unicode).is_some() => {
                // Line folding
                i = fold_quoted_line_break(bytes, i, unicode, FoldRun::Ordinary, &mut result);
            }
            _ => {
                // Regular content
                let start = i;
                while i < bytes.len()
                    && scalar_break(bytes, i, unicode).is_none()
                    && !(bytes[i] == b'\'' && i + 1 < bytes.len() && bytes[i + 1] == b'\'')
                {
                    i += 1;
                }
                // Trailing literal whitespace folds away before a literal
                // line break
                let mut end = i;
                if scalar_break(bytes, i, unicode).is_some() {
                    while end > start && matches!(bytes[end - 1], b' ' | b'\t') {
                        end -= 1;
                    }
                }
                let chunk = core::str::from_utf8(&bytes[start..end])
                    .map_err(|_| YamlStringError::InvalidUtf8)?;
                result.push_str(chunk);
            }
        }
    }

    Ok(result)
}

/// Where a run of line breaks in a quoted scalar starts: after content, or right after an escaped
/// line break (`\⏎`), where go-yaml is already at the start of a line (#6067).
#[derive(Clone, Copy, PartialEq, Eq)]
enum FoldRun {
    Ordinary,
    AfterEscapedBreak,
}

/// Handle line folding for quoted strings.
/// Returns the new position after processing the line break(s).
///
/// go-yaml's rule, which the YAML spec's 7.3 folding is the ASCII case of: the blanks and breaks
/// between two pieces of content are one run, whose blanks are all dropped.
/// - With no more breaks after the first, a first break that is not U+2028/U+2029 is a space.
/// - With more, a first break that is not U+2028/U+2029 is dropped and each of the others stays
///   (`\n` for the ASCII spellings and U+0085, the character itself for U+2028/U+2029).
/// - A first break that is U+2028/U+2029 stays, with the others after it.
/// - `FoldRun::AfterEscapedBreak` (#6067): the run follows a double-quoted scalar's escaped line break,
///   which leaves go-yaml at the start of a line, so it keeps *every* break, the first included:
///   one is a `\n` and not a space, and two are two.
///
/// Trailing literal whitespace before the break is trimmed by the callers;
/// escaped whitespace already in `result` is content and must not be
/// trimmed here.
fn fold_quoted_line_break(
    bytes: &[u8],
    mut i: usize,
    unicode: bool,
    run: FoldRun,
    result: &mut String,
) -> usize {
    let Some(first) = scalar_break(bytes, i, unicode) else {
        return i;
    };
    let first_at = i;
    i += first.width;

    // The breaks after the first, as they stay in the value.
    let mut kept = String::new();
    loop {
        // Skip whitespace at start of line
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        match scalar_break(bytes, i, unicode) {
            Some(b) => {
                kept.push(b.kept(bytes, i));
                i += b.width;
            }
            None => break,
        }
    }

    if first.separator {
        result.push(separator_char(bytes, first_at));
        result.push_str(&kept);
    } else if run == FoldRun::AfterEscapedBreak {
        result.push(first.kept(bytes, first_at));
        result.push_str(&kept);
    } else if kept.is_empty() {
        // Single line break -> space
        result.push(' ');
    } else {
        result.push_str(&kept);
    }

    i
}

/// Decode a plain (unquoted) scalar with line folding.
///
/// Rules for plain scalars:
/// - Continuation lines must be more indented than base_indent
/// - Single line breaks between non-empty lines become spaces (folding)
/// - Empty lines (only whitespace) become literal newlines
/// - Leading whitespace on continuation lines is stripped (up to a reasonable amount)
/// - Trailing whitespace on each line is stripped
/// - U+0085 folds like `\n`; U+2028/U+2029 are kept (see [`ScalarBreak`]). Only a flow
///   collection's plain scalar can hold one: in block context go-yaml ends the line there
fn decode_plain_scalar(bytes: &[u8], base_indent: usize) -> Result<String, YamlStringError> {
    let mut result = String::with_capacity(bytes.len());
    let unicode = holds_unicode_scalar_break(bytes);
    let mut i = 0;

    while i < bytes.len() {
        if scalar_break(bytes, i, unicode).is_some() {
            // Line folding
            i = fold_plain_line_break(bytes, i, base_indent, unicode, &mut result);
        } else {
            // Regular content - read until end of line
            let start = i;
            while i < bytes.len() && scalar_break(bytes, i, unicode).is_none() {
                i += 1;
            }
            // Trim trailing whitespace
            let mut end = i;
            while end > start && matches!(bytes[end - 1], b' ' | b'\t') {
                end -= 1;
            }
            let chunk = core::str::from_utf8(&bytes[start..end])
                .map_err(|_| YamlStringError::InvalidUtf8)?;
            result.push_str(chunk);
        }
    }

    Ok(result)
}

/// Handle line folding for plain scalars.
/// Returns the new position after processing the line break(s).
///
/// Rules:
/// - Skip the line break
/// - Count consecutive empty lines (they become \n)
/// - Skip every blank in front of a continuation line's text (indentation, and tabs and spaces
///   after a tab: go-yaml drops them all, #6209)
/// - Add a space for the line break (or \n for each empty line)
/// - A U+2028/U+2029 is kept, and as the first break it is not folded (see
///   [`fold_quoted_line_break`])
fn fold_plain_line_break(
    bytes: &[u8],
    mut i: usize,
    base_indent: usize,
    unicode: bool,
    result: &mut String,
) -> usize {
    let Some(first) = scalar_break(bytes, i, unicode) else {
        return i;
    };
    let first_at = i;
    // Skip the first line break
    i += first.width;

    // The breaks after the first, as they stay in the value (an empty line is a `\n`).
    let mut kept = String::new();
    loop {
        // Skip leading whitespace (spaces for indentation)
        let line_start = i;
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        let line_indent = i - line_start;

        // Check if this is an empty line
        if let Some(b) = scalar_break(bytes, i, unicode) {
            kept.push(b.kept(bytes, i));
            i += b.width;
        } else if i >= bytes.len() {
            // End of content
            break;
        } else if bytes[i] == b'\t' {
            // Tab after spaces - check if the rest of line is whitespace
            // If so, this is an empty line for folding purposes
            let mut check = i;
            while check < bytes.len() && matches!(bytes[check], b'\t' | b' ') {
                check += 1;
            }
            if let Some(b) = scalar_break(bytes, check, unicode).or_else(|| {
                // The end of the content is an empty line too.
                (check >= bytes.len()).then_some(ScalarBreak {
                    width: 0,
                    separator: false,
                })
            }) {
                // Line is all whitespace - treat as empty line
                kept.push(b.kept(bytes, check));
                i = check + b.width;
                // Continue looking for more empty lines
            } else {
                // Tab followed by content: every blank in front of it is skipped, spaces after
                // the tab too (#6209). go-yaml drops all the blanks of a continuation line.
                while i < bytes.len() && matches!(bytes[i], b'\t' | b' ') {
                    i += 1;
                }
                break;
            }
        } else {
            // Non-empty line with content
            // For plain scalars, we've already included all continuation lines
            // in the bytes range, so we just need to strip the indentation
            // The content indent must be > base_indent for this to be a continuation
            if line_indent > base_indent {
                // Valid continuation - position is after the indentation
                break;
            }
            // This shouldn't happen if the scalar's end (`bp_to_text_end`) was
            // computed correctly, but handle it gracefully
            break;
        }
    }

    // Output the folded content
    if first.separator {
        result.push(separator_char(bytes, first_at));
        result.push_str(&kept);
    } else if kept.is_empty() {
        // Single line break -> space
        if !result.is_empty() {
            result.push(' ');
        }
    } else {
        // Empty lines -> newlines
        result.push_str(&kept);
    }

    i
}

/// The indent the decoders use when [`YamlString::block_content_indent`] returns
/// `None`: strip every line's leading run of spaces, however long.
///
/// Both decoders consume this through `line_indent.min(indent)` and a
/// `line_indent > indent` test, so `usize::MAX` reads as "all of it" and "never
/// more-indented" respectively — which is only the right answer because `None`
/// means the range is nothing but `l-empty` lines, whose leading whitespace is
/// indentation rather than content. That invariant is established over in
/// `find_block_content_range`, a call away, so assert it here rather than trust
/// it: were the `None` branch ever to start yielding real content, the bug would
/// be silently stripped text instead of a failing test.
fn strip_whole_indent_run(content: &[u8]) -> usize {
    debug_assert!(
        content
            .iter()
            .all(|&b| b == b' ' || b == b'\n' || b == b'\r'),
        "block_content_indent returned None over non-blank block scalar content"
    );
    usize::MAX
}

/// Decode a literal block scalar (preserves newlines).
fn decode_block_literal(
    text: &[u8],
    indicator_pos: usize,
    chomping: ChompingIndicator,
    explicit_indent: Option<u8>,
    unicode: bool,
) -> Result<Cow<'_, str>, YamlStringError> {
    let (content_start, content_end) = YamlString::find_block_content_range(
        text,
        indicator_pos,
        chomping,
        explicit_indent,
        unicode,
    );

    if content_start >= content_end {
        // No content lines and no empty lines. There is nothing for keep chomping to
        // keep either: `l-keep-empty(n)` covers the block's own empty lines, not the
        // break that ended the indicator line (YAML 1.2 §8.1.1.2, #344).
        return Ok(Cow::Borrowed(""));
    }

    // A scalar that holds NEL, LS or PS is read as go-yaml reads it (#6369).
    if unicode {
        // No content line at all (`None`): every space is indentation, and the lines are the empty
        // ones `|+` keeps, each as its own break.
        let indent =
            YamlString::block_content_indent(text, indicator_pos, content_start, explicit_indent)
                .unwrap_or(usize::MAX);
        return decode_block_unicode(text, content_start, indent, chomping, false).map(Cow::Owned);
    }

    let content = &text[content_start..content_end];

    // No content lines means the range is all `l-empty`, whose leading spaces are
    // indentation rather than content — strip each line's run whole. Otherwise
    // `|+` over `   \n` yields `"   \n"` where YAML 1.2 and `yq` give `"\n"`
    // (yaml-test-suite JEF9/01).
    let indent =
        YamlString::block_content_indent(text, indicator_pos, content_start, explicit_indent)
            .unwrap_or_else(|| strip_whole_indent_run(content));
    if indent == 0 && !content.contains(&b'\r') {
        // No indentation to strip and no line breaks to normalize - borrow as is.
        // Content holding a `\r` must go through the loop below, which rewrites
        // every break form to `\n` as YAML 1.2 §5.4 requires; borrowing it would
        // emit the raw CRs instead (#324).
        let s = core::str::from_utf8(content).map_err(|_| YamlStringError::InvalidUtf8)?;
        return Ok(Cow::Borrowed(s));
    }

    // Build result by stripping indent from each line
    let mut result = String::with_capacity(content.len());
    let mut pos = 0;

    while pos < content.len() {
        // Count and skip indentation
        let mut line_indent = 0;
        while pos + line_indent < content.len() && content[pos + line_indent] == b' ' {
            line_indent += 1;
        }

        // Strip the common indent (up to `indent` spaces)
        let skip = line_indent.min(indent);
        pos += skip;

        // Find end of line
        let line_start = pos;
        while pos < content.len() && !is_line_break(content[pos]) {
            pos += 1;
        }

        // Append line content
        let line = core::str::from_utf8(&content[line_start..pos])
            .map_err(|_| YamlStringError::InvalidUtf8)?;
        result.push_str(line);

        // Handle line ending. Every break form is rewritten to a single `\n`,
        // as YAML 1.2 §5.4 requires of the presented content.
        let break_len = line_break_len(content, pos);
        pos += break_len;
        if break_len > 0 {
            result.push('\n');
        }
    }

    // Apply chomping at the end
    match chomping {
        ChompingIndicator::Strip => {
            while result.ends_with('\n') {
                result.pop();
            }
        }
        ChompingIndicator::Clip => {
            // Clip: at most one trailing newline. Never *add* one (#4959): the loop above
            // wrote a `\n` for every break the text has, so a result not ending in `\n` is an
            // unterminated final line, which clip leaves alone (`|` over `  x` with no final
            // break is `"x"` in yq, as `>` is below).
            while result.ends_with("\n\n") {
                result.pop();
            }
        }
        ChompingIndicator::Keep => {
            // Keep all trailing newlines as-is
        }
    }

    Ok(Cow::Owned(result))
}

/// Decode a folded block scalar, applying YAML 1.2 §8.1.3 line folding.
///
/// Only *some* breaks fold. Between two content lines separated by `k` blank
/// lines:
///
/// | | `k == 0` | `k > 0` |
/// |---------------------------|----------|---------------------|
/// | neither line more-indented | `" "`   | `"\n"` × `k`        |
/// | either line more-indented  | `"\n"`  | `"\n"` × (`1 + k`)  |
///
/// That is: the break *preceding* a run of blank lines is folded away and each
/// blank line contributes the newline (`b-l-trimmed`), so N blank lines give N
/// newlines — not N+1 (#329). A more-indented line on either side suppresses
/// folding, so its break survives *in addition to* the blank lines
/// (`b-l-spaced`). Blank lines before the first content line contribute one
/// newline each.
///
/// After the last content line comes `b-chomped-last` (one newline) plus one
/// newline per trailing blank line; the chomping match at the end trims that
/// tail to strip/clip/keep. Every newline in that tail must correspond to a
/// break that is actually present in the text: a block scalar whose last line
/// runs to EOF without a break has no `b-chomped-last` to keep, and `yq` agrees
/// (`>+` over `  x` with no final newline is `"x"`, not `"x\n"`).
fn decode_block_folded(
    text: &[u8],
    indicator_pos: usize,
    chomping: ChompingIndicator,
    explicit_indent: Option<u8>,
    unicode: bool,
) -> Result<Cow<'_, str>, YamlStringError> {
    let (content_start, content_end) = YamlString::find_block_content_range(
        text,
        indicator_pos,
        chomping,
        explicit_indent,
        unicode,
    );

    if content_start >= content_end {
        // See `decode_block_literal`: an empty range is `""` under every chomping,
        // keep included (#344).
        return Ok(Cow::Borrowed(""));
    }

    // See `decode_block_literal` (#6369).
    if unicode {
        // No content line at all (`None`): every space is indentation, and the lines are the empty
        // ones `|+` keeps, each as its own break.
        let indent =
            YamlString::block_content_indent(text, indicator_pos, content_start, explicit_indent)
                .unwrap_or(usize::MAX);
        return decode_block_unicode(text, content_start, indent, chomping, true).map(Cow::Owned);
    }

    let content = &text[content_start..content_end];

    // See `decode_block_literal`: `None` means every line here is `l-empty`, so
    // strip its leading whitespace whole.
    let indent =
        YamlString::block_content_indent(text, indicator_pos, content_start, explicit_indent)
            .unwrap_or_else(|| strip_whole_indent_run(content));

    // Build result by folding newlines
    let mut result = String::with_capacity(content.len());
    let mut pos = 0;
    // Blank lines seen since the last content line. Counted rather than emitted
    // eagerly: how many newlines they are worth depends on the line that
    // follows them, which has not been read yet.
    let mut pending_empty = 0usize;
    let mut prev_was_more_indented = false;
    let mut first_line = true;
    // Did the most recent content line end with a break? False when the block
    // runs to EOF unterminated, in which case there is no `b-chomped-last`.
    let mut last_line_had_break = false;

    while pos < content.len() {
        // Count indentation
        let mut line_indent = 0;
        while pos + line_indent < content.len() && content[pos + line_indent] == b' ' {
            line_indent += 1;
        }

        // Check if this is a blank line. A line of spaces past the indent is not one: the extra
        // spaces are its text, and it is a more-indented line (#6393).
        let is_blank = (pos + line_indent >= content.len()
            || is_line_break(content[pos + line_indent]))
            && line_indent <= indent;

        if is_blank {
            // Count it only if its break is really there — trailing whitespace
            // running to EOF is not a line. The next content line decides what
            // the count is worth. `prev_was_more_indented` deliberately
            // survives a blank run: it is what distinguishes 1+k newlines
            // from k.
            pos += line_indent;
            let break_len = line_break_len(content, pos);
            pos += break_len;
            if break_len > 0 {
                pending_empty += 1;
            }
        } else {
            // Strip the common indent
            let skip = line_indent.min(indent);
            pos += skip;

            // Check if more indented (relative to content indent)
            // A line is "more indented" if it has extra spaces OR starts with a tab
            // Per YAML spec 8.1.3: "Lines starting with white space characters (more-indented lines) are not folded."
            let is_more_indented =
                line_indent > indent || (pos < content.len() && content[pos] == b'\t');

            // Find end of line
            let line_start = pos;
            while pos < content.len() && !is_line_break(content[pos]) {
                pos += 1;
            }

            // Join to what came before (see the table on this fn)
            if first_line {
                // Leading blank lines: one newline each, no join character
                for _ in 0..pending_empty {
                    result.push('\n');
                }
            } else if pending_empty > 0 {
                // The break before the blank run only survives when folding is
                // suppressed by a more-indented line on either side
                if is_more_indented || prev_was_more_indented {
                    result.push('\n');
                }
                for _ in 0..pending_empty {
                    result.push('\n');
                }
            } else if is_more_indented || prev_was_more_indented {
                result.push('\n');
            } else {
                result.push(' ');
            }
            pending_empty = 0;

            // Append line content
            let line = core::str::from_utf8(&content[line_start..pos])
                .map_err(|_| YamlStringError::InvalidUtf8)?;
            result.push_str(line);

            prev_was_more_indented = is_more_indented;
            first_line = false;

            // Skip line ending, remembering whether there was one
            let break_len = line_break_len(content, pos);
            pos += break_len;
            last_line_had_break = break_len > 0;
        }
    }

    // Emit the tail as keep-chomping would see it: `b-chomped-last` (the break
    // that ends the final content line) plus one newline per trailing blank
    // line. The chomping match below then trims it. Without the first push,
    // `>+` loses the final line break entirely (`>+` over `a\n` yielded `"a"`
    // where yq yields `"a\n"`); without its guard, an unterminated final line
    // gains one it never had (`>+` over `a` — no final break — would yield
    // `"a\n"` where yq yields `"a"`).
    if last_line_had_break {
        result.push('\n');
    }
    for _ in 0..pending_empty {
        result.push('\n');
    }

    // Apply chomping at the end
    match chomping {
        ChompingIndicator::Strip => {
            while result.ends_with('\n') {
                result.pop();
            }
        }
        ChompingIndicator::Clip => {
            // Trim to at most one trailing newline. Never *add* one: the tail
            // above already emitted `b-chomped-last` whenever the text has it,
            // so a result not ending in `\n` here is an unterminated final line
            // that clip must leave alone (`>` over `  x` with no final break is
            // `"x"` in yq, not `"x\n"`).
            while result.ends_with("\n\n") {
                result.pop();
            }
        }
        ChompingIndicator::Keep => {
            // Keep all trailing newlines as-is
        }
    }

    Ok(Cow::Owned(result))
}

// ============================================================================
// YamlNumber: Lazy number parsing
// ============================================================================

/// A YAML number that hasn't been parsed yet.
#[derive(Clone, Copy, Debug)]
pub struct YamlNumber<'a> {
    text: &'a [u8],
    start: usize,
    end: usize,
}

impl<'a> YamlNumber<'a> {
    /// Create a new YamlNumber.
    pub fn new(text: &'a [u8], start: usize, end: usize) -> Self {
        Self { text, start, end }
    }

    /// Get the raw bytes of the number.
    pub fn raw_bytes(&self) -> &'a [u8] {
        &self.text[self.start..self.end]
    }

    /// Parse as i64.
    pub fn as_i64(&self) -> Result<i64, YamlNumberError> {
        let bytes = self.raw_bytes();
        let s = core::str::from_utf8(bytes).map_err(|_| YamlNumberError::InvalidUtf8)?;
        s.parse().map_err(|_| YamlNumberError::InvalidNumber)
    }

    /// Parse as f64.
    pub fn as_f64(&self) -> Result<f64, YamlNumberError> {
        let bytes = self.raw_bytes();
        let s = core::str::from_utf8(bytes).map_err(|_| YamlNumberError::InvalidUtf8)?;
        s.parse().map_err(|_| YamlNumberError::InvalidNumber)
    }
}

/// Errors that can occur during number parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YamlNumberError {
    /// Invalid UTF-8 in number
    InvalidUtf8,
    /// Invalid number format
    InvalidNumber,
}

impl core::fmt::Display for YamlNumberError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in number"),
            Self::InvalidNumber => write!(f, "invalid number format"),
        }
    }
}

// ============================================================================
// Document trait implementations
// ============================================================================

use crate::jq::assert_depth;
use crate::jq::document::{
    document_token_of, DocumentCursor, DocumentElements, DocumentField, DocumentFields,
    DocumentValue, IndentSpec, JsonConvention,
};
use crate::jq::stream::{StreamFailure, StreamResult};
use crate::jq::EvalError;

/// A [`YamlStringError`] as the uncatchable decode failure (#1620) every
/// *materializing* route already raises for the same scalar, so a document
/// with a bad escape gets one answer whether it is streamed or materialized
/// (#1615). The message is `YamlStringError`'s own, matching the wording the
/// non-streaming paths already print.
fn decode_failure(e: YamlStringError) -> StreamFailure {
    StreamFailure::Decode(EvalError::decode_failure(e.message()))
}

/// Caps the number of alias hops `YamlCursor::resolve_alias_chain` will
/// follow (#1191 code review) -- the single place this rule's rationale is
/// stated; other doc comments in this module point back here rather than
/// repeating it.
///
/// On `main` prior to this constant, `as_str()`'s `Alias` arm checked only a
/// single hop (`if let YamlValue::String(s) = t.value() {...} else { None }`)
/// -- correctness-buggy (a 2+-hop alias-to-string silently returned `None`)
/// but not itself a stack-overflow risk, since it never recursed (#1191).
/// Every *other* typed accessor on [`YamlValue`] -- `as_bool`, `as_i64`,
/// `as_f64`, `number_literal`, `as_object`, `as_array`, `type_name`,
/// `is_null` -- resolved an alias chain via genuine self-recursion
/// (`target.and_then(|t| t.value().<accessor>())`, re-entering itself once
/// per hop) and so already carried a real, uncatchable stack-overflow DoS
/// on a syntactically valid, non-cyclic chain of tens of thousands of
/// anchored aliases -- separate from #153's build-time acyclicity check,
/// which only rejects a chain that revisits its own anchor, not one that is
/// merely very long. #1193/PR #1314 fixes all 8 of those, routing each
/// through this same `resolve_alias_chain`, alongside the YAML->JSON
/// streaming writers (`stream_json_value`/`write_json_to`), `tag()`, and
/// the CLI/evaluator's two hand-written materializing walks (since folded
/// onto `eval_generic`'s, #2664) -- five
/// more independently-self-recursive sites #1191's own review didn't
/// cover, each needing the resolved *cursor* rather than just the value
/// (see `YamlCursor::resolve_alias_target_cursor`, this method's
/// cursor-returning sibling). #1191's own first attempt at fixing
/// `as_str()`'s correctness bug copied that same self-recursive shape,
/// which introduced the identical stack-overflow regression into
/// `as_str()` too before review caught it -- `resolve_alias_chain`'s
/// iterative loop is the fix for that regression, not for anything that
/// was ever live on `main` before #1191.
///
/// Unlike this crate's other `MAX_*` depth ceilings
/// ([`eval_generic::MAX_NESTING_DEPTH`](crate::jq::eval_generic::MAX_NESTING_DEPTH),
/// [`value::MAX_VALUE_TREE_DEPTH`](crate::jq::MAX_VALUE_TREE_DEPTH)), this one
/// isn't tuned against a measured stack-overflow boundary --
/// `resolve_alias_chain` is an explicit loop, not recursion, so it costs
/// O(1) stack regardless of chain length. It exists only to bound the CPU
/// time one call can be forced to spend on a pathologically long,
/// adversarially-crafted chain; picked generously (no legitimate document
/// plausibly nears it) rather than against any specific measurement.
///
/// #1374 made `&anchor *alias` (anchoring an alias node) a parse-time
/// rejection, and that shape was the *only* way to construct an alias
/// chain more than one hop deep -- so an index built by `YamlIndex::build`
/// from valid input can no longer reach depth 2, let alone this ceiling.
/// This guard remains purely as defense in depth against a hand-built
/// index that bypasses the parser's own checks -- and is exercised as such:
/// `test_as_str_panics_past_max_alias_chain_depth` and
/// `test_tag_panics_past_max_alias_chain_depth` reach it through
/// `YamlIndex::rewire_alias_target` (test-only), which points an alias at
/// itself to make a one-node unbounded chain.
const MAX_ALIAS_CHAIN_DEPTH: usize = 65_536;

#[cfg(test)]
thread_local! {
    /// Calls to [`YamlCursor::text_position`] on this thread, counted in test
    /// builds only (#2640): the direct observable for "a delimiter check
    /// resolved a position", which does not depend on what `Debug` prints.
    pub(crate) static TEXT_POSITION_CALLS: core::cell::Cell<usize> =
        const { core::cell::Cell::new(0) };
}

impl<W: AsRef<[u64]>> YamlCursor<'_, W> {
    /// A `-` node unwrapped the way [`YamlElements::uncons_cursor`] unwraps it: a block-sequence
    /// item with its content on the `-` line is its first child, anything else is the node
    /// itself.
    /// (A copy of the rule `YamlElements::uncons_cursor` applies inline; see the note there.)
    #[inline]
    fn unwrap_seq_entry(self) -> Self {
        if self.is_container() {
            self
        } else if self
            .text_position()
            .is_some_and(|text_pos| starts_inline_seq_entry(self.text, text_pos))
        {
            self.first_child().unwrap_or(self)
        } else {
            self
        }
    }

    /// The element `DocumentElements::uncons_cursor` hands out for the sibling `self`: unwrapped
    /// from its `-` node, and resolved through a bare `-` whose value is on the next line
    /// ([`YamlElements::uncons_resolved_cursor`]).
    #[inline]
    fn seq_item(self) -> Self {
        self.unwrap_seq_entry().resolve_bare_seq_item()
    }

    /// Whether `self` is the `-` node whose item is `element`: a non-container node that
    /// starts a sequence entry (content on the same line or the next) and whose first child is
    /// `element`.
    #[inline]
    fn is_seq_entry_of(&self, element: &Self) -> bool {
        !self.is_container()
            && self
                .text_position()
                .is_some_and(|text_pos| starts_seq_entry(self.text, text_pos))
            && self
                .first_child()
                .is_some_and(|child| child.bp_pos == element.bp_pos)
    }
}

impl<W: AsRef<[u64]> + Clone> YamlCursor<'_, W> {
    /// yq's head comment of this node as lines (#6772, #4268, #7034): `raw` keeps each line as
    /// written, `#` and all, and leaves out a block yq reads as the first document's header, which
    /// is what yq's properties encoder reads ([`DocumentCursor::head_comment_yq_raw`]); otherwise
    /// each line loses a leading `# `, and a header block is the document's, as the `head_comment`
    /// builtin answers ([`DocumentCursor::head_comment`]).
    fn head_comment_lines(&self, raw: bool) -> Vec<String> {
        // #6772: yq's head comment is the text above the node with its blank lines kept (an interior
        // one, and the ones between the block and a node at column 0), which the raw lines carry as
        // empty entries; and a first document's comment above a leading `---` is one text with the
        // comment under it.
        let header_end = self.header_end();
        let skip_header = raw && header_end > 0 && !self.index.after_bom();
        let raw_ranges = self.index.get_head_comments(self.bp_pos);
        let ranges = if skip_header {
            &raw_ranges[raw_ranges.partition_point(|&(start, _)| (start as usize) < header_end)..]
        } else {
            raw_ranges
        };
        let strip = |line: String| {
            if raw {
                return line;
            }
            match line.strip_prefix("# ") {
                Some(rest) => rest.to_string(),
                None => line,
            }
        };
        let header_lines: Option<Vec<String>> = if raw {
            None
        } else {
            let in_header = header_end > 0
                && (self.is_first_document_content()
                    || matches!(ranges.first(), Some(&(first_start, _)) if (first_start as usize) < header_end));
            // The block belongs to the document: the first key the comment under the marker was
            // indexed on has none of its own (`.a | key | head_comment` is `""` in yq).
            if in_header && header_has_marker(&self.text[..header_end]) {
                if self.is_first_document_content() {
                    header_head_lines(
                        &self.text[..header_end],
                        self.index.synthesized_empty(),
                        true,
                    )
                    .map(|lines| lines.into_iter().map(strip).collect())
                } else {
                    Some(Vec::new())
                }
            } else if in_header && self.is_first_document_content() {
                header_head_lines(
                    &self.text[..header_end],
                    self.index.synthesized_empty(),
                    false,
                )
                .map(|lines| lines.into_iter().map(strip).collect())
            } else {
                None
            }
        };
        let from_header = header_lines.is_some();
        let mut lines: Vec<String> = match header_lines {
            Some(lines) => lines,
            None if skip_header => {
                head_comment_lines_with_blanks(self.text, ranges, self.index.after_bom(), None)
            }
            None => <Self as DocumentCursor>::head_comment_raw(self)
                .into_iter()
                .map(strip)
                .collect(),
        };
        // Where the comment block ends, for the break below.
        let mut block_end = if from_header {
            None
        } else {
            ranges.last().map(|&(_, end)| end as usize)
        };
        // The blank entries after the block stand for blank lines between it and the node. A
        // floated comment (`- # c` before the key, #1079) has other lines there (`!!str`, the next
        // dash), which are not blanks.
        if let (false, Some(&(_, last_end)), Some(pos)) =
            (from_header, ranges.last(), self.text_position())
        {
            let between = self.text.get(last_end as usize..pos).unwrap_or_default();
            if between.iter().any(|b| !b.is_ascii_whitespace()) {
                while lines.last().is_some_and(String::is_empty) {
                    lines.pop();
                }
            }
        }
        // #4268/#8716/#8783: a scalar or flow item's `- # c` comment is part of the item's head
        // comment in yq, after any standalone block (or floated comment) above the dash and
        // before any own-line comments below it, keeping a blank line between `- # c` and what
        // follows below it (`- # d` / `` / `  # h` / `  x` -> `d\n\nh`).
        if let Some((start, end, comment)) = self.dash_comment_of_scalar_item() {
            // After the standalone block above the dash, before the own-line lines below it
            // (`- # c` / `  # f` / `  z` is `c` then `f`): by position in the text.
            let before = ranges
                .iter()
                .filter(|&&(at, _)| (at as usize) < start)
                .count();
            // `lines` holds blank entries between the comment lines, which `before` (a count of
            // comment ranges) does not: the dash comment goes after that many comment lines.
            let mut at = 0;
            let mut seen = 0;
            if before > 0 {
                for (i, line) in lines.iter().enumerate() {
                    if !line.is_empty() {
                        seen += 1;
                        if seen == before {
                            at = i + 1;
                            break;
                        }
                    }
                }
                if seen < before {
                    at = lines.len();
                }
            }
            if let Some(&(after_start, _)) = ranges.get(before) {
                if blank_line_between(self.text, end, after_start as usize) {
                    lines.insert(at, String::new());
                }
            }
            lines.insert(at, strip(comment.to_string()));
            block_end = Some(block_end.map_or(end, |own| own.max(end)));
        }
        if !from_header {
            // #7034: the comment after the bare `-` of the item this node's container is the value
            // of is this first child's head, ahead of its own lines.
            if let Some((dash, dash_end)) = self.dash_comment_of_first_child() {
                // One empty line stands for the blank lines between it and the node's own block,
                // however many there are (`- # d` / `` / `` / `  # c` / `  a: 1` is `d\n\nc`).
                if let Some(&(own_start, _)) = ranges.first() {
                    if blank_lines_between(self.text, dash_end, own_start as usize) > 0 {
                        lines.insert(0, String::new());
                    }
                }
                lines.insert(0, strip(dash.to_string()));
                block_end = Some(block_end.map_or(dash_end, |own| own.max(dash_end)));
            }
            // Not the head of the document node behind a byte-order mark: yq reads the block above the
            // first document there without the blank lines after it (#7084).
            let document_head_after_bom = self.index.after_bom()
                && self.is_first_document_content()
                && block_end.is_some()
                && !text_has_marker_line(
                    &self.text[..self
                        .text_position()
                        .unwrap_or(self.text.len())
                        .min(self.text.len())],
                );
            if !document_head_after_bom
                && block_end.is_some_and(|end| self.head_comment_break_after(end))
                && lines.last().is_some_and(|line| !line.is_empty())
            {
                lines.push(String::new());
            }
        }
        lines
    }
}

impl<'a, W: AsRef<[u64]> + Clone> DocumentCursor for YamlCursor<'a, W> {
    type Value = YamlValue<'a, W>;

    /// The YAML parser validates delimiters while it builds the index, and
    /// this impl overrides none of the delimiter checks, so each is the
    /// `true`-returning default; saying so lets the generic walk skip
    /// resolving the position and decoding the key or value that only a check
    /// would have read (#2640). `yaml_has_no_delimiter_checks_2640` pins the
    /// two staying in step.
    const HAS_DELIMITER_CHECKS: bool = false;

    // Sound because `YamlField::value()` *is* `value_cursor().value()`: the
    // walk hands the child the value it would resolve itself. Any `YamlFields`
    // field built with a value that differs from its cursor's breaks this;
    // `yaml_field_value_is_its_cursors_value_2664` pins it.
    const REUSE_FIELD_VALUE: bool = true;

    /// `YamlElements::uncons_cursor` yields each block-sequence item unwrapped from its `-`
    /// node and `YamlFields::uncons` a direct mapping's key and value as consecutive siblings:
    /// [`next_element`](DocumentCursor::next_element) walks exactly those chains, so a scan for
    /// an element's slot resumes instead of restarting from the first (#2784; JSON since #3702).
    /// A merged mapping lists fewer members than it has children (its `<<` entry is not in the
    /// merged list), and the resumed walk follows the raw chain, so the two can disagree in either
    /// direction: the resume misses a node the list holds (the full scan then decides), and it can
    /// answer a node the list omits, which is only the `<<` value, whose slot is its `<<` key as
    /// in yq (an overridden duplicate is not reachable by any read). `tests/yq_cli/i4103.rs` pins
    /// the answer against yq for an alias, an inline mapping and a sequence of aliases, after a
    /// scan wide enough to be remembered (#4103).
    const RESUMABLE_ELEMENT_SCAN: bool = true;

    /// The element after this one, as `DocumentElements::uncons_cursor` hands it out: the next
    /// sibling, unwrapped from its `-` node and resolved through a deferred bare `-` (a value on
    /// the next line). From a block-sequence item -- the first child of its `-` node, whose
    /// own sibling is the next `-` node -- or from the `-` node itself (a bare `-`), the step is
    /// from that `-` node; anywhere else the element is its own sibling.
    fn next_element(&self) -> Option<Self> {
        let mut wrapper = *self;
        if self.bp_pos > 0 {
            if let Some(before) = self.at_node_id(self.bp_pos - 1) {
                if before.is_seq_entry_of(self) {
                    wrapper = before;
                }
            }
        }
        wrapper.next_sibling().map(YamlCursor::seq_item)
    }

    /// The balanced-parentheses excess at this node's open: a rank lookup. A block-sequence item
    /// sits under its `-` node, so it is two levels below its sequence, not one; the scan's
    /// "direct child of a remembered parent" test asks [`element_depth`] about the child instead.
    ///
    /// [`element_depth`]: DocumentCursor::element_depth
    #[inline]
    fn tree_depth(&self) -> Option<usize> {
        self.index.bp().depth(self.bp_pos)
    }

    /// [`tree_depth`](DocumentCursor::tree_depth), except for a block-sequence item that is the
    /// first child of its `-` node (which has no other child): the `-` node is the sequence's
    /// direct child, so its depth is the item's (#3846). A node that is not a first child fails on one bit test (the
    /// position before it is not an open); `is_seq_entry_of` is the rule `next_element`
    /// unwraps with.
    #[inline]
    fn element_depth(&self) -> Option<usize> {
        let depth = self.tree_depth()?;
        if self.bp_pos > 0 {
            if let Some(before) = self.at_node_id(self.bp_pos - 1) {
                if before.is_seq_entry_of(self) {
                    return Some(depth - 1);
                }
            }
        }
        Some(depth)
    }

    /// The matching close parenthesis: every descendant's `bp_pos` lies strictly between it and
    /// this node's own.
    #[inline]
    fn subtree_end(&self) -> Option<usize> {
        self.index.bp().find_close(self.bp_pos)
    }

    /// Maximum relative excess over this node's balanced-parentheses range, matching a
    /// `first_child`/`next_sibling` walk (#8345).
    #[inline]
    fn subtree_height(&self, cap: usize) -> Option<usize> {
        self.index.bp().subtree_height_capped(self.bp_pos, cap)
    }

    #[inline]
    fn value(&self) -> Self::Value {
        YamlCursor::value(self)
    }

    #[inline]
    fn first_child(&self) -> Option<Self> {
        YamlCursor::first_child(self)
    }

    #[inline]
    fn next_sibling(&self) -> Option<Self> {
        YamlCursor::next_sibling(self)
    }

    #[inline]
    fn prev_sibling(&self) -> Option<Self> {
        YamlCursor::prev_sibling(self)
    }

    #[inline]
    fn parent(&self) -> Option<Self> {
        YamlCursor::parent(self)
    }

    /// The stream root (`bp_pos == 0`, the virtual sequence of documents) is
    /// not a parent a query can reach: `parent` from a document root emits
    /// nothing, matching real yq (#2421).
    fn document_parent(&self) -> Option<Self> {
        // A document's root has none, and finding the stream's node above it costs a scan back to
        // the stream's start, which grows with the stream (#2427: yq's origin tracking asks this
        // of every document).
        if self.is_document_start() {
            return None;
        }
        let mut parent = YamlCursor::parent(self)?;
        // A block sequence item's BP parent is its `-` wrapper node, which
        // never carries a TY bit and whose `value()` resolves to the item
        // itself -- so a caller asking "which array holds this node" would
        // see a scalar/mapping where it expects the sequence, and `key`,
        // `path`, `parent` would all answer as if the item were the root
        // (#2455). Climb through the wrapper to the sequence that owns it.
        // `uncons_cursor` already hands out the unwrapped item cursor, so
        // this is the one place the wrapper is still visible to the
        // evaluator.
        if !parent.is_container()
            && (parent
                .text_position()
                .is_some_and(|text_pos| starts_seq_entry(parent.text, text_pos))
                || parent
                    .collection_key_container()
                    .is_some_and(|inner| inner.bp_pos == self.bp_pos))
        {
            parent = YamlCursor::parent(&parent)?;
        }
        (parent.bp_pos != 0).then_some(parent)
    }

    #[inline]
    fn same_node(&self, other: &Self) -> bool {
        self.bp_pos == other.bp_pos
    }

    #[inline]
    fn is_key_wrapper_of(&self, node: &Self) -> bool {
        self.collection_key_container()
            .is_some_and(|inner| inner.bp_pos == node.bp_pos)
    }

    #[inline]
    fn is_container(&self) -> bool {
        YamlCursor::is_container(self)
    }

    /// #2072: as for JSON, the BP position is the whole node identity. A
    /// multi-document stream is one index over one BP vector -- the stream
    /// root is position 0 and each `---` document is one of its children --
    /// so ids from different documents of one stream are already distinct
    /// without packing a document number alongside. An alias node likewise
    /// has its own opening position (that is what
    /// [`is_alias`](DocumentCursor::is_alias) reads), so an id captured at
    /// `*x` re-resolves to `*x`, not to the `&x` its value comes from.
    #[inline]
    fn node_id(&self) -> usize {
        self.bp_pos
    }

    /// #2072: see `JsonCursor`'s copy of this -- one
    /// `is_open` call rejects both an out-of-range id and a closing
    /// position. Every open position in a YAML index is a constructible
    /// cursor, including the stream root, a document root and a block
    /// sequence item's `-` wrapper.
    #[inline]
    fn at_node_id(&self, id: usize) -> Option<Self> {
        self.index
            .bp()
            .is_open(id)
            .then(|| YamlCursor::new(self.index, self.text, id))
    }

    /// #2072: one index spans the whole `---`-separated stream, so every
    /// document in one file shares a token; two files under `--eval-all`
    /// have two indices and so two tokens.
    #[inline]
    fn document_token(&self) -> usize {
        document_token_of(self.index, self.index.bp().len())
    }

    #[inline]
    fn text_position(&self) -> Option<usize> {
        YamlCursor::text_position(self)
    }

    /// YAML is parse-validated, so `doc_text` is for the same
    /// `malformed_json_text`-style re-validation callers JSON uses — and is
    /// the same borrow as [`YamlCursor::text`] (#3035).
    #[inline]
    fn doc_text(&self) -> &'a [u8] {
        self.text
    }

    // A JSON-sourced document holds no presentation a copy could carry: yq's JSON decoder gives
    // its nodes no style, so `[.a]`, `.a as $x | [$x]` and `[.y + 0]` print them plain (`2.50`
    // as `2.5`). Its every node is in a flow collection, which the text test reads as
    // presentation outright, so it is answered here instead (ADR-0030 P2, #5429).
    #[inline]
    fn may_hold_presentation(&self) -> bool {
        !self.index.canonicalize_numbers()
            && self.index.may_hold_presentation(self.text, self.bp_pos)
    }

    #[inline]
    fn document_may_hold_presentation(&self) -> bool {
        !self.index.canonicalize_numbers() && self.index.document_may_hold_presentation(self.text)
    }

    #[inline]
    fn document_may_hold_bad_int(&self) -> bool {
        !self.index.canonicalize_numbers() && self.index.may_hold_bad_int(self.text)
    }

    #[inline]
    fn line(&self) -> usize {
        self.key_wrapper_parent().unwrap_or(*self).yq_line()
    }

    #[inline]
    fn column(&self) -> usize {
        self.key_wrapper_parent().unwrap_or(*self).yq_column()
    }

    #[inline]
    fn document_index(&self) -> Option<usize> {
        YamlCursor::document_index(self)
    }

    #[inline]
    fn anchor(&self) -> Option<&str> {
        YamlCursor::anchor(self)
    }

    #[inline]
    fn alias(&self) -> Option<&str> {
        YamlCursor::alias(self)
    }

    #[inline]
    fn is_alias(&self) -> bool {
        YamlCursor::is_alias(self)
    }

    fn alias_target_cursor(&self) -> Option<Self> {
        if YamlCursor::is_alias(self) {
            self.resolve_alias_target_cursor()
        } else {
            None
        }
    }

    #[inline]
    fn is_document_content(&self) -> bool {
        YamlCursor::is_document_content(self)
    }

    #[inline]
    fn is_first_document_content(&self) -> bool {
        self.bp_pos == FIRST_DOCUMENT_BP && YamlCursor::is_document_content(self)
    }

    #[inline]
    fn follows_byte_order_mark(&self) -> bool {
        YamlCursor::follows_byte_order_mark(self)
    }

    fn is_sequence_item_with_comments(&self) -> bool {
        self.resolve_bare_seq_item()
            .sequence_item_wrapper()
            .is_some()
    }

    fn head_comment_above_deferred_value(&self) -> Vec<String> {
        YamlCursor::deferred_head_comment_lines(self)
    }

    fn yaml_scalar_node_text(&self, indent: IndentSpec) -> Option<String> {
        let node = self.resolve_bare_seq_item();
        let mut head = String::new();
        if node.is_document_content() && !self.index.synthesized_empty() {
            node.write_document_head(&mut head, true).ok()?;
        }
        let child_indent = indent.unit.to_string().repeat(indent.width);
        let mut value = String::new();
        let comment_placed = write_deferred_value_with_header_comment(
            &mut value,
            &node,
            &child_indent,
            0,
            indent.width,
            indent.unit,
            false,
        )
        .ok()?;
        // The writer leads with the space that follows a `key:`.
        let value = value.strip_prefix(' ').unwrap_or(&value);
        head.push_str(value);
        if !comment_placed && !value.is_empty() {
            write_node_line_comments(&mut head, "", &node).ok()?;
        }
        Some(head)
    }

    fn style_less(&self) -> bool {
        self.index.style_less()
    }

    fn is_rewritten(&self) -> bool {
        self.index.rewritten()
    }

    fn document_has_comments(&self) -> bool {
        self.index.has_comments()
            || self.document_has_standalone_comments()
            || self.header_end() > 0
    }

    fn props_leading_content(&self) -> Option<String> {
        // After a byte-order mark yq sets no header aside (#6762). A synthesized empty document's
        // line break is not a blank line of the input (#7089).
        if !self.is_first_document_content()
            || self.index.after_bom()
            || self.index.synthesized_empty()
        {
            return None;
        }
        let mut out = String::new();
        write_yq_header_with_markers(&mut out, self.text, self.index, false).ok()?;
        Some(out)
    }

    fn yq_leading_content(&self) -> Option<String> {
        // As `props_leading_content`: an input with no document (and `-n`) has no leading block (#10194).
        if !self.is_first_document_content()
            || self.index.after_bom()
            || self.index.synthesized_empty()
        {
            return None;
        }
        let mut out = String::new();
        write_yq_header_spelling_markers(&mut out, self.text, self.index, true, "$yqDocSeparator$")
            .ok()?;
        Some(out)
    }

    #[inline]
    fn document_has_aliases(&self) -> bool {
        self.index.has_aliases()
    }

    #[inline]
    fn document_has_anchors(&self) -> bool {
        self.index.has_anchors()
    }

    #[inline]
    fn word_keys_may_have_notes(&self) -> bool {
        self.index.has_aliases() || self.index.has_explicit_tags()
    }

    #[inline]
    fn document_has_standalone_comments(&self) -> bool {
        self.index.has_standalone_comments()
            // #6401: a header line of only blanks is a comment to yq, and the comment index does not hold it.
            || (self.is_first_document_content() && {
                let header_end = self.header_end();
                let header = &self.text[..header_end];
                header_end > 0
                    && header_is_rebuilt_from_text(header, self.index.synthesized_empty())
            })
    }

    #[inline]
    fn explicit_tag(&self) -> Option<&str> {
        YamlCursor::explicit_tag(self)
    }

    fn plain_scalar_source<'v>(&'v self, value: &'v YamlValue<'a, W>) -> Option<Cow<'v, str>> {
        match value {
            // An empty entry (`push:`).
            YamlValue::Null => Some(Cow::Borrowed("")),
            YamlValue::String(YamlString::Unquoted {
                text,
                start,
                end,
                json_sourced: false,
                ..
            }) => {
                let bytes = text.get(*start..*end)?;
                // A body that folds is not its own text (#4913: the same test every reader asks).
                if !plain_is_verbatim(bytes) {
                    return None;
                }
                core::str::from_utf8(bytes).ok().map(Cow::Borrowed)
            }
            _ => None,
        }
    }

    fn prints_header_marker(&self) -> bool {
        !self.index.after_bom()
            && self.is_first_document_content()
            && self.text[..self.header_end()]
                .strip_prefix(b"---")
                .is_some_and(|rest| {
                    matches!(rest.first(), None | Some(b'\n' | b'\r' | b' ' | b'\t'))
                })
    }

    fn document_preamble(&self) -> Option<&str> {
        // After a byte-order mark yq sets no header aside, so nothing in front of the first
        // document is printed back as one (#6762): its `---` is read, not echoed.
        if !self.is_document_content() || self.index.after_bom() {
            return None;
        }
        let start = self.text_position()?;
        // Back up to the start of the line the content begins on: content that shares a
        // line with the marker (`--- 5`, `--- |`) is not a preamble.
        let before = self.text.get(..start)?;
        let line_start = before
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        // A tag or an anchor in front of the content (`!!str 5`, `&x {}`) is the node's, and leaves the header as it
        // is (#7099).
        // A lone `\r` ahead of the content on its `\n` line is a blank line of the document's where the
        // header ends before that line (#8617).
        let cr_is_blank = self.header_end() <= line_start;
        if !before[line_start..]
            .split(|&b| b == b' ' || b == b'\t' || (cr_is_blank && b == b'\r'))
            .all(|token| token.is_empty() || token.starts_with(b"!") || token.starts_with(b"&"))
        {
            return None;
        }
        // The header ends before a line of properties alone (`!!map` over its entries), which is the node's too, and
        // before any line yq does not set aside (`%TAG`, a marker with content after it).
        let preamble = core::str::from_utf8(&before[..line_start.min(self.header_end())]).ok()?;
        // A header cut at a marker with a comment after it (`--- # m`) ends mid-line: yq glues the comment onto the
        // content's line there and cannot read its output back ([`yq_header_len`]). The preamble stops at the line
        // before, as it did before #7099, or the marker would glue onto the content here (`---a: 3`).
        let preamble = &preamble[..preamble.rfind('\n').map_or(0, |i| i + 1)];
        // #7240: a header with a `---` (or a `%YAML` directive, #7099) is the document's, all of it, the comments
        // after the marker too: yq prints it back in front of the document whatever a write does to the first node,
        // and gives none of it to that node. A header with neither is the root's head comment instead.
        let directive_seen = || {
            preamble
                .split_inclusive('\n')
                .any(|line| super::parser::starts_yq_yaml_directive(line.as_bytes()))
        };
        (header_has_marker(preamble.as_bytes()) || directive_seen()).then_some(preamble)
    }

    #[inline]
    fn explicit_tag_of_non_alias(&self) -> Option<&str> {
        if self.index.has_explicit_tags() {
            self.explicit_tag_at(None)
        } else {
            None
        }
    }

    fn is_plain_merge_scalar(&self) -> bool {
        if self.index.canonicalize_numbers() || self.is_alias() {
            return false;
        }
        let Some(pos) = self.text_position() else {
            return false;
        };
        let pos = if matches!(self.text.get(pos), Some(b'&' | b'!')) {
            let mut p = self.skip_properties_and_whitespace(pos);
            while matches!(self.text.get(p), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                p += 1;
            }
            p
        } else {
            pos
        };
        self.text.get(pos..pos + 2) == Some(b"<<".as_slice())
    }

    #[inline]
    fn may_have_merge_keys(&self) -> bool {
        self.index.may_have_merge_keys(self.text)
    }

    fn mapping_merge_record(&self) -> Option<crate::jq::eval_generic::MappingMergeRecord> {
        use crate::jq::eval_generic::{MappingMergeRecord, MergeEntryRecord, MergeSlotRecord};
        if !self.index.may_have_merge_keys(self.text)
            || !self.index.has_aliases()
            || self.is_alias()
        {
            return None;
        }
        if !matches!(classify_merge_node(*self), MergeNode::Mapping) {
            return None;
        }
        let spec_mode = merge_anchor_to_spec();
        let has_standalone = DocumentCursor::document_has_standalone_comments(self);
        let mut slots: Vec<MergeSlotRecord> = Vec::new();
        let mut has_foldable_merge = false;
        let mut locals_before: BTreeSet<String> = BTreeSet::new();

        fn alias_target_mapping<W: AsRef<[u64]>>(
            cursor: YamlCursor<'_, W>,
        ) -> Option<(String, YamlCursor<'_, W>)> {
            if !cursor.is_alias() {
                return None;
            }
            let name = cursor.alias()?.to_string();
            let target = cursor.resolve_alias_target_cursor()?;
            if !matches!(classify_merge_node(target), MergeNode::Mapping) {
                return None;
            }
            Some((name, target))
        }

        fn target_shadows_any<W: AsRef<[u64]>>(
            target: YamlCursor<'_, W>,
            locals: &BTreeSet<String>,
        ) -> bool {
            if locals.is_empty() {
                return false;
            }
            for field in YamlFields::raw(target.first_child()) {
                let (name, is_fallback) = field.key().key_string_kind();
                if !is_fallback && locals.contains(name.as_ref()) {
                    return true;
                }
            }
            false
        }

        fn elem_has_comment<W: AsRef<[u64]> + Clone>(
            cursor: &YamlCursor<'_, W>,
            has_standalone: bool,
        ) -> bool {
            YamlCursor::line_comment_raw(cursor).is_some()
                || (has_standalone
                    && (!DocumentCursor::head_comment_raw(cursor).is_empty()
                        || !DocumentCursor::foot_comment_raw(cursor).is_empty()))
        }

        for raw_field in YamlFields::raw(self.first_child()) {
            let key_value = raw_field.key();
            let is_merge = is_spec_merge_key(&raw_field.key_cursor, &key_value);
            if is_merge {
                // Decline quoted/non-plain merge keys (`"<<": *c`, `'<<': *c`), explicit
                // non-`!!merge` tags (`!!str <<: *c`), and anchored `<<` keys (`&k <<: *c`) so
                // folding never rewrites their spelling or drops the key anchor (#8721).
                if !YamlCursor::style(&raw_field.key_cursor).is_empty()
                    || DocumentCursor::anchor(&raw_field.key_cursor).is_some()
                    || raw_field
                        .key_cursor
                        .explicit_tag()
                        .filter(|tag| !is_non_specific_tag(tag))
                        .is_some_and(|tag| reported_tag(tag) != "!!merge")
                {
                    return None;
                }
                let val_cursor = raw_field.value_cursor;
                let (anchors, is_sequence, seq_is_flow) =
                    if let Some((name, target)) = alias_target_mapping(val_cursor) {
                        if !spec_mode && target_shadows_any(target, &locals_before) {
                            return None;
                        }
                        (alloc::vec![name], false, false)
                    } else if let MergeNode::Sequence(elements) = classify_merge_node(val_cursor) {
                        let mut anchors = Vec::new();
                        let mut rest = elements;
                        while let Some((raw_elem, tail)) = rest.uncons_raw_cursor() {
                            let elem = raw_elem.resolve_bare_seq_item();
                            // Decline folding when any sequence item carries per-item comments
                            // (e.g. `- *a # ca`), so folding never drops them (#8721).
                            if elem_has_comment(&raw_elem, has_standalone)
                                || (elem.bp_pos != raw_elem.bp_pos
                                    && elem_has_comment(&elem, has_standalone))
                            {
                                return None;
                            }
                            let (name, target) = alias_target_mapping(elem)?;
                            if !spec_mode && target_shadows_any(target, &locals_before) {
                                return None;
                            }
                            anchors.push(name);
                            rest = tail;
                        }
                        if anchors.is_empty() {
                            return None;
                        }
                        (anchors, true, YamlCursor::style(&val_cursor) == "flow")
                    } else {
                        // Inline mapping (`<<: {a: 1}`), scalar, or non-mapping alias: decline to
                        // fold this mapping.
                        return None;
                    };
                let (head_comment, foot_comment) = if has_standalone {
                    (
                        DocumentCursor::head_comment_raw(&raw_field.key_cursor),
                        DocumentCursor::foot_comment_raw(&raw_field.key_cursor),
                    )
                } else {
                    (Vec::new(), Vec::new())
                };
                // Every line of it: a later comma's comment is one (#9970).
                let line_comment = DocumentCursor::joined_line_comments_raw(&val_cursor);
                let key_comment = {
                    let mut comments = YamlCursor::line_comments_raw(&raw_field.key_cursor);
                    comments.next().map(|first| {
                        let mut joined = first.to_string();
                        for next in comments {
                            joined.push('\n');
                            joined.push_str(next);
                        }
                        joined
                    })
                };
                slots.push(MergeSlotRecord::Merge(MergeEntryRecord {
                    anchors,
                    is_sequence,
                    seq_is_flow,
                    head_comment,
                    foot_comment,
                    line_comment,
                    key_comment,
                }));
                has_foldable_merge = true;
            } else {
                let (name, is_fallback) = key_value.key_string_kind();
                if is_fallback {
                    return None;
                }
                let owned = name.into_owned();
                locals_before.insert(owned.clone());
                slots.push(MergeSlotRecord::Local(owned));
            }
        }
        has_foldable_merge.then_some(MappingMergeRecord {
            slots,
            spec_mode,
            folded_keys: None,
        })
    }

    #[inline]
    fn style(&self) -> &'static str {
        YamlCursor::style(self)
    }

    fn alias_target_style(&self) -> &'static str {
        if !self.is_alias() {
            return "";
        }
        let Some(target) = self.resolve_alias_target_cursor() else {
            return "";
        };
        let style = YamlCursor::style(&target);
        // `&a !!str 12` is a string whatever its spelling says: the string style keeps it quoted
        // once the key is written as its text.
        if style.is_empty() && target.explicit_tag() == Some("!!str") {
            return crate::jq::eval_generic::KEY_STYLE_STRING;
        }
        style
    }

    #[inline]
    fn canonicalize_numbers(&self) -> bool {
        self.index.canonicalize_numbers()
    }

    #[inline]
    fn line_comment(&self) -> Option<String> {
        YamlCursor::line_comment(self).map(ToString::to_string)
    }

    #[inline]
    fn line_comment_raw(&self) -> Option<String> {
        YamlCursor::line_comment_raw(self).map(ToString::to_string)
    }

    #[inline]
    fn kind(&self) -> Option<&'static str> {
        Some(YamlCursor::kind(self))
    }

    #[inline]
    fn line_comment_checked(&self) -> Result<Option<String>, core::str::Utf8Error> {
        YamlCursor::line_comment_checked(self).map(|opt| opt.map(ToString::to_string))
    }

    #[inline]
    fn line_comments(&self) -> Vec<String> {
        YamlCursor::line_comments(self)
            .map(ToString::to_string)
            .collect()
    }

    #[inline]
    fn line_comments_raw(&self) -> Vec<String> {
        YamlCursor::line_comments_raw(self)
            .map(ToString::to_string)
            .collect()
    }

    #[inline]
    fn joined_line_comments_raw(&self) -> Option<String> {
        if !self.index.has_line_comments() {
            return None;
        }
        let ranges = self.index.get_line_comments(self.bp_pos);
        if !ranges.is_empty() {
            let mut comments = Self::decode_comment_lines(self.text, ranges);
            let mut joined = comments.next()?.to_string();
            for next in comments {
                joined.push('\n');
                joined.push_str(next);
            }
            return Some(joined);
        }
        // #8585: a trailing comment on a flow collection key (`? {q: 1} # cmt`) lives on the inner node.
        let inner = self.collection_key_container()?;
        let &(start, end) = inner.index.get_line_comments(inner.bp_pos).first()?;
        core::str::from_utf8(&self.text[start as usize..end as usize])
            .ok()
            .map(ToString::to_string)
    }

    #[inline]
    fn head_comment(&self) -> Vec<String> {
        YamlCursor::head_comment_lines(self, false)
    }

    fn head_comment_yq_raw(&self) -> Vec<String> {
        YamlCursor::head_comment_lines(self, true)
    }

    #[inline]
    fn foot_comment(&self) -> Vec<String> {
        DocumentCursor::foot_comment_raw(self)
            .into_iter()
            .map(|raw| match raw.strip_prefix("# ") {
                Some(text) => text.to_string(),
                None => raw,
            })
            .collect()
    }

    #[inline]
    fn head_comment_raw(&self) -> Vec<String> {
        // Not a plain `YamlCursor::head_comment_raw(self).collect()`: that
        // inherent iterator only ever
        // yields the stored `#` lines themselves, with no way to tell the
        // DOM route's `NodeMeta` seed (`to_owned_with_comments_at_depth`)
        // about an interior blank line the block also had -- see
        // `head_comment_lines_with_blanks`'s own doc comment for the bug
        // this closes.
        let ranges = self.index.get_head_comments(self.bp_pos);
        // #5053: the first document's leading block, in a header with a CRLF break, keeps its `\r`s and turns
        // each blank CRLF line into `# \r`, as the verbatim header [`write_yq_header`] prints it on the
        // streaming route.
        let header_end = self.header_end();
        let in_header = matches!(ranges.first(), Some(&(first_start, _)) if (first_start as usize) < header_end)
            // #6401: a header line of only blanks has no range, so a header of nothing else is the first
            // document's all the same.
            || (header_end > 0 && self.is_first_document_content());
        // #7240: a header with a `---` is the preamble's, all of it, so no node's head holds a line of it, though the
        // comment index puts the lines on the first node. The first document's own answer decides, so a header no
        // preamble prints (content on the marker's line, a byte-order mark) stays with the nodes.
        let head_start = if in_header {
            self.index
                .root(self.text)
                .first_child()
                .and_then(|first| {
                    DocumentCursor::document_preamble(&first)
                        .filter(|preamble| header_has_marker(preamble.as_bytes()))
                        .map(str::len)
                })
                .unwrap_or(0)
        } else {
            0
        };
        let skip = ranges.partition_point(|&(start, _)| (start as usize) < head_start);
        let ranges = &ranges[skip..];
        if in_header {
            if let Some(lines) = header_head_lines(
                &self.text[head_start..header_end],
                self.index.synthesized_empty(),
                false,
            ) {
                return lines;
            }
        }
        let mut lines = head_comment_lines_with_blanks(
            self.text,
            ranges,
            self.index.after_bom(),
            self.index
                .head_comment_glue_at(self.bp_pos)
                .and_then(|g| g.checked_sub(skip)),
        );
        // #4093: the blank lines between the block and a node at column 0 are kept by
        // yq (an indented node drops them, and so does a block that itself follows a
        // blank line: yq then reads it as the previous node's foot), and are the block's
        // last entries here.
        if let (Some(&(first_start, _)), Some(&(_, last_end)), Some(pos)) =
            (ranges.first(), ranges.last(), self.text_position())
        {
            // #8617: a lone `\r` after the header ends a line of the document's, so the node behind it
            // is at column 0 too. One the header itself ends with does not count.
            let at_column_zero = pos == 0
                || match self.text.get(pos - 1) {
                    Some(b'\n') => true,
                    Some(b'\r') => in_header && header_end < pos,
                    _ => false,
                };
            // #8635: the first document's leading block is slurped off as one header and printed verbatim, so
            // the blank lines in it stay under indented content too, behind an anchor or a tag as well. Only
            // where the node's line follows a `\n`: yq reads its header in `\n`-terminated lines, so a line a
            // lone `\r` ends is not part of it (#4548).
            let indented_under_header = in_header
                && self.text[..pos]
                    .iter()
                    .rfind(|&&b| b == b'\n' || b == b'\r')
                    == Some(&b'\n');
            if (at_column_zero || indented_under_header)
                && !lines.is_empty()
                && !blank_line_before(self.text, first_start as usize)
                && !valueless_key_above(self.text, first_start as usize)
            {
                // After a byte-order mark no header carries the first document's leading lines
                // verbatim, so go-yaml reads them: the block is the head comment alone, and the
                // blank lines (or `---` marker) between it and the content are not part of it (#6762).
                let blanks = if self.index.after_bom()
                    && lies_in_first_document_lead(self.text, first_start as usize)
                {
                    0
                } else {
                    let from = last_end as usize;
                    let mut end = self.blank_lines_end(from, pos);
                    // An anchor, tag, or flow comma ahead of the node ends the blank lines under
                    // the block (#8635, #6334). Outside the first document's verbatim header, a
                    // `%` directive or `---`/`...` marker line ahead of the node is not a blank
                    // line either (#8788); inside the first header, a `--- # m` cut is preserved
                    // as pinned by #7099.
                    if let Some(at) = self.text[from..end]
                        .iter()
                        .position(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                    {
                        let rest = &self.text[from + at..end];
                        let is_marker = (rest.starts_with(b"---") || rest.starts_with(b"..."))
                            && matches!(rest.get(3), None | Some(b' ' | b'\t' | b'\r' | b'\n'));
                        if matches!(rest[0], b'&' | b'!' | b',')
                            || (!in_header && (rest[0] == b'%' || is_marker))
                        {
                            end = from + at;
                        }
                    }
                    blank_lines_between(self.text, from, end)
                };
                for _ in 0..blanks {
                    lines.push(String::new());
                }
            }
        }
        lines
    }

    #[inline]
    fn foot_comment_raw(&self) -> Vec<String> {
        if let Some(glue_at) = self.index.foot_comment_glue_at(self.bp_pos) {
            return foot_comment_lines_with_glue(
                self.text,
                self.index.get_foot_comments(self.bp_pos),
                glue_at,
            );
        }
        YamlCursor::foot_comment_raw(self)
            .map(ToString::to_string)
            .collect()
    }

    #[inline]
    fn dash_wrapper_comment(&self) -> Option<String> {
        YamlCursor::dash_wrapper_comment(self)
    }

    #[inline]
    fn cursor_at_offset(&self, offset: usize) -> Option<Self> {
        YamlCursor::cursor_at_offset(self, offset)
    }

    #[inline]
    fn cursor_at_position(&self, line: usize, col: usize) -> Option<Self> {
        YamlCursor::cursor_at_position(self, line, col)
    }

    /// `numbers` (#1576) is ignored: YAML's own JSON-target writer has no
    /// jq/yq convention split of its own -- `yq_runner.rs` (the only caller)
    /// always passes `JsonConvention::Preserve`, matching this cursor's
    /// unconditional behavior before that parameter existed.
    #[inline]
    fn stream_json<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
        _numbers: JsonConvention,
    ) -> StreamResult {
        YamlCursor::stream_json(self, out, indent, sort_keys)
    }

    #[inline]
    fn stream_yaml<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        YamlCursor::stream_yaml(self, out, indent, sort_keys)
    }

    #[inline]
    fn stream_yaml_as_document<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        YamlCursor::stream_yaml_as_document(self, out, indent, sort_keys)
    }

    /// YAML cursors implement both `stream_sequence_*` methods below, so a
    /// `LazySeq` whose elements are all still cursors renders straight from
    /// the source document rather than through an `OwnedValue::Array` (#757).
    #[inline]
    fn supports_sequence_streaming() -> bool {
        true
    }

    /// `numbers` (#1576) is ignored -- see this trait's `stream_json` impl
    /// above for why.
    ///
    /// Like `YamlCursor::stream_json_value` it recurses with no nesting-depth
    /// guard, on purpose: the depth is bounded by the square root of the
    /// document size, not unbounded (#2187, see that function's doc comment).
    #[inline]
    fn stream_sequence_json<Out: core::fmt::Write>(
        cursors: &[Self],
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
        _numbers: JsonConvention,
    ) -> StreamResult {
        stream_json_sequence(
            resolved_sequence_cursors(cursors),
            out,
            0,
            indent.width,
            indent.unit,
            sort_keys,
        )
    }

    #[inline]
    fn stream_sequence_yaml<Out: core::fmt::Write>(
        cursors: &[Self],
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        let _alias_floor = AliasFloorGuard::enter_list(cursors);
        stream_yaml_sequence_with(
            resolved_sequence_cursors(cursors).inspect(|_| alias_floor::writing()),
            out,
            0,
            indent.width,
            indent.unit,
            sort_keys,
            true,
        )
    }

    #[inline]
    fn is_header_only_document(&self) -> bool {
        YamlCursor::is_header_only_document(self)
    }

    #[inline]
    fn is_falsy(&self) -> bool {
        // A value is falsy if it's null or false.
        match self.value() {
            YamlValue::Null => true,
            YamlValue::String(s) => {
                let Ok(str_val) = s.as_str() else {
                    return false;
                };
                // #2619: `self.value()` above already proved `self` isn't
                // `Alias` by matching `String`, so `None` skips a second
                // resolve entirely.
                if let Some(explicit) = self.explicit_tag_at(None) {
                    if let Some(resolved) = resolve_tagged(&str_val, explicit) {
                        return matches!(
                            resolved,
                            ResolvedScalar::Null | ResolvedScalar::Bool(false)
                        );
                    }
                }
                s.is_unquoted()
                    && could_be_null_or_bool(&str_val)
                    && matches!(
                        resolve_plain(&str_val),
                        ResolvedScalar::Null | ResolvedScalar::Bool(false)
                    )
            }
            // Resolve the whole chain first, exactly as `string_decode_error`
            // above does and for the same reason (#1191): a 2+-hop alias to
            // `null`/`false` is still `null`/`false`, and answering from the
            // unresolved `Alias` node itself would report "not falsy" for a
            // target that genuinely is (#1645 code review) --
            // `resolve_alias_target_cursor` already guarantees its result is
            // never itself an `Alias`, so this recurses at most once. The
            // dangling-target case (`None`) is unreachable for an index
            // from `YamlIndex::build`, same as `is_null`'s own `Alias` arm
            // above -- treated the same way (`true`) for consistency, not
            // unwrapped, so a hand-built index cannot panic here.
            YamlValue::Alias { .. } => self
                .resolve_alias_target_cursor()
                .is_none_or(|target| target.is_falsy()),
            _ => false,
        }
    }

    #[inline]
    fn is_yq_truthy_node(&self) -> bool {
        // `yq_tagged_no_match` answers only for the `!!null` and `!!bool` tags, whatever the text.
        self.is_alias()
            || self
                .explicit_tag_at(None)
                .is_some_and(|tag| yq_tagged_no_match("", tag).is_none())
    }

    fn is_yq_no_match(&self, aliases_kept: bool) -> bool {
        // yq v4.53.3 `printNode`: a match is a node whose tag is not `!!null` and that is not a
        // `!!bool` whose text is `false` (#8181).
        match self.value() {
            YamlValue::Null => self
                .explicit_tag_at(None)
                .is_none_or(|tag| yq_tagged_no_match("", tag).unwrap_or(false)),
            YamlValue::String(s) => {
                let Ok(text) = s.as_str() else {
                    return false;
                };
                match self.explicit_tag_at(None) {
                    Some(tag) => yq_tagged_no_match(&text, tag).unwrap_or(false),
                    None => {
                        s.is_unquoted()
                            && could_be_null_or_bool(&text)
                            && match resolve_plain(&text) {
                                ResolvedScalar::Null => true,
                                ResolvedScalar::Bool(false) => &*text == "false",
                                _ => false,
                            }
                    }
                }
            }
            // yq's YAML encoder prints the alias node itself, whose tag is neither.
            YamlValue::Alias { .. } if aliases_kept => false,
            YamlValue::Alias { .. } => self
                .resolve_alias_target_cursor()
                .is_none_or(|target| target.is_yq_no_match(false)),
            _ => false,
        }
    }
}

impl<'a, W: AsRef<[u64]>> YamlValue<'a, W> {
    /// Mapping-key text under yq/JSON semantics (issue #222).
    ///
    /// A key is always emitted as a string. Unlike a value, a key is never
    /// type-inferred and an entry with a complex key is never dropped:
    /// - `String` → its decoded content (raw; no `null`/bool/number coercion)
    /// - `Alias` whose target resolves to a scalar string → that string
    /// - anything else (mapping, sequence, null, error, unresolved or
    ///   non-scalar alias) → `""`
    ///
    /// Never fails; returns `""` rather than erroring so keys are never lost.
    pub fn key_string(&self) -> Cow<'a, str> {
        self.key_string_kind().0
    }

    /// [`key_string`](Self::key_string), plus whether the `""` returned is
    /// the **fallback** spelling (`true`) rather than a genuine decode
    /// (`false`) -- mirrors JSON's own `key_display_string_kind` (#1642),
    /// which this format can't share a definition with: JSON's fallback
    /// case is specifically a *decode failure*, distinguished from a
    /// successful decode by checking `string_decode_error()` before
    /// `key_string()`; YAML's `key_string()` above never returns `None` at
    /// all (#222 -- a complex/undecodable key stringifies to `""` rather
    /// than being dropped), so there is no separate decode-failure signal
    /// to check first. This walks the same branches `key_string()` does,
    /// just keeping track of *which* one produced the `""`, so a caller
    /// building a display-keyed map (#1749) can tell a complex/undecodable
    /// key's fallback `""` apart from a genuine empty-string key `""`
    /// (which is `false` here) or an ordinary non-empty key (also `false`).
    pub fn key_string_kind(&self) -> (Cow<'a, str>, bool) {
        match self {
            YamlValue::String(s) => string_key_kind(s),
            YamlValue::Alias {
                target: Some(target),
                ..
            } => match target.value() {
                YamlValue::String(s) => string_key_kind(&s),
                _ => (Cow::Borrowed(""), true),
            },
            _ => (Cow::Borrowed(""), true),
        }
    }

    /// Like [`key_string`](Self::key_string), but returns `Err(e)` when a string key (or an alias
    /// resolving to a string key) fails to decode, instead of substituting `""` (#8511). Complex
    /// keys (mapping, sequence, null, unresolved/non-string alias) keep `Ok(Cow::Borrowed(""))`,
    /// and JSON-sourced invalid-UTF-8 keys keep #4536's U+FFFD substitution.
    pub(crate) fn checked_key_string(&self) -> Result<Cow<'a, str>, YamlStringError> {
        match self {
            YamlValue::String(s) => match s.as_str() {
                Ok(text) => Ok(text),
                Err(YamlStringError::InvalidUtf8) => match json_key_with_replacement_chars(s) {
                    Some(text) => Ok(Cow::Owned(text)),
                    None => Err(YamlStringError::InvalidUtf8),
                },
                Err(e) => Err(e),
            },
            YamlValue::Alias {
                target: Some(target),
                ..
            } => match target.value() {
                YamlValue::String(s) => match s.as_str() {
                    Ok(text) => Ok(text),
                    Err(YamlStringError::InvalidUtf8) => {
                        match json_key_with_replacement_chars(&s) {
                            Some(text) => Ok(Cow::Owned(text)),
                            None => Err(YamlStringError::InvalidUtf8),
                        }
                    }
                    Err(e) => Err(e),
                },
                YamlValue::Alias { .. } => {
                    if let Some(YamlValue::String(s)) = target.resolve_alias_chain() {
                        if let Err(e) = s.as_str() {
                            if !(e == YamlStringError::InvalidUtf8
                                && json_key_with_replacement_chars(&s).is_some())
                            {
                                return Err(e);
                            }
                        }
                    }
                    Ok(Cow::Borrowed(""))
                }
                _ => Ok(Cow::Borrowed("")),
            },
            _ => Ok(Cow::Borrowed("")),
        }
    }
}

/// A JSON object key whose bytes are not UTF-8, decoded the way yq's JSON reader does: each
/// invalid byte becomes U+FFFD (#4536). `None` for any other key, or one that still fails to
/// decode.
fn json_key_with_replacement_chars(s: &YamlString<'_>) -> Option<String> {
    if !matches!(
        s,
        YamlString::DoubleQuoted {
            json_sourced: true,
            ..
        }
    ) {
        return None;
    }
    let substituted = crate::text::utf8::substitute_invalid_utf8_per_byte(s.raw_bytes());
    let repaired = YamlString::DoubleQuoted {
        text: &substituted,
        start: 0,
        json_sourced: true,
    };
    repaired.as_str().ok().map(Cow::into_owned)
}

/// The [`key_string_kind`](YamlValue::key_string_kind) result for a genuine
/// `String` key: its decoded content on success, or the shared `""`
/// fallback (marked `is_fallback`) on a decode failure. Shared by
/// `key_string_kind`'s direct-`String` and `Alias`-to-`String` arms so the
/// two don't drift independently.
fn string_key_kind<'a>(s: &YamlString<'a>) -> (Cow<'a, str>, bool) {
    match s.as_str() {
        Ok(text) => (text, false),
        // A JSON document's key may hold invalid UTF-8 (`-p json`, #4536): yq's JSON reader
        // turns each bad byte into U+FFFD, so the key prints as that text. A *value* is not
        // touched here -- yq refuses to print one, which the decode error still reports.
        Err(YamlStringError::InvalidUtf8) => match json_key_with_replacement_chars(s) {
            Some(text) => (Cow::Owned(text), false),
            None => (Cow::Borrowed(""), true),
        },
        Err(_) => (Cow::Borrowed(""), true),
    }
}

// FORMER KNOWN LIMITATION (#224, fixed by #747): the typed getters below
// (`is_null`, `as_bool`, `as_i64`, `as_f64`, `type_name`) are still not
// tag-aware themselves — a bare `YamlValue` has no `bp_pos` to look an
// explicit tag up with, only a `YamlCursor` does (`explicit_tag()`). Every
// caller that already holds a cursor at the point it navigates to a node
// now checks the tag first, via `crate::jq::eval_generic::to_owned_cursor`
// (`select`, `==`, arithmetic, `is*`, `to_entries`, `reverse`/`shuffle`/
// `pivot`, and other cursor-materializing paths) or
// `crate::jq::eval_generic::tagged_type_name` (`type` and every
// type-mismatch error message, none of which materialize a value at all) or
// `crate::jq::eval_generic::tagged_is_null` (`getpath`'s cursor walk, whose
// per-segment null short-circuit would otherwise read the text, #2639).
// So `echo 'a: !!str 1' | succinctly yq '.a | type'` now correctly says
// `"string"`, matching `succinctly yq '.'`'s JSON output for the same input.
// Two gaps remain, deliberately out of scope for #747/#903: `to_owned`
// itself (used wherever a cursor genuinely isn't available, e.g. a computed
// value or an already-cursor-less ambient `.`) and
// `to_owned_with_comments`'s scalar leaf (the `#710`/`#739` comment-tree
// write path, a separate mechanism from the read-side fix here).
impl<'a, W: AsRef<[u64]> + Clone> DocumentValue for YamlValue<'a, W> {
    type Cursor = YamlCursor<'a, W>;
    type Fields = YamlFields<'a, W>;
    type Elements = YamlElements<'a, W>;

    fn null_spelling(&self) -> Option<&'static str> {
        match self {
            YamlValue::Null => Some(""),
            YamlValue::String(
                s @ YamlString::Unquoted {
                    json_sourced: false,
                    ..
                },
            ) => match &*s.as_str().ok()? {
                "" => Some(""),
                "~" => Some("~"),
                "Null" => Some("Null"),
                "NULL" => Some("NULL"),
                _ => None,
            },
            // See `is_null`'s `Alias` arm below.
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.null_spelling())
            }
            _ => None,
        }
    }

    fn is_null(&self) -> bool {
        match self {
            YamlValue::Null => true,
            YamlValue::String(s) if s.is_unquoted() => {
                // YAML null values: null, Null, NULL, ~, empty string
                if let Ok(str_val) = s.as_str() {
                    could_be_null_or_bool(&str_val)
                        && resolve_plain(&str_val) == ResolvedScalar::Null
                } else {
                    false
                }
            }
            YamlValue::Alias { target, .. } => {
                // Resolve the *entire* alias chain first via the target
                // cursor's own `resolve_alias_chain` (#1193/PR #1314; see
                // `MAX_ALIAS_CHAIN_DEPTH`'s doc comment, and `as_str`'s own
                // `Alias` arm above, fixed the same way for #1191), not a
                // single-hop `t.value()` match. The `None` arm is
                // unreachable for an index from `YamlIndex::build`, which
                // since #372 refuses an alias it cannot resolve; it is
                // kept, rather than unwrapped, so a hand-built index
                // cannot panic here.
                target.is_none_or(|t| t.resolve_alias_chain().is_none_or(|v| v.is_null()))
            }
            _ => false,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            YamlValue::String(s) if s.is_unquoted() => {
                let str_val = s.as_str().ok()?;
                if !could_be_null_or_bool(&str_val) {
                    return None;
                }
                match resolve_plain(&str_val) {
                    ResolvedScalar::Bool(b) => Some(b),
                    _ => None,
                }
            }
            // See `is_null`'s `Alias` arm above (#1193/PR #1314).
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.as_bool())
            }
            _ => None,
        }
    }

    fn as_spelled_bool(&self) -> Option<(bool, Option<&'static str>)> {
        match self {
            YamlValue::String(s) if s.is_unquoted() => {
                let str_val = s.as_str().ok()?;
                if !could_be_null_or_bool(&str_val) {
                    return None;
                }
                let ResolvedScalar::Bool(b) = resolve_plain(&str_val) else {
                    return None;
                };
                let json_sourced = matches!(
                    s,
                    YamlString::Unquoted {
                        json_sourced: true,
                        ..
                    }
                );
                let spelling = match &*str_val {
                    _ if json_sourced => None,
                    "True" => Some("True"),
                    "TRUE" => Some("TRUE"),
                    "False" => Some("False"),
                    "FALSE" => Some("FALSE"),
                    _ => None,
                };
                Some((b, spelling))
            }
            // See `is_null`'s `Alias` arm above (#1193/PR #1314).
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.as_spelled_bool())
            }
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            YamlValue::String(s) if s.is_unquoted() => {
                let str_val = s.as_str().ok()?;
                match s.resolve_plain_scalar(&str_val) {
                    ResolvedScalar::Int(n) => Some(n),
                    _ => None,
                }
            }
            // See `is_null`'s `Alias` arm above (#1193/PR #1314).
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.as_i64())
            }
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            YamlValue::String(s) if s.is_unquoted() => {
                let str_val = s.as_str().ok()?;
                // Non-finite floats arise only from the `.inf`/`.nan` family
                match s.resolve_plain_scalar(&str_val) {
                    ResolvedScalar::Int(n) => Some(n as f64),
                    ResolvedScalar::Float(f) => Some(f),
                    _ => None,
                }
            }
            // See `is_null`'s `Alias` arm above (#1193/PR #1314).
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.as_f64())
            }
            _ => None,
        }
    }

    /// Unlike JSON's own override, this only fires for a plain *float*
    /// scalar whose raw text `is_preservable_float_literal` confirms is
    /// both safe and worthwhile to echo - a YAML document has no separate
    /// "number token" grammar the way JSON does (`as_i64`/`as_f64` above do
    /// the same `resolve_plain` dispatch), so this can't unconditionally
    /// hand back raw bytes the way JSON's does. `Int` is deliberately
    /// excluded entirely: `resolve_plain`'s own doc comment already warns
    /// that its numeric variants' source text "cannot be re-parsed...
    /// emitters must use the carried value" (hex `0x2A`, octal `0o52`), and
    /// plain decimal ints never lose information through `as_i64`'s
    /// bare-`Int` path anyway, so there's no bug here to fix by echoing
    /// their text. See `is_preservable_float_literal`'s doc comment for
    /// why a `Float` needs more than just finiteness gating: an earlier
    /// version of this override fired for every finite float unconditionally,
    /// which broke `tag` on a bare `.5` (invalid JSON number syntax).
    /// An integer too big for `i64` is the one exception to "needs a `.` or
    /// an exponent": yq keeps its digits, so they are the literal too
    /// (#1129, `is_overflowed_int_literal`). Anything else that predicate
    /// rejects falls through to `as_f64` below instead, unchanged from before
    /// this override existed.
    ///
    /// Without this override, `to_owned`'s short-circuiting chain
    /// (`number_literal` -> `as_i64` -> `as_f64`) skips straight to
    /// `as_f64` for every YAML float, producing a bare `OwnedValue::Float`
    /// instead of a source-text-preserving `NumberLiteral` - `OwnedValue`'s
    /// own float-to-text formatting then re-derives text from the bare
    /// `f64` via `Display`, which drops the decimal point on a whole
    /// number (`2.0_f64.to_string() == "2"`), silently turning an
    /// integer-valued float scalar like `2.0` into an indistinguishable-
    /// from-`2` value the moment it's displayed, reindexed, or compared by
    /// text (#918).
    fn number_literal(&self) -> Option<Cow<'_, str>> {
        match self {
            YamlValue::String(s) if s.is_unquoted() => {
                let str_val = s.as_str().ok()?;
                match s.resolve_plain_scalar(&str_val) {
                    ResolvedScalar::Float(_) if is_preservable_float_literal(&str_val) => {
                        Some(str_val)
                    }
                    // #1129: an integer past `i64` is still the text the
                    // document spelled; see `is_overflowed_int_literal`.
                    ResolvedScalar::Float(f)
                        if f.is_finite() && is_overflowed_int_literal(&str_val) =>
                    {
                        Some(str_val)
                    }
                    // #1071: a document `.inf`/`-.INF`/`.NaN` keeps its spelling, which
                    // is what tells it from a computed non-finite (a bare `Float`).
                    ResolvedScalar::Float(f)
                        if !f.is_finite()
                            && crate::yaml::nonfinite_literal_index(&str_val).is_some() =>
                    {
                        Some(str_val)
                    }
                    // #6866: `08` is a float that holds no `.` or exponent, so its spelling is
                    // the literal.
                    ResolvedScalar::Float(_) if is_zero_padded_with_8_or_9(&str_val) => {
                        Some(str_val)
                    }
                    // #8594: an underscored float (`1_000.5`) is its spelling too, as `!!float 1_0.5`
                    // is.
                    ResolvedScalar::Float(f) if underscored_float_value(&str_val) == Some(f) => {
                        Some(str_val)
                    }
                    // #1356: the spelling is the literal (`+2.0`, `2.`); the JSON writers ask for
                    // the number.
                    ResolvedScalar::Float(_) => {
                        preservable_float_literal_text(&str_val).map(|_| str_val)
                    }
                    // #2802: a spelled integer (`0x1f`, `0o17`, `01`, `+5`) is the text the
                    // document wrote, as a float's `2.0` is; a canonical one is just its value.
                    // JSON input's `007` is just its value too, as yq's decoder reads it (#10206).
                    ResolvedScalar::Int(_)
                        if is_spelled_int(&str_val)
                            && !matches!(
                                s,
                                YamlString::Unquoted {
                                    json_sourced: true,
                                    ..
                                }
                            ) =>
                    {
                        Some(str_val)
                    }
                    _ => None,
                }
            }
            // See `as_str`'s `Alias` arm below (#1191/#1193, PR #1314): the
            // resolved value is a temporary, so any borrowed `Cow` it hands
            // back must be owned before the closure returns.
            YamlValue::Alias { target, .. } => target.and_then(|t| {
                t.resolve_alias_chain()?
                    .number_literal()
                    .map(|cow| Cow::Owned(cow.into_owned()))
            }),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<Cow<'_, str>> {
        match self {
            YamlValue::String(s) => s.as_str().ok(),
            // Resolve the *entire* alias chain first via the target
            // cursor's own `resolve_alias_chain` (#1191 code review; see
            // `MAX_ALIAS_CHAIN_DEPTH`'s doc comment for the full rationale,
            // including which other typed accessors still have the
            // pre-existing bug this fixes only for `as_str()`), not a
            // direct match against `YamlValue::String` on a single hop.
            // `resolve_alias_chain` already returns the resolved value
            // (not a cursor needing a second `.value()` call) -- see its
            // own doc comment. That value is still a temporary, so any
            // borrowed `Cow` it hands back must be made owned before this
            // arm returns.
            YamlValue::Alias { target, .. } => target.and_then(|t| {
                t.resolve_alias_chain()?
                    .as_str()
                    .map(|cow| Cow::Owned(cow.into_owned()))
            }),
            _ => None,
        }
    }

    fn string_decode_error(&self) -> Option<&'static str> {
        match self {
            YamlValue::String(s) => s.as_str().err().map(YamlStringError::message),
            // Resolve the whole chain first, exactly as `as_str` above does
            // and for the same reason (#1191): a 2+-hop alias to a string is
            // still a string, and answering from a single hop would report
            // "not a decode failure" for a target that genuinely is one.
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.string_decode_error())
            }
            _ => None,
        }
    }

    fn key_string(&self) -> Option<Cow<'_, str>> {
        // Keys are never dropped and never type-inferred (issue #222):
        // complex keys stringify to "" rather than resolving to None.
        Some(YamlValue::key_string(self))
    }

    fn substituted_key_text(&self) -> Option<String> {
        match self {
            // Only a JSON-sourced key can hold bytes the reader substitutes; the check comes before
            // the decode so a YAML key (and a JSON key that decodes, by one scan) stays cheap.
            YamlValue::String(
                s @ YamlString::DoubleQuoted {
                    json_sourced: true, ..
                },
            ) if s.as_str().is_err() => json_key_with_replacement_chars(s),
            _ => None,
        }
    }

    /// One `as_str()` for both answers on the `String` arm, where the trait
    /// default would run two (#965 item 10). `YamlString::as_str` caches
    /// nothing -- each call re-finds the closing quote, makes up to three
    /// `contains()` passes to decide whether decoding is needed, and
    /// allocates afresh when it is.
    ///
    /// The `Alias` arm deliberately keeps the two-call path. The two
    /// accessors it would fuse do not agree there:
    /// `string_decode_error` resolves the *whole* alias chain (#1191),
    /// while `key_string`/`key_string_kind` resolve a single hop
    /// (`target.value()`), so a 2+-hop alias key that decodes perfectly
    /// well still reports the `""` fallback. Answering that arm from one
    /// accessor would change what such a key renders as; that divergence
    /// is real but is not #965's to decide, so this preserves it exactly.
    ///
    /// `Ok(Some(""))` for every other variant is #222's rule -- a complex
    /// key stringifies rather than being dropped -- and matches what
    /// `key_string()` returns for them today. Reaching it does not consult
    /// `string_decode_error`, which is `None` for those variants anyway.
    fn decoded_key_str(&self) -> Result<Option<Cow<'_, str>>, &'static str> {
        match self {
            YamlValue::String(s) => match s.as_str() {
                Ok(text) => Ok(Some(text)),
                // A JSON key with invalid UTF-8 reads with U+FFFD for each bad byte (#4536).
                Err(e) => match json_key_with_replacement_chars(s) {
                    Some(text) => Ok(Some(Cow::Owned(text))),
                    None => Err(e.message()),
                },
            },
            YamlValue::Alias { .. } => {
                if let Some(reason) = self.string_decode_error() {
                    return Err(reason);
                }
                Ok(Some(YamlValue::key_string(self)))
            }
            _ => Ok(Some(Cow::Borrowed(""))),
        }
    }

    /// [`YamlValue::key_string_kind`]: the same spelling the trait default
    /// derives from `decoded_key_str` for every variant (YAML has no raw-span
    /// override, so a decode failure's fallback is `""` either way), but a
    /// *complex* key's `""` is flagged as a fallback too, so two of them
    /// raise on a map build instead of silently merging (#2519). The flag
    /// comes from the same branch that produced the spelling, so a 2+-hop
    /// alias key -- spelled `""` by `key_string`'s single-hop arm -- is
    /// flagged rather than colliding with a genuine `""` key unnoticed.
    fn display_key_kind(&self) -> Option<(Cow<'_, str>, bool)> {
        Some(self.key_string_kind())
    }

    /// Like [`display_key_kind`](Self::display_key_kind), but returns `Err(reason)` when the key
    /// is a string (or alias to a string) whose bytes fail to decode, instead of substituting `""`
    /// (#8511), and does not flag a collection key (`Mapping`/`Sequence`) as a colliding fallback
    /// (step 5e of ADR-0034, #6547): yq mode keeps repeated `""` entries alongside their
    /// `KeyNote::Collection` notes so multiple collection keys (or a collection key beside `""`)
    /// stay distinct. Non-string/unresolved alias keys still return `Ok(Some(("", true)))`, and
    /// JSON-sourced invalid-UTF-8 keys keep #4536's U+FFFD substitution.
    fn display_key_kind_checked(&self) -> Result<Option<(Cow<'_, str>, bool)>, &'static str> {
        match self {
            YamlValue::String(s) => match s.as_str() {
                Ok(text) => Ok(Some((text, false))),
                Err(YamlStringError::InvalidUtf8) => match json_key_with_replacement_chars(s) {
                    Some(text) => Ok(Some((Cow::Owned(text), false))),
                    None => Err(YamlStringError::InvalidUtf8.message()),
                },
                Err(e) => Err(e.message()),
            },
            YamlValue::Alias {
                target: Some(target),
                ..
            } => match target.value() {
                YamlValue::String(s) => match s.as_str() {
                    Ok(text) => Ok(Some((text, false))),
                    Err(YamlStringError::InvalidUtf8) => {
                        match json_key_with_replacement_chars(&s) {
                            Some(text) => Ok(Some((Cow::Owned(text), false))),
                            None => Err(YamlStringError::InvalidUtf8.message()),
                        }
                    }
                    Err(e) => Err(e.message()),
                },
                YamlValue::Alias { .. } => {
                    if let Some(reason) = self.string_decode_error() {
                        return Err(reason);
                    }
                    Ok(Some((Cow::Borrowed(""), true)))
                }
                _ => Ok(Some((Cow::Borrowed(""), true))),
            },
            YamlValue::Mapping(_) | YamlValue::Sequence(_) => Ok(Some((Cow::Borrowed(""), false))),
            _ => Ok(Some((Cow::Borrowed(""), true))),
        }
    }

    /// Only a string key is matched by its text: `field_key_is_named` never matches an alias
    /// key by name and matches a collection key to `""` alone (#4003).
    fn key_is_indexable(&self) -> bool {
        matches!(self, YamlValue::String(_))
    }

    /// The branches of [`YamlValue::key_string_kind`] that spell `""` for want
    /// of a scalar form, as opposed to a `String` (or an alias to one), whose
    /// failure to decode is a different answer.
    fn key_is_complex(&self) -> bool {
        match self {
            YamlValue::String(_) => false,
            YamlValue::Alias {
                target: Some(target),
                ..
            } => !matches!(target.value(), YamlValue::String(_)),
            _ => true,
        }
    }

    /// A mapping or sequence key: yq's text for it is empty (#7292).
    fn key_collapses_as_empty(&self) -> bool {
        matches!(self, YamlValue::Mapping(_) | YamlValue::Sequence(_))
    }

    fn as_object(&self) -> Option<Self::Fields> {
        match self {
            YamlValue::Mapping(fields) => Some(fields.clone()),
            // See `as_str`'s `Alias` arm above (#1191/#1193, PR #1314).
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.as_object())
            }
            _ => None,
        }
    }

    fn as_object_rendered(&self) -> Option<Self::Fields> {
        match self {
            YamlValue::Mapping(fields) => Some(fields.rendered()),
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.as_object_rendered())
            }
            _ => None,
        }
    }

    fn as_object_listed(&self) -> Option<Self::Fields> {
        match self {
            YamlValue::Mapping(fields) => Some(fields.listed()),
            // See `as_str`'s `Alias` arm above (#1191/#1193, PR #1314).
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.as_object_listed())
            }
            _ => None,
        }
    }

    fn as_array(&self) -> Option<Self::Elements> {
        match self {
            YamlValue::Sequence(elements) => Some(*elements),
            // See `as_str`'s `Alias` arm above (#1191/#1193, PR #1314).
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.as_array())
            }
            _ => None,
        }
    }

    fn type_name(&self) -> &'static str {
        match self {
            YamlValue::Null => "null",
            YamlValue::String(s) => {
                // Determine effective type per the YAML 1.2 core schema
                if s.is_unquoted() {
                    if let Ok(str_val) = s.as_str() {
                        return s.resolve_plain_scalar(&str_val).type_name();
                    }
                }
                "string"
            }
            YamlValue::Mapping(_) => "object",
            YamlValue::Sequence(_) => "array",
            // See `as_str`'s `Alias` arm above (#1191/#1193, PR #1314).
            YamlValue::Alias { target, .. } => target.map_or("null", |t| {
                t.resolve_alias_chain().map_or("null", |v| v.type_name())
            }),
            YamlValue::Error(_) => "error",
        }
    }

    fn is_error(&self) -> bool {
        match self {
            YamlValue::Error(_) => true,
            // See `is_null`'s `Alias` arm above (#1193/PR #1314) -- every
            // other typed accessor in this impl resolves the chain before
            // answering; this one hadn't, an inconsistency #1645 code
            // review caught (latent today: neither of this type's two
            // construction sites is reachable behind a real alias, since
            // `YamlIndex::build` already refuses to build an alias it
            // can't resolve, #372). The dangling-target case defaults to
            // `true`, matching `is_null`'s own convention for the same
            // unreachable case, not `false` -- so every accessor in this
            // impl agrees on how a dangling alias is treated.
            YamlValue::Alias { target, .. } => {
                target.is_none_or(|t| t.resolve_alias_chain().is_none_or(|v| v.is_error()))
            }
            _ => false,
        }
    }

    fn error_message(&self) -> Option<&'static str> {
        match self {
            YamlValue::Error(msg) => Some(msg),
            // Kept in sync with `is_error`'s own `Alias` arm just above --
            // a caller that finds `is_error() == true` behind an alias must
            // also be able to read the resolved target's message. The one
            // exception is the same dangling-target case `is_error`
            // documents: `is_error()` reports `true` there (matching
            // `is_null`'s convention) but there is no real message to
            // return, so this falls to `None` -- every caller of this pair
            // already has its own fallback wording for a missing message
            // (e.g. `push_generic_document_validation_error`'s
            // `unwrap_or("malformed value in document")`).
            YamlValue::Alias { target, .. } => {
                target.and_then(|t| t.resolve_alias_chain()?.error_message())
            }
            _ => None,
        }
    }
}

impl<'a, W: AsRef<[u64]> + Clone> DocumentFields for YamlFields<'a, W> {
    type Value = YamlValue<'a, W>;
    type Cursor = YamlCursor<'a, W>;

    #[inline]
    fn is_merge_resolved(&self) -> bool {
        matches!(self.inner, FieldsInner::Merged { .. })
    }

    #[inline]
    fn has_resolvable_merge_key(&self) -> bool {
        if merge_anchor_to_spec() {
            return false;
        }
        let FieldsInner::Merged { entries, index, .. } = &self.inner else {
            return false;
        };
        let mut last_is_merge = false;
        let mut seen_double_lt = false;
        for &(key_cursor, value_cursor) in &entries[*index..] {
            let key_value = key_cursor.value();
            let (name, is_fallback) = key_value.key_string_kind();
            if !is_fallback && name.as_ref() == "<<" {
                if seen_double_lt {
                    // Repeated `"<<"` produces shadows, which `splice_merge` never splices.
                    return false;
                }
                seen_double_lt = true;
                last_is_merge = is_resolvable_merge(key_cursor, value_cursor);
            }
        }
        last_is_merge
    }

    #[inline]
    fn json_merge_view(&self) -> Option<crate::jq::JsonMergeView> {
        match &self.inner {
            FieldsInner::Merged {
                entries,
                views_differ: true,
                first_key,
                index,
            } => yaml_json_merge_view_cold(**first_key, &entries[*index..]),
            _ => None,
        }
    }

    fn uncons(&self) -> Option<(DocumentField<Self::Value, Self::Cursor>, Self)> {
        let (field, rest) = YamlFields::uncons(self)?;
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
        let (field, rest) = YamlFields::uncons(self)?;
        Some((field.key_cursor(), field.value_cursor(), rest))
    }

    /// The key-only walk (#1514), which until #1599 only JSON overrode --
    /// so every YAML key walk went through the trait default, which calls
    /// `uncons` and therefore builds the field's *value* as well. The
    /// `keys`/`keys_unsorted` walkers never look at it.
    fn uncons_key(&self) -> Option<(Self::Value, Self::Cursor, Self)> {
        let (field, rest) = YamlFields::uncons(self)?;
        Some((field.key(), field.key_cursor(), rest))
    }

    #[inline]
    fn try_for_each_member(
        &self,
        mut each: impl FnMut(
            Self::Value,
            Self::Value,
            Self::Cursor,
            Self::Cursor,
        ) -> Result<(), EvalError>,
    ) -> Result<(), EvalError> {
        // YAML's grammar never leaves a member unpaired (`ends_unpaired` is
        // `false`), so there is no tail to check.
        for field in self.clone() {
            each(
                field.key(),
                field.value(),
                field.key_cursor(),
                field.value_cursor(),
            )?;
        }
        Ok(())
    }

    // #1995: `Ok` unconditionally -- YAML's grammar has no equivalent
    // "keys must be strings" rule to enforce (unlike JSON's own
    // `DocumentFields::find` impl, `src/json/light.rs`), so there is
    // nothing for this format's own `find` to ever raise.
    fn find(&self, name: &str) -> Result<Option<Self::Value>, EvalError> {
        Ok(YamlFields::find(self, name))
    }

    fn find_cursor(&self, name: &str) -> Result<Option<Self::Cursor>, EvalError> {
        Ok(YamlFields::find_cursor(self, name))
    }

    /// The walk [`find_cursor`](Self::find_cursor) makes, counted (#4003): what lets the
    /// evaluator see that a mapping is wide and index it. A merge-resolved list is answered
    /// by yq's traversal and is never indexed, so it reports `0`.
    fn find_cursor_counted(&self, name: &str) -> (Result<Option<Self::Cursor>, EvalError>, usize) {
        let FieldsInner::Direct(_) = &self.inner else {
            return (Ok(YamlFields::find_cursor(self, name)), 0);
        };
        let (found, walked) = self.walk_for(name);
        (Ok(found), walked)
    }

    /// The first key of a mapping with no merge key; a merge-resolved list holds entries no
    /// member of the mapping spells, so it has none (#4003).
    fn head_key_cursor(&self) -> Option<Self::Cursor> {
        match &self.inner {
            FieldsInner::Direct(key_cursor) => *key_cursor,
            FieldsInner::Merged { .. } => None,
        }
    }

    fn is_empty(&self) -> bool {
        YamlFields::is_empty(self)
    }
}

impl<'a, W: AsRef<[u64]> + Clone> DocumentElements for YamlElements<'a, W> {
    type Value = YamlValue<'a, W>;
    type Cursor = YamlCursor<'a, W>;

    fn uncons(&self) -> Option<(Self::Value, Self)> {
        YamlElements::uncons(self)
    }

    // Deliberately `uncons_resolved_cursor`, not the inherent
    // `uncons_cursor` (unlike this same impl's other methods, which forward
    // 1:1): the generic jq/yq evaluator (`src/jq/eval_generic.rs`) uses this
    // trait method for arbitrary navigation (`.[n]`, `.[]`, `first`/`last`,
    // ...) and then reads cursor-level properties — `anchor`, `style`,
    // `is_falsy`'s tag check, `line_comment*` — none of which resolve a bare
    // `-` sequence-item wrapper themselves (see `YamlCursor::anchor`'s doc
    // comment: doing so unconditionally there regressed the *streaming*
    // render path, which is why the resolve moved to this one choke point
    // instead). `get_cursor`'s default impl funnels through this too, so
    // `.[n]` on a bare-dash-deferred item gets a correctly-resolved cursor
    // without a separate override (#835).
    fn uncons_cursor(&self) -> Option<(Self::Cursor, Self)> {
        YamlElements::uncons_resolved_cursor(self)
    }

    fn first_dash_comment(&self) -> Option<String> {
        let (raw, _) = self.uncons_raw_cursor()?;
        // Asked of every element of every sequence a write rebuilds, so the cheap probe
        // goes first: almost no item carries a comment, and only then is the structural
        // test worth making. It is the cursor-route writer's own (`wrapper_comment`): the
        // comment is the wrapper's only when the item really was a bare `-` whose value
        // deferred, i.e. resolving it moves the cursor.
        let comment = raw.line_comment_raw()?;
        (raw.bp_position() != raw.resolve_bare_seq_item().bp_position())
            .then(|| comment.to_string())
    }

    fn get(&self, index: usize) -> Option<Self::Value> {
        YamlElements::get(self, index)
    }

    fn is_empty(&self) -> bool {
        YamlElements::is_empty(self)
    }

    fn head_id(&self) -> Option<(usize, usize)> {
        self.element_cursor
            .map(|c| (c.node_id(), c.document_token()))
    }

    /// The list stands at the raw element node (a block item's `-` wrapper,
    /// not the value `uncons_cursor` resolves it to), which is the node
    /// `head_id` names, and a cursor is `(text, index, bp_pos)`.
    fn at_head_id(&self, id: usize) -> Option<Self> {
        let cursor = self.element_cursor?.at_node_id(id)?;
        Some(YamlElements {
            element_cursor: Some(cursor),
        })
    }
}

// ============================================================================
// YAML Streaming Helpers
// ============================================================================

/// The literal character width of a block-sequence item's `- ` prefix
/// (dash + one ASCII space) — always exactly 2 literal ASCII bytes,
/// independent of the configured `indent_spaces`/`unit` (`-I`/`--tab`).
/// Real yq's "compact" form for a sequence item whose value is a
/// non-empty mapping/sequence aligns the value's own continuation lines
/// under this width, not under `indent_spaces` (verified against `yq`
/// v4.53.3 with `-I1` through `-I6`: the alignment never moves, only the
/// sequence item's *own* indent does).
///
/// This offset is always written as literal `' '` characters directly —
/// never fed through [`write_yaml_indent`]'s `unit`-repetition — because
/// `- ` itself is always literal ASCII regardless of `unit`; under
/// `--tab` (`unit == '\t'`), multiplying this width by `unit` would
/// literally double-tab the continuation instead of producing a 2-column
/// visual offset. See `stream_yaml_value`'s `Sequence` block-style arm
/// and `stream_yaml_sequence`'s `extra_spaces` parameter (#785).
const COMPACT_DASH_WIDTH: usize = 2;

/// Check if a cursor points to a non-empty container.
///
/// Uses `is_container()` + `first_child()` directly rather than `cursor.value()`:
/// for a mapping, `value()` builds the merge-resolved field list via
/// `resolve_merge_keys` (a `Vec`/`BTreeMap` walk decoding every field), just to
/// answer a question `first_child()` alone already answers. Emptiness is
/// still checked against the raw (merge-unaware) field walk, not
/// `resolve_merge_keys`'s merged view: `stream_yaml_value` writes mappings
/// from the raw walk (#712), so a mapping whose only field is an
/// unresolvable `<<` must still be treated as non-empty here, or it would
/// wrongly take the empty-mapping `"{}"` shortcut instead of rendering its
/// literal `<<` field.
///
/// Does **not** resolve a bare `-` sequence-item wrapper itself (unlike
/// [`YamlCursor::anchor`]/`style`/`explicit_tag`/`line_comment*`, which all
/// do internally) — this runs once per rendered node on this crate's
/// flagship `yq` streaming path, and most nodes are mapping field values,
/// which can never be sequence-item wrappers in the first place; paying
/// [`YamlCursor::resolve_bare_seq_item`]'s cost here unconditionally
/// measured as a ~2x streaming regression on a mapping-heavy corpus. Every
/// caller is therefore responsible for handing this an already-resolved
/// cursor: [`YamlElements::uncons_resolved_cursor`] does that once, at the
/// point a sequence item's cursor is extracted, rather than re-resolving it
/// on every check (#835).
fn is_yaml_cursor_container<W: AsRef<[u64]>>(cursor: &YamlCursor<'_, W>) -> bool {
    cursor.is_container() && cursor.first_child().is_some()
}

/// Whether a mapping field's value is a deferred value that materialized as
/// nothing at all - a sibling key follows at the same or lower indent, or
/// EOF (issue #765).
///
/// Deliberately checks the resolved value's *text*, not general semantic
/// nullness - a folded scalar continuation that merely *reads* as null
/// (`a: # c\n  null`) is semantically null too, but real `yq` places its
/// comment after the folded value instead of right after the key, a
/// different, unhandled case this must not swallow. Also deliberately does
/// not use `YamlCursor::raw_bytes()`: for exactly this deferred-and-absent
/// shape, the value's recorded text position aliases onto whatever follows
/// in the source (e.g. the next sibling key's own text), so `raw_bytes()`
/// reads that unrelated text instead of reporting emptiness. `value()`'s
/// `String`/`Null` classification does not have that problem.
///
/// Takes an already-resolved `YamlValue`, not a `YamlCursor` (#1114):
/// `write_deferred_value`/`write_yaml_child_inline` both classify absence
/// and then, unconditionally on the common (non-absent) path, resolve the
/// same cursor a second time via `stream_yaml_value`'s own internal
/// `value()` call. Threading the already-resolved value through both, via
/// this and [`YamlCursor::stream_yaml_value_at`], removes that redundant
/// resolve entirely rather than just moving it.
fn is_deferred_value_absent_at<W: AsRef<[u64]>>(value: &YamlValue<'_, W>) -> bool {
    match value {
        YamlValue::Null => true,
        YamlValue::String(s) => s.is_unquoted() && s.as_str().map_or(true, |t| t.is_empty()),
        _ => false,
    }
}

/// Writes a value's anchor and/or explicit tag on the current line, with a
/// leading space when either is present -- the part of a deferred value's
/// rendering shared by the scalar/absent-value branch (`write_deferred_value`)
/// and the container-value branch of `stream_yaml_value`'s block-style loop
/// (#1132; previously duplicated by hand in the latter, which dropped the
/// tag entirely and mis-placed the anchor after a key comment).
///
/// Verified against yq v4.53.3: ` &anchor` then ` !!tag` on the *current*
/// line (the line the key's own `:` is on) -- #1077's original rule.
///
/// A mapping key's own trailing comment (#1132) is a different ordering --
/// comment, then a newline, then the anchor/tag on their own line at
/// *absolute column 0* (not the key's own indent, confirmed even when the
/// key itself is nested) -- handled inline at `stream_yaml_value`'s own
/// call site instead, the only one of this function's four original
/// callers that ever had a comment to place (#1828): baking that shape in
/// here meant three call sites always passed `None` for it, each carrying
/// a comment in this function's own doc explaining why. That call site now
/// reaches this same rendering through [`write_anchor_tag_sep`] with a
/// `'\n'` separator, rather than its own open-coded copy (#1448).
fn write_anchor_tag<Out: core::fmt::Write>(
    out: &mut Out,
    anchor: Option<&str>,
    tag: Option<&str>,
) -> core::fmt::Result {
    write_anchor_tag_sep(out, ' ', anchor, tag)
}

/// [`write_anchor_tag`] with the leading separator spelled out.
///
/// Every caller writes `&anchor`, then ` !!tag` if both are present, and
/// nothing at all when neither is -- what differs is only what precedes it.
/// The one caller that passes `'\n'` is a block mapping field whose key
/// carried a trailing `#` comment (#1132/#1828): the comment has just been
/// written, so the anchor/tag cannot share that line and go to column 0 on
/// the next one. Open-coding that single difference left a near-verbatim
/// copy of this body inline (#1448); parameterising the separator is the
/// whole of it.
fn write_anchor_tag_sep<Out: core::fmt::Write>(
    out: &mut Out,
    separator: char,
    anchor: Option<&str>,
    tag: Option<&str>,
) -> core::fmt::Result {
    if anchor.is_some() || tag.is_some() {
        out.write_char(separator)?;
    }
    if let Some(anchor) = anchor {
        out.write_char('&')?;
        out.write_str(anchor)?;
        if tag.is_some() {
            out.write_char(' ')?;
        }
    }
    if let Some(tag) = tag {
        out.write_str(tag)?;
    }
    Ok(())
}

/// Writes a possibly-absent value's anchor, explicit tag, and (if not
/// absent) its own rendering -- shared by the mapping-field and
/// sequence-item branches of `stream_yaml_value`'s block-style loops,
/// which differ only in what precedes this (a `:` vs a `-`, already
/// written by the caller).
///
/// A leading separator space is only written when something actually
/// follows -- an anchor, a tag, or a real value -- matching real yq's own
/// bare rendering byte-for-byte (`a:`/`-`, not `a: `/`- `, when nothing
/// does) (#1077). A tag is written directly here only in the absent case;
/// when the value isn't absent, `stream_yaml_value`'s own scalar dispatch
/// below writes it as usual, so writing it here too would duplicate it --
/// this is what an earlier draft of #1077's fix got wrong, silently
/// dropping a no-anchor explicit tag on an absent value instead (found by
/// review before merge).
///
/// `child_indent` is pre-computed by the caller rather than derived here
/// from a bare `indent` (#1485): a mapping field's own deferred value
/// steps by an ordinary `deeper_yaml_indent`, but a sequence item's steps
/// by `compact_yaml_indent` instead -- every `- ` item is individually
/// "compact" in real yq, deferred scalar values included (confirmed live:
/// `- |\n    hello` puts `hello` 2 columns past the dash's own indent, not
/// a full `indent_spaces` step past it) -- and this one function is
/// shared by both callers, so it takes whichever its caller already knows
/// is right instead of guessing.
fn write_deferred_value<Out: core::fmt::Write, W: AsRef<[u64]>>(
    out: &mut Out,
    value: &YamlCursor<'_, W>,
    child_indent: &str,
    parent_col: usize,
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
) -> StreamResult {
    // Same container short-circuit as `write_yaml_child_inline` (#1448):
    // `value()` -- and so `resolve_merge_keys` -- is not worth running for a
    // shape `is_deferred_value_absent_at` can only ever answer `false` for.
    //
    // #1114: resolved (at most) once here rather than once for the absence
    // check and again, unconditionally, inside `stream_yaml_value` on the
    // common (non-absent) path -- `resolved` is threaded into both
    // `is_deferred_value_absent_at` and `stream_yaml_value_at` below.
    let resolved = if value.is_container() {
        None
    } else {
        Some(value.value())
    };
    let absent = resolved.as_ref().is_some_and(is_deferred_value_absent_at);
    let anchor = value.anchor();
    // #1114 review, closed by #2617: `explicit_tag()` used to re-resolve
    // `self.value()` internally (to check for `YamlValue::Alias`), paying
    // for a second resolve on this `absent` branch even though `resolved`
    // was already in hand. `explicit_tag_at` takes the already-resolved
    // value directly instead.
    //
    // #4088: a *flow* container value is the other case that writes its tag
    // here -- `stream_yaml_value_at`'s `Array`/`Object` arms never do (only
    // its scalar arms write theirs), so `a: !!seq [1]` lost the tag. A block
    // container never reaches this function (both callers route it to their
    // own anchor/tag branch), and `resolved` is `None` for a container, so
    // `explicit_tag_at(None)` skips the resolve.
    let tag = if absent || value.is_container() {
        value.explicit_tag_at(resolved.as_ref())
    } else {
        None
    };
    write_anchor_tag(out, anchor, tag)?;
    if !absent {
        // Neither `write_anchor_tag` nor the anchor/tag it may have
        // just written know a value follows -- exactly one separator space
        // always belongs here regardless of whether anchor/tag were
        // present (`: value` or `: &anchor value`), matching the original,
        // un-extracted logic's `|| !absent` conditions byte-for-byte.
        out.write_char(' ')?;
        value.stream_yaml_value_at(
            resolved,
            out,
            child_indent,
            indent_spaces,
            unit,
            sort_keys,
            false,
            None,
            Some(child_indent.chars().count().saturating_sub(parent_col)),
            false,
            &mut None,
        )?;
    }
    Ok(())
}

/// Write `width` copies of `unit` as indentation (`unit` is `' '` for
/// space-indented output, `'\t'` for `--tab`). JSON-only: `stream_yaml_value`
/// and `stream_yaml_sequence` build their own indent *strings* instead (see
/// [`deeper_yaml_indent`]) since a real-yq "compact" block-sequence item's
/// continuation offset can't always be expressed as a pure repetition count
/// once a normal `unit`-based nesting step follows a compact one - the two
/// have to interleave in the exact chronological order they were nested,
/// which a `(width: usize, extra: usize)` pair collapses into a fixed
/// unit-then-extra order regardless of which happened first (#785).
fn write_yaml_indent<Out: core::fmt::Write>(
    out: &mut Out,
    width: usize,
    unit: char,
) -> core::fmt::Result {
    for _ in 0..width {
        out.write_char(unit)?;
    }
    Ok(())
}

/// One block level deeper than `indent`, as go-yaml's emitter opens a child
/// under a mapping value (#1881).
///
/// The result is `indent` extended with `unit` up to the smallest multiple of
/// `indent_spaces` strictly greater than its width. This is the ordinary
/// (non-compact) nesting step of the YAML writers (#785); a compact `- ` item
/// adds a literal two spaces instead.
///
/// For an `indent` whose width is already a multiple of `indent_spaces` (every
/// indent outside a compact block-sequence chain) that is exactly
/// `indent_spaces` more copies of `unit` (`indent_spaces == 0` adds nothing: a
/// zero-width indent has no multiples to round up to, and the writers never
/// pass it for block output). After compact steps the width is
/// `2 * depth`, not a multiple, and the child snaps to the next multiple above
/// it -- which is why real yq's columns are not monotonic in `-I` there
/// (`- - b:` / `c:` sits at 6, 6, 8, 5, 6 for `-I=2..6`).
pub fn deeper_yaml_indent(indent: &str, indent_spaces: usize, unit: char) -> String {
    let width = indent.chars().count();
    let step = if indent_spaces == 0 {
        0
    } else {
        indent_spaces * (width / indent_spaces + 1) - width
    };
    let mut next = String::with_capacity(indent.len() + step);
    next.push_str(indent);
    for _ in 0..step {
        next.push(unit);
    }
    next
}

/// Build a new YAML block-style indent string for a real-yq "compact"
/// block-sequence item's continuation lines: [`COMPACT_DASH_WIDTH`] more
/// literal ASCII spaces appended to `indent`, regardless of `unit` - `- `
/// is always exactly that many literal bytes wide, independent of the
/// configured indent character (#785).
fn compact_yaml_indent(indent: &str) -> String {
    let mut next = String::with_capacity(indent.len() + COMPACT_DASH_WIDTH);
    next.push_str(indent);
    for _ in 0..COMPACT_DASH_WIDTH {
        next.push(' ');
    }
    next
}

/// The collection a mapping key is, if it is one: a block collection is the key
/// node itself, and a flow collection stands inside a node of its own.
fn key_collection<W: AsRef<[u64]>>(own_key: YamlCursor<'_, W>) -> Option<YamlCursor<'_, W>> {
    let content = if own_key.is_container() {
        Some(own_key)
    } else {
        own_key.first_child().filter(YamlCursor::is_container)
    };
    content.filter(|key| !key.is_alias())
}

/// The name to anchor a copy of the node at `target` with, a node before the result's root that is
/// written in place of an alias. A node holding aliases of its own is written once with an anchor
/// and named by later aliases in the result: a chain of nodes naming the last twice would otherwise
/// be written 2^depth times (#7224). The anchor is a name the result does not use (`give_name`):
/// `anchor_name`, or that name with a suffix. `None` for a node that holds no alias. Call just
/// before writing the node, and only when [`alias_floor::named`] has no name for it yet.
fn name_copy<W: AsRef<[u64]>>(
    index: &YamlIndex<W>,
    anchor_name: &str,
    target: usize,
) -> Option<alloc::rc::Rc<str>> {
    let close = index.bp().find_close(target)?;
    if !index.has_alias_between(target, close) {
        return None;
    }
    alias_floor::give_name(anchor_name, target, |spans| {
        let spans = spans.unwrap_or_else(|root| {
            alloc::vec![(root, index.bp().find_close(root).unwrap_or(root))]
        });
        spans
            .into_iter()
            .flat_map(|(open, close)| index.anchor_names_between(open, close))
            .collect()
    })
}

/// The key a mapping field is written as when it is a collection: the collection and its
/// properties. That is [`key_collection`], or, for an alias key whose anchor is not in the result
/// (#8492), the collection it names, without that anchor (#8697): its text is empty, which would be
/// written as `""`. A copy that [`name_copy`] names carries that anchor, and a later key naming the
/// same node is none of these: the alias writer writes it as `*name`.
fn written_key_collection<W: AsRef<[u64]>>(
    own_key: YamlCursor<'_, W>,
) -> Option<(YamlCursor<'_, W>, String)> {
    if let Some(collection) = key_collection(own_key) {
        return Some((collection, key_collection_properties(own_key, collection)));
    }
    let anchor_name = own_key.alias()?;
    let target = own_key
        .index
        .get_alias_target(own_key.bp_pos)
        .filter(|&target| alias_floor::outside(target) && alias_floor::named(target).is_none())?;
    let cursor = YamlCursor::new(own_key.index, own_key.text, target);
    let collection = key_collection(cursor)?;
    let mut properties = String::new();
    if let Some(name) = name_copy(own_key.index, anchor_name, target) {
        properties.push('&');
        properties.push_str(&name);
    }
    if let Some(tag) = cursor
        .explicit_tag_at(None)
        .or_else(|| collection.explicit_tag_at(None))
    {
        if !properties.is_empty() {
            properties.push(' ');
        }
        properties.push_str(tag);
    }
    Some((collection, properties))
}

/// A collection key's properties as written (`&a !!seq`). They sit on the key's
/// own node, or on the collection inside it.
fn key_collection_properties<W: AsRef<[u64]>>(
    own_key: YamlCursor<'_, W>,
    collection: YamlCursor<'_, W>,
) -> String {
    let anchor = own_key.anchor().or_else(|| collection.anchor());
    let tag = own_key
        .explicit_tag_at(None)
        .or_else(|| collection.explicit_tag_at(None));
    let mut properties = String::new();
    if let Some(anchor) = anchor {
        properties.push('&');
        properties.push_str(anchor);
    }
    if let Some(tag) = tag {
        if !properties.is_empty() {
            properties.push(' ');
        }
        properties.push_str(tag);
    }
    properties
}

/// Write a mapping field's key.
///
/// A key anchor (`&k key: 1`) is written first, mirroring
/// `write_yaml_child_inline`'s own `&anchor ` prefix for a *value*'s
/// anchor (#763) -- #1352: the parser already records a key anchor
/// (`Parser::record_key_anchor`), but this writer never asked for it, so
/// `&k key: 1` round-tripped as plain `key: 1` even on identity output.
/// This is the cursor-streaming path only; the DOM write path (`=`, `|=`,
/// `del()`, `-P`, `--arg`) still drops a key's anchor -- see #2598.
///
/// An explicit source tag (`!!str`, `!custom`, …) is preserved verbatim,
/// matching real `yq` (#224). Otherwise, a literal (unquoted) `<<` merge
/// key is tagged with `!!merge `, again matching real yq (a quoted `"<<"`
/// is an ordinary string key and gets no tag — verified against yq
/// v4.53.3).
fn write_yaml_field_key<W: AsRef<[u64]>, Out: core::fmt::Write>(
    out: &mut Out,
    field: YamlField<'_, W>,
    flow: bool,
    sort_keys: bool,
) -> StreamResult {
    // #8684: a collection key in a flow mapping is `? [a] : v`, or `&k []: v` when it is empty, as
    // in yq. Its text is empty, which would be written as `""`, and an alias to its anchor would
    // then read back as that. A block mapping's collection key is `write_yaml_block_field_key`'s.
    if flow {
        if let Some((collection, properties)) = written_key_collection(field.key_cursor()) {
            let empty = collection.first_child().is_none();
            if !empty {
                out.write_str("? ")?;
            }
            if !properties.is_empty() {
                out.write_str(&properties)?;
                out.write_char(' ')?;
            }
            collection.stream_yaml_value(out, "", 0, ' ', sort_keys, false)?;
            if !empty {
                out.write_char(' ')?;
            }
            return Ok(());
        }
    }
    // #5469: an alias used as a key stays an alias, as a value does (#712). yq writes a space
    // before the `:` in block context (`*a : 1`), where a `:` straight after the name would read
    // as part of it, and none in flow context (`{*a: 1}`).
    let mut key_cursor = field.key_cursor();
    if let Some(name) = key_cursor.alias() {
        // #8492: a key alias whose anchor is not in the result is written as the key it names, as
        // a value alias is (`stream_yaml_value_at`'s `Alias` arm), without that key's anchor.
        match key_cursor
            .index
            .get_alias_target(key_cursor.bp_pos)
            .filter(|&target| alias_floor::outside(target))
        {
            Some(target) => match alias_floor::named(target) {
                // A collection already written for this result stays an alias, to the name it was
                // written under (#7224, #8697).
                Some(given) => {
                    out.write_char('*')?;
                    out.write_str(&given)?;
                    if !flow {
                        out.write_char(' ')?;
                    }
                    return Ok(());
                }
                None => key_cursor = YamlCursor::new(key_cursor.index, key_cursor.text, target),
            },
            None => {
                out.write_char('*')?;
                out.write_str(name)?;
                if !flow {
                    out.write_char(' ')?;
                }
                return Ok(());
            }
        }
    } else if let Some(anchor) = key_cursor.anchor() {
        out.write_char('&')?;
        out.write_str(anchor)?;
        out.write_char(' ')?;
    }
    let key = key_cursor.value();
    if let YamlValue::String(s) = &key {
        // #2619: `key_cursor.value()` is `key`, already matched `String` just above, so `None`
        // skips a second resolve.
        if let Some(tag) = key_cursor.explicit_tag_at(None) {
            out.write_str(tag)?;
            out.write_char(' ')?;
        } else if matches!(s, YamlString::Unquoted { .. })
            && matches!(s.as_str(), Ok(v) if v == "<<")
        {
            out.write_str("!!merge ")?;
        }
        // #6443: a key that is an empty plain scalar (`&a : 1`, `? ` / `: 1`) is written single-quoted
        // by go-yaml's emitter, which cannot leave a simple key empty; an empty plain value stays bare.
        if matches!(s, YamlString::Unquoted { .. }) && matches!(s.as_str(), Ok(v) if v.is_empty()) {
            return Ok(out.write_str("''")?);
        }
        // The index's own flag, so a JSON object key is written the way yq
        // writes a string it decoded from JSON (#3575). A JSON key always
        // parses as `YamlString::DoubleQuoted`, which is the variant that flag
        // now changes; it used to be hardcoded `false` because the only variant
        // it touched was `Unquoted`, which a JSON key never is.
        stream_yaml_string_value(
            out,
            s,
            key_cursor.index.canonicalize_numbers(),
            true,
            None,
            flow,
        )
    } else {
        stream_yaml_nonstring_key(out, &key)
    }
}

/// [`write_yaml_field_key`] for a block mapping's entry, which also writes a JSON-sourced key
/// that go-yaml gives `? ` explicit-key syntax (#3587) -- one with a line break, or longer
/// than 128 bytes -- followed by the line break and `indent` that put the `:` at the
/// mapping's own column. Returns whether it did, so the caller starts a container value
/// on the `: ` line. A genuine YAML key keeps the style it was written in.
///
/// The key is decoded once either way: this stands in for the JSON branch of
/// [`stream_yaml_string_value`].
fn write_yaml_block_field_key<W: AsRef<[u64]>, Out: core::fmt::Write>(
    out: &mut Out,
    field: YamlField<'_, W>,
    indent: &str,
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
) -> Result<bool, StreamFailure> {
    // #6496: a key that is a collection (`? - p`, `? {a: 1}`) is written as the key node it is, after
    // `? ` and with its lines one step in, as yq writes it. The text of such a key is empty, which
    // `write_yaml_field_key` would write as `""`.
    if let Some((key_cursor, properties)) = written_key_collection(field.key_cursor()) {
        // An empty `[]` or `{}` is a simple key, which yq writes without the `? `.
        if key_cursor.first_child().is_none() {
            if !properties.is_empty() {
                out.write_str(&properties)?;
                out.write_char(' ')?;
            }
            key_cursor.stream_yaml_value(out, indent, indent_spaces, unit, sort_keys, false)?;
            return Ok(false);
        }
        // The `?` and the blanks that put a block key's first line at the column its other lines
        // stand at (`?   - p` under `-I=4`, `? - p` inside a compact sequence entry); a flow key has
        // one line, and one blank, as is a block key whose properties take the line.
        let child_indent = deeper_yaml_indent(indent, indent_spaces, unit);
        let flow = key_cursor.style() == "flow";
        // #6738: with no room for a blank between the `?` and the column the key's other lines
        // stand at (`-I=3` inside a compact sequence entry, or `--tab` where space padding cannot
        // align with `\t` continuation lines, #8797), the block key starts on a line of its own,
        // as yq's does: `? - a` would put its first line off the column of the rest.
        let lead_blanks = if flow || !properties.is_empty() {
            1
        } else if unit != ' ' {
            0
        } else {
            explicit_key_lead_blanks(indent, &child_indent)
        };
        out.write_char('?')?;
        if lead_blanks == 0 {
            out.write_char('\n')?;
            out.write_str(&child_indent)?;
        } else {
            for _ in 0..lead_blanks {
                out.write_char(' ')?;
            }
        }
        if !properties.is_empty() {
            out.write_str(&properties)?;
            if flow {
                out.write_char(' ')?;
            } else {
                // Properties before a block collection stand on a line of their own, as in yq's
                // output (`? &a` / `  - p`): on the `?` line the collection's `-` would read as
                // part of them.
                out.write_char('\n')?;
                out.write_str(&child_indent)?;
            }
        }
        key_cursor.stream_yaml_value(out, &child_indent, indent_spaces, unit, sort_keys, !flow)?;
        out.write_char('\n')?;
        out.write_str(indent)?;
        return Ok(true);
    }
    if field.key_cursor().index.canonicalize_numbers() {
        if let YamlValue::String(s @ YamlString::DoubleQuoted { .. }) = field.key() {
            if let Ok(decoded) = s.as_str() {
                if !go_yaml_key_is_simple(&decoded) {
                    let child_indent = deeper_yaml_indent(indent, indent_spaces, unit);
                    if let Some(scalar) =
                        go_yaml_explicit_key_scalar(&decoded, &child_indent, indent_spaces)
                    {
                        out.write_str("? ")?;
                        out.write_str(&scalar)?;
                        out.write_char('\n')?;
                        out.write_str(indent)?;
                        return Ok(true);
                    }
                }
                // A JSON key has no anchor or tag: go-yaml's choice for the text decoded above.
                // (A line break would have been an explicit key above.)
                match write_go_yaml_string(out, &decoded, false) {
                    Some(written) => written?,
                    None => write_go_yaml_double_quoted(out, &decoded)?,
                }
                return Ok(false);
            }
        }
    }
    // #7032, #5450: a key written as a literal or folded block scalar (`? |-`, `? >`) cannot stand
    // as a simple key, so yq writes it as the explicit key it came as when its text has a line
    // break or is longer than 128 bytes, and double-quoted when it is one short line, with the
    // anchor and tag it carries either way.
    if let YamlValue::String(
        s @ (YamlString::BlockLiteral { .. } | YamlString::BlockFolded { .. }),
    ) = field.key()
    {
        if let Ok(decoded) = s.as_str() {
            if go_yaml_key_is_simple(&decoded) {
                let own_key = field.key_cursor();
                if let Some(anchor) = own_key.anchor() {
                    out.write_char('&')?;
                    out.write_str(anchor)?;
                    out.write_char(' ')?;
                }
                if let Some(tag) = own_key.explicit_tag_at(None) {
                    out.write_str(tag)?;
                    out.write_char(' ')?;
                }
                write_go_yaml_double_quoted(out, &decoded)?;
                return Ok(false);
            }
            let child_indent = deeper_yaml_indent(indent, indent_spaces, unit);
            // The key keeps its block style, also when it is only too long to be simple.
            let block_digit = child_indent
                .chars()
                .count()
                .saturating_sub(indent.chars().count());
            let folded = matches!(s, YamlString::BlockFolded { .. });
            if let Some(scalar) = go_yaml_block_scalar(&decoded, folded, &child_indent, block_digit)
                .or_else(|| go_yaml_explicit_key_scalar(&decoded, &child_indent, indent_spaces))
            {
                write_explicit_scalar_key(out, field, &scalar, indent)?;
                return Ok(true);
            }
        }
    }
    write_yaml_field_key(out, field, false, false)?;
    Ok(false)
}

/// How many blanks follow the `?` or the `:` of an explicit key before the block collection that
/// starts on its line (#6738): the column `child_indent` puts the collection's other lines at, less
/// the key's own column and the `?`/`:` character. `0` is no room: yq starts the collection on a
/// line of its own then, as `?- a` and `:- 1` would not be a collection. One definition for the
/// key and the value, which must agree (a mapping's column is `indent`, rounded up to the step by
/// [`deeper_yaml_indent`] for `child_indent`, so inside a `- ` item it is not one step in).
fn explicit_key_lead_blanks(indent: &str, child_indent: &str) -> usize {
    child_indent
        .chars()
        .count()
        .saturating_sub(indent.chars().count() + 1)
}

/// [`write_yaml_block_field_key`] for a document that might hold a key over 128 bytes: a key
/// written in YAML takes go-yaml's explicit form just the same when its decoded value is over
/// 128 bytes or holds a line break (#4950), in the spelling it was written in. Returns whether it
/// did, as the writer it wraps does.
///
/// A key's source span of 128 bytes or less without a backslash cannot decode to more or to a
/// break, and a plain key's span is known without a scan, so a short key goes on to the ordinary
/// writer.
/// Writes a mapping key as an explicit one, `? <properties><scalar>` and the line break that
/// leads back to `indent` for the `:` line, for a key whose scalar the caller has already spelled
/// (#6075, #4913). The key's own anchor and tag come first, as `write_yaml_field_key` writes them.
fn write_explicit_scalar_key<W: AsRef<[u64]>, Out: core::fmt::Write>(
    out: &mut Out,
    field: YamlField<'_, W>,
    scalar: &str,
    indent: &str,
) -> core::fmt::Result {
    out.write_str("? ")?;
    if let Some(anchor) = field.key_cursor().anchor() {
        out.write_char('&')?;
        out.write_str(anchor)?;
        out.write_char(' ')?;
    }
    if let Some(tag) = field.key_cursor().explicit_tag_at(None) {
        out.write_str(tag)?;
        out.write_char(' ')?;
    }
    out.write_str(scalar)?;
    out.write_char('\n')?;
    out.write_str(indent)
}

#[inline(never)]
fn write_yaml_block_field_key_checked<W: AsRef<[u64]>, Out: core::fmt::Write>(
    out: &mut Out,
    field: YamlField<'_, W>,
    indent: &str,
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
) -> Result<bool, StreamFailure> {
    // An alias key is written as `*name` however long its target is (#5469).
    if !field.key_cursor().index.canonicalize_numbers() && !field.key_cursor().is_alias() {
        if let YamlValue::String(s) = field.key() {
            // #6075: a source single-quoted key with an empty line keeps its quotes across the
            // break, written after `? ` with the continuation one step in (`? 'k<LF><LF>  z'`),
            // as yq's emitter does for a key that holds a line break.
            if matches!(s, YamlString::SingleQuoted { .. }) && s.may_hold_line_feed() {
                if let Ok(decoded) = s.as_str() {
                    let child_indent = deeper_yaml_indent(indent, indent_spaces, unit);
                    if let Some(scalar) = go_yaml_single_quoted_line_feed(&decoded, &child_indent) {
                        write_explicit_scalar_key(out, field, &scalar, indent)?;
                        return Ok(true);
                    }
                }
            }
            // #4913: a key that holds U+2028 or U+2029 has a break, so it is no simple key either
            // (`? 'x<LS>y'`); it is written as the explicit key the write route writes, with its
            // own anchor and tag.
            if matches!(s, YamlString::SingleQuoted { .. }) && s.may_hold_unicode_line_separator() {
                if let Ok(decoded) = s.as_str() {
                    let child_indent = deeper_yaml_indent(indent, indent_spaces, unit);
                    if !decoded.contains('\n') {
                        if let Some(scalar) =
                            go_yaml_unicode_separator_scalar(&decoded, &child_indent, indent_spaces)
                        {
                            write_explicit_scalar_key(out, field, &scalar, indent)?;
                            return Ok(true);
                        }
                    }
                }
            }
            // A double-quoted key keeps its style (`? "x\L y"`): go-yaml spells the separator as an
            // escape there, and the key is still no simple key.
            if matches!(s, YamlString::DoubleQuoted { .. })
                && s.raw_bytes().iter().any(|&b| matches!(b, 0xE2 | b'\\'))
                && s.as_str()
                    .is_ok_and(|decoded| decoded.contains(['\u{2028}', '\u{2029}']))
            {
                out.write_str("? ")?;
                write_yaml_field_key(out, field, false, false)?;
                out.write_char('\n')?;
                out.write_str(indent)?;
                return Ok(true);
            }
            // A break is spelled as an escape in a one-line key, so it takes a backslash.
            let long = match s {
                YamlString::Unquoted { start, end, .. } => end.saturating_sub(start) > 128,
                _ => {
                    let raw = s.raw_bytes();
                    raw.len() > 128 || raw.contains(&b'\\')
                }
            };
            // (#7032, #5450: a literal or folded block key keeps its block style, which
            // `write_yaml_block_field_key` writes.)
            if long
                && !matches!(
                    s,
                    YamlString::BlockLiteral { .. } | YamlString::BlockFolded { .. }
                )
                && s.as_str()
                    .is_ok_and(|decoded| !go_yaml_key_is_simple(&decoded))
            {
                out.write_str("? ")?;
                write_yaml_field_key(out, field, false, false)?;
                out.write_char('\n')?;
                out.write_str(indent)?;
                return Ok(true);
            }
        }
    }
    write_yaml_block_field_key(out, field, indent, indent_spaces, unit, sort_keys)
}

/// Write a child value that is always inline (flow-style mapping/sequence
/// entries), prefixing its anchor if it has one.
///
/// `flow_indent` is the container's own indent and indent width when it sits in block output
/// (`None` for a flow collection nested in another, which is written with the indent `0` that
/// forces flow style, or a `-I0` run): a scalar holding U+2028 or U+2029 is written as the
/// multi-line single-quoted scalar yq's emitter gives it, which needs the column after the break
/// (#4865). Handing a nested collection its indent would also hand it a nonzero indent width, and
/// a block-looking pair inside flow (`[k: [c]]`) would stop being forced into braces.
fn write_yaml_child_inline<W: AsRef<[u64]>, Out: core::fmt::Write>(
    out: &mut Out,
    value: YamlCursor<'_, W>,
    unit: char,
    sort_keys: bool,
    flow_indent: Option<(&str, usize)>,
) -> StreamResult {
    if let Some(anchor) = value.anchor() {
        out.write_char('&')?;
        out.write_str(anchor)?;
        out.write_char(' ')?;
    }
    // Computed once and reused below: a container value's tag is written
    // here (its own `stream_yaml_value` dispatch doesn't write one), and an
    // absent value's tag must *also* be written here, since the early
    // `''`-synthesis return below skips straight past that same dispatch --
    // including its scalar arm, which is the only other place a tag would
    // otherwise get written (verified live: `{a: &anc !!str 1}` already
    // round-trips its tag correctly through that arm, so this check must
    // stay container-or-absent-only or a *non-absent* scalar's tag would be
    // written twice). Review found the absent half of this missing: an
    // early build of this fix gated the tag write on `is_container()` alone,
    // so a tagged *and* absent value (`{a: !!str , b: 1}`) silently lost its
    // tag entirely -- worse than before this fix existed, when the absent
    // case had no special handling at all and fell through to the scalar
    // dispatch, which at least preserved the tag (with the wrong `""` quote
    // style this fix corrects below).
    // `is_container()`, not `is_yaml_cursor_container` (which excludes an
    // *empty* container): `{a: &anc !!mytag {}}` drops its tag today too,
    // same bug, and there's no separate scalar dispatch for an empty
    // container to collide with.
    //
    // `resolved`/`absent` are derived only once the value is known *not* to
    // be a container, which is pure saving: `value()` (below), on a
    // mapping, runs `resolve_merge_keys` -- a walk over every field,
    // allocating, even with no `<<` key present. #1448 asked for this to be
    // benchmarked before being changed; a probe with the check removed
    // outright measured 11.4% on a flow-heavy 4 MB document, of which this
    // recovers 3.0%.
    //
    // The safety of hard-coding `None`/`false` for a container is a
    // property of `value()`, *not* of the predicate: `value()`
    // short-circuits `is_container()` and returns `Sequence`/`Mapping`
    // before it can reach any other arm, so `is_deferred_value_absent_at`
    // was already returning `false` for every container's resolved value.
    // (The predicate itself answers `true` for `Null`, so "it only says yes
    // for an empty unquoted string" would be the wrong reason -- review
    // caught that phrasing here.)
    let container = value.is_container();
    // #1114: resolved (at most) once here rather than once for the absence
    // check and again, unconditionally, inside `stream_yaml_value` on the
    // common (non-absent) path below -- see `write_deferred_value`'s own
    // identical fix for the full rationale.
    let resolved = if container { None } else { Some(value.value()) };
    let absent = resolved.as_ref().is_some_and(is_deferred_value_absent_at);
    let mut tagged = false;
    if container || absent {
        // #1114 review, closed by #2617: `explicit_tag()` used to re-resolve
        // `self.value()` internally on both this branch's shapes -- `resolved`
        // is `None` for a container (never an alias, `is_container()` is a
        // structural check independent of resolving) and `Some(v)` for the
        // `absent` case, exactly matching `explicit_tag_at`'s own contract.
        if let Some(tag) = value.explicit_tag_at(resolved.as_ref()) {
            tagged = true;
            out.write_str(tag)?;
            out.write_char(' ')?;
        }
    }
    // A flow-context value that materializes as nothing at all still needs
    // *some* token -- unlike block style, where #1077's `write_deferred_value`
    // can just leave it out entirely -- because a following `,`/`}`/`]`
    // needs something to close over. yq writes `''` there (`{a: , b: 1}` is
    // `{a: '', b: 1}`), which reads back as a string, so it changes the type
    // of a value nobody edited. The owner's decision on #8991 is to write
    // `null` (ADR-0018 rule 4(b)). A tagged empty value keeps yq's `''`: its
    // tag says what it is (`!Foo ''`).
    if absent {
        return Ok(out.write_str(if tagged { "''" } else { "null" })?);
    }
    // The emitter's indent for what this flow collection holds: its own, one step in. A root flow
    // collection has no block indent to sit under and is indented one step all the same.
    let item_indent = flow_indent.map(|(indent, step)| {
        let own = if indent.is_empty() {
            deeper_yaml_indent(indent, step, unit)
        } else {
            String::from(indent)
        };
        (deeper_yaml_indent(&own, step, unit), own, step)
    });
    if let (Some((scalar_indent, _, step)), Some(YamlValue::String(string))) =
        (&item_indent, &resolved)
    {
        // #6058: a single-quoted item with an empty line keeps its quotes across the break, and
        // #4865: one holding U+2028/U+2029 is spelled across lines too. One decode serves both.
        let (feed, separator) = (
            string.may_hold_line_feed(),
            string.may_hold_unicode_line_separator(),
        );
        if feed || separator {
            if let Ok(text) = string.as_str() {
                let scalar = if feed {
                    go_yaml_single_quoted_line_feed(&text, scalar_indent)
                } else {
                    None
                }
                .or_else(|| {
                    if separator {
                        go_yaml_unicode_separator_scalar(&text, scalar_indent, *step)
                    } else {
                        None
                    }
                });
                if let Some(scalar) = scalar {
                    if let Some(tag) = value.explicit_tag_at(resolved.as_ref()) {
                        out.write_str(tag)?;
                        out.write_char(' ')?;
                    }
                    return Ok(out.write_str(&scalar)?);
                }
            }
        }
    }
    // #5467: a plain scalar holding a `:` or `?` is single-quoted here, as go-yaml's emitter
    // does in flow context (#6737: and a lone `-`); the tag, which `stream_yaml_value_at`'s scalar
    // arm would have written, goes first. Every other scalar goes through that arm unchanged.
    if let Some(YamlValue::String(string @ YamlString::Unquoted { .. })) = &resolved {
        if string.raw_bytes().iter().any(|&b| b == b':' || b == b'?') || string.raw_bytes() == b"-"
        {
            if let Some(tag) = value.explicit_tag_at(None) {
                out.write_str(tag)?;
                out.write_char(' ')?;
            }
            return stream_yaml_string_value(
                out,
                string,
                value.index.canonicalize_numbers(),
                false,
                None,
                true,
            );
        }
    }
    // #6075: a flow collection inside another is written with the indent `0` that forces flow
    // style, and hands the scalars it holds the continuation indent of the parent's items, one more
    // step in, through a channel of its own.
    let nested_flow = item_indent
        .as_ref()
        .map(|(indent, owner, step)| (indent.as_str(), owner.as_str(), *step));
    value.stream_yaml_value_at(
        resolved,
        out,
        "",
        0,
        unit,
        sort_keys,
        false,
        nested_flow,
        None,
        false,
        &mut None,
    )
}

/// Write a trailing same-line comment after a value, if present (issue
/// #710). `comment` is the raw text as returned by
/// [`YamlCursor::line_comment_raw`] — starting with `#`, un-stripped — and
/// is written verbatim after a single normalized space, matching real
/// `yq`'s output (empirically verified: the gap before `#` is always
/// exactly one space regardless of the source's original spacing, but
/// everything from `#` onward, including internal/trailing whitespace, is
/// preserved as-is).
fn write_line_comment<Out: core::fmt::Write>(
    out: &mut Out,
    comment: Option<&str>,
) -> core::fmt::Result {
    match comment {
        Some(c) => {
            out.write_char(' ')?;
            out.write_str(c)
        }
        None => Ok(()),
    }
}

/// Write every trailing line comment on `cursor`: the first after one space, every further one on
/// its own line at `indent` (with a blank line at column 0, matching go-yaml, #6334).
fn write_node_line_comments<Out: core::fmt::Write, W: AsRef<[u64]>>(
    out: &mut Out,
    indent: &str,
    cursor: &YamlCursor<'_, W>,
) -> core::fmt::Result {
    let mut comments = cursor.line_comments_raw();
    if let Some(first) = comments.next() {
        write_line_comment(out, Some(first))?;
        write_extra_line_comments(out, indent, comments, true)?;
    } else {
        // #8585: a trailing comment on a flow-collection mapping key (`? {q: 1} # cmt`) lives on
        // the inner container cursor, which `line_comment_raw` exposes.
        write_line_comment(out, cursor.line_comment_raw())?;
    }
    Ok(())
}

/// The same-line comment of `value` when it is a block scalar, where it belongs on the header line
/// (`down: | # sql`) rather than after the last line, where it would be content of the string
/// (#5001). `None` for a value without a comment or not written as a block scalar, whose comment
/// the caller places after the value as it always did.
fn block_scalar_header_comment<'v, W: AsRef<[u64]>>(
    value: &'v YamlCursor<'_, W>,
) -> Option<&'v str> {
    // The comment is asked first: almost no node has one, and `style()` is the dearer question.
    let comment = value.line_comment_raw()?;
    matches!(value.style(), "literal" | "folded").then_some(comment)
}

/// [`write_deferred_value`], with the value's own same-line comment on its block scalar header
/// when it has one (#5001); `true` when the comment has been written there, `false` when the
/// caller still owes it after the value.
fn write_deferred_value_with_header_comment<Out: core::fmt::Write, W: AsRef<[u64]>>(
    out: &mut Out,
    value: &YamlCursor<'_, W>,
    child_indent: &str,
    parent_col: usize,
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
) -> Result<bool, StreamFailure> {
    let Some(comment) = block_scalar_header_comment(value) else {
        write_deferred_value(
            out,
            value,
            child_indent,
            parent_col,
            indent_spaces,
            unit,
            sort_keys,
        )?;
        return Ok(false);
    };
    write_with_header_comment(out, comment, |buf| {
        write_deferred_value(
            buf,
            value,
            child_indent,
            parent_col,
            indent_spaces,
            unit,
            sort_keys,
        )
    })?;
    Ok(true)
}

/// Write what `write` produces with `comment` on its block scalar header line (#5001).
///
/// The scalar's own writer cannot place it (the callers own the comment), so the value is
/// buffered: when it opens with `|` or `>` (after any anchor or tag) the comment goes before the
/// first line break, and a quoted fallback gets it after, as any other scalar does.
fn write_with_header_comment<Out: core::fmt::Write>(
    out: &mut Out,
    comment: &str,
    write: impl FnOnce(&mut String) -> Result<(), StreamFailure>,
) -> Result<(), StreamFailure> {
    let mut written = String::new();
    write(&mut written)?;
    let at = if opens_block_scalar(&written) {
        written.find('\n').unwrap_or(written.len())
    } else {
        written.len()
    };
    out.write_str(&written[..at])?;
    write_line_comment(out, Some(comment))?;
    out.write_str(&written[at..])?;
    Ok(())
}

/// Write every remaining entry of a mapping key's trailing-comment
/// iterator as its own standalone `#` line at `indent`, immediately after
/// the caller has already written the first entry inline via
/// [`write_line_comment`] (issue #1085).
///
/// A mapping key can hold more than one trailing comment -- a comment
/// floated onto it from an earlier anchor's deferred value, plus its own
/// genuine same-line comment -- and real yq renders every entry past the
/// first this way rather than letting it share the first entry's line.
/// `rest` having already yielded nothing (the overwhelmingly common case:
/// at most one comment) makes this a no-op, so callers can invoke it
/// unconditionally after writing the first entry.
fn write_extra_line_comments<'t, Out: core::fmt::Write>(
    out: &mut Out,
    indent: &str,
    rest: impl Iterator<Item = &'t str>,
    leading_blank_at_root: bool,
) -> core::fmt::Result {
    for (i, extra) in rest.enumerate() {
        if i == 0 && leading_blank_at_root && indent.is_empty() {
            out.write_char('\n')?;
        }
        out.write_char('\n')?;
        out.write_str(indent)?;
        out.write_str(extra)?;
    }
    Ok(())
}

/// How many wholly blank lines lie in `text[from..to)` (#4093): the line breaks there,
/// less the one that ends the line `from` is on.
fn blank_lines_between(text: &[u8], from: usize, to: usize) -> usize {
    let mut breaks = 0usize;
    let mut p = from;
    let end = to.min(text.len());
    while p < end {
        if is_line_break(text[p]) {
            breaks += 1;
            p += line_break_len(text, p);
        } else {
            p += 1;
        }
    }
    breaks.saturating_sub(1)
}

/// Whether everything in `text` before `at` is the lead of the stream's first document (#6762): blank
/// lines, `#` comment lines and at most one `---` line, so a head comment block at `at` belongs to that
/// document. A second marker starts another document, and anything else is content.
fn lies_in_first_document_lead(text: &[u8], at: usize) -> bool {
    let mut markers = 0;
    for line in text[..at.min(text.len())].split(|&b| b == b'\n') {
        let blank = |b: &u8| matches!(b, b' ' | b'\t' | b'\r');
        let start = line.iter().position(|b| !blank(b)).unwrap_or(line.len());
        let end = line
            .iter()
            .rposition(|b| !blank(b))
            .map_or(start, |at| at + 1);
        let line = &line[start..end];
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        markers += usize::from(line == b"---");
        if line != b"---" || markers > 1 {
            return false;
        }
    }
    true
}

/// Whether the line just above the one `at` is on is blank -- empty or only blanks (#4093), or a
/// standalone CRLF comment line, which go-yaml reads as followed by a blank line (#5053).
/// A block that starts at the very top of the text has no line above it.
fn blank_line_before(text: &[u8], at: usize) -> bool {
    let line_start = text[..at.min(text.len())]
        .iter()
        .rposition(|&b| is_line_break(b))
        .map_or(0, |i| i + 1);
    if line_start == 0 {
        return false;
    }
    let above_end = line_start - 1;
    let above_text_end =
        if above_end > 0 && text[above_end] == b'\n' && text[above_end - 1] == b'\r' {
            above_end - 1
        } else {
            above_end
        };
    let above_start = text[..above_text_end]
        .iter()
        .rposition(|&b| is_line_break(b))
        .map_or(0, |i| i + 1);
    text[above_start..above_text_end]
        .iter()
        .all(|b| matches!(b, b' ' | b'\t'))
        || crlf_comment_blank_between(text, above_start, line_start)
}

/// Whether the line just above the one `at` is on is a column-0 mapping key with no value on its line
/// (`b:`, `b: &x`, `b: !!str`, #9213). yq reads a comment under such a key while it looks for the key's
/// value, so the comment is the next sibling's head with the blank lines under it dropped, where the
/// head of any other node at column 0 keeps them (#4093).
///
/// Only the file's first key is valueless with just a property after its colon (`a: &x`, `a: !!null`):
/// a later key, or a key of a later document, keeps the blank unless nothing but a comment follows
/// the colon.
fn valueless_key_above(text: &[u8], at: usize) -> bool {
    let line_start = text[..at.min(text.len())]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    if line_start == 0 {
        return false;
    }
    let above_end = line_start - 1;
    let above_start = text[..above_end]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let line = &text[above_start..above_end];
    if line
        .first()
        .is_none_or(|b| matches!(b, b' ' | b'\t' | b'\r' | b'#' | b'-'))
    {
        return false;
    }
    super::parser::is_valueless_key_line(line, is_first_key_line(&text[..above_start]))
}

/// Whether `before`, the text above a line, holds nothing a key can follow: blank lines, comment lines,
/// `%` directives and bare `---` markers, behind an optional byte-order mark.
fn is_first_key_line(before: &[u8]) -> bool {
    let before = before.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(before);
    before.split(|&b| b == b'\n').all(|line| {
        let line = line.trim_ascii();
        line.is_empty()
            || line[0] == b'#'
            || line[0] == b'%'
            || (line.starts_with(b"---")
                && line[3..].trim_ascii().first().is_none_or(|&b| b == b'#'))
    })
}

/// Whether `line` (without its break) is a `---` behind blanks, with nothing but blanks after it (#6859): in the
/// head of a yq stream that is yq's marker, as the one at column 0 is, and it is written back flush left.
fn is_indented_bare_marker(line: &[u8]) -> bool {
    let indent = line
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    indent > 0
        && line[indent..].starts_with(b"---")
        && line[indent + 3..].iter().all(|&b| b == b' ' || b == b'\t')
}

/// Whether `line` (without its break) is non-empty and holds only blanks: the header line go-yaml reads as the
/// comment `# ` plus the line (#6401). The one definition for the streaming header, the DOM route's preamble and its
/// rebuilt head (#7099).
pub(crate) fn is_blank_line(line: &[u8]) -> bool {
    !line.is_empty() && line.iter().all(|&b| b == b' ' || b == b'\t')
}

/// Whether a header with no `---` or `%` line of its own holds blank lines that the comment index cannot place: it
/// starts with one, or holds a run of two (#5008). yq prints the header verbatim, so the lines stay where they were;
/// the index records one blank line at most between two comments, and none before the first.
fn header_keeps_empty_lines(header: &[u8]) -> bool {
    let mut pos = 0;
    let mut run = 0;
    let mut empty = false;
    while pos < header.len() {
        let rest = &header[pos..];
        let line_end = rest
            .iter()
            .position(|&b| is_line_break(b))
            .unwrap_or(rest.len());
        let line = &rest[..line_end];
        if line.starts_with(b"---") || line.starts_with(b"%") || is_indented_bare_marker(line) {
            return false;
        }
        if line.is_empty() {
            run += 1;
            empty |= pos == 0 || run >= 2;
        } else {
            run = 0;
        }
        pos += line_end
            + if line_end < rest.len() {
                line_break_len(rest, line_end)
            } else {
                0
            };
    }
    empty
}

/// Whether the DOM route builds a first document's head from the header's text instead of the comment index
/// ([`header_head_lines`]): a line of only blanks (#6401), a comment or `%YAML` line indented by blanks, which yq
/// prints as written where the index holds it from its `#` or `%` (#7099), a CRLF break (#5053), or blank lines the
/// index cannot place (#5008) unless the document is the one the CLI makes up for an empty input, whose line break is
/// not the input's. One definition for the head and for the gate that decides a document has a head at all.
fn header_is_rebuilt_from_text(header: &[u8], synthesized: bool) -> bool {
    header
        .split(|&b| is_line_break(b))
        .any(|line| is_blank_line(line) || is_indented_comment_line(line))
        || header.windows(2).any(|pair| pair == b"\r\n")
        || (!synthesized && header_keeps_empty_lines(header))
}

/// Whether `line`, without its line break, is a `#` comment or a `%YAML` line after one or more blanks (#7099).
fn is_indented_comment_line(line: &[u8]) -> bool {
    let indent = line
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    (indent > 0 && line.get(indent) == Some(&b'#')) || super::is_indented_yq_directive_line(line)
}

/// Whether a first-document header holds a `---` line, which `head_comment` reads past (#6772) and which makes the
/// header the document's preamble (#7240).
fn header_has_marker(header: &[u8]) -> bool {
    header
        .split(|&b| is_line_break(b))
        .any(|line| line.starts_with(b"---") || is_indented_bare_marker(line))
}

/// The comment lines of a first-document header (`header`: [`yq_header_len`]'s bytes) as yq prints them when a line
/// break in it is `\r\n` or a line of it holds only blanks, or `None` for a header with neither: every comment line
/// keeps its `\r` where its break is CRLF, and a blank line with a CRLF break is `# \r` -- the `\r` is comment text to
/// go-yaml -- where one with a bare `\n` stays a blank line (#5053). A line of only blanks is `# ` plus the line
/// (#6401), which the comment index does not hold, and so are blank lines a header starts with or repeats (#5008),
/// unless `synthesized`: the empty document the CLI makes up has a line break that is not the input's. The `---` and
/// `%` lines are the header's own, not comment lines. `force` rebuilds a header that needs no rebuilding.
fn header_head_lines(header: &[u8], synthesized: bool, force: bool) -> Option<Vec<String>> {
    if !force && !header_is_rebuilt_from_text(header, synthesized) {
        return None;
    }
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < header.len() {
        let rest = &header[pos..];
        let line_end = rest
            .iter()
            .position(|&b| is_line_break(b))
            .unwrap_or(rest.len());
        let brk = if line_end < rest.len() {
            line_break_len(rest, line_end)
        } else {
            0
        };
        let line = core::str::from_utf8(&rest[..line_end]).ok()?;
        let crlf = brk == 2 && rest[line_end] == b'\r';
        // An indented bare `---` is the header's marker too (#6859).
        let indented_marker = is_indented_bare_marker(line.as_bytes());
        if line.is_empty() {
            out.push(if crlf {
                "# \r".to_string()
            } else {
                String::new()
            });
        } else if is_blank_line(line.as_bytes())
            || super::is_indented_yq_directive_line(line.as_bytes())
        {
            // #6401: a line of only blanks is a comment, `# ` plus the line, and so is an indented `%YAML` (#7099).
            out.push(if crlf {
                format!("# {line}\r")
            } else {
                format!("# {line}")
            });
        } else if !(line.starts_with("---") || line.starts_with('%') || indented_marker) {
            out.push(if crlf {
                format!("{line}\r")
            } else {
                line.to_string()
            });
        }
        pos += line_end + brk;
    }
    Some(out)
}

/// Whether `line`, without its line break, is a `---` document marker: the three dashes, then nothing or a
/// blank (as the parser reads one, `Parser::marker_prefix`).
fn is_marker_line(line: &[u8]) -> bool {
    line.starts_with(b"---") && matches!(line.get(3), None | Some(b' ' | b'\t' | b'\r'))
}

/// Whether a line of `text` is a `---` marker.
fn text_has_marker_line(text: &[u8]) -> bool {
    text.split(|&b| b == b'\n').any(is_marker_line)
}

/// [`blank_line_between`] for two lines of one head comment. With `cut_at_marker` (the text is behind a
/// byte-order mark, #7084) the gap is cut where a `---` marker line starts: the block above the first
/// document's marker and the one under it are one head there, and yq drops the blank lines after the
/// marker where it keeps those before it.
pub(super) fn blank_line_between_head_lines(
    text: &[u8],
    from: usize,
    to: usize,
    cut_at_marker: bool,
) -> bool {
    let mut upto = to;
    let mut at = from;
    while cut_at_marker && at < to {
        let Some(offset) = text[at..to].iter().position(|&b| b == b'\n') else {
            break;
        };
        let line = at + offset + 1;
        if line >= to {
            break;
        }
        let line_end = text[line..to]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(to, |n| line + n);
        if is_marker_line(&text[line..line_end]) {
            upto = line;
            break;
        }
        at = line;
    }
    blank_line_between(text, from, upto)
}

/// Build a node's standalone head comment lines as owned strings, inserting
/// an empty (`""`) entry wherever [`blank_line_between`] finds a blank line
/// separating two lines of the block -- the DOM route's own analogue of
/// [`write_head_comment_lines`]'s live text scan (#2795 review). Consumed by
/// `DocumentCursor::head_comment_raw`'s `YamlCursor` impl, which is what
/// actually seeds `NodeMeta::head_comment` in `to_owned_with_comments_at_depth`
/// (`eval_generic.rs`); `yq_runner.rs`'s `prepend_head_comment_lines` already
/// treats an empty entry as a bare blank line (matching
/// `append_own_comment_line`'s same convention), so without this the DOM
/// route silently dropped every interior blank line a head block had
/// (`a:\n  # h1\n\n  # h2\n  b: 1` lost the blank under `-P`, kept it under
/// plain streaming -- confirmed live against pinned yq v4.53.3, undocumented
/// until this fix).
///
/// No `skip_before` parameter, unlike [`write_head_comment_lines`]: the DOM
/// route never reproduces the verbatim header (`write_yq_header` is
/// streaming-only, a separate documented gap), so it has nothing to skip --
/// every head line, including the first document's leading block, goes
/// through this same structured path.
/// `glue_at`, when `Some(idx)`, concatenates `ranges[idx]` onto the previous line with no line
/// break or blank line (#7089: behind a byte-order mark, yq concatenates a scalar or flow root's
/// attached head comment directly onto the detached document-head block above it).
///
/// A blank line after the `,` or `:` that separates two of the comments is not in the text go-yaml
/// joins (#6334); one before it is.
fn head_comment_lines_with_blanks(
    text: &[u8],
    ranges: &[(u32, u32)],
    cut_at_marker: bool,
    glue_at: Option<usize>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(ranges.len());
    let mut prev_end: Option<usize> = None;
    for (idx, &(start, end)) in ranges.iter().enumerate() {
        let (start, end) = (start as usize, end as usize);
        let Ok(line) = core::str::from_utf8(&text[start..end]) else {
            // Same rationale as `write_head_comment_lines`'s identical
            // guard: still advance `prev_end` past this skipped line's own
            // break, or the next real line's blank-line check would count
            // both the gap before and after this line as one combined span.
            if prev_end.is_some() {
                prev_end = Some(end + line_break_len(text, end));
            }
            continue;
        };
        if let Some(last) = out.last_mut().filter(|_| glue_at == Some(idx)) {
            last.push_str(line);
            prev_end = Some(end);
            continue;
        }
        if let Some(pe) = prev_end {
            let gap_end = indicator_line_between(text, pe, start).unwrap_or(start);
            if blank_line_between_head_lines(text, pe, gap_end, cut_at_marker) {
                out.push(String::new());
            }
        }
        out.push(line.to_string());
        prev_end = Some(end);
    }
    out
}

/// Whether the last word of `line`, in a flow collection, is an anchor or a tag (`[a, &x`).
fn ends_in_property(line: &[u8]) -> bool {
    !line.contains(&b'#')
        && line
            .trim_ascii_end()
            .rsplit(|&b| matches!(b, b' ' | b'\t' | b',' | b'['))
            .next()
            .is_some_and(|word| matches!(word.first(), Some(b'&' | b'!')))
}

/// Where the `,` or `:` is, when that is what comes first between two comments (#6334).
fn indicator_line_between(text: &[u8], from: usize, to: usize) -> Option<usize> {
    (from..to)
        .find(|&at| !matches!(text[at], b' ' | b'\t' | b'\r' | b'\n'))
        .filter(|&at| matches!(text[at], b',' | b':'))
}

/// Write a node's standalone *head* comment lines (#2795) so that the node
/// itself can follow at `indent` -- the caller must already be positioned
/// at `indent` (a fresh line's indentation written, nothing else). Each
/// line is written raw (`#` and all), followed by a line break and
/// `indent` again, so the caller writes the node exactly as it would have
/// with no head comment at all. A blank line between two lines of the
/// block is reproduced as a genuinely empty line (no trailing indent),
/// matching real yq's own output; see [`blank_line_between`].
///
/// `skip_before` drops lines starting before that byte offset -- the first
/// document's leading block is written verbatim by [`write_yq_header`]
/// instead, and must not print twice. Lines that aren't valid UTF-8 are
/// skipped, as [`YamlCursor::head_comment_raw`] does. `glue_at` mirrors
/// [`head_comment_lines_with_blanks`]'s join for `#7089`.
fn write_head_comment_lines<Out: core::fmt::Write>(
    out: &mut Out,
    indent: &str,
    text: &[u8],
    ranges: &[(u32, u32)],
    skip_before: usize,
    cut_at_marker: bool,
    glue_at: Option<usize>,
) -> core::fmt::Result {
    let mut prev_end: Option<usize> = None;
    for (idx, &(start, end)) in ranges.iter().enumerate() {
        let (start, end) = (start as usize, end as usize);
        if start < skip_before {
            continue;
        }
        let Ok(line) = core::str::from_utf8(&text[start..end]) else {
            // Still advance `prev_end` past this line's own line break when
            // something has already been written (#2811 review): left at
            // the old value, the *next* real line's `blank_line_between`
            // scan below would count both the gap before this skipped line
            // and the gap after it as one combined span -- two line breaks
            // (this line's own leading and trailing ones) where there is
            // genuinely no blank line at all, wrongly inserting one between
            // two real lines that sandwich a single invalid-UTF-8 comment.
            // Guarded on `is_some()` so a skip *before* the first written
            // line leaves `prev_end` at `None` -- the next real line is
            // still the first one written, taking neither an indent prefix
            // nor a blank-line check.
            if prev_end.is_some() {
                prev_end = Some(end + line_break_len(text, end));
            }
            continue;
        };
        if let Some(prev_end) = prev_end.filter(|_| glue_at != Some(idx)) {
            out.write_char('\n')?;
            if blank_line_between_head_lines(text, prev_end, start, cut_at_marker) {
                out.write_char('\n')?;
            }
            out.write_str(indent)?;
        }
        out.write_str(line)?;
        prev_end = Some(end);
    }
    if prev_end.is_some() {
        out.write_char('\n')?;
        out.write_str(indent)?;
    }
    Ok(())
}

/// Decode foot comment line ranges, gluing index `glue_at` directly onto the previous line with
/// no line break (#7089: `doc.FootComment + content.FootComment` on a scalar root).
#[cold]
#[inline(never)]
fn foot_comment_lines_with_glue(text: &[u8], ranges: &[(u32, u32)], glue_at: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(ranges.len());
    for (idx, line) in ranges.iter().enumerate().filter_map(|(idx, &(s, e))| {
        core::str::from_utf8(&text[s as usize..e as usize])
            .ok()
            .map(|line| (idx, line))
    }) {
        if let Some(last) = out.last_mut().filter(|_| idx == glue_at) {
            last.push_str(line);
        } else {
            out.push(line.to_string());
        }
    }
    out
}

/// Write a node's standalone *foot* comment lines (#2795), each on its own
/// line at `indent`, after the node (and its trailing comment) has been
/// written. Returns whether anything was written: real yq separates a foot
/// comment from the *next* sibling in the same collection with one blank
/// line (`a: 1\n# f\n\nb: 2` round-trips as-is, while a foot that ends its
/// collection gets none), so the caller inserts that blank when it moves on
/// to a following sibling. A foot block never spans a blank line (the parser
/// ends a foot at one), except a document's own foot, whose blocks keep one
/// blank line between them as an empty range (#5052), written here as a bare
/// line break; unlike [`write_head_comment_lines`] there is nothing to derive.
fn write_foot_comment_lines<Out: core::fmt::Write>(
    out: &mut Out,
    indent: &str,
    text: &[u8],
    ranges: &[(u32, u32)],
    glue_at: Option<usize>,
) -> Result<bool, core::fmt::Error> {
    // A single trailing empty range records a blank line after the block for `foot_comment`
    // (#5053); the caller writes the blank line before a following sibling, and EOF / `---` take
    // none.
    let ranges = match ranges.last() {
        Some(&(start, end)) if start == end => &ranges[..ranges.len() - 1],
        _ => ranges,
    };
    let mut wrote = false;
    let mut prev_empty = false;
    for (idx, &(start, end)) in ranges.iter().enumerate() {
        let Ok(line) = core::str::from_utf8(&text[start as usize..end as usize]) else {
            continue;
        };
        if wrote && glue_at == Some(idx) {
            if prev_empty {
                out.write_str(indent)?;
            }
            out.write_str(line)?;
        } else {
            out.write_char('\n')?;
            if !line.is_empty() {
                out.write_str(indent)?;
                out.write_str(line)?;
            }
        }
        prev_empty = line.is_empty();
        wrote = true;
    }
    Ok(wrote)
}

/// Whether `rest`, at the start of a `\n`-terminated line, is a line yq reads as content though
/// it opens with blank lines of its own ending in a lone `\r` (#4548). yq reads its header in
/// `\n`-terminated lines, so in `\rk: 1` the header ends before the `\r` and that blank line is
/// the document's first. A comment, a `%YAML..` directive or a `---` marker after the `\r` keeps
/// the line in the header. `line` is numbered this way, and the header that is printed back
/// ([`yq_header_len`]) ends there too (#8617).
fn opens_content_after_lone_cr(rest: &[u8]) -> bool {
    let Some(first) = rest
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t' | b'\r'))
    else {
        return false;
    };
    let text = &rest[first..];
    let marker = text.starts_with(b"---")
        && matches!(text.get(3), None | Some(b' ' | b'\t' | b'\r' | b'\n'));
    // A `\r` of a `\r\n` is followed by the `\n` that `text` then starts with.
    rest[..first].contains(&b'\r')
        && !(text.starts_with(b"\n")
            || text.starts_with(b"#")
            || marker
            || super::parser::starts_yq_yaml_directive(text))
}

/// How much of the front of `text` real yq leaves out when it numbers a node's `line` and
/// `column` (#4363): `(lines, columns)`.
///
/// yq slurps the leading header (see [`yq_header_len`]) off the input and parses the rest, so
/// its lines count from the first content line, in every document of the stream: `# c\nk: 1\nm: 2`
/// has `.m` on line 2, and so does the same text with a leading `---`, a `%YAML` directive, or a
/// blank or whitespace-only line. `lines` is how many of those leading lines there are. A first
/// content line that is itself `--- 42` loses the marker and the blanks after it too: `columns`
/// is how many columns that is, applied to that one line only (`--- [1, 2]` has `[` at column 1).
///
/// `slurped` is whether yq read this text with that preprocessing
/// ([`YamlIndex::mark_slurped_header`]): only then is a `--- # c` line header too (#8615), holding
/// by now the line that followed it (#6276).
///
/// A whitespace-only line counts as leading here (live-checked: `# c` / `  ` / `k: 1` numbers `k` from line 2),
/// as it does in the header yq prints ([`yq_header_len`], #6401), and so is every bare `---` of a
/// leading run (#6349). As there, only a `%YAML..` directive is slurped: `%TAG` is content.
fn yq_position_preamble(text: &[u8], slurped: bool) -> (usize, usize) {
    yq_preamble_scan(text, slurped).unwrap_or_else(|lines| (lines, 0))
}

/// Whether every line of `text` is one yq's header slurp sets aside (see
/// [`yq_position_preamble`]), so that it leaves go-yaml no document (#8618).
fn yq_header_holds_all(text: &[u8], slurped: bool) -> bool {
    yq_preamble_scan(text, slurped).is_err()
}

/// [`yq_position_preamble`]'s scan: `Ok((lines, columns))` when `text` has a content line, and
/// `Err(lines)` when it has none, `lines` then being the answer for such a text.
fn yq_preamble_scan(text: &[u8], slurped: bool) -> Result<(usize, usize), usize> {
    let mut pos = 0;
    let mut lines = 0;
    // The lines above the first `--- # c` line, which stay the answer for a text with no content
    // after it: yq puts that empty document at `[0,0]` (#8618), and this does not.
    let mut commented_at = None;
    while pos < text.len() {
        let rest = &text[pos..];
        if (pos == 0 || text[pos - 1] == b'\n') && opens_content_after_lone_cr(rest) {
            return Ok((lines, 0));
        }
        let line_end = rest
            .iter()
            .position(|&b| is_line_break(b))
            .unwrap_or(rest.len());
        let line = &rest[..line_end];
        let first = line.iter().position(|&b| b != b' ' && b != b'\t');
        // A bare `---` behind blanks is yq's marker too (#6859).
        let bare_marker = first.is_some_and(|i| {
            line[i..].starts_with(b"---") && line[i + 3..].iter().all(|&b| b == b' ' || b == b'\t')
        });
        // `---#c` is a plain scalar, not a marker.
        let commented_marker = slurped
            && first.is_some_and(|i| {
                line[i..]
                    .strip_prefix(b"---")
                    .filter(|after| matches!(after.first(), Some(b' ' | b'\t')))
                    .and_then(|after| after.iter().find(|&&b| b != b' ' && b != b'\t'))
                    == Some(&b'#')
            });
        let leading = match first {
            None => true,
            Some(i) => {
                line[i] == b'#'
                    || (i == 0 && line.starts_with(b"%YAML"))
                    || bare_marker
                    || commented_marker
            }
        };
        if !leading {
            let columns = if line.starts_with(b"---") && matches!(line.get(3), Some(b' ' | b'\t')) {
                let content = line[3..]
                    .iter()
                    .position(|&b| b != b' ' && b != b'\t')
                    .map_or(line.len(), |i| 3 + i);
                if line.get(content) == Some(&b'#') {
                    0
                } else {
                    content
                }
            } else {
                0
            };
            return Ok((lines, columns));
        }
        if commented_marker {
            commented_at.get_or_insert(lines);
        }
        pos += line_end
            + if line_end < rest.len() {
                line_break_len(rest, line_end)
            } else {
                0
            };
        lines += 1;
    }
    Err(commented_at.unwrap_or(0))
}

/// The byte length of the leading *header* real yq's default
/// `--header-preprocess` slurps off the front of an input and re-emits
/// verbatim before the first document whenever the result is that document
/// itself (#2795): every leading line that is empty or holds only blanks (which
/// go-yaml reads as the comment `# ` plus the line, #6401), a `#` comment (at any
/// indent), a `%YAML..` directive, or a `---` marker, up to the first line
/// that is none of those. Blank lines are kept exactly where they were
/// (`# lead\n\na: 1` round-trips with its blank, unlike a blank after any
/// other head comment) and so is an explicit leading `---` -- both of which
/// nothing in the comment index records, which is why this reads the text
/// directly.
///
/// The second value is `true` when the header ends on a `---` marker that
/// has content after it on the same line (`--- 42`): the marker is part of
/// the header, the content is the document's, and the two must part with a
/// line break the text doesn't have (`--- # c` is the same shape; real yq
/// glues the comment onto the next line there and cannot read its own
/// output back, which succinctly does not reproduce -- the marker's
/// trailing comment is dropped instead).
fn yq_header_len(text: &[u8]) -> (usize, bool) {
    let mut pos = 0;
    // A run of leading `---` markers is all header (#6349): yq's slurp sets aside every leading
    // blank, comment, directive and `---` line before the first content line, and reads the run
    // as one document (`YamlIndex::build_yq` does the same), so a second marker no more ends the
    // header than the first does. A marker with text after it ends it, after the marker itself.
    while pos < text.len() {
        let rest = &text[pos..];
        // #8617: yq reads its header in `\n`-terminated lines, so a blank line ending in a lone `\r`
        // with content after it is the document's, not the header's. A header with a lone `\r`
        // ahead of a `---` is left whole: cutting it exposes how a `\r` inside a marker line is
        // printed, which differs from yq on routes that match it today (#8634).
        if (pos == 0 || text[pos - 1] == b'\n')
            && opens_content_after_lone_cr(rest)
            && !text[..pos].windows(4).any(|w| w == b"\r---")
        {
            return (pos, false);
        }
        // Whether this line is header-shaped decides in at most the length
        // of its leading indentation -- checked before ever looking for
        // where the line *ends*, so a document whose first real content
        // starts at column 0 (the overwhelmingly common case, and every
        // `yq_bench`/`dev bench yq` identity-query workload) costs one
        // byte comparison, not a scan proportional to the line's length or,
        // with no line break anywhere in the document, the whole document
        // (#2811 review: the previous version always found `line_end`
        // first via a `position` scan over `rest`, unbounded by anything
        // shorter than the first line).
        let mut indent_len = 0;
        while indent_len < rest.len() && (rest[indent_len] == b' ' || rest[indent_len] == b'\t') {
            indent_len += 1;
        }
        // An empty line and a whitespace-only one are both header-shaped (#6401). They print
        // differently, though: [`write_yq_header`] keeps the empty one as it is and writes the
        // whitespace-only one as the comment `# ` plus the line, as go-yaml does.
        let at_break_or_eof = indent_len == rest.len() || is_line_break(rest[indent_len]);
        let header_shaped = at_break_or_eof
            || rest[indent_len] == b'#'
            || super::parser::starts_yq_yaml_directive(&rest[indent_len..])
            || (indent_len == 0 && rest[indent_len..].starts_with(b"---"))
            // Only a line of blanks and then `---` can be an indented marker, which is decided before the
            // line end is looked for, as for every other shape (#6859).
            || (indent_len > 0
                && rest[indent_len..].starts_with(b"---")
                && is_indented_bare_marker(
                    &rest[..rest
                        .iter()
                        .position(|&b| is_line_break(b))
                        .unwrap_or(rest.len())],
                ));
        if !header_shaped {
            return (pos, false);
        }
        let line_end = rest
            .iter()
            .position(|&b| is_line_break(b))
            .unwrap_or(rest.len());
        let line = &rest[..line_end];
        let next = if line_end < rest.len() {
            pos + line_end + line_break_len(rest, line_end)
        } else {
            text.len()
        };
        if line.starts_with(b"---") {
            match line.get(3) {
                None => {}
                // Blanks and nothing else after it: a bare marker, which yq writes without them (#6859);
                // the run of markers goes on.
                Some(b' ' | b'\t') if line[3..].iter().all(|&b| b == b' ' || b == b'\t') => {}
                Some(b' ' | b'\t') => return (pos + 3, true),
                Some(_) => return (pos, false),
            }
        }
        pos = next;
    }
    (pos, false)
}

/// Write the leading header [`yq_header_len`] measures, verbatim (#2795),
/// dropping its `---` lines when the index's `header_doc_markers` is off
/// (real yq's `-N` suppresses those along with every other document
/// separator). A header that isn't valid UTF-8 is not written at all.
fn write_yq_header<W: AsRef<[u64]>, Out: core::fmt::Write>(
    out: &mut Out,
    text: &[u8],
    index: &YamlIndex<W>,
) -> core::fmt::Result {
    write_yq_header_with_markers(out, text, index, index.header_doc_markers())
}

/// [`write_yq_header`] with its `---` lines kept or dropped as `doc_markers` says, whatever the
/// index's own setting: the properties encoder writes no document separator (#6922).
fn write_yq_header_with_markers<W: AsRef<[u64]>, Out: core::fmt::Write>(
    out: &mut Out,
    text: &[u8],
    index: &YamlIndex<W>,
    doc_markers: bool,
) -> core::fmt::Result {
    write_yq_header_spelling_markers(out, text, index, doc_markers, "---")
}

/// Whether `line` opens with a `---` marker that only blanks and at most one `\r` follow before
/// its `\n` or the end of the text: a longer run of `\r` is read as breaks by the writer below,
/// not as one line.
fn is_bare_marker_start(line: &str) -> bool {
    // A `\r` ends the marker line only before a `\n`: at the end of the text it is left alone.
    let first = match line.split_once('\n') {
        Some((first, _)) => first.strip_suffix('\r').unwrap_or(first),
        None => line,
    };
    first
        .strip_prefix("---")
        .is_some_and(|after| after.trim_matches([' ', '\t']).is_empty())
}

/// [`write_yq_header_with_markers`] spelling a bare `---` line as `marker`: yq's own text for it is
/// `$yqDocSeparator$`, which its XML encoder writes inside the leading comment (#7117).
fn write_yq_header_spelling_markers<W: AsRef<[u64]>, Out: core::fmt::Write>(
    out: &mut Out,
    text: &[u8],
    index: &YamlIndex<W>,
    doc_markers: bool,
    marker_text: &str,
) -> core::fmt::Result {
    let (end, cut_marker) = index.yq_header(|| yq_header_len(text));
    let Ok(header) = core::str::from_utf8(&text[..end]) else {
        return Ok(());
    };
    let mut pos = 0;
    // The last line written had no break after it (#6401): `Some(true)` for a `---` marker, `Some(false)` for
    // any other line.
    let mut unterminated: Option<bool> = None;
    while pos < end {
        // #8634: yq cuts its header into `\n`-terminated lines and trims a marker line's blanks,
        // a lone `\r` among them: `\r---` and ` \r---` are the line `---`.
        if pos == 0 || header.as_bytes()[pos - 1] == b'\n' {
            let rest = &header[pos..];
            let blanks = rest.len() - rest.trim_start_matches([' ', '\t', '\r']).len();
            // The marker follows the `\r` at once: a blank between them is left as it is.
            if blanks > 0
                && rest.as_bytes()[blanks - 1] == b'\r'
                && is_bare_marker_start(&rest[blanks..])
            {
                pos += blanks;
            }
        }
        let rest = &header[pos..];
        let line_end = rest.bytes().position(is_line_break).unwrap_or(rest.len());
        let brk = if line_end < rest.len() {
            line_break_len(rest.as_bytes(), line_end)
        } else {
            0
        };
        let line = &rest[..line_end];
        // A bare `\r` ends a line that is not a marker the same way end of input does: yq writes a `\n` after it.
        // (A marker ended by a bare `\r` is left as it is: yq reads that as a marker with an empty line, not as ours.)
        // An indented `---` of the head is a marker too, written without its indent (#6859).
        let trimmed = line.trim_start_matches([' ', '\t']);
        let marker = line.starts_with("---") || is_indented_bare_marker(line.as_bytes());
        unterminated = if marker {
            (brk == 0).then_some(true)
        } else {
            (rest.as_bytes()[..line_end + brk].last() != Some(&b'\n')).then_some(false)
        };
        if doc_markers || !marker {
            // #5053: a blank line of a CRLF header is `# \r` in yq's output -- the `\r` is comment text to go-yaml,
            // which reads the line as a comment of its own -- where an LF header keeps the bare blank line.
            if line.is_empty() && brk == 2 && rest.as_bytes()[line_end] == b'\r' {
                out.write_str("# ")?;
            }
            // #6401: a line of only blanks is a comment to go-yaml too, `# ` plus the line. So is an
            // indented `%YAML` line (#6408): the indent follows the `# `.
            if is_blank_line(line.as_bytes())
                || super::is_indented_yq_directive_line(line.as_bytes())
            {
                out.write_str("# ")?;
            }
            // A marker is written bare: without its indent and without the blanks after it (#6859).
            out.write_str(
                if marker && trimmed.trim_end_matches([' ', '\t']) == "---" {
                    marker_text
                } else {
                    line
                },
            )?;
            // The break itself is reproduced verbatim, unlike every other
            // line break in the output, which is normalized to `\n` (#324):
            // measured against pinned yq, a CRLF/CR source header keeps its
            // own spelling (`# lead\r\n# lead2\r\na: 1\r\n` prints back with
            // `\r\n` intact), not normalized like a document's ordinary
            // content lines are. `rest[line_end..line_end + brk]` is always
            // a valid `str` slice boundary: `brk` bytes are CR/LF, one byte
            // each, so slicing there can never land inside a multi-byte
            // UTF-8 sequence.
            if brk > 0 {
                out.write_str(&rest[line_end..line_end + brk])?;
            }
        }
        pos += line_end + brk;
    }
    if cut_marker && doc_markers {
        out.write_char('\n')?;
    } else if !cut_marker && end == text.len() {
        // A header that ends mid-line gets its break from yq (`%YAML 1.2` and `# c` print with one), and a
        // `---` that ends it also an empty line after (#6401).
        // The marker's own break is the first of the two, so under `-N` (no marker written) only the empty line is.
        match unterminated {
            Some(false) => out.write_char('\n')?,
            Some(true) => {
                if doc_markers {
                    out.write_char('\n')?;
                }
                out.write_char('\n')?;
            }
            None => {}
        }
    }
    Ok(())
}

/// Where a flow collection's elements continue after a line break and where its closing `]` goes
/// (#6334), or `None` for the compact output that has no indent. A collection written at `indent`
/// continues at the indent of its own elements and closes at its owner's column (`block_digit`
/// above `indent`, or one step above when omitted); one inside another flow collection is written
/// with `indent_spaces` 0 and takes both its elements' indent and its closing `]`'s owner indent
/// from `nested_flow`, as the collection around it computed them.
fn flow_comment_layout(
    indent: &str,
    indent_spaces: usize,
    unit: char,
    nested_flow: Option<(&str, &str, usize)>,
    block_digit: Option<usize>,
) -> Option<(String, String)> {
    if indent_spaces != 0 {
        let step: String = (0..indent_spaces).map(|_| unit).collect();
        let owner = &indent[..indent
            .len()
            .saturating_sub(block_digit.unwrap_or(indent_spaces))];
        return Some((flow_continuation(indent, &step), String::from(owner)));
    }
    nested_flow.map(|(items, owner, _)| (String::from(items), String::from(owner)))
}

fn flow_elements_have_comment<W: AsRef<[u64]>>(elements: YamlElements<'_, W>) -> bool {
    let mut elems = elements;
    while let Some((cursor, rest)) = elems.uncons_cursor() {
        if cursor.line_comment_raw().is_some()
            || cursor.head_comment_raw().next().is_some()
            || cursor.foot_comment_raw().next().is_some()
        {
            return true;
        }
        elems = rest;
    }
    false
}

fn join_line_comments<'a>(mut comments: impl Iterator<Item = &'a str>) -> Option<String> {
    comments.next().map(|first| {
        comments.fold(String::from(first), |mut joined, next| {
            joined.push('\n');
            joined.push_str(next);
            joined
        })
    })
}

/// A flow collection's element as [`render_flow`] lays it out (#6334; `flow_item` in `yq_runner.rs` is
/// the same decision for the DOM route): its text, the comment on
/// `commented` (falling back to `marked`'s line comments for a mapping entry whose value is not a
/// collection), the head and foot comments of `marked` (the element, or a mapping entry's key), and
/// whether `shape` is a collection that is not an alias, which a comment follows differently from a
/// scalar.
fn flow_item_of<W: AsRef<[u64]>>(
    text: String,
    commented: YamlCursor<'_, W>,
    shape: YamlCursor<'_, W>,
    marked: YamlCursor<'_, W>,
) -> FlowItem {
    let container = !shape.is_alias()
        && matches!(
            shape.value(),
            YamlValue::Sequence(_) | YamlValue::Mapping(_)
        );
    let comment = join_line_comments(commented.line_comments_raw()).or_else(|| {
        if !container
            && commented.bp_pos != marked.bp_pos
            && marked.collection_key_container().is_none()
        {
            join_line_comments(marked.line_comments_raw())
        } else {
            None
        }
    });
    FlowItem {
        text,
        comment,
        head: head_comment_lines_with_blanks(
            marked.text,
            marked.index.get_head_comments(marked.bp_pos),
            false,
            None,
        ),
        foot: marked.foot_comment_raw().map(String::from).collect(),
        // A mapping entry's scalar value (#9970).
        value_head: if container || commented.bp_pos == marked.bp_pos {
            Vec::new()
        } else {
            head_comment_lines_with_blanks(
                commented.text,
                commented.index.get_head_comments(commented.bp_pos),
                false,
                None,
            )
        },
        container,
        mapping: !shape.is_alias()
            && match shape.value() {
                YamlValue::Mapping(mut fields) => fields.next().is_some(),
                _ => false,
            },
    }
}

/// Write the last item's own trailing comment in a flow-style sequence or
/// mapping, if present, followed by a newline and reindent to the
/// container's own indentation (issue #794).
///
/// A comment can't be followed by the closing `]`/`}` on the same line -
/// `#` would consume the bracket into the comment text, corrupting the
/// YAML - so unlike a comment elsewhere in a flow collection, the last
/// item's own comment forces a line break before the close, mirroring real
/// `yq`'s own reformatting for this shape (which also adds a trailing
/// comma; that's not replicated here, as it's cosmetic and comma-before-
/// comment isn't required by the grammar). Only the *last* item is handled
/// this way - a comment on a middle item would need to avoid also
/// swallowing the following `,` onto the same line, which no filed issue
/// currently asks for.
///
/// A flow collection with an element comment is laid out by [`render_flow`] instead (#6334); this
/// remains for the compact (`indent_spaces` 0) output, which has no indent to continue at.
fn write_flow_last_item_comment<Out: core::fmt::Write>(
    out: &mut Out,
    comment: Option<&str>,
    indent: &str,
) -> core::fmt::Result {
    if let Some(c) = comment {
        out.write_char(' ')?;
        out.write_str(c)?;
        out.write_char('\n')?;
        out.write_str(indent)?;
    }
    Ok(())
}

/// Resolve each of a `LazySeq`'s drained element cursors once, before either
/// sequence writer reads it (#757).
///
/// A `map` element is a *navigated* result, so - exactly like
/// `YamlCursor::stream_yaml`'s own note (#835) - it can still be an
/// unresolved bare-`-` sequence-item wrapper. `stream_yaml_sequence`'s other
/// caller (`--slurp`) never sees one, since its cursors are whole document
/// roots, so the resolution lives here rather than inside either writer.
fn resolved_sequence_cursors<'a, 'c, W: AsRef<[u64]>>(
    cursors: &'c [YamlCursor<'a, W>],
) -> impl Iterator<Item = YamlCursor<'a, W>> + 'c {
    cursors.iter().map(YamlCursor::resolve_bare_seq_item)
}

/// Stream independent document cursors as a single JSON array, without
/// materializing an `OwnedValue` DOM (#757).
///
/// The JSON counterpart of [`stream_yaml_sequence`] below, mirroring
/// `YamlCursor::stream_json_value`'s own `Sequence` arm (same empty-sequence
/// `"[]"` shortcut, same `indent_spaces == 0` compact handling, same
/// `next_indent` step). Like its YAML sibling, the cursors need not be
/// siblings or even share one `YamlIndex` — which is what lets a `map` chain's
/// drained elements (`LazySeq::drain_atomic`) render straight from wherever
/// each one landed in the source, keeping duplicate mapping keys that an
/// `OwnedValue`-based `IndexMap` cannot represent.
///
/// Unlike that `Sequence` arm this does not `uncons_resolved_cursor` its own
/// input: it has no cons-list to walk, and its caller
/// (`YamlCursor::stream_sequence_json`) resolves each cursor once up front for
/// both output targets.
pub fn stream_json_sequence<'a, W, I, Out>(
    cursors: I,
    out: &mut Out,
    current_indent: usize,
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
) -> StreamResult
where
    W: AsRef<[u64]> + 'a,
    I: IntoIterator<Item = YamlCursor<'a, W>>,
    Out: core::fmt::Write,
{
    let mut iter = cursors.into_iter().peekable();
    if iter.peek().is_none() {
        return Ok(out.write_str("[]")?);
    }
    out.write_char('[')?;
    let next_indent = current_indent + indent_spaces;
    let mut first = true;
    for cursor in iter {
        if !first {
            out.write_char(',')?;
        }
        first = false;
        if indent_spaces > 0 {
            out.write_char('\n')?;
            write_yaml_indent(out, next_indent, unit)?;
        }
        // The sequence is a node of its own in yq's encoder, one more level of wrap (#6867).
        let mut walk = JsonWalk::new(&cursor, false);
        cursor
            .stream_json_value(out, next_indent, indent_spaces, unit, sort_keys, &mut walk)
            .map_err(wrap_non_finite_marshal_failure)?;
    }
    if indent_spaces > 0 {
        out.write_char('\n')?;
        write_yaml_indent(out, current_indent, unit)?;
    }
    Ok(out.write_char(']')?)
}

/// Stream independent document cursors as a single YAML sequence (block or
/// flow style), without materializing an `OwnedValue` DOM.
///
/// Unlike `YamlCursor::stream_yaml_value`'s `Sequence` arm, the cursors
/// here need not share one `YamlIndex` — each may come from its own
/// document/source. This is what lets `--slurp` wrap multiple slurped
/// documents into one array while preserving duplicate mapping keys within
/// each (#478); an `OwnedValue`-based `IndexMap` cannot represent those.
///
/// Mirrors the `Sequence` block/flow-style rendering in `stream_yaml_value`
/// (same container-vs-scalar branching, same empty-sequence `"[]"`
/// shortcut, same `#785` compact-form handling, same anchor/tag handling
/// via `write_anchor_tag`/`write_deferred_value`, and per-item
/// trailing-comment write, and, for an element that is a sequence item of
/// a commented document, the head and foot comments around it and the
/// comment on a bare `-`, #6736) so multi-document slurped output matches
/// single-document M2 streaming byte-for-byte, including #1077's
/// deferred-and-absent-value handling: an earlier draft of this comment
/// claimed that case was unreachable through `--slurp`'s own construction
/// (reasoning a slurped document's own top-level scalar is never "deferred
/// to a sibling" the way a mapping-field/sequence-item value can be) and
/// left it unhandled here. #1115's review found that reasoning missed a
/// case: a source document can itself be nothing but an anchored/tagged
/// scalar deferred to EOF (e.g. a file containing only `&anc !!mytag`),
/// which `--slurp` reaches directly — reproduced live (`- &anc null`
/// instead of `- &anc !!mytag`, the tag silently dropped and a spurious
/// `null` value synthesized) and fixed by routing this branch through
/// `write_deferred_value` the same as its `stream_yaml_value` counterpart.
///
/// The comments between items (#6736) are the one part with a second copy: the `Sequence` arm of
/// `stream_yaml_value` writes them from the parent's item loop, this from each cursor's own
/// position. `tests/yq_cli/i6736.rs` pins that `map(.)` and `.` agree over a commented sequence.
/// An item that owns a foot comment inside a non-empty flow mapping gets the trailing `,` the arm
/// writes (`- {a: 1,}`, #5058), and so does a document element (`[.]`, #3475).
pub fn stream_yaml_sequence<'a, W, I, Out>(
    cursors: I,
    out: &mut Out,
    current_indent: usize,
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
) -> StreamResult
where
    W: AsRef<[u64]> + 'a,
    I: IntoIterator<Item = YamlCursor<'a, W>>,
    Out: core::fmt::Write,
{
    stream_yaml_sequence_with(
        cursors,
        out,
        current_indent,
        indent_spaces,
        unit,
        sort_keys,
        false,
    )
}

/// [`stream_yaml_sequence`], where `document_foot` also writes the foot comment of an element
/// that is a document's own content (`[.]`, #3475). `--slurp` writes documents as elements too and
/// leaves it off: its output carries no document comments, as on the owned route.
pub fn stream_yaml_sequence_with<'a, W, I, Out>(
    cursors: I,
    out: &mut Out,
    current_indent: usize,
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
    document_foot: bool,
) -> StreamResult
where
    W: AsRef<[u64]> + 'a,
    I: IntoIterator<Item = YamlCursor<'a, W>>,
    Out: core::fmt::Write,
{
    let mut iter = cursors.into_iter().peekable();
    if iter.peek().is_none() {
        return Ok(out.write_str("[]")?);
    }
    if indent_spaces == 0 {
        // Flow style
        out.write_char('[')?;
        let mut first = true;
        for cursor in iter {
            if !first {
                out.write_str(", ")?;
            }
            first = false;
            write_yaml_child_inline(out, cursor, unit, sort_keys, None)?;
        }
        Ok(out.write_char(']')?)
    } else {
        // Block style. `current_indent`/`unit` never vary across the loop
        // below (this function is never itself called recursively -- it's
        // only ever the outermost entry point, the `--slurp` array itself
        // -- so `current_indent` has no inherited compact "extra spaces"
        // baggage of its own yet), so both the plain and compact-adjusted
        // forms of this level's indent are computed once here rather than
        // separately per branch per item.
        let own_indent = deeper_yaml_indent("", current_indent, unit);
        let child_indent = compact_yaml_indent(&own_indent);
        let mut first = true;
        // The comments between items (#6736), as `stream_yaml_value`'s `Sequence` arm writes them: a
        // foot comment is followed by a blank line when another item comes after it.
        let level_indent: String = core::iter::repeat_n(unit, current_indent).collect();
        let mut prev_had_foot = false;
        let mut held_key = None;
        for cursor in iter {
            let item_wrapper = cursor.sequence_item_wrapper();
            if !first {
                if prev_had_foot {
                    out.write_char('\n')?;
                }
                out.write_char('\n')?;
                write_yaml_indent(out, current_indent, unit)?;
            }
            first = false;
            // A comment on a bare `-` whose value deferred to the next line (#1079, #6736), as the
            // `Sequence` arm of `stream_yaml_value` reads it: it lives on the item's wrapper.
            let wrapper_comment_span = item_wrapper.as_ref().and_then(|wrapper| {
                wrapper
                    .index
                    .get_line_comments(wrapper.bp_pos)
                    .first()
                    .copied()
            });
            let wrapper_comment = item_wrapper.as_ref().and_then(YamlCursor::line_comment_raw);
            // Whether this element owns a foot comment (an item's, or the document's for `[.]`), which
            // a non-empty flow mapping marks with a trailing `,` (#5058, #3475).
            let document_foot_owned = document_foot
                && item_wrapper.is_none()
                && cursor.index.has_standalone_comments()
                && cursor.is_document_content()
                && !cursor.index.get_foot_comments(cursor.bp_pos).is_empty();
            let owns_foot = match &item_wrapper {
                Some(wrapper) => cursor.item_owns_foot(wrapper.bp_pos, cursor.bp_pos),
                None => document_foot_owned,
            };
            // Mirrors `stream_yaml_value`'s `Sequence` block-style arm
            // exactly, including its `#785` compact-form handling (see the
            // comment there).
            let style = cursor.style();
            if is_yaml_cursor_container(&cursor) && style != "flow" {
                if let Some(wrapper) = &item_wrapper {
                    cursor.write_item_head_comments_at(
                        out,
                        &level_indent,
                        wrapper.bp_pos,
                        cursor.bp_pos,
                    )?;
                } else if !cursor.is_document_content() {
                    cursor.write_head_comments_at(out, &level_indent, cursor.bp_pos)?;
                }
                let anchor = cursor.anchor();
                // #2619: `is_yaml_cursor_container` above already proves
                // `cursor` isn't `Alias`, so `None` skips a second resolve.
                let tag = cursor.explicit_tag_at(None);
                if let Some(comment) = wrapper_comment {
                    // The comment keeps the dash's line and the value starts on the next one.
                    out.write_str("- ")?;
                    out.write_str(comment)?;
                    out.write_char('\n')?;
                    out.write_str(&child_indent)?;
                    cursor.stream_yaml_value_at(
                        None,
                        out,
                        &child_indent,
                        indent_spaces,
                        unit,
                        sort_keys,
                        true,
                        None,
                        None,
                        false,
                        &mut held_key,
                    )?;
                } else if anchor.is_some() || tag.is_some() {
                    out.write_char('-')?;
                    write_anchor_tag(out, anchor, tag)?;
                    out.write_char('\n')?;
                    // Same "compact" rule as the non-anchored `else` arm
                    // below: the value's own content aligns under the `- `
                    // prefix's width, not a full indent step (#1484, the
                    // `--slurp` counterpart of #1362's fix to
                    // `stream_yaml_value`'s own Sequence arm -- the anchor/
                    // tag prefix occupies the `- ` slot on its own line, but
                    // that doesn't change how deep its value nests).
                    //
                    out.write_str(&child_indent)?;
                    cursor.stream_yaml_value_at(
                        None,
                        out,
                        &child_indent,
                        indent_spaces,
                        unit,
                        sort_keys,
                        true,
                        None,
                        None,
                        false,
                        &mut held_key,
                    )?;
                } else {
                    out.write_str("- ")?;
                    cursor.stream_yaml_value_at(
                        None,
                        out,
                        &child_indent,
                        indent_spaces,
                        unit,
                        sort_keys,
                        true,
                        None,
                        None,
                        false,
                        &mut held_key,
                    )?;
                }
                write_node_line_comments(out, &level_indent, &cursor)?;
            } else {
                // Review (#1115) found this branch was the fourth,
                // still-unfixed copy of the #1132 anchor-only pattern --
                // hand-writing the anchor and never checking
                // `explicit_tag()`, unlike its container-branch sibling
                // just above (fixed via `write_anchor_tag`) and
                // `stream_yaml_value`'s own equivalent Sequence-loop scalar
                // branch (fixed via `write_deferred_value`). It also drops
                // the tag on a genuinely deferred-and-absent top-level
                // scalar, e.g. a slurped source document that's nothing but
                // `&anc !!mytag` -- a shape the doc comment above this
                // function claimed had no `--slurp` repro; one was found
                // live (`- &anc null` instead of `- &anc !!mytag`), so this
                // now routes through the same `write_deferred_value` helper
                // instead of hand-writing the anchor.
                // #1485: every `- ` item is individually "compact" in real
                // yq -- `child_indent` (already computed above), not a
                // fresh normal step off `own_indent`, is the right value
                // here.
                if let Some(wrapper) = &item_wrapper {
                    cursor.write_item_head_comments_with_dash(
                        out,
                        &level_indent,
                        wrapper.bp_pos,
                        cursor.bp_pos,
                        wrapper_comment_span,
                    )?;
                } else if !cursor.is_document_content()
                    || (document_foot
                        && cursor.bp_pos == FIRST_DOCUMENT_BP
                        && cursor.follows_byte_order_mark())
                {
                    // #8783: `[.a]` over a value written below its key keeps the value's own head
                    // comments above its `- ` entry.
                    // #7089: behind a byte-order mark yq sets no header aside, so `[.]` over a
                    // scalar (or flow-collection) root keeps the comment the mark left on the node.
                    cursor.write_head_comments_at(out, &level_indent, cursor.bp_pos)?;
                }
                out.write_char('-')?;
                let header_comment = if owns_foot
                    && cursor.style() == "flow"
                    && matches!(cursor.value(), YamlValue::Mapping(fields) if !fields.is_empty())
                {
                    // #5058: go-yaml writes a `,` before the `}` of a non-empty flow mapping that
                    // owns a foot comment (`- {a: 1,}`).
                    let mut rendered = String::new();
                    let header_comment = write_deferred_value_with_header_comment(
                        &mut rendered,
                        &cursor,
                        &child_indent,
                        own_indent.chars().count(),
                        indent_spaces,
                        unit,
                        sort_keys,
                    )?;
                    if rendered.ends_with('}') && !rendered.contains('\n') {
                        rendered.insert(rendered.len() - 1, ',');
                    }
                    out.write_str(&rendered)?;
                    header_comment
                } else {
                    write_deferred_value_with_header_comment(
                        out,
                        &cursor,
                        &child_indent,
                        own_indent.chars().count(),
                        indent_spaces,
                        unit,
                        sort_keys,
                    )?
                };
                if !header_comment {
                    write_node_line_comments(out, &level_indent, &cursor)?;
                }
            }
            // An element that is a document's own content (`[.]`) owns the document's foot comment.
            // yq writes it after a blank line when the document is a block collection, ahead of the
            // sequence it was nested in, and directly under a scalar or flow collection (#3475).
            if document_foot_owned {
                let mut foot = String::new();
                if cursor.write_foot_comments_at(&mut foot, &level_indent, cursor.bp_pos)? {
                    if cursor.is_container() && cursor.style() != "flow" {
                        out.write_char('\n')?;
                    }
                    out.write_str(&foot)?;
                }
            }
            prev_had_foot = match &item_wrapper {
                Some(wrapper) => cursor.write_item_foot_comments_at(
                    out,
                    &level_indent,
                    wrapper.bp_pos,
                    cursor.bp_pos,
                )?,
                None => false,
            };
        }
        Ok(())
    }
}

/// Stream a YAML string value with smart quoting.
/// Write a non-`String` mapping key as a YAML scalar (issue #222).
///
/// Resolves an alias-to-scalar key to its content with smart quoting;
/// any other complex key (mapping, sequence, null, error, unresolved or
/// non-scalar alias) becomes `""`. Raises a decode failure if an alias resolves
/// to an undecodable string (#8511).
#[cold]
#[inline(never)]
fn stream_yaml_nonstring_key<W: AsRef<[u64]>, Out: core::fmt::Write>(
    out: &mut Out,
    key: &YamlValue<'_, W>,
) -> StreamResult {
    let s = key.checked_key_string().map_err(decode_failure)?;
    if needs_yaml_quoting(&s) {
        Ok(write_go_yaml_double_quoted(out, &s)?)
    } else {
        Ok(out.write_str(&s)?)
    }
}

/// The indentation indicator a block scalar holding `decoded` needs (#836).
///
/// `Ok(None)` for none, `Ok(Some(n))` for `|n`/`>n`, and `Err(())` when one is needed but
/// cannot be written, which makes the caller quote the value instead.
///
/// A block scalar's content indentation is either explicit (`|N`) or auto-detected
/// from the first non-blank content line. If that line has literal leading
/// whitespace of its own (only possible when the source itself used an explicit
/// indent indicator, since auto-detection always consumes all of a first line's
/// leading whitespace as structural), omitting the indicator makes a re-parse
/// misjudge where the structural indent ends - corrupting the content on
/// round-trip. A first line that starts with a tab needs one as well: a reader takes the tab
/// for indentation and refuses the block (#8750).
///
/// `digit` is the indicator's value: the content's column less the column of the node it
/// hangs from (the key of a mapping value, the dash of a sequence item), which is one
/// indent step for a mapping value and two for an item (`block_digit` of
/// `stream_yaml_value_at`, #8750).
#[allow(clippy::result_unit_err)] // private, and `()` is the only way it can fail
fn block_scalar_indent_hint(decoded: &str, digit: usize) -> Result<Option<u8>, ()> {
    let first_content_line = decoded.split('\n').find(|line| !line.is_empty());
    let needs_explicit_indent =
        first_content_line.is_some_and(|line| line.starts_with([' ', '\t']));
    if needs_explicit_indent {
        // The indicator digit is only valid as a single ASCII digit 1-9 (YAML
        // 1.2 §8.1.1.1) - a width outside that range can't be
        // represented at all.
        match u8::try_from(digit) {
            Ok(n) if (1..=9).contains(&n) => Ok(Some(n)),
            _ => Err(()),
        }
    } else {
        Ok(None)
    }
}

/// Write a block scalar (`|` literal or `>` folded), re-emitting its
/// original style instead of falling back to [`stream_yaml_block_scalar_quoted`]'s
/// smart quoting (#836). `decoded` is the scalar's already-decoded value
/// (`YamlString::as_str()`'s output) - never empty, the caller already
/// checked. `indent` is the indentation each content line gets: the same
/// "one level deeper" string `stream_yaml_value`'s Mapping/Sequence arms
/// already compute for every scalar value - block content is just the
/// first case that actually *writes* it. `explicit_indent` is `Some(n)`
/// (1-9) to write an explicit indentation indicator (`|n`/`>n`) rather
/// than rely on auto-detection - the caller already determined this is
/// needed (`decoded`'s first content line itself starts with a space,
/// which only auto-detection can misjudge) and that `n` fits a single
/// digit.
///
/// Two things can't be read off `decoded` alone and need deriving:
///
/// - **Chomping indicator** ([`chomping_indicator`]). Whatever comes right
///   after this function returns (the mapping-field/sequence-item loop's
///   own `\n` + indent before the next sibling, or the document's own
///   final on_value newline if this is the last value in the whole
///   output) already writes exactly one `\n` unconditionally, the same
///   "exactly one separator follows every value" invariant every other
///   scalar already relies on. So this function deliberately writes its
///   own trailing run of `\n`s *one short* of `decoded`'s, leaving that
///   last one for whatever already-existing code writes next rather than
///   double up on it.
/// - **Folded-style embedded breaks** ([`widen_folded_breaks`]). A single
///   `\n` between two equally-indented lines folds back to a space on
///   re-parse (YAML 1.2 §8.1.3) - it takes a *blank line* (two breaks) for
///   an embedded `\n` to survive. Literal style has no such ambiguity
///   (every `\n` is already literal), so only `folded` needs this.
///
/// Both rules were derived empirically against the pinned real `yq`
/// oracle (v4.53.3) across the full clip/strip/keep × embedded/trailing
/// newline-run space, not from the YAML spec alone - the "one short, let
/// the caller's own separator supply the last one" trick in particular
/// isn't something real yq does (its own re-encoding is one write with no
/// such external dependency), but produces byte-identical output because
/// this codebase already unconditionally writes exactly one `\n` after
/// every value, at every nesting depth, before starting the next thing.
///
/// The explicit-indent digit itself deliberately diverges from the pinned
/// oracle in one confirmed-broken corner case: real yq v4.53.3 omits the
/// indicator (and produces YAML that fails to re-parse) when the content's
/// first line is *blank* and only a later line needs the disambiguation -
/// verified reproducible against the pinned binary. This function always
/// looks past leading blank lines to the first real content line instead,
/// so it never emits that corruption - a deliberate correctness-over-
/// byte-match call, not an oversight.
fn stream_yaml_block_scalar<Out: core::fmt::Write>(
    out: &mut Out,
    decoded: &str,
    indent: &str,
    explicit_indent: Option<u8>,
    folded: bool,
) -> core::fmt::Result {
    out.write_char(if folded { '>' } else { '|' })?;
    if let Some(n) = explicit_indent {
        write!(out, "{n}")?;
    }
    crate::text::stream_region::note_block_scalar(matches!(
        chomping_indicator(decoded),
        ChompingIndicator::Keep
    ));
    out.write_str(match chomping_indicator(decoded) {
        ChompingIndicator::Clip => "",
        ChompingIndicator::Strip => "-",
        ChompingIndicator::Keep => "+",
    })?;

    // Literal enforces the "one newline short" trailing invariant by
    // stripping decoded's own final `\n` before the per-line loop below
    // ever sees it; folded's trailing run only follows the same rule when
    // an explicit indent digit was just written above - with auto-detect
    // (`explicit_indent.is_none()`), folded's trailing run keeps its own
    // "+1" quirk instead, matching real yq's own encoder: verified against
    // the oracle that an explicit-indent folded scalar's trailing run
    // behaves exactly like literal's (no extra blank line before whatever
    // follows), while a bare `>` scalar's does not (#836 review).
    let content: Cow<str> = if folded {
        widen_folded_breaks(decoded, explicit_indent.is_some())
    } else {
        Cow::Borrowed(decoded.strip_suffix('\n').unwrap_or(decoded))
    };

    for line in content.split('\n') {
        out.write_char('\n')?;
        if !line.is_empty() {
            out.write_str(indent)?;
            out.write_str(line)?;
        }
    }
    Ok(())
}

/// Fall back to `needs_yaml_quoting`-driven smart quoting for a block
/// scalar's already-decoded value, exactly like
/// [`stream_yaml_string_value`]'s own `_` (block scalar) arm - shared
/// so a block scalar disqualified from [`stream_yaml_block_scalar`]
/// (empty, a trailing space, a character the emitter will not write raw, or an
/// unrepresentable explicit-indent digit) can reuse the decode `stream_yaml_value`'s
/// `String` arm already performed rather than pay for a second one inside
/// `stream_yaml_string_value` (#836 review).
fn stream_yaml_block_scalar_quoted<Out: core::fmt::Write>(
    out: &mut Out,
    decoded: &str,
) -> core::fmt::Result {
    if needs_yaml_quoting(decoded) {
        write_go_yaml_double_quoted(out, decoded)
    } else {
        out.write_str(decoded)
    }
}

/// The minimal [`ChompingIndicator`] that makes a re-emitted block scalar
/// decode back to exactly `decoded` (#836) - clip if there's exactly one
/// trailing `\n` (the default, no indicator needed), strip if there's
/// none, keep if there's more than one (a plain clip/strip re-parse would
/// collapse or drop the rest).
fn chomping_indicator(decoded: &str) -> ChompingIndicator {
    match decoded.strip_suffix('\n') {
        None => ChompingIndicator::Strip,
        // A lone `\n` is kept too (`|+`): clipping it would read back as `""`.
        Some(rest) if !rest.is_empty() && !rest.ends_with('\n') => ChompingIndicator::Clip,
        Some(_) => ChompingIndicator::Keep,
    }
}

/// Widen every *embedded* (non-trailing) run of `\n` in a folded scalar's
/// decoded value by one `\n` - but only where widening is actually needed
/// to survive folding back to a space on re-parse; see
/// [`stream_yaml_block_scalar`]'s doc comment. The scalar's own trailing
/// run is otherwise left untouched (auto-detect's "+1" trailing quirk,
/// relying on the caller's own separator to supply the last one), unless
/// either `explicit_indent_used` (an explicit indent digit was written)
/// or the *last* content line before the trailing run is itself
/// more-indented - either one says to instead strip one `\n` from the
/// trailing run, matching real yq's own encoder (verified against the
/// pinned oracle across all four `{explicit indent, auto-detect} ×
/// {last line plain, last line more-indented}` combinations: the "+1"
/// trailing quirk fires only for auto-detect *with* a plain last line;
/// every other combination behaves exactly like literal's trailing run,
/// #836 review - the second condition wasn't obvious from the explicit-
/// indent tests alone, since explicit-indent content commonly has every
/// line more-indented, only one variable moving at a time revealed there
/// were two).
///
/// A run between two content lines needs widening only when *neither*
/// line is "more-indented" (starts with a space/tab of its own literal
/// content, distinct from this function's structural `indent` - decoding
/// already strips that off, so what's left is exactly YAML 1.2 §8.1.3's
/// "more-indented" test). Folding only ever collapses a break between two
/// lines at the *same* indentation; a break next to a more-indented line
/// is never folded in the first place; widening it anyway would insert an
/// extra blank line decoding never produced (confirmed against the pinned
/// oracle: an explicit-indent block scalar whose content lines all carry
/// their own extra leading space - the common case once an indicator is
/// needed at all - must NOT have its embedded breaks widened, #836
/// review).
///
/// One real divergence from the pinned oracle is deliberate here: real
/// yq's own encoder widens a "mixed" run too (a plain line transitioning
/// to a more-indented one, or vice versa) whenever the *earlier* line is
/// plain - i.e. it's asymmetric, widening a plain→indented transition but
/// not an indented→plain one, even though YAML 1.2 §8.1.3 treats both
/// identically ("either" side more-indented suppresses folding, full
/// stop). Confirmed non-idempotent: piping a plain→indented block scalar
/// through real yq `.` twice adds a blank line the *first* pass's own
/// decoded value never had - genuine data corruption, not a style choice
/// to replicate (a wider sweep against the oracle across style × chomping
/// × context surfaced this beyond the narrower "both sides indented"
/// cases found first; every case in that sweep where this function's
/// output disagreed with the oracle was independently confirmed to
/// round-trip losslessly on this function's side and lossily on the
/// oracle's, #836 review).
///
/// Borrows `decoded` unchanged (no allocation) whenever there's nothing to
/// widen and no trailing reduction needed - true for the common case of a
/// single auto-detected-indent paragraph with no embedded blank lines or
/// more-indented runs, where the only `\n` is the scalar's own trailing
/// one. A single physical line can only be more-indented under an
/// explicit indent digit (auto-detection always consumes a lone first
/// line's own leading whitespace as structural, leaving none behind) -
/// so `explicit_indent_used` is the only trailing-reduction trigger this
/// fast path needs to check; the "last line more-indented" condition can
/// only arise with 2+ physical lines, which always means an embedded run
/// exists too and takes the full-scan path below instead.
fn widen_folded_breaks(decoded: &str, explicit_indent_used: bool) -> Cow<'_, str> {
    // A kept (`>+`) run is written as with an explicit indent: its last break is the separator's.
    // go-yaml writes one empty line more after one that does not start with a break, so its value
    // gains a newline on every pass (#8749, and #6446 for a value of nothing but breaks).
    let exact_trailing_run =
        explicit_indent_used || matches!(chomping_indicator(decoded), ChompingIndicator::Keep);
    let trailing_run_start = decoded.trim_end_matches('\n').len();
    // `decoded[..trailing_run_start]` is everything before the scalar's own
    // trailing run - correct even when there IS no trailing run at all
    // (strip chomping, `trailing_run_start == decoded.len()`), in which
    // case it's simply the whole string: an embedded `\n` still needs
    // finding there (#836 review - an earlier version of this check added
    // a redundant `trailing_run_start != decoded.len()` guard that
    // short-circuited straight past this exact case, silently skipping
    // widening for any strip-chomped folded scalar with an embedded
    // blank line).
    let has_embedded = decoded[..trailing_run_start].contains('\n');
    if !has_embedded {
        // Nothing to widen - narrowing a borrowed slice by one trailing
        // `\n` (if needed) is still allocation-free.
        return if exact_trailing_run && decoded.ends_with('\n') {
            Cow::Borrowed(&decoded[..decoded.len() - 1])
        } else {
            Cow::Borrowed(decoded)
        };
    }

    let bytes = decoded.as_bytes();
    let mut result = String::with_capacity(decoded.len() + 4);
    let mut line_start = 0; // start of the line currently being scanned
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\n' {
            i += 1;
            continue;
        }
        // Found the end of a line (`line_start..i`) - push its own text,
        // then measure the `\n` run that follows it. `\n` is always a
        // single UTF-8 byte and never part of a multi-byte sequence, so
        // byte-indexed slicing here stays on char boundaries.
        result.push_str(&decoded[line_start..i]);
        let run_start = i;
        while i < bytes.len() && bytes[i] == b'\n' {
            i += 1;
        }
        // #6446: a run of breaks the string starts with has no line before it to fold into, so it is written
        // as it is. Widening it wrote one empty line too many, which read back as another value (`"\n\nx\n"`
        // became `"\n\n\nx\n"`); go-yaml's writer widens nothing for a string that starts with a break.
        if run_start == 0 {
            result.push_str(&decoded[run_start..i]);
            line_start = i;
            continue;
        }
        let is_trailing_run = run_start >= trailing_run_start;
        // The line just scanned (`line_start..run_start`) is non-empty by
        // construction here - see this function's own doc comment on why
        // a truly blank "line" never becomes a `prev`/`next` check target
        // (its own boundary bytes are `\n`, which never match `b' ' |
        // b'\t'`, so it degrades to `false` automatically either way).
        let prev_more_indented = matches!(bytes[line_start], b' ' | b'\t');
        if is_trailing_run && (exact_trailing_run || prev_more_indented) {
            // The run is non-empty by construction (`trailing_run_start !=
            // decoded.len()`, checked above) - safe to omit its last `\n`.
            result.push_str(&decoded[run_start..i - 1]);
        } else {
            result.push_str(&decoded[run_start..i]);
            if !is_trailing_run {
                let next_more_indented = matches!(bytes.get(i), Some(b' ' | b'\t'));
                if !prev_more_indented && !next_more_indented {
                    result.push('\n');
                }
            }
        }
        line_start = i;
    }
    result.push_str(&decoded[line_start..]);
    Cow::Owned(result)
}

/// Stream a YAML string value, preserving its own quoting style.
///
/// `canonicalize` (#996) is
/// [`YamlIndex::canonicalize_numbers`](super::index::YamlIndex::canonicalize_numbers)
/// -- see [`json_sourced_canonical_float`] for what this means. It is also the
/// index's "this text is JSON" flag, so it selects the `DoubleQuoted` arm's
/// JSON-sourced style too (#3575): a JSON string has no YAML style to preserve,
/// and is written the way yq's encoder writes one
/// ([`go_yaml_string_style`]). Beyond that arm, only the
/// `Unquoted` arm is affected: a JSON-sourced plain scalar's own source
/// spelling is what's wrong for a `Float` (real yq re-serializes it
/// through `f64`, e.g. `1.50` -> `1.5`), the same way it's wrong for JSON
/// output -- this arm just didn't have any type-resolution logic to begin
/// with (a genuine YAML plain scalar echoes verbatim by design, #918/#836),
/// so the fix is to add it rather than bypass existing arms.
///
/// `flow` is whether the scalar sits inside `[...]` or `{...}` (an entry or a key of one):
/// go-yaml's emitter writes a plain scalar holding a `:` or `?` there single-quoted, so the
/// verbatim echo of the `Unquoted` arm does the same (#5467).
fn stream_yaml_string_value<Out: core::fmt::Write>(
    out: &mut Out,
    s: &YamlString<'_>,
    canonicalize: bool,
    is_key: bool,
    block: Option<(&str, usize)>,
    flow: bool,
) -> StreamResult {
    // Try to get the string value. Decoded exactly once: the `Err` arm below is the *only*
    // decode-failure check on this path, so the P9 streaming fast path never pays a second pass
    // over a scalar that decodes fine.
    let str_val = match s.as_str() {
        Ok(v) => v,
        // A JSON key with invalid UTF-8 prints with U+FFFD for each bad byte (#4536); any other
        // undecodable key or value raises a decode failure (#1615, #8511).
        Err(YamlStringError::InvalidUtf8) if is_key => match json_key_with_replacement_chars(s) {
            Some(text) => Cow::Owned(text),
            None => return Err(decode_failure(YamlStringError::InvalidUtf8)),
        },
        Err(e) => return Err(decode_failure(e)),
    };

    // #4865: a source single-quoted or plain scalar that holds U+2028/U+2029 is read as a line
    // break by yq's scanner, which the emitter then spells as a multi-line single-quoted scalar
    // (`'x<LS>  y'`, the break followed by the indent), never plain.
    if let Some(scalar) = block.and_then(|(indent, step)| {
        s.may_hold_unicode_line_separator()
            .then(|| go_yaml_unicode_separator_scalar(&str_val, indent, step))
            .flatten()
    }) {
        return Ok(out.write_str(&scalar)?);
    }

    // For quoted strings, preserve the quoting style
    match s {
        // #3575: a JSON string has no YAML style of its own to preserve, so
        // `canonicalize` (a JSON-sourced index, see above) hands the choice to
        // the encoder yq itself uses. A string it declines to decide (one with a
        // line break) is written by `go_yaml_multiline_scalar` in block context (#3587).
        YamlString::DoubleQuoted { .. } if canonicalize => {
            match write_go_yaml_string(out, &str_val, false) {
                Some(written) => Ok(written?),
                // #3587: a line break is what it declined. In block context (`block` is the
                // indent of a literal block's lines and the width of one indent step) yq
                // writes a literal block, or single quotes across lines, where go-yaml's
                // emitter allows one; otherwise, and for the rest, double quotes with
                // go-yaml's own escapes (`\N`, `\U0001F600`).
                None => match block
                    .and_then(|(indent, step)| go_yaml_multiline_scalar(&str_val, indent, step))
                {
                    Some(scalar) => Ok(out.write_str(&scalar)?),
                    None => Ok(write_go_yaml_double_quoted(out, &str_val)?),
                },
            }
        }
        YamlString::DoubleQuoted { .. } => Ok(write_go_yaml_double_quoted(out, &str_val)?),
        YamlString::SingleQuoted { .. } => {
            // #6058: yq keeps the single quotes across a line feed, one empty line per `\n`.
            if let Some(scalar) = block.and_then(|(indent, _)| {
                s.may_hold_line_feed()
                    .then(|| go_yaml_single_quoted_line_feed(&str_val, indent))
                    .flatten()
            }) {
                return Ok(out.write_str(&scalar)?);
            }
            Ok(write_go_yaml_single_quoted(out, &str_val)?)
        }
        YamlString::Unquoted { .. } => {
            // #996: checked before the verbatim-echo fallback below,
            // which is for genuine YAML source text only. A non-finite
            // `.inf`/`-.inf`/`.nan` result from `json_sourced_canonical_float`
            // is unreachable here (JSON has no such literal), but if it
            // ever weren't, falling through to the verbatim echo (this
            // arm's pre-#996 behavior) is still the right answer, rather
            // than fabricating a YAML-specific non-finite spelling this
            // function has never needed before.
            if let Some(number) =
                json_sourced_canonical_float(resolve_plain(&str_val), &str_val, canonicalize)
            {
                return Ok(number.write(out)?);
            }
            // #6737: a plain scalar the source folded across blank lines holds line breaks, which
            // go-yaml's emitter spells as a literal block in block context (`|-`), where the
            // fallback below would write one double-quoted line with `\n` escapes.
            if let Some(scalar) = block
                .filter(|_| s.raw_bytes().contains(&b'\n'))
                .and_then(|(indent, step)| go_yaml_multiline_scalar(&str_val, indent, step))
            {
                return Ok(out.write_str(&scalar)?);
            }
            // Source plain scalar: re-emit verbatim so both the scalar type and
            // its representation survive (`1`, `true`, `1.0`, `.5`, `yes`),
            // matching yq. Quote only when the decoded value cannot round-trip
            // as a plain scalar (empty, control chars / newlines from folded
            // multiline plains with blank lines, or a leading sequence-entry
            // indicator — `- x` emitted bare under a `- ` would read back as a
            // nested sequence, #332).
            if flow && str_val == "-" {
                // #6737: a lone `-` inside `[...]` or `{...}` is single-quoted by yq.
                Ok(write_go_yaml_single_quoted(out, &str_val)?)
            } else if str_val.is_empty()
                || (!str_val.bytes().all(|b| (0x20..0x7F).contains(&b))
                    && (str_val.bytes().any(|b| b < 0x20) || has_unwritable_char(&str_val)))
                || starts_seq_entry(str_val.as_bytes(), 0)
            {
                Ok(write_go_yaml_double_quoted(out, &str_val)?)
            } else if str_val.starts_with("---") || str_val.starts_with("...") {
                // #6737: go-yaml's emitter takes a plain scalar that starts like a document
                // marker (`---`, `... x`, `---x`) to single quotes, in every context.
                Ok(write_go_yaml_single_quoted(out, &str_val)?)
            } else if flow
                && str_val.bytes().any(|b| matches!(b, b':' | b'?'))
                && flow_plain_needs_single_quotes(&str_val)
            {
                Ok(write_go_yaml_single_quoted(out, &str_val)?)
            } else if is_key && str_val.ends_with(':') {
                // #9203: a plain key can end in a colon (`a :: 1` is the key `a :`), which go-yaml's
                // emitter reads as a `:` before a blank (the end of the key included) and so quotes
                // (`'a :': 1`). A plain value cannot end that way, so only a key reaches this.
                Ok(write_go_yaml_single_quoted(out, &str_val)?)
            } else {
                Ok(out.write_str(&str_val)?)
            }
        }
        // Block scalar reached here either because `stream_yaml_value`'s
        // `String` arm already tried `stream_yaml_block_scalar`'s
        // style-preserving path and fell through knowing this fallback is
        // needed (#836), or via `write_yaml_field_key` for an explicit-key
        // block scalar (`? |\n  key\n: value`), which never attempts block
        // style for a *key* at all - both want the same smart quoting.
        _ => Ok(stream_yaml_block_scalar_quoted(out, &str_val)?),
    }
}

/// Check if a string needs quoting in YAML.
fn needs_yaml_quoting(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }

    let bytes = s.as_bytes();

    // Check first character - indicators that require quoting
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

    // Check for special values that look like YAML keywords
    let lower = s.to_lowercase();
    if matches!(
        lower.as_str(),
        "null" | "~" | "true" | "false" | "yes" | "no" | "on" | "off" | ".inf" | "-.inf" | ".nan"
    ) {
        return true;
    }

    // Check if it looks like a number
    if looks_like_yaml_number(s) {
        return true;
    }

    // Check for characters that need escaping
    for b in bytes {
        if *b < 0x20 || *b == b':' || *b == b'#' {
            return true;
        }
    }

    // ...and for one the emitter will not write raw (DEL, a C1 control, U+FEFF, an astral
    // character), which only double quotes can spell (#4858).
    has_unwritable_char(s)
}

/// Check if a string looks like a number.
fn looks_like_yaml_number(s: &str) -> bool {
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

    // Check remaining characters
    let mut has_dot = false;
    let mut has_exp = false;
    while i < bytes.len() {
        match bytes[i] {
            b'0'..=b'9' => {}
            b'.' if !has_dot && !has_exp => has_dot = true,
            b'e' | b'E' if !has_exp => {
                has_exp = true;
                // Optional sign after exponent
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

#[cfg(test)]
mod tests;
