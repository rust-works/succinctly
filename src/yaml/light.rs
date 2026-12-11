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
    write_go_yaml_double_quoted, write_go_yaml_single_quoted, write_go_yaml_string,
};
use super::flow_layout::{flow_continuation, render_flow, FlowItem};
use super::index::YamlIndex;
use super::line_break::{blank_line_between, is_line_break, line_break_len};
use super::scalar::{
    could_be_null_or_bool, is_non_specific_tag, is_overflowed_int_literal,
    is_preservable_float_literal, is_spelled_int, is_zero_padded_with_8_or_9,
    preservable_float_literal_text, resolve_plain, resolve_plain_sourced, resolve_tagged,
    whole_float_as_int, yq_tagged_no_match, ResolvedScalar,
};
use super::{starts_inline_seq_entry, starts_seq_entry};
use crate::text::stream_region::{RegionGuard, StreamRegion};

/// Where the result being streamed as YAML starts (#8492): the bp position of its root node, or 0
/// while no result has set one. An alias whose anchor lies before it names a node the result does
/// not contain, so `*name` there could not be read back (`unknown anchor`); the writer writes the
/// node instead, and a node written from before the floor carries none of its own anchors (they
/// could re-declare a name the result uses: `&n [old]` inside the copy would capture a later
/// `*n` meant for the result's `&n [new]`). A thread's own value, since results are streamed on
/// several threads at once in tests. Without `std` there is no thread-local, and every alias is
/// written as `*name`.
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
        /// Where the result ends when it is a run of a sequence's elements rather than one node
        /// (yq's slice alone, #8444): the close of the run's last element. `None` for one node,
        /// which ends at its own close.
        end: Option<usize>,
        /// The anchor names on nodes inside the result, read once, when first needed.
        inside: Option<HashSet<String>>,
        /// The name given to each node from outside the result, by its bp position.
        given: HashMap<usize, Rc<str>>,
        /// The names in `given`.
        taken: HashSet<Rc<str>>,
        /// For a name whose suffixed forms were tried, the next suffix to try.
        next_suffix: HashMap<String, usize>,
    }

    std::thread_local! {
        static FLOOR: RefCell<Floor> = RefCell::new(Floor::default());
    }

    pub(super) fn get() -> usize {
        FLOOR.with(|f| f.borrow().root)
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

    /// [`enter`] for a result that is a run of one sequence's elements (#8444): it starts at the
    /// first element's bp position and ends at `end`, the close of the last.
    pub(super) fn enter_run(floor: usize, end: usize) -> Floor {
        FLOOR.with(|f| {
            f.replace(Floor {
                root: floor,
                end: Some(end),
                ..Floor::default()
            })
        })
    }

    /// The end [`enter_run`] set, if any.
    pub(super) fn end() -> Option<usize> {
        FLOOR.with(|f| f.borrow().end)
    }

    pub(super) fn leave(previous: Floor) {
        FLOOR.with(|f| f.replace(previous));
    }

    /// The name the node at `target` was written with in this result, so `*name` names it.
    pub(super) fn named(target: usize) -> Option<Rc<str>> {
        FLOOR.with(|f| f.borrow().given.get(&target).cloned())
    }

    /// Gives the node at `target`, whose anchor is `name`, a name no node inside the result has
    /// (`inside` lists those, and is read once per result) and no other outside node was given:
    /// `name` itself when it is free, else `name__k` for the first free `k`. The name is taken
    /// before the node is written, so a node copied inside it cannot take it as well.
    pub(super) fn give_name<'n>(
        name: &str,
        target: usize,
        inside: impl FnOnce() -> std::vec::Vec<&'n str>,
    ) -> Option<Rc<str>> {
        FLOOR.with(|f| {
            let mut f = f.borrow_mut();
            let f = &mut *f;
            let inside = f
                .inside
                .get_or_insert_with(|| inside().into_iter().map(String::from).collect());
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

    pub(super) fn get() -> usize {
        0
    }

    pub(super) fn enter(_floor: usize) -> Floor {
        Floor
    }

    pub(super) fn enter_run(_floor: usize, _end: usize) -> Floor {
        Floor
    }

    pub(super) fn end() -> Option<usize> {
        None
    }

    pub(super) fn leave(_previous: Floor) {}

    pub(super) fn named(_target: usize) -> Option<alloc::rc::Rc<str>> {
        None
    }

    pub(super) fn give_name<'n>(
        _name: &str,
        _target: usize,
        _inside: impl FnOnce() -> alloc::vec::Vec<&'n str>,
    ) -> Option<alloc::rc::Rc<str>> {
        None
    }
}

/// The nodes yq's JSON encoder has exploded, as the bp ranges they cover (#8669).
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
    /// Where the result's own nodes start and end.
    own: (usize, usize),
    /// What was exploded before it, and by the merges written so far.
    exploded: ExplodedNodes,
    /// Whether the node being written was reached through an alias.
    aliased: bool,
}

impl JsonWalk {
    /// For the result rooted at `root`. `in_place` is a node of the document, which later results
    /// then find exploded; an element of a constructed sequence is a copy, and is not.
    fn new<W: AsRef<[u64]>>(root: &YamlCursor<'_, W>, in_place: bool) -> Self {
        let mut walk = Self {
            own: (0, usize::MAX),
            exploded: ExplodedNodes::default(),
            aliased: false,
        };
        // Without an alias nothing asks, so nothing is looked up.
        if root.index.has_aliases() {
            walk.own = bp_range(root);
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

    /// [`Self::enter`] for a result that is the run of one sequence's elements from `first` to
    /// `last` (yq's slice alone, #8444): an alias whose anchor lies before `first` is outside it.
    fn enter_run<W: AsRef<[u64]>>(first: &YamlCursor<'_, W>, last: &YamlCursor<'_, W>) -> Self {
        Self {
            previous: first.index.has_aliases().then(|| {
                let end = first
                    .index
                    .bp()
                    .find_close(last.bp_pos)
                    .unwrap_or(last.bp_pos);
                alias_floor::enter_run(first.bp_pos, end)
            }),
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
const FIRST_DOCUMENT_BP: usize = 1;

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
        write_foot_comment_lines(out, indent, self.text, self.index.get_foot_comments(bp))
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
    fn header_end(&self) -> usize {
        self.index.yq_header(|| yq_header_len(self.text)).0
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
            //     `a: - x` produce. Invalid YAML — the strict validator rejects both — but
            //     the parser records a real trimmed end past the content, and dropping that
            //     content silently is a worse failure mode than preserving the text.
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
            // Flow sequence
            return YamlValue::Sequence(YamlElements::from_sequence_cursor(*self));
        }
        if byte == b'{' {
            // Flow mapping
            return YamlValue::Mapping(YamlFields::from_mapping_cursor(*self));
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
        let Some(own) = self.text_position() else {
            return false;
        };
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
            && blank_lines_between(self.text, block_end, pos) > 0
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
            let blank = line.iter().all(|b| matches!(b, b' ' | b'\t' | b'\r'));
            if !blank {
                if marker.is_some() || !is_marker_line(line) {
                    return false;
                }
                marker = Some(at);
            }
            at += line.len() + 1;
        }
        marker
            .is_some_and(|marker| blank_lines_between(self.text, block_end, block_end + marker) > 0)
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
    /// this directly until #2664 folded it onto the library's walk. Nothing
    /// outside the library calls it now.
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
                    pos += 1;
                    // Anchor name characters (per YAML spec, anchors can
                    // contain alphanumerics, underscores, hyphens, and also
                    // colons in some contexts).
                    while pos < self.text.len() {
                        match self.text[pos] {
                            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b':' => {
                                pos += 1;
                            }
                            _ => break,
                        }
                    }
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
                        return first_cursor.stream_json_value(
                            out,
                            0,
                            indent.width,
                            indent.unit,
                            sort_keys,
                            &mut JsonWalk::new(&first_cursor, true),
                        );
                    }
                }
            }
        }

        // Multiple documents or not at root - output as-is
        let mut walk = JsonWalk::new(self, true);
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
        let is_first_document = self_.bp_pos == FIRST_DOCUMENT_BP;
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
        let mut dash_comment: Option<String> = None;
        if is_document {
            if is_first_document {
                // #5416: yq keeps this header apart from the document, so a colorizer must too.
                let _region = RegionGuard::enter(StreamRegion::LeadingContent);
                write_yq_header(out, self_.text, self_.index)?;
            }
            // Behind a byte-order mark no header holds the first document's leading block, so a scalar
            // root there drops its head as a later document's does (#7084).
            if (is_first_document && !self_.index.after_bom()) || is_collection_root {
                self_.write_head_comments_at(out, "", self_.bp_pos)?;
            }
        } else if is_collection_root {
            // #4256: a container that is a bare-dash item's value prints the comment after its
            // dash as a head line (`.a[1]` on `- # own` / `  c: 2` is `# own` / `c: 2` in yq);
            // a scalar item's comment is dropped, as yq drops it.
            dash_comment = self_.dash_wrapper_comment();
            // yq puts a block container's anchor/tag line *above* that comment, and a flow
            // container's comment above its `&x [..]` line.
            if !self_.anchor_or_tag_on_own_line() {
                if let Some(comment) = dash_comment.take() {
                    out.write_str(&comment)?;
                    out.write_char('\n')?;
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
        if let Some(comment) = dash_comment {
            out.write_str(&comment)?;
            out.write_char('\n')?;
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
        //
        // Known gap, not a new regression (confirmed against pre-#1350
        // `main`, which dropped it too): the alias's *own* trailing comment
        // (e.g. `b: *x # kept`) is not carried over here, only the target's.
        // Same family as #1085 (a node can carry only one comment slot).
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
            write_line_comment(out, self_.line_comment_raw())?;
            // The document's own foot comment (#2795): a block at the end
            // of the document that a blank line detached from its last
            // key/item. Real yq prints it after a collection root only --
            // a scalar root's foot is silently dropped (`# lead\n42\n# foot`
            // prints `# lead\n42`, measured), so it is inside this guard.
            if is_document {
                // #5416: yq adds these to the text it colors, in grey of its own.
                let _region = RegionGuard::enter(StreamRegion::TrailingContent);
                self_.write_foot_comments_at(out, "", self_.bp_pos)?;
            }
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
        self_.is_document_content()
            && self_.bp_pos == FIRST_DOCUMENT_BP
            && self_.header_end() > 0
            && matches!(
                self_.resolve_alias_target_cursor().unwrap_or(self_).value(),
                YamlValue::Null
            )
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
        if self_.is_container() {
            // #4088: the tag rides the same line as the anchor (`&x !Foo [1]`),
            // and stands alone when there is no anchor (`!!seq [1]`) -- a
            // container's own tag is written by whoever writes its anchor,
            // since `stream_yaml_value_at`'s container arms write neither.
            let anchor = self_.anchor();
            let tag = self_.explicit_tag_at(None);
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
        self.stream_yaml_value_at(
            None,
            out,
            indent,
            indent_spaces,
            unit,
            sort_keys,
            known_not_flow,
            None,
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
        nested_flow: Option<(&str, usize)>,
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
                            let explicit_indent =
                                block_scalar_indent_hint(&decoded, indent_spaces).ok();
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
                // #1615: value position, so an undecodable scalar raises
                // rather than degrading to `""`. Contrast the *key* call site
                // in `write_yaml_field_key`, which passes
                // `Undecodable::PreserveEmpty` because a key that will not
                // decode is deliberately kept as `""` on every route,
                // streamed or materialized alike (#1642/#222).
                //
                // #3587: block context (a bare scalar root has none), where a JSON string
                // holding a line break can be a literal block.
                let block =
                    (indent_spaces != 0 && !indent.is_empty()).then_some((indent, indent_spaces));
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
                    Undecodable::Raise,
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
                let mut fields = YamlFields::raw(self.first_child());
                // #8492: unless a `<<` merges a node the result does not hold. `<<: *b` would name
                // an anchor the output lacks, and the node in its place (`<<: {x: 1}`) is not read
                // as a merge by yq or here, so the mapping is written with the merge resolved, as
                // the fields `-o=json` lists, so that the text reads back as that value. A `<<` with
                // an alias to a node that is not a mapping merges nothing to resolve to, so the
                // mapping keeps its own fields and the `<<` entry is written as the node (#8444).
                if merges_from_outside_result(self, &fields) && merge_aliases_name_mappings(&fields)
                {
                    if let YamlValue::Mapping(merged) = self.value() {
                        fields = merged.rendered_for_json();
                    }
                }
                if fields.is_empty() {
                    return Ok(out.write_str("{}")?);
                }
                if indent_spaces == 0 || (!known_not_flow && self.style() == "flow") {
                    let mut items: Vec<_> = fields.collect();
                    if sort_keys {
                        let mut keyed: Vec<_> = items
                            .into_iter()
                            .map(|field| (field.key().key_string(), field))
                            .collect();
                        keyed.sort_by(|a, b| a.0.cmp(&b.0));
                        items = keyed.into_iter().map(|(_, field)| field).collect();
                    }
                    // #6334: as for a flow sequence, an entry's own comment is laid out after its
                    // comma.
                    if let Some((continuation, owner)) =
                        flow_comment_layout(indent, indent_spaces, unit, nested_flow).filter(|_| {
                            self.index.has_comments()
                                && items.iter().any(|field| {
                                    field.value_cursor().line_comment_raw().is_some()
                                        || field.key_cursor().head_comment_raw().next().is_some()
                                        || field.key_cursor().foot_comment_raw().next().is_some()
                                })
                        })
                    {
                        let child_flow = if indent_spaces != 0 {
                            Some((indent, indent_spaces))
                        } else {
                            nested_flow
                        };
                        let mut entries = Vec::with_capacity(items.len());
                        for field in &items {
                            let mut text = String::new();
                            write_yaml_field_key(&mut text, *field, true)?;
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
                        write_yaml_field_key(out, field, true)?;
                        out.write_str(": ")?;
                        write_yaml_child_inline(
                            out,
                            field.value_cursor(),
                            unit,
                            sort_keys,
                            if indent_spaces != 0 {
                                Some((indent, indent_spaces))
                            } else {
                                nested_flow
                            },
                        )?;
                        if i == last_index {
                            let value_cursor = field.value_cursor();
                            let comment = value_cursor.line_comment_raw();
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
                        keyed.sort_by(|a, b| a.0.cmp(&b.0));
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
                    for field in items {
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
                        if is_yaml_cursor_container(&value) && value.style() != "flow" {
                            // The key's own trailing comment(s) (#765), then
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
                            let mut key_comments = key_cursor.line_comments_raw();
                            let mut key_comment_written = false;
                            if let Some(first) = key_comments.next() {
                                key_comment_written = true;
                                write_line_comment(out, Some(first))?;
                                write_extra_line_comments(out, indent, key_comments)?;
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
                            } else {
                                write_anchor_tag(out, value.anchor(), value.explicit_tag_at(None))?;
                            }
                            // #1485/#1881: rounded up from the field's own
                            // (compact-adjusted) column.
                            let child_indent = deeper_yaml_indent(indent, indent_spaces, unit);
                            // An anchor, a tag or a comment on the `:` line keeps the first entry
                            // off it (#4950: `? key` / `: &a` / `  a: 1`, `? key` / `: # c` /
                            // `  a: 1`).
                            // `? key` / `: a: 1`: the value's first entry shares the `:` line
                            // (#3587), at the column its own continuation lines are at (#6738),
                            // unless there is no room for a blank (`explicit_key_lead_blanks`),
                            // when it goes on a line of its own, as yq's does. The tab unit keeps
                            // its step.
                            let pad = if unit == ' ' {
                                explicit_key_lead_blanks(indent, &child_indent)
                            } else {
                                indent_spaces.saturating_sub(1)
                            };
                            if explicit_key
                                && !key_comment_written
                                && value.anchor().is_none()
                                && value.explicit_tag_at(None).is_none()
                                && (pad > 0 || unit != ' ')
                            {
                                for _ in 0..pad {
                                    out.write_char(' ')?;
                                }
                            } else {
                                out.write_char('\n')?;
                                out.write_str(&child_indent)?;
                            }
                            value.stream_yaml_value(
                                out,
                                &child_indent,
                                indent_spaces,
                                unit,
                                sort_keys,
                                true,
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
                            let header_comment = write_deferred_value_with_header_comment(
                                out,
                                &value,
                                &child_indent,
                                indent_spaces,
                                unit,
                                sort_keys,
                            )?;
                            // The value's own comment takes priority; fall
                            // back to the key's comment(s) when the value
                            // has none - covers an explicit key's trailing
                            // comment (`? k # key comment\n: v\n`), which
                            // the parser captures against the key's own
                            // node but which otherwise has no write site
                            // once key and value collapse onto one output
                            // line (#795). A no-op for the ordinary
                            // implicit-key case: the parser only ever
                            // captures a same-line comment against
                            // whichever node's text ends there last, which
                            // for `a: v # c` is always the value, never
                            // the key.
                            //
                            // #1085: when the value *does* have its own
                            // comment, the key's queued comment(s) -- one or
                            // two -- are dropped entirely rather than
                            // rendered anywhere else; verified against the
                            // oracle (`a: &anc # floated\n  b: # own\n
                            // 1 # inner` prints only `b: 1 # inner`, both
                            // `floated` and `own` gone). Only when the value
                            // has none do the key's comments render, first
                            // inline sharing this line with the pulled-up
                            // value, any further entries as their own `#`
                            // lines at this key's own indent (matching
                            // `b: 1 # floated\n  # own`).
                            match value.line_comment_raw() {
                                // On the header line already (a block scalar, #5001).
                                Some(_) if header_comment => {}
                                Some(comment) => write_line_comment(out, Some(comment))?,
                                None => {
                                    let mut key_comments = key_cursor.line_comments_raw();
                                    if let Some(first) = key_comments.next() {
                                        write_line_comment(out, Some(first))?;
                                        write_extra_line_comments(out, indent, key_comments)?;
                                    }
                                }
                            }
                            prev_had_foot =
                                self.write_foot_comments_at(out, indent, key_cursor.bp_pos)?;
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
                        flow_comment_layout(indent, indent_spaces, unit, nested_flow).filter(|_| {
                            self.index.has_comments() && flow_elements_have_comment(elements)
                        })
                    {
                        let child_flow = if indent_spaces != 0 {
                            Some((indent, indent_spaces))
                        } else {
                            nested_flow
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
                                nested_flow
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
                        self.write_item_head_comments_at(
                            out,
                            indent,
                            raw.bp_position(),
                            cursor.bp_position(),
                        )?;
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
                                cursor.stream_yaml_value(
                                    out,
                                    &child_indent,
                                    indent_spaces,
                                    unit,
                                    sort_keys,
                                    true,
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
                                cursor.stream_yaml_value(
                                    out,
                                    &child_indent,
                                    indent_spaces,
                                    unit,
                                    sort_keys,
                                    true,
                                )?;
                            } else {
                                out.write_str("- ")?;
                                let child_indent = compact_yaml_indent(indent);
                                cursor.stream_yaml_value(
                                    out,
                                    &child_indent,
                                    indent_spaces,
                                    unit,
                                    sort_keys,
                                    true,
                                )?;
                            }
                            write_line_comment(out, cursor.line_comment_raw())?;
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
                            if let Some(comment) = wrapper_comment {
                                // #1079: real yq attaches a bare item's own
                                // comment to the scalar node it defers to
                                // (case C). The parser only parks a comment
                                // on the wrapper when a child node follows
                                // that is not empty; an item whose value is
                                // a tag or anchor with nothing after it
                                // (`- # c\n  !!str`) floats it instead
                                // (#2835).
                                out.write_str(comment)?;
                                out.write_char('\n')?;
                                out.write_str(indent)?;
                            }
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
                                write_line_comment(out, cursor.line_comment_raw())?;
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
                let floor = alias_floor::get();
                if let Some(target) = target.filter(|t| t.bp_pos < floor) {
                    // A node holding aliases of its own is written once with an anchor and named
                    // by later aliases in the result: a chain of nodes naming the last twice
                    // would otherwise be written 2^depth times (#7224). The anchor is a name the
                    // result does not use (`give_name`): its own, or that name with a suffix.
                    if let Some(name) = alias_floor::named(target.bp_pos) {
                        out.write_char('*')?;
                        return Ok(out.write_str(&name)?);
                    }
                    let index = target.index;
                    let holds_aliases = index
                        .bp()
                        .find_close(target.bp_pos)
                        .is_some_and(|close| index.has_alias_between(target.bp_pos, close));
                    if holds_aliases {
                        // A slice's run of elements (#8444) ends at its last element's close.
                        let run_end = alias_floor::end();
                        if let Some(name) =
                            alias_floor::give_name(anchor_name, target.bp_pos, || {
                                let end = run_end
                                    .or_else(|| index.bp().find_close(floor))
                                    .unwrap_or(floor);
                                index.anchor_names_between(floor, end).collect()
                            })
                        {
                            out.write_char('&')?;
                            out.write_str(&name)?;
                            out.write_char(' ')?;
                        }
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
                // #7141: an integer go-yaml types `!!int` that does not fit `i64` is yq's encoding
                // failure. Checked on the source bytes first (a plain scalar of 18 bytes or more that
                // opens with a digit, 18 for `0x8000000000000000`), ahead of the direct transcoding, which writes a `0x` spelling
                // as the string it is here.
                if matches!(s, YamlString::Unquoted { .. })
                    && may_spell_a_large_integer(s.raw_bytes())
                    && !self.index.canonicalize_numbers()
                {
                    if let Ok(text) = s.as_str() {
                        reject_int_past_i64(&text)?;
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
                                let resolved = resolve_plain_sourced(&str_val, canonicalize);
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
                        reject_merge_alias_to_non_mapping(*self)?;
                    }
                    // #4983: a mapping renders through yq's rendering expansion, not the iteration
                    // one.
                    fields.rendered_for_json()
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
                    keyed.sort_by(|a, b| a.0.cmp(&b.0));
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

                    // Write key
                    if let YamlValue::String(s) = field.key() {
                        match stream_yaml_string_to_json(out, &s) {
                            Ok(true) => {} // Written directly
                            Ok(false) | Err(_) => {
                                if let Ok(key_str) = s.as_str() {
                                    stream_json_string(out, &key_str)?;
                                } else {
                                    out.write_str("\"\"")?;
                                }
                            }
                        }
                    } else {
                        // Alias/complex key (#222): resolve alias-to-scalar,
                        // else "" — the entry is kept, never dropped
                        stream_json_string(out, &field.key().key_string())?;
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
        let anchor = self.index.get_anchor_name(self.bp_pos)?;
        // #8492: a node streamed from before the result's root is a copy written in place of an
        // alias, and carries no anchor of its own ([`alias_floor`]).
        (self.bp_pos >= alias_floor::get()).then_some(anchor)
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
    /// "First" only differs from "only" at a mapping key that has both a
    /// floated anchor comment and its own genuine comment (#1085) — see
    /// [`Self::line_comments_raw`] for the full, possibly-multi-entry form.
    /// Every other node kind still ever has at most one entry, so this
    /// keeps its pre-#1085 meaning for every other caller.
    /// See [`Self::anchor`]'s doc comment: deliberately does not resolve a
    /// bare `-` sequence-item wrapper itself, for the same hot-path
    /// performance reason.
    #[inline]
    fn line_comment_raw_checked(&self) -> Result<Option<&str>, core::str::Utf8Error> {
        let Some(&(start, end)) = self.index.get_line_comments(self.bp_pos).first() else {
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
    /// oracle: `.a.b | key | line_comment` joins them `"floated\nown"`).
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
        let line = self.line();
        // The empty document the CLI makes up (an input with none, and `-n`, #7052) holds no
        // content to number: yq's empty node is on line 0.
        if line == 0 || self.index.synthesized_empty() {
            return 0;
        }
        let (lines, _) = self
            .index
            .yq_preamble(|| yq_position_preamble(self.text, self.index.slurped_header()));
        line.saturating_sub(lines).max(1)
    }

    /// `column` as yq numbers it (#4363): the content of a `--- 42` line starts at column 1, the
    /// `---` and the blanks after it being part of the slurped header.
    fn yq_column(&self) -> usize {
        if let Some((_, column)) = self.yq_empty_document_position() {
            return column;
        }
        let column = self.column();
        if column == 0 || self.index.synthesized_empty() {
            return 0;
        }
        let (lines, columns) = self
            .index
            .yq_preamble(|| yq_position_preamble(self.text, self.index.slurped_header()));
        if columns == 0 || self.line() != lines + 1 {
            return column;
        }
        column.saturating_sub(columns).max(1)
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
        let super::parser::EmptyDocument::EndsAt(end) = end else {
            return Some((0, 0));
        };
        // `--- # c` is header here whether or not the index is marked slurped: front matter is not
        // marked (`YamlIndex::mark_slurped_header`), but yq sets its header aside as any other's
        // unless a byte-order mark came first, which this index cannot tell from a text with none.
        // The other unmarked texts that read a header are transcoded ones, which never open with a
        // marker comment.
        // Only the first document can be all header: every later one has a document before it.
        // Asking that first also keeps a stream of many empty documents from rescanning its head.
        if self.index.yq_reads_header()
            && self.index.bp().first_child(0) == Some(self.bp_pos)
            && yq_header_holds_all(&self.text[..end], true)
        {
            return Some((0, 0));
        }
        let line = if end >= self.text.len() {
            self.index.to_line_column(self.text.len(), self.text).0 + 1
        } else {
            self.index.to_line_column(end, self.text).0
        };
        let (lines, _) = self
            .index
            .yq_preamble(|| yq_position_preamble(self.text, self.index.slurped_header()));
        Some((line.saturating_sub(lines).max(1), 1))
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

        // Find the document-level ancestor (direct child of root)
        // Navigate up until parent is root (bp_pos=0)
        let mut doc_ancestor = *self;
        while let Some(parent) = doc_ancestor.parent() {
            if parent.bp_pos == 0 {
                // doc_ancestor is now the document-level node
                break;
            }
            doc_ancestor = parent;
        }

        // The document's place among the root's children (#4871). A position that is not one
        // (a root with no children) falls back to the first document, as the sibling walk did.
        let starts = self.index.document_starts();
        if starts.is_empty() {
            return None;
        }
        Some(starts.binary_search(&doc_ancestor.bp_pos).unwrap_or(0))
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
                        // \xNN - 2 hex digits
                        if i + 2 >= bytes.len() {
                            return Err(YamlStringError::InvalidEscape);
                        }
                        let hex = &bytes[i + 1..i + 3];
                        let val = parse_hex(hex)?;
                        if val < 0x20 || val == 0x22 || val == 0x5C {
                            // Control char, quote, or backslash - escape it
                            write_json_escape(output, char::from_u32(val).unwrap_or('\u{FFFD}'));
                        } else if val <= 0x7F {
                            output.push(val as u8 as char);
                        } else {
                            write_json_escape(output, char::from_u32(val).unwrap_or('\u{FFFD}'));
                        }
                        i += 2;
                    }
                    b'u' => {
                        // \uNNNN - 4 hex digits
                        let (ch, last) = decode_u_escape(bytes, i, json_sourced)?;
                        write_json_escape(output, ch);
                        i = last;
                    }
                    b'U' => {
                        // \UNNNNNNNN - 8 hex digits
                        if i + 8 >= bytes.len() {
                            return Err(YamlStringError::InvalidEscape);
                        }
                        let hex = &bytes[i + 1..i + 9];
                        let codepoint = parse_hex(hex)?;
                        let ch = char::from_u32(codepoint).ok_or(YamlStringError::InvalidEscape)?;
                        write_json_escape(output, ch);
                        i += 8;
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
/// prints the integer's exact digits, and a zero keeps its sign. `-0` resolves
/// as `Int(0)` for JSON, which the literal-preserving callers would echo as
/// `-0`, so that case is answered here too, from the source text `str_val`: it
/// is the only integer whose spelling differs from its value, and a plain `0`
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
        ResolvedScalar::Int(0) if canonicalize && str_val.starts_with('-') => {
            Some(CanonicalNumber::Int(0))
        }
        _ => None,
    }
}

/// Fast YAML scalar to JSON conversion.
///
/// The buffered face of [`stream_yaml_scalar_as_json`]. Resolution is
/// delegated to [`resolve_plain`] (YAML 1.2 core schema); this function only
/// maps the resolution onto the JSON output buffer. Numeric values are
/// emitted from the parsed value, never echoed from the source text
/// (hex/octal like `0x2A` must appear as `42` in JSON).
#[inline]
fn write_yaml_scalar_as_json(output: &mut String, str_val: &str, canonicalize: bool) {
    let _ = stream_yaml_scalar_as_json(output, str_val, canonicalize);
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
                        if i + 2 >= bytes.len() {
                            return Err(YamlStringError::InvalidEscape);
                        }
                        let hex = &bytes[i + 1..i + 3];
                        let val = parse_hex(hex)?;
                        let ch = char::from_u32(val).unwrap_or('\u{FFFD}');
                        if val < 0x20 || val == 0x22 || val == 0x5C {
                            stream_json_escape(out, ch)
                                .map_err(|_| YamlStringError::InvalidUtf8)?;
                        } else if val <= 0x7F {
                            out.write_char(val as u8 as char)
                                .map_err(|_| YamlStringError::InvalidUtf8)?;
                        } else {
                            stream_json_escape(out, ch)
                                .map_err(|_| YamlStringError::InvalidUtf8)?;
                        }
                        i += 2;
                    }
                    b'u' => {
                        let (ch, last) = decode_u_escape(bytes, i, json_sourced)?;
                        stream_json_escape(out, ch).map_err(|_| YamlStringError::InvalidUtf8)?;
                        i = last;
                    }
                    b'U' => {
                        if i + 8 >= bytes.len() {
                            return Err(YamlStringError::InvalidEscape);
                        }
                        let hex = &bytes[i + 1..i + 9];
                        let codepoint = parse_hex(hex)?;
                        let ch = char::from_u32(codepoint).ok_or(YamlStringError::InvalidEscape)?;
                        stream_json_escape(out, ch).map_err(|_| YamlStringError::InvalidUtf8)?;
                        i += 8;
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
fn int_past_i64_failure(text: &str) -> Option<String> {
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
fn tagged_float_failure(text: &str) -> Option<String> {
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

/// Stream YAML scalar as JSON with type detection.
fn stream_yaml_scalar_as_json<Out: core::fmt::Write>(
    out: &mut Out,
    str_val: &str,
    canonicalize: bool,
) -> core::fmt::Result {
    // `canonicalize` is the index's JSON-sourced flag (#996), which is also
    // what decides whether `-0` is a float (#3445).
    stream_resolved_scalar_as_json(
        out,
        resolve_plain_sourced(str_val, canonicalize),
        str_val,
        canonicalize,
    )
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
        self.rendered_as(MergeView::Rendering)
    }

    /// [`rendered`](Self::rendered) for a JSON writer (#4987): when the index says so
    /// ([`YamlIndex::render_merges_through_aliases_only`]), a `<<` source written in place contributes
    /// nothing, as in yq's JSON encoder. A value materialized for a write keeps [`rendered`](Self::rendered)'s
    /// list instead: a write expands the merge, and dropping a source there would drop its keys from the
    /// document.
    pub(crate) fn rendered_for_json(&self) -> Self {
        self.rendered_as(MergeView::JsonRendering)
    }

    fn rendered_as(&self, view: MergeView) -> Self {
        match &self.inner {
            FieldsInner::Direct(_) => self.clone(),
            // The same list when no `<<` has two sources to order differently.
            FieldsInner::Merged {
                views_differ: false,
                ..
            } => self.clone(),
            FieldsInner::Merged { first_key, .. } => match resolve_merge_keys(**first_key, view) {
                Some((entries, views_differ)) => Self {
                    inner: FieldsInner::Merged {
                        entries: Rc::new(entries),
                        views_differ,
                        first_key: first_key.clone(),
                        index: 0,
                    },
                },
                None => self.clone(),
            },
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
        // The literal `<<` entry only exists in the collapsed view, so that
        // name reads the view.
        if name != "<<" {
            if let FieldsInner::Merged { first_key, .. } = &self.inner {
                return if merge_anchor_to_spec() {
                    Self::traverse_fields_spec(**first_key, name, depth, &mut BTreeMap::new())
                } else {
                    Self::traverse_fields(**first_key, name, depth, &mut BTreeMap::new())
                };
            }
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
            if is_merge_key_value(&key) {
                for source in merge_sources(field.value_cursor) {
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
    // `--yaml-fix-merge-anchor-to-spec` (#7025): yq reads a `<<` by other rules, and in both views
    // the two listings differ as soon as a mapping has one.
    if merge_anchor_to_spec() {
        return resolve_merge_keys_spec(first_key, view, 0, &mut BTreeMap::new())
            .map(|entries| (entries, true));
    }
    resolve_merge_keys_memo(first_key, view, &mut IterationSources::new())
}

/// The iteration's field list of each source mapping already resolved, by position (#7201): a
/// source that several `<<` lists name is resolved once, so a chain of merges that each name the
/// last twice stays linear.
type IterationSources<'a, W> = BTreeMap<usize, Rc<MergedEntries<'a, W>>>;

fn resolve_merge_keys_memo<'a, W: AsRef<[u64]>>(
    first_key: Option<YamlCursor<'a, W>>,
    view: MergeView,
    memo: &mut IterationSources<'a, W>,
) -> Option<(MergedEntries<'a, W>, bool)> {
    let mut fields = YamlFields::raw(first_key);
    let mut seen: Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>, YamlValue<'a, W>)> = Vec::new();

    loop {
        let (field, rest) = fields.uncons()?;
        let key_value = field.key_cursor.value();

        if is_merge_key_value(&key_value) {
            let mut entries: Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>)> =
                Vec::with_capacity(seen.len() + 1);
            let mut positions = KeyPositions::default();
            // #6851: the rendering lists a merged member that an own key written after the `<<`
            // replaces where that own key stands, so the merged copy is left out of the merge, and
            // so is an own key written before the `<<` under the same name.
            let replaced = (view != MergeView::Iteration)
                .then(|| own_keys_after_lone_merge(&field, &rest))
                .flatten();
            for (key, value, key_value) in seen {
                if let Some(replaced) = &replaced {
                    let (name, is_fallback) = key_value.key_string_kind();
                    if !is_fallback && replaced.contains(name.as_ref()) {
                        continue;
                    }
                }
                upsert_field(&mut entries, &mut positions, key, value, &key_value);
            }
            let mut views_differ = merge_key_field(
                &mut entries,
                &mut positions,
                &field,
                &key_value,
                view,
                replaced.as_ref(),
                memo,
            );

            fields = rest;
            while let Some((field, rest)) = fields.uncons() {
                let key_value = field.key_cursor.value();
                if is_merge_key_value(&key_value) {
                    views_differ |= merge_key_field(
                        &mut entries,
                        &mut positions,
                        &field,
                        &key_value,
                        view,
                        None,
                        memo,
                    );
                } else {
                    // The iteration upserts such a key onto the slot of the member it replaces (or
                    // of an own key of the same name before the `<<`), so the two views differ once
                    // an own key lands on a slot (#6851).
                    if view == MergeView::Iteration && !views_differ {
                        let (name, is_fallback) = key_value.key_string_kind();
                        views_differ =
                            !is_fallback && positions.by_name.contains_key(name.as_ref());
                    }
                    upsert_field(
                        &mut entries,
                        &mut positions,
                        field.key_cursor,
                        field.value_cursor,
                        &key_value,
                    );
                }
                fields = rest;
            }

            return Some((entries, views_differ));
        }

        seen.push((field.key_cursor, field.value_cursor, key_value));
        fields = rest;
    }
}

/// The names of the own keys written after a `<<` that merges exactly one source (#6851), or `None`
/// when it has several sources or no own key follows.
///
/// yq's rendering of `<<: *g` / `a: 9`, where `*g` also has `a`, is `{"b":2,"c":3,"a":9}`: the own
/// key stands where it was written and the merged member it replaces is not listed. A `<<` with a
/// sequence of sources folds them in an order of its own (#4983) and is left to that.
fn own_keys_after_lone_merge<'a, W: AsRef<[u64]>>(
    merge: &YamlField<'a, W>,
    rest: &YamlFields<'a, W>,
) -> Option<BTreeSet<String>> {
    if merge_sources_tagged(merge.value_cursor).len() != 1 {
        return None;
    }
    let mut names = BTreeSet::new();
    for field in rest.clone() {
        let key_value = field.key_cursor.value();
        if is_merge_key_value(&key_value) {
            // A second `<<` makes the order depend on both.
            return None;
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
    view: MergeView,
    replaced: Option<&BTreeSet<String>>,
    memo: &mut IterationSources<'a, W>,
) -> bool {
    // #8444: a `<<` holding an alias to a node that is not a mapping is written as that node in YAML
    // (`!!merge <<: [{p: 1}, 5]`), which yq reads back as a `<<` written in place and leaves out of
    // its JSON. The JSON rendering leaves it out whole too, so `-o=json` prints what reading the YAML
    // output back prints; yq itself refuses the alias form (#8510). The other views merge what they
    // can (`*m` of `[*m, *n]`), so the views differ.
    let names_mappings = merge_value_aliases_name_mappings(field.value_cursor);
    if view == MergeView::JsonRendering && !names_mappings {
        return true;
    }
    let (views_differ, contributed) =
        merge_field_into(entries, positions, field.value_cursor, view, replaced, memo);
    if contributed {
        return views_differ || !names_mappings;
    }
    if view == MergeView::Rendering {
        upsert_field(
            entries,
            positions,
            field.key_cursor,
            field.value_cursor,
            key_value,
        );
    }
    true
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
/// A **mapping** used as a key, at any depth, is never rendered. Its cursor is
/// a wrapper whose own fields are empty (`write_json_to` renders every such
/// wrapper as `{}`), so there is nothing reliable to tell two of them apart
/// by, and one nested in a sequence key must not be compared by content when
/// the same mapping at the root is not.
///
/// Rendered from the key's own value, not its cursor: for a sequence key the
/// cursor is a wrapper that renders one level too deep (`[[1]]`), which is
/// harmless because it is the same for every key.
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
    let rendered_ok = match key.value() {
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
    view: MergeView,
    replaced: Option<&BTreeSet<String>>,
    memo: &mut IterationSources<'a, W>,
) -> (bool, bool) {
    let tagged = merge_sources_tagged(value_cursor);
    // #4987: yq's rendering expands only an alias source; an index that says so drops the rest from
    // that view, which is then not the iteration's list even for a lone source.
    let aliases_only = value_cursor.index.merge_rendering_aliases_only();
    let mut views_differ =
        tagged.len() > 1 || (aliases_only && tagged.iter().any(|(_, alias)| !alias));
    let drop_inline = aliases_only && view == MergeView::JsonRendering;
    let mut sources: Vec<_> = tagged
        .into_iter()
        .filter(|(_, alias)| *alias || !drop_inline)
        .map(|(source, _)| source)
        .collect();
    match view {
        MergeView::Rendering | MergeView::JsonRendering => sources.reverse(),
        // #4983: in listed order, each field upserting, as yq's iteration walks them.
        MergeView::Iteration => {}
    }
    let mut contributed = false;
    for source in sources {
        // #7201: yq's iteration (`doTraverseMap`) walks a source's own `<<` too, so the source's
        // members stand where its merge puts them and its own keys upsert over them. The
        // rendering takes a source's fields verbatim.
        if view == MergeView::Iteration {
            if let Some(listed) = iteration_source_entries(source, memo) {
                // The rendering lists the source's `<<` as an entry, so the views differ.
                views_differ = true;
                for (key_cursor, value_cursor) in listed.iter().copied() {
                    contributed = true;
                    let key_value = key_cursor.value();
                    upsert_field(entries, positions, key_cursor, value_cursor, &key_value);
                }
                continue;
            }
        }
        for source_field in YamlFields::raw(source.first_child()) {
            contributed = true;
            let key_value = source_field.key_cursor.value();
            if let Some(replaced) = replaced {
                let (name, is_fallback) = key_value.key_string_kind();
                if !is_fallback && replaced.contains(name.as_ref()) {
                    continue;
                }
            }
            upsert_field(
                entries,
                positions,
                source_field.key_cursor,
                source_field.value_cursor,
                &key_value,
            );
        }
    }
    (views_differ, contributed)
}

/// A source mapping's field list as yq's iteration reads it, when the source itself has a `<<`
/// (#7201); `None` for a source without one, whose plain fields are read as before.
fn iteration_source_entries<'a, W: AsRef<[u64]>>(
    source: YamlCursor<'a, W>,
    memo: &mut IterationSources<'a, W>,
) -> Option<Rc<MergedEntries<'a, W>>> {
    if let Some(listed) = memo.get(&source.bp_pos) {
        return Some(listed.clone());
    }
    let (listed, _) = resolve_merge_keys_memo(source.first_child(), MergeView::Iteration, memo)?;
    let listed = Rc::new(listed);
    memo.insert(source.bp_pos, listed.clone());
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
fn merge_anchor_to_spec() -> bool {
    MERGE_ANCHOR_TO_SPEC.load(Ordering::Relaxed)
}

/// Whether a mapping key is a merge key under `--yaml-fix-merge-anchor-to-spec`: the text `<<`, not
/// a quoted scalar, and untagged or tagged `!!merge`. yq's default reading merges a quoted `"<<"`
/// too; under the flag it tests the key's tag, so a quoted key is a string and so is one written
/// `!!str <<` (#8638). A tag before a quoted key hides the quote from the position test, which is
/// why `!!merge "<<"` is a merge key here and `!!str "<<"` is not.
fn is_spec_merge_key<W: AsRef<[u64]>>(
    key_cursor: &YamlCursor<'_, W>,
    key_value: &YamlValue<'_, W>,
) -> bool {
    is_merge_key_value(key_value)
        && !key_cursor
            .text_position()
            .and_then(|at| key_cursor.text.get(at))
            .is_some_and(|byte| matches!(byte, b'"' | b'\''))
        && key_cursor
            .explicit_tag()
            .map_or(true, |tag| reported_tag(tag) == "!!merge")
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

/// A `<<` value's sources in listed order, as yq's traversal under `--yaml-fix-merge-anchor-to-spec`
/// reads them (`traverseMergeAnchor`): a mapping, an alias to one, or a sequence of those. `None` marks
/// a sequence element that is not a mapping, which ends the walk when it is reached from the back
/// (yq's `return nil`), so the sources listed after it still contribute and those before it do not.
/// Any other value names no source.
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
                    upsert_field(&mut entries, &mut positions, key, value, &key_value);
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
fn upsert_field<'a, W: AsRef<[u64]>>(
    entries: &mut Vec<(YamlCursor<'a, W>, YamlCursor<'a, W>)>,
    positions: &mut KeyPositions,
    key: YamlCursor<'a, W>,
    value: YamlCursor<'a, W>,
    key_value: &YamlValue<'a, W>,
) {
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
                _ => key.bp_pos,
            })
        };
        match positions.by_identity.get(&identity) {
            Some(&pos) => entries[pos] = (key, value),
            None => {
                positions.by_identity.insert(identity, entries.len());
                entries.push((key, value));
            }
        }
        return;
    }
    let name = name.into_owned();
    match positions.by_name.get(&name) {
        Some(&pos) => entries[pos] = (key, value),
        None => {
            positions.by_name.insert(name, entries.len());
            entries.push((key, value));
        }
    }
}

/// Whether `s` is a plain `<<`, which YAML resolves to the `!!merge` tag in any position (#5833).
/// A quoted `"<<"` is a string. Compares the raw bytes: a plain scalar spelled `<<` has no
/// escapes or folding to decode.
pub(crate) fn is_plain_merge_scalar(s: &YamlString<'_>) -> bool {
    matches!(s, YamlString::Unquoted { .. }) && s.raw_bytes() == b"<<"
}

/// Whether a `<<` field of `mapping` merges an aliased node that lies before the result being
/// streamed (#8492, [`alias_floor`]): the alias itself, or one in a `<<` sequence. Nothing is read
/// when no result has set a floor (the document has no alias) or the text holds no `<<`.
fn merges_from_outside_result<W: AsRef<[u64]>>(
    mapping: &YamlCursor<'_, W>,
    fields: &YamlFields<'_, W>,
) -> bool {
    let floor = alias_floor::get();
    if floor == 0 || !mapping.index.may_have_merge_keys(mapping.text) {
        return false;
    }
    let outside = |cursor: YamlCursor<'_, W>| {
        cursor
            .index
            .get_alias_target(cursor.bp_pos)
            .is_some_and(|target| target < floor)
    };
    fields.clone().any(|field| {
        if !is_merge_key_value(&field.key()) {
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
) -> Result<(), StreamFailure> {
    let mut walked = alloc::collections::BTreeSet::new();
    match first_refused_merge_source(mapping, merge_anchor_to_spec(), &mut walked) {
        Some(tag) => Err(StreamFailure::Decode(EvalError::decode_failure(
            alloc::format!(
                "can only use merge anchors with maps (!!map) or sequences (!!seq) of maps, \
                 but got sequence containing {tag}"
            ),
        ))),
        None => Ok(()),
    }
}

/// The tag [`reject_merge_alias_to_non_mapping`] reports for `mapping`, if its `<<` entries name a
/// source that is not a mapping.
///
/// Under the spec flag a source that is a mapping is walked in turn, depth first and in listed
/// order, because yq's encoder refuses a `<<` that holds a non-mapping at any depth of the merge
/// chain (#8631). `walked` holds the mappings already visited, so a source reached twice (or one
/// that merges itself) is looked at once.
fn first_refused_merge_source<W: AsRef<[u64]>>(
    mapping: YamlCursor<'_, W>,
    spec: bool,
    walked: &mut alloc::collections::BTreeSet<usize>,
) -> Option<String> {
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
    /// The tag refused inside an ordinary field's value, under the spec flag: a mapping's own
    /// and nested `<<` entries, or those of a sequence's elements, in document order. An alias is
    /// not followed: yq's encoder writes what an alias names without merging it, so a bad `<<` only
    /// the alias reaches is not refused there (#8638).
    fn plain_value<W: AsRef<[u64]>>(
        node: YamlCursor<'_, W>,
        spec: bool,
        walked: &mut alloc::collections::BTreeSet<usize>,
    ) -> Option<String> {
        if !spec || node.is_alias() {
            return None;
        }
        match classify_merge_node(node) {
            MergeNode::Mapping => first_refused_merge_source(node, spec, walked),
            MergeNode::Sequence(mut items) => {
                while let Some((item, rest)) = items.uncons_cursor() {
                    if let Some(tag) = plain_value(item.resolve_bare_seq_item(), spec, walked) {
                        return Some(tag);
                    }
                    items = rest;
                }
                None
            }
            MergeNode::Other => None,
        }
    }
    let refused = |source: YamlCursor<'_, W>| -> Option<String> {
        let node = named(source)?;
        (!matches!(classify_merge_node(node), MergeNode::Mapping)).then(|| merge_source_tag(node))
    };
    // Under the spec flag, the refusal inside a source that is a mapping: its own `<<` entries.
    let descend = |source: YamlCursor<'_, W>,
                   walked: &mut alloc::collections::BTreeSet<usize>|
     -> Option<String> {
        if !spec {
            return None;
        }
        let node = named(source)?;
        if !matches!(classify_merge_node(node), MergeNode::Mapping) || !walked.insert(node.bp_pos) {
            return None;
        }
        first_refused_merge_source(node, spec, walked)
    };
    // The refused one of a sequence's sources: under the default reading only an alias counts.
    let among = |mut items: YamlElements<'_, W>,
                 walked: &mut alloc::collections::BTreeSet<usize>|
     -> Option<String> {
        let mut tag = None;
        while let Some((item, rest)) = items.uncons_cursor() {
            let item = item.resolve_bare_seq_item();
            if spec {
                // The first source in listed order, a mapping's own `<<` counting at its place.
                if let Some(found) = refused(item).or_else(|| descend(item, walked)) {
                    return Some(found);
                }
            } else if item.is_alias() {
                tag = refused(item).or(tag);
            }
            items = rest;
        }
        tag
    };
    for field in YamlFields::raw(mapping.resolve_bare_seq_item().first_child()) {
        let key = field.key();
        let merges = if spec {
            is_spec_merge_key(&field.key_cursor, &key)
        } else {
            is_merge_key_value(&key)
        };
        if !merges {
            // yq's encoder reaches an ordinary field's value before a later `<<` of this mapping, so
            // a refusal inside it is the one named (#8638). A complex key is not walked.
            if let Some(tag) = plain_value(field.value_cursor(), spec, walked) {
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
    None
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

/// An explicit tag as yq reports it: a verbatim tag is what it spells, a core one in its `!!` form
/// (`!<tag:yaml.org,2002:binary>` is `!!binary`, `!<!foo>` is `!foo`, #5836).
pub(crate) fn reported_tag(tag: &str) -> String {
    match tag
        .strip_prefix("!<")
        .and_then(|rest| rest.strip_suffix('>'))
    {
        Some(spelled) => match spelled.strip_prefix("tag:yaml.org,2002:") {
            Some(core) => alloc::format!("!!{core}"),
            None => spelled.into(),
        },
        None => tag.into(),
    }
}

/// Whether every alias a `<<` field of the mapping holds (the value itself, or an element of a `<<`
/// sequence) names a mapping (#8444). One that names a scalar, a sequence or nothing merges no
/// member, so a mapping resolved through it would lose the `<<` entry without a trace.
fn merge_aliases_name_mappings<W: AsRef<[u64]>>(fields: &YamlFields<'_, W>) -> bool {
    fields.clone().all(|field| {
        !is_merge_key_value(&field.key()) || merge_value_aliases_name_mappings(field.value_cursor())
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

/// Is this key's already-decoded value YAML's merge key?
///
/// Empirically, mikefarah/yq treats a key whose *decoded* content is `<<` as
/// a merge key even when quoted (`"<<"`), so this compares decoded string
/// content rather than requiring an unquoted plain scalar.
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
    use crate::jq::OwnedValue;

    struct Pending {
        member: Vec<OwnedValue>,
        write_node: usize,
        render_node: Option<usize>,
        /// Every source node holding the key, in listed order.
        holders: Vec<usize>,
    }

    fn step(key: &YamlField<'_, impl AsRef<[u64]>>) -> OwnedValue {
        OwnedValue::String(key.key().key_string().into_owned().into())
    }

    fn walk<W: AsRef<[u64]> + Clone>(
        cursor: YamlCursor<'_, W>,
        path: &mut Vec<OwnedValue>,
        homes: &mut BTreeMap<usize, Vec<OwnedValue>>,
        pending: &mut Vec<Pending>,
    ) {
        match cursor.value() {
            YamlValue::Mapping(fields) => {
                // The rendering reads each key from another source than the iteration does only
                // where a `<<` lists several, so it is built for those mappings alone.
                let mut rendered: Option<BTreeMap<String, usize>> = None;
                let mut sources: Option<Vec<YamlCursor<'_, W>>> = None;
                for field in fields.clone() {
                    let value = field.value_cursor();
                    path.push(step(&field));
                    let merged = value
                        .document_parent()
                        .map_or(true, |parent| parent.bp_pos != cursor.bp_pos);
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
                                    .filter(|f| is_merge_key_value(&f.key()))
                                    .flat_map(|f| merge_sources(f.value_cursor()))
                                    .collect()
                            });
                            let holders = sources
                                .iter()
                                .filter_map(|source| {
                                    YamlFields::raw(source.first_child())
                                        .filter(|f| field_key_is_named(&f.key(), &name))
                                        .last()
                                        .map(|f| f.value_cursor().bp_pos)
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
                        walk(value, path, homes, pending);
                    }
                    path.pop();
                }
            }
            YamlValue::Sequence(elements) => {
                let mut idx = 0i64;
                let mut rest = elements;
                while let Some((element, next)) = rest.uncons_resolved_cursor() {
                    path.push(OwnedValue::Int(idx));
                    homes.entry(element.bp_pos).or_insert_with(|| path.clone());
                    walk(element, path, homes, pending);
                    path.pop();
                    idx += 1;
                    rest = next;
                }
            }
            _ => {}
        }
    }

    if !cursor.index.may_have_merge_keys(cursor.text) {
        return Vec::new();
    }
    let mut homes = BTreeMap::new();
    let mut pending = Vec::new();
    homes.insert(cursor.bp_pos, Vec::new());
    walk(cursor, &mut Vec::new(), &mut homes, &mut pending);
    pending
        .into_iter()
        .filter_map(|p| {
            let write_home = homes.get(&p.write_node)?.clone();
            // The rendering lists every key the iteration does, so the first holder is found; the
            // write home stands in for the one source that is not a node of its own.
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
        .collect()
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
fn field_key_is_named<W: AsRef<[u64]>>(key: &YamlValue<'_, W>, name: &str) -> bool {
    match key {
        YamlValue::String(key) => match key.as_str() {
            Ok(k) => k == name,
            // A JSON key with invalid UTF-8 is addressed by its substituted text (#4536).
            Err(_) => json_key_with_replacement_chars(key).is_some_and(|k| k == name),
        },
        YamlValue::Mapping(_) | YamlValue::Sequence(_) => name.is_empty(),
        _ => false,
    }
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
        let json_sourced = matches!(
            self,
            YamlString::Unquoted {
                json_sourced: true,
                ..
            }
        );
        resolve_plain_sourced(str_val, json_sourced)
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
                        && crate::yaml::is_seq_indicator_next(text.get(pos + 3).copied()))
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
    /// nearest earlier line that is neither blank nor a comment: its key's column, or for a
    /// sequence item the dash's -- or, for `- k:`, the key's.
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
            if rest[0] == b'-' && matches!(rest.get(1), None | Some(b' ' | b'\t')) {
                let after = rest[1..]
                    .iter()
                    .position(|b| !matches!(b, b' ' | b'\t'))
                    .map(|i| (i, &rest[1 + i..]));
                return Some(match after {
                    // A key whose value is deferred (`- k:`, `- k: &y`, comment aside): the key's own
                    // column. Node properties after the colon belong to the value below (#6490),
                    // and so does a key behind more dashes (`- - k:`).
                    Some((gap, content))
                        if crate::yaml::parser::line_ends_with_colon_before_comment(
                            crate::yaml::parser::split_trailing_properties(content).0,
                        ) =>
                    {
                        let mut column = indent + 1 + gap;
                        let mut content = content;
                        while content.first() == Some(&b'-')
                            && matches!(content.get(1), Some(b' ' | b'\t'))
                        {
                            let gap = content[1..]
                                .iter()
                                .position(|b| !matches!(b, b' ' | b'\t'))
                                .unwrap_or(content.len() - 1);
                            column += 1 + gap;
                            content = &content[1 + gap..];
                        }
                        column
                    }
                    _ => indent,
                });
            }
            // A `---` that is indented is a document marker in the head of a yq stream (#6859), and the
            // node below it is the document's root, as for a `---` at column 0.
            if indent > 0
                && rest.starts_with(b"---")
                && rest[3..].iter().all(|&b| b == b' ' || b == b'\t')
            {
                return Some(0);
            }
            return Some(indent);
        }
        // Nothing above the header but blank lines, comments and node properties: it is the
        // document's root node, whose parent is the document itself. Its content needs only to
        // be indented more than column 0, wherever the header sits (#5075).
        Some(0)
    }

    /// Compute the indentation of the mapping key associated with a block scalar.
    /// For `key: |`, returns the indent of `key`.
    /// For `- key: |`, returns indent 2 (after `- `), not 0.
    /// For `- |` (direct block scalar in sequence), returns 0.
    fn compute_key_indent(text: &[u8], indicator_pos: usize) -> usize {
        // Find start of line
        let mut line_start = indicator_pos;
        while line_start > 0 && !is_line_break(text[line_start - 1]) {
            line_start -= 1;
        }

        // Scan forward to find the key's indent
        // Skip leading spaces
        let mut pos = line_start;
        while pos < text.len() && text[pos] == b' ' {
            pos += 1;
        }

        let line_indent = pos - line_start;

        // Check if we start with `-` (sequence item indicator)
        if pos < text.len() && text[pos] == b'-' {
            // Check if followed by space or tab (block sequence indicator)
            if pos + 1 < text.len()
                && (text[pos + 1] == b' ' || text[pos + 1] == b'\t' || text[pos + 1] == b'\n')
            {
                // #7114: a compact nested sequence (`- - |2`) puts the header's parent at the
                // innermost dash, whose column is what the content is measured against. Walk the
                // chain of `- ` prefixes to it; one dash is the same column as before.
                let mut dash = pos;
                loop {
                    let mut next = dash + 1;
                    while next < indicator_pos && matches!(text[next], b' ' | b'\t') {
                        next += 1;
                    }
                    let is_dash = next < indicator_pos
                        && text[next] == b'-'
                        && matches!(text.get(next + 1), Some(b' ' | b'\t' | b'\n'));
                    if !is_dash {
                        break;
                    }
                    dash = next;
                }
                let dash_indent = line_indent + (dash - pos);
                // Whether a key's colon ends what stands between the `-` and the indicator, node
                // properties aside (#7130): `- key: |` is the dash's column + 2, `- |` and
                // `- !<tag:yaml.org,2002:str> |` (a `:` inside a tag is no key's) the dash's column.
                let between = text.get((dash + 1)..indicator_pos).unwrap_or_default();
                let between = between
                    .iter()
                    .position(|b| !matches!(b, b' ' | b'\t'))
                    .map_or(&[][..], |at| &between[at..]);
                let has_colon = crate::yaml::parser::line_ends_with_colon_before_comment(
                    crate::yaml::parser::split_trailing_properties(between).0,
                );
                if has_colon {
                    return dash_indent + 2;
                }
                return dash_indent;
            }
        }

        // Otherwise, key indent is the line's leading spaces
        line_indent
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
        while line_start > 0 && !is_line_break(text[line_start - 1]) {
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
            && crate::yaml::is_seq_indicator_next(text.get(after_marker).copied())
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
                    b'0' => result.push('\0'),
                    b'a' => result.push('\x07'), // bell
                    b'b' => result.push('\x08'), // backspace
                    b't' | b'\t' => result.push('\t'),
                    b'n' => result.push('\n'),
                    b'v' => result.push('\x0B'), // vertical tab
                    b'f' => result.push('\x0C'), // form feed
                    b'r' => result.push('\r'),
                    b'e' => result.push('\x1B'), // escape
                    b' ' => result.push(' '),
                    b'"' => result.push('"'),
                    b'/' => result.push('/'),
                    b'\\' => result.push('\\'),
                    b'N' => result.push('\u{0085}'), // next line
                    b'_' => result.push('\u{00A0}'), // non-breaking space
                    b'L' => result.push('\u{2028}'), // line separator
                    b'P' => result.push('\u{2029}'), // paragraph separator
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
                        // \xNN - 2 hex digits
                        if i + 2 >= bytes.len() {
                            return Err(YamlStringError::InvalidEscape);
                        }
                        let hex = &bytes[i + 1..i + 3];
                        let val = parse_hex(hex)?;
                        if val <= 0x7F {
                            result.push(val as u8 as char);
                        } else {
                            result.push(char::from_u32(val).ok_or(YamlStringError::InvalidEscape)?);
                        }
                        i += 2;
                    }
                    b'u' => {
                        // \uNNNN - 4 hex digits
                        let (c, last) = decode_u_escape(bytes, i, json_sourced)?;
                        result.push(c);
                        i = last;
                    }
                    b'U' => {
                        // \UNNNNNNNN - 8 hex digits
                        if i + 8 >= bytes.len() {
                            return Err(YamlStringError::InvalidEscape);
                        }
                        let hex = &bytes[i + 1..i + 9];
                        let codepoint = parse_hex(hex)?;
                        result
                            .push(char::from_u32(codepoint).ok_or(YamlStringError::InvalidEscape)?);
                        i += 8;
                    }
                    _ => return Err(YamlStringError::InvalidEscape),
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
    if at + 4 >= bytes.len() {
        return Err(YamlStringError::InvalidEscape);
    }
    let codepoint = parse_hex(&bytes[at + 1..at + 5])?;
    let last = at + 4;
    if json_sourced && (0xD800..=0xDFFF).contains(&codepoint) {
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
        [b'\\', b'u', hex @ ..] if first < 0xDC00 && hex.len() >= 4 => parse_hex(&hex[..4])
            .ok()
            .filter(|low| (0xDC00..=0xDFFF).contains(low)),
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

/// Parse hex digits into a u32.
fn parse_hex(hex: &[u8]) -> Result<u32, YamlStringError> {
    let mut value = 0u32;
    for &b in hex {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return Err(YamlStringError::InvalidEscape),
        };
        value = value * 16 + digit as u32;
    }
    Ok(value)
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

/// What a streaming writer does with a scalar that will not decode.
///
/// The two answers are both deliberate and both tested; which one applies is a
/// property of the *position*, not of the failure:
///
/// - [`Self::Raise`] — a **value**. Every materializing route (`--arg`, `-P`,
///   `to_entries`, `length`) has raised here since #1247; #1615 makes the
///   streamed routes agree instead of emitting a silent `null`/`""`.
/// - [`Self::PreserveEmpty`] — a **mapping key**. A key that will not decode is
///   kept as `""` (`YamlValue::key_string`'s convention, #222) on *every*
///   route, streamed or materialized, rather than raising or vanishing —
///   settled by #1642, and load-bearing: `keys`/`to_entries`/`length` all
///   report such a key, so a streamed identity that raised on it would
///   re-open the one-document-many-answers split #1642 closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Undecodable {
    /// Raise a decode failure (#1615). Value positions.
    Raise,
    /// Write `""` and continue (#1642/#222). Mapping-key positions.
    PreserveEmpty,
}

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
        let ranges = self.index.get_head_comments(self.bp_pos);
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
            // The properties encoder prints the header ahead of the first property, and the node
            // keeps none of it. After a byte-order mark yq sets no header aside (#6762).
            (header_end > 0
                && !self.index.after_bom()
                && matches!(ranges.first(), Some(&(start, _)) if (start as usize) < header_end))
            .then(Vec::new)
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
            } else {
                None
            }
        };
        let from_header = header_lines.is_some();
        let mut lines: Vec<String> = match header_lines {
            Some(lines) => lines,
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
        // #4268: a scalar item's `- # c` comment is the scalar's head comment in yq, after any
        // standalone block above the dash. A head that is itself a floated dash comment of an
        // absent item before this one (`- # c1` / `- # c2` / `  x`, #1079) is yq's whole answer.
        // Asked only once there is a dash comment, the rare case.
        let floated = || {
            ranges.iter().any(|&(start, _)| {
                let line_start = self.text[..start as usize]
                    .iter()
                    .rposition(|&b| b == b'\n')
                    .map_or(0, |i| i + 1);
                self.text[line_start..start as usize]
                    .iter()
                    .any(|b| !matches!(b, b' ' | b'\t'))
            })
        };
        if let Some((start, end, comment)) =
            self.dash_comment_of_scalar_item().filter(|_| !floated())
        {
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
                && block_end.is_some_and(|end| !text_has_marker_line(&self.text[..end]));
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
            && parent
                .text_position()
                .is_some_and(|text_pos| starts_seq_entry(parent.text, text_pos))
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

    #[inline]
    fn line(&self) -> usize {
        self.yq_line()
    }

    #[inline]
    fn column(&self) -> usize {
        self.yq_column()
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

    fn style_less(&self) -> bool {
        self.index.style_less()
    }

    fn document_has_comments(&self) -> bool {
        self.index.has_comments()
            || self.document_has_standalone_comments()
            || self.header_end() > 0
    }

    fn props_leading_content(&self) -> Option<String> {
        // After a byte-order mark yq sets no header aside (#6762).
        if !self.is_first_document_content() || self.index.after_bom() {
            return None;
        }
        let mut out = String::new();
        write_yq_header_with_markers(&mut out, self.text, self.index, false).ok()?;
        Some(out)
    }

    fn yq_leading_content(&self) -> Option<String> {
        if !self.is_first_document_content() || self.index.after_bom() {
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
    fn head_comment(&self) -> Vec<String> {
        YamlCursor::head_comment_lines(self, false)
    }

    fn head_comment_yq_raw(&self) -> Vec<String> {
        YamlCursor::head_comment_lines(self, true)
    }

    #[inline]
    fn foot_comment(&self) -> Vec<String> {
        YamlCursor::foot_comment(self)
            .map(ToString::to_string)
            .collect()
    }

    #[inline]
    fn head_comment_raw(&self) -> Vec<String> {
        // Not a plain `YamlCursor::head_comment_raw(self).collect()` (unlike
        // `foot_comment_raw` just below): that inherent iterator only ever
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
        let ranges = &ranges[ranges.partition_point(|&(start, _)| (start as usize) < head_start)..];
        if in_header {
            if let Some(lines) = header_head_lines(
                &self.text[head_start..header_end],
                self.index.synthesized_empty(),
                false,
            ) {
                return lines;
            }
        }
        let mut lines = head_comment_lines_with_blanks(self.text, ranges, self.index.after_bom());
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
            if at_column_zero
                && !lines.is_empty()
                && !blank_line_before(self.text, first_start as usize)
            {
                // After a byte-order mark no header carries the first document's leading lines
                // verbatim, so go-yaml reads them: the block is the head comment alone, and the
                // blank lines (or `---` marker) between it and the content are not part of it (#6762).
                let blanks = if self.index.after_bom()
                    && lies_in_first_document_lead(self.text, first_start as usize)
                {
                    0
                } else {
                    let end = self.blank_lines_end(last_end as usize, pos);
                    blank_lines_between(self.text, last_end as usize, end)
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
        YamlCursor::foot_comment_raw(self)
            .map(ToString::to_string)
            .collect()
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
        stream_yaml_sequence_with(
            resolved_sequence_cursors(cursors),
            out,
            0,
            indent.width,
            indent.unit,
            sort_keys,
            true,
        )
    }

    /// The run is the result whose aliases the alias floor judges (#8444, #8492): one whose
    /// anchor lies before the first element is written as the node it names.
    fn stream_slice_yaml<Out: core::fmt::Write>(
        cursors: &[Self],
        out: &mut Out,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        let _alias_floor = cursors
            .first()
            .zip(cursors.last())
            .map(|(first, last)| AliasFloorGuard::enter_run(first, last));
        Self::stream_sequence_yaml(cursors, out, indent, sort_keys)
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
                .map_or(true, |target| target.is_falsy()),
            _ => false,
        }
    }

    fn is_yq_no_match(&self, aliases_kept: bool) -> bool {
        // yq v4.53.3 `printNode`: a match is a node whose tag is not `!!null` and that is not a
        // `!!bool` whose text is `false` (#8181).
        match self.value() {
            YamlValue::Null => self
                .explicit_tag_at(None)
                .map_or(true, |tag| yq_tagged_no_match("", tag).unwrap_or(false)),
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
                .map_or(true, |target| target.is_yq_no_match(false)),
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
                target.map_or(true, |t| {
                    t.resolve_alias_chain().map_or(true, |v| v.is_null())
                })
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
                    // #1356: the spelling is the literal (`+2.0`, `2.`); the JSON writers ask for
                    // the number.
                    ResolvedScalar::Float(_) => {
                        preservable_float_literal_text(&str_val).map(|_| str_val)
                    }
                    // #2802: a spelled integer (`0x1f`, `0o17`, `01`, `+5`) is the text the
                    // document wrote, as a float's `2.0` is; a canonical one is just its value.
                    ResolvedScalar::Int(_) if is_spelled_int(&str_val) => Some(str_val),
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
            YamlValue::Alias { target, .. } => target.map_or(true, |t| {
                t.resolve_alias_chain().map_or(true, |v| v.is_error())
            }),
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
        mut each: impl FnMut(Self::Value, Self::Value, Self::Cursor) -> Result<(), EvalError>,
    ) -> Result<(), EvalError> {
        // YAML's grammar never leaves a member unpaired (`ends_unpaired` is
        // `false`), so there is no tail to check.
        for field in self.clone() {
            each(field.key(), field.value(), field.value_cursor())?;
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
) -> StreamResult {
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
            .filter(|&target| target < alias_floor::get())
        {
            Some(target) => key_cursor = YamlCursor::new(key_cursor.index, key_cursor.text, target),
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
            Undecodable::PreserveEmpty,
            None,
            flow,
        )
    } else {
        Ok(stream_yaml_nonstring_key(out, &key)?)
    }
}

/// [`write_yaml_field_key`] for a block mapping's entry, which also writes a JSON-sourced key
/// that go-yaml gives `? ` explicit-key syntax (#3587) -- one with a line break, or longer
/// than 128 bytes -- followed by the line break and `indent` that put the `:` at the
/// mapping's own column. Returns whether it did, so the caller starts a container value
/// on the `: ` line. A genuine YAML key keeps the style it was written in.
///
/// The key is decoded once either way: this stands in for the JSON branch of
/// [`stream_yaml_string_value`] (which a key reaches with `Undecodable::PreserveEmpty`).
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
    let own_key = field.key_cursor();
    // A block collection is the key node itself; a flow collection stands inside a node of its own.
    let key_content = if own_key.is_container() {
        Some(own_key)
    } else {
        own_key.first_child().filter(YamlCursor::is_container)
    };
    if let Some(key_cursor) = key_content.filter(|key| !key.is_alias()) {
        // The properties sit on the key's own node, or on the collection inside it (a flow key).
        let anchor = own_key.anchor().or_else(|| key_cursor.anchor());
        let tag = own_key
            .explicit_tag_at(None)
            .or_else(|| key_cursor.explicit_tag_at(None));
        // The properties as written (`&a !!seq`), with a blank after them where more follows.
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
        let blanks = if flow || !properties.is_empty() {
            1
        } else {
            explicit_key_lead_blanks(indent, &child_indent).max(1)
        };
        // #6738: with no room for a blank between the `?` and the column the key's other lines
        // stand at (`-I=3` inside a compact sequence entry), the block key starts on a line of its
        // own, as yq's does: `? - a` would put its first line one column past the rest.
        let no_room = unit == ' '
            && !flow
            && properties.is_empty()
            && explicit_key_lead_blanks(indent, &child_indent) == 0;
        out.write_char('?')?;
        if no_room {
            out.write_char('\n')?;
            out.write_str(&child_indent)?;
        } else {
            for _ in 0..blanks {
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
    // #7032: a key written as a literal block scalar (`? |-`) cannot stand as a simple key, so yq
    // writes it as the explicit key it came as when its text has a line break or is longer than
    // 128 bytes, and double-quoted when it is one short line, with the anchor and tag it carries
    // either way.
    if let YamlValue::String(s @ YamlString::BlockLiteral { .. }) = field.key() {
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
            // The key keeps its literal style, also when it is only too long to be simple.
            if let Some(scalar) =
                go_yaml_block_scalar(&decoded, false, &child_indent, indent_spaces)
                    .or_else(|| go_yaml_explicit_key_scalar(&decoded, &child_indent, indent_spaces))
            {
                write_explicit_scalar_key(out, field, &scalar, indent)?;
                return Ok(true);
            }
        }
    }
    write_yaml_field_key(out, field, false)?;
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
                write_yaml_field_key(out, field, false)?;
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
            // (#7032: a literal block key keeps its block style, which `write_yaml_block_field_key`
            // writes.)
            if long
                && !matches!(s, YamlString::BlockLiteral { .. })
                && s.as_str()
                    .is_ok_and(|decoded| !go_yaml_key_is_simple(&decoded))
            {
                out.write_str("? ")?;
                write_yaml_field_key(out, field, false)?;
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
    if container || absent {
        // #1114 review, closed by #2617: `explicit_tag()` used to re-resolve
        // `self.value()` internally on both this branch's shapes -- `resolved`
        // is `None` for a container (never an alias, `is_container()` is a
        // structural check independent of resolving) and `Some(v)` for the
        // `absent` case, exactly matching `explicit_tag_at`'s own contract.
        if let Some(tag) = value.explicit_tag_at(resolved.as_ref()) {
            out.write_str(tag)?;
            out.write_char(' ')?;
        }
    }
    // A flow-context value that materializes as nothing at all still needs
    // *some* token -- unlike block style, where #1077's `write_deferred_value`
    // can just leave it out entirely -- because a following `,`/`}`/`]`
    // needs something to close over. Real yq synthesizes a single-quoted
    // empty string specifically (`''`) for this, not the double-quoted
    // `""` its own scalar dispatch below would otherwise write for a
    // *literal* empty string in the source (`{a: "", b: 1}` stays `""`) --
    // confirmed live, both with and without an anchor (`{a: &anc, b: 1}`
    // and `{a: , b: 1}` both give `''`). Not a general quoting-convention
    // difference (#1115's own survey found every other empty-string
    // position -- block value, flow/block sequence item, flow mapping key
    // -- already matches real yq's `""`), just this one synthesized case.
    if absent {
        return Ok(out.write_str("''")?);
    }
    // The emitter's indent for what this flow collection holds: its own, one step in. A root flow
    // collection has no block indent to sit under and is indented one step all the same.
    let item_indent = flow_indent.map(|(indent, step)| {
        let own = if indent.is_empty() {
            deeper_yaml_indent(indent, step, unit)
        } else {
            String::from(indent)
        };
        (deeper_yaml_indent(&own, step, unit), step)
    });
    if let (Some((scalar_indent, step)), Some(YamlValue::String(string))) =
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
                Undecodable::Raise,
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
        .map(|(indent, step)| (indent.as_str(), *step));
    value.stream_yaml_value_at(resolved, out, "", 0, unit, sort_keys, false, nested_flow)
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
    indent_spaces: usize,
    unit: char,
    sort_keys: bool,
) -> Result<bool, StreamFailure> {
    let Some(comment) = block_scalar_header_comment(value) else {
        write_deferred_value(out, value, child_indent, indent_spaces, unit, sort_keys)?;
        return Ok(false);
    };
    write_with_header_comment(out, comment, |buf| {
        write_deferred_value(buf, value, child_indent, indent_spaces, unit, sort_keys)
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
    let mut rest = written.trim_start_matches(' ');
    while rest.starts_with(['&', '!']) {
        match rest.split_once(' ') {
            Some((_, after)) => rest = after,
            None => break,
        }
    }
    let at = if rest.starts_with(['|', '>']) {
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
) -> core::fmt::Result {
    for extra in rest {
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

/// Whether the line just above the one `at` is on is blank -- empty or only blanks (#4093).
/// A block that starts at the very top of the text has no line above it.
fn blank_line_before(text: &[u8], at: usize) -> bool {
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
    text[above_start..above_end]
        .iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r'))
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
fn blank_line_between_head_lines(text: &[u8], from: usize, to: usize, cut_at_marker: bool) -> bool {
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
fn head_comment_lines_with_blanks(
    text: &[u8],
    ranges: &[(u32, u32)],
    cut_at_marker: bool,
) -> Vec<String> {
    let mut out = Vec::with_capacity(ranges.len());
    let mut prev_end: Option<usize> = None;
    for &(start, end) in ranges {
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
        if let Some(pe) = prev_end {
            if blank_line_between_head_lines(text, pe, start, cut_at_marker) {
                out.push(String::new());
            }
        }
        out.push(line.to_string());
        prev_end = Some(end);
    }
    out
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
/// skipped, as [`YamlCursor::head_comment_raw`] does.
fn write_head_comment_lines<Out: core::fmt::Write>(
    out: &mut Out,
    indent: &str,
    text: &[u8],
    ranges: &[(u32, u32)],
    skip_before: usize,
    cut_at_marker: bool,
) -> core::fmt::Result {
    let mut prev_end: Option<usize> = None;
    for &(start, end) in ranges {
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
        if let Some(prev_end) = prev_end {
            if blank_line_between_head_lines(text, prev_end, start, cut_at_marker) {
                out.write_char('\n')?;
            }
            out.write_str(indent)?;
        }
        out.write_str(line)?;
        out.write_char('\n')?;
        prev_end = Some(end);
    }
    if prev_end.is_some() {
        out.write_str(indent)?;
    }
    Ok(())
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
) -> Result<bool, core::fmt::Error> {
    let mut wrote = false;
    for &(start, end) in ranges {
        let Ok(line) = core::str::from_utf8(&text[start as usize..end as usize]) else {
            continue;
        };
        out.write_char('\n')?;
        if !line.is_empty() {
            out.write_str(indent)?;
            out.write_str(line)?;
        }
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
/// continues at the indent of its own elements and closes one step above `indent`, the indent its
/// value is written at; one inside another flow collection is written with `indent_spaces` 0 and
/// takes its elements' indent from `nested_flow`, as the collection around it computed it.
fn flow_comment_layout(
    indent: &str,
    indent_spaces: usize,
    unit: char,
    nested_flow: Option<(&str, usize)>,
) -> Option<(String, String)> {
    if indent_spaces != 0 {
        let step: String = (0..indent_spaces).map(|_| unit).collect();
        let owner = &indent[..indent.len().saturating_sub(indent_spaces)];
        return Some((flow_continuation(indent, &step), String::from(owner)));
    }
    nested_flow.map(|(items, step)| {
        (
            String::from(items),
            String::from(&items[..items.len().saturating_sub(step)]),
        )
    })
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

/// A flow collection's element as [`render_flow`] lays it out (#6334; `flow_item` in `yq_runner.rs` is
/// the same decision for the DOM route): its text, the comment on
/// `commented`, the head and foot comments of `marked` (the element, or a mapping entry's key), and
/// whether `shape` is a collection that is not an alias, which a comment follows differently from a
/// scalar.
fn flow_item_of<W: AsRef<[u64]>>(
    text: String,
    commented: YamlCursor<'_, W>,
    shape: YamlCursor<'_, W>,
    marked: YamlCursor<'_, W>,
) -> FlowItem {
    FlowItem {
        text,
        comment: commented.line_comment_raw().map(String::from),
        head: marked.head_comment_raw().map(String::from).collect(),
        foot: marked.foot_comment_raw().map(String::from).collect(),
        container: !shape.is_alias()
            && matches!(
                shape.value(),
                YamlValue::Sequence(_) | YamlValue::Mapping(_)
            ),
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
        let level_indent: String = core::iter::repeat(unit).take(current_indent).collect();
        let mut prev_had_foot = false;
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
            if let Some(wrapper) = &item_wrapper {
                cursor.write_item_head_comments_at(
                    out,
                    &level_indent,
                    wrapper.bp_pos,
                    cursor.bp_pos,
                )?;
            }
            // A comment on a bare `-` whose value deferred to the next line (#1079, #6736), as the
            // `Sequence` arm of `stream_yaml_value` reads it: it lives on the item's wrapper.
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
                    cursor.stream_yaml_value(
                        out,
                        &child_indent,
                        indent_spaces,
                        unit,
                        sort_keys,
                        true,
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
                    cursor.stream_yaml_value(
                        out,
                        &child_indent,
                        indent_spaces,
                        unit,
                        sort_keys,
                        true,
                    )?;
                } else {
                    out.write_str("- ")?;
                    cursor.stream_yaml_value(
                        out,
                        &child_indent,
                        indent_spaces,
                        unit,
                        sort_keys,
                        true,
                    )?;
                }
                write_line_comment(out, cursor.line_comment_raw())?;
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
                if let Some(comment) = wrapper_comment {
                    // A bare item's own comment is the scalar's it defers to (#1079).
                    out.write_str(comment)?;
                    out.write_char('\n')?;
                    out.write_str(&level_indent)?;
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
                        indent_spaces,
                        unit,
                        sort_keys,
                    )?
                };
                if !header_comment {
                    write_line_comment(out, cursor.line_comment_raw())?;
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
/// non-scalar alias) becomes `""`. The entry is kept, never dropped.
#[cold]
#[inline(never)]
fn stream_yaml_nonstring_key<W: AsRef<[u64]>, Out: core::fmt::Write>(
    out: &mut Out,
    key: &YamlValue<'_, W>,
) -> core::fmt::Result {
    let s = key.key_string();
    if needs_yaml_quoting(&s) {
        write_go_yaml_double_quoted(out, &s)
    } else {
        out.write_str(&s)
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
/// round-trip. `indent_spaces` (this level's own step, not `indent`'s accumulated
/// length) is the indicator's value - verified against the oracle to hold
/// regardless of nesting depth, since every call site computes a child's `indent`
/// as exactly `indent_spaces` more characters than its parent's own.
#[allow(clippy::result_unit_err)] // private, and `()` is the only way it can fail
fn block_scalar_indent_hint(decoded: &str, indent_spaces: usize) -> Result<Option<u8>, ()> {
    let first_content_line = decoded.split('\n').find(|line| !line.is_empty());
    let needs_explicit_indent = first_content_line.is_some_and(|line| line.starts_with(' '));
    if needs_explicit_indent {
        // The indicator digit is only valid as a single ASCII digit 1-9 (YAML
        // 1.2 §8.1.1.1) - an indent step outside that range can't be
        // represented at all.
        match u8::try_from(indent_spaces) {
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
    // #6446: a value of nothing but breaks (`>+` over blank lines) gets no trailing "+1" from go-yaml either, so it
    // is written as with an explicit indent: its last break is the separator's.
    let explicit_indent_used =
        explicit_indent_used || (!decoded.is_empty() && decoded.bytes().all(|b| b == b'\n'));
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
        return if explicit_indent_used && decoded.ends_with('\n') {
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
        if is_trailing_run && (explicit_indent_used || prev_more_indented) {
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
    undecodable: Undecodable,
    block: Option<(&str, usize)>,
    flow: bool,
) -> StreamResult {
    // Try to get the string value. Decoded exactly once, whichever policy
    // applies: the `Err` arm below is the *only* decode-failure check on this
    // path, deliberately, so neither policy costs the P9 streaming fast path
    // a second pass over a scalar that decodes fine.
    let str_val = match s.as_str() {
        Ok(v) => v,
        Err(e) => match undecodable {
            Undecodable::Raise => return Err(decode_failure(e)),
            // A JSON key with invalid UTF-8 prints with U+FFFD for each bad byte (#4536).
            Undecodable::PreserveEmpty => match json_key_with_replacement_chars(s) {
                Some(text) => Cow::Owned(text),
                None => return Ok(out.write_str("\"\"")?),
            },
        },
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
mod tests {
    use super::*;
    use crate::yaml::{YamlError, YamlIndex};

    /// #6976: a document-start line is a `---` marker, not any line that begins with `---`: a key
    /// such as `----` or `---a` is no marker, and its block scalar may not sit at column 0.
    /// #6978: nor is a header that follows a key, a `- ` or a flow key on a real marker line.
    #[test]
    fn a_key_starting_with_three_dashes_is_not_a_document_start_line_6976() {
        // The header is the last `>` or `|` of the line, as `block_content_indent` is handed it.
        let is = |text: &str| {
            let bytes = text.as_bytes();
            let header = bytes
                .iter()
                .rposition(|&b| matches!(b, b'>' | b'|'))
                .unwrap_or(0);
            YamlString::is_document_start_line(bytes, header)
        };
        for marker in [
            "--- >",
            "--- |-",
            "---\t>",
            "  --- >",
            "--- >\r\n",
            "--- !!str >",
            "--- &a >",
            "--- &a !!str  |",
            "--- !<tag:yaml.org,2002:str> >",
            "---\t&a\t!t >",
        ] {
            assert!(is(marker), "{marker:?} is a marker line");
        }
        // A marker with no header: the position is the marker's own.
        assert!(YamlString::is_document_start_line(b"---\n", 0));
        assert!(YamlString::is_document_start_line(b"---", 0));
        for key in [
            "----: >", "---a: >", "---: >", "--: >", "-- >", "- >", "a: >",
        ] {
            assert!(!is(key), "{key:?} is no marker line");
        }
        for after_marker in [
            "--- x: >",
            "--- x: |",
            "--- - >",
            "--- &a x: >",
            "--- !!str x: >",
            "--- [a]: >",
            "--- ? x: >",
            "--- !x: >",
        ] {
            assert!(
                !is(after_marker),
                "{after_marker:?}: the header belongs to a node on the marker line"
            );
        }
        // A `>` or `|` inside a trailing comment is no header, whatever precedes the comment.
        for in_comment in ["--- # c >", "--- &a # c |", "---\t#>"] {
            assert!(
                !is(in_comment),
                "{in_comment:?}: the header is in a comment"
            );
        }
        // The line the position is on decides, not the first line of the text.
        assert!(!YamlString::is_document_start_line(b"---\n----: >", 10));
        assert!(YamlString::is_document_start_line(b"a: 1\n--- >", 9));
    }

    /// #6067: the writers that transcode a double-quoted body to JSON, and the one that streams it,
    /// hand a body to [`decode_double_quoted`] when it holds a break they do not fold
    /// ([`double_quoted_needs_decoder`]). The two must agree with the decoder on every body, or the
    /// YAML and JSON outputs of one scalar differ: every body of up to six characters over the
    /// breaks, blanks, a backslash, an `n` (so `\n` is an escape) and U+0085.
    #[test]
    fn the_json_writers_agree_with_the_decoder_on_every_short_body_6067() {
        const ALPHABET: [char; 8] = ['\\', '\n', '\r', ' ', '\t', 'a', 'n', '\u{85}'];
        let mut checked = 0usize;
        let mut body = String::new();
        // Odometer over the alphabet, lengths 1..=6.
        for len in 1..=6usize {
            let mut digits = vec![0usize; len];
            loop {
                body.clear();
                body.extend(digits.iter().map(|&d| ALPHABET[d]));
                // A body that does not decode (an escape that does not exist, a backslash at the
                // end) is an error in every writer and says nothing about the dispatch.
                if let Ok(decoded) = decode_double_quoted(body.as_bytes(), false) {
                    let mut want = String::new();
                    write_json_string(&mut want, &decoded);
                    let text = format!("\"{body}\"");
                    let scalar = YamlString::DoubleQuoted {
                        text: text.as_bytes(),
                        start: 0,
                        json_sourced: false,
                    };
                    let mut whole = String::new();
                    write_yaml_string_to_json_at(&mut whole, &scalar).expect("decodes");
                    assert_eq!(whole, want, "whole-document writer, body {body:?}");
                    let mut streamed = String::new();
                    stream_yaml_string_to_json(&mut streamed, &scalar)
                        .unwrap_or_else(|_| panic!("decodes: {body:?}"));
                    assert_eq!(streamed, want, "streaming writer, body {body:?}");
                    checked += 1;
                }
                // Next body.
                let mut at = len;
                loop {
                    if at == 0 {
                        break;
                    }
                    at -= 1;
                    digits[at] += 1;
                    if digits[at] < ALPHABET.len() {
                        break;
                    }
                    digits[at] = 0;
                    if at == 0 {
                        at = usize::MAX;
                        break;
                    }
                }
                if at == usize::MAX {
                    break;
                }
            }
        }
        assert!(checked > 100_000, "only {checked} bodies decoded");
    }

    /// #3600: a JSON document has no merge key, so its mappings list `<<` as the ordinary key it
    /// is, where the same text read as YAML merges it in.
    #[test]
    fn test_json_sourced_mapping_has_no_merge_key_3600() {
        use crate::jq::document::DocumentValue;

        let text = br#"{"<<":{"y":1},"a":2}"#;
        let keys = |index: &YamlIndex| {
            let root = index.root(text);
            let mapping = root.first_child().expect("one document");
            let fields = mapping.value().as_object().expect("a mapping");
            let mut names = Vec::new();
            let mut rest = fields.clone();
            while let Some((field, next)) = rest.uncons() {
                names.push(field.key().as_str().expect("a string key").to_string());
                rest = next;
            }
            (names, fields.find("y").is_some())
        };
        let yaml = YamlIndex::build(text).unwrap();
        assert_eq!(keys(&yaml), (vec!["y".to_string(), "a".to_string()], true));
        let json = YamlIndex::build_json_sourced(text).unwrap();
        assert_eq!(
            keys(&json),
            (vec!["<<".to_string(), "a".to_string()], false)
        );
    }

    /// #1881: the block-child step rounds `indent` up to the next multiple of the indent width.
    #[test]
    fn test_deeper_yaml_indent_rounds_up_to_the_next_multiple_1881() {
        // (indent width, -I) -> child width: exact multiples just add `-I`.
        for (width, step, want) in [
            (0, 2, 2),
            (2, 2, 4),
            (4, 4, 8),
            (4, 2, 6),
            (4, 3, 6),
            (4, 5, 5),
            (4, 6, 6),
            (6, 4, 8),
            (8, 4, 12),
            (5, 3, 6),
            (3, 1, 4),
            (3, 0, 3),
        ] {
            let indent = " ".repeat(width);
            assert_eq!(
                deeper_yaml_indent(&indent, step, ' ').len(),
                want,
                "{width} -> -I {step}"
            );
        }
        // The existing prefix is kept (a compact step is literal spaces even under `--tab`).
        assert_eq!(deeper_yaml_indent("  ", 1, '\t'), "  \t");
        assert_eq!(deeper_yaml_indent("", 1, '\t'), "\t");
    }

    /// #4923: the scientific writer asks the tie-break question about the mantissa's digits
    /// instead of rewriting an owned `String`, so it has to hit exactly the doubles the rewrite
    /// would: dyadic values on both sides of yq's `1e6`/`1e-4` thresholds and over a wide exponent
    /// range, in both signs, where `{f:e}` can land on the away-from-zero side of an exact decimal
    /// tie. Every tie found must come out one digit lower than the uncorrected `{f:e}` spelling.
    #[test]
    fn write_float_yq_scientific_agrees_on_exact_ties_4923() {
        let mut ties = 0;
        let mut checked = 0;
        for k in -1000..1000 {
            for odd in [1.0, 3.0, 5.0, 7.0, 9.0, 11.0, 13.0, 15.0, 33.0, 99.0] {
                for sign in [1.0, -1.0] {
                    let f = sign * odd * (2.0f64).powi(k);
                    if !f.is_finite() || !yq_float_is_scientific(f) {
                        continue;
                    }
                    let mut written = alloc::string::String::new();
                    write_float_yq(&mut written, f).unwrap();
                    assert_eq!(written, format_float_yq(f), "{f:e}");
                    checked += 1;
                    let sci = alloc::format!("{f:e}");
                    let (mantissa, exp) = sci.split_once('e').unwrap();
                    if crate::jq::shortest_decimal_is_wrong_tie(f, mantissa, exp.parse().unwrap()) {
                        ties += 1;
                        let uncorrected = alloc::format!(
                            "{mantissa}e{}{:02}",
                            if f.abs() < 1.0 { '-' } else { '+' },
                            exp.parse::<i32>().unwrap().unsigned_abs()
                        );
                        assert_ne!(written, uncorrected, "{f:e} is a tie and was not corrected");
                    }
                }
            }
        }
        assert!(checked > 10_000, "{checked}");
        // A tie `jq_bare_float_display`'s own tests pin (#2542): one ULP off `2^-25`'s exact
        // `...3125e-8` midpoint, where Rust prints the odd digit and yq the even one.
        let mut written = alloc::string::String::new();
        write_float_yq(&mut written, 2.9802322387695313e-8).unwrap();
        assert_eq!(written, "2.9802322387695312e-08");
        assert!(ties > 0, "no exact tie among {checked} values");
    }

    /// #4915: the allocation-free float printer must spell every float exactly as
    /// `format_float_yq` does -- ordinary magnitudes with an even or odd last digit, the exact
    /// decimal ties the correction rewrites, the scientific range, and both signs.
    #[test]
    fn write_float_yq_agrees_with_format_float_yq_4915() {
        let mut cases: alloc::vec::Vec<f64> = alloc::vec![
            0.0,
            -0.0,
            0.5,
            -0.5,
            1.5,
            2.5,
            0.1,
            0.30000000000000004,
            123456.789,
            999999.5,
            1000000.5,
            1e-4,
            9.9999e-5,
            1e-5,
            1e20,
            -1e20,
            1.2345675e6,
            5e-324,
            f64::MAX,
            f64::MIN_POSITIVE,
        ];
        // Exact ties: halves and quarters at several magnitudes.
        for k in 0..64 {
            cases.push(f64::from(k) + 0.5);
            cases.push(f64::from(k) / 4.0);
            cases.push((2.0f64).powi(k - 20) * 1.5);
        }
        // A deterministic spread of bit patterns and decimal-looking values.
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        for _ in 0..20_000 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let f = f64::from_bits(state);
            if f.is_finite() {
                cases.push(f);
            }
            let digits = (state >> 40) as f64;
            cases.push(digits / 10f64.powi(((state >> 8) % 12) as i32));
        }
        for f in cases {
            let mut fast = String::new();
            write_float_yq(&mut fast, f).unwrap();
            assert_eq!(fast, format_float_yq(f), "{f:e}");
        }
    }

    /// #2438: [`yq_float_is_scientific`] is stated arithmetically because it
    /// runs once per document float on the DOM decode path, but the rule it
    /// encodes is "`format!("{f:e}")`'s exponent is outside `-4..6`". This
    /// keeps that string form as the *oracle* and asserts the two agree.
    ///
    /// The grid is boundary-first, because that is the only place the two
    /// could disagree: both boundaries, the double immediately below each,
    /// and the extremes at either end of the range. `999999.9999999999` is
    /// the decimal spelling of the double below `1e6`, kept as a literal so
    /// the row is readable next to the computed one. The pseudorandom tail
    /// (a plain LCG, no dev-dependency) covers the interior: half as raw bit
    /// patterns, which spread over the whole exponent range, and half as
    /// mantissa-times-power-of-ten values clustered around the boundaries,
    /// which raw bits essentially never land near.
    #[test]
    fn yq_float_is_scientific_agrees_with_the_exponent_it_replaces() {
        /// The rule as originally written: read the exponent back out of
        /// Rust's shortest-round-trip exponential rendering.
        fn exponent_says_scientific(f: f64) -> bool {
            let sci = format!("{f:e}");
            let exp: i32 = sci
                .split_once('e')
                .expect("always has an 'e'")
                .1
                .parse()
                .expect("always a valid i32");
            !(-4..6).contains(&exp)
        }

        let below_1e_minus_4 = f64::from_bits(1e-4f64.to_bits() - 1);
        let below_1e6 = f64::from_bits(1e6f64.to_bits() - 1);
        let mut cases = vec![
            0.0,
            1e-4,
            below_1e_minus_4,
            1e6,
            below_1e6,
            999_999.999_999_999_9,
            5e-324,
            f64::MIN_POSITIVE,
            f64::MAX,
            1.0,
            0.5,
            99_999.0,
            100_000.0,
            1e-5,
            1e5,
        ];
        // Negatives of every row above: the predicate reads `f.abs()`, so a
        // sign that leaked into either side would show up only here.
        for i in 0..cases.len() {
            cases.push(-cases[i]);
        }
        // `-0.0` is not `-(0.0)` as a literal to the parser in every
        // position, so it is spelled out rather than relied on above.
        cases.push(-0.0);

        // A plain LCG (Knuth's MMIX constants) -- deterministic, no
        // dev-dependency, and the seed is fixed so a failure reproduces.
        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        for _ in 0..256 {
            let f = f64::from_bits(next());
            if f.is_finite() {
                cases.push(f);
            }
        }
        for _ in 0..256 {
            // Mantissa in [1, 10), exponent in -8..=8 -- straddles both
            // boundaries densely.
            let mantissa = 1.0 + (next() >> 11) as f64 / (1u64 << 53) as f64 * 9.0;
            let exp = (next() % 17) as i32 - 8;
            let f = mantissa * 10f64.powi(exp);
            if f.is_finite() {
                cases.push(f);
                cases.push(-f);
            }
        }

        for f in cases {
            assert_eq!(
                yq_float_is_scientific(f),
                exponent_says_scientific(f),
                "disagreed for {f:e} (bits {:#x})",
                f.to_bits()
            );
        }
    }

    /// Helper to get the first document from the root document array.
    /// All YAML documents are wrapped in a virtual root sequence.
    fn first_doc<W: AsRef<[u64]> + core::fmt::Debug>(root: YamlCursor<'_, W>) -> YamlValue<'_, W> {
        match root.value() {
            YamlValue::Sequence(elements) => elements
                .into_iter()
                .next()
                .expect("expected at least one document"),
            other => panic!("expected root to be document array (sequence), got {other:?}"),
        }
    }

    /// #1191/#1193 code review originally exercised `resolve_alias_chain`/
    /// `resolve_alias_target_cursor` against a `depth`-hop alias chain built
    /// via `a{i}: &a{i} *a{i-1}` (each link anchoring the previous alias).
    /// #1374 closed that shape off at parse time (`&anchor *alias` is
    /// invalid YAML -- an alias node carries no properties of its own, and
    /// it was the *only* way to construct a chain more than one hop deep),
    /// so a `YamlIndex::build`-produced index can no longer reach depth 2 by
    /// any valid input. The 1-hop tests below cover the walk's entry and
    /// exit; the `*_through_rewired_index` / `*_past_max_alias_chain_depth`
    /// tests after them rebuild the multi-hop and ceiling cases on top of
    /// `YamlIndex::rewire_alias_target` (test-only), which is the only way
    /// left to put an alias behind an alias.
    #[test]
    fn test_as_str_resolves_one_hop_alias() {
        use crate::jq::document::DocumentValue;

        let yaml = "a0: &a0 hello\nz: *a0\n";
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let YamlValue::Mapping(fields) = first_doc(root) else {
            panic!("expected root document to be a mapping");
        };
        let z = fields.find("z").expect("z field must exist");
        assert_eq!(z.as_str().as_deref(), Some("hello"));
    }

    #[test]
    fn test_tag_resolves_one_hop_alias() {
        let yaml = "a0: &a0 hello\nz: *a0\n";
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let YamlValue::Mapping(fields) = first_doc(root) else {
            panic!("expected root document to be a mapping");
        };
        let z_cursor = fields.find_cursor("z").expect("z field must exist");
        assert_eq!(z_cursor.tag(), "!!str");
    }

    /// The document every rewired-index test below starts from: two
    /// ordinary 1-hop aliases of the same anchor.
    const REWIRE_YAML: &str = "a0: &a0 hello\nb: *a0\nz: *a0\n";

    /// Cursor to the value of top-level key `name` in the first document.
    fn top_level_cursor<'a>(index: &'a YamlIndex, yaml: &'a str, name: &str) -> YamlCursor<'a> {
        let YamlValue::Mapping(fields) = first_doc(index.root(yaml.as_bytes())) else {
            panic!("expected root document to be a mapping");
        };
        fields
            .find_cursor(name)
            .unwrap_or_else(|| panic!("{name} field must exist"))
    }

    /// Builds `REWIRE_YAML` and repoints `z`'s alias at `target` (another
    /// top-level key) via `YamlIndex::rewire_alias_target`. `"b"` yields the
    /// 2-hop chain `z -> b -> a0` no valid document can spell since #1374;
    /// `"z"` yields a self-loop, i.e. an unbounded chain in one node.
    fn rewired_index(target: &str) -> YamlIndex {
        let mut index = YamlIndex::build(REWIRE_YAML.as_bytes()).unwrap();
        let target_bp = top_level_cursor(&index, REWIRE_YAML, target).bp_pos;
        let z_bp = top_level_cursor(&index, REWIRE_YAML, "z").bp_pos;
        index.rewire_alias_target(z_bp, target_bp);
        index
    }

    /// `resolve_alias_chain`'s loop body (the alias-behind-alias hop) is
    /// unreachable from any parser-built index since #1374; this keeps it
    /// exercised through `as_str`, the accessor #1191 first fixed.
    #[test]
    fn test_as_str_resolves_two_hop_alias_through_rewired_index() {
        use crate::jq::document::DocumentValue;

        let index = rewired_index("b");
        let z = top_level_cursor(&index, REWIRE_YAML, "z").value();
        assert_eq!(z.as_str().as_deref(), Some("hello"));
    }

    /// Same for `resolve_alias_target_cursor`'s loop body, via `tag()`
    /// (#1193's cursor-side fix).
    #[test]
    fn test_tag_resolves_two_hop_alias_through_rewired_index() {
        let index = rewired_index("b");
        assert_eq!(top_level_cursor(&index, REWIRE_YAML, "z").tag(), "!!str");
    }

    /// `type_name`'s own `Alias` arm resolves the chain too (#1193/PR
    /// #1314); it was only ever reached through the CLI tests #1374 removed,
    /// so pin it directly, at 1 hop and at 2.
    #[test]
    fn test_type_name_resolves_alias_chain() {
        use crate::jq::document::DocumentValue;

        let plain = YamlIndex::build(REWIRE_YAML.as_bytes()).unwrap();
        assert_eq!(
            top_level_cursor(&plain, REWIRE_YAML, "z")
                .value()
                .type_name(),
            "string"
        );

        let rewired = rewired_index("b");
        assert_eq!(
            top_level_cursor(&rewired, REWIRE_YAML, "z")
                .value()
                .type_name(),
            "string"
        );
    }

    /// #1191 code review: a chain past `MAX_ALIAS_CHAIN_DEPTH` must panic
    /// cleanly (a controlled `assert_depth` failure), not silently succeed
    /// and not stack-overflow -- otherwise an off-by-one in
    /// `resolve_alias_chain`'s loop would go uncaught. A self-looping alias
    /// is that chain without the 65,537 nodes the pre-#1374 version built.
    #[test]
    #[should_panic(expected = "nesting depth exceeds limit")]
    fn test_as_str_panics_past_max_alias_chain_depth() {
        use crate::jq::document::DocumentValue;

        let index = rewired_index("z");
        let _ = top_level_cursor(&index, REWIRE_YAML, "z").value().as_str();
    }

    /// #1193/PR #1314 code review: the same ceiling check for
    /// `resolve_alias_target_cursor`, via `tag()`.
    #[test]
    #[should_panic(expected = "nesting depth exceeds limit")]
    fn test_tag_panics_past_max_alias_chain_depth() {
        let index = rewired_index("z");
        let _ = top_level_cursor(&index, REWIRE_YAML, "z").tag();
    }

    /// #1247 coverage: `YamlStringError::message()`'s `InvalidUtf8` arm and
    /// `Display` (which now defers to `message()`) were never directly
    /// exercised by any test — `InvalidEscape` reaches `.message()`
    /// indirectly through other decode-failure paths, but nothing calls
    /// `Display` at all. Mirrors `JsonError`'s own `test_json_error_display`
    /// in `src/json/light.rs`, which covers its sibling type's variants via
    /// `.to_string()` the same way.
    #[test]
    fn test_yaml_string_error_display() {
        assert_eq!(
            YamlStringError::InvalidUtf8.to_string(),
            "invalid UTF-8 in string"
        );
        assert_eq!(
            YamlStringError::InvalidEscape.to_string(),
            "invalid escape sequence"
        );
    }

    /// #1247 code review: `string_decode_error()`'s `Alias` arm resolves the
    /// *whole* alias chain first (mirroring `as_str`'s own #1191 fix, per
    /// the doc comment directly above the `Alias` arm), so an alias to an
    /// undecodable string still reports the decode failure instead of
    /// silently answering "not a decode failure". Never exercised directly
    /// before — originally built a 2-hop chain (`z` -> `a1` -> `a0`), but
    /// #1374 closed off that anchor-on-alias shape at parse time (invalid
    /// YAML -- an alias node carries no properties of its own, and it was
    /// the only way to build a multi-hop chain), so this is now 1-hop
    /// (`z` -> `a0`) terminating in a double-quoted string with an invalid
    /// escape sequence (`\q`, not one of the recognized single-char
    /// escapes), then calls `string_decode_error()` on the still-unresolved
    /// `Alias` value.
    #[test]
    fn test_string_decode_error_resolves_alias_chain_1247() {
        use crate::jq::document::DocumentValue;

        let yaml = "a0: &a0 \"bad\\qescape\"\nz: *a0\n";
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let YamlValue::Mapping(fields) = first_doc(root) else {
            panic!("expected root document to be a mapping");
        };
        let z = fields.find("z").expect("z field must exist");
        assert!(
            matches!(&z, YamlValue::Alias { .. }),
            "expected z to still be an unresolved Alias value"
        );
        assert_eq!(z.string_decode_error(), Some("invalid escape sequence"));
    }

    #[test]
    fn test_simple_mapping_navigation() {
        let yaml = b"name: Alice";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // First document should be a mapping
        match first_doc(root) {
            YamlValue::Mapping(fields) => {
                assert!(!fields.is_empty());
            }
            other => panic!("expected mapping, got {other:?}"),
        }
    }

    #[test]
    fn test_double_quoted_string() {
        let yaml = b"name: \"Alice\"";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Root should be at position 0
        assert_eq!(root.text_position(), Some(0));

        // First document should be a mapping
        if let YamlValue::Mapping(fields) = first_doc(root) {
            assert!(!fields.is_empty());
            if let Some((field, _rest)) = fields.uncons() {
                // Key should be "name"
                if let YamlValue::String(k) = field.key() {
                    assert_eq!(&*k.as_str().unwrap(), "name");
                } else {
                    panic!("expected string key");
                }
                // Value should be "Alice"
                if let YamlValue::String(v) = field.value() {
                    assert_eq!(&*v.as_str().unwrap(), "Alice");
                } else {
                    panic!("expected string value");
                }
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_single_quoted_string() {
        let yaml = b"name: 'Alice'";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::String(s)) = fields.find("name") {
                assert_eq!(&*s.as_str().unwrap(), "Alice");
            }
        }
    }

    #[test]
    fn test_unquoted_string() {
        let yaml = b"name: Alice";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::String(s)) = fields.find("name") {
                assert_eq!(&*s.as_str().unwrap(), "Alice");
            }
        }
    }

    #[test]
    fn test_duplicate_mapping_key_find_is_last_wins() {
        // YAML 1.2 / yq: `.a` on a mapping with a duplicate key resolves to
        // the *last* occurrence, not the first (issue #174).
        let yaml = b"a: 1\na: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::String(s)) = fields.find("a") {
                assert_eq!(&*s.as_str().unwrap(), "2");
            } else {
                panic!("expected string scalar \"2\"");
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_mapping_find_skips_undecodable_key_1247() {
        // A key carrying a dangling non-continuable UTF-8 byte is a
        // structurally valid scalar that `as_str()` cannot decode. It used to
        // `?` out of `find` entirely, hiding the *valid* `b: 2` after it, so
        // `.b` answered `null` while `keys` still listed `b` (#1247).
        let yaml = b"\"a\xe4b\": 1\nb: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        let YamlValue::Mapping(fields) = first_doc(root) else {
            panic!("expected mapping");
        };
        // Deliberately not `{other:?}` in these panics: `YamlValue`'s `Debug`
        // reaches the shared index and prints it whole.
        if let Some(YamlValue::String(s)) = fields.find("b") {
            assert_eq!(&*s.as_str().unwrap(), "2");
        } else {
            panic!("find should reach b past an undecodable key");
        }
        let cursor = fields
            .find_cursor("b")
            .expect("find_cursor should reach b past an undecodable key");
        if let YamlValue::String(s) = cursor.value() {
            assert_eq!(&*s.as_str().unwrap(), "2");
        } else {
            panic!("find_cursor should reach the string scalar \"2\"");
        }
    }

    #[test]
    fn test_escape_double_quote() {
        let s = YamlString::DoubleQuoted {
            text: b"\"hello\\nworld\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "hello\nworld");
    }

    #[test]
    fn test_escape_single_quote() {
        let s = YamlString::SingleQuoted {
            text: b"'it''s'",
            start: 0,
        };
        assert_eq!(&*s.as_str().unwrap(), "it's");
    }

    // =========================================================================
    // Comprehensive as_str() escape tests (old decode path)
    // =========================================================================
    // These tests verify the decode_double_quoted and decode_single_quoted
    // functions handle all YAML escape sequences correctly.

    #[test]
    fn test_decode_double_quoted_tab_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"hello\\tworld\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "hello\tworld");
    }

    #[test]
    fn test_decode_double_quoted_carriage_return_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"line\\rbreak\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "line\rbreak");
    }

    #[test]
    fn test_decode_double_quoted_backslash_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"path\\\\to\\\\file\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "path\\to\\file");
    }

    #[test]
    fn test_decode_double_quoted_quote_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"say \\\"hello\\\"\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "say \"hello\"");
    }

    #[test]
    fn test_decode_double_quoted_null_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"null\\0char\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "null\0char");
    }

    #[test]
    fn test_decode_double_quoted_bell_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"bell\\achar\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "bell\x07char");
    }

    #[test]
    fn test_decode_double_quoted_backspace_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"back\\bspace\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "back\x08space");
    }

    #[test]
    fn test_decode_double_quoted_formfeed_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"form\\ffeed\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "form\x0Cfeed");
    }

    #[test]
    fn test_decode_double_quoted_vertical_tab_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"vert\\vtab\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "vert\x0Btab");
    }

    #[test]
    fn test_decode_double_quoted_escape_char_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"esc\\echar\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "esc\x1Bchar");
    }

    #[test]
    fn test_decode_double_quoted_hex_escape_non_ascii() {
        // \xNN with value > 0x7F takes the char::from_u32(val) path.
        let s = YamlString::DoubleQuoted {
            text: b"\"caf\\xe9\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "café");
    }

    #[test]
    fn test_decode_double_quoted_unicode_escape() {
        // \uNNNN 4-digit escape -> char::from_u32(codepoint).
        let s = YamlString::DoubleQuoted {
            text: b"\"caf\\u00e9\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "café");
        let s2 = YamlString::DoubleQuoted {
            text: b"\"\\u1234\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s2.as_str().unwrap(), "\u{1234}");
    }

    #[test]
    fn test_to_json_double_quoted_non_ascii_and_leading_plus() {
        // Exercises transcode_double_quoted_to_json (non-ASCII \x escape) and
        // write_yaml_scalar_as_json (leading-'+' integer and float).
        let yaml = b"s: \"caf\\xe9\"\ni: +123\nf: +1.5\n";
        let index = YamlIndex::build(yaml).unwrap();
        let json = index.root(yaml).to_json_document();
        assert!(json.contains("\"i\":123"), "got {json}");
        assert!(json.contains("\"f\":1.5"), "got {json}");
    }

    #[test]
    fn test_stream_json_double_quoted_non_ascii_and_leading_plus() {
        // Streaming counterpart of the test above: exercises
        // stream_transcode_double_quoted_to_json and stream_yaml_scalar_as_json.
        let yaml = b"s: \"caf\\xe9\"\ni: +123\nf: +1.5\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut out, IndentSpec::COMPACT, false)
            .unwrap();
        assert!(out.contains("\"i\":123"), "got {out}");
        assert!(out.contains("\"f\":1.5"), "got {out}");
    }

    /// Streaming counterpart of `test_transcode_double_quoted_next_line_escape`
    /// / `test_transcode_double_quoted_nbsp_escape` — `stream_transcode_-
    /// double_quoted_to_json`'s `\N`/`\_` branches had no dedicated test at
    /// all before #532, which is how they were missed when the
    /// `stream_json_escape` policy fix landed for the `\x`/`\u` escape
    /// paths: both stream U+0085/U+00A0 as raw UTF-8, matching yq.
    #[test]
    fn test_stream_transcode_double_quoted_next_line_and_nbsp_escape() {
        let yaml = b"s: \"next\\Nline\"\nt: \"non\\_break\"\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut out, IndentSpec::COMPACT, false)
            .unwrap();
        assert!(out.contains("\"s\":\"next\u{0085}line\""), "got {out}");
        assert!(out.contains("\"t\":\"non\u{00a0}break\""), "got {out}");
    }

    /// `\L`/`\P` (U+2028/U+2029) are the one pair still hardcoded rather than
    /// routed through `stream_json_escape` — yq always JSON-escapes them,
    /// even as raw literal bytes, unlike `\N`/`\_`. Pin that this streaming
    /// path still escapes them after the #532 fix.
    #[test]
    fn test_stream_transcode_double_quoted_line_and_paragraph_separator_escape() {
        let yaml = b"s: \"line\\Lsep\"\nt: \"para\\Psep\"\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut out, IndentSpec::COMPACT, false)
            .unwrap();
        assert!(out.contains("\"s\":\"line\\u2028sep\""), "got {out}");
        assert!(out.contains("\"t\":\"para\\u2029sep\""), "got {out}");
    }

    /// Issue #222: mapping keys are always strings and never dropped. An
    /// alias key resolves to its anchored scalar (26DV, E76Z); a complex
    /// (sequence/mapping/null) key becomes "" but keeps its entry. Both
    /// emitter twins must produce identical JSON.
    #[test]
    fn test_mapping_keys_resolve_and_are_never_dropped() {
        let cases: &[(&[u8], &str)] = &[
            // Alias key resolves to the anchored scalar
            (
                b"top1:\n  key1: &a scalar1\ntop3:\n  *a : scalar3\n",
                "{\"top1\":{\"key1\":\"scalar1\"},\"top3\":{\"scalar1\":\"scalar3\"}}",
            ),
            // E76Z: alias keys both directions
            (b"&a a: &b b\n*b : *a\n", "{\"a\":\"b\",\"b\":\"a\"}"),
            // Complex (sequence) key -> "" but the entry survives
            (
                b"{a: [b, c], [d, e]: f}\n",
                "{\"a\":[\"b\",\"c\"],\"\":\"f\"}",
            ),
            // Explicit null key -> "" (kept)
            (b"? []\n: x\n", "{\"\":\"x\"}"),
        ];

        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml).unwrap();
            let json = index.root(yaml).to_json_document();
            let mut streamed = String::new();
            index
                .root(yaml)
                .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
                .unwrap();
            let input = core::str::from_utf8(yaml).unwrap();
            assert_eq!(json, *expected, "to_json mismatch for {input:?}");
            assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
        }
    }

    /// `stream_json_document`/`to_json_document` unwrap a single-document
    /// root (`bp_pos == 0` with exactly one element) but must pass multi-
    /// document roots through as a JSON array, matching yq. Covers the
    /// non-single-document fallback branch in `stream_json_document`.
    #[test]
    fn test_json_document_multi_doc_wraps_in_array() {
        let yaml = b"a: 1\n---\nb: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        let json = root.to_json_document();
        let mut streamed = String::new();
        root.stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .unwrap();

        assert_eq!(json, r#"[{"a":1},{"b":2}]"#);
        assert_eq!(streamed, json);
    }

    /// Issue #222: block scalars are always strings — never type-inferred
    /// (`|- 123` is "123", not 123) and never null when empty (K858,
    /// 2G84/02). Both emitter twins must agree.
    #[test]
    fn test_block_scalars_are_always_strings() {
        let cases: &[(&[u8], &str)] = &[
            (b"a: |-\n  123\n", "{\"a\":\"123\"}"),
            (b"a: |-\n  true\n", "{\"a\":\"true\"}"),
            (b"a: >-\n  null\n", "{\"a\":\"null\"}"),
            // K858: empty block scalars are "" (and keep chomping preserves \n)
            (
                b"strip: >-\n\nclip: >\n\nkeep: |+\n\n",
                "{\"strip\":\"\",\"clip\":\"\",\"keep\":\"\\n\"}",
            ),
        ];

        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml).unwrap();
            let json = index.root(yaml).to_json_document();
            let mut streamed = String::new();
            index
                .root(yaml)
                .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
                .unwrap();
            let input = core::str::from_utf8(yaml).unwrap();
            assert_eq!(json, *expected, "to_json mismatch for {input:?}");
            assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
        }
    }

    /// Issue #344: keep chomping preserves the block's own empty lines, not the
    /// break that ended the indicator line. That break belongs to the header's
    /// `s-b-comment` (YAML 1.2 §8.1.1.2), so a block with no content lines *and*
    /// no empty lines is `""` — the two used to be conflated and every such block
    /// gained a `"\n"` it never had.
    ///
    /// The boundary is one empty line, so both sides of it are pinned here. Note
    /// `l-empty` ends in `b-as-line-feed`: a blank final line with no break is not
    /// an empty line, which is why `a: |+\n   ` is `""` while `a: |+\n   \n` is
    /// `"\n"`. Expected values are mikefarah/yq v4.53.3.
    #[test]
    fn test_content_less_keep_block_scalars_have_no_break() {
        let cases: &[(&[u8], &str)] = &[
            // Nothing at all after the header, with and without a final break
            (b"a: |+", "{\"a\":\"\"}"),
            (b"a: |+\n", "{\"a\":\"\"}"),
            (b"a: >+", "{\"a\":\"\"}"),
            (b"a: >+\n", "{\"a\":\"\"}"),
            // Explicit indentation indicator takes a different path into the
            // decoders and used to fabricate the same break (2G84/03)
            (b"a: |2+\n", "{\"a\":\"\"}"),
            (b"a: >2+\n", "{\"a\":\"\"}"),
            // The block need not be at EOF: a sibling key or a comment line ends
            // it just as well
            (b"a: |+\nb: 2\n", "{\"a\":\"\",\"b\":2}"),
            (b"a: >+\nb: 2\n", "{\"a\":\"\",\"b\":2}"),
            (b"a: |+\n# comment\n", "{\"a\":\"\"}"),
            // As a sequence item rather than a mapping value
            (b"- |+\n", "[\"\"]"),
            (b"- >+\n", "[\"\"]"),
            // Blank final line with no break: not an `l-empty`, so still ""
            (b"a: |+\n   ", "{\"a\":\"\"}"),
            // Boundary: one genuine empty line is one `\n`, and its leading
            // spaces are indentation, not content (JEF9/01)
            (b"a: |+\n\n", "{\"a\":\"\\n\"}"),
            (b"a: >+\n\n", "{\"a\":\"\\n\"}"),
            (b"a: |+\n   \n", "{\"a\":\"\\n\"}"),
            (b"a: |+\n\n\n", "{\"a\":\"\\n\\n\"}"),
            (b"a: |+\n  \n  \n", "{\"a\":\"\\n\\n\"}"),
            // Strip and clip were always right on these shapes — pin them so a
            // future fix cannot drift them the other way
            (b"a: |-\n", "{\"a\":\"\"}"),
            (b"a: |\n", "{\"a\":\"\"}"),
            (b"a: >-\n", "{\"a\":\"\"}"),
            (b"a: >\n", "{\"a\":\"\"}"),
        ];

        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml).unwrap();
            let json = index.root(yaml).to_json_document();
            let mut streamed = String::new();
            index
                .root(yaml)
                .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
                .unwrap();
            let input = core::str::from_utf8(yaml).unwrap();
            assert_eq!(json, *expected, "to_json mismatch for {input:?}");
            assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
        }
    }

    /// Issue #222: quoted-string line folding must drop trailing *literal*
    /// whitespace before a literal line break while preserving *escaped*
    /// whitespace as content, and all three decoders — `as_str` (DOM),
    /// `to_json_document` (String twin), `stream_json_document` (stream twin)
    /// — must agree. Expected values are pinned by the YAML Test Suite
    /// (DE56, NP9H, 6WPF, 7A4E, PRH3, NAT4) and mikefarah/yq v4.53.3.
    #[test]
    fn test_quoted_fold_whitespace_three_decoders_agree() {
        let cases: &[(&[u8], &str)] = &[
            // DE56: escaped tabs (\t and \<TAB>) are content and survive the
            // fold; literal tabs/spaces before the break fold away
            (b"\"1 trailing\\t\n    tab\"", "1 trailing\t tab"),
            (b"\"2 trailing\\t  \n    tab\"", "2 trailing\t tab"),
            (b"\"3 trailing\\\t\n    tab\"", "3 trailing\t tab"),
            (b"\"4 trailing\\\t  \n    tab\"", "4 trailing\t tab"),
            (b"\"5 trailing\t\n    tab\"", "5 trailing tab"),
            (b"\"6 trailing\t  \n    tab\"", "6 trailing tab"),
            // NP9H: literal tab before an escaped line break is content
            (
                b"\"folded \nto a space,\t\n \nto a line feed, or \t\\\n \\ \tnon-content\"",
                "folded to a space,\nto a line feed, or \t \tnon-content",
            ),
            // 6WPF: flow folding with empty lines
            (b"\"\n  foo \n \n    bar\n\n  baz\n\"", " foo\nbar\nbaz "),
            // 7A4E / PRH3: trailing space folds, leading tab on the
            // continuation line is indentation
            (
                b"\" 1st non-empty\n\n 2nd non-empty \n\t3rd non-empty \"",
                " 1st non-empty\n2nd non-empty 3rd non-empty ",
            ),
            (
                b"' 1st non-empty\n\n 2nd non-empty \n\t3rd non-empty '",
                " 1st non-empty\n2nd non-empty 3rd non-empty ",
            ),
            // NAT4: whitespace-only quoted strings
            (b"'  \n  '", " "),
            (b"\"  \n  \"", " "),
            (b"'\n\n  '", "\n"),
            // Escaped space before a fold is content (yq v4.53.3)
            (b"\"x\\ \ny\"", "x  y"),
            // Mid-line literal whitespace is content (yq v4.53.3)
            (b"\"a\tb\nc\"", "a\tb c"),
            (b"'a \t\nb'", "a b"),
        ];

        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml).unwrap();

            // DOM decoder (as_str)
            match first_doc(index.root(yaml)) {
                YamlValue::String(s) => {
                    assert_eq!(
                        &*s.as_str().unwrap(),
                        *expected,
                        "as_str mismatch for {:?}",
                        core::str::from_utf8(yaml).unwrap()
                    );
                }
                other => panic!("expected string document, got {other:?}"),
            }

            // String twin vs stream twin vs independently escaped expected
            let json = index.root(yaml).to_json_document();
            let mut streamed = String::new();
            index
                .root(yaml)
                .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
                .unwrap();
            let mut expected_json = String::new();
            write_json_string(&mut expected_json, expected);
            assert_eq!(
                json,
                expected_json,
                "to_json mismatch for {:?}",
                core::str::from_utf8(yaml).unwrap()
            );
            assert_eq!(
                streamed,
                expected_json,
                "stream_json mismatch for {:?}",
                core::str::from_utf8(yaml).unwrap()
            );
        }
    }

    /// #4913: go-yaml's scanner reads U+0085, U+2028 and U+2029 as line breaks inside a quoted
    /// scalar and inside a flow collection's plain scalar. U+0085 folds like `\n`; U+2028/U+2029
    /// stay in the value, and the blanks beside either are trimmed as beside any break. The
    /// decoders (`as_str`) and both JSON writers (`to_json_document`, `stream_json_document`)
    /// must agree, the last rows being near-misses that are not breaks. Expected JSON is
    /// mikefarah/yq v4.53.3's `-o=json -I0` for the same text.
    #[test]
    fn test_unicode_line_breaks_fold_as_go_yaml_reads_them_4913() {
        let cases: &[(&str, &str)] = &[
            ("'x\u{85}y'", "\"x y\""),
            ("'x \u{85} y'", "\"x y\""),
            ("'x\u{2028}y'", "\"x\\u2028y\""),
            ("'x \u{2028} y'", "\"x\\u2028y\""),
            ("'x\t\u{2029}\ty'", "\"x\\u2029y\""),
            ("'x\u{85}\u{85}y'", "\"x\\ny\""),
            ("'x\n\u{85}y'", "\"x\\ny\""),
            ("'x\u{85}\ny'", "\"x\\ny\""),
            ("'x\u{2028}\ny'", "\"x\\u2028\\ny\""),
            ("'x\n\u{2028}y'", "\"x\\u2028y\""),
            ("'x\u{2028}\u{2028}y'", "\"x\\u2028\\u2028y\""),
            ("'x\r\u{85}y'", "\"x\\ny\""),
            ("'x\u{2028}\u{2029}y'", "\"x\\u2028\\u2029y\""),
            ("'x \n \u{2028} \n y'", "\"x\\u2028\\ny\""),
            ("'x\u{85}  \u{85}  y'", "\"x\\ny\""),
            ("'x\u{2026}y'", "\"x\u{2026}y\""),
            ("'x\u{e9}y'", "\"x\u{e9}y\""),
            ("'x\u{2027}y'", "\"x\u{2027}y\""),
            ("'x\u{202a}y'", "\"x\u{202a}y\""),
            ("'x\u{c2}y'", "\"x\u{c2}y\""),
            ("'x\u{2013}y'", "\"x\u{2013}y\""),
            ("\"x\u{85}y\"", "\"x y\""),
            ("\"x \u{85} y\"", "\"x y\""),
            ("\"x\u{2028}y\"", "\"x\\u2028y\""),
            ("\"x \u{2028} y\"", "\"x\\u2028y\""),
            ("\"x\t\u{2029}\ty\"", "\"x\\u2029y\""),
            ("\"x\u{85}\u{85}y\"", "\"x\\ny\""),
            ("\"x\n\u{85}y\"", "\"x\\ny\""),
            ("\"x\u{85}\ny\"", "\"x\\ny\""),
            ("\"x\u{2028}\ny\"", "\"x\\u2028\\ny\""),
            ("\"x\n\u{2028}y\"", "\"x\\u2028y\""),
            ("\"x\u{2028}\u{2028}y\"", "\"x\\u2028\\u2028y\""),
            ("\"x\r\u{85}y\"", "\"x\\ny\""),
            ("\"x\u{2028}\u{2029}y\"", "\"x\\u2028\\u2029y\""),
            ("\"x \n \u{2028} \n y\"", "\"x\\u2028\\ny\""),
            ("\"x\u{85}  \u{85}  y\"", "\"x\\ny\""),
            ("\"x\u{2026}y\"", "\"x\u{2026}y\""),
            ("\"x\u{e9}y\"", "\"x\u{e9}y\""),
            ("\"x\u{2027}y\"", "\"x\u{2027}y\""),
            ("\"x\u{202a}y\"", "\"x\u{202a}y\""),
            ("\"x\u{c2}y\"", "\"x\u{c2}y\""),
            ("\"x\u{2013}y\"", "\"x\u{2013}y\""),
            ("[x\u{85}y]", "[\"x y\"]"),
            ("[x \u{85} y]", "[\"x y\"]"),
            ("[x\u{2028}y]", "[\"x\\u2028y\"]"),
            ("[x \u{2028} y]", "[\"x\\u2028y\"]"),
            ("[x\u{85}\u{85}y]", "[\"x\\ny\"]"),
            ("[x\n\u{85}y]", "[\"x\\ny\"]"),
            ("[x\u{85}\ny]", "[\"x\\ny\"]"),
            ("[x\u{2028}\ny]", "[\"x\\u2028\\ny\"]"),
            ("[x\n\u{2028}y]", "[\"x\\u2028y\"]"),
            ("[x\u{2028}\u{2028}y]", "[\"x\\u2028\\u2028y\"]"),
            ("[x\r\u{85}y]", "[\"x\\ny\"]"),
            ("[x\u{2028}\u{2029}y]", "[\"x\\u2028\\u2029y\"]"),
            ("[x \n \u{2028} \n y]", "[\"x\\u2028\\ny\"]"),
            ("[x\u{85}  \u{85}  y]", "[\"x\\ny\"]"),
            ("[x\u{2026}y]", "[\"x\u{2026}y\"]"),
            ("[x\u{e9}y]", "[\"x\u{e9}y\"]"),
            ("[x\u{2027}y]", "[\"x\u{2027}y\"]"),
            ("[x\u{202a}y]", "[\"x\u{202a}y\"]"),
            ("[x\u{c2}y]", "[\"x\u{c2}y\"]"),
            ("[x\u{2013}y]", "[\"x\u{2013}y\"]"),
            // A backslash before any of the three continues the line (yq v4.53.3):
            ("\"x\\\u{85}   y\"", "\"xy\""),
            ("\"x\\\u{2028}   y\"", "\"xy\""),
            ("\"x\\\u{2029}\t y\"", "\"xy\""),
            ("\"x \\\u{85} y\"", "\"x y\""),
            ("\"x\\\u{85}\\\u{2028} y\"", "\"xy\""),
            ("\"x\\\n \\\u{85} y\"", "\"xy\""),
        ];
        assert!(cases.len() > 50, "the table lost rows");

        for (doc, expected_json) in cases {
            let yaml = doc.as_bytes();
            let index = YamlIndex::build(yaml).unwrap();
            let json = index.root(yaml).to_json_document();
            let mut streamed = String::new();
            index
                .root(yaml)
                .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
                .unwrap();
            assert_eq!(&json, expected_json, "to_json mismatch for {doc:?}");
            assert_eq!(&streamed, expected_json, "stream_json mismatch for {doc:?}");

            // A quoted scalar at the root is also read by the DOM decoder.
            if !doc.starts_with('[') {
                match first_doc(index.root(yaml)) {
                    YamlValue::String(s) => {
                        let mut as_json = String::new();
                        write_json_string(&mut as_json, &s.as_str().unwrap());
                        assert_eq!(&as_json, expected_json, "as_str mismatch for {doc:?}");
                    }
                    other => panic!("expected a string document for {doc:?}, got {other:?}"),
                }
            }
        }
    }

    /// #4913: the one-pass gate every scalar reader asks agrees with the three `contains` it
    /// replaced plus a window scan for the three characters, at every length and alignment of a
    /// body built from the bytes that matter (a quote, a backslash, both ASCII breaks, the lead
    /// and continuation bytes of U+0085/U+2028/U+2029, their near-misses, plain text).
    #[test]
    fn test_body_is_verbatim_agrees_with_the_naive_gate_4913() {
        fn naive(bytes: &[u8], special: u8, unicode: bool) -> bool {
            let unicode_break = bytes.windows(2).any(|w| w == [0xC2, 0x85])
                || bytes
                    .windows(3)
                    .any(|w| w[0] == 0xE2 && w[1] == 0x80 && matches!(w[2], 0xA8 | 0xA9));
            if unicode && unicode_break {
                return false;
            }
            !bytes.contains(&special) && !bytes.contains(&b'\n') && !bytes.contains(&b'\r')
        }
        let alphabet: [&[u8]; 14] = [
            b"a",
            b"x",
            b" ",
            b"'",
            b"\\",
            b"\n",
            b"\r",
            b"\xC2\x85",
            b"\xE2\x80\xA8",
            b"\xE2\x80\xA9",
            b"\xE2\x80\xA6",
            b"\xC3\xA9",
            b"\xC2\xA0",
            b"\xE2\x80\xA7",
        ];
        let mut state = 0x4913_u64;
        let mut next = |n: usize| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) as usize) % n
        };
        for case in 0..30_000 {
            let mut body = Vec::new();
            let pieces = next(14);
            for _ in 0..pieces {
                // Mostly plain text, so that a break is the exception, as in a document.
                let piece = if next(4) == 0 {
                    alphabet[next(alphabet.len())]
                } else {
                    alphabet[next(4)]
                };
                body.extend_from_slice(piece);
            }
            for (special, unicode) in [(b'\'', true), (b'\\', true), (b'\\', false), (b'\n', true)]
            {
                assert_eq!(
                    body_is_verbatim(&body, special, unicode),
                    naive(&body, special, unicode),
                    "case {case}: {body:?}, special {special}, unicode {unicode}"
                );
            }
            assert_eq!(single_quoted_is_verbatim(&body), naive(&body, b'\'', true));
            assert_eq!(
                double_quoted_is_verbatim(&body, true),
                naive(&body, b'\\', false)
            );
            assert_eq!(
                double_quoted_is_verbatim(&body, false),
                naive(&body, b'\\', true)
            );
            assert_eq!(plain_is_verbatim(&body), naive(&body, b'\n', true));
        }
    }

    /// Every `ResolvedScalar` shape the two JSON-text writers can disagree
    /// about, paired with source text that exercises each arm's own branch.
    ///
    /// `Float` deliberately includes non-finite values: `resolve_plain`/
    /// `resolve_tagged` never produce one (`parse_float` rejects an
    /// overflowing literal to `Str` upstream), so these only reach the
    /// defensive `None => "null"` arm -- which is exactly the kind of arm a
    /// hand-maintained second copy used to be able to miss.
    const RESOLVED_SCALAR_DRIFT_CASES: &[(ResolvedScalar, &str)] = &[
        (ResolvedScalar::Null, "null"),
        (ResolvedScalar::Null, "~"),
        (ResolvedScalar::Bool(true), "true"),
        (ResolvedScalar::Bool(false), "FALSE"),
        (ResolvedScalar::Int(0), "0"),
        (ResolvedScalar::Int(42), "0x2A"),
        (ResolvedScalar::Int(-1), "-1"),
        (ResolvedScalar::Int(i64::MIN), "-9223372036854775808"),
        (ResolvedScalar::Int(i64::MAX), "9223372036854775807"),
        // Preservable literals: echoed verbatim (#993).
        (ResolvedScalar::Float(1.0), "1.0"),
        (ResolvedScalar::Float(1.5), "1.50"),
        (ResolvedScalar::Float(f64::INFINITY), "1e400"),
        // Normalizable literals: rewritten to a JSON-safe spelling (#954).
        (ResolvedScalar::Float(1.0), "1."),
        (ResolvedScalar::Float(0.5), "+.5"),
        (ResolvedScalar::Float(1.0), "01.0"),
        // Neither: reconstructed, or nulled when JSON has no literal for it.
        (ResolvedScalar::Float(1.0), "not a float literal"),
        (ResolvedScalar::Float(1.0e21), "1.0e21"),
        (ResolvedScalar::Float(f64::INFINITY), ".inf"),
        (ResolvedScalar::Float(f64::NEG_INFINITY), "-.inf"),
        (ResolvedScalar::Float(f64::NAN), ".nan"),
        // Every escape class `stream_json_string`'s convention has to handle
        // (`write_json_body_yq`, which it delegates to, #2663), plus lengths on
        // both sides of the SIMD chunk thresholds.
        (ResolvedScalar::Str, ""),
        (ResolvedScalar::Str, "plain"),
        (ResolvedScalar::Str, "quote \" backslash \\"),
        (ResolvedScalar::Str, "tab \t newline \n return \r"),
        (
            ResolvedScalar::Str,
            "control \u{1} and \u{1f} and del \u{7f}",
        ),
        (
            ResolvedScalar::Str,
            "café ☮ 😁 multibyte past a 32-byte AVX2 chunk",
        ),
        (
            ResolvedScalar::Str,
            "a long ascii run with no escapes at all, comfortably past sixty-four bytes",
        ),
        (
            ResolvedScalar::Str,
            "long enough for the SIMD loop, then \" an escape near the very end",
        ),
    ];

    /// `write_resolved_scalar_as_json` is the `&mut String` face of
    /// `stream_resolved_scalar_as_json`; they must stay byte-identical.
    ///
    /// They used to be two independently hand-maintained `match`es whose
    /// `Str` arms did not even share an implementation -- the buffered one
    /// scanned with SIMD, the streaming one byte-at-a-time (#965). This is
    /// the regression guard for the collapse: if anyone re-splits them, or
    /// adds a `ResolvedScalar` variant to one arm only, this fails.
    #[test]
    fn write_and_stream_resolved_scalar_as_json_agree() {
        for canonicalize in [false, true] {
            for (resolved, str_val) in RESOLVED_SCALAR_DRIFT_CASES {
                let mut buffered = String::new();
                write_resolved_scalar_as_json(&mut buffered, *resolved, str_val, canonicalize);

                let mut streamed = String::new();
                stream_resolved_scalar_as_json(&mut streamed, *resolved, str_val, canonicalize)
                    .expect("writing into a String cannot fail");

                assert_eq!(
                    buffered, streamed,
                    "buffered/streaming drift for {resolved:?} with {str_val:?} \
                     (canonicalize={canonicalize})"
                );
            }
        }
    }

    /// Anchors a few of the drift cases to concrete output, so the test above
    /// cannot pass by both writers becoming wrong in the same way.
    #[test]
    fn resolved_scalar_as_json_pins_the_awkward_arms() {
        let pin = |resolved: ResolvedScalar, str_val: &str, canonicalize: bool| {
            let mut out = String::new();
            write_resolved_scalar_as_json(&mut out, resolved, str_val, canonicalize);
            out
        };

        // i64::MIN is the one integer the hand-rolled digit loop cannot
        // negate, so it has its own branch in `write_i64`.
        assert_eq!(
            pin(ResolvedScalar::Int(i64::MIN), "-9223372036854775808", false),
            "-9223372036854775808"
        );
        assert_eq!(pin(ResolvedScalar::Int(0), "0", false), "0");
        // Hex is emitted from the parsed value, never echoed.
        assert_eq!(pin(ResolvedScalar::Int(42), "0x2A", false), "42");
        // A trailing zero survives (#993); a whole float keeps its `.0` (#169).
        assert_eq!(pin(ResolvedScalar::Float(1.5), "1.50", false), "1.50");
        assert_eq!(
            pin(ResolvedScalar::Float(1.0), "not a float literal", false),
            "1.0"
        );
        // ...but not once the scalar is known to be JSON-sourced (#996).
        assert_eq!(pin(ResolvedScalar::Float(1.5), "1.50", true), "1.5");
        // JSON has no `.inf`/`.nan` literal.
        assert_eq!(pin(ResolvedScalar::Float(f64::NAN), ".nan", false), "null");
        // yq's escape convention: `\u00xx` for C0, DEL left raw (#385).
        assert_eq!(
            pin(ResolvedScalar::Str, "a\u{1}b\u{7f}c", false),
            "\"a\\u0001b\u{7f}c\""
        );
        assert_eq!(
            pin(ResolvedScalar::Str, "q\"b\\t\tn\n", false),
            "\"q\\\"b\\\\t\\tn\\n\""
        );
    }

    /// Values ≥ 16 bytes with multibyte UTF-8, long enough to enter the SIMD
    /// escape scanners (`find_json_escape`), including the 32-byte AVX2 loop.
    const MULTIBYTE_JSON_VALUES: &[&str] = &[
        "love ♥ and peace ☮", // the original #230 repro value
        "café au lait, s'il vous plaît",
        "日本語のテキストはここにあります",
        "emoji 😁 in a string long enough for a full chunk",
    ];

    fn multibyte_yaml() -> Vec<u8> {
        format!(
            "wanted: {}\nlatin: {}\ncjk: {}\nemoji: {}\n",
            MULTIBYTE_JSON_VALUES[0],
            MULTIBYTE_JSON_VALUES[1],
            MULTIBYTE_JSON_VALUES[2],
            MULTIBYTE_JSON_VALUES[3]
        )
        .into_bytes()
    }

    #[test]
    fn test_to_json_multibyte_survives_simd_escape_scan() {
        // Regression test for the x86 signed-compare bug (#150/#230): the
        // AVX2/SSE2 `find_json_escape` kernels misread bytes >= 0x80 as
        // control characters, cutting multibyte UTF-8 mid-character (a panic
        // in callers slicing on the index, or corrupt output). On x86 this
        // drives the fixed kernels through the library `to_json()` /
        // `to_json_document()` path end-to-end.
        let yaml = multibyte_yaml();
        let index = YamlIndex::build(&yaml).unwrap();
        let json = index.root(&yaml).to_json_document();
        for expect in MULTIBYTE_JSON_VALUES {
            assert!(
                json.contains(expect),
                "multibyte content lost: {expect:?} not in {json}"
            );
        }

        // `to_json` (with the document wrapper) takes the same escape path.
        let wrapped = index.root(&yaml).to_json();
        assert!(wrapped.contains(MULTIBYTE_JSON_VALUES[0]), "got {wrapped}");
    }

    #[test]
    fn test_stream_json_multibyte_survives_simd_escape_scan() {
        // Streaming counterpart of the test above (#150/#230).
        let yaml = multibyte_yaml();
        let index = YamlIndex::build(&yaml).unwrap();
        let mut out = String::new();
        index
            .root(&yaml)
            .stream_json_document(&mut out, IndentSpec::COMPACT, false)
            .unwrap();
        for expect in MULTIBYTE_JSON_VALUES {
            assert!(
                out.contains(expect),
                "multibyte content lost: {expect:?} not in {out}"
            );
        }
    }

    #[test]
    fn test_stream_yaml_plain_scalars_verbatim() {
        // #175: source plain scalars must round-trip verbatim through the YAML
        // streaming path — preserving both type (`1`, `true`) and representation
        // (`1.0`, `.5`, `yes`), matching yq. Previously they were re-quoted as
        // strings (`a: "1"`).
        let yaml = b"a: 1\nb: true\nc: hello\nd: 1.0\ne: .5\nf: yes\ng: null\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(
            out,
            "a: 1\nb: true\nc: hello\nd: 1.0\ne: .5\nf: yes\ng: null"
        );
    }

    #[test]
    fn test_stream_yaml_preserves_top_level_flow_container_style() {
        // #707: a node whose source used flow style must render as flow even
        // under the CLI's normal block `indent_spaces` (2), not just when the
        // whole document is forced flow via indent_spaces=0.
        let yaml = b"a: [1, 2, 3]\nb: {c: 1, d: 2}\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "a: [1, 2, 3]\nb: {c: 1, d: 2}");
    }

    #[test]
    fn test_stream_yaml_preserves_flow_sequence_nested_under_block_mapping() {
        // #707: a flow-styled value nested under a block mapping key stays
        // flow and inline, not exploded onto its own indented block lines.
        let yaml = b"top:\n  a: [1, 2, 3]\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "top:\n  a: [1, 2, 3]");
    }

    #[test]
    fn test_stream_yaml_preserves_flow_sequence_item_nested_under_block_sequence() {
        // #707: a flow-styled sequence item nested under a block sequence
        // renders inline after `- `, not as its own nested block sequence.
        let yaml = b"a:\n  - [1, 2]\n  - 3\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "a:\n  - [1, 2]\n  - 3");
    }

    #[test]
    fn test_stream_yaml_preserves_flow_mapping_nested_under_block_mapping() {
        // #707: same as the sequence case above, but for a flow-styled
        // mapping value nested under a block mapping key.
        let yaml = b"a:\n  b: {x: 1, y: 2}\n  c: 3\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "a:\n  b: {x: 1, y: 2}\n  c: 3");
    }

    #[test]
    fn test_stream_yaml_flow_mapping_item_that_owns_a_foot_keeps_a_trailing_comma_5058() {
        // #5058: go-yaml writes `,}` for a non-empty flow mapping that owns a foot comment (yq v4.53.3).
        // An empty one, a flow sequence and an item whose comment heads the next item do not.
        for (yaml, expected) in [
            (
                &b"k:\n  - { a: 1, b: 2 }\n  # c\n"[..],
                "k:\n  - {a: 1, b: 2,}\n  # c",
            ),
            (
                b"k:\n  - { a: 1 } # l\n  # c\n",
                "k:\n  - {a: 1,} # l\n  # c",
            ),
            (b"k:\n  - {}\n  # c\n", "k:\n  - {}\n  # c"),
            (b"k:\n  - [1, 2]\n  # c\n", "k:\n  - [1, 2]\n  # c"),
            (
                b"k:\n  - { a: 1 }\n  # c\n  - 2\n",
                "k:\n  - {a: 1}\n  # c\n  - 2",
            ),
        ] {
            let index = YamlIndex::build(yaml).unwrap();
            let mut out = String::new();
            index
                .root(yaml)
                .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
                .unwrap();
            assert_eq!(out, expected, "{:?}", String::from_utf8_lossy(yaml));
        }
    }

    #[test]
    fn test_stream_yaml_flow_and_block_siblings_are_independent() {
        // #707: per-node style, not a single document-wide switch — one
        // sibling stays flow while the other stays block.
        let yaml = b"a: [1, 2, 3]\nb:\n  x: 1\n  y: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "a: [1, 2, 3]\nb:\n  x: 1\n  y: 2");
    }

    #[test]
    fn test_stream_yaml_flow_in_flow_still_flow() {
        // Regression guard: flow nested inside flow (already-correct
        // pre-#707 behavior) keeps working once nodes can independently
        // opt into flow.
        let yaml = b"a: {b: [1, 2], c: {d: 3}}\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "a: {b: [1, 2], c: {d: 3}}");
    }

    #[test]
    fn test_stream_yaml_empty_flow_and_block_containers_unaffected() {
        // Empty containers are a special-cased early return regardless of
        // style, untouched by the #707 fix.
        let yaml = b"a: []\nb: {}\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "a: []\nb: {}");
    }

    #[test]
    fn test_stream_yaml_sequence_flow_style() {
        // #478: `stream_yaml_sequence` mirrors `stream_yaml_value`'s Sequence
        // flow/block duality, but its only caller (`--slurp`) always maps
        // `-I0` to indent_spaces=2 (yq_runner.rs's documented compact-YAML
        // quirk), so the flow-style (indent_spaces == 0) branch is
        // unreachable from the CLI. Exercise it directly as a library
        // caller would, combining cursors from two independent sources
        // (the reason this function exists over reusing `stream_yaml_value`'s
        // own Sequence arm, which requires one shared `YamlIndex`).
        let bytes_a = b"a: 1\n".to_vec();
        let index_a = YamlIndex::build(&bytes_a).unwrap();
        let bytes_b = b"b: 2\n".to_vec();
        let index_b = YamlIndex::build(&bytes_b).unwrap();

        let cursor_a = index_a.root(&bytes_a).first_child().unwrap();
        let cursor_b = index_b.root(&bytes_b).first_child().unwrap();

        let mut out = String::new();
        stream_yaml_sequence([cursor_a, cursor_b], &mut out, 0, 0, ' ', false).unwrap();
        assert_eq!(out, "[{a: 1}, {b: 2}]");
    }

    #[test]
    fn test_stream_json_sequence_compact_and_pretty_757() {
        // #757: the JSON counterpart of `stream_yaml_sequence` above, added
        // for `map`'s CLI output streaming. Cursors from two independent
        // sources again — the point of a free function over
        // `stream_json_value`'s own Sequence arm, which walks one index's
        // cons-list. Duplicate mapping keys survive, which is what the
        // `OwnedValue`/`IndexMap` path this replaces could not represent.
        let bytes_a = b"a: 1\na: 2\n".to_vec();
        let index_a = YamlIndex::build(&bytes_a).unwrap();
        let bytes_b = b"b: {c: 3}\n".to_vec();
        let index_b = YamlIndex::build(&bytes_b).unwrap();

        let cursor_a = index_a.root(&bytes_a).first_child().unwrap();
        let cursor_b = index_b.root(&bytes_b).first_child().unwrap();

        let mut compact = String::new();
        stream_json_sequence([cursor_a, cursor_b], &mut compact, 0, 0, ' ', false).unwrap();
        assert_eq!(compact, r#"[{"a":1,"a":2},{"b":{"c":3}}]"#);

        let mut pretty = String::new();
        stream_json_sequence([cursor_a, cursor_b], &mut pretty, 0, 2, ' ', false).unwrap();
        assert_eq!(
            pretty,
            "[\n  {\n    \"a\": 1,\n    \"a\": 2\n  },\n  {\n    \"b\": {\n      \"c\": 3\n    }\n  }\n]"
        );
    }

    #[test]
    fn test_stream_json_sequence_empty_757() {
        // The `[]` shortcut, mirroring `stream_yaml_sequence`'s own. Reached
        // by `map(f)` over an empty container, where `drain_atomic` yields no
        // elements at all.
        let bytes = b"a: 1\n".to_vec();
        let index = YamlIndex::build(&bytes).unwrap();
        let empty: [YamlCursor<'_, Vec<u64>>; 0] = [];

        let mut out = String::new();
        stream_json_sequence(empty, &mut out, 0, 2, ' ', false).unwrap();
        assert_eq!(out, "[]");
        // Silence the unused-binding warning while keeping the index alive
        // for the cursor lifetime the signature requires.
        let _ = index.root(&bytes);
    }

    #[test]
    fn test_stream_yaml_sequence_block_style_mixed_container_and_scalar() {
        // Companion to `test_stream_yaml_sequence_flow_style` above: that one
        // covers the flow branch, this covers block style's two element
        // kinds (nested container vs. plain scalar) in the same pass.
        let bytes_a = b"a: 1\n".to_vec();
        let index_a = YamlIndex::build(&bytes_a).unwrap();
        let bytes_b = b"2\n".to_vec();
        let index_b = YamlIndex::build(&bytes_b).unwrap();

        let cursor_a = index_a.root(&bytes_a).first_child().unwrap();
        let cursor_b = index_b.root(&bytes_b).first_child().unwrap();

        let mut out = String::new();
        stream_yaml_sequence([cursor_a, cursor_b], &mut out, 0, 2, ' ', false).unwrap();
        // The mapping element renders in real yq's "compact" form (#785):
        // `- ` shares its line with the mapping's own first (and only)
        // field, rather than a bare `-` deferring the whole mapping to an
        // indented line of its own.
        assert_eq!(out, "- a: 1\n- 2");
    }

    #[test]
    fn test_stream_yaml_multi_document_identity_streams_as_block_sequence() {
        // #746's `sort_keys`/`IndentSpec` threading touched
        // `stream_yaml_document`'s multi-document fallback line even though
        // its logic didn't change; exercise it directly rather than relying
        // on the single-document unwrap every other `stream_yaml_document`
        // test above takes.
        let yaml = b"a: 1\n---\nb: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        // Each mapping element renders in real yq's "compact" form (#785):
        // `- ` shares its line with the mapping's own first field, rather
        // than a bare `-` deferring the whole mapping to an indented line.
        assert_eq!(out, "- a: 1\n- b: 2");
    }

    #[test]
    fn test_stream_yaml_sequence_item_anchor_stays_deferred_785() {
        // An anchor written on the item's own line (`- &x\n  ...`) occupies
        // the compact slot `stream_yaml_value`'s Sequence arm otherwise
        // gives to the value's first field/element, so the mapping stays
        // deferred to its own indented line rather than going compact -
        // matching real yq (verified against v4.53.3). Covers the
        // `cursor.anchor()` branch `stream_yaml_value`'s Sequence arm added
        // for #785.
        let yaml = b"- &x\n  a: 1\n  b: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "- &x\n  a: 1\n  b: 2");
    }

    #[test]
    fn test_stream_yaml_sequence_item_anchor_stays_deferred_slurp_785() {
        // Same as `test_stream_yaml_sequence_item_anchor_stays_deferred_785`,
        // exercised through `stream_yaml_sequence` (the `--slurp` fast
        // path) instead of `stream_yaml_value`'s Sequence arm - covers the
        // equivalent `cursor.anchor()` branch added there for parity.
        let bytes_a = b"&x\n  a: 1\n  b: 2\n".to_vec();
        let index_a = YamlIndex::build(&bytes_a).unwrap();
        let cursor_a = index_a.root(&bytes_a).first_child().unwrap();

        let mut out = String::new();
        stream_yaml_sequence([cursor_a], &mut out, 0, 2, ' ', false).unwrap();
        assert_eq!(out, "- &x\n  a: 1\n  b: 2");
    }

    #[test]
    fn test_stream_yaml_sequence_item_anchor_deferred_value_uses_compact_width_at_non_default_indent_slurp_1484(
    ) {
        // #1484: the `--slurp` counterpart of the
        // `..._1362` test below -- `stream_yaml_sequence`'s own
        // anchor/tag-deferred branch had the identical full-step-instead-
        // of-compact-width bug, invisible at the default `indent_spaces=2`
        // (where `deeper_yaml_indent`'s full step and `compact_yaml_indent`'s
        // fixed 2-column width coincide) but real at any wider setting.
        // Verified against real yq v4.53.3, which puts `a` at column 2 here
        // regardless of `indent_spaces`, not the pre-fix column 4.
        let bytes_a = b"&x\n  a: 1\n  b: 2\n".to_vec();
        let index_a = YamlIndex::build(&bytes_a).unwrap();
        let cursor_a = index_a.root(&bytes_a).first_child().unwrap();

        let mut out = String::new();
        stream_yaml_sequence([cursor_a], &mut out, 0, 4, ' ', false).unwrap();
        assert_eq!(out, "- &x\n  a: 1\n  b: 2");
    }

    #[test]
    fn test_stream_yaml_sequence_item_anchor_deferred_value_uses_compact_width_at_non_default_indent_1362(
    ) {
        // #1362: at a non-default `--indent`, the anchor/tag deferred to its
        // own line (`- &x\n  ...`) must not push its value a full indent
        // step deeper -- it still occupies the `- ` slot, so the value nests
        // exactly as deep as `compact_yaml_indent` puts a non-anchored
        // element (2 columns), never `indent_spaces` columns. Verified
        // against real yq v4.53.3, which puts `a` at column 2 here (this
        // fixture has no outer nesting), not the pre-fix column 4 a bare
        // `deeper_yaml_indent` step produced.
        let yaml = b"- &x\n  a: 1\n  b: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(4), false)
            .unwrap();
        assert_eq!(out, "- &x\n  a: 1\n  b: 2");
    }

    #[test]
    fn test_stream_yaml_sequence_item_dash_alone_mapping_value_not_truncated_835() {
        // #835: a block-sequence item whose value is a non-empty mapping,
        // written as a totally bare `-` on its own line (no anchor/tag,
        // nothing else on that line) followed by the indented mapping on
        // subsequent lines, used to re-serialize as a lone `-` with the
        // mapping silently dropped. `uncons_cursor` deliberately leaves such
        // a cursor pointed at the sequence-item *wrapper* (not the mapping
        // it defers to) for `corpus_stats`'s benefit; `is_yaml_cursor_container`
        // and `stream_yaml_value`'s `Mapping` arm both need
        // `YamlCursor::resolve_bare_seq_item` to see through it. Matches
        // real yq v4.53.3's "compact" re-serialization (#785).
        let yaml = b"-\n  a: 1\n  b: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "- a: 1\n  b: 2");
    }

    #[test]
    fn test_stream_yaml_sequence_item_dash_alone_mapping_value_slurp_835() {
        // Same underlying bug as
        // `test_stream_yaml_sequence_item_dash_alone_mapping_value_not_truncated_835`,
        // exercised through `stream_yaml_sequence` (the `--slurp` fast path):
        // the single slurped "document" here is itself a one-item block
        // sequence whose item is a bare-dash-deferred mapping, so rendering
        // it recurses into `stream_yaml_value`'s Sequence arm - the same
        // `is_yaml_cursor_container`/`resolve_bare_seq_item` path, reached
        // through the other public entry point.
        let bytes_a = b"-\n  a: 1\n  b: 2\n".to_vec();
        let index_a = YamlIndex::build(&bytes_a).unwrap();
        let cursor_a = index_a.root(&bytes_a).first_child().unwrap();

        let mut out = String::new();
        stream_yaml_sequence([cursor_a], &mut out, 0, 2, ' ', false).unwrap();
        assert_eq!(out, "- - a: 1\n    b: 2");
    }

    /// Get the sole item's cursor from a single-document, single-element
    /// top-level block sequence (`uncons_cursor` unresolved, as callers like
    /// `is_yaml_cursor_container`/`stream_yaml_value` see it).
    fn first_seq_item_cursor<'a, W: AsRef<[u64]> + core::fmt::Debug>(
        index: &'a YamlIndex<W>,
        yaml: &'a [u8],
    ) -> YamlCursor<'a, W> {
        let doc_cursor = index.root(yaml).first_child().unwrap();
        let YamlValue::Sequence(seq_elements) = doc_cursor.value() else {
            panic!("document should be a sequence");
        };
        seq_elements.uncons_cursor().unwrap().0
    }

    #[test]
    fn test_is_yaml_cursor_container_needs_a_pre_resolved_cursor_835() {
        // Direct unit coverage of the classification bug (#835) and its
        // performance fix. `is_yaml_cursor_container` deliberately does
        // *not* resolve a bare `-` sequence-item wrapper itself (that
        // regressed the streaming render path when it did - see
        // `is_yaml_cursor_container`'s own doc comment), so it must return
        // `false` for a raw, unresolved wrapper even though the mapping it
        // wraps is non-empty...
        let yaml = b"-\n  a: 1\n  b: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let item_cursor = first_seq_item_cursor(&index, yaml);

        // The wrapper itself never has a TY bit - confirms this test is
        // actually exercising the wrapper case, not a cursor that was
        // already unwrapped by `uncons_cursor`.
        assert!(!item_cursor.is_container());
        assert!(!is_yaml_cursor_container(&item_cursor));

        // ...but correctly classifies as a container once resolved -
        // either explicitly (what `stream_yaml_value`'s callers do at their
        // own top level) or via `uncons_resolved_cursor` (what the
        // `Sequence` arm and the `DocumentElements` trait impl use at the
        // point a sequence item's cursor is extracted).
        let resolved = item_cursor.resolve_bare_seq_item();
        assert!(resolved.is_container());
        assert_ne!(resolved.bp_position(), item_cursor.bp_position());
        assert!(is_yaml_cursor_container(&resolved));

        let YamlValue::Sequence(seq_elements) = index.root(yaml).first_child().unwrap().value()
        else {
            panic!("document should be a sequence");
        };
        let (resolved_via_uncons, _rest) = seq_elements.uncons_resolved_cursor().unwrap();
        assert_eq!(resolved_via_uncons.bp_position(), resolved.bp_position());
        assert!(is_yaml_cursor_container(&resolved_via_uncons));
    }

    #[test]
    fn test_resolve_bare_seq_item_is_noop_for_already_resolved_cursors_835() {
        // `resolve_bare_seq_item` must leave every non-wrapper shape
        // unchanged: a genuine container (compact-form item, already
        // unwrapped by `uncons_cursor`), a plain scalar, and a childless
        // (empty/null) bare-dash item.
        let compact = b"- a: 1\n  b: 2\n";
        let compact_index = YamlIndex::build(compact).unwrap();
        let compact_item = first_seq_item_cursor(&compact_index, compact);
        assert!(compact_item.is_container());
        assert_eq!(
            compact_item.resolve_bare_seq_item().bp_position(),
            compact_item.bp_position()
        );

        let scalar = b"- hello\n";
        let scalar_index = YamlIndex::build(scalar).unwrap();
        let scalar_item = first_seq_item_cursor(&scalar_index, scalar);
        assert!(!scalar_item.is_container());
        assert_eq!(
            scalar_item.resolve_bare_seq_item().bp_position(),
            scalar_item.bp_position()
        );

        let empty = b"-\n";
        let empty_index = YamlIndex::build(empty).unwrap();
        let empty_item = first_seq_item_cursor(&empty_index, empty);
        assert_eq!(
            empty_item.resolve_bare_seq_item().bp_position(),
            empty_item.bp_position()
        );
    }

    #[test]
    fn test_stream_yaml_flow_mapping_sorts_keys_with_nonstring_key() {
        // `-S` with `IndentSpec::COMPACT` (forces flow style regardless of
        // source style, since `indent.width == 0`) and a non-string key,
        // covering `stream_yaml_value`'s flow-style `sort_keys` branch end
        // to end.
        //
        // A plain scalar key like `2` is *not* a non-string key here:
        // `YamlValue` has no `Int`/`Bool` variant at all (see its doc
        // comment) -- every scalar, key or value, resolves to `String`
        // (the `YamlString` sub-variant only distinguishes quote style),
        // and type resolution happens later at render time. An explicit
        // complex key (`? {a: 1}`) is genuinely outside the `String`
        // variant, and `key_string()`'s documented fallback for it is `""`.
        let yaml = b"k: hello\n? {a: 1}\n: v\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::COMPACT, true)
            .unwrap();
        assert_eq!(out, "{\"\": v, k: hello}");
    }

    #[test]
    fn test_stream_yaml_flow_mapping_unsorted_with_nonstring_key() {
        // Same shape as above without `-S`: covers the flow style's
        // unsorted-loop non-string-key branch, which the sorted-loop test
        // above doesn't reach.
        let yaml = b"k: hello\n? {a: 1}\n: v\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::COMPACT, false)
            .unwrap();
        assert_eq!(out, "{k: hello, \"\": v}");
    }

    #[test]
    fn test_stream_yaml_block_mapping_sorted_nested_and_nonstring_key() {
        // `-S` on a block-style mapping with an explicit complex key (see
        // the flow test above for why a plain scalar key doesn't exercise
        // this) that sorts before its string-keyed sibling (`key_string()`'s
        // `""` sorts first) and whose value is itself a nested non-empty
        // mapping: covers the sorted block loop's non-string-key branch and
        // its "nested container gets its own indented line" branch
        // together.
        let yaml = b"k: hello\n? {a: 1}\n:\n  y: 3\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), true)
            .unwrap();
        // #6496: the key is written as the flow mapping it is, as yq writes it.
        assert_eq!(out, "? {a: 1}\n: y: 3\nk: hello");
    }

    #[test]
    fn test_stream_yaml_block_mapping_unsorted_nested_and_nonstring_key() {
        // Same shape as above without `-S`: covers the unsorted block
        // loop's non-string-key and nested-container branches, which the
        // sorted-loop test above doesn't reach (it's a separate code path,
        // not shared, since sorting needs to materialize into a `Vec` first).
        let yaml = b"k: hello\n? {a: 1}\n:\n  y: 3\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        // #6496: the key is written as the flow mapping it is, as yq writes it.
        assert_eq!(out, "k: hello\n? {a: 1}\n: y: 3");
    }

    #[test]
    fn test_stream_yaml_alias_streams_as_yaml() {
        // `test_alias_resolves_wherever_the_anchor_is_in_scope` (below)
        // exercises `stream_json_value`'s `Alias` arm exclusively (its
        // cases assert JSON output, which has no alias syntax and so must
        // resolve); this covers the same input through `stream_yaml_value`'s
        // own `Alias` arm, reached via YAML-formatted output, which instead
        // preserves the alias literally rather than resolving it, matching
        // real yq (issue #712).
        let yaml = b"a: &x 1\nb: *x\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "a: &x 1\nb: *x");
    }

    #[test]
    fn test_stream_json_pretty_sorts_keys_with_quoted_and_nonstring_keys() {
        // `-S -o json` (pretty) on a *navigated* mapping cursor -- reached
        // via `stream_json` (what the M2 fast path calls for `.field`/
        // `.[0]`-style navigation results), not `stream_json_document`
        // (identity's `.` path): that one unwraps a single document through
        // the free function `stream_yaml_value_as_json` instead, never
        // touching `stream_json_value`'s own copy of this sort/key logic.
        //
        // A quoted key ("z") exercises the direct-transcode `Ok(true)` arm;
        // an explicit complex key (`? {a: 1}`) -- `YamlValue` has no
        // `Int`/`Bool` variant, so a plain scalar key like `2` is still
        // `String`, see
        // `test_stream_yaml_flow_mapping_sorts_keys_with_nonstring_key` --
        // exercises the non-string-key branch, together with the sorted
        // loop's indentation.
        let yaml = b"\"z\": 1\n? {a: 1}\n: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let doc_cursor = index.root(yaml).first_child().unwrap();
        let mut out = String::new();
        doc_cursor
            .stream_json(&mut out, IndentSpec::spaces(2), true)
            .unwrap();
        assert_eq!(out, "{\n  \"\": 2,\n  \"z\": 1\n}");
    }

    #[test]
    fn test_stream_json_pretty_unsorted_with_quoted_and_nonstring_keys() {
        // Same shape as above without `-S`: covers `stream_json_value`'s
        // *unsorted* loop indentation, quoted-key, and non-string-key
        // branches, which the sorted-loop test above doesn't reach (it's a
        // separate code path, not shared).
        let yaml = b"\"z\": 1\n? {a: 1}\n: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let doc_cursor = index.root(yaml).first_child().unwrap();
        let mut out = String::new();
        doc_cursor
            .stream_json(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "{\n  \"z\": 1,\n  \"\": 2\n}");
    }

    #[test]
    fn test_stream_json_sequence_of_mappings_sorts_keys_with_quoted_and_nonstring_keys() {
        // A mapping *nested inside a sequence* converts through the
        // free-function `stream_yaml_value_as_json` (not the cursor-method
        // `stream_json_value` the two tests above cover) --
        // `stream_json_value`'s own `Sequence` arm delegates to it per
        // element. Same key-shape coverage goal as those tests, plus a
        // plain unquoted key ("k") that the two tests above don't need: it
        // exercises this path's `Ok(false)`-then-`as_str`-success arm,
        // distinct from the quoted key's direct-transcode `Ok(true)`.
        let yaml = b"- \"z\": 1\n  k: 2\n  ? {a: 1}\n  : 3\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut out, IndentSpec::spaces(2), true)
            .unwrap();
        assert_eq!(
            out,
            "[\n  {\n    \"\": 3,\n    \"k\": 2,\n    \"z\": 1\n  }\n]"
        );
    }

    #[test]
    fn test_stream_json_sequence_of_mappings_unsorted_with_nonstring_key() {
        // Same shape as above without `-S`: covers
        // `stream_yaml_value_as_json`'s *unsorted* loop indentation,
        // plain-key, and non-string-key branches, which the sorted-loop
        // test above doesn't reach (it's a separate code path, not shared).
        let yaml = b"- \"z\": 1\n  k: 2\n  ? {a: 1}\n  : 3\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(
            out,
            "[\n  {\n    \"z\": 1,\n    \"k\": 2,\n    \"\": 3\n  }\n]"
        );
    }

    #[test]
    fn test_stream_yaml_quoted_scalars_stay_quoted() {
        // #175: quoted source scalars are genuine strings and must keep their
        // quoting style so they don't turn into numbers/booleans on re-parse.
        let yaml = b"a: \"1\"\nb: 'true'\nc: \"hello\"\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "a: \"1\"\nb: 'true'\nc: \"hello\"");
    }

    #[test]
    fn test_stream_yaml_block_scalar_style_preserved_regardless_of_content_shape() {
        // Before #836, a block scalar's decoded value fell through to the
        // same smart-quoting path (needs_yaml_quoting / looks_like_yaml_
        // number) as any other decoded string, so a multiline value always
        // came back double-quoted with `\n` escapes and a value that merely
        // *looked* like a keyword/number lost its block style along with
        // it. Now every one of these keeps its source `|`/`>` style - the
        // shapes that used to need smart-quoting (multiline, `true`-
        // looking, number-looking, ...) are exactly why this covers so
        // many at once, not because they still take that path.
        let yaml = b"a: |-\n  hello\n  world\nb: |-\n  plain\nc: |-\n  true\nd: |-\n  123\ne: |-\n  1.5e+3\nf: |-\n  12x\ng: |-\n  1.5.5\nh: |-\n  +\ni: |-\n  +x\nj: |-\n  +5x\nk: >-\n  folded here\nl: |-\n  -foo\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        // Byte-for-byte match against the pinned real yq oracle (v4.53.3).
        assert_eq!(
            out,
            "a: |-\n  hello\n  world\n\
             b: |-\n  plain\n\
             c: |-\n  true\n\
             d: |-\n  123\n\
             e: |-\n  1.5e+3\n\
             f: |-\n  12x\n\
             g: |-\n  1.5.5\n\
             h: |-\n  +\n\
             i: |-\n  +x\n\
             j: |-\n  +5x\n\
             k: >-\n  folded here\n\
             l: |-\n  -foo"
        );
    }

    #[test]
    fn test_stream_yaml_block_scalar_trailing_space_quoted() {
        // A literal block scalar preserves trailing spaces; the decoded value
        // cannot round-trip as a plain scalar and must be double-quoted.
        let yaml = b"t: |-\n  x \n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "t: \"x \"");
    }

    #[test]
    fn test_needs_yaml_quoting_and_looks_like_yaml_number_malformed_shapes() {
        // Drives `needs_yaml_quoting`/`looks_like_yaml_number` directly with
        // the same malformed-number/keyword-looking shapes
        // `test_stream_yaml_block_scalar_style_preserved_regardless_of_
        // content_shape` used to exercise indirectly, before #836 made all
        // of them keep their block style instead of falling through to
        // smart quoting. Without this, a regression in either function
        // (e.g. misclassifying `+5x` as a number, or `1.5.5` as not one)
        // would ship with no test catching it - `needs_yaml_quoting`'s only
        // other caller here is `stream_yaml_nonstring_key`
        // (non-string/complex mapping keys), which no existing test drives
        // with numeric-edge-case content (#836 review).
        assert!(needs_yaml_quoting("true")); // resolves as a bool keyword
        assert!(needs_yaml_quoting("123")); // plain integer
        assert!(needs_yaml_quoting("1.5e+3")); // float with exponent
        assert!(!needs_yaml_quoting("12x")); // not a number: trailing non-digit
        assert!(!needs_yaml_quoting("1.5.5")); // not a number: two dots
        assert!(!needs_yaml_quoting("+x")); // not a number: sign with no digits after
        assert!(!needs_yaml_quoting("+5x")); // not a number: digits then non-digit
        assert!(!needs_yaml_quoting("+")); // `+` alone isn't a number and isn't a leading indicator (only `-` is)
        assert!(needs_yaml_quoting("-foo")); // leading `-` is a sequence indicator
                                             // #4858: a character the emitter will not write raw needs double quotes.
        assert!(needs_yaml_quoting("x\u{7f}y")); // DEL
        assert!(needs_yaml_quoting("x\u{90}y")); // C1 control
        assert!(needs_yaml_quoting("\u{feff}x")); // BOM
        assert!(needs_yaml_quoting("x\u{1F600}")); // astral
        assert!(!needs_yaml_quoting("x\u{e9}y")); // printable non-ASCII

        assert!(looks_like_yaml_number("123"));
        assert!(looks_like_yaml_number("-123"));
        assert!(looks_like_yaml_number("+123"));
        assert!(looks_like_yaml_number("1.5e+3"));
        assert!(looks_like_yaml_number("1.5e-3"));
        assert!(!looks_like_yaml_number(""));
        assert!(!looks_like_yaml_number("12x"));
        assert!(!looks_like_yaml_number("1.5.5"));
        assert!(!looks_like_yaml_number("+"));
        assert!(!looks_like_yaml_number("+x"));
        assert!(!looks_like_yaml_number("+5x"));
    }

    #[test]
    fn test_stream_yaml_block_scalar_explicit_indent_digit_out_of_range_falls_back_to_quoted() {
        // The `succinctly yq` CLI's own `-I` flag caps at 7 (`0..=7`), so
        // `indent_spaces` can never reach double digits through the CLI -
        // but `stream_yaml_document`/`IndentSpec::spaces` are public
        // library API with no such range restriction, and YAML 1.2
        // §8.1.1.1 only allows a single digit (1-9) for an explicit
        // indent indicator. A content line needing the indicator at an
        // indent step the indicator can't represent must fall back to
        // quoting rather than emit an indicator that can't round-trip.
        let yaml = b"a: |2\n    foo\n  bar\nc: after\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(12), false)
            .unwrap();
        assert_eq!(out, "a: \"  foo\\nbar\\n\"\nc: after");
    }

    #[test]
    fn test_stream_yaml_multiline_plain_folds_to_one_line() {
        // A multiline plain scalar decodes with folded spaces; verbatim
        // re-emission on one line preserves the decoded value. Blank lines
        // decode to `\n`, which cannot round-trip as a plain scalar: yq writes
        // it as a literal block in block context (#6737; it was double-quoted).
        let yaml = b"a: one\n  two\nb: one\n\n  two\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "a: one two\nb: |-\n  one\n  two");
    }

    #[test]
    fn test_long_plain_scalar_does_not_swallow_next_line() {
        // Regression for the SSE2 chunk-width bug found by the multibyte tests
        // above (#193): `skip_unquoted_simd` assumed `classify_yaml_chars`
        // scanned 32 bytes whenever 32 remained, but on non-AVX2 x86 the SSE2
        // classifier only scans 16 — so the parser skipped past the newline of
        // any plain scalar whose line ended in bytes 16..31 of the scan window
        // and folded the next mapping entry into the value. Pure ASCII, so the
        // failure is isolated to chunk-width accounting, not UTF-8 handling.
        let yaml = b"a: love and peace forever more x\nb: x\n";
        let index = YamlIndex::build(yaml).unwrap();
        let json = index.root(yaml).to_json_document();
        assert_eq!(json, r#"{"a":"love and peace forever more x","b":"x"}"#);
    }

    #[test]
    fn test_decode_double_quoted_space_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"spaced\\ word\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "spaced word");
    }

    #[test]
    fn test_decode_double_quoted_slash_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"path\\/to\\/file\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "path/to/file");
    }

    #[test]
    fn test_decode_double_quoted_next_line_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"next\\Nline\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "next\u{0085}line");
    }

    #[test]
    fn test_decode_double_quoted_nbsp_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"non\\_break\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "non\u{00A0}break");
    }

    #[test]
    fn test_decode_double_quoted_line_separator_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"line\\Lsep\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "line\u{2028}sep");
    }

    #[test]
    fn test_decode_double_quoted_paragraph_separator_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"para\\Psep\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "para\u{2029}sep");
    }

    #[test]
    fn test_decode_double_quoted_hex_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"hex\\x41char\"", // \x41 = 'A'
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "hexAchar");
    }

    #[test]
    fn test_decode_double_quoted_hex_control_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"ctrl\\x07char\"", // \x07 = bell
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "ctrl\x07char");
    }

    #[test]
    fn test_decode_double_quoted_unicode_4digit_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"euro\\u20ACsign\"", // € = U+20AC
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "euro€sign");
    }

    #[test]
    fn test_decode_double_quoted_unicode_8digit_escape() {
        let s = YamlString::DoubleQuoted {
            text: b"\"emoji\\U0001F600face\"", // 😀 = U+1F600
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "emoji😀face");
    }

    #[test]
    fn test_decode_double_quoted_multiple_escapes() {
        let s = YamlString::DoubleQuoted {
            text: b"\"line1\\nline2\\ttabbed\\\\slash\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "line1\nline2\ttabbed\\slash");
    }

    #[test]
    fn test_decode_double_quoted_escaped_newline_continuation() {
        // Backslash followed by actual newline = line continuation (no space)
        let s = YamlString::DoubleQuoted {
            text: b"\"line one\\\n  line two\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "line oneline two");
    }

    #[test]
    fn test_decode_double_quoted_escaped_crlf_continuation() {
        let s = YamlString::DoubleQuoted {
            text: b"\"line one\\\r\n  line two\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "line oneline two");
    }

    /// #3380: a raw (unescaped) CR/LF byte inside a JSON string value is
    /// literal content, not a YAML line-fold candidate -- confirmed live
    /// against yq v4.53.3, which preserves it losslessly. Without
    /// `json_sourced`, the identical byte sequence in a genuine
    /// double-quoted YAML scalar folds per YAML 7.3 (see
    /// `test_decode_double_quoted_escaped_crlf_continuation` above and
    /// `transcode_double_quoted_to_json`'s own genuine-YAML-fold coverage
    /// for that side).
    #[test]
    fn test_decode_double_quoted_json_sourced_raw_cr_not_folded_3380() {
        let s = YamlString::DoubleQuoted {
            text: b"\"x\ry\"",
            start: 0,
            json_sourced: true,
        };
        assert_eq!(&*s.as_str().unwrap(), "x\ry");
    }

    #[test]
    fn test_decode_double_quoted_json_sourced_raw_lf_not_folded_3380() {
        let s = YamlString::DoubleQuoted {
            text: b"\"x\ny\"",
            start: 0,
            json_sourced: true,
        };
        assert_eq!(&*s.as_str().unwrap(), "x\ny");
    }

    #[test]
    fn test_decode_double_quoted_json_sourced_raw_crlf_not_folded_3380() {
        let s = YamlString::DoubleQuoted {
            text: b"\"x\r\ny\"",
            start: 0,
            json_sourced: true,
        };
        assert_eq!(&*s.as_str().unwrap(), "x\r\ny");
    }

    /// The same raw byte, at the very same fixture, still folds when
    /// `json_sourced` is false -- the flag is what changes the outcome,
    /// not some other difference between these tests.
    #[test]
    fn test_decode_double_quoted_non_json_sourced_raw_cr_still_folds_3380() {
        let s = YamlString::DoubleQuoted {
            text: b"\"x\ry\"",
            start: 0,
            json_sourced: false,
        };
        assert_eq!(&*s.as_str().unwrap(), "x y");
    }

    /// #3589: Go's `encoding/json` (yq's JSON decoder) joins a high surrogate
    /// escape and an *immediately following* low one into one character, and
    /// reads every other surrogate escape as U+FFFD; the text after it decodes
    /// normally. Each expected value is yq v4.53.3's.
    #[test]
    fn test_decode_double_quoted_json_sourced_surrogate_escapes_3589() {
        for (text, expected) in [
            (r#""\ud83d\ude00""#, "😀"),
            (r#""\uD83D\uDE00""#, "😀"),
            (r#""a\ud83d\ude00b""#, "a😀b"),
            (r#""\ud83d\ude00\ud83d\ude01""#, "😀😁"),
            (r#""\ud800\udc00""#, "\u{10000}"),
            (r#""\ud83d""#, "\u{FFFD}"),
            (r#""a\ud83d""#, "a\u{FFFD}"),
            (r#""\ude00""#, "\u{FFFD}"),
            (r#""\ude00\ud83d""#, "\u{FFFD}\u{FFFD}"),
            (r#""\ud83dx""#, "\u{FFFD}x"),
            (r#""\ud83d\u0041""#, "\u{FFFD}A"),
            (r#""\ud83d\n""#, "\u{FFFD}\n"),
            (r#""\ud83d\\ude00""#, "\u{FFFD}\\ude00"),
            (r#""\ud83d\ud83d\ude00""#, "\u{FFFD}😀"),
            (r#""\ud83d\ud83d""#, "\u{FFFD}\u{FFFD}"),
            // A BMP escape next to the surrogate range is unaffected.
            (r#""\ud7ff\ue000""#, "\u{D7FF}\u{E000}"),
        ] {
            let s = YamlString::DoubleQuoted {
                text: text.as_bytes(),
                start: 0,
                json_sourced: true,
            };
            assert_eq!(&*s.as_str().unwrap(), expected, "{text}");
        }
    }

    /// A YAML document has no such escape: go-yaml rejects a surrogate, and so
    /// does this, for a pair and for a lone half alike.
    #[test]
    fn test_decode_double_quoted_non_json_sourced_surrogate_escape_is_an_error_3589() {
        for text in [r#""\ud83d\ude00""#, r#""\ud83d""#, r#""\ude00""#] {
            let s = YamlString::DoubleQuoted {
                text: text.as_bytes(),
                start: 0,
                json_sourced: false,
            };
            assert_eq!(s.as_str(), Err(YamlStringError::InvalidEscape), "{text}");
        }
    }

    /// A second escape that is cut short is the same error a lone malformed
    /// escape is, not a replacement character.
    #[test]
    fn test_decode_double_quoted_json_sourced_truncated_surrogate_pair_is_an_error_3589() {
        for text in [r#""\ud83d\ude""#, r#""\ud83d\u""#, r#""\ud83d\uzzzz""#] {
            let s = YamlString::DoubleQuoted {
                text: text.as_bytes(),
                start: 0,
                json_sourced: true,
            };
            assert_eq!(s.as_str(), Err(YamlStringError::InvalidEscape), "{text}");
        }
    }

    /// The three double-quoted decoders carry one `\u` definition
    /// (`decode_u_escape`), so a surrogate escape means the same in each: the
    /// decoded string, the JSON the transcoder builds and the one the streaming
    /// transcoder writes all agree.
    #[test]
    fn test_json_sourced_surrogate_escapes_agree_across_the_three_decoders_3589() {
        for (text, expected) in [
            (r"\ud83d\ude00", "😀"),
            (r"a\ud83d\ude00b", "a😀b"),
            (r"\ud83d", "\u{FFFD}"),
            (r"\ude00", "\u{FFFD}"),
            (r"\ud83dx", "\u{FFFD}x"),
            (r"\ud83d\ud83d\ude00", "\u{FFFD}😀"),
        ] {
            let bytes = text.as_bytes();
            assert_eq!(
                decode_double_quoted(bytes, true).unwrap(),
                expected,
                "{text}"
            );
            let mut transcoded = String::new();
            transcode_double_quoted_to_json(&mut transcoded, bytes, true).unwrap();
            assert_eq!(transcoded, format!("\"{expected}\""), "{text}");
            let mut streamed = String::new();
            stream_transcode_double_quoted_to_json(&mut streamed, bytes, true).unwrap();
            assert_eq!(streamed, transcoded, "{text}");
        }
    }

    /// The four quoted-scalar transcoders (buffered and streaming, double- and
    /// single-quoted) copy the text between YAML escapes and folds verbatim, and
    /// that copy has to escape U+2028/U+2029 like every other route (#2607,
    /// #2663). A separator raw in the source, beside each feature that forces a
    /// transcode, comes out as `\u2028`/`\u2029` from all four, and `…`/`→`
    /// (which share the separators' lead byte) stay raw.
    #[test]
    fn test_quoted_transcoders_escape_separators_in_copied_text_2663() {
        let ls = "\u{2028}";
        let ps = "\u{2029}";
        for dq in [
            format!("a{ls}b\\n c{ps}d"),
            format!("{ls}\\\" {ps}"),
            format!("x{ls}y\n  z{ps}"),
            format!("\u{2026} \u{2192} {ls}\\t{ps}\u{2026}"),
        ] {
            let bytes = dq.as_bytes();
            let mut buffered = String::new();
            transcode_double_quoted_to_json(&mut buffered, bytes, false).unwrap();
            let mut streamed = String::new();
            stream_transcode_double_quoted_to_json(&mut streamed, bytes, false).unwrap();
            assert_eq!(buffered, streamed, "{dq:?}");
            assert!(!buffered.contains(ls) && !buffered.contains(ps), "{dq:?}");
            assert_eq!(
                buffered.matches("\\u2028").count(),
                dq.matches(ls).count(),
                "{dq:?}"
            );
            assert_eq!(
                buffered.matches("\\u2029").count(),
                dq.matches(ps).count(),
                "{dq:?}"
            );
            assert_eq!(
                buffered.matches('\u{2026}').count(),
                dq.matches('\u{2026}').count(),
                "{dq:?}: near-miss code points stay raw"
            );
        }
        for sq in [
            format!("a{ls}b'' c{ps}d"),
            format!("x{ls}y\n  z{ps}"),
            format!("''{ls}\u{2026}{ps}''"),
        ] {
            let bytes = sq.as_bytes();
            let mut buffered = String::new();
            transcode_single_quoted_to_json(&mut buffered, bytes).unwrap();
            let mut streamed = String::new();
            stream_transcode_single_quoted_to_json(&mut streamed, bytes).unwrap();
            assert_eq!(buffered, streamed, "{sq:?}");
            assert!(!buffered.contains(ls) && !buffered.contains(ps), "{sq:?}");
            assert_eq!(
                buffered.matches("\\u2028").count(),
                sq.matches(ls).count(),
                "{sq:?}"
            );
            assert_eq!(
                buffered.matches("\\u2029").count(),
                sq.matches(ps).count(),
                "{sq:?}"
            );
        }
    }

    /// Trailing whitespace before the raw byte must not be trimmed either
    /// when `json_sourced`: with no fold ahead, there is nothing to trim
    /// it before (#3380's `scan_ws_run` gate).
    #[test]
    fn test_decode_double_quoted_json_sourced_trailing_space_before_raw_cr_kept_3380() {
        let s = YamlString::DoubleQuoted {
            text: b"\"x  \ry\"",
            start: 0,
            json_sourced: true,
        };
        assert_eq!(&*s.as_str().unwrap(), "x  \ry");
    }

    #[test]
    fn test_decode_single_quoted_double_quote() {
        // " in single-quoted is literal (no escaping needed in YAML)
        let s = YamlString::SingleQuoted {
            text: b"'say \"hello\"'",
            start: 0,
        };
        assert_eq!(&*s.as_str().unwrap(), "say \"hello\"");
    }

    #[test]
    fn test_decode_single_quoted_backslash() {
        // \ in single-quoted is literal (not an escape char)
        let s = YamlString::SingleQuoted {
            text: b"'path\\to\\file'",
            start: 0,
        };
        assert_eq!(&*s.as_str().unwrap(), "path\\to\\file");
    }

    // =========================================================================
    // Flow style navigation tests (Phase 2)
    // =========================================================================

    #[test]
    fn test_flow_sequence_navigation() {
        let yaml = b"items: [1, 2, 3]";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // First document should be a mapping with "items" key
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::Sequence(elements)) = fields.find("items") {
                let items: Vec<_> = elements.collect();
                assert_eq!(items.len(), 3);

                // Check first element
                if let YamlValue::String(s) = &items[0] {
                    assert_eq!(&*s.as_str().unwrap(), "1");
                } else {
                    panic!("expected string value for item");
                }
            } else {
                panic!("expected sequence for items");
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_flow_mapping_navigation() {
        let yaml = b"person: {name: Alice, age: 30}";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // First document should be a mapping with "person" key
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::Mapping(person_fields)) = fields.find("person") {
                // Check name
                if let Some(YamlValue::String(s)) = person_fields.find("name") {
                    assert_eq!(&*s.as_str().unwrap(), "Alice");
                } else {
                    panic!("expected name field");
                }

                // Check age
                if let Some(YamlValue::String(s)) = person_fields.find("age") {
                    assert_eq!(&*s.as_str().unwrap(), "30");
                } else {
                    panic!("expected age field");
                }
            } else {
                panic!("expected mapping for person");
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_flow_nested_navigation() {
        let yaml = b"data: {users: [{name: Alice}, {name: Bob}]}";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::Mapping(data_fields)) = fields.find("data") {
                if let Some(YamlValue::Sequence(users)) = data_fields.find("users") {
                    let items: Vec<_> = users.collect();
                    assert_eq!(items.len(), 2, "expected 2 users");

                    // Check first user
                    if let YamlValue::Mapping(user_fields) = &items[0] {
                        if let Some(YamlValue::String(s)) = user_fields.find("name") {
                            assert_eq!(&*s.as_str().unwrap(), "Alice");
                        }
                    }

                    // Check second user
                    if let YamlValue::Mapping(user_fields) = &items[1] {
                        if let Some(YamlValue::String(s)) = user_fields.find("name") {
                            assert_eq!(&*s.as_str().unwrap(), "Bob");
                        }
                    }
                } else {
                    panic!("expected users sequence");
                }
            } else {
                panic!("expected data mapping");
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_flow_empty_sequence_navigation() {
        let yaml = b"items: []";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::Sequence(elements)) = fields.find("items") {
                let items: Vec<_> = elements.collect();
                assert_eq!(items.len(), 0, "expected empty sequence");
            } else {
                panic!("expected sequence for items");
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_flow_empty_mapping_navigation() {
        let yaml = b"data: {}";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::Mapping(data_fields)) = fields.find("data") {
                assert!(data_fields.is_empty(), "expected empty mapping");
            } else {
                panic!("expected mapping for data");
            }
        } else {
            panic!("expected mapping");
        }
    }

    // =========================================================================
    // Block scalar navigation tests (Phase 3)
    // =========================================================================

    #[test]
    fn test_block_literal_navigation() {
        let yaml = b"text: |\n  Line 1\n  Line 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::String(s)) = fields.find("text") {
                // Block literal preserves every line break verbatim
                assert_eq!(&*s.as_str().unwrap(), "Line 1\nLine 2\n");
            } else {
                panic!("expected string for text");
            }
        } else {
            panic!("expected mapping");
        }
    }

    /// #4959: clip chomping keeps one final break only if the text has one, so a literal block
    /// that ends the input without it decodes without it (as the folded scalar does), whatever
    /// the indentation, a CRLF body or a blank line inside.
    #[test]
    fn test_block_literal_clip_adds_no_break_at_eof_4959() {
        for (yaml, expected) in [
            ("a: |\n  x\n  y", "x\ny"),
            ("a: |\n  x\n  y\n", "x\ny\n"),
            ("a: |\n  x\n  y\n\n", "x\ny\n"),
            ("a: |\n  x\n\n  y", "x\n\ny"),
            ("a: |\n  x\r\n  y", "x\ny"),
            ("a: |2\n    x\n    y", "  x\n  y"),
            ("a: |\n x", "x"),
            ("a: |-\n  x\n  y", "x\ny"),
            ("a: |+\n  x\n  y", "x\ny"),
            ("a: |+\n  x\n  y\n\n", "x\ny\n\n"),
        ] {
            let index = YamlIndex::build(yaml.as_bytes()).unwrap();
            let root = index.root(yaml.as_bytes());
            let YamlValue::Mapping(fields) = first_doc(root) else {
                panic!("{yaml:?}: expected mapping");
            };
            let Some(YamlValue::String(s)) = fields.find("a") else {
                panic!("{yaml:?}: expected string");
            };
            assert_eq!(&*s.as_str().unwrap(), expected, "{yaml:?}");
        }
    }

    #[test]
    fn test_block_folded_navigation() {
        let yaml = b"text: >\n  First part\n  second part\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::String(s)) = fields.find("text") {
                // Block folded folds the break between two ordinary lines to a space
                assert_eq!(&*s.as_str().unwrap(), "First part second part\n");
            } else {
                panic!("expected string for text");
            }
        } else {
            panic!("expected mapping");
        }
    }

    /// Folded block scalar line folding, YAML 1.2 §8.1.3.
    ///
    /// Every expectation below is the output of mikefarah/yq v4.53.3 on the
    /// same input, not a transcription of the spec — the two disagreed on
    /// nothing here, but yq is what `succinctly yq` claims to be a drop-in
    /// replacement for.
    ///
    /// Regression coverage for two defects that shipped together:
    ///
    /// * #329 — a blank line produced N+1 newlines where the spec and yq give
    ///   N, because the folded break *and* the blank line both emitted one.
    /// * `>+` dropped `b-chomped-last` entirely, so `>+` over `a\n` yielded
    ///   `"a"` instead of `"a\n"`.
    ///
    /// Every input here ends in a line break. The shapes that do not are in
    /// [`test_block_folded_unterminated_final_line`] — a distinction the first
    /// round of this fix got wrong precisely because nothing covered it.
    #[test]
    fn test_block_folded_line_folding() {
        // (input, expected) — `fold` is the only key in each document
        assert_folded(&[
            // No blank lines: the break folds to a space
            (b"fold: >\n  a\n  b\n", "a b\n"),
            (b"fold: >\n  a\n", "a\n"),
            // N blank lines between ordinary lines give N newlines, not N+1 (#329)
            (b"fold: >\n  a\n\n  b\n", "a\nb\n"),
            (b"fold: >\n  a\n\n\n  b\n", "a\n\nb\n"),
            (b"fold: >\n  a\n\n\n\n  b\n", "a\n\n\nb\n"),
            // A whitespace-only line is a blank line
            (b"fold: >\n  a\n  \n  b\n", "a\nb\n"),
            // Blank lines before the first content line: one newline each
            (b"fold: >\n\n  a\n", "\na\n"),
            (b"fold: >\n\n\n  a\n", "\n\na\n"),
            // A more-indented line suppresses folding on both of its breaks,
            // and that break survives *in addition to* any blank lines
            (b"fold: >\n  a\n   x\n  b\n", "a\n x\nb\n"),
            (b"fold: >\n  a\n\n   x\n", "a\n\n x\n"),
            (b"fold: >\n  a\n   x\n\n  b\n", "a\n x\n\nb\n"),
            (b"fold: >\n  a\n\n   x\n  b\n", "a\n\n x\nb\n"),
            (b"fold: >\n  a\n\n   x\n\n  b\n", "a\n\n x\n\nb\n"),
            // Chomping: strip drops the tail, clip keeps one newline, ...
            (b"fold: >-\n  a\n", "a"),
            (b"fold: >-\n  a\n\n  b\n", "a\nb"),
            (b"fold: >\n  a\n\n\n", "a\n"),
            // ... and keep preserves the final break plus every trailing blank
            (b"fold: >+\n  a\n", "a\n"),
            (b"fold: >+\n  a\n\n  b\n", "a\nb\n"),
            (b"fold: >+\n  a\n\n\n", "a\n\n\n"),
            (b"fold: >+\n  a\n   x\n\n\n", "a\n x\n\n\n"),
            // Explicit indentation indicator takes the same path
            (b"fold: >2\n  a\n\n  b\n", "a\nb\n"),
            // CRLF input folds identically
            (b"fold: >\r\n  a\r\n\r\n  b\r\n", "a\nb\n"),
            (b"fold: >\r\n  a\r\n\r\n\r\n  b\r\n", "a\n\nb\n"),
        ]);
    }

    /// A folded block whose last line runs to EOF with no line break after it.
    ///
    /// There is no `b-chomped-last` to keep in that case, so *no* chomping
    /// indicator produces a trailing newline the text never had — `>`, `>-` and
    /// `>+` over an unterminated `a` are all `"a"`. Every expectation is
    /// mikefarah/yq v4.53.3's output on the same bytes.
    ///
    /// This shape is easy to miss because it cannot be written into a fixture
    /// file that a well-behaved editor will leave alone, and every input in
    /// [`test_block_folded_line_folding`] ends in a break. The first cut of the
    /// #329 fix emitted `b-chomped-last` unconditionally and so regressed all
    /// of `>+` here while fixing the terminated cases.
    #[test]
    fn test_block_folded_unterminated_final_line() {
        assert_folded(&[
            // Clip: the folding rules are unchanged, only the tail differs
            (b"fold: >\n  a", "a"),
            (b"fold: >\n  a\n  b", "a b"),
            (b"fold: >\n  a\n\n  b", "a\nb"),
            (b"fold: >\n  a\n\n\n  b", "a\n\nb"),
            (b"fold: >\n  a\n   x", "a\n x"),
            (b"fold: >\n  a\n\n   x", "a\n\n x"),
            // Strip has nothing extra to strip
            (b"fold: >-\n  a", "a"),
            (b"fold: >-\n  a\n\n  b", "a\nb"),
            // Keep has nothing to keep — the case the guard on the tail exists for
            (b"fold: >+\n  a", "a"),
            (b"fold: >+\n  a\n\n  b", "a\nb"),
            (b"fold: >+\n  a\n   x", "a\n x"),
            // Explicit indentation indicator takes the same path
            (b"fold: >2+\n  a", "a"),
            (b"fold: >2\n  a\n\n  b", "a\nb"),
            // Trailing whitespace running to EOF is not a blank *line*: it has
            // no break, so it contributes nothing
            (b"fold: >+\n  a\n  ", "a\n"),
            (b"fold: >+\n  a\n\n  ", "a\n\n"),
            // A lone CR does terminate the line, so `b-chomped-last` survives
            (b"fold: >+\n  a\r", "a\n"),
            (b"fold: >\r\n  a\r\n\r\n  b", "a\nb"),
        ]);
    }

    /// #6393: a line of spaces wider than the indent has the extra spaces as its text, so it is a
    /// content line (a more-indented one under `>`), at the end of the scalar and in front of the
    /// first content line; a line no wider than the indent is blank. Expected values are
    /// mikefarah/yq v4.53.3.
    #[test]
    fn test_block_folded_wide_whitespace_line_is_content_6393() {
        assert_folded(&[
            (b"fold: >\n  a\n    \nb: 1\n", "a\n  \n"),
            (b"fold: >\n  a\n   \nb: 1\n", "a\n \n"),
            (b"fold: >\n  a\n  \nb: 1\n", "a\n"),
            (b"fold: >-\n  a\n    \nb: 1\n", "a\n  "),
            (b"fold: >+\n  a\n    \n\nb: 1\n", "a\n  \n\n"),
            (b"fold: >\n  a\n    \n  b\n", "a\n  \nb\n"),
            (b"fold: >\n  a\n\n    \n  b\n", "a\n\n  \nb\n"),
            (b"fold: >2\n    \nb: 1\n", "  \n"),
            (b"fold: >2\n   \n  x\nb: 1\n", " \nx\n"),
        ]);
    }

    /// #6393, literal side: the same line is kept as written, and `|+` already did.
    #[test]
    fn test_block_literal_wide_whitespace_line_is_content_6393() {
        for (yaml, expected) in [
            (&b"lit: |\n  a\n    \nb: 1\n"[..], "a\n  \n"),
            (b"lit: |\n  a\n   \nb: 1\n", "a\n \n"),
            (b"lit: |\n  a\n  \nb: 1\n", "a\n"),
            (b"lit: |-\n  a\n    \nb: 1\n", "a\n  "),
            (b"lit: |+\n  a\n    \n\nb: 1\n", "a\n  \n\n"),
            (b"lit: |\n  a\n    \n    \nb: 1\n", "a\n  \n  \n"),
            (b"lit: |3\n    \nb: 1\n", " \n"),
            (b"lit: |\n     \n  # c\nb: 1\n", ""),
        ] {
            let index = YamlIndex::build(yaml).unwrap();
            let root = index.root(yaml);
            let YamlValue::Mapping(fields) = first_doc(root) else {
                panic!("expected mapping for {:?}", String::from_utf8_lossy(yaml));
            };
            let Some(YamlValue::String(s)) = fields.find("lit") else {
                panic!("expected string for {:?}", String::from_utf8_lossy(yaml));
            };
            assert_eq!(
                &*s.as_str().unwrap(),
                expected,
                "{:?}",
                String::from_utf8_lossy(yaml)
            );
        }
    }

    /// Issue #344, folded side: with no content lines at all, keep chomping has
    /// only the block's own empty lines to keep. The break that ended the
    /// indicator line is the header's, not the scalar's, so a block with no
    /// empty lines is `""` and not `"\n"`.
    ///
    /// [`test_block_folded_unterminated_final_line`] already pins the same
    /// "a run of spaces to EOF is not a line" rule for blocks that *do* have
    /// content; these are the shapes where it is all the block consists of.
    /// Expected values are mikefarah/yq v4.53.3.
    #[test]
    fn test_block_folded_content_less_keep() {
        assert_folded(&[
            (b"fold: >+", ""),
            (b"fold: >+\n", ""),
            // Explicit indentation indicator bypasses the empty-block branch
            (b"fold: >2+\n", ""),
            // A sibling key or a comment line ends the block just as EOF does
            (b"fold: >+\nother: 1\n", ""),
            (b"fold: >+\n# comment\n", ""),
            // No break, so no `l-empty` — still ""
            (b"fold: >+\n   ", ""),
            // Boundary: a real empty line is worth one `\n`, its indentation
            // stripped
            (b"fold: >+\n\n", "\n"),
            (b"fold: >+\n   \n", "\n"),
            (b"fold: >+\n\n\n", "\n\n"),
        ]);
    }

    /// Decode the sole `fold` key of each document and compare against the
    /// pinned-yq expectation, so a new folding case is one line rather than a
    /// copied loop.
    fn assert_folded(cases: &[(&[u8], &str)]) {
        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml).unwrap();
            let root = index.root(yaml);
            let YamlValue::Mapping(fields) = first_doc(root) else {
                panic!("expected mapping for {:?}", String::from_utf8_lossy(yaml));
            };
            let Some(YamlValue::String(s)) = fields.find("fold") else {
                panic!("expected string for {:?}", String::from_utf8_lossy(yaml));
            };
            assert_eq!(
                &*s.as_str().unwrap(),
                *expected,
                "folding {:?}",
                String::from_utf8_lossy(yaml)
            );
        }
    }

    /// #6369: the go-yaml reading of a block scalar (`decode_block_unicode`) is the one the byte
    /// decoders give wherever the text holds no NEL, LS or PS: every line-break spelling, blank
    /// lines inside and trailing, lines past the indent, and a tab, under all three chomping
    /// modes and both styles. The reading is only taken for a scalar that holds one of the three,
    /// so this is what keeps the two from drifting apart on the text they share.
    #[test]
    fn the_go_yaml_reading_agrees_with_the_byte_decoders_without_a_unicode_break_6369() {
        let pieces: [&str; 9] = ["x", " y", "  z", "\n", "\r\n", "\r", "\t", "  ", "# c"];
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut checked = 0;
        for _ in 0..6000 {
            let mut body = String::from("  first\n");
            for _ in 0..(next() % 9) {
                body.push_str(pieces[(next() % pieces.len() as u64) as usize]);
            }
            for (header, folded) in [("|", false), (">", true)] {
                for (suffix, chomping) in [
                    ("", ChompingIndicator::Clip),
                    ("-", ChompingIndicator::Strip),
                    ("+", ChompingIndicator::Keep),
                ] {
                    let text = format!("a: {header}{suffix}\n{body}");
                    let bytes = text.as_bytes();
                    let (start, _) =
                        YamlString::find_block_content_range(bytes, 3, chomping, None, false);
                    let Some(indent) = YamlString::block_content_indent(bytes, 3, start, None)
                    else {
                        continue;
                    };
                    let want = if folded {
                        decode_block_folded(bytes, 3, chomping, None, false)
                    } else {
                        decode_block_literal(bytes, 3, chomping, None, false)
                    };
                    let got = decode_block_unicode(bytes, start, indent, chomping, folded);
                    if let (Ok(want), Ok(got)) = (&want, &got) {
                        assert_eq!(want.as_ref(), got.as_str(), "{text:?}");
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 5000, "only {checked} agreeing cases");
    }

    /// #6820: a block scalar whose header line ends at NEL, LS or PS is listed in the index, like one
    /// that holds the break in its body (#6369), and a header that ends at `\n` or `\r` is not, so a
    /// document without the three pays nothing. The header's `|` is at offset 3 in every text below.
    #[test]
    fn a_header_that_ends_at_a_unicode_break_lists_the_scalar_6820() {
        for (text, listed) in [
            ("a: |\n  x\n", false),
            ("a: |\r\n  x\n", false),
            ("a: | # c\n  x\n", false),
            ("a: |  \n  x\n", false),
            ("a: |\u{85}  x\n", true),
            ("a: |\u{2028}  x\n", true),
            ("a: |\u{2029}  x\n", true),
            ("a: | \u{85}  x\n", true),
            ("a: | # c\u{2028}  x\n", true),
            ("a: |-\u{85}  x\n", true),
            // The em dash shares LS's lead bytes, and a no-break space NEL's: neither is a break.
            ("a: | # \u{2014}\n  x\n", false),
            ("a: | # \u{a0}\n  x\n", false),
        ] {
            let index = YamlIndex::build(text.as_bytes()).unwrap();
            assert_eq!(
                index.block_scalar_holds_unicode_break(3),
                listed,
                "{text:?}"
            );
        }
    }

    /// The folded decoder is reached through three different call paths; a fix
    /// in one must not leave the others behind. Asserts the JSON each produces
    /// for the #329 repro, terminated and unterminated.
    #[test]
    fn test_block_folded_blank_line_agrees_across_paths() {
        // (input, JSON both paths must produce) — pinned-yq output
        let cases: &[(&[u8], &str)] = &[
            (b"fold: >\n  a\n\n  b\n", r#"{"fold":"a\nb\n"}"#),
            // No final break: no `b-chomped-last`, even under keep chomping
            (b"fold: >+\n  a\n\n  b", r#"{"fold":"a\nb"}"#),
        ];

        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml).unwrap();
            let root = index.root(yaml);

            // DOM path (`to_json`) and streaming path (`stream_json`, P9)
            assert_eq!(
                root.to_json_document(),
                *expected,
                "DOM path for {:?}",
                String::from_utf8_lossy(yaml)
            );

            let mut streamed = String::new();
            root.stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
                .unwrap();
            assert_eq!(
                streamed,
                *expected,
                "streaming path for {:?}",
                String::from_utf8_lossy(yaml)
            );
        }
    }

    #[test]
    fn test_block_scalar_in_sequence() {
        // First test a simple sequence without block scalars to establish baseline
        let yaml_simple = b"- item1\n- item2\n";
        let index_simple = YamlIndex::build(yaml_simple).unwrap();
        let root_simple = index_simple.root(yaml_simple);

        if let YamlValue::Sequence(elements) = first_doc(root_simple) {
            let items: Vec<_> = elements.collect();
            assert_eq!(items.len(), 2, "simple: expected 2 items");
            // Check these work
            if let YamlValue::String(s) = &items[0] {
                assert_eq!(&*s.as_str().unwrap(), "item1");
            } else {
                panic!("simple: expected string for item1, got: {:?}", items[0]);
            }
        } else {
            panic!("simple: expected sequence");
        }

        // Now test with block scalar
        let yaml = b"- |\n  item\n- value\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(elements) = first_doc(root) {
            let items: Vec<_> = elements.collect();
            assert_eq!(items.len(), 2, "expected 2 items, got items: {items:?}");

            // First item is block literal
            if let YamlValue::String(s) = &items[0] {
                let decoded = s.as_str().unwrap();
                assert!(
                    decoded.contains("item"),
                    "first item should contain 'item', got: {decoded:?}"
                );
            } else {
                panic!("expected string for first item, got: {:?}", items[0]);
            }

            // Second item is regular value
            if let YamlValue::String(s) = &items[1] {
                assert_eq!(&*s.as_str().unwrap(), "value");
            } else {
                panic!("expected string for second item");
            }
        } else {
            panic!("expected sequence, got: {:?}", first_doc(root));
        }
    }

    // =========================================================================
    // Anchor and alias navigation tests (Phase 4)
    // =========================================================================

    #[test]
    fn test_anchor_and_alias_basic() {
        // Basic anchor and alias
        let yaml = b"anchor: &name value\nalias: *name";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Get the first document cursor
        let doc_cursor = root.first_child().expect("expected document");

        if let YamlValue::Mapping(fields) = doc_cursor.value() {
            // Check anchor value
            if let Some(YamlValue::String(s)) = fields.find("anchor") {
                assert_eq!(&*s.as_str().unwrap(), "value");
            } else {
                panic!("expected string for anchor");
            }

            // Check alias
            let fields = YamlFields::from_mapping_cursor(doc_cursor);
            if let Some((_field, _rest)) = fields.uncons() {
                // Skip first field (anchor)
                let fields = _rest;
                if let Some((field, _)) = fields.uncons() {
                    // Second field is alias
                    if let YamlValue::Alias {
                        anchor_name,
                        target,
                    } = field.value()
                    {
                        assert_eq!(anchor_name, "name");
                        // Target should resolve to the anchored value
                        assert!(target.is_some(), "alias should resolve to target");
                        if let Some(target_cursor) = target {
                            if let YamlValue::String(s) = target_cursor.value() {
                                assert_eq!(&*s.as_str().unwrap(), "value");
                            } else {
                                panic!("expected string for resolved alias");
                            }
                        }
                    } else {
                        panic!("expected alias for second field value");
                    }
                }
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_anchor_on_flow_mapping() {
        // Use flow style mapping since block style nested mappings have a separate issue
        let yaml = b"defaults: &defaults {key: value}\nother: *defaults";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Get the first document cursor
        let doc_cursor = root.first_child().expect("expected document");

        if let YamlValue::Mapping(fields) = doc_cursor.value() {
            // Check defaults mapping (flow style)
            if let Some(YamlValue::Mapping(default_fields)) = fields.find("defaults") {
                if let Some(YamlValue::String(s)) = default_fields.find("key") {
                    assert_eq!(&*s.as_str().unwrap(), "value");
                } else {
                    panic!("expected key in defaults");
                }
            } else {
                panic!("expected mapping for defaults");
            }

            // Check other (alias)
            let fields = YamlFields::from_mapping_cursor(doc_cursor);
            for field in fields {
                if let YamlValue::String(key) = field.key() {
                    if key.as_str().unwrap() == "other" {
                        if let YamlValue::Alias {
                            anchor_name,
                            target,
                        } = field.value()
                        {
                            assert_eq!(anchor_name, "defaults");
                            assert!(target.is_some());
                        } else {
                            panic!("expected alias for 'other'");
                        }
                        return;
                    }
                }
            }
            panic!("did not find 'other' field");
        }
        panic!("expected mapping");
    }

    #[test]
    fn test_anchor_in_flow_sequence() {
        let yaml = b"items: [&first one, &second two, *first]";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::Sequence(elements)) = fields.find("items") {
                let items: Vec<_> = elements.collect();
                assert_eq!(items.len(), 3, "expected 3 items");

                // First item has anchor
                if let YamlValue::String(s) = &items[0] {
                    assert_eq!(&*s.as_str().unwrap(), "one");
                } else {
                    panic!("expected string for first item");
                }

                // Second item has anchor
                if let YamlValue::String(s) = &items[1] {
                    assert_eq!(&*s.as_str().unwrap(), "two");
                } else {
                    panic!("expected string for second item");
                }

                // Third item is alias
                if let YamlValue::Alias {
                    anchor_name,
                    target,
                } = &items[2]
                {
                    assert_eq!(*anchor_name, "first");
                    assert!(target.is_some());
                } else {
                    panic!("expected alias for third item, got: {:?}", items[2]);
                }
            } else {
                panic!("expected sequence for items");
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_anchor_in_flow_mapping() {
        let yaml = b"data: {name: &n Alice, greeting: *n}";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Get the first document cursor
        let doc_cursor = root.first_child().expect("expected document");

        if let YamlValue::Mapping(fields) = doc_cursor.value() {
            if let Some(YamlValue::Mapping(data_fields)) = fields.find("data") {
                // Check name (has anchor)
                if let Some(YamlValue::String(s)) = data_fields.find("name") {
                    assert_eq!(&*s.as_str().unwrap(), "Alice");
                } else {
                    panic!("expected string for name");
                }

                // Check greeting (alias)
                // Navigate: doc_cursor -> first_child (data key) -> next_sibling (data value)
                let data_fields = YamlFields::from_mapping_cursor(
                    doc_cursor.first_child().unwrap().next_sibling().unwrap(),
                );
                for field in data_fields {
                    if let YamlValue::String(key) = field.key() {
                        if key.as_str().unwrap() == "greeting" {
                            if let YamlValue::Alias {
                                anchor_name,
                                target,
                            } = field.value()
                            {
                                assert_eq!(anchor_name, "n");
                                assert!(target.is_some());
                                return;
                            }
                            panic!("expected alias for greeting");
                        }
                    }
                }
                panic!("did not find greeting field");
            }
            panic!("expected mapping for data");
        }
        panic!("expected mapping");
    }

    #[test]
    fn test_inline_anchor_in_sequence() {
        let yaml = b"- &item value\n- *item";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(elements) = first_doc(root) {
            let items: Vec<_> = elements.collect();
            assert_eq!(items.len(), 2, "expected 2 items");

            // First item has anchor
            if let YamlValue::String(s) = &items[0] {
                assert_eq!(&*s.as_str().unwrap(), "value");
            } else {
                panic!("expected string for first item");
            }

            // Second item is alias
            if let YamlValue::Alias {
                anchor_name,
                target,
            } = &items[1]
            {
                assert_eq!(*anchor_name, "item");
                assert!(target.is_some());
            } else {
                panic!("expected alias for second item");
            }
        } else {
            panic!("expected sequence");
        }
    }

    /// Issue #328: an anchor on a block sequence item binds to the item's
    /// value, whatever its kind. Before the fix, `- &m` followed by an indented
    /// collection was read as a multi-line plain scalar (yielding `["k"]` with
    /// the rest of the mapping leaking out as a sibling), and `- &m {...}` had
    /// its anchor swallowed into the key text so the alias resolved to nothing.
    ///
    /// Every expectation here is the output of mikefarah/yq v4.53.3, the same
    /// oracle `tests/data/yq-golden/cases/anchored_seq_item_*` is captured from.
    /// Note `- &a k: v` anchors the *key*, not the mapping — that is yq's
    /// behaviour and matches how `parse_mapping_entry` treats `&a k: v`.
    #[test]
    fn test_anchored_sequence_item_with_collection_value() {
        let cases: &[(&[u8], &str)] = &[
            // Block mapping on the following lines - the headline #328 repro
            (
                b"list:\n  - &m\n    k: v\n  - *m\n",
                "{\"list\":[{\"k\":\"v\"},{\"k\":\"v\"}]}",
            ),
            // Block sequence on the following lines
            (
                b"items:\n  - &m\n    - a\n    - b\n  - *m\n",
                "{\"items\":[[\"a\",\"b\"],[\"a\",\"b\"]]}",
            ),
            // Flow mapping on the same line - the second #328 repro
            (
                b"items:\n  - &first {id: 1}\n  - *first\n",
                "{\"items\":[{\"id\":1},{\"id\":1}]}",
            ),
            // Flow sequence on the same line
            (
                b"items:\n  - &m [1, 2]\n  - *m\n",
                "{\"items\":[[1,2],[1,2]]}",
            ),
            // Compact mapping entry: the anchor binds to the key
            (
                b"items:\n  - &a k: v\n  - *a\n",
                "{\"items\":[{\"k\":\"v\"},\"k\"]}",
            ),
            // A trailing comment containing `: ` must not read as a mapping entry
            (
                b"list:\n  - &m # note: here\n    k: v\n  - *m\n",
                "{\"list\":[{\"k\":\"v\"},{\"k\":\"v\"}]}",
            ),
            // Blank line between the anchor and its value
            (
                b"list:\n  - &m\n\n    k: v\n  - *m\n",
                "{\"list\":[{\"k\":\"v\"},{\"k\":\"v\"}]}",
            ),
            // Value at exactly indent + 1, the boundary of "is this a child?"
            (b"- &m\n k: v\n- *m\n", "[{\"k\":\"v\"},{\"k\":\"v\"}]"),
            // Null value: the anchor still needs an explicit node to point at
            (b"items:\n  - &m\n  - *m\n", "{\"items\":[null,null]}"),
            // Null value at EOF
            (b"items:\n  - &m\n", "{\"items\":[null]}"),
            // A deeper comment line is not a value
            (b"items:\n  - &m\n    # c\n", "{\"items\":[null]}"),
            // A column-0 comment does not end the item
            (
                b"list:\n  - &m\n# c\n    k: v\n  - *m\n",
                "{\"list\":[{\"k\":\"v\"},{\"k\":\"v\"}]}",
            ),
            // Already worked before the fix - guard against regression
            (
                b"items:\n  - &s val\n  - *s\n",
                "{\"items\":[\"val\",\"val\"]}",
            ),
            (
                b"items:\n  - &m |\n    line\n  - *m\n",
                "{\"items\":[\"line\\n\",\"line\\n\"]}",
            ),
            // Sequence as an explicit-key value routes through the same parser
            (b"? k\n: - &m\n    a: 1\n", "{\"k\":[{\"a\":1}]}"),
        ];

        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml).unwrap();
            let json = index.root(yaml).to_json_document();
            let mut streamed = String::new();
            index
                .root(yaml)
                .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
                .unwrap();
            let input = core::str::from_utf8(yaml).unwrap();
            assert_eq!(json, *expected, "to_json mismatch for {input:?}");
            assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
        }
    }

    /// Issue #328: an anchored sequence item exposes the kind of the collection
    /// it names, and the alias resolves to that same collection rather than to
    /// a stray scalar.
    #[test]
    fn test_anchored_sequence_item_alias_resolves_to_collection() {
        let yaml = b"list:\n  - &m\n    k: v\n  - *m\n";
        let index = YamlIndex::build(yaml).unwrap();

        let items: Vec<_> = match first_doc(index.root(yaml)) {
            YamlValue::Mapping(fields) => {
                let field = fields.into_iter().next().expect("one field");
                match field.value_cursor.value() {
                    YamlValue::Sequence(elements) => elements.collect(),
                    other => panic!("expected sequence, got {other:?}"),
                }
            }
            other => panic!("expected mapping, got {other:?}"),
        };
        assert_eq!(items.len(), 2, "expected 2 items");

        assert!(
            matches!(&items[0], YamlValue::Mapping(_)),
            "anchored item should be a mapping"
        );
        match &items[1] {
            YamlValue::Alias {
                anchor_name,
                target,
            } => {
                assert_eq!(*anchor_name, "m");
                let target = target.as_ref().expect("alias must resolve");
                assert!(
                    matches!(target.value(), YamlValue::Mapping(_)),
                    "alias must resolve to the anchored mapping"
                );
            }
            other => panic!("expected alias, got {other:?}"),
        }
    }

    /// Issue #339: an explicit key (`? `) at block-sequence-item position is a
    /// mapping, not a plain scalar. Before the fix the item's dispatch had no
    /// `?` arm, so `- ? e` fell through to `parse_value` and read as the scalar
    /// `"? e"`, while the following `  : v` line landed in the *sequence* as a
    /// phantom sibling: `["? e","v"]` instead of `[{"e":"v"}]`. No error — a
    /// well-formed, wrong document.
    ///
    /// The fix routes the item through the same `parse_explicit_key` the
    /// mapping-level dispatch already uses, so these cases are the sequence-item
    /// spelling of shapes that were already correct at top level and in
    /// mapping-value position. Both spellings are asserted below for exactly
    /// that reason: they must not drift apart again.
    ///
    /// Every expectation is the output of mikefarah/yq v4.53.3, the same oracle
    /// `tests/data/yq-golden/cases/explicit_key_seq_item_*` is captured from.
    #[test]
    fn test_explicit_key_as_sequence_item() {
        let cases: &[(&[u8], &str)] = &[
            // The headline #339 repro, and its null-value twin
            (b"- ? e\n  : v\n", "[{\"e\":\"v\"}]"),
            (b"- ? e\n", "[{\"e\":null}]"),
            // A following item is a sibling of the mapping, not of its value
            (b"- ? e\n  : v\n- x\n", "[{\"e\":\"v\"},\"x\"]"),
            // Further entries join the item's mapping rather than starting one
            (
                b"- ? e\n  : v\n  ? f\n  : w\n",
                "[{\"e\":\"v\",\"f\":\"w\"}]",
            ),
            (b"- ? e\n  : v\n  g: h\n", "[{\"e\":\"v\",\"g\":\"h\"}]"),
            // ...and an implicit entry first, explicit second
            (b"- g: h\n  ? e\n  : v\n", "[{\"g\":\"h\",\"e\":\"v\"}]"),
            // Each item gets its own mapping
            (b"- ? e\n- ? f\n", "[{\"e\":null},{\"f\":null}]"),
            // Key content on the following line
            (b"- ?\n    e\n  : v\n", "[{\"e\":\"v\"}]"),
            // Non-plain keys reach parse_explicit_key's own dispatch
            (b"- ? \"q k\"\n  : v\n", "[{\"q k\":\"v\"}]"),
            (b"- ? 'q k'\n  : v\n", "[{\"q k\":\"v\"}]"),
            (b"- ? |\n    lit\n  : v\n", "[{\"lit\\n\":\"v\"}]"),
            (b"- ? [1, 2]\n  : v\n", "[{\"\":\"v\"}]"),
            // The mapping's indent is the `?`'s own column, not `indent + 2`
            (b"-   ? e\n    : v\n", "[{\"e\":\"v\"}]"),
            // Nested one level down: the sequence is a mapping value
            (b"k:\n  - ? e\n    : v\n", "{\"k\":[{\"e\":\"v\"}]}"),
            // A sequence item inside an explicit key's value
            (b"? k\n: - ? e\n    : v\n", "{\"k\":[{\"e\":\"v\"}]}"),
            // Anchors compose with the new arm (#328 consumes `- &a` first)
            (b"- ? &a e\n  : v\n", "[{\"e\":\"v\"}]"),
            (b"- ? e\n  : &a v\n- *a\n", "[{\"e\":\"v\"},\"v\"]"),
            // `?` without a following space is a plain scalar, as in yq
            (b"- ?foo\n", "[\"?foo\"]"),
            // #324 composition: the arm's guard admits all three YAML 1.2 §5.4
            // line breaks, so the break form cannot change the structure
            (b"- ? e\r\n  : v\r\n", "[{\"e\":\"v\"}]"),
            (b"- ? e\r  : v\r", "[{\"e\":\"v\"}]"),
            // The same shapes in the positions that already worked - these are
            // the reference the sequence-item spelling must agree with
            (b"? e\n: v\n", "{\"e\":\"v\"}"),
            (b"m:\n  ? e\n  : v\n", "{\"m\":{\"e\":\"v\"}}"),
        ];

        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml).unwrap();
            let json = index.root(yaml).to_json_document();
            let mut streamed = String::new();
            index
                .root(yaml)
                .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
                .unwrap();
            let input = core::str::from_utf8(yaml).unwrap();
            assert_eq!(json, *expected, "to_json mismatch for {input:?}");
            assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
        }
    }

    /// Issue #339: the item wrapper must expose a *mapping*, and its key must
    /// be the key alone — the `? ` indicator is not part of the key text.
    ///
    /// `to_json_document` alone cannot show this: a scalar item whose text
    /// happened to be `{"e":"v"}` would serialize identically. This walks the
    /// cursor to prove the BP tree really is `seq( item( map( key value ) ) )`.
    #[test]
    fn test_explicit_key_sequence_item_exposes_mapping() {
        let yaml = b"- ? e\n  : v\n";
        let index = YamlIndex::build(yaml).unwrap();

        let items: Vec<_> = match first_doc(index.root(yaml)) {
            YamlValue::Sequence(elements) => elements.collect(),
            other => panic!("expected sequence, got {other:?}"),
        };
        assert_eq!(items.len(), 1, "the `: v` line must not add an element");

        let fields = match &items[0] {
            YamlValue::Mapping(fields) => fields.clone(),
            other => panic!("expected mapping, got {other:?}"),
        };
        let field = fields.into_iter().next().expect("one field");
        assert_eq!(&*field.key().as_str().unwrap(), "e", "`? ` is not key text");
        match field.value_cursor.value() {
            YamlValue::String(s) => assert_eq!(&*s.as_str().unwrap(), "v"),
            other => panic!("expected string value, got {other:?}"),
        }
    }

    /// Issue #346: `? ` and a `: ` value indicator on the *same* line. Per YAML 1.2
    /// §8.2.2 the node after `? ` is `s-l+block-indented`, which admits
    /// `ns-l-compact-mapping` — so the whole `k: v` is a *mapping used as the key*,
    /// and the entry has no value. yq renders that key `""` and the value null.
    ///
    /// Before the fix `parse_explicit_key` stopped the key scalar at the `: ` and
    /// returned mid-line. `count_indent` counts spaces forward from `self.pos` with
    /// no line-start check, so the main loop re-derived that line's indent as 0 and
    /// `parse_explicit_value` closed the mapping it should have been filling — which
    /// is why the nested spellings silently lost the value (`{"m":{"k":null}}`) while
    /// the top-level one survived intact and merely wrong (`{"k":"v"}`).
    ///
    /// Every expectation is the output of mikefarah/yq v4.53.3, the same oracle
    /// `tests/data/yq-golden/cases/explicit_key_same_line_*` is captured from.
    #[test]
    fn test_explicit_key_and_value_on_one_line() {
        let cases: &[(&[u8], &str)] = &[
            // The three positions from the issue - all were distinct corruptions
            (b"? k: v\n", "{\"\":null}"),
            (b"m:\n  ? k: v\n", "{\"m\":{\"\":null}}"),
            (b"- ? k: v\n", "[{\"\":null}]"),
            // An explicit value on the following line belongs to the complex key
            (b"? k: v\n: w\n", "{\"\":\"w\"}"),
            // A line back at the `?`'s column ends the key and is a sibling entry;
            // one at the key's own column joins the key mapping instead
            (b"? k: v\nj: u\n", "{\"\":null,\"j\":\"u\"}"),
            (b"? k: v\n  j: u\n", "{\"\":null}"),
            // The key mapping's indent is the key content's column, not the `?`'s
            (b"?   k: v\n    j: u\n: w\n", "{\"\":\"w\"}"),
            // Quoted keys reach parse_compact_mapping_entry's own key dispatch
            (b"? \"a\": v\n", "{\"\":null}"),
            (b"? 'a': v\n", "{\"\":null}"),
            // The value indicator has the identical mid-line defect
            (b"? a\n: b: c\n", "{\"a\":{\"b\":\"c\"}}"),
            (b"? a: b\n: c: d\n", "{\"\":{\"c\":\"d\"}}"),
            // YAML Test Suite case V9D5 - needs the key *and* value arms together
            (
                b"- sun: yellow\n- ? earth: blue\n  : moon: white\n",
                "[{\"sun\":\"yellow\"},{\"\":{\"moon\":\"white\"}}]",
            ),
            // A sequence key already worked; it must keep winning over the new arm,
            // whose `: ` scan would otherwise claim this line
            (b"? - a: b\n: v\n", "{\"\":\"v\"}"),
            // A following item is a sibling of the mapping, not of its value
            (b"- ? k: v\n- z\n", "[{\"\":null},\"z\"]"),
            // Two complex keys in one mapping - yq keeps both `""` entries
            (b"? k: v\n? a: b\n", "{\"\":null,\"\":null}"),
            // A tagged empty key inside the compact mapping (corpus M2N8/00 with a property: yq
            // refuses the bare `? : x`, #6325, and reads this)
            (b"? !!str : x\n", "{\"\":null}"),
            // #324 composition: the break form cannot change the structure
            (b"? k: v\r\n: w\r\n", "{\"\":\"w\"}"),
            (b"? k: v\r: w\r", "{\"\":\"w\"}"),
            // Negative pins - the new arm must not claim these
            // `:` without a following space is key text, not a value indicator
            (b"? k:v\n", "{\"k:v\":null}"),
            // The multi-line spelling, which was always correct
            (b"? k\n: v\n", "{\"k\":\"v\"}"),
            // Flow-collection keys keep their existing (still yq-divergent) handling
            (b"? []\n: x\n", "{\"\":\"x\"}"),
        ];

        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml).unwrap();
            let json = index.root(yaml).to_json_document();
            let mut streamed = String::new();
            index
                .root(yaml)
                .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
                .unwrap();
            let input = core::str::from_utf8(yaml).unwrap();
            assert_eq!(json, *expected, "to_json mismatch for {input:?}");
            assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
        }
    }

    /// Issue #172: a non-scalar (sequence/flow-mapping) explicit key at
    /// *ordinary mapping level* — not the sequence-item position #339 covers.
    ///
    /// The original repro (`? - a\n  - b\n: value`) lost the whole entry
    /// (`{}`). That was fixed as a side effect of two unrelated changes: #325
    /// rewrote `parse_explicit_key` to delegate the key side to
    /// `parse_sequence_item`, so the sequence/flow-collection key parses
    /// correctly instead of corrupting the BP tree; #429 (closing #346) fixed
    /// `parse_explicit_key`'s mid-line return, which had been making the main
    /// loop misread the following line's indentation and, in nested
    /// positions, drop the value along with the key. yq has no way to render
    /// a non-scalar key, so it collapses to `""` on both sides — these cases
    /// pin that the *value* now survives everywhere, not that the key
    /// renders meaningfully.
    ///
    /// Every expectation is the output of mikefarah/yq v4.53.3.
    #[test]
    fn test_explicit_non_scalar_key_at_mapping_level() {
        let cases: &[(&[u8], &str)] = &[
            // The headline #172 repro, and its no-value twin
            (b"? - a\n  - b\n: value\n", "{\"\":\"value\"}"),
            (b"? - a\n  - b\n", "{\"\":null}"),
            // Sibling entries around the explicit entry are unaffected
            (
                b"x: 1\n? - a\n  - b\n: value\ny: 2\n",
                "{\"x\":1,\"\":\"value\",\"y\":2}",
            ),
            // Two non-scalar-keyed entries in one mapping - yq keeps both `""`
            (b"? - a\n: v1\n? - b\n: v2\n", "{\"\":\"v1\",\"\":\"v2\"}"),
            // A flow mapping as the key, key and value on separate lines
            (b"? {a: 1}\n: value\n", "{\"\":\"value\"}"),
            // Key content (itself a block mapping) indented on the line after `?`
            (b"?\n  a: 1\n: value\n", "{\"\":\"value\"}"),
        ];

        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml).unwrap();
            let json = index.root(yaml).to_json_document();
            let mut streamed = String::new();
            index
                .root(yaml)
                .stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
                .unwrap();
            let input = core::str::from_utf8(yaml).unwrap();
            assert_eq!(json, *expected, "to_json mismatch for {input:?}");
            assert_eq!(streamed, *expected, "stream_json mismatch for {input:?}");
        }
    }

    /// Issue #346: the key of `? k: v` must be a real *mapping* node.
    ///
    /// `to_json_document` cannot show this — `key_string()` renders both a mapping
    /// and an empty scalar as `""`, so a parser that emitted an empty scalar key
    /// would produce byte-identical JSON while carrying a different tree. This walks
    /// the cursor to prove the BP tree is `map( map( k v ) null )`.
    #[test]
    fn test_explicit_key_on_one_line_exposes_a_mapping_key() {
        let yaml = b"? k: v\n";
        let index = YamlIndex::build(yaml).unwrap();

        let fields = match first_doc(index.root(yaml)) {
            YamlValue::Mapping(fields) => fields,
            other => panic!("expected mapping, got {other:?}"),
        };
        let entries: Vec<_> = fields.into_iter().collect();
        assert_eq!(
            entries.len(),
            1,
            "`k: v` is one complex key, not two entries"
        );

        // The key is the compact mapping `{k: v}`, not the scalar `k`.
        let key_fields = match entries[0].key_cursor.value() {
            YamlValue::Mapping(key_fields) => key_fields,
            other => panic!("expected the key to be a mapping, got {other:?}"),
        };
        let key_entries: Vec<_> = key_fields.into_iter().collect();
        assert_eq!(
            key_entries.len(),
            1,
            "the owner's null must not land inside the key mapping"
        );
        assert_eq!(&*key_entries[0].key().as_str().unwrap(), "k");
        match key_entries[0].value_cursor.value() {
            YamlValue::String(s) => assert_eq!(&*s.as_str().unwrap(), "v"),
            other => panic!("expected string value, got {other:?}"),
        }

        // ...and the entry's own value is null - the owner's null landed on the
        // owner, not inside the key mapping as a stray third child.
        assert!(
            matches!(entries[0].value_cursor.value(), YamlValue::Null),
            "the complex key has no value"
        );
    }

    /// Issue #346: a `: value` line binds to the *entry*, never into the complex key.
    ///
    /// `key_string()` flattens any complex key to `""`, so the JSON is `{"":"w"}`
    /// whatever the tree underneath looks like — only the cursor separates "the key
    /// is `{k: v}` and the value is `w`" from a key that swallowed one of them.
    ///
    /// The discriminating case for the ownership change itself is
    /// [`test_explicit_key_on_one_line_exposes_a_mapping_key`]: at EOF `end_document`
    /// drains the stack, and keying the null on "the container being popped is a
    /// `Mapping`" writes the owner's null into the key mapping, which loses the entry
    /// entirely (`{}`). This shape survives that bug by luck — the stray child is
    /// unpaired, so the field iterator drops it — which is exactly why it is pinned
    /// separately rather than relied on.
    #[test]
    fn test_explicit_key_on_one_line_keeps_its_value_out_of_the_key() {
        let yaml = b"? k: v\n: w\n";
        let index = YamlIndex::build(yaml).unwrap();

        let fields = match first_doc(index.root(yaml)) {
            YamlValue::Mapping(fields) => fields,
            other => panic!("expected mapping, got {other:?}"),
        };
        let entries: Vec<_> = fields.into_iter().collect();
        assert_eq!(entries.len(), 1, "one entry: a complex key and `w`");

        let key_entries: Vec<_> = match entries[0].key_cursor.value() {
            YamlValue::Mapping(key_fields) => key_fields.into_iter().collect(),
            other => panic!("expected the key to be a mapping, got {other:?}"),
        };
        assert_eq!(
            key_entries.len(),
            1,
            "no null may be written into the key mapping when it is popped"
        );
        assert_eq!(&*key_entries[0].key().as_str().unwrap(), "k");

        match entries[0].value_cursor.value() {
            YamlValue::String(s) => assert_eq!(&*s.as_str().unwrap(), "w"),
            other => panic!("expected `w` as the value, got {other:?}"),
        }
    }

    #[test]
    fn test_multiple_anchors() {
        let yaml = b"a: &x 1\nb: &y 2\nc: [*x, *y]";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            // Check a
            if let Some(YamlValue::String(s)) = fields.find("a") {
                assert_eq!(&*s.as_str().unwrap(), "1");
            }
            // Check b
            if let Some(YamlValue::String(s)) = fields.find("b") {
                assert_eq!(&*s.as_str().unwrap(), "2");
            }
            // Check c (sequence with aliases)
            if let Some(YamlValue::Sequence(elements)) = fields.find("c") {
                let items: Vec<_> = elements.collect();
                assert_eq!(items.len(), 2);

                if let YamlValue::Alias { anchor_name, .. } = &items[0] {
                    assert_eq!(*anchor_name, "x");
                } else {
                    panic!("expected alias for first element");
                }

                if let YamlValue::Alias { anchor_name, .. } = &items[1] {
                    assert_eq!(*anchor_name, "y");
                } else {
                    panic!("expected alias for second element");
                }
            } else {
                panic!("expected sequence for c");
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_undefined_alias_is_rejected() {
        // #372: this used to build successfully and leave the alias with
        // `target: None`, which rendered as `null` — an invented value for
        // input YAML 1.2 §7.1 calls invalid. It is now refused at build time,
        // as a cyclic alias always has been.
        let yaml = b"bad: *undefined";
        let err = YamlIndex::build(yaml).expect_err("undefined alias should not build");
        assert!(
            matches!(&err, YamlError::UnknownAnchor { name, .. } if name == "undefined"),
            "expected UnknownAnchor naming the anchor, got: {err:?}"
        );
    }

    #[test]
    fn test_defined_alias_still_resolves() {
        // The other side of #372: a *resolvable* alias must be untouched. This
        // is the boundary the rejection above must not cross.
        let yaml = b"good: &a 1\nref: *a";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        let YamlValue::Mapping(fields) = first_doc(root) else {
            panic!("expected mapping");
        };
        for field in fields {
            if let YamlValue::String(key) = field.key() {
                if key.as_str().unwrap() == "ref" {
                    if let YamlValue::Alias {
                        anchor_name,
                        target,
                    } = field.value()
                    {
                        assert_eq!(anchor_name, "a");
                        assert!(target.is_some(), "defined alias must resolve");
                        return;
                    }
                    panic!("expected alias for ref");
                }
            }
        }
        panic!("did not find ref field");
    }

    /// The boundary #372's rejection must not cross: wherever an anchor is in
    /// scope, the alias still resolves to its value.
    ///
    /// Rejecting a lookup miss is only safe if every anchor a document defines
    /// is actually *registered*. Two paths recorded no anchor at all, so the
    /// alias missed and — before the rejection landed — quietly yielded `null`:
    /// a compact mapping entry inside a block sequence item (`- k: &a 1`) and a
    /// document-root value (`--- &a 1`). Turning a miss into an error would
    /// have converted those into a refusal to parse valid YAML, so this asserts
    /// the resolved output rather than merely that the build succeeds.
    #[test]
    fn test_alias_resolves_wherever_the_anchor_is_in_scope() {
        // (input, expected JSON for the first document)
        let cases: &[(&[u8], &str)] = &[
            // Values.
            (b"a: &x 1\nb: *x", r#"{"a":1,"b":1}"#),
            (b"a: &x [1,2]\nb: *x", r#"{"a":[1,2],"b":[1,2]}"#),
            (b"- &x 1\n- *x", r"[1,1]"),
            (b"a: [&x 1, *x]", r#"{"a":[1,1]}"#),
            (b"a: {k: &x 1, b: *x}", r#"{"a":{"k":1,"b":1}}"#),
            // Anchor on a compact mapping entry's value, aliased from a later
            // entry of the same item, from a later item, and from outside the
            // sequence. This is the shape a Kubernetes manifest writes.
            (b"- a: &x 1\n  b: *x", r#"[{"a":1,"b":1}]"#),
            (b"- a: &x 1\n- b: *x", r#"[{"a":1},{"b":1}]"#),
            (b"l:\n  - a: &x 1\nr: *x", r#"{"l":[{"a":1}],"r":1}"#),
            // An anchor on a document-root value, the other path that recorded
            // nothing. Its node is on the `---` line here, so the anchor has
            // something to name — unlike `--- &x` alone, which names the
            // following document's placeholder and is rejected instead
            // (`test_build_rejects_alias_to_unknown_anchor_in_every_position`).
            (b"--- &x [1]", r"[1]"),
            // Keys.
            (b"&x k: 1\n*x: 2", r#"{"k":1,"k":2}"#),
            (b"- &x k: 1\n- *x: 2", r#"[{"k":1},{"k":2}]"#),
            (b"k: &x 1\n? *x\n: v", r#"{"k":1,"1":"v"}"#),
            // Flow-mapping keys (#405), the position #372 left inconsistent
            // with itself: a miss went through `parse_alias`'s lookup and
            // errored, while a hit bound the edge to the node `parse_alias`
            // opened *below* the already-open key, so the key kept no extent of
            // its own and rendered as `""`. Aliasing an anchored key and an
            // anchored value are separate targets, hence both.
            (b"{&x k: 1, *x: 2}", r#"{"k":1,"k":2}"#),
            (b"{k: &x 1, *x: 2}", r#"{"k":1,"1":2}"#),
            (b"a: {&x k: 1, *x: 2}", r#"{"a":{"k":1,"k":2}}"#),
            (b"[{&x k: 1}, {*x: 2}]", r#"[{"k":1},{"k":2}]"#),
            // Space before the `:`. Resolution is by BP position, not by
            // re-reading the alias name from text, so this isn't pinning name
            // lookup — it's a regression check that a stray space before the
            // colon still parses and resolves.
            (b"{&x k: 1, *x : 2}", r#"{"k":1,"k":2}"#),
            // Alias key with an implicit null value, which is the one flow
            // shape where the caller records the key's end and then writes an
            // empty value node.
            (b"{&x k: 1, *x}", r#"{"k":1,"k":null}"#),
            // Two aliases to one anchor: resolution is per-node, so the second
            // must not depend on the first having consumed the edge.
            (b"{&x k: 1, *x: 2, *x: 3}", r#"{"k":1,"k":2,"k":3}"#),
            // Flow-*sequence* implicit-mapping-entry keys (#409), a separate
            // bug from #405 above: the sequence loop consumed a leading `&`
            // or `*` before ever checking whether the item was a pair, so a
            // miss errored `expected ',' or ']'` instead of naming the
            // unknown anchor, and a hit either failed the same way (alias) or
            // bound to the mapping wrapper instead of the key (anchor).
            (b"[&x k: 1, *x: 2]", r#"[{"k":1},{"k":2}]"#),
            // Anchor on the key, aliased by a later plain (non-pair) item.
            (b"[&x k: 1, *x]", r#"[{"k":1},"k"]"#),
            // Anchored value in a block mapping, aliased as a flow-sequence
            // implicit-entry key nested in that mapping's value.
            (b"{a: &x 1, b: [*x: 2]}", r#"{"a":1,"b":[{"1":2}]}"#),
        ];
        for (yaml, expected) in cases {
            assert_eq!(
                first_doc_json(yaml),
                *expected,
                "in: {}",
                String::from_utf8_lossy(yaml)
            );
        }
    }

    /// An alias *is* a document (`--- *x`), the one alias position whose result
    /// the first-document helper above cannot see.
    ///
    /// Anchors carry across documents here, and `yq` v4.53.3 agrees, so the
    /// second document is the anchored value rather than `null` as it was
    /// before #372 routed this position through `parse_value`.
    #[test]
    fn test_alias_as_a_whole_document_resolves() {
        let yaml = b"a: &x 1\n--- *x";
        let index = YamlIndex::build(yaml).expect("builds");
        assert_eq!(index.root(yaml).to_json(), r#"[{"a":1},1]"#);
    }

    #[test]
    fn test_block_nested_sequence() {
        // Block-style nested sequence (value on next line)
        let yaml = b"items:\n  - one\n  - two";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            for field in fields {
                let key = field.key();
                let val = field.value();

                if let YamlValue::String(k) = key {
                    if k.as_str().unwrap() == "items" {
                        if let YamlValue::Sequence(elements) = val {
                            let items: Vec<_> = elements.collect();
                            assert_eq!(items.len(), 2, "expected 2 items, got: {items:?}");
                            if let YamlValue::String(s) = &items[0] {
                                assert_eq!(&*s.as_str().unwrap(), "one");
                            }
                            return;
                        }
                        panic!("expected sequence for items, got: {val:?}");
                    }
                }
            }
            panic!("did not find items field");
        }
        panic!("expected mapping, got: {:?}", first_doc(root));
    }

    #[test]
    fn test_block_nested_mapping() {
        // Block-style nested mapping (value on next line)
        let yaml = b"person:\n  name: Alice\n  age: 30";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(YamlValue::Mapping(person_fields)) = fields.find("person") {
                // Check name
                if let Some(YamlValue::String(s)) = person_fields.find("name") {
                    assert_eq!(&*s.as_str().unwrap(), "Alice");
                } else {
                    panic!("expected name field");
                }

                // Check age
                if let Some(YamlValue::String(s)) = person_fields.find("age") {
                    assert_eq!(&*s.as_str().unwrap(), "30");
                } else {
                    panic!("expected age field");
                }
            } else {
                panic!("expected mapping for person");
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_multiple_toplevel_nested_mappings() {
        // Multiple top-level keys, each with nested block-style mappings
        let yaml = b"server:\n  host: localhost\ndatabase:\n  host: db.example.com";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Get the first document (should be a mapping)
        if let YamlValue::Mapping(fields) = first_doc(root) {
            let all_fields: Vec<_> = fields.into_iter().collect();
            assert_eq!(
                all_fields.len(),
                2,
                "expected 2 fields (server, database), got {} fields",
                all_fields.len()
            );

            // Check field keys
            if let YamlValue::String(k) = all_fields[0].key() {
                assert_eq!(&*k.as_str().unwrap(), "server");
            } else {
                panic!("expected string key for first field");
            }

            if let YamlValue::String(k) = all_fields[1].key() {
                assert_eq!(&*k.as_str().unwrap(), "database");
            } else {
                panic!("expected string key for second field");
            }

            // Check that values are nested mappings
            if let YamlValue::Mapping(server_fields) = all_fields[0].value() {
                if let Some(YamlValue::String(s)) = server_fields.find("host") {
                    assert_eq!(&*s.as_str().unwrap(), "localhost");
                } else {
                    panic!("expected host field in server");
                }
            } else {
                panic!("expected mapping for server value");
            }

            if let YamlValue::Mapping(db_fields) = all_fields[1].value() {
                if let Some(YamlValue::String(s)) = db_fields.find("host") {
                    assert_eq!(&*s.as_str().unwrap(), "db.example.com");
                } else {
                    panic!("expected host field in database");
                }
            } else {
                panic!("expected mapping for database value");
            }
        } else {
            panic!("expected mapping");
        }
    }

    #[test]
    fn test_multiline_double_quoted_simple() {
        // Simple line folding: newline becomes space
        let yaml = b"key: \"line one\n  line two\"";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Sequence(docs) = root.value() {
            let doc = docs.into_iter().next().unwrap();
            if let YamlValue::Mapping(fields) = doc {
                let field = fields.into_iter().next().unwrap();
                let value = field.value();
                if let YamlValue::String(s) = value {
                    assert_eq!(&*s.as_str().unwrap(), "line one line two");
                } else {
                    panic!("expected string value");
                }
            } else {
                panic!("expected mapping");
            }
        } else {
            panic!("expected sequence");
        }
    }

    #[test]
    fn test_multiline_double_quoted_empty_line() {
        // Empty line becomes newline
        let yaml = b"key: \"line one\n\n  line two\"";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Sequence(docs) = root.value() {
            let doc = docs.into_iter().next().unwrap();
            if let YamlValue::Mapping(fields) = doc {
                let field = fields.into_iter().next().unwrap();
                let value = field.value();
                if let YamlValue::String(s) = value {
                    assert_eq!(&*s.as_str().unwrap(), "line one\nline two");
                } else {
                    panic!("expected string value");
                }
            } else {
                panic!("expected mapping");
            }
        } else {
            panic!("expected sequence");
        }
    }

    #[test]
    fn test_multiline_double_quoted_escaped_newline() {
        // Escaped newline: no space added
        let yaml = b"key: \"line one\\\n  line two\"";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Sequence(docs) = root.value() {
            let doc = docs.into_iter().next().unwrap();
            if let YamlValue::Mapping(fields) = doc {
                let field = fields.into_iter().next().unwrap();
                let value = field.value();
                if let YamlValue::String(s) = value {
                    assert_eq!(&*s.as_str().unwrap(), "line oneline two");
                } else {
                    panic!("expected string value");
                }
            } else {
                panic!("expected mapping");
            }
        } else {
            panic!("expected sequence");
        }
    }

    #[test]
    fn test_multiline_single_quoted_simple() {
        // Simple line folding in single-quoted strings
        let yaml = b"key: 'line one\n  line two'";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Sequence(docs) = root.value() {
            let doc = docs.into_iter().next().unwrap();
            if let YamlValue::Mapping(fields) = doc {
                let field = fields.into_iter().next().unwrap();
                let value = field.value();
                if let YamlValue::String(s) = value {
                    assert_eq!(&*s.as_str().unwrap(), "line one line two");
                } else {
                    panic!("expected string value");
                }
            } else {
                panic!("expected mapping");
            }
        } else {
            panic!("expected sequence");
        }
    }

    #[test]
    fn test_multiline_single_quoted_with_escaped_quote() {
        // Single-quoted with '' escape and line folding
        let yaml = b"key: 'it''s\n  working'";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Sequence(docs) = root.value() {
            let doc = docs.into_iter().next().unwrap();
            if let YamlValue::Mapping(fields) = doc {
                let field = fields.into_iter().next().unwrap();
                let value = field.value();
                if let YamlValue::String(s) = value {
                    assert_eq!(&*s.as_str().unwrap(), "it's working");
                } else {
                    panic!("expected string value");
                }
            } else {
                panic!("expected mapping");
            }
        } else {
            panic!("expected sequence");
        }
    }

    #[test]
    fn test_sequence_entry_content_on_next_line() {
        // Sequence entry with content on the next line parses without error
        // (structure verification is done by the official YAML test suite tests 229Q and M6YH)
        let yaml = b"-\n  name: Mark McGwire\n  hr: 65";
        let result = YamlIndex::build(yaml);
        assert!(result.is_ok(), "Failed to parse: {:?}", result.err());
    }

    #[test]
    fn test_sequence_entry_nested_sequence_on_next_line() {
        // Nested sequence on next line parses without error
        let yaml = b"-\n - inner1\n - inner2";
        let result = YamlIndex::build(yaml);
        assert!(result.is_ok(), "Failed to parse: {:?}", result.err());
    }

    // =========================================================================
    // Direct transcoding tests (to_json_document path)
    // =========================================================================
    // These tests verify that the direct YAML→JSON transcoding produces
    // semantically identical output to the old as_str() + JSON encoding path.
    //
    // Both paths should produce valid JSON that decodes to the same string value,
    // though they may use different escape formats (e.g., \u0085 vs raw character).

    /// Helper: Get JSON output via to_json_document (uses new transcoding path)
    fn get_json_via_transcode(yaml: &[u8]) -> String {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        root.to_json_document()
    }

    /// Helper: Get JSON output via as_str() + manual encoding (old decode path)
    fn get_json_via_decode(yaml: &[u8]) -> String {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Extract first document's value
        match first_doc(root) {
            YamlValue::String(s) => {
                let decoded = s.as_str().unwrap();
                // Manually JSON-encode like the old path did
                let mut out = String::from("\"");
                for ch in decoded.chars() {
                    match ch {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        '\x08' => out.push_str("\\b"),
                        '\x0c' => out.push_str("\\f"),
                        c if (c as u32) < 0x20 => {
                            out.push_str(&format!("\\u{:04x}", c as u32));
                        }
                        c => out.push(c),
                    }
                }
                out.push('"');
                out
            }
            YamlValue::Mapping(fields) => {
                // For mappings, extract all string values and compare
                let mut pairs = Vec::new();
                for field in fields {
                    if let YamlValue::String(k) = field.key() {
                        if let YamlValue::String(v) = field.value() {
                            let key_str = k.as_str().unwrap();
                            let val_str = v.as_str().unwrap();
                            pairs.push(format!("\"{key_str}\":\"{val_str}\""));
                        }
                    }
                }
                format!("{{{}}}", pairs.join(","))
            }
            _ => panic!("expected string or mapping"),
        }
    }

    /// Parse a JSON string and return the decoded content (strips quotes, unescapes).
    /// Used to compare semantic equivalence of different JSON escape formats.
    fn json_string_to_rust_string(json: &str) -> String {
        assert!(
            json.starts_with('"') && json.ends_with('"'),
            "not a JSON string: {json}"
        );
        let inner = &json[1..json.len() - 1];
        let mut result = String::new();
        let mut chars = inner.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => result.push('\n'),
                    Some('r') => result.push('\r'),
                    Some('t') => result.push('\t'),
                    Some('b') => result.push('\x08'),
                    Some('f') => result.push('\x0c'),
                    Some('"') => result.push('"'),
                    Some('\\') => result.push('\\'),
                    Some('/') => result.push('/'),
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).collect();
                        let codepoint = u32::from_str_radix(&hex, 16).unwrap();
                        // Handle surrogate pairs
                        if (0xD800..=0xDBFF).contains(&codepoint) {
                            if chars.next() == Some('\\') && chars.next() == Some('u') {
                                let low_hex: String = chars.by_ref().take(4).collect();
                                let low = u32::from_str_radix(&low_hex, 16).unwrap();
                                let full = 0x10000 + ((codepoint - 0xD800) << 10) + (low - 0xDC00);
                                result.push(char::from_u32(full).unwrap());
                            }
                        } else {
                            result.push(char::from_u32(codepoint).unwrap());
                        }
                    }
                    Some(c) => panic!("unknown escape: \\{c}"),
                    None => panic!("trailing backslash"),
                }
            } else {
                result.push(c);
            }
        }
        result
    }

    /// Assert that two JSON strings decode to the same Rust string value.
    /// This allows for different escape formats (e.g., \u0085 vs raw char).
    fn assert_json_semantically_equal(transcoded: &str, decoded: &str, context: &str) {
        let transcoded_value = json_string_to_rust_string(transcoded);
        let decoded_value = json_string_to_rust_string(decoded);
        assert_eq!(
            transcoded_value, decoded_value,
            "{context}: JSON strings decode to different values.\n  transcoded JSON: {transcoded}\n  decoded JSON: {decoded}\n  transcoded value: {transcoded_value:?}\n  decoded value: {decoded_value:?}"
        );
    }

    #[test]
    fn test_transcode_double_quoted_simple() {
        let yaml = b"\"hello world\"";
        let json = get_json_via_transcode(yaml);
        assert_eq!(json, "\"hello world\"");
    }

    #[test]
    fn test_transcode_double_quoted_newline_escape() {
        let yaml = b"\"hello\\nworld\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded, "transcoded vs decoded mismatch");
        assert_eq!(transcoded, "\"hello\\nworld\"");
    }

    #[test]
    fn test_transcode_double_quoted_tab_escape() {
        let yaml = b"\"hello\\tworld\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"hello\\tworld\"");
    }

    #[test]
    fn test_transcode_double_quoted_backslash_escape() {
        let yaml = b"\"path\\\\to\\\\file\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"path\\\\to\\\\file\"");
    }

    #[test]
    fn test_transcode_double_quoted_quote_escape() {
        let yaml = b"\"say \\\"hello\\\"\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"say \\\"hello\\\"\"");
    }

    #[test]
    fn test_transcode_double_quoted_null_escape() {
        let yaml = b"\"null\\0char\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"null\\u0000char\"");
    }

    #[test]
    fn test_transcode_double_quoted_bell_escape() {
        let yaml = b"\"bell\\achar\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"bell\\u0007char\"");
    }

    #[test]
    fn test_transcode_double_quoted_backspace_escape() {
        let yaml = b"\"back\\bspace\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        // Both \b and \u0008 are valid JSON for backspace - verify semantic equivalence
        assert_json_semantically_equal(&transcoded, &decoded, "backspace escape");
    }

    #[test]
    fn test_transcode_double_quoted_formfeed_escape() {
        let yaml = b"\"form\\ffeed\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        // Both \f and \u000c are valid JSON for form feed - verify semantic equivalence
        assert_json_semantically_equal(&transcoded, &decoded, "formfeed escape");
    }

    #[test]
    fn test_transcode_double_quoted_vertical_tab_escape() {
        let yaml = b"\"vert\\vtab\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"vert\\u000btab\"");
    }

    #[test]
    fn test_transcode_double_quoted_escape_escape() {
        let yaml = b"\"esc\\echar\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"esc\\u001bchar\"");
    }

    #[test]
    fn test_transcode_double_quoted_next_line_escape() {
        let yaml = b"\"next\\Nline\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        // Both paths stream U+0085 as raw UTF-8, matching yq (#532).
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"next\u{0085}line\"");
    }

    #[test]
    fn test_transcode_double_quoted_nbsp_escape() {
        let yaml = b"\"non\\_break\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        // Both paths stream U+00A0 as raw UTF-8, matching yq (#532).
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"non\u{00a0}break\"");
    }

    #[test]
    fn test_transcode_double_quoted_line_separator_escape() {
        let yaml = b"\"line\\Lsep\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        // Transcoding uses \u2028, old path uses raw char - verify semantic equivalence
        assert_json_semantically_equal(&transcoded, &decoded, "line separator escape");
        assert_eq!(transcoded, "\"line\\u2028sep\"");
    }

    #[test]
    fn test_transcode_double_quoted_paragraph_separator_escape() {
        let yaml = b"\"para\\Psep\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        // Transcoding uses \u2029, old path uses raw char - verify semantic equivalence
        assert_json_semantically_equal(&transcoded, &decoded, "paragraph separator escape");
        assert_eq!(transcoded, "\"para\\u2029sep\"");
    }

    #[test]
    fn test_transcode_double_quoted_hex_escape() {
        let yaml = b"\"hex\\x41char\""; // \x41 = 'A'
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"hexAchar\"");
    }

    #[test]
    fn test_transcode_double_quoted_hex_control_escape() {
        let yaml = b"\"ctrl\\x07char\""; // \x07 = bell
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"ctrl\\u0007char\"");
    }

    #[test]
    fn test_transcode_double_quoted_unicode_4digit_escape() {
        let yaml = b"\"euro\\u20ACsign\""; // € = U+20AC
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        // Both paths stream € as raw UTF-8, matching yq (#532).
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"euro€sign\"");
    }

    #[test]
    fn test_transcode_double_quoted_unicode_8digit_escape() {
        let yaml = b"\"emoji\\U0001F600face\""; // 😀 = U+1F600
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        // Both paths stream 😀 as raw UTF-8, matching yq (#532).
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"emoji😀face\"");
    }

    #[test]
    fn test_transcode_double_quoted_multiple_escapes() {
        let yaml = b"\"line1\\nline2\\ttabbed\\\\slash\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"line1\\nline2\\ttabbed\\\\slash\"");
    }

    #[test]
    fn test_transcode_double_quoted_multiline_folding() {
        // Line break in double-quoted string folds to space
        let yaml = b"\"hello\nworld\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"hello world\"");
    }

    #[test]
    fn test_transcode_double_quoted_multiline_empty_lines() {
        // Empty lines become literal newlines (per YAML spec, no leading space)
        let yaml = b"\"hello\n\nworld\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"hello\\nworld\"");
    }

    /// Helper: get the JSON output for a JSON-sourced (`-p=json`) top-level
    /// double-quoted scalar, via `to_json_document` (the same M2 path
    /// `get_json_via_transcode` exercises for genuine YAML). `bytes` must
    /// be a single, complete JSON string literal, e.g. `b"\"x\ry\""`.
    fn get_json_via_transcode_json_sourced(bytes: &[u8]) -> String {
        let index = YamlIndex::build_json_sourced(bytes).unwrap();
        let root = index.root(bytes);
        root.to_json_document()
    }

    /// #3380: a raw (unescaped) CR/LF byte inside a JSON-sourced
    /// double-quoted scalar is literal content, not a YAML line-fold
    /// candidate -- confirmed live against yq v4.53.3, which preserves it
    /// losslessly (`printf '"x\ry"' | yq -p=json -o=json` => `"x\ry"`).
    /// Contrast with `test_transcode_double_quoted_multiline_folding` just
    /// above: the identical byte in a genuine (non-JSON-sourced) YAML
    /// double-quoted scalar still folds to a space.
    #[test]
    fn test_transcode_double_quoted_json_sourced_raw_cr_not_folded_3380() {
        let json = get_json_via_transcode_json_sourced(b"\"x\ry\"");
        assert_eq!(json, "\"x\\ry\"");
    }

    #[test]
    fn test_transcode_double_quoted_json_sourced_raw_lf_not_folded_3380() {
        let json = get_json_via_transcode_json_sourced(b"\"x\ny\"");
        assert_eq!(json, "\"x\\ny\"");
    }

    #[test]
    fn test_transcode_double_quoted_json_sourced_raw_crlf_not_folded_3380() {
        let json = get_json_via_transcode_json_sourced(b"\"x\r\ny\"");
        assert_eq!(json, "\"x\\r\\ny\"");
    }

    /// A JSON-sourced document's genuine escape sequences (`\r`/`\n`, the
    /// two-character form) are untouched by #3380's fix -- only a *raw*
    /// literal byte changes behavior.
    #[test]
    fn test_transcode_double_quoted_json_sourced_escaped_cr_unaffected_3380() {
        let json = get_json_via_transcode_json_sourced(b"\"x\\ry\"");
        assert_eq!(json, "\"x\\ry\"");
    }

    /// Streaming counterpart of the three `get_json_via_transcode_json_sourced`
    /// tests above -- `stream_transcode_double_quoted_to_json`'s own
    /// `json_sourced` arm had no *direct* test (only indirect coverage via
    /// the CLI integration test in `tests/yq_cli_tests.rs`, which happens
    /// to route through this same streaming path). Same pattern as
    /// `test_stream_transcode_double_quoted_next_line_and_nbsp_escape`
    /// above, but on a `build_json_sourced` index.
    #[test]
    fn test_stream_transcode_double_quoted_json_sourced_raw_cr_lf_not_folded_3380() {
        let yaml = b"{\"a\":\"x\ry\",\"b\":\"x\ny\",\"c\":\"x\r\ny\"}";
        let index = YamlIndex::build_json_sourced(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut out, IndentSpec::COMPACT, false)
            .unwrap();
        assert_eq!(out, "{\"a\":\"x\\ry\",\"b\":\"x\\ny\",\"c\":\"x\\r\\ny\"}");
    }

    #[test]
    fn test_transcode_single_quoted_simple() {
        let yaml = b"'hello world'";
        let json = get_json_via_transcode(yaml);
        assert_eq!(json, "\"hello world\"");
    }

    #[test]
    fn test_transcode_single_quoted_escape() {
        // '' in single-quoted = literal '
        let yaml = b"'it''s working'";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"it's working\"");
    }

    #[test]
    fn test_transcode_single_quoted_double_quote() {
        // " in single-quoted needs JSON escaping
        let yaml = b"'say \"hello\"'";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"say \\\"hello\\\"\"");
    }

    #[test]
    fn test_transcode_single_quoted_backslash() {
        // \ in single-quoted needs JSON escaping (not a YAML escape!)
        let yaml = b"'path\\to\\file'";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"path\\\\to\\\\file\"");
    }

    #[test]
    fn test_transcode_single_quoted_multiline_folding() {
        // Line break in single-quoted string folds to space
        let yaml = b"'hello\nworld'";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"hello world\"");
    }

    #[test]
    fn test_transcode_single_quoted_multiline_empty_lines() {
        // Empty lines become literal newlines (per YAML spec, no leading space)
        let yaml = b"'hello\n\nworld'";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"hello\\nworld\"");
    }

    /// A literal tab mid-string (not immediately followed by a line break)
    /// is content, not a candidate for the fold-away rule the multiline
    /// tests above exercise -- `transcode_single_quoted_to_json`'s own `\t`
    /// arm had no direct test until #3380's mechanical `scan_ws_run`
    /// signature change (unrelated to this arm's behavior) flagged it as
    /// an untested new line. A lone tab alone would take
    /// `write_yaml_string_to_json_at`'s no-decoding-needed fast path
    /// without ever reaching this function at all -- the `''` forces the
    /// same "needs decoding" branch `test_transcode_single_quoted_escape`
    /// above exercises, so the tab is actually handled by the code under
    /// test here.
    #[test]
    fn test_transcode_single_quoted_tab_not_at_line_break() {
        let yaml = b"'it''s a\tb'";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"it's a\\tb\"");
    }

    /// Streaming counterpart of the test above --
    /// `stream_transcode_single_quoted_to_json`'s own `\t` arm, same gap.
    #[test]
    fn test_stream_transcode_single_quoted_tab_not_at_line_break() {
        let yaml = b"s: 'it''s a\tb'\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_json_document(&mut out, IndentSpec::COMPACT, false)
            .unwrap();
        assert!(out.contains("\"s\":\"it's a\\tb\""), "got {out}");
    }

    #[test]
    fn test_transcode_in_mapping_context() {
        // Test transcoding works correctly in mapping values
        let yaml = b"key: \"value\\nwith\\nnewlines\"";
        let transcoded = get_json_via_transcode(yaml);
        assert!(transcoded.contains("value\\nwith\\nnewlines"));
    }

    #[test]
    fn test_transcode_slash_escape() {
        // \/ is valid YAML escape for /
        let yaml = b"\"path\\/to\\/file\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"path/to/file\"");
    }

    #[test]
    fn test_transcode_space_escape() {
        // \  (backslash space) is valid YAML escape for space
        let yaml = b"\"spaced\\ word\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"spaced word\"");
    }

    #[test]
    fn test_transcode_carriage_return_escape() {
        let yaml = b"\"line\\rbreak\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"line\\rbreak\"");
    }

    #[test]
    fn test_transcode_crlf_multiline() {
        // CRLF line endings should fold to space
        let yaml = b"\"hello\r\nworld\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"hello world\"");
    }

    #[test]
    fn test_transcode_escaped_newline_continuation() {
        // Backslash-newline is a line continuation (no space added)
        // This is the escaped literal newline, not \n escape sequence
        let yaml = b"\"line one\\\n  line two\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"line oneline two\"");
    }

    #[test]
    fn test_transcode_escaped_crlf_continuation() {
        // Backslash-CRLF is also a line continuation
        let yaml = b"\"line one\\\r\n  line two\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"line oneline two\"");
    }

    #[test]
    fn test_transcode_tab_escape_literal() {
        // \<tab> is valid YAML escape (same as \t)
        let yaml = b"\"tab\\\there\"";
        let transcoded = get_json_via_transcode(yaml);
        let decoded = get_json_via_decode(yaml);
        assert_eq!(transcoded, decoded);
        assert_eq!(transcoded, "\"tab\\there\"");
    }

    // =========================================================================
    // Additional coverage tests: ensure old as_str tests have transcode equivalents
    // =========================================================================

    #[test]
    fn test_transcode_matches_old_multiline_double_quoted_simple() {
        // Equivalent to test_multiline_double_quoted_simple but via transcode
        let yaml = b"key: \"line one\n  line two\"";
        let transcoded = get_json_via_transcode(yaml);
        // Should contain "line one line two" (folded)
        assert!(
            transcoded.contains("line one line two"),
            "got: {transcoded}"
        );
    }

    #[test]
    fn test_transcode_matches_old_multiline_double_quoted_empty_line() {
        // Equivalent to test_multiline_double_quoted_empty_line but via transcode
        let yaml = b"key: \"line one\n\n  line two\"";
        let transcoded = get_json_via_transcode(yaml);
        // Should contain "line one\nline two" (empty line becomes newline)
        assert!(
            transcoded.contains("line one\\nline two"),
            "got: {transcoded}"
        );
    }

    #[test]
    fn test_transcode_matches_old_multiline_single_quoted_simple() {
        // Equivalent to test_multiline_single_quoted_simple but via transcode
        let yaml = b"key: 'line one\n  line two'";
        let transcoded = get_json_via_transcode(yaml);
        // Should contain "line one line two" (folded)
        assert!(
            transcoded.contains("line one line two"),
            "got: {transcoded}"
        );
    }

    #[test]
    fn test_transcode_matches_old_multiline_single_quoted_with_escaped_quote() {
        // Equivalent to test_multiline_single_quoted_with_escaped_quote but via transcode
        let yaml = b"key: 'it''s\n  working'";
        let transcoded = get_json_via_transcode(yaml);
        // Should contain "it's working"
        assert!(transcoded.contains("it's working"), "got: {transcoded}");
    }

    // =========================================================================
    // YAML Metadata Tests
    // =========================================================================

    #[test]
    fn test_anchor_metadata() {
        let yaml = b"default: &myanchor value\nref: *myanchor";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Navigate to the anchored value
        if let YamlValue::Mapping(fields) = first_doc(root) {
            // Find the "default" field which has the anchor
            for field in fields {
                if let YamlValue::String(k) = field.key() {
                    let key = k.as_str().unwrap();
                    if key.as_ref() == "default" {
                        // Get the cursor for the value
                        let cursor = field.value_cursor();
                        // Check the anchor name
                        assert_eq!(cursor.anchor(), Some("myanchor"));
                        return;
                    }
                }
            }
        }
        panic!("Could not find anchored value");
    }

    #[test]
    fn test_style_double_quoted() {
        let yaml = b"key: \"value\"";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.style(), "double");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_style_single_quoted() {
        let yaml = b"key: 'value'";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.style(), "single");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_style_literal_block() {
        let yaml = b"key: |\n  line1\n  line2";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.style(), "literal");
                return;
            }
        }
        panic!("Could not find value");
    }

    /// A `|+` whose content line never arrives: keep chomping still holds the
    /// break that ended the indicator line, and the scan for further trailing
    /// blank lines must stop at the next mapping key rather than swallowing it.
    /// That stop is the one place the empty-block-scalar scan asks whether it
    /// is still looking at a break, so it is measured, not assumed (#341).
    ///
    /// `yq` reads all three spellings as `{"a": "\n", "b": "c"}`.
    #[test]
    fn keep_chomped_empty_block_scalar_stops_at_the_next_key() {
        for yaml in [
            b"a: |+\n\nb: c\n".as_slice(),
            b"a: |+\r\n\r\nb: c\r\n".as_slice(),
            b"a: |+\r\rb: c\r".as_slice(),
        ] {
            let input = String::from_utf8_lossy(yaml);
            assert_eq!(doc_json(yaml), r#"[{"a":"\n","b":"c"}]"#, "input {input:?}");
        }
    }

    #[test]
    fn test_style_folded_block() {
        let yaml = b"key: >\n  line1\n  line2";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.style(), "folded");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_style_flow_sequence() {
        let yaml = b"key: [a, b, c]";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.style(), "flow");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_style_flow_mapping() {
        let yaml = b"key: {a: 1, b: 2}";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.style(), "flow");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_style_plain() {
        let yaml = b"key: plain_value";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                // Plain scalars have empty style
                assert_eq!(cursor.style(), "");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_style_value_with_anchor_and_tag_is_unaffected() {
        // A value cursor's `text_position()` already resolves past any
        // leading `&anchor`/`!tag` property, so `style()` reports the
        // underlying scalar's/container's own style regardless of what
        // precedes it (#224).
        for (name, yaml, expected) in [
            ("anchor only", &b"key: &a \"quoted\"\n"[..], "double"),
            ("tag only", &b"key: !!str \"quoted\"\n"[..], "double"),
            (
                "anchor then tag",
                &b"key: &a !!str \"quoted\"\n"[..],
                "double",
            ),
            ("anchor on flow mapping", &b"key: &a {a: 1}\n"[..], "flow"),
        ] {
            let index = YamlIndex::build(yaml).unwrap();
            let root = index.root(yaml);
            if let YamlValue::Mapping(fields) = first_doc(root) {
                if let Some(field) = fields.into_iter().next() {
                    let cursor = field.value_cursor();
                    assert_eq!(cursor.style(), expected, "{name}");
                    continue;
                }
            }
            panic!("Could not find value for {name}");
        }
    }

    #[test]
    fn test_style_tagged_flow_key_skips_the_property_prefix() {
        // Unlike value cursors, a *key* cursor's `text_position()` points
        // straight at a leading `!tag` rather than past it - `style()` must
        // call `skip_properties_and_whitespace` itself to find the key's
        // actual quoting style (#224).
        let yaml = b"{!!str \"k\": v}\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                assert_eq!(field.key_cursor().style(), "double");
                return;
            }
        }
        panic!("Could not find field");
    }

    #[test]
    fn test_tag_string() {
        let yaml = b"key: hello";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.tag(), "!!str");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_tag_int() {
        let yaml = b"key: 42";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.tag(), "!!int");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_tag_bool() {
        let yaml = b"key: true";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.tag(), "!!bool");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_tag_null() {
        let yaml = b"key: null";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.tag(), "!!null");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_tag_float() {
        let yaml = b"key: 3.14";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.tag(), "!!float");
                return;
            }
        }
        panic!("Could not find value");
    }

    /// Returns the tag of the value in a single-entry mapping document.
    #[track_caller]
    fn value_tag(yaml: &[u8]) -> &'static str {
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                return field.value_cursor().tag();
            }
        }
        panic!("Could not find value in {:?}", core::str::from_utf8(yaml));
    }

    #[test]
    fn test_tag_core_schema_resolution() {
        // Null spellings (issue #226): Null/NULL are null, mixed case is not
        assert_eq!(value_tag(b"key: Null"), "!!null");
        assert_eq!(value_tag(b"key: NULL"), "!!null");
        assert_eq!(value_tag(b"key: NuLl"), "!!str");
        // Hex/octal ints; YAML 1.1 legacy forms stay strings
        assert_eq!(value_tag(b"key: 0x2A"), "!!int");
        assert_eq!(value_tag(b"key: 0o52"), "!!int");
        assert_eq!(value_tag(b"key: 0b101"), "!!str");
        assert_eq!(value_tag(b"key: 1_000"), "!!str");
        // Bare nan/inf require the leading dot in 1.2 core
        assert_eq!(value_tag(b"key: nan"), "!!str");
        assert_eq!(value_tag(b"key: inf"), "!!str");
        assert_eq!(value_tag(b"key: Infinity"), "!!str");
        assert_eq!(value_tag(b"key: .inf"), "!!float");
        assert_eq!(value_tag(b"key: +.inf"), "!!float");
        assert_eq!(value_tag(b"key: .nan"), "!!float");
        // Float overflow to infinity is not a core-schema float
        assert_eq!(value_tag(b"key: 1e999"), "!!str");
        assert_eq!(value_tag(b"key: .5"), "!!float");
    }

    /// `test_tag_string`/`_int`/`_bool`/`_null`/`_float`/`_core_schema_resolution`
    /// above all use untagged plain scalars, so none of them exercise the
    /// `explicit_tag()` branch inside `tag()` - only its plain-scalar
    /// fallback. An explicit core-schema tag forces that resolution
    /// regardless of the content's own shape or quoting; a non-core-schema
    /// tag does not, and falls through to the same plain-scalar inference
    /// instead (#224).
    #[test]
    fn test_tag_explicit_core_schema_tag_forces_resolution() {
        assert_eq!(value_tag(b"key: !!str 1"), "!!str");
        assert_eq!(value_tag(b"key: !!int \"5\""), "!!int");
        // A custom tag doesn't change tag(); "v" is plain, so it still infers
        // !!str from resolve_plain.
        assert_eq!(value_tag(b"key: !custom v"), "!!str");
    }

    /// [`YamlCursor::explicit_tag`] and its `explicit_tag_at` core across
    /// every shape that decides whether the alias branch is taken (#1448).
    ///
    /// `explicit_tag_at` returns the tag at the node's own `bp_pos` unless
    /// the value handed to it is an `Alias`, in which case it dereferences
    /// to the anchor's tag (#903). The cases below pin both arms, plus the
    /// two shapes where the answer is *not* derivable from `bp_pos` alone --
    /// a sequence-item wrapper around an alias, and an alias to a tagged
    /// anchor. A narrowing of that logic to a direct `index.aliases` lookup
    /// keyed on `bp_pos` would answer `None` for the wrapper case, a silent
    /// tag loss; the final assertion is what catches it.
    #[test]
    fn test_explicit_tag_alias_and_wrapper_paths_1448() {
        fn tag_of_first_value(yaml: &[u8]) -> Option<String> {
            let index = YamlIndex::build(yaml).unwrap();
            let root = index.root(yaml);
            if let YamlValue::Mapping(fields) = first_doc(root) {
                if let Some(field) = fields.into_iter().next() {
                    return field.value_cursor().explicit_tag().map(String::from);
                }
            }
            panic!("no first field in {:?}", core::str::from_utf8(yaml));
        }
        fn tag_of_field(yaml: &[u8], want: &str) -> Option<String> {
            let index = YamlIndex::build(yaml).unwrap();
            let root = index.root(yaml);
            if let YamlValue::Mapping(fields) = first_doc(root) {
                for field in fields {
                    if matches!(field.key().as_str(), Some(k) if k == want) {
                        return field.value_cursor().explicit_tag().map(String::from);
                    }
                }
            }
            panic!("no field {want:?} in {:?}", core::str::from_utf8(yaml));
        }

        // No alias anywhere: the tag comes straight from this node.
        assert_eq!(
            tag_of_first_value(b"a: !!str 1\n").as_deref(),
            Some("!!str")
        );
        assert_eq!(tag_of_first_value(b"a: 1\n"), None);

        // A container's `value()` returns Mapping/Sequence before it can reach
        // its `*` arm, so it is never an `Alias` -- even here, where an alias
        // does exist elsewhere in the document.
        let tagged_containers = b"a: &z 1\nm: !!map\n  k: *z\ns: !!seq\n  - *z\n";
        assert_eq!(
            tag_of_field(tagged_containers, "m").as_deref(),
            Some("!!map")
        );
        assert_eq!(
            tag_of_field(tagged_containers, "s").as_deref(),
            Some("!!seq")
        );

        // An alias node carries no tag of its own, so #903's transparency
        // must dereference to the anchor's tag.
        assert_eq!(
            tag_of_field(b"a: &x !!str 1\nb: *x\n", "b").as_deref(),
            Some("!!str")
        );
        // ... and an alias to an untagged anchor still has no tag.
        assert_eq!(tag_of_field(b"a: &x 1\nb: *x\n", "b"), None);

        // A sequence-item *wrapper* around an alias. The wrapper is not a
        // container and holds no tag at its own `bp_pos`, so the answer can
        // only come from letting `value()` recurse into the child and
        // dereference. This is the case the tempting narrowing to a direct
        // `index.aliases`/`get_tag` lookup keyed on `bp_pos` would silently
        // answer `None` for -- see this method's own doc comment.
        let wrapped = b"a: &x !!str 1\nitems:\n  - *x\n";
        let index = YamlIndex::build(wrapped).unwrap();
        let root = index.root(wrapped);
        let mut wrapper_tag = None;
        if let YamlValue::Mapping(fields) = first_doc(root) {
            for field in fields {
                if matches!(field.key().as_str(), Some(k) if k == "items") {
                    let seq = field.value_cursor();
                    let item = seq.first_child().expect("sequence has an item");
                    wrapper_tag = item.explicit_tag().map(String::from);
                }
            }
        }
        assert_eq!(wrapper_tag.as_deref(), Some("!!str"));
    }

    /// `is_falsy` (the `DocumentCursor` trait method backing `select`,
    /// `if/then/else`, and `//`) must honor an explicit tag's resolution, not
    /// the scalar's own quoting - a quoted non-empty string is ordinarily
    /// truthy, but `!!bool "false"` and `!!null "~"` are both falsy because
    /// the tag forces that resolution (#224).
    #[test]
    fn test_is_falsy_uses_the_resolved_tagged_value() {
        for (name, yaml, expect_falsy) in [
            (
                "tagged bool false, quoted",
                &b"a: !!bool \"false\"\n"[..],
                true,
            ),
            ("tagged null, quoted", &b"a: !!null \"~\"\n"[..], true),
            (
                "tagged bool true, quoted",
                &b"a: !!bool \"true\"\n"[..],
                false,
            ),
            // Sanity check: the same quoted content, untagged, is truthy -
            // the behavior the tagged cases above must diverge from.
            ("untagged quoted false", &b"a: \"false\"\n"[..], false),
        ] {
            let index = YamlIndex::build(yaml).unwrap();
            let root = index.root(yaml);
            if let YamlValue::Mapping(fields) = first_doc(root) {
                if let Some(field) = fields.into_iter().next() {
                    let cursor = field.value_cursor();
                    assert_eq!(cursor.is_falsy(), expect_falsy, "{name}");
                    continue;
                }
            }
            panic!("Could not find value for {name}");
        }
    }

    /// Returns `to_json` for a document (exercises the buffer transcoder).
    /// The root wraps documents in an implicit sequence, hence `[...]`.
    #[track_caller]
    fn doc_json(yaml: &[u8]) -> String {
        let index = YamlIndex::build(yaml).unwrap();
        index.root(yaml).to_json()
    }

    #[test]
    fn test_to_json_core_schema_resolution() {
        assert_eq!(doc_json(b"a: Null\n"), r#"[{"a":null}]"#);
        assert_eq!(doc_json(b"a: NULL\n"), r#"[{"a":null}]"#);
        assert_eq!(doc_json(b"a: NuLl\n"), r#"[{"a":"NuLl"}]"#);
        assert_eq!(doc_json(b"a: 0x2A\n"), r#"[{"a":42}]"#);
        assert_eq!(doc_json(b"a: 0o52\n"), r#"[{"a":42}]"#);
        assert_eq!(doc_json(b"a: nan\n"), r#"[{"a":"nan"}]"#);
        assert_eq!(doc_json(b"a: Infinity\n"), r#"[{"a":"Infinity"}]"#);
        // JSON cannot represent the .inf/.nan family
        assert_eq!(doc_json(b"a: .inf\n"), r#"[{"a":null}]"#);
        assert_eq!(doc_json(b"a: +.5\n"), r#"[{"a":0.5}]"#);
        assert_eq!(doc_json(b"a: 1_000\n"), r#"[{"a":"1_000"}]"#);
        assert_eq!(doc_json(b"a: 1e999\n"), r#"[{"a":"1e999"}]"#);
    }

    #[test]
    fn test_to_json_block_scalars_stay_strings() {
        // Block scalars are always !!str; their content must never be
        // type-resolved (yq-verified behavior)
        assert_eq!(doc_json(b"a: |-\n  42\n"), r#"[{"a":"42"}]"#);
        assert_eq!(doc_json(b"a: |-\n  true\n"), r#"[{"a":"true"}]"#);
        assert_eq!(doc_json(b"a: |-\n  null\n"), r#"[{"a":"null"}]"#);
        assert_eq!(doc_json(b"a: >-\n  42\n"), r#"[{"a":"42"}]"#);
    }

    /// A tag that isn't one of the 5 core-schema tags (`!custom`) makes
    /// `resolve_tagged` return `None`, so both JSON emitters must fall
    /// through to ordinary scalar transcoding rather than resolving -
    /// exercised on both the buffered (`to_json`/`write_json_to`) and
    /// streaming (`stream_json`/`stream_json_value`) paths (#224).
    #[test]
    fn test_custom_tag_falls_through_to_plain_transcoding() {
        let yaml = b"a: !custom hello\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.to_json(), "\"hello\"");
                let mut streamed = String::new();
                cursor
                    .stream_json(&mut streamed, IndentSpec::COMPACT, false)
                    .expect("streams");
                assert_eq!(streamed, "\"hello\"");
                return;
            }
        }
        panic!("Could not find value");
    }

    /// #993: the buffered (`to_json`/`write_resolved_scalar_as_json`) and
    /// streaming (`stream_json`/`stream_resolved_scalar_as_json`) JSON
    /// emitters must agree on a float literal's trailing zero, same as the
    /// custom-tag lockstep check above. An earlier version of this fix
    /// updated only the streaming twin, leaving the buffered one -- reached
    /// by the public `YamlCursor::to_json()`/`to_json_document()` API and
    /// `tests/yaml_test_suite.rs`'s conformance harness, though not by the
    /// `succinctly yq` CLI itself -- silently diverging on exactly this
    /// input.
    #[test]
    fn test_float_trailing_zero_lockstep_between_emitters_993() {
        let yaml = b"a: 1.50\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        assert_eq!(root.to_json_document(), r#"{"a":1.50}"#);
        let mut streamed = String::new();
        root.stream_json_document(&mut streamed, IndentSpec::COMPACT, false)
            .expect("streams");
        assert_eq!(streamed, r#"{"a":1.50}"#);
    }

    #[test]
    fn test_tag_seq() {
        let yaml = b"key:\n  - a\n  - b";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Navigate: root -> doc item -> mapping -> value (which is a sequence)
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.tag(), "!!seq");
                return;
            }
        }
        panic!("Could not find sequence");
    }

    #[test]
    fn test_tag_map() {
        let yaml = b"outer:\n  inner: value";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Navigate: root -> doc item -> outer mapping -> value (which is inner mapping)
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.tag(), "!!map");
                return;
            }
        }
        panic!("Could not find nested mapping");
    }

    #[test]
    fn test_kind_scalar() {
        let yaml = b"key: value";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.kind(), "scalar");
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_kind_seq() {
        let yaml = b"key:\n  - a\n  - b";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Navigate: root -> doc item -> mapping -> value (which is a sequence)
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.kind(), "seq");
                return;
            }
        }
        panic!("Could not find sequence");
    }

    #[test]
    fn test_kind_map() {
        let yaml = b"outer:\n  inner: value";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Navigate: root -> doc item -> outer mapping -> value (which is inner mapping)
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.kind(), "map");
                return;
            }
        }
        panic!("Could not find nested mapping");
    }

    #[test]
    fn test_no_anchor() {
        let yaml = b"key: value";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                // No anchor, should return None
                assert_eq!(cursor.anchor(), None);
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_anchor_on_anchored_value() {
        let yaml = b"default: &myanchor value";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                // Anchored value should return the anchor name
                assert_eq!(cursor.anchor(), Some("myanchor"));
                // Not an alias
                assert!(!cursor.is_alias());
                assert_eq!(cursor.alias(), None);
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_alias_returns_anchor_name() {
        let yaml = b"default: &myanchor value\nref: *myanchor";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(mut fields) = first_doc(root) {
            // Skip first field (default), get second field (ref)
            fields.next();
            if let Some(field) = fields.next() {
                let cursor = field.value_cursor();
                // Alias should return the referenced anchor name
                assert!(cursor.is_alias());
                assert_eq!(cursor.alias(), Some("myanchor"));
                // Alias does not have its own anchor (no &name on the alias itself)
                assert_eq!(cursor.anchor(), None);
                return;
            }
        }
        panic!("Could not find alias");
    }

    #[test]
    fn test_kind_alias() {
        let yaml = b"default: &myanchor value\nref: *myanchor";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(mut fields) = first_doc(root) {
            // Skip first field (default), get second field (ref)
            fields.next();
            if let Some(field) = fields.next() {
                let cursor = field.value_cursor();
                // yq returns "alias" for alias nodes
                assert_eq!(cursor.kind(), "alias");
                return;
            }
        }
        panic!("Could not find alias");
    }

    #[test]
    fn test_alias_on_non_alias() {
        let yaml = b"key: value";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                // Not an alias
                assert!(!cursor.is_alias());
                assert_eq!(cursor.alias(), None);
                return;
            }
        }
        panic!("Could not find value");
    }

    #[test]
    fn test_alias_to_sequence() {
        let yaml = b"items: &list\n  - a\n  - b\nref: *list";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(mut fields) = first_doc(root) {
            // First field: items (anchored sequence)
            if let Some(field) = fields.next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.anchor(), Some("list"));
                assert_eq!(cursor.kind(), "seq");
            }
            // Second field: ref (alias to sequence)
            if let Some(field) = fields.next() {
                let cursor = field.value_cursor();
                assert!(cursor.is_alias());
                assert_eq!(cursor.alias(), Some("list"));
                assert_eq!(cursor.kind(), "alias");
                return;
            }
        }
        panic!("Could not find alias");
    }

    #[test]
    fn test_alias_to_mapping() {
        let yaml = b"defaults: &defaults\n  host: localhost\nproduction: *defaults";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(mut fields) = first_doc(root) {
            // First field: defaults (anchored mapping)
            if let Some(field) = fields.next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.anchor(), Some("defaults"));
                assert_eq!(cursor.kind(), "map");
            }
            // Second field: production (alias to mapping)
            if let Some(field) = fields.next() {
                let cursor = field.value_cursor();
                assert!(cursor.is_alias());
                assert_eq!(cursor.alias(), Some("defaults"));
                assert_eq!(cursor.kind(), "alias");
                return;
            }
        }
        panic!("Could not find alias");
    }

    // =========================================================================
    // Line and Column Tests
    // =========================================================================

    #[test]
    fn test_line_basic() {
        let yaml = b"name: Alice\nage: 30";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Root mapping is on line 1
        assert_eq!(root.line(), 1);
    }

    #[test]
    fn test_line_multiline() {
        let yaml = b"first: one\nsecond: two\nthird: three";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(mut fields) = first_doc(root) {
            // First field value: line 1
            if let Some(field) = fields.next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.line(), 1);
            }
            // Second field value: line 2
            if let Some(field) = fields.next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.line(), 2);
            }
            // Third field value: line 3
            if let Some(field) = fields.next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.line(), 3);
            }
        }
    }

    #[test]
    fn test_column_basic() {
        let yaml = b"name: Alice";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        // Root mapping starts at column 1
        assert_eq!(root.column(), 1);

        if let YamlValue::Mapping(mut fields) = first_doc(root) {
            if let Some(field) = fields.next() {
                // The value "Alice" starts at column 7 (after "name: ")
                let cursor = field.value_cursor();
                assert_eq!(cursor.column(), 7);
            }
        }
    }

    #[test]
    fn test_column_sequence() {
        let yaml = b"- first\n- second";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Sequence(elements) = first_doc(root) {
            // The cursor for a sequence element points to the element start position
            // which is where the "-" indicator is, at column 1
            let mut cursor = elements.element_cursor.unwrap();
            assert_eq!(cursor.column(), 1);
            assert_eq!(cursor.line(), 1);

            // Second element is on line 2, also at column 1 (the "-" position)
            cursor = cursor.next_sibling().unwrap();
            assert_eq!(cursor.column(), 1);
            assert_eq!(cursor.line(), 2);
        }
    }

    #[test]
    fn test_line_and_column_nested() {
        let yaml = b"outer:\n  inner: value";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(mut fields) = first_doc(root) {
            if let Some(outer_field) = fields.next() {
                // outer's value (a mapping) is on line 2, column 3
                let outer_cursor = outer_field.value_cursor();
                assert_eq!(outer_cursor.line(), 2);
                assert_eq!(outer_cursor.column(), 3);

                if let YamlValue::Mapping(mut inner_fields) = outer_field.value() {
                    if let Some(inner_field) = inner_fields.next() {
                        // inner's value "value" is on line 2, column 10
                        let inner_cursor = inner_field.value_cursor();
                        assert_eq!(inner_cursor.line(), 2);
                        assert_eq!(inner_cursor.column(), 10);
                    }
                }
            }
        }
    }

    #[test]
    fn test_line_flow_collection() {
        let yaml = b"items: [a, b, c]";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(mut fields) = first_doc(root) {
            if let Some(field) = fields.next() {
                // Flow collection starts at column 8
                let cursor = field.value_cursor();
                assert_eq!(cursor.line(), 1);
                assert_eq!(cursor.column(), 8);
            }
        }
    }

    #[test]
    fn test_line_block_scalar() {
        let yaml = b"text: |\n  line one\n  line two";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);

        if let YamlValue::Mapping(mut fields) = first_doc(root) {
            if let Some(field) = fields.next() {
                // Block scalar indicator is at column 7
                let cursor = field.value_cursor();
                assert_eq!(cursor.line(), 1);
                assert_eq!(cursor.column(), 7);
            }
        }
    }

    // ========================================================================
    // Private scanners that need a cursor (#324)
    //
    // `is_in_flow_context` is private, so these tests pin its CR-aware line
    // walks directly. (`find_plain_scalar_end` and
    // `compute_base_indent_and_root_flag` were tested here too until #5951,
    // when `bp_to_text_end` having replaced them left them dead.)
    //
    // The line-break predicates it builds on moved to `super::line_break` in
    // #341 and are tested there.
    // ========================================================================

    /// Build an index and hand back the root cursor, for the private scanners
    /// below that need a `YamlCursor` but not a particular node.
    fn cursor_over(yaml: &[u8]) -> (YamlIndex<Vec<u64>>, &[u8]) {
        (YamlIndex::build(yaml).expect("parses"), yaml)
    }

    #[test]
    fn is_in_flow_context_rewinds_to_a_line_start_past_4kb() {
        // Past 4 KB into the document the scan no longer starts at byte 0: it
        // rewinds ~4 KB and then back to the enclosing line start, so it never
        // begins mid-line. That rewind is its own line-start walk, and a lone
        // CR hides the boundary from an LF-only one.
        //
        // The scan window is deliberately bounded, so the opener has to sit
        // *inside* the last 4 KB for the answer to be `true` — this pads before
        // the opener, not after it.
        for (nl, form) in [("\n", "LF"), ("\r\n", "CRLF"), ("\r", "CR")] {
            let mut yaml = String::new();
            for i in 0..400 {
                yaml.push_str(&alloc::format!("pad{i}: value{nl}"));
            }
            let opener = yaml.len();
            yaml.push_str(&alloc::format!("opener: [1,{nl}  last]{nl}"));
            let bytes = yaml.as_bytes();
            assert!(
                opener > 4096,
                "{form}: opener must sit past the 4 KB rewind"
            );

            let index = YamlIndex::build(bytes).expect("parses");
            let root = index.root(bytes);
            let inside = yaml.rfind("last").expect("holds `last`");
            assert!(
                root.is_in_flow_context(inside),
                "{form}: `last` is inside the flow sequence opened on the line before"
            );
            assert!(
                !root.is_in_flow_context(opener),
                "{form}: the opener line's own start is not yet inside the flow"
            );
        }
    }

    #[test]
    fn is_in_flow_context_sees_an_opener_on_an_earlier_line() {
        // The scan walks back over line starts; with an LF-only walk a lone CR
        // hides the line boundary and the answer flips.
        for yaml in [
            b"a: [1,\n  2]\n".as_slice(),
            b"a: [1,\r\n  2]\r\n".as_slice(),
            b"a: [1,\r  2]\r",
        ] {
            let (index, text) = cursor_over(yaml);
            let root = index.root(text);
            let inside = text.iter().position(|&b| b == b'2').expect("holds `2`");
            assert!(
                root.is_in_flow_context(inside),
                "input {:?}",
                String::from_utf8_lossy(yaml)
            );
            assert!(!root.is_in_flow_context(0), "column 0 is outside any flow");
        }
    }

    // ========================================================================
    // Sequence-entry indicator (`- `) classification — #332
    // ========================================================================

    /// Cursor at the first document. The root is always the implicit document
    /// sequence, so this is the node a `yq` filter of `.` actually sees.
    #[track_caller]
    fn first_doc_cursor<'a, W: AsRef<[u64]>>(
        index: &'a YamlIndex<W>,
        yaml: &'a [u8],
    ) -> YamlCursor<'a, W> {
        let YamlValue::Sequence(docs) = index.root(yaml).value() else {
            panic!("root is always the document sequence");
        };
        let (cursor, _rest) = docs.uncons_cursor().expect("one document");
        cursor
    }

    /// JSON for the first document, asserting the buffered (`to_json`) and streaming
    /// (`stream_json`, what `yq -o json -I0` takes) emitters agree.
    #[track_caller]
    fn first_doc_json(yaml: &[u8]) -> String {
        let index = YamlIndex::build(yaml).expect("builds");
        let cursor = first_doc_cursor(&index, yaml);

        let buffered = cursor.to_json();
        let mut streamed = String::new();
        cursor
            .stream_json(&mut streamed, IndentSpec::COMPACT, false)
            .expect("streams");
        let what = String::from_utf8_lossy(yaml);
        assert_eq!(
            buffered, streamed,
            "buffered and streaming JSON differ for {what}"
        );
        buffered
    }

    /// A plain scalar beginning `- ` is only reachable where no block sequence can
    /// start: inside a flow collection, and as a same-line block mapping value. The
    /// input is invalid YAML (the strict validator rejects it) but the loader is
    /// lenient, and preserving the text beats silently dropping it (#332).
    #[test]
    fn test_dash_space_plain_scalar_content_is_preserved() {
        // Flow sequence — the shapes from the issue report
        assert_eq!(first_doc_json(b"[- x]\n"), r#"["- x"]"#);
        assert_eq!(first_doc_json(b"[- x, 1]\n"), r#"["- x",1]"#);
        assert_eq!(first_doc_json(b"[a, - b]\n"), r#"["a","- b"]"#);
        // Flow mapping value, and a flow sequence nested in a flow mapping
        assert_eq!(first_doc_json(b"{a: - x}\n"), r#"{"a":"- x"}"#);
        assert_eq!(first_doc_json(b"{a: [- x]}\n"), r#"{"a":["- x"]}"#);
        // Multi-line flow collection: the `-` is followed by a newline, so a
        // line-local text scan would misread this as a block sequence item
        assert_eq!(first_doc_json(b"[\n  - x\n]\n"), r#"["- x"]"#);
        // `- ` with nothing after it inside flow: trailing space is trimmed, so the
        // extent is the dash alone
        assert_eq!(first_doc_json(b"[- ]\n"), r#"["-"]"#);
        // Same-line block mapping value is NOT this rule's business any more: #325
        // made the parser emit a real block sequence there, exactly as the note this
        // replaces anticipated. Pinned in `test_inline_seq_as_mapping_value_*` below.
        assert_eq!(first_doc_json(b"key: - a\n"), r#"{"key":["a"]}"#);
    }

    /// A `- ` on a plain scalar's *continuation* line (as opposed to its first
    /// line, covered above) is ordinary content at any indent greater than the
    /// enclosing block's own indent, matching `yq`. The corpus's only case for
    /// this shape, AB8U, uses continuation indent exactly 1 - the parser used to
    /// treat that as the *only* valid indent and wrongly cut the scalar short
    /// (reparsing the `- ` line as a nested sequence) at indent 2 and deeper,
    /// which AB8U can never catch (#484, corpus-latent like #382 and #409).
    #[test]
    fn test_dash_continuation_at_any_indent_folds_into_plain_scalar() {
        // AB8U itself (continuation indent 1) must stay passing.
        assert_eq!(
            first_doc_json(b"- single multiline\n - sequence entry\n"),
            r#"["single multiline - sequence entry"]"#
        );
        // The bug's exact repro (indent 2), and deeper indents - none of these
        // should stop the fold.
        assert_eq!(first_doc_json(b"- x\n  - y\n"), r#"["x - y"]"#);
        assert_eq!(first_doc_json(b"- x\n   - y\n"), r#"["x - y"]"#);
        assert_eq!(first_doc_json(b"- x\n    - y\n"), r#"["x - y"]"#);
        assert_eq!(first_doc_json(b"- x\n     - y\n"), r#"["x - y"]"#);
        // Same shape as a mapping value.
        assert_eq!(
            first_doc_json(b"b:\n  - x\n    - y\n"),
            r#"{"b":["x - y"]}"#
        );
        // Regression guard: a genuinely nested sequence is unaffected, since it's
        // recognized immediately after an item's own `-`, not via continuation
        // folding.
        assert_eq!(first_doc_json(b"- - y\n"), r#"[["y"]]"#);
        assert_eq!(first_doc_json(b"- x\n- - y\n"), r#"["x",["y"]]"#);
    }

    /// A same-line block mapping value that is a bare sequence-entry indicator, with
    /// no content after it. The parser records an extent covering the `-` alone
    /// (trailing spaces are trimmed), so this decodes as the string `"-"` — where
    /// before #332 it was `null`, the same silent loss as `a: - x`.
    ///
    /// Pinned apart from the `- x` shapes because it is the one #325 is expected to
    /// flip: once the parser emits a real sequence for a same-line `- ` value, this
    /// becomes the empty item `{"a":[null]}`. `yq` rejects the input either way
    /// (`block sequence entries are not allowed in this context`).
    #[test]
    fn test_bare_dash_as_same_line_mapping_value_is_an_empty_item() {
        // Renamed and re-pinned by #325. #332 made these read back as the string
        // "-" so the byte would not be lost; #325 makes the same-line mapping value
        // a real block sequence, so the `-` is an *indicator* with an empty item
        // after it, not content. Nothing is dropped either way — the dash was never
        // a scalar to begin with (YAML 1.2 `ns-plain-first`) — and this now agrees
        // with `a: - x` on the line above it instead of splitting on whether the
        // item happens to be empty.
        assert_eq!(first_doc_json(b"a: - \n"), r#"{"a":[null]}"#);
        assert_eq!(first_doc_json(b"a: -\n"), r#"{"a":[null]}"#);
        assert_eq!(first_doc_json(b"a: -  \n"), r#"{"a":[null]}"#);
        assert_eq!(first_doc_json(b"a: -\t\n"), r#"{"a":[null]}"#);
        // The same `- ` on the *next* line is a real block sequence whose one item is
        // empty: a childless wrapper, which stays null. That is the discriminator's
        // other side, and it is why the parser must never record an end for a wrapper.
        assert_eq!(first_doc_json(b"a:\n  - \n"), r#"{"a":[null]}"#);
    }

    /// A `-` *not* followed by whitespace is an ordinary plain scalar in flow
    /// context and must keep decoding as one.
    #[test]
    fn test_dash_without_whitespace_stays_a_plain_scalar() {
        assert_eq!(first_doc_json(b"[-]\n"), r#"["-"]"#);
        assert_eq!(first_doc_json(b"{a: -}\n"), r#"{"a":"-"}"#);
        assert_eq!(first_doc_json(b"[-1, -2]\n"), "[-1,-2]");
        assert_eq!(first_doc_json(b"[-a]\n"), r#"["-a"]"#);
    }

    /// The other shape that reaches the childless `- ` branch: a genuine empty
    /// block sequence item, for which the parser records no end position. These
    /// must stay null — this is what the end-position discriminator protects.
    #[test]
    fn test_empty_block_sequence_items_are_null() {
        assert_eq!(first_doc_json(b"-\n"), "[null]");
        assert_eq!(first_doc_json(b"- \n"), "[null]");
        assert_eq!(first_doc_json(b"- # comment\n"), "[null]");
        assert_eq!(first_doc_json(b"a:\n  -\n  - y\n"), r#"{"a":[null,"y"]}"#);
        // An anchor before an inline `- ` used to leave the wrapper with neither a
        // child nor an end, so it reached this branch and read as null. #328 made
        // it a real nested sequence, so it now short-circuits at `is_container()`
        // long before the discriminator — kept as a pin that the two fixes compose.
        assert_eq!(first_doc_json(b"- &a - x\n"), r#"[["x"]]"#);
    }

    /// The empty-key arms of `parse_explicit_flow_mapping_entry`. #332 split what was
    /// one shared `set_bp_text_end(key_end)` into a call per arm so the nested-container
    /// arms could opt out; these two keep recording an end equal to the key's own start,
    /// which decodes as the empty key `""`.
    #[test]
    fn test_explicit_flow_key_with_no_key_is_empty() {
        // `?` then the value indicator — the `Some(b':')` arm
        assert_eq!(first_doc_json(b"[? : v]\n"), r#"[{"":"v"}]"#);
        // `?` then a terminator — the `Some(b',' | b']' | b'}')` arm
        assert_eq!(first_doc_json(b"[? , a]\n"), r#"[{"":null},"a"]"#);
        assert_eq!(first_doc_json(b"[? ]\n"), r#"[{"":null}]"#);
    }

    /// Ordinary block sequence items still unwrap to their content — the hot path
    /// the discriminator must not disturb.
    #[test]
    fn test_block_sequence_items_still_unwrap_to_their_content() {
        assert_eq!(first_doc_json(b"- x\n"), r#"["x"]"#);
        assert_eq!(first_doc_json(b"- x\n- y\n"), r#"["x","y"]"#);
        assert_eq!(first_doc_json(b"- - x\n"), r#"[["x"]]"#);
        assert_eq!(first_doc_json(b"- k: v\n"), r#"[{"k":"v"}]"#);
        assert_eq!(first_doc_json(b"-\n  a: b\n"), r#"[{"a":"b"}]"#);
        assert_eq!(first_doc_json(b"-\tx\n"), r#"["x"]"#);
    }

    /// `YamlElements` has three accessors and they used to open-code the `- ` test
    /// three different ways, with three different acceptance sets. They now all
    /// route through `value()`; this asserts they *agree*, so re-divergence fails a
    /// test instead of shipping (#332, and the same class of bug as #106).
    #[test]
    fn test_sequence_element_accessors_agree() {
        let inputs: &[&[u8]] = &[
            b"[- x, 1, - y]\n",
            b"[-, -1, - ]\n",
            b"- x\n- y\n- - z\n",
            b"-\n- y\n",
            b"- # c\n- y\n",
            b"a:\n  -\n  - y\n  - k: v\n",
            b"[\n  - x,\n  y\n]\n",
            b"- &a x\n- *a\n",
            // A quoted string element: hits `write_yaml_value_as_json`'s
            // direct-transcode-succeeds fast path for a quoted *value*
            // (#224).
            b"- \"q\"\n- y\n",
            // A mapping element with a quoted key: same fast path, for a
            // quoted *key* this time.
            b"- \"k\": v\n",
            // A mapping element whose key is an alias (not a `YamlValue::String`):
            // the non-string-key fallback branch (resolves via `key_string()`).
            b"- &a x\n- *a: v\n",
            // A nested sequence with 2+ items as a top-level element: hits
            // the comma-insertion branch for the second+ item of a *nested*
            // sequence.
            b"- - a\n  - b\n- y\n",
        ];
        for yaml in inputs {
            let index = YamlIndex::build(yaml).expect("builds");
            let doc = first_doc_cursor(&index, yaml);
            // Only sequence documents have elements to compare.
            let YamlValue::Sequence(elements) = doc.value() else {
                continue;
            };

            let mut via_uncons = Vec::new();
            let mut rest = elements;
            while let Some((value, next)) = rest.uncons() {
                via_uncons.push(write_yaml_value_as_json_string(value));
                rest = next;
            }

            let mut via_uncons_cursor = Vec::new();
            let mut rest = elements;
            while let Some((cursor, next)) = rest.uncons_cursor() {
                via_uncons_cursor.push(cursor.to_json());
                rest = next;
            }

            let via_get: Vec<String> = (0..via_uncons.len())
                .map(|i| {
                    write_yaml_value_as_json_string(
                        elements.get(i).expect("element index in range"),
                    )
                })
                .collect();

            let what = String::from_utf8_lossy(yaml);
            assert_eq!(
                via_uncons, via_uncons_cursor,
                "uncons vs uncons_cursor: {what}"
            );
            assert_eq!(via_uncons, via_get, "uncons vs get: {what}");
            assert!(
                elements.get(via_uncons.len()).is_none(),
                "get past the end returned a value for {what}"
            );
        }
    }

    /// A plain scalar that begins `- ` cannot be re-emitted bare: written under a
    /// `- ` item marker it would read back as a nested sequence. Before #332 no
    /// unquoted scalar could start that way, so this is a new obligation. The
    /// `Unquoted` branch's `starts_seq_entry` check is unconditional (not
    /// gated on "currently a block sequence item"), so it still quotes here
    /// even though these three sources are flow-style and — since #707 fixed
    /// flow-style preservation — now correctly stay flow on output instead of
    /// being forced to block. There is no block-style source spelling that
    /// parses to this same `Unquoted` value: `- - x` parses as a nested
    /// sequence, not a scalar, so the block-sequence-item collision this
    /// guards against is presently only reachable via flow-style sources.
    #[test]
    fn test_dash_space_plain_scalar_is_quoted_in_yaml_output() {
        for (yaml, expected) in [
            (&b"[- x]\n"[..], "[\"- x\"]"),
            (&b"{a: - x}\n"[..], "{a: \"- x\"}"),
            (&b"[- x, 1]\n"[..], "[\"- x\", 1]"),
        ] {
            let index = YamlIndex::build(yaml).expect("builds");
            let root = index.root(yaml);
            let mut out = String::new();
            root.stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
                .expect("streams");
            let what = String::from_utf8_lossy(yaml);
            assert_eq!(out, expected, "for {what}");

            // And the emitted YAML must read back as the same value.
            let round_tripped = first_doc_json(out.as_bytes());
            assert_eq!(
                round_tripped,
                first_doc_json(yaml),
                "round-trip changed {what}"
            );
        }
    }

    /// Flow-style sibling of `tests/yq_cli_tests.rs`'s
    /// `test_yaml_default_output_preserves_the_literal_tag`, which only
    /// covers the block-style key case (`!!str key: value`). A flow
    /// mapping's key has its own, separate
    /// `field.key_cursor().explicit_tag()` check in `stream_yaml_value`'s
    /// `indent_spaces == 0` arm - reached only by flow-style output, which
    /// the CLI's default YAML output never produces (`-I0` is remapped to
    /// `-I2` for YAML, matching real `yq`), so this calls `stream_yaml`
    /// directly instead of going through the CLI (#224).
    #[test]
    fn test_stream_yaml_flow_mapping_preserves_tagged_key() {
        let yaml = b"a: {!!str k: v}\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                let mut out = String::new();
                cursor
                    .stream_yaml(&mut out, IndentSpec::COMPACT, false)
                    .expect("streams");
                assert_eq!(out, "{!!str k: v}");
                return;
            }
        }
        panic!("Could not find value");
    }

    /// #4950: a YAML key over 128 bytes streams as `? key` with the `:` on a line of its own, in
    /// the spelling it was written in; the anchor of a container value stays on the `:` line and
    /// the first entry starts below it. Streaming the mapping directly (not through the CLI)
    /// keeps the writer's coverage in-process.
    #[test]
    fn test_stream_yaml_long_key_is_an_explicit_key_4950() {
        let long = "k".repeat(140);
        let cases = [
            (
                format!("m:\n  {long}: 1\n  b: 2\n"),
                format!("? {long}\n: 1\nb: 2"),
            ),
            (
                format!("m:\n  \"{long}\": 1\n"),
                format!("? \"{long}\"\n: 1"),
            ),
            (format!("m:\n  '{long}': 1\n"), format!("? '{long}'\n: 1")),
            (
                format!("m:\n  {long}:\n    a: 1\n"),
                format!("? {long}\n: a: 1"),
            ),
            (
                format!("m:\n  {long}: &x\n    a: 1\n"),
                format!("? {long}\n: &x\n  a: 1"),
            ),
            (
                format!("m:\n  {}: 1\n", "k".repeat(128)),
                format!("{}: 1", "k".repeat(128)),
            ),
        ];
        for (yaml, expected) in cases {
            let index = YamlIndex::build(yaml.as_bytes()).unwrap();
            let root = index.root(yaml.as_bytes());
            let YamlValue::Mapping(fields) = first_doc(root) else {
                panic!("{yaml:?}: not a mapping");
            };
            let field = fields.into_iter().next().expect("one field");
            let mut out = String::new();
            field
                .value_cursor()
                .stream_yaml(
                    &mut out,
                    IndentSpec {
                        width: 2,
                        unit: ' ',
                    },
                    false,
                )
                .expect("streams");
            assert_eq!(out, expected, "{yaml:?}");
        }
    }

    /// Direct coverage for `DocumentCursor::stream_yaml`'s `YamlCursor`
    /// delegation. Its only production caller (`GenericResult::stream_yaml`'s
    /// `OneCursor`/`ManyCursor` arms, `eval_generic.rs`) switched to
    /// `stream_yaml_as_document` for #793a (a navigated container keeps its
    /// own trailing comment, unlike a navigated scalar) - this pins the
    /// bare, no-own-comment contract directly (trait-qualified, same
    /// pattern as `test_stream_yaml_flow_mapping_preserves_tagged_key`
    /// above for the inherent method), since nothing else reaches it
    /// anymore.
    #[test]
    fn test_document_cursor_stream_yaml_trait_delegation_drops_own_comment() {
        let yaml = b"a: [1, 2, 3] # trailing\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                let mut out = String::new();
                DocumentCursor::stream_yaml(&cursor, &mut out, IndentSpec::COMPACT, false)
                    .expect("streams");
                assert_eq!(out, "[1, 2, 3]");
                return;
            }
        }
        panic!("Could not find value");
    }

    /// #2640: YAML declares it has no delimiter checks, and that claim is
    /// only sound while every one of them is the `true`-returning default --
    /// so this checks both halves. First the defaults, at every node of a
    /// document that mixes block and flow collections, at that node's real
    /// position and at the extremes, for every `expected` byte. Then that the
    /// helpers which feed a check no longer resolve a position for it, counted
    /// directly (`TEXT_POSITION_CALLS`) rather than inferred from a cache; a
    /// control asserts a real `text_position()` does move the counter, so
    /// "unchanged" cannot be vacuous. Each of the three guards was removed in
    /// turn to confirm this fails.
    #[test]
    fn yaml_has_no_delimiter_checks_2640() {
        fn has_checks<C: DocumentCursor>(_: &C) -> bool {
            C::HAS_DELIMITER_CHECKS
        }
        fn calls() -> usize {
            TEXT_POSITION_CALLS.with(core::cell::Cell::get)
        }
        // Every node: the root, children, siblings, recursively.
        fn visit<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>, seen: &mut usize) {
            *seen += 1;
            let at = cursor.text_position().unwrap_or(0);
            for pos in [0, at, usize::MAX] {
                for expected in [None, Some(b','), Some(b':'), Some(b'}'), Some(b'x')] {
                    assert!(
                        cursor.preceding_delimiter_ok(pos, expected),
                        "{pos} {expected:?}"
                    );
                }
                assert!(cursor.trailing_element_gap_ok(pos, b']'), "{pos}");
                assert!(cursor.trailing_element_gap_ok(pos, b'}'), "{pos}");
                assert!(cursor.following_colon_ok(pos), "{pos}");
            }
            assert!(cursor.container_gap_ok(b']'));
            assert!(cursor.container_gap_ok(b'}'));
            let mut child = cursor.first_child();
            while let Some(c) = child {
                visit(c, seen);
                child = c.next_sibling();
            }
        }
        let rich = b"a: 1\nb: [1, 2, {c: d}]\ne:\n  - x\n  - y: z\n  - [p, q]\nf: {g: h, i: [j]}\n";
        let index = YamlIndex::build(rich).unwrap();
        let root = index.root(rich);
        assert!(!has_checks(&root), "YAML declares no delimiter checks");
        let mut seen = 0;
        visit(root, &mut seen);
        assert!(seen > 20, "the sweep reached {seen} nodes");

        // The array side: park nothing, just count.
        let yaml = b"- 1\n- 2\n- 3\n";
        let index = YamlIndex::build(yaml).unwrap();
        let YamlValue::Sequence(elements) = first_doc(index.root(yaml)) else {
            panic!("expected a sequence"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the fixture above is a block sequence (#2640)"
        };
        let (first, rest) = elements.uncons_cursor().expect("first");
        let (second, _) = rest.uncons_cursor().expect("second");
        let before = calls();
        assert!(first.element_gap_ok(true));
        assert!(second.element_gap_ok(false));
        assert!(crate::jq::document::trailing_element_gap_ok(&second, b']'));
        assert_eq!(
            calls(),
            before,
            "a delimiter check resolved a position it never reads"
        );
        let _ = second.text_position();
        assert_eq!(
            calls(),
            before + 1,
            "control: a real text_position is counted"
        );

        // The object arm: a member's value feeds `value_delimiter_ok` through
        // `delimiters_ok`, which falls back to the value cursor's
        // `text_position()` when the value carries no text start (YAML's never
        // does).
        let yaml = b"a: 1\nb: 2\nc: 3\n";
        let index = YamlIndex::build(yaml).unwrap();
        let YamlValue::Mapping(fields) = first_doc(index.root(yaml)) else {
            panic!("expected a mapping"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the fixture above is a block mapping (#2640)"
        };
        let (a, rest) = DocumentFields::uncons(&fields).expect("a");
        let (b, _) = DocumentFields::uncons(&rest).expect("b");
        let before = calls();
        assert!(a.delimiters_ok::<YamlFields<'_, Vec<u64>>>(true));
        assert!(b.delimiters_ok::<YamlFields<'_, Vec<u64>>>(false));
        assert_eq!(
            calls(),
            before,
            "a member's delimiter check resolved a position it never reads"
        );
        let _ = b.value_cursor.text_position();
        assert_eq!(
            calls(),
            before + 1,
            "control: a real text_position is counted"
        );
    }

    /// Direct coverage for the stripped `line_comment` getter (issue #710)
    /// and its `DocumentCursor` trait delegation. Both lost their only
    /// caller when the `line_comment` jq builtin switched to
    /// `line_comment_checked`, which distinguishes "absent" from "invalid
    /// UTF-8" where this getter collapses both to `None` (issue #797) -
    /// pinned directly here since nothing in the CLI reaches either form
    /// anymore.
    #[test]
    fn test_line_comment_getter_and_trait_delegation_direct() {
        let yaml = b"a: 1 # keep this\nb: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let root = index.root(yaml);
        if let YamlValue::Mapping(fields) = first_doc(root) {
            if let Some(field) = fields.into_iter().next() {
                let cursor = field.value_cursor();
                assert_eq!(cursor.line_comment(), Some("keep this"));
                assert_eq!(
                    DocumentCursor::line_comment(&cursor),
                    Some("keep this".to_string())
                );
                return;
            }
        }
        panic!("Could not find value");
    }

    /// Write a YAML value as JSON from a bare `YamlValue` with no cursor of its
    /// own — e.g. one already extracted via `YamlElements::uncons`/`get`.
    ///
    /// No production call site reaches this (#224, #5951): every real path
    /// recurses via a cursor instead (`YamlElements::uncons_cursor` +
    /// `YamlCursor::write_json_to`), since a node's own tag lives on its
    /// `bp_pos`, which a bare `YamlValue` has already lost. It is the
    /// value-only half of `test_sequence_element_accessors_agree`, which asserts
    /// `uncons`/`get`/`uncons_cursor` all produce identical JSON (#332).
    fn write_yaml_value_as_json<W: AsRef<[u64]>>(output: &mut String, value: YamlValue<'_, W>) {
        match value {
            YamlValue::Null => output.push_str("null"),
            YamlValue::String(s) => {
                // Direct transcoding optimization (avoids intermediate allocation for quoted strings)
                match write_yaml_string_to_json(output, &s) {
                    Ok(true) => {} // Written directly as JSON string
                    Ok(false) => {
                        if let Ok(str_val) = s.as_str() {
                            if s.is_unquoted() {
                                // Plain scalar - resolve per the core schema.
                                // `false`: this function takes a bare `YamlValue`
                                // with no `YamlIndex` to read #996's
                                // `canonicalize_numbers` flag from, and per this
                                // function's own doc comment has no production
                                // call site to matter for anyway (test-only).
                                write_yaml_scalar_as_json(output, &str_val, false);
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
                    field.value_cursor().write_json_to(output);
                }
                output.push('}');
            }
            YamlValue::Sequence(elements) => {
                output.push('[');
                let mut first = true;
                let mut rest = elements;
                // `uncons_resolved_cursor`, not `uncons_cursor` (#835): see the
                // matching comment in `stream_json_value`'s `Sequence` arm -
                // `write_json_to` (called below) has the same unresolved
                // `explicit_tag()` dependency in its own String arm.
                while let Some((cursor, next)) = rest.uncons_resolved_cursor() {
                    if !first {
                        output.push(',');
                    }
                    first = false;
                    rest = next;
                    // A child element does have a cursor even though this
                    // function's own top-level `value` doesn't - use it so a
                    // nested element's tag isn't lost either.
                    cursor.write_json_to(output);
                }
                output.push(']');
            }
            YamlValue::Alias { target, .. } => {
                if let Some(target_cursor) = target {
                    target_cursor.write_json_to(output);
                } else {
                    output.push_str("null");
                }
            }
            YamlValue::Error(_) => output.push_str("null"),
        }
    }

    /// Helper: render a `YamlValue` as JSON, matching `to_json`'s output.
    fn write_yaml_value_as_json_string<W: AsRef<[u64]>>(value: YamlValue<'_, W>) -> String {
        let mut out = String::new();
        write_yaml_value_as_json(&mut out, value);
        out
    }

    /// #4987: the index decides whether a mapping's rendering lists a `<<` source spelled in place. By default it
    /// does (the library view `succinctly jq` over YAML reads); after `render_merges_through_aliases_only` it
    /// expands only an alias, as yq's `-o json` does, while a lookup and the iteration still see every source.
    #[test]
    fn test_render_merges_through_aliases_only_4987() {
        let yaml: &[u8] = b"a: &a {x: 1}\nitem:\n  <<: [*a, {q: 2}]\n  k: 0\n";
        let read = |aliases_only: bool| {
            let mut index = YamlIndex::build(yaml).expect("builds");
            if aliases_only {
                index.render_merges_through_aliases_only();
            }
            let YamlValue::Mapping(root) = first_doc(index.root(yaml)) else {
                panic!("root document must be a mapping");
            };
            let rendered = write_yaml_value_as_json_string(root.find("item").expect("item"));
            let YamlValue::Mapping(item) = root.find("item").expect("item") else {
                panic!("item must be a mapping");
            };
            let has_q = item.find("q").is_some();
            let iterated: Vec<String> = item.map(|f| f.key().key_string().into_owned()).collect();
            (rendered, iterated, has_q)
        };
        let (rendered, iterated, has_q) = read(false);
        assert_eq!(rendered, r#"{"q":2,"x":1,"k":0}"#);
        assert_eq!(iterated, ["x", "q", "k"]);
        assert!(has_q);
        let (rendered, iterated, has_q) = read(true);
        assert_eq!(rendered, r#"{"x":1,"k":0}"#);
        assert_eq!(iterated, ["x", "q", "k"]);
        assert!(has_q);
    }

    // ========================================================================
    // Merge keys (`<<: *anchor`) — issue #171
    //
    // Expected outputs below were captured directly from mikefarah/yq v4.53.3
    // (the pinned golden oracle, `tests/data/yq-golden/YQ_VERSION`) run
    // without `--yaml-fix-merge-anchor-to-spec`, since that's the default
    // (unflagged) invocation `succinctly yq` is meant to match. That flag's
    // absence is exactly why "own key wins" isn't a fixed rule below — see
    // `resolve_merge_keys`'s doc comment for the actual rule.
    // ========================================================================

    #[test]
    fn test_merge_key_basic_expansion() {
        let yaml = b"default: &default\n  a: 1\nitem:\n  <<: *default\n  b: 2\n";
        assert_eq!(
            first_doc_json(yaml),
            r#"{"default":{"a":1},"item":{"a":1,"b":2}}"#
        );
    }

    #[test]
    fn test_merge_key_own_field_after_wins() {
        let yaml =
            b"default: &default\n  a: 1\n  b: original\nitem:\n  <<: *default\n  b: override\n";
        let index = YamlIndex::build(yaml).expect("builds");
        let YamlValue::Mapping(root) = first_doc(index.root(yaml)) else {
            panic!("root document must be a mapping");
        };
        let Some(YamlValue::Mapping(item)) = root.find("item") else {
            panic!("item must be a mapping");
        };
        assert_eq!(
            item.find("b").and_then(|v| v.as_str().map(Cow::into_owned)),
            Some("override".to_string())
        );
    }

    #[test]
    fn test_merge_key_own_field_before_loses_to_merge() {
        // Empirically surprising but matches yq's default (non-spec) behavior:
        // a merge key always overwrites in the order it's textually applied,
        // with no special priority for the mapping's own keys.
        let yaml =
            b"default: &default\n  a: 1\n  b: original\nitem:\n  b: own_first\n  <<: *default\n";
        assert_eq!(
            first_doc_json(yaml),
            r#"{"default":{"a":1,"b":"original"},"item":{"b":"original","a":1}}"#
        );
    }

    #[test]
    fn test_merge_key_multiple_sources_earlier_wins_value() {
        // `<<: [*a1, *a2]`: a1 is listed first so it must win the "common"
        // conflict, but a2's unique key still claims the earlier position.
        let yaml = b"a1: &a1\n  common: from_a1\n  x: 1\na2: &a2\n  common: from_a2\n  y: 2\nitem:\n  <<: [*a1, *a2]\n  z: 3\n";
        assert_eq!(
            first_doc_json(yaml),
            r#"{"a1":{"common":"from_a1","x":1},"a2":{"common":"from_a2","y":2},"item":{"common":"from_a1","y":2,"x":1,"z":3}}"#
        );
    }

    #[test]
    fn test_merge_key_duplicate_keys_last_wins() {
        // Two separate `<<:` entries (not a list): the later one wins on
        // conflict, same as ordinary duplicate mapping keys (#174).
        let yaml = b"a1: &a1\n  common: from_a1\n  x: 1\na2: &a2\n  common: from_a2\n  y: 2\nitem:\n  <<: *a1\n  <<: *a2\n  z: 3\n";
        assert_eq!(
            first_doc_json(yaml),
            r#"{"a1":{"common":"from_a1","x":1},"a2":{"common":"from_a2","y":2},"item":{"common":"from_a2","x":1,"y":2,"z":3}}"#
        );
    }

    #[test]
    fn test_merge_key_quoted_still_merges() {
        // yq merges even a quoted "<<" key — not spec-compliant (only a
        // plain unquoted scalar resolves to the merge type) but that's the
        // pinned oracle's actual behavior.
        let yaml = b"default: &default\n  a: 1\nitem:\n  \"<<\": *default\n  b: 2\n";
        assert_eq!(
            first_doc_json(yaml),
            r#"{"default":{"a":1},"item":{"a":1,"b":2}}"#
        );
    }

    #[test]
    fn test_merge_key_inline_mapping_value() {
        let yaml = b"item:\n  <<: {a: 1, b: 2}\n  c: 3\n";
        assert_eq!(first_doc_json(yaml), r#"{"item":{"a":1,"b":2,"c":3}}"#);
    }

    #[test]
    fn test_merge_key_invalid_value_is_silently_ignored() {
        for yaml in [
            &b"item:\n  <<:\n  b: 2\n"[..],   // null merge value
            &b"item:\n  <<: 5\n  b: 2\n"[..], // scalar merge value
        ] {
            assert_eq!(
                first_doc_json(yaml),
                r#"{"item":{"b":2}}"#,
                "for {:?}",
                String::from_utf8_lossy(yaml)
            );
        }
    }

    #[test]
    fn test_merge_key_source_own_merge_key_not_recursively_expanded() {
        // `mid` merges `base` but is itself merged verbatim into `item`: its
        // own literal (unexpanded) "<<" key is copied over, not recursively
        // resolved — matches `yq '.item'` queried directly (merge is one
        // level deep only).
        //
        // Known divergence: real yq's *whole-document* render (`yq -o json
        // '.'`) instead shows `item` fully resolved to `{"x":1,"y":2,"z":3}`
        // with no literal `<<` — an artifact of yq mutating the shared,
        // anchor-backed node in place the first time it visits `mid` during
        // top-to-bottom traversal, so a later alias copy inherits the
        // already-resolved form. That's traversal-order-dependent state
        // succinctly's semi-index deliberately doesn't replicate: every
        // lookup here is a pure, local read with no cross-node mutation, so
        // `.item` gives the same answer whether queried alone or as part of
        // `.`.
        let yaml =
            b"base: &base\n  x: 1\nmid: &mid\n  <<: *base\n  y: 2\nitem:\n  <<: *mid\n  z: 3\n";
        let index = YamlIndex::build(yaml).expect("builds");
        let YamlValue::Mapping(root) = first_doc(index.root(yaml)) else {
            panic!("root document must be a mapping");
        };

        let Some(item_value) = root.find("item") else {
            panic!("item not found");
        };
        assert_eq!(
            write_yaml_value_as_json_string(item_value),
            r#"{"<<":{"x":1},"y":2,"z":3}"#
        );

        // `mid` resolves its *own* merge key fine when read directly.
        let Some(mid_value) = root.find("mid") else {
            panic!("mid not found");
        };
        assert_eq!(
            write_yaml_value_as_json_string(mid_value),
            r#"{"x":1,"y":2}"#
        );
    }

    #[test]
    fn test_merge_key_inside_sequence_item() {
        let yaml = b"default: &default\n  a: 1\nitems:\n  - <<: *default\n    b: 2\n";
        assert_eq!(
            first_doc_json(yaml),
            r#"{"default":{"a":1},"items":[{"a":1,"b":2}]}"#
        );
    }

    #[test]
    fn test_merge_key_keys_builtin_reflects_merge() {
        let yaml = b"default: &default\n  a: 1\nitem:\n  <<: *default\n  b: 2\n";
        let index = YamlIndex::build(yaml).expect("builds");
        let YamlValue::Mapping(root) = first_doc(index.root(yaml)) else {
            panic!("root document must be a mapping");
        };
        let Some(YamlValue::Mapping(item)) = root.find("item") else {
            panic!("item must be a mapping");
        };
        assert_eq!(
            item.keys().expect("decodable keys"),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(item.len(), 2);
        assert!(!item.is_empty());
    }

    // ========================================================================
    // YAML output preserves merge keys, anchors, and aliases verbatim on an
    // untouched mapping — issue #712. Expected strings captured directly
    // from mikefarah/yq v4.53.3 (same oracle as the merge-key tests above),
    // including the `!!merge` tag real yq emits that the issue text itself
    // omitted.
    // ========================================================================

    #[test]
    fn test_stream_yaml_merge_key_preserved_not_expanded_712() {
        let yaml = b"default: &d\n  a: 1\nitem:\n  <<: *d\n  b: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "default: &d\n  a: 1\nitem:\n  !!merge <<: *d\n  b: 2");
    }

    #[test]
    fn test_stream_yaml_merge_key_preserved_flow_style_712() {
        // Forcing flow output (indent_spaces = 0) must still tag and preserve
        // the merge key, not just the default block-style path.
        let yaml = b"default: &d\n  a: 1\nitem:\n  <<: *d\n  b: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::COMPACT, false)
            .unwrap();
        assert_eq!(out, "{default: &d {a: 1}, item: {!!merge <<: *d, b: 2}}");
    }

    #[test]
    fn test_stream_yaml_scalar_anchor_alias_round_trip_712() {
        let yaml = b"a: &x 1\nb: *x\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "a: &x 1\nb: *x");
    }

    #[test]
    fn test_stream_yaml_anchored_sequence_item_round_trip_712() {
        let yaml = b"items:\n  - &x\n    a: 1\n  - *x\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "items:\n  - &x\n    a: 1\n  - *x");
    }

    #[test]
    fn test_stream_yaml_quoted_merge_key_not_tagged_712() {
        // A quoted "<<" is an ordinary string key (not merge syntax) even
        // though `resolve_merge_keys`'s field-lookup path still merges it
        // (`test_merge_key_quoted_still_merges` above) — output tagging and
        // field-resolution are governed by different, deliberately
        // divergent rules (matches real yq's own inconsistency here).
        let yaml = b"item:\n  \"<<\": 5\n  b: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let mut out = String::new();
        index
            .root(yaml)
            .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
            .unwrap();
        assert_eq!(out, "item:\n  \"<<\": 5\n  b: 2");
    }

    /// #1615 review follow-up: a failure of the *writer* must surface as
    /// [`StreamFailure::Fmt`], never as a decode failure.
    ///
    /// Every `out.write_*` inside `stream_yaml_string_to_json` used to
    /// `map_err(|_| YamlStringError::InvalidUtf8)`. That was harmless while
    /// both ends collapsed into a message-less `fmt::Error` -- but once #1615
    /// gave the error a user-visible message, the same mapping turned a broken
    /// pipe into `Error: invalid UTF-8 in string`, blaming a perfectly valid
    /// document for the reader hanging up.
    ///
    /// Uses a writer that fails after a fixed prefix rather than a real pipe,
    /// so the failure lands *inside* a quoted scalar deterministically.
    #[test]
    fn test_writer_failure_is_not_a_decode_failure_1615() {
        struct FailsAfter(usize);
        impl core::fmt::Write for FailsAfter {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                if s.len() > self.0 {
                    return Err(core::fmt::Error);
                }
                self.0 -= s.len();
                Ok(())
            }
        }

        // Every scalar decodes fine, so any `Decode` here is fabricated.
        let yaml = b"a: \"a quoted value\"\nb: \"another \\t quoted value\"\n";
        let index = YamlIndex::build(yaml).unwrap();
        let cursor = index.root(yaml);

        // Sweep the cutoff so the failure lands at many different points,
        // including inside both the plain and the escape-bearing scalar.
        let mut saw_fmt = false;
        for budget in 0..40 {
            match cursor.stream_json(&mut FailsAfter(budget), IndentSpec::COMPACT, false) {
                Err(StreamFailure::Fmt) => saw_fmt = true,
                Err(StreamFailure::Decode(e)) => {
                    panic!("writer failure at budget {budget} reported as a decode failure: {e:?}")
                }
                Ok(()) => {}
            }
        }
        assert!(saw_fmt, "the sweep must actually exercise a writer failure");
    }

    #[test]
    fn test_stream_yaml_merge_key_field_access_unaffected_712() {
        // Output preservation must not change what `find` resolves through
        // a merge — only whole-mapping re-serialization changed.
        let yaml = b"default: &d\n  a: 1\nitem:\n  <<: *d\n  b: 2\n";
        let index = YamlIndex::build(yaml).unwrap();
        let YamlValue::Mapping(root) = first_doc(index.root(yaml)) else {
            panic!("root document must be a mapping");
        };
        let Some(YamlValue::Mapping(item)) = root.find("item") else {
            panic!("item must be a mapping");
        };
        let Some(a_value) = item.find("a") else {
            panic!("field access through the merge must still resolve");
        };
        assert_eq!(write_yaml_value_as_json_string(a_value), "1");
    }

    #[test]
    fn test_stream_yaml_sequence_preserves_anchor_alias_712() {
        // `stream_yaml_sequence` (--slurp path) must mirror `stream_yaml_value`'s
        // Sequence-arm anchor handling, per its own doc comment's parity claim.
        // Each slurped document is independently indexed/validated (an alias
        // can't cross documents), so each carries its own self-contained
        // anchor/alias pair.
        let bytes_a = b"a: &x 1\nc: *x\n".to_vec();
        let index_a = YamlIndex::build(&bytes_a).unwrap();
        let bytes_b = b"b: &y 2\nd: *y\n".to_vec();
        let index_b = YamlIndex::build(&bytes_b).unwrap();

        let cursor_a = index_a.root(&bytes_a).first_child().unwrap();
        let cursor_b = index_b.root(&bytes_b).first_child().unwrap();

        let mut out = String::new();
        stream_yaml_sequence([cursor_a, cursor_b], &mut out, 0, 2, ' ', false).unwrap();
        // Each mapping item renders in real yq's "compact" form (#785): `- `
        // shares its line with the mapping's own first field, rather than a
        // bare `-` deferring the whole mapping to an indented line - now
        // mirroring `stream_yaml_value`'s Sequence arm exactly, including its
        // `.style() != "flow"` gate (a pre-existing parity gap this also
        // closed). The anchor/alias preservation itself is what's under test
        // here.
        assert_eq!(out, "- a: &x 1\n  c: *x\n- b: &y 2\n  d: *y");
    }

    // =========================================================================
    // Inline block sequence as a mapping value (#325)
    // =========================================================================
    // `a: - x` is invalid YAML (test-suite case 5U3A: a block sequence may not
    // begin on the same line as its parent mapping key) and the opt-in strict
    // validator rejects it. The loader does minimal validation by design, so it
    // parses the obvious extension instead of silently discarding the content,
    // which is what it used to do -- `a: - x` read back as `{"a":null}`.

    // These reuse #332's `first_doc_json` above, which additionally asserts that the
    // buffered and streaming JSON writers agree, rather than adding a second helper.

    #[test]
    fn test_inline_seq_as_mapping_value_keeps_content() {
        // The #325 repro: `x` used to be silently dropped.
        assert_eq!(first_doc_json(b"a: - x\n"), r#"{"a":["x"]}"#);
        // Extra spaces before the `-` must not change the result.
        assert_eq!(first_doc_json(b"a:   - x\n"), r#"{"a":["x"]}"#);
        // A sibling entry after it still parses.
        assert_eq!(first_doc_json(b"a: - x\nb: 1\n"), r#"{"a":["x"],"b":1}"#);
        // No trailing newline.
        assert_eq!(first_doc_json(b"a: - x"), r#"{"a":["x"]}"#);
    }

    #[test]
    fn test_inline_seq_as_mapping_value_item_shapes() {
        // Nested inline sequence.
        assert_eq!(first_doc_json(b"a: - - x\n"), r#"{"a":[["x"]]}"#);
        // Compact mapping as the item.
        assert_eq!(first_doc_json(b"a: - k: v\n"), r#"{"a":[{"k":"v"}]}"#);
        // Bare `-` is an empty item, not the scalar "-": per YAML 1.2
        // `ns-plain-first` a `-` before whitespace or end-of-input is always the
        // sequence-entry indicator and never starts a plain scalar.
        assert_eq!(first_doc_json(b"a: -\n"), r#"{"a":[null]}"#);
        assert_eq!(first_doc_json(b"a: -"), r#"{"a":[null]}"#);
        assert_eq!(first_doc_json(b"a: -\r\n"), r#"{"a":[null]}"#);
    }

    #[test]
    fn test_inline_seq_continuation_line_joins_same_sequence() {
        // 5U3A. The sequence is registered at the actual column of the `-`
        // (5 here), so the next line's `-` at the same column is a sibling item
        // rather than a new nested sequence. Registering it at `indent + 2`
        // would produce {"key":[["a"],["b"]]} or worse.
        assert_eq!(
            first_doc_json(b"key: - a\n     - b\n"),
            r#"{"key":["a","b"]}"#
        );
        assert_eq!(
            first_doc_json(b"key: - a\n     - b\n     - c\n"),
            r#"{"key":["a","b","c"]}"#
        );
    }

    #[test]
    fn test_inline_seq_as_explicit_value() {
        // `parse_value`'s dash arm used to be a no-op, so the nested item's
        // content was dropped: `: - - x` read back as {"k":[null]}.
        assert_eq!(first_doc_json(b"? k\n: - - x\n"), r#"{"k":[["x"]]}"#);
        assert_eq!(first_doc_json(b"? k\n: - k2: v\n"), r#"{"k":[{"k2":"v"}]}"#);
        // Single-level explicit value was already correct; keep it that way.
        assert_eq!(first_doc_json(b"? k\n: - x\n"), r#"{"k":["x"]}"#);
    }

    #[test]
    fn test_bare_dash_as_explicit_key_is_an_empty_item() {
        // The last shape #325's acceptance criteria name, and the only one that
        // exercises the *key* side. `? -` is a non-scalar key — a one-item
        // sequence whose item is empty — reached through `parse_explicit_key`,
        // which delegates to the same `parse_sequence_item` every arm this issue
        // touched now calls. So this is the regression guard on that shared
        // helper from the one direction the value-side tests above cannot reach.
        //
        // The key renders as `""` because neither succinctly nor `yq` has a JSON
        // spelling for a non-scalar key, so both collapse it (#172); the point
        // here is that the *entry survives at all*, which is what the sibling
        // `- ` shapes used to lose. Expectations are mikefarah/yq v4.53.3, which
        // agrees byte-for-byte on every case below.
        assert_eq!(first_doc_json(b"? -\n: v\n"), r#"{"":"v"}"#);
        // No trailing newline: the `-` is the last byte of the key's line, so
        // `is_seq_indicator_next`'s end-of-input arm is what keeps it an
        // indicator rather than a scalar.
        assert_eq!(first_doc_json(b"? -\n: v"), r#"{"":"v"}"#);
        // No value at all — the key still stands, with a null value.
        assert_eq!(first_doc_json(b"? -\n"), r#"{"":null}"#);
        // Bare dash on *both* sides: an empty item as the key, and the value is
        // the `{"a":[null]}` shape from `test_inline_seq_as_mapping_value_*`.
        assert_eq!(first_doc_json(b"? -\n: -\n"), r#"{"":[null]}"#);
        // All three YAML 1.2 §5.4 line breaks reach the same reading.
        assert_eq!(first_doc_json(b"? -\r\n: v\r\n"), r#"{"":"v"}"#);
    }

    #[test]
    fn test_dash_in_mapping_value_non_sequence_cases_unchanged() {
        // A `-` NOT followed by whitespace starts a plain scalar as usual.
        assert_eq!(first_doc_json(b"a: -1\n"), r#"{"a":-1}"#);
        assert_eq!(first_doc_json(b"a: -x\n"), r#"{"a":"-x"}"#);
        // Quoting forces the scalar reading.
        assert_eq!(first_doc_json(b"a: \"- x\"\n"), r#"{"a":"- x"}"#);
        assert_eq!(first_doc_json(b"a: '- x'\n"), r#"{"a":"- x"}"#);
        // In flow context the byte after `-` is `}`, so it stays a scalar.
        assert_eq!(first_doc_json(b"{a: -}\n"), r#"{"a":"-"}"#);
    }

    #[test]
    fn test_double_anchor_before_nested_dash_keeps_content() {
        // The one shape that actually reaches `parse_value`'s dash arm. Every other
        // caller either dispatches only on `{`/`[` or intercepts the `-` first; it
        // takes an anchor between the two dashes to slip past, and *two* anchors at
        // that, because `parse_value`'s prologue consumes one before dispatching.
        // With that arm still a no-op the item's content was silently dropped.
        assert_eq!(first_doc_json(b"- &a &b - x\n"), r#"[["x"]]"#);
        // One anchor is intercepted upstream and never reaches the arm; pinned so a
        // future change to the prologue cannot silently move which path handles it.
        assert_eq!(first_doc_json(b"- &a - x\n"), r#"[["x"]]"#);
    }

    #[test]
    fn test_valid_block_sequence_spellings_still_correct() {
        // The two legal spellings must be unaffected by the lenient inline path.
        assert_eq!(first_doc_json(b"a:\n  - x\n"), r#"{"a":["x"]}"#);
        assert_eq!(first_doc_json(b"a:\n- x\n"), r#"{"a":["x"]}"#);
        assert_eq!(first_doc_json(b"a:\n  - x\n  - y\n"), r#"{"a":["x","y"]}"#);
        // Empty first item on its own line is still null.
        assert_eq!(first_doc_json(b"a:\n  -\n  - y\n"), r#"{"a":[null,"y"]}"#);
        // Top-level nested sequences.
        assert_eq!(first_doc_json(b"- - x\n- y\n"), r#"[["x"],"y"]"#);
    }

    #[test]
    fn test_inline_seq_as_compact_mapping_value_keeps_content() {
        // `parse_compact_mapping_entry`'s own inline-value branch didn't get the
        // #325 dash-sequence dispatch that its siblings (`parse_mapping_entry`,
        // `parse_explicit_value`, `parse_value`) did, so a compact mapping's own
        // same-line dash value fell through to `parse_inline_value` and read back
        // as the scalar `"- x"` instead of the sequence `["x"]` — the same bug
        // #325 fixed, one level deeper.
        assert_eq!(first_doc_json(b"- a: - x\n"), r#"[{"a":["x"]}]"#);
        // Bare dash is an empty item, matching the top-level case.
        assert_eq!(first_doc_json(b"- a: -\n"), r#"[{"a":[null]}]"#);
        // Nested inline sequence and compact mapping as the item.
        assert_eq!(first_doc_json(b"- a: - - x\n"), r#"[{"a":[["x"]]}]"#);
        assert_eq!(first_doc_json(b"- a: - k: v\n"), r#"[{"a":[{"k":"v"}]}]"#);
        // A continuation line at the same column joins the same sequence.
        assert_eq!(
            first_doc_json(b"- a: - x\n     - y\n"),
            r#"[{"a":["x","y"]}]"#
        );
        // A sibling entry in the same compact mapping still parses.
        assert_eq!(
            first_doc_json(b"- a: - x\n  b: 2\n"),
            r#"[{"a":["x"],"b":2}]"#
        );
        // A `-` not followed by whitespace, and an alias, are unaffected.
        assert_eq!(first_doc_json(b"- a: -1\n"), r#"[{"a":-1}]"#);
        assert_eq!(first_doc_json(b"- a: -x\n"), r#"[{"a":"-x"}]"#);
        assert_eq!(
            first_doc_json(b"- b: &anc 1\n- a: *anc\n"),
            r#"[{"b":1},{"a":1}]"#
        );
    }

    /// [`format_float_yq_yaml`]'s YAML-output convention: shares
    /// [`format_float_yq`]'s scientific-notation threshold exactly, but
    /// drops the forced decimal point for everyday magnitudes -- issue
    /// #949. Mirrors `test_format_float_yq_997` in `output.rs`, which pins
    /// the JSON-output sibling's identical threshold with a forced point.
    #[test]
    fn test_format_float_yq_yaml_949() {
        assert_eq!(format_float_yq_yaml(0.0), "0");
        assert_eq!(format_float_yq_yaml(-0.0), "-0");
        // In-range: shortest decimal, no forced fractional part.
        assert_eq!(format_float_yq_yaml(150000.0), "150000");
        assert_eq!(format_float_yq_yaml(0.00015), "0.00015");
        assert_eq!(format_float_yq_yaml(1.5), "1.5");
        // Past the threshold: scientific, matching `format_float_yq` exactly
        // (this is the one place the two conventions agree).
        assert_eq!(format_float_yq_yaml(1_500_000.0), "1.5e+06");
        assert_eq!(format_float_yq_yaml(0.000015), "1.5e-05");
        assert_eq!(format_float_yq_yaml(-1_500_000.0), "-1.5e+06");
        assert_eq!(format_float_yq_yaml(1e100), "1e+100");
        assert_eq!(format_float_yq_yaml(1e-100), "1e-100");
    }

    /// #2542: yq's own float formatters share `jq_bare_float_display`'s
    /// exact-tie correction (`crate::jq::correct_shortest_decimal_tiebreak`)
    /// -- all three call sites (`format_float_with_fraction`'s and
    /// `format_float_yq_yaml`'s ordinary-magnitude paths, and
    /// `format_float_yq_with`'s shared scientific branch) are exercised
    /// here. Every expectation is live-verified against Homebrew `yq`
    /// v4.53.3.
    #[test]
    // The extra digit on `98.617071468694625` is deliberate, not accidental
    // over-precision: it's exactly what places the parsed `f64` on the
    // tie this test exercises (one ULP short of it would miss the tie
    // entirely).
    #[allow(clippy::excessive_precision)]
    fn test_format_float_yq_tiebreak_matches_pinned_oracle_2542() {
        // Ordinary magnitude, below yq's `1e6` scientific threshold.
        let ordinary_tie = 1.0 * 98.617071468694625;
        assert_eq!(
            format_float_with_fraction(ordinary_tie),
            "98.61707146869462"
        );
        assert_eq!(format_float_yq_yaml(ordinary_tie), "98.61707146869462");

        // Past yq's threshold (`>= 1e6`) but still `e < 0` in
        // `is_exact_midpoint`'s own sense (yq's fixed threshold is far
        // below `2^52`, unlike jq's digit-count threshold -- see
        // `format_float_yq_with`'s own doc comment) -- a genuine tie yq's
        // *large*-magnitude scientific branch is not immune to.
        let large_scientific_tie = 1.0 * 1902377798806906.2;
        assert_eq!(
            format_float_yq(large_scientific_tie),
            "1.9023777988069062e+15"
        );
        assert_eq!(
            format_float_yq_yaml(large_scientific_tie),
            "1.9023777988069062e+15"
        );

        // Small-magnitude scientific tie (`2^-25`, one ULP off its own
        // exact `...3125e-8` midpoint).
        let small_scientific_tie = 1.0 * 2.9802322387695313e-8;
        assert_eq!(
            format_float_yq(small_scientific_tie),
            "2.9802322387695312e-08"
        );
        assert_eq!(
            format_float_yq_yaml(small_scientific_tie),
            "2.9802322387695312e-08"
        );
    }

    /// [`format_float_yq_yaml_nested`]'s tag rule (#1090), pinned against
    /// real yq v4.53.3. Each expectation below was read off the oracle with
    /// `printf 'a: 1.0\n' | yq '.a = (.a * X)'`, which puts the computed
    /// float at a nested (object-field) position.
    ///
    /// The rule is a pure function of the emitted *text*: tag exactly when
    /// re-resolving that text would not yield `!!float`. Nothing here
    /// depends on how the value was produced, which is why matching yq
    /// needs no value-provenance tracking.
    #[test]
    fn test_format_float_yq_yaml_nested_1090() {
        // Integer-shaped spellings would reparse as `!!int` -- tagged.
        assert_eq!(format_float_yq_yaml_nested(1.0), "!!float 1");
        assert_eq!(format_float_yq_yaml_nested(2.0), "!!float 2");
        assert_eq!(format_float_yq_yaml_nested(0.0), "!!float 0");
        assert_eq!(format_float_yq_yaml_nested(-1.0), "!!float -1");
        assert_eq!(format_float_yq_yaml_nested(1000.0), "!!float 1000");
        assert_eq!(format_float_yq_yaml_nested(100_000.0), "!!float 100000");

        // A `.` or an exponent marker is already unambiguous -- untagged.
        assert_eq!(format_float_yq_yaml_nested(2.5), "2.5");
        assert_eq!(format_float_yq_yaml_nested(0.5), "0.5");
        assert_eq!(format_float_yq_yaml_nested(0.00015), "0.00015");
        assert_eq!(format_float_yq_yaml_nested(1_500_000.0), "1.5e+06");
        assert_eq!(format_float_yq_yaml_nested(0.000015), "1.5e-05");
        assert_eq!(format_float_yq_yaml_nested(1e10), "1e+10");
        assert_eq!(format_float_yq_yaml_nested(1e100), "1e+100");
        assert_eq!(format_float_yq_yaml_nested(1e-100), "1e-100");

        // A computed negative zero is left bare (`-0`), as real yq does:
        // go-yaml resolves `-0` as `!!float`, and since #3445 so does
        // `resolve_plain`, so no tag is needed to keep this crate's emitter
        // and reader in agreement. (It was `!!float -0` while `resolve_plain`
        // still read `-0` as an integer.)
        assert_eq!(format_float_yq_yaml_nested(-0.0), "-0");
    }

    /// Whatever `format_float_yq_yaml_nested` emits must read back at the
    /// same type -- the round-trip invariant the tag exists to protect, and
    /// the reason the predicate is defined in terms of `resolve_plain`
    /// rather than an independent scan for `.`/`e`.
    #[test]
    fn test_nested_float_spelling_round_trips_as_float_1090() {
        for f in [
            1.0, 2.0, 0.0, -0.0, -1.0, 1000.0, 100_000.0, 2.5, 0.5, 1e10, 1e-5, 1e100, -1e100,
        ] {
            let emitted = format_float_yq_yaml_nested(f);
            let scalar = emitted.strip_prefix("!!float ").map_or_else(
                // Emitted into a YAML document, so read back as one (#3445).
                || super::super::scalar::resolve_plain_sourced(&emitted, false),
                |text| {
                    super::super::scalar::resolve_tagged(text, "!!float")
                        .expect("!!float is a core-schema tag")
                },
            );
            assert!(
                matches!(scalar, super::super::scalar::ResolvedScalar::Float(_)),
                "{f} emitted as {emitted:?}, which reads back as {:?}",
                scalar.tag()
            );
        }
    }

    /// Every node of the subtree rooted at `root`, reached by BP navigation
    /// alone (so the walk is independent of the `at_node_id` it is used to
    /// test). Each node is visited exactly once; the order is a pre-order
    /// with siblings deferred, which is all these tests need. `root`'s own
    /// siblings are deliberately *not* followed -- in a `---` stream each
    /// document is a sibling of the next, and a walk that ran on would blur
    /// the document boundary these tests are checking. #2072.
    fn all_cursors_2072(root: YamlCursor<'_>) -> Vec<YamlCursor<'_>> {
        let mut out = vec![root];
        let mut stack: Vec<YamlCursor<'_>> = root.first_child().into_iter().collect();
        while let Some(c) = stack.pop() {
            out.push(c);
            if let Some(next) = c.next_sibling() {
                stack.push(next);
            }
            if let Some(child) = c.first_child() {
                stack.push(child);
            }
        }
        out
    }

    /// A document holding every shape of sequence item and mapping member (#2784, #3846).
    const ELEMENT_CHAIN_DOC_2784: &str = "\
seq:
  - a
  - b: 1
    c: 2
  -
  - - x
    - y
  - [p, q]
  - {r: 1, s: 2}
  # a comment
  - | 
    text
  - &anc z
  - *anc
  -   spaced
  -
    d1: deferred
    d2: mapping
  -
    - deferred
    - sequence
  -
    deferred scalar
  - last
map:
  k1: v1
  k2:
  k3: [1, 2]
  ? complex
  : value
  k4:
    - n1
    - n2
flow: [a, [b, c], {d: e}]
empty_seq: []
empty_map: {}
";

    /// #2784: `next_element` walks the chain `uncons_cursor` hands out for a sequence (a
    /// block item unwrapped from its `-` node, a bare `-` left as the node) and the key, value,
    /// key, value, ... siblings of a direct mapping, from the first element to the last, for
    /// every container of a document that holds each shape.
    #[test]
    fn next_element_walks_the_element_and_member_chains_2784() {
        use crate::jq::document::{DocumentElements, DocumentFields, DocumentValue};
        let yaml = ELEMENT_CHAIN_DOC_2784;
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let (mut sequences, mut mappings) = (0, 0);
        for c in all_cursors_2072(root) {
            let value = c.value();
            if let Some(elements) = value.as_array() {
                let mut expected = Vec::new();
                let mut rest = elements;
                while let Some((element, next)) = DocumentElements::uncons_cursor(&rest) {
                    expected.push(element.node_id());
                    rest = next;
                }
                let mut walked = Vec::new();
                let mut at = DocumentElements::uncons_cursor(&elements).map(|(first, _)| first);
                while let Some(element) = at {
                    walked.push(element.node_id());
                    at = element.next_element();
                }
                assert_eq!(walked, expected, "sequence at bp {}", c.node_id());
                sequences += 1;
            } else if let Some(fields) = value.as_object() {
                let mut expected = Vec::new();
                let mut rest = fields.clone();
                while let Some((field, next)) = DocumentFields::uncons(&rest) {
                    expected.push(field.key_cursor.node_id());
                    expected.push(field.value_cursor.node_id());
                    rest = next;
                }
                let mut walked = Vec::new();
                let mut at = DocumentFields::uncons(&fields).map(|(field, _)| field.key_cursor);
                while let Some(node) = at {
                    walked.push(node.node_id());
                    at = node.next_element();
                }
                assert_eq!(walked, expected, "mapping at bp {}", c.node_id());
                mappings += 1;
            }
        }
        assert!(
            sequences >= 6 && mappings >= 5,
            "{sequences} sequences, {mappings} mappings"
        );
    }

    /// #4101: YAML keeps the forward-only slot scan, so it neither claims `STEPS_BACK` nor steps
    /// back from any node of a document that holds every sequence and mapping shape.
    #[test]
    fn prev_element_is_not_offered_for_yaml_4101() {
        use crate::jq::document::DocumentCursor;
        let yaml = ELEMENT_CHAIN_DOC_2784;
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        const { assert!(!<YamlCursor<'_, Vec<u64>> as DocumentCursor>::STEPS_BACK) };
        let mut probed = 0;
        for c in all_cursors_2072(root) {
            assert!(c.prev_element().is_none(), "bp {}", c.node_id());
            probed += 1;
        }
        assert!(probed > 10, "{probed} cursors");
    }

    /// #3846: `element_depth` is what the scan for an element's slot uses to recognise a direct
    /// child of a parent it remembers, so it must be sound -- every node strictly inside a
    /// container whose `element_depth` is the container's `tree_depth` plus one has that
    /// container for its `document_parent`, whatever the `-` nodes around it -- and complete:
    /// every element and member `next_element` walks passes the test.
    #[test]
    fn element_depth_recognises_exactly_the_direct_children_3846() {
        let (containers, block_items) = element_depth_checked_3846(ELEMENT_CHAIN_DOC_2784);
        assert!(
            containers >= 10 && block_items >= 8,
            "{containers} containers, {block_items} block items"
        );
        // Shapes whose `-` node is awkward to tell from a node that merely follows a `-`:
        // chains of `-`, explicit keys, block scalars and comments right after the indicator,
        // flow collections and anchors as items, an item that is a mapping with a sequence.
        let (containers, block_items) = element_depth_checked_3846(
            "\
- - - x
    - y
  - z
- ? a
  : b
  ? [c, d]
  : e
- |
  text
- # comment after the indicator
  k: v
- &anc [p, {q: r}]
- *anc
-
  # comment on its own line
  - nested
- {a: [1, 2], b: {c: d}}
- k: - not a sequence
- key:
  - item
  - - deep
    - deeper
- !!str tagged
- >-
  folded
  text
",
        );
        assert!(
            containers >= 8 && block_items >= 10,
            "{containers} containers, {block_items} block items"
        );
    }

    /// [`element_depth_recognises_exactly_the_direct_children_3846`]'s checks over one document:
    /// returns how many containers and how many block items were checked.
    fn element_depth_checked_3846(yaml: &str) -> (usize, usize) {
        use crate::jq::document::{DocumentElements, DocumentFields, DocumentValue};
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let cursors = all_cursors_2072(root);
        let (mut containers, mut block_items) = (0, 0);
        for parent in &cursors {
            // Neither the stream root nor a `-` node is anyone's `document_parent`, so no scan
            // remembers one (a `-` node's `value()` is its item's, which is why it is skipped).
            if parent.node_id() == 0 || !parent.is_container() {
                continue;
            }
            let value = parent.value();
            let mut children = Vec::new();
            if let Some(elements) = value.as_array() {
                let mut rest = elements;
                while let Some((element, next)) = DocumentElements::uncons_cursor(&rest) {
                    children.push(element);
                    rest = next;
                }
            } else if let Some(fields) = value.as_object() {
                let mut rest = fields;
                while let Some((field, next)) = DocumentFields::uncons(&rest) {
                    children.push(field.key_cursor);
                    children.push(field.value_cursor);
                    rest = next;
                }
            } else {
                continue;
            }
            let (Some(end), Some(depth)) = (parent.subtree_end(), parent.tree_depth()) else {
                continue;
            };
            containers += 1;
            for child in &children {
                assert_eq!(
                    child.element_depth(),
                    Some(depth + 1),
                    "child at bp {} of the container at bp {}",
                    child.node_id(),
                    parent.node_id()
                );
                block_items += usize::from(child.element_depth() != child.tree_depth());
            }
            for c in &cursors {
                if c.node_id() > parent.node_id()
                    && c.node_id() < end
                    && c.element_depth() == Some(depth + 1)
                {
                    assert_eq!(
                        c.document_parent().map(|p| p.node_id()),
                        Some(parent.node_id()),
                        "bp {} passes for a child of the container at bp {}",
                        c.node_id(),
                        parent.node_id()
                    );
                }
            }
        }
        (containers, block_items)
    }

    /// #2072 step 1: the round trip lands back on `same_node` for every node
    /// of a block document -- mappings nested inside sequence items, the
    /// `-` item wrappers themselves, scalars, and the stream and document
    /// roots -- and rebasing the same id from an unrelated cursor of the
    /// document gives the same answer.
    #[test]
    fn node_id_round_trips_for_every_node_2072() {
        let yaml = "\
top:
  - name: a
    tags: [x, y]
  - name: b
    nested:
      deep: 1
      list:
        - 2
        - 3
empty: {}
plain: hello
";
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let cursors = all_cursors_2072(root);
        assert!(
            cursors.len() > 15,
            "the fixture must be big enough to be worth walking, got {}",
            cursors.len() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #2072 pin itself, only evaluated if the assert's own condition is false (#2072)"
        );

        for c in &cursors {
            let id = c.node_id();
            let back = c
                .at_node_id(id)
                .expect("a node's own id always names a node in its own document");
            assert!(
                back.same_node(c),
                "id {id} re-resolved to bp {}",
                back.node_id() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #2072 pin itself, only evaluated if the assert's own condition is false (#2072)"
            );
            let from_root = root
                .at_node_id(id)
                .expect("any cursor of the document rebases the same id");
            assert!(
                from_root.same_node(c),
                "rebasing id {id} from the stream root landed elsewhere"
            );
        }

        let mut ids: Vec<usize> = cursors.iter().map(DocumentCursor::node_id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), cursors.len(), "two distinct nodes shared an id");
    }

    /// #2072 step 1: a `---`-separated stream is one index over one BP
    /// vector, so ids from document 0 and document 1 cannot collide and each
    /// re-resolves inside its own document. This is the case a naive
    /// per-document numbering would have needed to pack into the `usize`,
    /// and the reason it does not.
    #[test]
    fn node_ids_do_not_collide_across_stream_documents_2072() {
        let yaml = "a: 1\nb: [2, 3]\n---\na: 1\nb: [2, 3]\n---\nc: 4\n";
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());

        let mut docs = Vec::new();
        let mut doc = root.first_child();
        while let Some(c) = doc {
            docs.push(c);
            doc = c.next_sibling();
        }
        assert_eq!(docs.len(), 3, "three documents in the stream");
        // The first two documents are byte-identical, so nothing about the
        // *values* could tell their nodes apart -- only the position can.
        assert_eq!(docs[0].document_index(), Some(0));
        assert_eq!(docs[1].document_index(), Some(1));
        assert_eq!(docs[2].document_index(), Some(2));

        let mut seen: Vec<(usize, usize)> = Vec::new();
        for (expected_doc, d) in docs.iter().enumerate() {
            for c in all_cursors_2072(*d) {
                let id = c.node_id();
                let back = c.at_node_id(id).expect("round trip");
                assert!(back.same_node(&c));
                assert_eq!(
                    back.document_index(),
                    Some(expected_doc),
                    "id {id} re-resolved into the wrong document"
                );
                seen.push((expected_doc, id));
            }
        }

        let mut ids: Vec<usize> = seen.iter().map(|&(_, id)| id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(
            ids.len(),
            seen.len(),
            "an id was reused across two documents of one stream"
        );
    }

    /// #2072 step 1: an alias has its own opening position, so an id
    /// captured at `*x` re-resolves to `*x` -- still an alias, still
    /// distinct from the `&x` node whose value it borrows. A handle that
    /// silently resolved through to the anchor would lose exactly the
    /// alias/anchor mark ADR-0017 preserves on output.
    #[test]
    fn alias_node_id_round_trips_to_the_alias_not_the_anchor_2072() {
        let yaml = "a: &x [1]\nb: *x\n";
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let anchor = top_level_cursor(&index, yaml, "a");
        let alias = top_level_cursor(&index, yaml, "b");

        assert_eq!(anchor.anchor(), Some("x"), "`.a` carries the anchor");
        assert!(alias.is_alias(), "`.b` is the alias node itself");
        assert_ne!(
            anchor.node_id(),
            alias.node_id(),
            "the anchor and the alias are two nodes"
        );

        let back = alias.at_node_id(alias.node_id()).expect("round trip");
        assert!(back.same_node(&alias));
        assert!(
            back.is_alias(),
            "the round trip must not land on the anchor"
        );
        assert_eq!(back.alias(), Some("x"));

        let anchor_back = alias
            .at_node_id(anchor.node_id())
            .expect("the anchor is a node of the same document");
        assert!(anchor_back.same_node(&anchor));
        assert!(!anchor_back.is_alias());
    }

    /// #2072 step 1: closing positions and out-of-range ids resolve to
    /// `None`, never to a neighbouring node -- the YAML half of the JSON
    /// test of the same name.
    #[test]
    fn at_node_id_rejects_closing_and_out_of_range_ids_2072() {
        let yaml = "a: 1\nb:\n  - 2\n  - c: 3\n";
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let bp = index.bp();

        let mut opens = 0usize;
        let mut closes = 0usize;
        for id in 0..bp.len() {
            match root.at_node_id(id) {
                Some(c) => {
                    assert!(bp.is_open(id), "position {id} is a close but resolved");
                    assert_eq!(c.node_id(), id);
                    opens += 1;
                }
                None => {
                    assert!(
                        !bp.is_open(id),
                        "position {id} is an open but did not resolve"
                    );
                    closes += 1;
                }
            }
        }
        assert!(opens > 0 && closes > 0, "the fixture must contain both");

        assert!(root.at_node_id(bp.len()).is_none(), "one past the end");
        assert!(
            root.at_node_id(bp.len() + 1000).is_none(),
            "far past the end"
        );
        assert!(
            root.at_node_id(usize::MAX).is_none(),
            "no overflow, just None"
        );
    }

    /// #2072 step 1: one index spans the whole `---` stream, so every
    /// document in one file shares a token; two live indices over identical
    /// bytes -- what `--eval-all` and the reindex bridge both produce -- do
    /// not.
    #[test]
    fn document_token_is_per_index_not_per_stream_document_2072() {
        let yaml = "a: 1\n---\na: 1\n";
        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let token = root.document_token();
        for c in all_cursors_2072(root) {
            assert_eq!(
                c.document_token(),
                token,
                "bp {} disagreed about its own document",
                c.node_id() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #2072 pin itself, only evaluated if the assert's own condition is false (#2072)"
            );
        }

        let same_bytes = "a: 1\n---\na: 1\n";
        let other = YamlIndex::build(same_bytes.as_bytes()).unwrap();
        assert_ne!(
            token,
            other.root(same_bytes.as_bytes()).document_token(),
            "two live indices over equal bytes are still two documents"
        );
    }

    /// #2795: standalone (head/foot) comments and the verbatim header the
    /// streaming emitter prints. Every expected string here was captured
    /// from pinned yq v4.53.3 (`yq '.'` on the input), never typed from
    /// memory; the shapes whose *attribution* the parser still gets wrong
    /// (#2811) are deliberately absent -- those belong to that fix.
    mod standalone_comments_2795 {
        use super::*;

        fn stream(yaml: &[u8]) -> String {
            let index = YamlIndex::build(yaml).unwrap();
            let mut out = String::new();
            index
                .root(yaml)
                .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
                .unwrap();
            out
        }

        #[test]
        fn issue_example_round_trips() {
            // The issue's own document: head, mid, and a blank-detached
            // trailing block. yq drops the blank before the trailing foot.
            assert_eq!(
                stream(b"# lead\na: 1\n# mid\nb: 2\n\n# trail\n"),
                "# lead\na: 1\n# mid\nb: 2\n# trail"
            );
        }

        #[test]
        fn nested_head_and_foot_print_at_the_key_indent() {
            assert_eq!(
                stream(b"a:\n  # inner\n  b: 1\n  c: 2\nd: 3\n"),
                "a:\n  # inner\n  b: 1\n  c: 2\nd: 3"
            );
            // A head on a compact mapping's first key rides the `- ` line.
            assert_eq!(stream(b"-\n  # h\n  a: 1\n- 2\n"), "- # h\n  a: 1\n- 2");
        }

        #[test]
        fn foot_followed_by_a_sibling_gets_one_blank_line() {
            assert_eq!(stream(b"a: 1\n# mid\n\nb: 2\n"), "a: 1\n# mid\n\nb: 2");
            assert_eq!(stream(b"- 1\n# f\n\n- 2\n"), "- 1\n# f\n\n- 2");
            // ...but not when the foot ends its collection.
            assert_eq!(
                stream(b"- 1\n# mid\n- 2\n# foot\n"),
                "- 1\n# mid\n- 2\n# foot"
            );
            assert_eq!(stream(b"a: 1 # line\n# foot\n"), "a: 1 # line\n# foot");
        }

        #[test]
        fn foot_then_head_between_siblings() {
            // `f` is a's foot (blank after), `g` is b's head (blank before
            // and after); the head's trailing blank is not reproduced.
            assert_eq!(
                stream(b"a: 1\n# f\n\n# g\n\nb: 2\n"),
                "a: 1\n# f\n\n# g\nb: 2"
            );
        }

        #[test]
        fn head_precedes_anchor_style_and_trailing_comment() {
            assert_eq!(
                stream(b"# h\na: &x \"q\" # line\n"),
                "# h\na: &x \"q\" # line"
            );
            assert_eq!(stream(b"# h\na: &x\n  b: 1\n"), "# h\na: &x\n  b: 1");
        }

        #[test]
        fn foot_follows_a_block_scalar_or_flow_value() {
            assert_eq!(
                stream(b"a: |\n  text\n# f\nb: 1\n"),
                "a: |\n  text\n# f\nb: 1"
            );
            assert_eq!(stream(b"a: [1, 2]\n# f\nb: 1\n"), "a: [1, 2]\n# f\nb: 1");
        }

        #[test]
        fn document_foot_prints_after_a_collection_root_only() {
            // A blank-detached block at the end is the document's own foot.
            assert_eq!(stream(b"a: 1\nb: 2\n\n# trail\n"), "a: 1\nb: 2\n# trail");
            // Real yq prints a flow root's foot but silently drops a
            // scalar root's (`# lead\n42\n# foot` prints `# lead\n42`);
            // exercised end-to-end in `tests/yq_cli_tests.rs`, since the
            // parser's attribution for those roots is #2811's to settle.
        }

        #[test]
        fn header_is_verbatim_blank_lines_directives_and_markers_included() {
            // yq's default `--header-preprocess` re-emits everything before
            // the first content line as-is -- blank lines that no other
            // head comment keeps, and an explicit leading `---`.
            assert_eq!(stream(b"# lead\n\na: 1\n"), "# lead\n\na: 1");
            assert_eq!(
                stream(b"# lead\n# lead2\n\n# head\na: 1\n"),
                "# lead\n# lead2\n\n# head\na: 1"
            );
            assert_eq!(stream(b"\n\na: 1\n"), "\n\na: 1");
            assert_eq!(stream(b"---\na: 1\n"), "---\na: 1");
            assert_eq!(stream(b"%YAML 1.2\n---\na: 1\n"), "%YAML 1.2\n---\na: 1");
            assert_eq!(
                stream(b"# lead\n---\n# lead2\na: 1\n"),
                "# lead\n---\n# lead2\na: 1"
            );
            assert_eq!(stream(b"    # c\na: 1\n"), "    # c\na: 1");
            // A marker with content after it: the marker is header, the
            // content is the document's, and they part with a line break.
            assert_eq!(stream(b"# lead\n--- 42\n"), "# lead\n---\n42");
        }

        #[test]
        fn header_covers_a_later_documents_leading_block_exactly_once() {
            // The header runs past `---`, so a second document's own
            // leading block is already printed by it -- the fuzz caught
            // `# c2` printing twice here.
            let yaml = b"#c1\n---\n\n# c2\n\n- null\n";
            let index = YamlIndex::build(yaml).unwrap();
            let root = index.root(yaml);
            let mut out = String::new();
            let mut docs = match root.value() {
                YamlValue::Sequence(docs) => docs,
                other => panic!("{other:?}"),
            };
            while let Some((doc, rest)) = docs.uncons_cursor() {
                doc.stream_yaml_as_document(&mut out, IndentSpec::spaces(2), false)
                    .unwrap();
                out.push('\n');
                docs = rest;
            }
            assert_eq!(out.matches("# c2").count(), 1, "{out:?}");
            assert!(out.starts_with("#c1\n---\n\n# c2\n\n"), "{out:?}");
        }

        #[test]
        fn header_doc_markers_can_be_suppressed() {
            let yaml = b"# lead\n---\na: 1\n";
            let mut index = YamlIndex::build(yaml).unwrap();
            index.suppress_header_doc_markers();
            let mut out = String::new();
            index
                .root(yaml)
                .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
                .unwrap();
            assert_eq!(out, "# lead\na: 1");
        }

        /// #5357: the text of a BOM-prefixed file once the mark is dropped has no header, so its
        /// leading `---` is read, not re-emitted, and an empty first document prints as a document.
        #[test]
        fn after_a_bom_there_is_no_header_to_re_emit_5357() {
            fn printed(index: &YamlIndex<Vec<u64>>, yaml: &[u8]) -> String {
                let mut out = String::new();
                index
                    .root(yaml)
                    .stream_yaml_document(&mut out, IndentSpec::spaces(2), false)
                    .unwrap();
                out
            }
            let yaml = b"---\na: 1\n";
            let header = YamlIndex::build_yq(yaml).unwrap();
            assert_eq!(printed(&header, yaml), "---\na: 1");
            let bom = YamlIndex::build_yq_after_bom(yaml).unwrap();
            assert!(bom.after_bom() && !header.after_bom());
            assert_eq!(bom.yq_header(|| unreachable!("measured")), (0, false));
            assert_eq!(printed(&bom, yaml), "a: 1");
            // A leading comment is the document's own head comment, not a header.
            let yaml = b"# c\n\na: 1\n";
            let bom = YamlIndex::build_yq_after_bom(yaml).unwrap();
            assert_eq!(printed(&bom, yaml), "# c\na: 1");
            // The first document has no content: no header to carry its line break, so it is not
            // "header only" there, where it is for a header-measuring index.
            let yaml = b"---\n---\na: 1\n";
            let bom = YamlIndex::build_yq_after_bom(yaml).unwrap();
            let first = bom.root(yaml).first_child().expect("a document");
            assert!(!first.is_header_only_document());
            let header = YamlIndex::build_yq(b"---\n").unwrap();
            let first = header.root(b"---\n").first_child().expect("a document");
            assert!(first.is_header_only_document());
        }

        /// #6762: the routes that gather a source before indexing it read a BOM-led text with no header
        /// too: the first document has no preamble to print back, `line` counts every line, and the
        /// blank lines after its head comment are not part of it.
        #[test]
        fn after_a_bom_the_first_document_has_no_preamble_and_every_line_counts_6762() {
            use crate::jq::document::DocumentCursor;
            let yaml = b"---\na: 1\n";
            let header = YamlIndex::build_yq(yaml).unwrap();
            let first = header.root(yaml).first_child().expect("a document");
            assert_eq!(first.document_preamble(), Some("---\n"));
            let bom = YamlIndex::build_yq_after_bom(yaml).unwrap();
            let first = bom.root(yaml).first_child().expect("a document");
            assert_eq!(first.document_preamble(), None);
            assert_eq!(bom.yq_preamble(|| unreachable!("measured")), (0, 0));

            // The head comment is the block alone: with a header the blank line stays in it.
            let yaml = b"# c\n\na: 1\n";
            let head = |index: &YamlIndex<Vec<u64>>| {
                let first = index.root(yaml).first_child().expect("a document");
                DocumentCursor::head_comment_raw(&first)
            };
            assert_eq!(head(&YamlIndex::build_yq(yaml).unwrap()), ["# c", ""]);
            assert_eq!(head(&YamlIndex::build_yq_after_bom(yaml).unwrap()), ["# c"]);

            // The block after the first `---` is that document's lead too; after a second marker it
            // is the next document's, whose blank line stays.
            for (yaml, kept) in [
                (&b"---\n# k\n\na: 1\n"[..], false),
                (b"# h\n---\n# k\n\na: 1\n", false),
                (b"---\n---\n# k\n\na: 1\n", true),
                (b"x: 0\n---\n# k\n\na: 1\n", true),
            ] {
                assert_eq!(
                    lies_in_first_document_lead(yaml, yaml.len() - 5),
                    !kept,
                    "{yaml:?}"
                );
            }
        }

        #[test]
        fn navigated_children_print_no_head_or_foot() {
            // `yq '.a'` on a commented document prints the bare value.
            let yaml = b"# lead\na: 1\n# foot\n";
            let index = YamlIndex::build(yaml).unwrap();
            let doc = index.root(yaml).first_child().unwrap();
            let a = match doc.value() {
                YamlValue::Mapping(fields) => fields.uncons().unwrap().0.value_cursor(),
                other => panic!("{other:?}"),
            };
            let mut out = String::new();
            a.stream_yaml_as_document(&mut out, IndentSpec::spaces(2), false)
                .unwrap();
            assert_eq!(out, "1");
        }

        #[test]
        fn widen_folded_breaks_leaves_the_breaks_a_value_starts_with_alone_6446() {
            // A run of breaks at the start has no line before it to fold into.
            assert_eq!(widen_folded_breaks("\n\nx\n", false), "\n\nx\n");
            assert_eq!(widen_folded_breaks("\n\nx\n\ny\n", false), "\n\nx\n\n\ny\n");
            // Between two plain lines a break is widened, as before; beside a more-indented line it is not.
            assert_eq!(widen_folded_breaks("x\ny\n", false), "x\n\ny\n");
            assert_eq!(widen_folded_breaks("x\n  y\n", false), "x\n  y");
            // A value of nothing but breaks loses the separator's, with or without an explicit indent.
            assert_eq!(widen_folded_breaks("\n", false), "");
            assert_eq!(widen_folded_breaks("\n\n", false), "\n");
            assert_eq!(widen_folded_breaks("\n\n", true), "\n");
            // Anything else keeps its trailing run's "+1" unless an indent was written.
            assert_eq!(widen_folded_breaks("x\n\n", false), "x\n\n");
            assert_eq!(widen_folded_breaks("x\n\n", true), "x\n");
            assert_eq!(widen_folded_breaks("", false), "");
        }

        #[test]
        fn a_header_keeps_the_blank_lines_the_comment_index_cannot_place_5008() {
            // Starts with a blank line, or holds a run of two: kept (the index records neither).
            assert!(header_keeps_empty_lines(b"\na: 1\n"));
            assert!(header_keeps_empty_lines(b"\n\n# c\n"));
            assert!(header_keeps_empty_lines(b"# h\n\n\n# g\n"));
            // One blank between comments, or none: the index places them. A final break is not a line, and a
            // `\r\n` is one break.
            assert!(!header_keeps_empty_lines(b"# c\n\n# d\n"));
            assert!(!header_keeps_empty_lines(b"# c\n\n"));
            assert!(!header_keeps_empty_lines(b"# c\r\n"));
            assert!(!header_keeps_empty_lines(b"# c\r\n# d\r\n"));
            assert!(header_keeps_empty_lines(b"\r\n# c\r\n"));
            assert!(header_keeps_empty_lines(b"# c\r\n\r\n\r\n# d\r\n"));
            assert!(!header_keeps_empty_lines(b"# c\n"));
            assert!(!header_keeps_empty_lines(b""));
            // A marker or directive line makes it the preamble's.
            assert!(!header_keeps_empty_lines(b"\n---\n"));
            assert!(!header_keeps_empty_lines(b"\n%YAML 1.2\n"));
            assert_eq!(
                header_head_lines(b"\n\n# c\n", false, false).unwrap(),
                ["", "", "# c"]
            );
            assert_eq!(
                header_head_lines(b"# h\n\n\n# g\n", false, false).unwrap(),
                ["# h", "", "", "# g"]
            );
            // The empty document the CLI makes up has a break that is not the input's.
            assert!(header_head_lines(b"\n", true, false).is_none());
        }

        #[test]
        fn a_line_of_blanks_is_header_and_prints_as_a_comment_6401() {
            // The header runs over it: `# ` plus the line is what yq prints, an empty line stays empty.
            assert_eq!(yq_header_len(b"\t\na: 1\n"), (2, false));
            assert_eq!(yq_header_len(b"# c\n \n\nb: 2\n"), (7, false));
            assert_eq!(yq_header_len(b"\n \n  # c\n---\na: 1\n"), (13, false));
            // An indented content line is still content, a blank-only line before it is not.
            assert_eq!(yq_header_len(b" \n  a: 1\n"), (2, false));
            assert_eq!(yq_header_len(b"  a: 1\n"), (0, false));
            assert!(is_blank_line(b"  "));
            assert!(is_blank_line(b"\t "));
            assert!(!is_blank_line(b""));
            assert!(!is_blank_line(b" #"));
            assert_eq!(
                header_head_lines(b"# c\r\n \r\n\r\n", false, false).unwrap(),
                ["# c\r", "#  \r", "# \r"]
            );
        }

        #[test]
        fn yq_header_len_stops_at_the_first_content_line() {
            assert_eq!(yq_header_len(b"a: 1\n"), (0, false));
            assert_eq!(yq_header_len(b"# c\n\na: 1\n"), (5, false));
            assert_eq!(yq_header_len(b"---\na: 1\n"), (4, false));
            assert_eq!(yq_header_len(b"--- 42\n"), (3, true));
            assert_eq!(yq_header_len(b"---x\n"), (0, false));
            assert_eq!(yq_header_len(b"%YAML 1.2\n---\n"), (14, false));
            assert_eq!(yq_header_len(b"  \na: 1\n"), (3, false));
            // Only a line that starts `%YAML` is slurped (#6412): `%YAM` and `%YA` reach go-yaml.
            assert_eq!(yq_header_len(b"%YAML 1.2\n"), (10, false));
            assert_eq!(yq_header_len(b"%YAMLL\n"), (7, false));
            assert_eq!(yq_header_len(b"%YAM\n"), (0, false));
            assert_eq!(yq_header_len(b"%YA\n"), (0, false));
            assert_eq!(yq_header_len(b"# only\n"), (7, false));
            assert_eq!(yq_header_len(b"# only"), (6, false));
            assert_eq!(yq_header_len(b"# c\r\na: 1\r\n"), (5, false));
        }

        #[test]
        fn yq_position_preamble_counts_the_lines_yq_slurps_4363() {
            assert_eq!(yq_position_preamble(b"k: 1\n", true), (0, 0));
            assert_eq!(yq_position_preamble(b"# c\nk: 1\n", true), (1, 0));
            assert_eq!(yq_position_preamble(b"\n\nk: 1\n", true), (2, 0));
            assert_eq!(yq_position_preamble(b"  \n\t\nk: 1\n", true), (2, 0));
            assert_eq!(yq_position_preamble(b"  # indented\nk: 1\n", true), (1, 0));
            assert_eq!(yq_position_preamble(b"---\nk: 1\n", true), (1, 0));
            assert_eq!(yq_position_preamble(b"--- \nk: 1\n", true), (1, 0));
            assert_eq!(
                yq_position_preamble(b"%YAML 1.2\n---\nk: 1\n", true),
                (2, 0)
            );
            // Only `%YAML..` is slurped; any other directive is content.
            assert_eq!(
                yq_position_preamble(b"%TAG ! tag:e.com,2000:\n---\nk: 1\n", true),
                (0, 0)
            );
            assert_eq!(yq_position_preamble(b"# c\n  \nk: 1\n", true), (2, 0));
            assert_eq!(
                yq_position_preamble(b"# c\r\n---\r\nk: 1\r\n", true),
                (2, 0)
            );
            // A blank line ending in a lone CR counts when content follows it (#4548).
            assert_eq!(yq_position_preamble(b"\rk: 1\n", true), (0, 0));
            assert_eq!(yq_position_preamble(b"# c\n\r\rk: 1\n", true), (1, 0));
            assert_eq!(yq_position_preamble(b"\r# c\nk: 1\n", true), (2, 0));
            assert_eq!(yq_position_preamble(b"\r--- 5\n", true), (1, 4));
            // Content on the marker line loses the marker and the blanks after it.
            assert_eq!(yq_position_preamble(b"--- 5\n", true), (0, 4));
            assert_eq!(yq_position_preamble(b"---  [1]\n", true), (0, 5));
            assert_eq!(yq_position_preamble(b"# c\n--- a: 1\n", true), (1, 4));
            // A run of bare markers is all preamble (#6349): yq answers line 1 for `k`.
            assert_eq!(yq_position_preamble(b"---\n---\nk: 1\n", true), (2, 0));
            assert_eq!(yq_position_preamble(b"---\n# c\n---\nk: 1\n", true), (3, 0));
            // A comment on the marker line leaves it a header line (#8615).
            assert_eq!(yq_position_preamble(b"--- # c\nk: 1\n", true), (1, 0));
            // Only where yq preprocessed the header (#8615).
            assert_eq!(yq_position_preamble(b"--- # c\nk: 1\n", false), (0, 0));
            assert_eq!(yq_position_preamble(b"---\t#c\n# d\nk: 1\n", true), (2, 0));
            assert_eq!(yq_position_preamble(b"---#c\n", true), (0, 0));
            // `---x` is a plain scalar, not a marker.
            assert_eq!(yq_position_preamble(b"---x\n", true), (0, 0));
            // Nothing but preamble: nothing to renumber.
            assert_eq!(yq_position_preamble(b"# only\n", true), (0, 0));
            assert_eq!(yq_position_preamble(b"\n--- # c\n---\n", true), (1, 0));
            assert_eq!(yq_position_preamble(b"", true), (0, 0));
        }

        #[test]
        fn yq_header_len_rejects_a_long_single_line_document_at_its_first_byte_2811_review() {
            // A document with no header and no line break at all used to
            // cost a full scan of the whole input (`position` looking for a
            // line break that doesn't exist) before concluding there's no
            // header; the rewrite rejects it at the very first byte instead
            // (#2811 review). This only pins the *result*, not the scan
            // bound itself, but any regression back to the old behavior
            // would still return the same `(0, false)` here.
            let long_line = "a".repeat(100_000);
            assert_eq!(yq_header_len(long_line.as_bytes()), (0, false));
            // Deeply indented non-header content also rejects promptly,
            // exercising the `indent_len` walk's non-zero, non-comment exit.
            let indented = format!("{}b: 1\n", " ".repeat(1000));
            assert_eq!(yq_header_len(indented.as_bytes()), (0, false));
        }

        #[test]
        fn header_line_breaks_are_reproduced_verbatim() {
            // Measured against pinned yq (#2795 review): a CRLF/CR source
            // header keeps its own break spelling, unlike every other line
            // break in the output, which is normalized to `\n` (#324). A
            // blank CRLF line in it is `# \r` (#5053, re-measured against
            // v4.53.3: the `\r` is comment text to go-yaml).
            assert_eq!(
                stream(b"# lead\r\n\r\n---\r\na: 1\r\n"),
                "# lead\r\n# \r\n---\r\na: 1"
            );
            assert_eq!(stream(b"# lead\r\ra: 1\r"), "# lead\r\ra: 1");
        }

        /// #7084: behind a byte-order mark the gap between two lines of one head is cut at a `---` marker
        /// line, so the blank lines after the marker are not counted and the ones before it are; text with
        /// no mark keeps them all.
        #[test]
        fn blank_line_between_head_lines_cuts_the_gap_at_a_marker_7084() {
            let text = b"# a\n---\n\n# b\n";
            let (from, to) = (3, 10);
            assert!(!blank_line_between_head_lines(text, from, to, true));
            assert!(blank_line_between_head_lines(text, from, to, false));
            let before = b"# a\n\n---\n# b\n";
            assert!(blank_line_between_head_lines(before, 3, 11, true));
            assert!(blank_line_between_head_lines(before, 3, 11, false));
            // `----`, `---x` and an indented marker are not markers.
            let near = b"# a\n----\n\n# b\n";
            assert!(blank_line_between_head_lines(near, 3, 11, true));
            assert!(is_marker_line(b"---"));
            assert!(is_marker_line(b"--- # c"));
            assert!(!is_marker_line(b"---x"));
            assert!(!is_marker_line(b" ---"));
        }

        #[test]
        fn blank_line_between_counts_crlf_once() {
            // After a standalone comment line a CRLF is a blank line to go-yaml (#5053); after any other
            // line it counts once.
            assert!(blank_line_between(b"# a\r\n# b\r\n", 3, 5));
            assert!(!blank_line_between(b"a: 1 # a\r\n# b\r\n", 8, 10));
            assert!(blank_line_between(b"# a\r\n\r\n# b\r\n", 3, 7));
            assert!(blank_line_between(b"# a\n\n# b\n", 3, 5));
            assert!(!blank_line_between(b"# a\n# b\n", 3, 4));
        }

        #[test]
        fn invalid_utf8_comment_lines_are_skipped_not_fatal() {
            let yaml = b"# \xff\na: 1\n# \xfe\nb: 2\n# \xfd\n\nc: 3\n";
            // The header covers the first line verbatim only when valid
            // UTF-8; here it is not, so nothing leads. `# \xfe` is b's
            // head and `# \xfd` is b's foot; both are skipped the way
            // `line_comment_raw` skips one, and a skipped foot leaves no
            // blank line behind either.
            assert_eq!(stream(yaml), "a: 1\nb: 2\nc: 3");
        }

        #[test]
        fn invalid_utf8_comment_line_sandwiched_by_real_ones_inserts_no_blank_2811_review() {
            // A skipped invalid-UTF-8 line's own line break must not be
            // double-counted: `# a` and `# b` sandwich `# \xff` with no
            // genuine blank line anywhere, so `c`'s head block prints both
            // real lines back to back, exactly as it would with the
            // invalid line simply absent (#2811 review).
            let yaml = b"a: 1\n# a\n# \xff\n# b\nc: 2\n";
            assert_eq!(stream(yaml), "a: 1\n# a\n# b\nc: 2");
        }

        #[test]
        fn a_multi_line_head_block_prints_every_line_at_the_key_indent() {
            // Two adjacent lines are one block; the indentation between
            // the first line's end and the second's start is not a blank
            // line (`blank_line_between` steps over it).
            assert_eq!(
                stream(b"a:\n  b: 1\n  # m1\n  # m2\n  c: 2\n"),
                "a:\n  b: 1\n  # m1\n  # m2\n  c: 2"
            );
            assert_eq!(
                stream(b"a: 1\n# m1\n# m2\nb: 2\n"),
                "a: 1\n# m1\n# m2\nb: 2"
            );
        }
    }

    /// #4939: the U+2028/U+2029 prefilter looks at the scalar's own bytes, not at the rest of the
    /// document buffer it sits in (a scan to the end of the buffer made `sort_by` over N block
    /// records O(N^2)).
    #[test]
    fn test_may_hold_unicode_line_separator_scans_only_the_scalar_span_4939() {
        let text = b"a: xy\nb: 'p'\nc: \xe2\x80\xa8\n";
        let plain = YamlString::Unquoted {
            text,
            start: 3,
            end: 5,
            base_indent: 0,
            json_sourced: false,
        };
        let single = YamlString::SingleQuoted { text, start: 9 };
        assert!(!plain.may_hold_unicode_line_separator());
        assert!(!single.may_hold_unicode_line_separator());

        // The same scalars, with the separator inside their own span.
        let text = b"a: x\xe2\x80\xa8y\nb: '\xe2\x80\xa9'\n";
        let plain = YamlString::Unquoted {
            text,
            start: 3,
            end: 8,
            base_indent: 0,
            json_sourced: false,
        };
        let single = YamlString::SingleQuoted { text, start: 12 };
        assert!(plain.may_hold_unicode_line_separator());
        assert!(single.may_hold_unicode_line_separator());
    }
    /// #8327: `uncons_cursors` walks the same members as `uncons`, key and value being the values
    /// of the cursors it hands out, on a plain mapping, anchors and aliases, a complex key, a merge
    /// key (the `Merged` fields) and an empty mapping.
    #[test]
    fn uncons_cursors_agrees_with_uncons_member_by_member_8327() {
        use crate::jq::document::{DocumentCursor, DocumentFields};
        let docs = [
            "a: 1\nb: [1, 2]\nc: {d: x}\n",
            "a: &x {k: 1}\nb: *x\nc: &y 2\nd: *y\n",
            "? [1, 2]\n: v\n? {k: 1}\n: w\nz: 0\n",
            "base: &b {a: 1, b: 2}\nm:\n  <<: *b\n  b: 3\n  c: 4\n",
            "\"a\\nb\": 1\n'q''r': 2\n? |\n  lit\n: 3\n",
            "{}\n",
        ];
        for doc in docs {
            let index = YamlIndex::build(doc.as_bytes()).unwrap();
            let root = index.root(doc.as_bytes());
            let mut checked = 0;
            // Every mapping of the document, the root included.
            let mut stack = vec![root];
            while let Some(c) = stack.pop() {
                let value = c.value();
                if let Some(mut f) = value.as_object() {
                    let mut g = f.clone();
                    loop {
                        let a = DocumentFields::uncons(&f);
                        let b = DocumentFields::uncons_cursors(&g);
                        let (Some((field, rest_a)), Some((key_cursor, value_cursor, rest_b))) =
                            (a, b)
                        else {
                            assert!(
                                DocumentFields::uncons(&f).is_none()
                                    && DocumentFields::uncons_cursors(&g).is_none(),
                                "one walk ended before the other: {doc:?}"
                            );
                            break;
                        };
                        assert!(field.key_cursor.same_node(&key_cursor), "{doc:?}");
                        assert!(field.value_cursor.same_node(&value_cursor), "{doc:?}");
                        // Not the `Debug` text whole: an alias's carries a cursor, and a cursor's
                        // carries the walker's cache. The key's string and the value's kind.
                        let kind = |v: &YamlValue<'_>| {
                            let d = format!("{v:?}");
                            d.split(['(', '{', ' ']).next().unwrap_or("").to_string()
                        };
                        assert_eq!(
                            field.key.key_string(),
                            key_cursor.value().key_string(),
                            "{doc:?}"
                        );
                        assert_eq!(kind(&field.key), kind(&key_cursor.value()), "{doc:?}");
                        assert_eq!(kind(&field.value), kind(&value_cursor.value()), "{doc:?}");
                        stack.push(value_cursor);
                        checked += 1;
                        f = rest_a;
                        g = rest_b;
                    }
                } else if let Some(e) = value.as_array() {
                    let mut rest = e;
                    while let Some((child, next)) = rest.uncons_cursor() {
                        stack.push(child);
                        rest = next;
                    }
                }
            }
            assert!(checked > 0 || doc.starts_with('{'), "{doc:?}");
        }
    }
}
