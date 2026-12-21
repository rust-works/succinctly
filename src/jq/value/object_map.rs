//! The object container behind `OwnedValue::Object`: a collapsed
//! [`FieldMap`] view plus, when a key repeats, the earlier entries of that key
//! ("shadows") in document order (#1344, ADR-0027).
//!
//! # Why
//!
//! `yq` keeps a mapping as an ordered list of entries, so `a: 1 / a: 2` is
//! two entries and a write through `.a` reaches only the last one. A
//! map holds one value per key, so the first entry is gone before any
//! builtin sees the tree. This module gives every `OwnedValue::Object` a place
//! to keep the earlier entries without changing what any existing reader sees.
//!
//! # Representation
//!
//! [`ObjectMapOf`] is two pointers:
//!
//! - `map` is the **collapsed view**: a refcounted [`FieldMap`] holding each
//!   key once, at its first entry's position, with its last entry's value
//!   (I1). Every reader that goes through [`Deref`] sees exactly what it saw
//!   when the handle was a bare pointer to that map. The heap block is the
//!   map and nothing else, so an object that repeats no key costs the
//!   allocator nothing for the side list (#3000 sized `OwnedValue` and
//!   `JqValue` against those very chunk sizes). The map is an `IndexMap`'s
//!   semantics in a plain field list, hash-indexed only past
//!   [`SMALL_FIELDS`](super::field_map::SMALL_FIELDS) fields (#7260).
//! - `extra` is `None` unless some key repeats (ADR-0027 shadows) or yq
//!   metadata is attached: a source handle (ADR-0030, #7243), the copied-merge
//!   flag (#8766) or key notes (ADR-0034, #6547) (I2). When shadows are
//!   present, they list every entry in document order, so the full view
//!   ([`ObjectMapOf::occurrences`]) is recoverable.
//!
//! The second pointer lives in the handle, not in the map's heap block, on
//! purpose: it adds 8 bytes to a value that is already 32 wide (so no value
//! grows), where a field in the block would step the allocator one bin on
//! glibc for every object and showed as +1% to +3% peak RSS on object-heavy
//! inputs (#1344).
//!
//! Invariants, kept by every method here:
//!
//! - **I1.** `map` is the collapsed view described above.
//! - **I2.** `extra.is_none()` exactly when no key repeats and no metadata is
//!   attached; whenever `extra` holds shadows, at least one key repeats, and
//!   whenever it holds key notes, at least one key has one.
//! - **I3.** A shadow is created ([`ObjectMapOf::push_occurrence`]), removed
//!   with its key, or dropped wholesale ([`ObjectMapOf::collapse`]). The
//!   methods that write through to a shadow are
//!   [`ObjectMapOf::first_occurrence_mut`] and yq's `+` (`add_entries`).
//! - **I4.** Nothing in `jq` mode creates a shadow or attaches a source
//!   handle or a key note: the producers that do are gated on the evaluation
//!   mode, so a consumer needs no mode check.
//! - **I5.** A key note ([`KeyNote`]) belongs to an entry. It goes with its
//!   key, stays when the entry's value is written, and stays with a live entry
//!   that a repeat turns into a shadow. A method that cannot keep notes in step
//!   drops them all, never some: a key without a note is read by its text.
//!
//! # How the existing call sites stay correct
//!
//! An inherent method on [`ObjectMapOf`] is chosen before the [`FieldMap`]
//! method of the same name it would auto-dereference to, so the mutators in
//! the table below pick up the shadow-aware behaviour without being edited.
//! [`DerefMut`] hands out the raw `&mut FieldMap`, which cannot keep the
//! shadows in step, so it **collapses first**: a raw-map caller can only ever
//! produce today's answer, never a mix of today's answer and yq's. The
//! by-value conversions ([`ObjectMapOf::into_index_map`], the owned
//! `IntoIterator`) and [`Extend`] do the same.
//!
//! | Method                                                     | With shadows                                   |
//! |------------------------------------------------------------|------------------------------------------------|
//! | `get_mut`, `get_index_mut`, `iter_mut`, `values_mut`       | the live (last) entry only                      |
//! | `insert` on an existing key                                | the live entry only                             |
//! | `insert`/`entry` on a vacant key                           | appends                                         |
//! | `shift_remove`, `swap_remove`, `retain`, `clear`           | removes **every** entry for the key             |
//! | [`DerefMut`], `into_index_map`, owned `into_iter`, `extend` | collapses first                                 |
//! | `occurrences`, `occurrence_len`, `into_occurrences`        | the full view                                   |
//! | `push_occurrence`                                          | appends; an existing live entry becomes a shadow |
//! | `first_occurrence`, `first_occurrence_mut`                 | the earliest entry for the key                  |
//!
//! The rows that collapse also drop every key note, and so does
//! [`ObjectMapOf::into_occurrences`]. [`ObjectMapOf::extend_from_map`] keeps
//! the live entries' notes. Key notes are made
//! when yq mode copies a document's mapping, and cross the reindex bridge.
//! Nothing reads them yet: the other producers and the readers are the rest of
//! step 2, and step 3, of ADR-0034.
//!
//! # Why the map keeps the default hasher
//!
//! A large map's index (#7260) hashes with `IndexMap`'s default, SipHash 1-3 seeded per process,
//! which a document's keys cannot be crafted against (a small map has no index to attack). A fixed hasher would give that up for very little, measured
//! (#5594) by building the same commit with `indexmap`'s default replaced by an unseeded Fx hash,
//! the cheapest a swap could get. On the `users` pattern (Apple M5 Max, instructions retired),
//! `del(.users[0]) | .users | length` went from 1,625M to 1,584M (-2.5%) at 7 MB and -0.8% at
//! 0.7 MB, an assignment -2.6% and -1.3%, and `tojson` -0.7%. The rest of the insert's cost is the
//! table itself (probing, growth and its allocations), which no hasher changes. Revisit this
//! with new numbers, not on the strength of a profile that attributes `insert_full` to hashing.
//! (Those numbers predate #7260, which took the table off every object of at most
//! [`SMALL_FIELDS`](super::field_map::SMALL_FIELDS) fields.)

#[cfg(not(test))]
use alloc::borrow::ToOwned;
#[cfg(not(test))]
use alloc::boxed::Box;
#[cfg(not(test))]
use alloc::string::String;
#[cfg(not(test))]
use alloc::vec::Vec;

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use core::mem::ManuallyDrop;
use core::ops::{Deref, DerefMut};

use indexmap::IndexMap;

use super::field_map::{self, FieldMap};
use super::{NodeSource, SharableString, Teardown};

/// Records a forced copy for [`share_stats`](crate::jq::share_stats), in the
/// builds that read it.
macro_rules! note_forced_copy {
    ($kind:ident) => {
        #[cfg(any(test, feature = "share-stats"))]
        crate::jq::share_stats::forced(crate::jq::share_stats::Kind::$kind);
    };
}

/// The backing store for an object-valued enum arm: a
/// [`FieldMap<V>`](FieldMap) (the collapsed view; an `IndexMap` until #7260)
/// behind a single pointer, plus the shadows of any repeated key (#1344).
///
/// The map is refcounted so that clones share it until one side writes
/// (#2999), and held behind that one pointer (#3000). The cost is one extra
/// allocation (plus, in the shipped shape, a 16-byte refcount header) and one
/// extra pointer chase per object -- charged per object regardless of size,
/// so an *empty* `{}`, which used to cost nothing on the heap
/// (`IndexMap::new()` does not allocate), now costs a `malloc`/`free` pair
/// with no offsetting inline saving of its own. The shadows are a second,
/// separately refcounted pointer that is `None` for an object with no
/// repeated key.
///
/// The indirection is invisible to callers. [`Deref`]/[`DerefMut`] expose
/// the map's `IndexMap`-shaped API, [`IntoIterator`] is implemented for the
/// owned, shared and mutable forms, and [`From`]/[`FromIterator`] build one
/// from a [`FieldMap`], an `IndexMap` or pairs -- so `Object(map)` patterns
/// keep reading and writing the map exactly as before. Only *construction*
/// from a bare map needs a `.into()`.
///
/// `DerefMut` and the by-value conversions (`into_index_map`, the owned
/// `IntoIterator`) are where a shared map is copied; both are
/// `#[track_caller]` in the builds that read it (`test`, `share-stats`) so
/// [`share_stats`](crate::jq::share_stats) can name the line that forced it.
///
/// Note for downstream users: the shape of the `OwnedValue::Object` variant
/// changed in #3000 (boxed) and again in #2999 (refcounted).
/// [`OwnedValue::as_object_mut`](super::OwnedValue::as_object_mut) returns an
/// `ObjectMapOf` since #1344, not a bare `IndexMap`, and the collapsed view
/// is a [`FieldMap`] since #7260. Construct with
/// [`OwnedValue::object_from`](super::OwnedValue::object_from) (or
/// `FieldMap::....into()`) and read through
/// [`OwnedValue::as_object`](super::OwnedValue::as_object).
pub struct ObjectMapOf<V: Teardown> {
    /// The collapsed view (I1). Released by the wrapper's own `Drop`, never
    /// by drop glue, so that releasing the last handle -- `Rc::drop_slow`,
    /// which drops every value -- runs inside a level of `drop_depth`'s count
    /// (#5868).
    map: ManuallyDrop<ObjectMapInnerOf<V>>,
    /// Optional yq-only side data: repeated-key shadows (ADR-0027) and/or a
    /// source-document handle (ADR-0030, #7243). `None` whenever neither is
    /// present (I2), so `jq` mode and plain objects allocate nothing and stay
    /// two pointers wide (16 B on 64-bit).
    extra: Option<ExtraInnerOf<V>>,
}

/// [`ObjectMapOf`]'s map: refcounted.
type ObjectMapInnerOf<V> = Rc<FieldMap<V>>;

/// [`ObjectMapOf`]'s repeated-key side list: refcounted.
type ShadowsInnerOf<V> = Rc<Shadows<V>>;

/// [`ObjectMapOf`]'s optional side data: refcounted.
type ExtraInnerOf<V> = Rc<ObjectExtra<V>>;

/// Optional yq-only side data carried beside [`ObjectMapOf`]'s collapsed
/// [`FieldMap`]: repeated-key shadows (ADR-0027) and/or per-object metadata
/// (a source-document handle per ADR-0030 #7243, a copied YAML merge key flag
/// per #8766, or key notes per ADR-0034 #6547).
///
/// Storing `shadows` behind its own `Rc` keeps `ObjectExtra::clone` O(1)
/// without a `V: Clone` bound, lets `ptr_eq`/`storage_key` compare shadow
/// storage identity independently of `meta`, keeps `size_of::<ObjectExtra<V>>()`
/// at two pointers (16 B on 64-bit), and ensures clearing `src` on a
/// live-value write never deep-copies a shared side list.
struct ObjectExtra<V> {
    shadows: Option<ShadowsInnerOf<V>>,
    meta: Option<Rc<ObjectMeta>>,
}

/// Optional per-object yq metadata stored behind [`ObjectExtra::meta`].
///
/// Invariant: an `ObjectMeta` is only present when `src.is_some() || copied_merge ||
/// notes.is_some()`.
#[derive(Clone, Default)]
struct ObjectMeta {
    src: Option<Rc<NodeSource>>,
    /// What the keys are beyond their text (ADR-0034, #6547). Never an empty
    /// [`KeyNotes`].
    notes: Option<Rc<KeyNotes>>,
    /// Whether this mapping's `"<<"` entry came from a merged source's own
    /// aliased YAML merge key (`<<: *anchor` / `<<: [*a, *b]`) and must be
    /// spliced into its members when printed as YAML without a surviving alias
    /// mark (#8766).
    copied_merge: bool,
}

/// What a mapping key is when it is more than its text (ADR-0034, #6547).
///
/// A key without a note is read by its text, so a string whose text reads as
/// another type has a note of its own. The type holds no `Rc`: `JsonIndex` has
/// to be able to carry it across the reindex bridge and stay `Send`.
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyNote {
    /// A string whose text reads as another type (`"200"`).
    Str,
    /// A key whose text reads as another type, and that the filter has as a string without knowing
    /// whether it is one: `.a[true]` and `.a["true"]` are one path step, and `to_entries` gives
    /// the key `true` as the string `"true"` (#2802). A reader of the key takes it for a string.
    /// Whoever compares two keys takes it for either.
    Text,
    /// A plain scalar whose type follows from its text (`200`, `~`, `true`).
    Plain,
    /// A scalar with an explicit tag other than `!!str`: that tag.
    Tagged(Box<str>),
    /// An alias (`*a : v`): not a string, and never equal to another key.
    Alias,
    /// A real `<<` merge key, as opposed to a string `"<<"`.
    Merge,
    /// A collection key (`? [1, 2] : a`), whose text is `""` (step 5 of ADR-0034).
    Collection(Box<CollectionKey>),
}

/// A mapping key that is a list or a mapping (step 5 of ADR-0034, #6547).
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionKey {
    /// The node yq compares the key by.
    pub node: crate::jq::YqMatchNode<'static>,
    /// Whether the key was written in flow style (`? [1, 2]`), which yq keeps outside `-P`.
    pub flow: bool,
}

/// The notes of one mapping, found by key text, so that moving a key needs no
/// upkeep here. A hashed map, not a sorted one: every key of a document of
/// integer keys has a note, and comparing strings down a tree was most of what
/// the notes of a large mapping cost. Their order means nothing.
///
/// A key that repeats has a slot per entry, counted back from the live (last)
/// one. Entries older than the key's first noted entry have no slot and so no
/// note. A key is only present while one of its slots holds a note.
///
/// The keys of a mapping are usually alike, all of them integers or all of them
/// quoted, so a document walk keeps the one note they share in `rest` and
/// `by_key` has the others only ([`with_rest`](Self::with_rest)). An entry that
/// has no note then has a slot that says so.
#[doc(hidden)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyNotes {
    /// The note of each key whose text misleads and that `by_key` does not have.
    rest: Option<KeyNote>,
    by_key: FieldMap<KeySlots>,
}

/// One key's notes in a [`KeyNotes`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct KeySlots {
    /// The live entry's note.
    live: Option<KeyNote>,
    /// The shadowed entries' notes, oldest first. Unallocated unless the key
    /// repeats.
    earlier: Vec<Option<KeyNote>>,
}

impl KeyNotes {
    /// No notes.
    pub const fn new() -> Self {
        Self {
            rest: None,
            by_key: FieldMap::new(),
        }
    }

    /// Notes of which `rest` is the one of every key whose text misleads, apart from those that
    /// get one of their own. `rest` is a [`Str`](KeyNote::Str) or a [`Plain`](KeyNote::Plain).
    pub const fn with_rest(rest: KeyNote) -> Self {
        Self {
            rest: Some(rest),
            by_key: FieldMap::new(),
        }
    }

    /// Whether no key has a note.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rest.is_none() && self.by_key.is_empty()
    }

    /// The note of an entry of `key` that has no slot.
    #[inline]
    fn rest_for(&self, key: &str) -> Option<&KeyNote> {
        let rest = self.rest.as_ref()?;
        crate::jq::eval_generic::key_text_may_mislead(key).then_some(rest)
    }

    /// Records the next entry of `key` in document order: a builder calls
    /// this once per entry and attaches the result with
    /// [`ObjectMapOf::set_key_notes`]. An entry without a note is only
    /// recorded when an earlier entry of the same key has one.
    #[inline]
    pub fn push(&mut self, key: &str, note: Option<KeyNote>) {
        if self.by_key.is_empty() && note.is_some() && note == self.rest {
            debug_assert!(crate::jq::eval_generic::key_text_may_mislead(key));
            return;
        }
        self.push_listed(key, note);
    }

    fn push_listed(&mut self, key: &str, note: Option<KeyNote>) {
        if self.rest.is_some() {
            return self.push_beside_rest(key, note);
        }
        if note.is_none() {
            if let Some(slots) = self.by_key.get_mut(key) {
                slots.earlier.push(slots.live.take());
            }
            return;
        }
        // One lookup: a key seldom repeats, so the entry is put in place first.
        let slots = KeySlots {
            live: note,
            earlier: Vec::new(),
        };
        if let (at, Some(old)) = self.by_key.insert_shared_full(key.into(), slots) {
            if let Some((_, slots)) = self.by_key.get_index_mut(at) {
                slots.earlier = old.earlier;
                slots.earlier.push(old.live);
            }
        }
    }

    fn push_beside_rest(&mut self, key: &str, note: Option<KeyNote>) {
        if let Some(slots) = self.by_key.get_mut(key) {
            slots
                .earlier
                .push(core::mem::replace(&mut slots.live, note));
            return;
        }
        if note == self.rest {
            debug_assert!(crate::jq::eval_generic::key_text_may_mislead(key));
            return;
        }
        if note.is_some() || self.rest_for(key).is_some() {
            let slots = KeySlots {
                live: note,
                earlier: Vec::new(),
            };
            self.by_key.insert_shared(key.into(), slots);
        }
    }

    /// The note of `key`'s live entry, where the object has `key`.
    #[inline]
    pub fn live(&self, key: &str) -> Option<&KeyNote> {
        if self.by_key.is_empty() {
            return self.rest_for(key);
        }
        match self.by_key.get(key) {
            Some(slots) => slots.live.as_ref(),
            None => self.rest_for(key),
        }
    }

    /// The note of the entry of `key` that `later` more entries of it follow;
    /// 0 is the live one.
    pub fn nth_back(&self, key: &str, later: usize) -> Option<&KeyNote> {
        let Some(slots) = self.by_key.get(key) else {
            return self.rest_for(key);
        };
        let Some(back) = later.checked_sub(1) else {
            return slots.live.as_ref();
        };
        match slots.earlier.iter().rev().nth(back) {
            Some(note) => note.as_ref(),
            None => self.rest_for(key),
        }
    }

    /// Sets the live entry's note, dropping the key once its slots say nothing.
    fn set_live(&mut self, key: &str, note: Option<KeyNote>) {
        let same = note.as_ref() == self.rest_for(key);
        match self.by_key.get_mut(key) {
            Some(slots) => {
                let was_rest = same && slots.earlier.iter().all(|earlier| *earlier == note);
                slots.live = note;
                if was_rest {
                    self.by_key.swap_remove(key);
                }
            }
            None if same => {}
            None => {
                let slots = KeySlots {
                    live: note,
                    earlier: Vec::new(),
                };
                self.by_key.insert_shared(key.into(), slots);
            }
        }
    }

    /// Forgets every entry but the live one, for each key.
    fn collapse(&mut self) {
        let rest = Self {
            rest: self.rest.clone(),
            by_key: FieldMap::new(),
        };
        self.by_key.retain(|key, slots| {
            slots.earlier = Vec::new();
            slots.live.as_ref() != rest.rest_for(key)
        });
    }
}

impl<V> Clone for ObjectExtra<V> {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            shadows: self.shadows.clone(),
            meta: self.meta.clone(),
        }
    }
}

/// The document-order list of entries for a map in which some key repeats.
///
/// `order` holds one element per entry. A key's last entry is `Live(slot)`,
/// naming the `map` slot that holds its value; every earlier entry is a
/// `Shadow` carrying its own key and value. Each `map` slot therefore appears
/// exactly once as a `Live`, and `order.len() == map.len() + (shadow count)`.
///
/// `live_pos[slot]` is the position in `order` of `Live(slot)`, so turning a
/// live entry into a shadow ([`ObjectMapOf::push_occurrence`]) is O(1) rather
/// than a search -- a document with many repeats of one key must not go
/// quadratic.
struct Shadows<V> {
    order: Vec<Occurrence<V>>,
    live_pos: Vec<usize>,
}

/// One entry of [`Shadows::order`].
enum Occurrence<V> {
    /// The key's last entry; its value is the `map` slot's.
    Live(usize),
    /// An earlier entry for a key whose later entry is live.
    Shadow(String, V),
}

impl<V: Clone> Clone for Occurrence<V> {
    fn clone(&self) -> Self {
        match self {
            Self::Live(slot) => Self::Live(*slot),
            Self::Shadow(key, value) => Self::Shadow(key.clone(), value.clone()),
        }
    }
}

impl<V: Clone> Clone for Shadows<V> {
    fn clone(&self) -> Self {
        Self {
            order: self.order.clone(),
            live_pos: self.live_pos.clone(),
        }
    }
}

impl<V> Shadows<V> {
    /// A side list for a map with `len` slots and no shadow yet.
    fn with_live_slots(len: usize) -> Self {
        Self {
            order: (0..len).map(Occurrence::Live).collect(),
            live_pos: (0..len).collect(),
        }
    }

    /// Records a key that was just appended to the map at `slot`.
    #[inline]
    fn push_live(&mut self, slot: usize) {
        self.live_pos.push(self.order.len());
        self.order.push(Occurrence::Live(slot));
    }

    /// Recomputes `live_pos` from `order` for a map of `len` slots.
    fn rebuild_live_pos(&mut self, len: usize) {
        self.live_pos.clear();
        self.live_pos.resize(len, 0);
        for (pos, entry) in self.order.iter().enumerate() {
            if let Occurrence::Live(slot) = entry {
                self.live_pos[*slot] = pos;
            }
        }
    }

    /// Whether every entry is live, i.e. no key repeats (I2).
    #[inline]
    fn has_no_shadow(&self, map_len: usize) -> bool {
        self.order.len() == map_len
    }
}

/// The map, copied first if another handle shares it -- the copy-on-write
/// point (#2999). `V: Clone` is what `Rc::make_mut` needs and is the only
/// bound the sharing adds anywhere.
#[inline]
#[cfg_attr(any(test, feature = "share-stats"), track_caller)]
fn map_mut<V: Clone>(map: &mut ObjectMapInnerOf<V>) -> &mut FieldMap<V> {
    if Rc::strong_count(map) > 1 {
        note_forced_copy!(ObjectMakeMut);
    }
    Rc::make_mut(map)
}

/// The side list, copied first if another handle shares it.
#[inline]
fn shadows_mut<V: Clone>(shadows: &mut ShadowsInnerOf<V>) -> &mut Shadows<V> {
    Rc::make_mut(shadows)
}

/// `extra`'s side list as a mutable reference, if there is one.
#[inline]
fn live_shadows_mut<V: Clone>(extra: &mut Option<ExtraInnerOf<V>>) -> Option<&mut Shadows<V>> {
    let extra = extra.as_mut()?;
    extra.shadows.as_ref()?;
    let shadows = Rc::make_mut(extra).shadows.as_mut()?;
    Some(shadows_mut(shadows))
}

/// Drops any source handle in `extra` while preserving repeated-key shadows
/// and any `copied_merge` flag (maintaining invariant I2 by collapsing an empty
/// `ObjectExtra`/`ObjectMeta` back to `None`). Out of line so `jq` mode's hot
/// paths check one pointer and never inline `Rc` drop/make_mut bookkeeping.
#[cold]
#[inline(never)]
fn clear_source_extra_cold<V>(extra: &mut Option<ExtraInnerOf<V>>) {
    let Some(rc) = extra.as_mut() else {
        return;
    };
    let Some(meta) = rc.meta.as_deref() else {
        return;
    };
    if meta.src.is_none() {
        return;
    }
    if !meta.copied_merge && meta.notes.is_none() {
        if rc.shadows.is_none() {
            *extra = None;
            return;
        }
        Rc::make_mut(rc).meta = None;
        return;
    }
    if let Some(meta_rc) = Rc::make_mut(rc).meta.as_mut() {
        Rc::make_mut(meta_rc).src = None;
    }
}

/// Drops any `copied_merge` flag in `extra` while preserving repeated-key
/// shadows and any source handle (maintaining invariant I2).
#[cold]
#[inline(never)]
fn clear_copied_merge_extra_cold<V>(extra: &mut Option<ExtraInnerOf<V>>) {
    let Some(rc) = extra.as_mut() else {
        return;
    };
    let Some(meta) = rc.meta.as_deref() else {
        return;
    };
    if !meta.copied_merge {
        return;
    }
    if meta.src.is_none() && meta.notes.is_none() {
        if rc.shadows.is_none() {
            *extra = None;
            return;
        }
        Rc::make_mut(rc).meta = None;
        return;
    }
    if let Some(meta_rc) = Rc::make_mut(rc).meta.as_mut() {
        Rc::make_mut(meta_rc).copied_merge = false;
    }
}

/// Runs `edit` on `extra`'s key notes, then restores I2 if it left none. Only
/// what holds the notes is copied when shared, never the side list.
#[cold]
#[inline(never)]
fn edit_key_notes_cold<V>(extra: &mut Option<ExtraInnerOf<V>>, edit: impl FnOnce(&mut KeyNotes)) {
    let rc = extra.get_or_insert_with(|| {
        Rc::new(ObjectExtra {
            shadows: None,
            meta: None,
        })
    });
    let side = Rc::make_mut(rc);
    let meta = Rc::make_mut(side.meta.get_or_insert_with(Rc::default));
    let notes = Rc::make_mut(meta.notes.get_or_insert_with(Rc::default));
    edit(notes);
    if !notes.is_empty() {
        return;
    }
    meta.notes = None;
    if meta.src.is_some() || meta.copied_merge {
        return;
    }
    side.meta = None;
    if side.shadows.is_none() {
        *extra = None;
    }
}

/// The side data of an object that has nothing but `rest` for its keys.
#[cfg(feature = "std")]
fn extra_of_alike_keys<V>(rest: KeyNote) -> ExtraInnerOf<V> {
    Rc::new(ObjectExtra {
        shadows: None,
        meta: Some(Rc::new(ObjectMeta {
            notes: Some(Rc::new(KeyNotes::with_rest(rest))),
            ..ObjectMeta::default()
        })),
    })
}

#[cfg(feature = "std")]
std::thread_local! {
    /// The side data of every mapping of integer keys, and of every one of quoted ones: three
    /// allocations per mapping otherwise, which made such a document's copy 40% larger (#6547).
    static ALIKE_KEYS: [ExtraInnerOf<super::OwnedValue>; 2] =
        [extra_of_alike_keys(KeyNote::Str), extra_of_alike_keys(KeyNote::Plain)];
}

impl ObjectMapOf<super::OwnedValue> {
    /// [`Teardown::share_note_of_alike_keys`] for `OwnedValue`. `no_std` has no `thread_local!`,
    /// so there each object allocates its own.
    pub(super) fn take_shared_note(&mut self, rest: &KeyNote) -> bool {
        #[cfg(feature = "std")]
        {
            let at = match rest {
                KeyNote::Str => 0,
                KeyNote::Plain => 1,
                _ => return false,
            };
            let shared = ALIKE_KEYS.try_with(|held| held[at].clone()).ok();
            let found = shared.is_some();
            if found {
                self.extra = shared;
            }
            found
        }
        #[cfg(not(feature = "std"))]
        {
            let _ = rest;
            false
        }
    }
}

/// Forgets `key`'s notes in `extra`, if it has any: the key is gone.
#[cold]
#[inline(never)]
fn forget_key_note_cold<V>(extra: &mut Option<ExtraInnerOf<V>>, key: &str) {
    if key_notes_of(extra).is_some_and(|notes| notes.by_key.contains_key(key)) {
        edit_key_notes_cold(extra, |notes| {
            notes.by_key.swap_remove(key);
        });
    }
}

/// Records in `extra` that `key` has a new entry, which has no note: its first
/// one, or one more. Only a key with a note needs it, since its slots count back
/// from the live entry, and one that would get the note of the rest.
#[cold]
#[inline(never)]
fn note_new_entry_cold<V>(extra: &mut Option<ExtraInnerOf<V>>, key: &str) {
    if key_notes_of(extra)
        .is_some_and(|notes| notes.by_key.contains_key(key) || notes.rest_for(key).is_some())
    {
        edit_key_notes_cold(extra, |notes| notes.push(key, None));
    }
}

/// The key notes in `extra`, if any.
#[inline]
fn key_notes_of<V>(extra: &Option<ExtraInnerOf<V>>) -> Option<&KeyNotes> {
    extra.as_deref()?.meta.as_deref()?.notes.as_deref()
}

/// Drops `shadows` from `extra` while preserving any `ObjectMeta` (maintaining
/// invariant I2).
#[cold]
#[inline(never)]
fn clear_shadows_extra_cold<V>(extra: &mut Option<ExtraInnerOf<V>>) {
    let Some(rc) = extra.as_mut() else {
        return;
    };
    if rc.meta.is_none() {
        *extra = None;
        return;
    }
    Rc::make_mut(rc).shadows = None;
}

impl<V: Teardown> ObjectMapOf<V> {
    /// An empty container.
    #[inline]
    pub fn new() -> Self {
        Self::from(FieldMap::new())
    }

    /// An empty container with room for `capacity` entries.
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self::from(FieldMap::with_capacity(capacity))
    }

    #[inline]
    fn shadows_rc(&self) -> Option<&ShadowsInnerOf<V>> {
        self.extra.as_deref().and_then(|e| e.shadows.as_ref())
    }

    #[inline]
    fn shadows(&self) -> Option<&Shadows<V>> {
        self.extra.as_deref().and_then(|e| e.shadows.as_deref())
    }

    /// Returns the source-document origin and optional presentation node handle
    /// attached to this object, if any (ADR-0030, #7243).
    #[doc(hidden)]
    #[inline]
    pub fn source(&self) -> Option<&NodeSource> {
        self.extra
            .as_deref()
            .and_then(|e| e.meta.as_deref())
            .and_then(|m| m.src.as_deref())
    }

    /// Returns the shared `Rc` to this object's source handle, if any.
    #[doc(hidden)]
    #[inline]
    pub fn source_rc(&self) -> Option<&Rc<NodeSource>> {
        self.extra
            .as_deref()
            .and_then(|e| e.meta.as_deref())
            .and_then(|m| m.src.as_ref())
    }

    /// Attaches `src` to this object, replacing any previous source handle.
    #[doc(hidden)]
    #[inline]
    pub fn set_source(&mut self, src: Rc<NodeSource>) {
        match self.extra.as_mut() {
            Some(extra) => {
                let extra = Rc::make_mut(extra);
                match extra.meta.as_mut() {
                    Some(meta) => Rc::make_mut(meta).src = Some(src),
                    None => {
                        extra.meta = Some(Rc::new(ObjectMeta {
                            src: Some(src),
                            ..ObjectMeta::default()
                        }));
                    }
                }
            }
            None => {
                self.extra = Some(Rc::new(ObjectExtra {
                    shadows: None,
                    meta: Some(Rc::new(ObjectMeta {
                        src: Some(src),
                        ..ObjectMeta::default()
                    })),
                }));
            }
        }
    }

    /// Attaches `src` to this object and returns it.
    #[doc(hidden)]
    #[inline]
    pub fn with_source(mut self, src: Rc<NodeSource>) -> Self {
        self.set_source(src);
        self
    }

    /// Drops any source handle attached to this object while keeping
    /// repeated-key shadows and any `copied_merge` flag intact.
    #[doc(hidden)]
    #[inline]
    pub fn clear_source(&mut self) {
        if self.extra.is_some() {
            clear_source_extra_cold(&mut self.extra);
        }
    }

    /// Whether this object's `"<<"` entry came from a merged source's own
    /// aliased YAML merge key (`<<: *anchor`, #8766).
    #[doc(hidden)]
    #[inline]
    pub fn has_copied_merge(&self) -> bool {
        self.extra
            .as_deref()
            .and_then(|e| e.meta.as_deref())
            .is_some_and(|m| m.copied_merge)
    }

    /// Marks or clears whether this object holds a copied YAML merge key
    /// (`<<`, #8766).
    #[doc(hidden)]
    #[inline]
    pub fn set_copied_merge(&mut self, on: bool) {
        if on {
            match self.extra.as_mut() {
                Some(extra) => {
                    if extra.meta.as_deref().is_some_and(|m| m.copied_merge) {
                        return;
                    }
                    let extra = Rc::make_mut(extra);
                    match extra.meta.as_mut() {
                        Some(meta) => Rc::make_mut(meta).copied_merge = true,
                        None => {
                            extra.meta = Some(Rc::new(ObjectMeta {
                                copied_merge: true,
                                ..ObjectMeta::default()
                            }));
                        }
                    }
                }
                None => {
                    self.extra = Some(Rc::new(ObjectExtra {
                        shadows: None,
                        meta: Some(Rc::new(ObjectMeta {
                            copied_merge: true,
                            ..ObjectMeta::default()
                        })),
                    }));
                }
            }
        } else {
            self.clear_copied_merge();
        }
    }

    /// Clears any `copied_merge` flag attached to this object while keeping
    /// repeated-key shadows and any source handle intact.
    #[doc(hidden)]
    #[inline]
    pub fn clear_copied_merge(&mut self) {
        if self.extra.is_some() {
            clear_copied_merge_extra_cold(&mut self.extra);
        }
    }

    /// What this object's keys are beyond their text (ADR-0034), if any key
    /// has a note.
    #[doc(hidden)]
    #[inline]
    pub fn key_notes(&self) -> Option<&KeyNotes> {
        key_notes_of(&self.extra)
    }

    /// The note of `key`'s live entry.
    #[doc(hidden)]
    #[inline]
    pub fn key_note(&self, key: &str) -> Option<&KeyNote> {
        self.key_notes()?.live(key)
    }

    /// Whether `key`'s live entry has a key that yq's `del` never removes (#8726): no string, and
    /// its text reads as an integer. A plain `_3` goes, which YAML reads as a string; `!!int _3`
    /// stays, and so does an alias key that reads as an integer when a path names it.
    /// [`del_keeps_listed_key`](Self::del_keeps_listed_key) is the question for `.[]`.
    #[doc(hidden)]
    pub fn del_keeps_key(&self, key: &str) -> bool {
        let digits = match (self.key_note(key), key.as_bytes().first()) {
            (Some(KeyNote::Str | KeyNote::Text), _) => false,
            (_, Some(b'0'..=b'9' | b'-' | b'+')) => true,
            (note, Some(b'_')) => matches!(note, Some(KeyNote::Tagged(_))),
            _ => false,
        };
        digits && crate::jq::eval::yq_parse_int64(key).is_some()
    }

    /// [`del_keeps_key`](Self::del_keeps_key) for a key that `.[]` reached, which takes an alias
    /// key along whatever it stands for.
    #[doc(hidden)]
    pub fn del_keeps_listed_key(&self, key: &str) -> bool {
        self.del_keeps_key(key) && !matches!(self.key_note(key), Some(KeyNote::Alias))
    }

    /// The note of each entry of [`occurrences`](Self::occurrences), in that order. Empty,
    /// without an allocation, when no key has one.
    #[doc(hidden)]
    pub fn occurrence_notes(&self) -> Vec<Option<&KeyNote>> {
        let Some(notes) = self.key_notes() else {
            return Vec::new();
        };
        if !self.has_shadows() {
            return self.map.keys().map(|key| notes.live(key)).collect();
        }
        // How many later entries of each noted key the walk from the end has passed.
        let mut passed: BTreeMap<&str, usize> = BTreeMap::new();
        let mut out: Vec<_> = self
            .occurrences()
            .rev()
            .map(|(key, _)| {
                if !notes.by_key.contains_key(key) {
                    return notes.rest_for(key);
                }
                let later = passed.entry(key).or_default();
                *later += 1;
                notes.nth_back(key, *later - 1)
            })
            .collect();
        out.reverse();
        out
    }

    /// Replaces this object's key notes with `notes`, which a builder filled
    /// with [`KeyNotes::push`] while it built the entries.
    #[doc(hidden)]
    pub fn set_key_notes(&mut self, notes: KeyNotes) {
        debug_assert!(
            self.has_entries_for(&notes),
            "a note for an entry the object does not have"
        );
        if let (None, Some(rest), true) = (&self.extra, &notes.rest, notes.by_key.is_empty()) {
            if V::share_note_of_alike_keys(self, rest) {
                return;
            }
        }
        if !notes.is_empty() || self.key_notes().is_some() {
            edit_key_notes_cold(&mut self.extra, |held| *held = notes);
        }
    }

    /// Whether every slot of `notes` is of an entry of this object.
    fn has_entries_for(&self, notes: &KeyNotes) -> bool {
        let mut entries: BTreeMap<&str, usize> = BTreeMap::new();
        for (key, _) in self.occurrences() {
            *entries.entry(key).or_default() += 1;
        }
        notes
            .by_key
            .iter()
            .all(|(key, slots)| entries.get(key) > Some(&slots.earlier.len()))
    }

    /// Sets or clears the note of `key`'s live entry. Does nothing for a key
    /// the object does not have. The source handle stays: a note describes the
    /// key the entry already has, it does not change the value.
    #[doc(hidden)]
    pub fn set_key_note(&mut self, key: &str, note: Option<KeyNote>) {
        if self.map.contains_key(key) && self.key_note(key) != note.as_ref() {
            edit_key_notes_cold(&mut self.extra, |notes| notes.set_live(key, note));
        }
    }

    /// Whether `self` and `other` are two handles on the *same*
    /// storage -- the pointer identity real jq's `jv_identical`
    /// has for arrays and objects, which the embed table (#2889)
    /// reads to recognize a container that is still some document
    /// node's own unmodified value.
    ///
    /// Sound as an identity test precisely because a write through
    /// either handle copies first ([`DerefMut`], `Rc::make_mut`):
    /// while the answer is `true`, neither handle has been written
    /// through since they were split. Every method that changes the side
    /// list also changes the map, so equal map pointers with different side
    /// lists cannot happen. Source handles (ADR-0030) and key notes (ADR-0034)
    /// are metadata, not storage identity, and are ignored here.
    #[inline]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.map, &other.map)
            && match (self.shadows_rc(), other.shadows_rc()) {
                (None, None) => true,
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            }
    }

    /// Whether another handle currently shares this storage, i.e.
    /// whether the next write through this handle will copy the map.
    ///
    /// The side list of a repeated key is a separate allocation, copied only
    /// by a write that changes it (a new key, a removal, a new repeat), so a
    /// shared side list does not show here.
    #[inline]
    pub fn is_shared(&self) -> bool {
        Rc::strong_count(&self.map) > 1
    }

    /// The node this handle is, as a key: equal for two handles exactly when
    /// [`ptr_eq`](Self::ptr_eq) holds, so a walk that meets one node from
    /// several parents can count it once (#7946).
    #[inline]
    pub(crate) fn storage_key(&self) -> (usize, usize) {
        let shadows = self
            .shadows_rc()
            .map_or(0, |shadows| Rc::as_ptr(shadows) as usize);
        (Rc::as_ptr(&self.map) as usize, shadows)
    }

    /// A handle on the key at `pos` of the collapsed view that shares its
    /// storage ([`FieldMap::share_key`]), when this handle owns the map
    /// alone: a builder's just-built record, whose next sibling repeats the
    /// key (#7260). `None`, leaving the key as it is, when the map is shared.
    #[inline]
    pub fn share_key(&mut self, pos: usize) -> Option<SharableString> {
        self.unique_map()?.share_key(pos)
    }

    /// Whether some key of this object has more than one entry, i.e. whether
    /// [`occurrences`](Self::occurrences) differs from the collapsed view.
    #[inline]
    pub fn has_shadows(&self) -> bool {
        self.shadows_rc().is_some()
    }

    /// How many entries the full view has: the collapsed view's length plus
    /// one per shadow.
    #[inline]
    pub fn occurrence_len(&self) -> usize {
        match self.shadows() {
            Some(shadows) => shadows.order.len(),
            None => self.map.len(),
        }
    }

    /// Every entry in document order, a repeated key once per entry. For an
    /// object with no shadow this is the collapsed view's own iteration.
    #[inline]
    pub fn occurrences(&self) -> Occurrences<'_, V> {
        Occurrences(match self.shadows() {
            Some(shadows) => OccurrencesInner::Ordered {
                map: &self.map,
                entries: shadows.order.iter(),
            },
            None => OccurrencesInner::Plain(self.map.iter()),
        })
    }

    /// Collapsed entries with their stored [`SharableString`] keys.
    #[inline]
    pub fn iter_stored(&self) -> core::slice::Iter<'_, (SharableString, V)> {
        self.map.iter_stored()
    }

    /// The earliest entry for `key`: the collapsed view's value when the key
    /// does not repeat, the first shadow's otherwise.
    ///
    /// A scan of the side list when the object has shadows, so a caller that
    /// asks for many keys of a large object with shadows pays O(entries) per
    /// key; the phase that needs it (yq's `+` and `pick`) measures before
    /// adding an index.
    pub fn first_occurrence<Q>(&self, key: &Q) -> Option<&V>
    where
        Q: ?Sized + AsRef<str>,
    {
        let Some(shadows) = self.shadows() else {
            return self.map.get(key);
        };
        for entry in &shadows.order {
            match entry {
                Occurrence::Shadow(shadow_key, value) if shadow_key == key.as_ref() => {
                    return Some(value);
                }
                Occurrence::Live(slot) => {
                    let (live_key, value) = self.map.get_index(*slot)?;
                    if live_key == key.as_ref() {
                        return Some(value);
                    }
                }
                Occurrence::Shadow(..) => {}
            }
        }
        None
    }

    /// Whether `self` and `other` hold the same entries in the same document
    /// order -- repeated keys included.
    ///
    /// `==` compares the collapsed views (jq-value equality: `{"a":1,"a":2}`
    /// equals `{"a":2}`). Anything that asks "would these print the same"
    /// -- presentation identity, an alias's anchor -- has to use this.
    pub fn eq_occurrences(&self, other: &Self) -> bool
    where
        V: PartialEq,
    {
        self.occurrence_len() == other.occurrence_len()
            && self
                .occurrences()
                .zip(other.occurrences())
                .all(|((ka, va), (kb, vb))| ka == kb && va == vb)
    }
}

impl<V: Teardown> ObjectMapOf<V> {
    /// Both fields by move, which `Drop` forbids doing by pattern.
    #[inline]
    #[allow(unsafe_code)] // the one by-value move out of a wrapper that has a `Drop` (#5782)
    fn into_parts(self) -> (ObjectMapInnerOf<V>, Option<ExtraInnerOf<V>>) {
        let this = ManuallyDrop::new(self);
        // Named exhaustively, so a field added later is a compile error here
        // rather than a leak in every by-value conversion.
        let Self { map, extra } = &*this;
        // SAFETY: `this` is never dropped and never used again, so each
        // field is read exactly once and the wrapper's `Drop` (which would
        // have released them too) cannot run.
        let (map, extra) = unsafe { (core::ptr::read(map), core::ptr::read(extra)) };
        (ManuallyDrop::into_inner(map), extra)
    }

    /// The map, if this handle owns it alone.
    #[inline]
    fn unique_map(&mut self) -> Option<&mut FieldMap<V>> {
        Rc::get_mut(&mut self.map)
    }

    /// The side list, if there is one and this handle owns both `extra` and
    /// `shadows` alone.
    #[inline]
    fn unique_shadows(&mut self) -> Option<&mut Shadows<V>> {
        self.extra
            .as_mut()
            .and_then(Rc::get_mut)
            .and_then(|extra| extra.shadows.as_mut())
            .and_then(Rc::get_mut)
    }

    /// Drop trailing `Live` slots and non-unique shadows from `order`.
    fn pop_trailing_non_unique_shadows(order: &mut Vec<Occurrence<V>>) {
        while let Some(last) = order.last() {
            if matches!(last, Occurrence::Shadow(_, v) if v.is_unique_container()) {
                break;
            }
            drop(order.pop());
        }
    }

    /// Drop trailing non-unique entries from `entries`.
    fn pop_trailing_non_unique_entries(entries: &mut Vec<(SharableString, V)>) {
        while entries
            .last()
            .is_some_and(|(_, v)| !v.is_unique_container())
        {
            drop(entries.pop());
        }
    }

    /// Take one step of iterative teardown (#5782, #8129): drop scalars,
    /// empty containers, and shared handles inline, and store `parent` in the
    /// slot just vacated when another unique container child remains (no
    /// allocation). When no unique container child remains, leave the object
    /// with only empty or shared storage so dropping it afterwards does no
    /// work.
    pub(super) fn teardown_step(&mut self, parent: &mut Option<V>) -> super::TeardownStep<V> {
        let Self { map, extra } = self;
        // Release any shared `extra` (or one whose `shadows` is shared or
        // absent) up front (refcount decrement only, no recursion) so a child
        // inside `map` holding the other handle becomes its last owner, and so
        // `extra` below uniquely owns a side list we may store the parent link
        // in.
        let keep_extra = extra.as_ref().is_some_and(|e| {
            Rc::strong_count(e) == 1 && e.shadows.as_ref().is_some_and(|s| Rc::strong_count(s) == 1)
        });
        if !keep_extra {
            *extra = None;
        }
        if let Some(side) = extra
            .as_mut()
            .and_then(Rc::get_mut)
            .and_then(|e| e.shadows.as_mut())
            .and_then(Rc::get_mut)
        {
            side.live_pos = Vec::new();
            while let Some(entry) = side.order.pop() {
                let Occurrence::Shadow(_, child) = entry else {
                    continue;
                };
                if !child.is_unique_container() {
                    continue;
                }
                Self::pop_trailing_non_unique_shadows(&mut side.order);
                let has_more = if !side.order.is_empty() {
                    true
                } else if let Some(fields) = Rc::get_mut(map) {
                    let entries = fields.teardown_entries_mut();
                    Self::pop_trailing_non_unique_entries(entries);
                    !entries.is_empty()
                } else {
                    false
                };
                if !has_more {
                    *extra = None;
                    return super::TeardownStep::Tail(child);
                }
                if let Some(prev) = parent.take() {
                    // `side.order` just popped `entry`, so it has spare
                    // capacity for the parent link without allocating.
                    side.order.push(Occurrence::Shadow(String::new(), prev));
                } else if side.order.is_empty() {
                    *extra = None;
                }
                return super::TeardownStep::Descend(child);
            }
            *extra = None;
        }
        if let Some(fields) = Rc::get_mut(map) {
            let entries = fields.teardown_entries_mut();
            while let Some((_, child)) = entries.pop() {
                if !child.is_unique_container() {
                    continue;
                }
                Self::pop_trailing_non_unique_entries(entries);
                if entries.is_empty() {
                    return super::TeardownStep::Tail(child);
                }
                if let Some(prev) = parent.take() {
                    // `entries` just popped a field, so it has spare capacity
                    // for the parent link without allocating.
                    entries.push((SharableString::new(), prev));
                }
                return super::TeardownStep::Descend(child);
            }
        }
        super::TeardownStep::Done
    }

    /// Pop the parent link stored in this object by [`teardown_step`](Self::teardown_step).
    pub(super) fn teardown_pop_parent(&mut self) -> Option<V> {
        if let Some(side) = self.unique_shadows() {
            let entry = side.order.pop();
            if side.order.is_empty() {
                self.extra = None;
            }
            return match entry {
                Some(Occurrence::Shadow(_, v)) => Some(v),
                _ => None,
            };
        }
        let (_, prev) = self.unique_map()?.teardown_entries_mut().pop()?;
        Some(prev)
    }

    /// Whether the map or the side list holds anything.
    #[inline]
    pub(super) fn has_entries(&self) -> bool {
        !self.map.is_empty() || self.has_shadows()
    }

    /// Whether this handle is the last holder of the map (and the map is not
    /// empty) or of the side list, so that [`teardown_step`](Self::teardown_step)
    /// has storage to take values out of.
    pub(super) fn is_detachable(&self) -> bool {
        let map = !self.is_shared() && !self.map.is_empty();
        let shadows = self.extra.as_ref().is_some_and(|e| {
            Rc::strong_count(e) == 1 && e.shadows.as_ref().is_some_and(|s| Rc::strong_count(s) == 1)
        });
        map || shadows
    }
}

/// Dropping a unique object past the depth limit tears the rest of the
/// subtree down iteratively without allocating (#5782, #8129); see
/// [`ArrayOf`](super::ArrayOf)'s `Drop` and `drop_depth`. Non-unique handles
/// are released before the last handle on a shared child is judged.
///
/// Within the limit the level wraps the release of the map's `Rc` (and the
/// side data's) itself, so the values are dropped by `Rc::drop_slow` and no
/// loop over them is inlined into `OwnedValue`'s drop glue (#5868); see
/// `ArrayOf`'s `Drop`.
impl<V: Teardown> Drop for ObjectMapOf<V> {
    #[inline]
    #[allow(unsafe_code)] // releases the `ManuallyDrop` map, once (#5868)
    fn drop(&mut self) {
        if V::ITERATIVE {
            #[cfg(feature = "std")]
            if self.is_detachable() {
                if let Some(_level) = super::drop_depth::enter() {
                    // SAFETY: the field is not used again: `drop` returns
                    // here, and nothing else releases it.
                    unsafe { ManuallyDrop::drop(&mut self.map) };
                    drop(self.extra.take());
                    return;
                }
                self.tear_down_cold();
            }
            #[cfg(not(feature = "std"))]
            {
                let holds_container = self.unique_shadows().is_some()
                    || self
                        .unique_map()
                        .is_some_and(|map| map.values().any(V::is_nonempty_container));
                if holds_container {
                    self.tear_down_cold();
                }
            }
        }
        // SAFETY: as above; the one release on every path that did not
        // return early. What it releases is a shared handle, an empty map, a
        // map emptied past the limit, or one whose element type has no
        // teardown; the side data goes with the drop glue that follows.
        unsafe { ManuallyDrop::drop(&mut self.map) };
    }
}

impl<V: Teardown> ObjectMapOf<V> {
    /// The teardown of a unique object past the depth limit (or, without
    /// `std`, one that has a container value), out of line so a shallow drop
    /// does not carry it.
    #[cold]
    #[inline(never)]
    fn tear_down_cold(&mut self) {
        // Release any shared `extra` (or one whose `shadows` is shared or
        // absent) up front (refcount decrement only, no recursion) so a child
        // inside `map` that holds the other handle on the same side list
        // becomes its last owner and tears it down iteratively rather than
        // leaving `self.extra`'s shadows unique for drop glue.
        let keep_extra = self.extra.as_ref().is_some_and(|e| {
            Rc::strong_count(e) == 1 && e.shadows.as_ref().is_some_and(|s| Rc::strong_count(s) == 1)
        });
        if !keep_extra {
            self.extra = None;
        }
        if let Some(side) = self.unique_shadows() {
            side.live_pos = Vec::new();
            while let Some(entry) = side.order.pop() {
                if let Occurrence::Shadow(_, child) = entry {
                    if child.is_unique_container() {
                        super::tear_down_value(child);
                    }
                }
            }
            self.extra = None;
        }
        if let Some(map) = self.unique_map() {
            let entries = map.teardown_entries_mut();
            while let Some((_, child)) = entries.pop() {
                if child.is_unique_container() {
                    super::tear_down_value(child);
                }
            }
        }
    }
}

impl<V: Teardown + Clone> ObjectMapOf<V> {
    /// Consume the wrapper, yielding the collapsed `IndexMap` -- by move when
    /// this handle was the last one, by copy otherwise. Shadows and source
    /// handles are dropped.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn into_index_map(self) -> IndexMap<String, V> {
        self.into_field_map().into()
    }

    /// Consume the wrapper, yielding the collapsed view's [`FieldMap`] -- by
    /// move when this handle was the last one, by copy otherwise. Shadows and
    /// source handles are dropped.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn into_field_map(self) -> FieldMap<V> {
        match Rc::try_unwrap(self.into_parts().0) {
            Ok(map) => map,
            Err(shared) => {
                note_forced_copy!(ObjectUnwrap);
                (*shared).clone()
            }
        }
    }

    /// Consume the wrapper, yielding every entry in document order -- by
    /// move when this handle was the last one, by copy otherwise.
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn into_occurrences(self) -> Vec<(String, V)> {
        let (map, extra) = self.into_parts();
        let shadows = extra.and_then(|e| match Rc::try_unwrap(e) {
            Ok(e) => e.shadows,
            Err(shared) => shared.shadows.clone(),
        });
        let (map, shadows) = {
            let shared = Rc::strong_count(&map) > 1;
            if shared {
                note_forced_copy!(ObjectUnwrap);
            }
            (
                Rc::try_unwrap(map).unwrap_or_else(|shared| (*shared).clone()),
                shadows.map(|s| Rc::try_unwrap(s).unwrap_or_else(|shared| (*shared).clone())),
            )
        };
        let Some(shadows) = shadows else {
            return map.into_iter().collect();
        };
        let mut slots: Vec<Option<(String, V)>> = map.into_iter().map(Some).collect();
        shadows
            .order
            .into_iter()
            .map(|entry| match entry {
                Occurrence::Shadow(key, value) => (key, value),
                Occurrence::Live(slot) => slots[slot]
                    .take()
                    .expect("each map slot is live exactly once"),
            })
            .collect()
    }

    /// Drops every shadow, leaving the collapsed view -- the answer a reader
    /// of the bare `IndexMap` always gave. If any shadow was present, also
    /// clears any attached source handle because the object's occurrences
    /// changed (ADR-0030 Q5).
    #[inline]
    pub fn collapse(&mut self) {
        if self.has_shadows() {
            clear_source_extra_cold(&mut self.extra);
            clear_shadows_extra_cold(&mut self.extra);
            if self.key_notes().is_some() {
                edit_key_notes_cold(&mut self.extra, KeyNotes::collapse);
            }
        }
    }

    /// Appends an entry for `key`, keeping an earlier entry for the same key.
    ///
    /// For a key the object does not have this is [`insert`](Self::insert).
    /// For one it has, the existing live entry becomes a shadow at its
    /// position and the new value goes live at the end of the document order,
    /// while the collapsed view keeps the key at its first entry's slot with
    /// the new value -- the `IndexMap` you get by inserting the entries in
    /// order.
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn push_occurrence(&mut self, key: String, value: V) {
        if self.extra.is_some() {
            clear_source_extra_cold(&mut self.extra);
            if key == "<<" {
                clear_copied_merge_extra_cold(&mut self.extra);
            }
        }
        let map = map_mut(&mut self.map);
        let (slot, old) = map.insert_full(key, value);
        let Some(old_value) = old else {
            if let Some(shadows) = live_shadows_mut(&mut self.extra) {
                shadows.push_live(slot);
            }
            self.note_new_key(slot);
            return;
        };
        self.shadow_replaced(slot, old_value);
    }

    /// The value at `slot` of the collapsed view was just replaced by a later entry of the same key
    /// (a caller that filled a plain `IndexMap` with `insert_full`, then moved it in with
    /// [`From`]): keep the replaced `old` value as the key's earlier entry. The same step
    /// [`push_occurrence`](Self::push_occurrence) takes on a repeat, so a builder can use the
    /// plain map's single-lookup `insert_full` for every member and pay for the side list only
    /// at the first repeat.
    pub fn shadow_replaced(&mut self, slot: usize, old: V) {
        self.clear_source();
        // `insert_full` dropped the incoming key for an existing one, so the
        // shadow takes a copy of the map's. Only a repeat pays this; a key
        // seen for the first time never reaches here.
        let key = self
            .map
            .get_index(slot)
            .map(|(k, _)| k)
            .expect("the replaced slot is live");
        let len = self.map.len();
        let extra = Rc::make_mut(self.extra.get_or_insert_with(|| {
            Rc::new(ObjectExtra {
                shadows: None,
                meta: None,
            })
        }));
        let shadows = shadows_mut(
            extra
                .shadows
                .get_or_insert_with(|| Rc::new(Shadows::with_live_slots(len))),
        );
        let pos = shadows.live_pos[slot];
        shadows.order[pos] = Occurrence::Shadow(key.to_owned(), old);
        shadows.live_pos[slot] = shadows.order.len();
        shadows.order.push(Occurrence::Live(slot));
        note_new_entry_cold(&mut self.extra, key);
    }

    /// A mutable reference to the earliest entry for `key`.
    ///
    /// The one method that writes through to a shadow rather than the live
    /// entry: yq's `+` overwrites the *first* entry of a repeated key. The
    /// map is copied first even when the entry is a shadow, so two handles
    /// that differ only in a shadow never share a map pointer.
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn first_occurrence_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        Q: ?Sized + AsRef<str>,
    {
        self.clear_source();
        let map = map_mut(&mut self.map);
        let Some(shadows) = live_shadows_mut(&mut self.extra) else {
            return map.get_mut(key);
        };
        let mut found = None;
        for (pos, entry) in shadows.order.iter().enumerate() {
            let hit = match entry {
                Occurrence::Shadow(shadow_key, _) => shadow_key == key.as_ref(),
                Occurrence::Live(slot) => map
                    .get_index(*slot)
                    .is_some_and(|(live_key, _)| live_key == key.as_ref()),
            };
            if hit {
                found = Some(pos);
                break;
            }
        }
        match &mut shadows.order[found?] {
            Occurrence::Shadow(_, value) => Some(value),
            Occurrence::Live(slot) => map.get_index_mut(*slot).map(|(_, value)| value),
        }
    }

    /// yq's `self + other` (ADR-0027, #1344): each entry of `other` overwrites the *first* entry
    /// here that `same` takes for its key, and is appended where there is none. `same` is given the
    /// keys' text and the notes of both (#6547).
    ///
    /// In place, so that a fold that adds one entry at a time does not rebuild what it has. Only
    /// where `other` has a key that is here are the earlier entries looked for, in one walk.
    #[cold]
    #[inline(never)]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub(crate) fn add_entries(
        &mut self,
        other: Self,
        same: impl Fn(&str, Option<&KeyNote>, Option<&KeyNote>) -> bool,
    ) {
        if other.is_empty() {
            return;
        }
        let copied_merge = if other.contains_key("<<") {
            other.has_copied_merge()
        } else {
            self.has_copied_merge()
        };
        let mut earlier: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let repeats = || other.keys().any(|key| self.contains_key(key));
        if let Some(shadows) = self.shadows().filter(|_| repeats()) {
            let count = shadows.order.len() - shadows.live_pos.len();
            let shadowed = shadows.order.iter().enumerate();
            let shadowed = shadowed.filter_map(|(at, entry)| match entry {
                Occurrence::Shadow(key, _) => Some((at, key)),
                Occurrence::Live(_) => None,
            });
            // Ends at the last one, however many entries follow it.
            for (at, key) in shadowed.take(count) {
                if other.contains_key(key) {
                    earlier.entry(key.clone()).or_default().push(at);
                }
            }
        }
        // No notes at all where no key has one.
        let notes: Vec<Option<KeyNote>> = other
            .occurrence_notes()
            .into_iter()
            .map(Option::<&KeyNote>::cloned)
            .collect();
        let notes = notes.into_iter().chain(core::iter::repeat(None));
        for ((key, value), note) in other.into_occurrences().into_iter().zip(notes) {
            let live = self.map.get_index_of(key.as_str()).map(|slot| {
                let shadows = self.shadows();
                shadows.map_or(slot, |shadows| shadows.live_pos[slot])
            });
            let places = earlier.get(&key).into_iter().flatten().copied().chain(live);
            let later = earlier.get(&key).map_or(0, Vec::len);
            let found = places.enumerate().find(|(nth, _)| {
                let held = self.key_notes();
                let held = held.and_then(|notes| notes.nth_back(&key, later - nth));
                same(&key, held, note.as_ref())
            });
            if let Some((_, at)) = found {
                *self.occurrence_at_mut(at) = value;
                if key == "<<" {
                    self.set_key_note_at(at, note);
                }
                continue;
            }
            if let Some(live) = live {
                earlier.entry(key.clone()).or_default().push(live);
            }
            if note.is_some() {
                self.push_occurrence(key.clone(), value);
                self.set_key_note(&key, note);
            } else {
                self.push_occurrence(key, value);
            }
        }
        if copied_merge {
            self.set_copied_merge(true);
        } else {
            self.clear_copied_merge();
        }
    }

    /// The value of the entry at `at` in [`occurrences`](Self::occurrences)' order. The map is
    /// copied first as [`first_occurrence_mut`](Self::first_occurrence_mut) does.
    fn occurrence_at_mut(&mut self, at: usize) -> &mut V {
        self.clear_source();
        let map = map_mut(&mut self.map);
        let slot = match live_shadows_mut(&mut self.extra) {
            None => at,
            Some(shadows) => match &mut shadows.order[at] {
                Occurrence::Shadow(_, value) => return value,
                Occurrence::Live(slot) => *slot,
            },
        };
        let (_, value) = map.get_index_mut(slot).expect("an entry of this object");
        value
    }

    /// Sets the note of the entry at `at`, which may be an earlier one of its key.
    fn set_key_note_at(&mut self, at: usize, note: Option<KeyNote>) {
        if self.occurrence_notes().get(at).copied().flatten() == note.as_ref() {
            return;
        }
        let mut notes = KeyNotes::new();
        let held = self.occurrence_notes();
        for (nth, (key, _)) in self.occurrences().enumerate() {
            let own = if nth == at {
                note.clone()
            } else {
                held.get(nth).copied().flatten().cloned()
            };
            notes.push(key, own);
        }
        self.set_key_notes(notes);
    }

    /// A mutable reference to the value for `key` -- the live (last) entry
    /// when the key repeats.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        Q: ?Sized + AsRef<str>,
    {
        self.clear_source();
        map_mut(&mut self.map).get_mut(key)
    }

    /// A mutable reference to the entry at `index` of the collapsed view.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn get_index_mut(&mut self, index: usize) -> Option<(&str, &mut V)> {
        self.clear_source();
        map_mut(&mut self.map).get_index_mut(index)
    }

    /// [`get_index_mut`](Self::get_index_mut) for an object that carries
    /// neither shadows nor a source handle (`extra` is `None`), which skips
    /// [`clear_source`](Self::clear_source)'s check (#8913).
    ///
    /// For a caller that built the object itself in `jq` mode, where I4
    /// guarantees there is nothing to clear: the JSON reader's per-field
    /// sibling lookup, which ran the check once per field (#8911). The
    /// precondition is asserted in debug builds; in a release build a
    /// violation would leave a stale source handle on the object, so a new
    /// caller must establish it the same way.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub(crate) fn get_index_mut_unsourced(&mut self, index: usize) -> Option<(&str, &mut V)> {
        debug_assert!(
            self.extra.is_none(),
            "get_index_mut_unsourced on an object with shadows or a source handle"
        );
        map_mut(&mut self.map).get_index_mut(index)
    }

    /// Mutable iteration over the collapsed view's values.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn iter_mut(&mut self) -> field_map::IterMut<'_, V> {
        self.clear_source();
        map_mut(&mut self.map).iter_mut()
    }

    /// Mutable iteration over the collapsed view's values.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn values_mut(&mut self) -> field_map::ValuesMut<'_, V> {
        self.clear_source();
        map_mut(&mut self.map).values_mut()
    }

    /// [`FieldMap::promote_keys`] on the collapsed view.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn promote_keys(&mut self) {
        map_mut(&mut self.map).promote_keys();
    }

    /// [`FieldMap::own_keys`] on the collapsed view.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn own_keys(&mut self) {
        map_mut(&mut self.map).own_keys();
    }

    /// The slot, key and a mutable reference to the value for `key` -- the
    /// live (last) entry when the key repeats.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn get_full_mut<Q>(&mut self, key: &Q) -> Option<(usize, &str, &mut V)>
    where
        Q: ?Sized + AsRef<str>,
    {
        self.clear_source();
        map_mut(&mut self.map).get_full_mut(key)
    }

    /// The key and a mutable reference to the value for `key`.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn get_key_value_mut<Q>(&mut self, key: &Q) -> Option<(&str, &mut V)>
    where
        Q: ?Sized + AsRef<str>,
    {
        self.clear_source();
        map_mut(&mut self.map).get_key_value_mut(key)
    }

    /// The collapsed view's first entry, mutably.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn first_mut(&mut self) -> Option<(&str, &mut V)> {
        self.clear_source();
        map_mut(&mut self.map).first_mut()
    }

    /// The collapsed view's last entry, mutably.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn last_mut(&mut self) -> Option<(&str, &mut V)> {
        self.clear_source();
        map_mut(&mut self.map).last_mut()
    }

    /// Sets `key` to `value`, returning the value it replaced.
    ///
    /// An existing key's live (last) entry is replaced and earlier entries
    /// stay (`.a = 5` over `a: 1 / a: 2` is `a: 1 / a: 5`); a new key is
    /// appended.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn insert(&mut self, key: String, value: V) -> Option<V> {
        self.insert_shared(SharableString::from(key), value)
    }

    /// [`insert`](Self::insert) with a key that may share its storage
    /// ([`FieldMap::insert_shared`]): a new key is stored as the handle given,
    /// as jq's `jv_object_set` stores the key `jv` it is given (#7401).
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn insert_shared(&mut self, key: SharableString, value: V) -> Option<V> {
        let map = map_mut(&mut self.map);
        if self.extra.is_none() {
            return map.insert_shared(key, value);
        }
        clear_source_extra_cold(&mut self.extra);
        if key.as_str() == "<<" {
            clear_copied_merge_extra_cold(&mut self.extra);
        }
        if self.extra.is_none() {
            return map.insert_shared(key, value);
        }
        let (slot, old) = map.insert_shared_full(key, value);
        if old.is_none() {
            // Only a new key changes the side list; replacing a live value
            // must not copy a side list another handle shares.
            if let Some(shadows) = live_shadows_mut(&mut self.extra) {
                shadows.push_live(slot);
            }
            self.note_new_key(slot);
        }
        old
    }

    /// Records that the key just appended at `slot` has no note.
    #[inline]
    fn note_new_key(&mut self, slot: usize) {
        if self.extra.is_some() {
            if let Some((key, _)) = self.map.get_index(slot) {
                note_new_entry_cold(&mut self.extra, key);
            }
        }
    }

    /// The entry for `key`, for in-place insertion.
    ///
    /// Narrower than [`IndexMap::entry`] on purpose: it offers no removal, so
    /// a site that wants one (`OccupiedEntry::remove`) fails to compile and
    /// has to choose between [`shift_remove`](Self::shift_remove) and
    /// [`collapse`](Self::collapse).
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn entry(&mut self, key: String) -> ObjectMapEntry<'_, V> {
        self.entry_shared(SharableString::from(key))
    }

    /// [`entry`](Self::entry) taking a [`SharableString`] key without heap conversion.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn entry_shared(&mut self, key: SharableString) -> ObjectMapEntry<'_, V> {
        self.clear_source();
        let map = map_mut(&mut self.map);
        match map.entry_shared(key) {
            field_map::Entry::Occupied(entry) => ObjectMapEntry::Occupied(OccupiedMapEntry(entry)),
            field_map::Entry::Vacant(entry) => ObjectMapEntry::Vacant(VacantMapEntry {
                entry,
                extra: &mut self.extra,
            }),
        }
    }

    /// Consume `self` into `(SharableString, V)` pairs without allocating heap `String`s for
    /// inline or shared keys.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn into_shared_iter(self) -> ObjectMapSharedIntoIter<V> {
        match Rc::try_unwrap(self.into_parts().0) {
            Ok(map) => ObjectMapSharedIntoIter::Owned(map.into_fields().into_iter()),
            Err(shared) => {
                note_forced_copy!(ObjectUnwrap);
                let end = shared.len();
                ObjectMapSharedIntoIter::Shared {
                    map: shared,
                    next: 0,
                    end,
                }
            }
        }
    }

    /// Removes every entry for `key` and returns the live (last) one's value,
    /// keeping the remaining entries' order.
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn shift_remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        Q: ?Sized + AsRef<str>,
    {
        if self.extra.is_some() {
            clear_source_extra_cold(&mut self.extra);
            if key.as_ref() == "<<" {
                clear_copied_merge_extra_cold(&mut self.extra);
            }
        }
        let map = map_mut(&mut self.map);
        let (slot, value) = map.shift_remove_slot_value(key)?;
        if let Some(shadows) = live_shadows_mut(&mut self.extra) {
            shadows.order.retain_mut(|entry| match entry {
                Occurrence::Live(live) if *live == slot => false,
                Occurrence::Live(live) => {
                    if *live > slot {
                        *live -= 1;
                    }
                    true
                }
                Occurrence::Shadow(shadow_key, _) => *shadow_key != key.as_ref(),
            });
            shadows.rebuild_live_pos(map.len());
            if shadows.has_no_shadow(map.len()) {
                clear_shadows_extra_cold(&mut self.extra);
            }
        }
        if self.extra.is_some() {
            forget_key_note_cold(&mut self.extra, key.as_ref());
        }
        Some(value)
    }

    /// Removes every entry for `key` and returns the live (last) one's value,
    /// moving the collapsed view's last key into the hole as
    /// [`IndexMap::swap_remove`] does.
    ///
    /// While another key still repeats, the full view keeps its document
    /// order; once no shadow is left it is the collapsed view's permuted
    /// slot order, as for any object.
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn swap_remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        Q: ?Sized + AsRef<str>,
    {
        if self.extra.is_some() {
            clear_source_extra_cold(&mut self.extra);
            if key.as_ref() == "<<" {
                clear_copied_merge_extra_cold(&mut self.extra);
            }
        }
        let map = map_mut(&mut self.map);
        let (slot, value) = map.swap_remove_slot_value(key)?;
        if let Some(shadows) = live_shadows_mut(&mut self.extra) {
            // The key that sat in the last slot now sits in `slot`.
            let moved_from = map.len();
            shadows.order.retain_mut(|entry| match entry {
                Occurrence::Live(live) if *live == slot => false,
                Occurrence::Live(live) => {
                    if *live == moved_from {
                        *live = slot;
                    }
                    true
                }
                Occurrence::Shadow(shadow_key, _) => *shadow_key != key.as_ref(),
            });
            shadows.rebuild_live_pos(map.len());
            if shadows.has_no_shadow(map.len()) {
                clear_shadows_extra_cold(&mut self.extra);
            }
        }
        if self.extra.is_some() {
            forget_key_note_cold(&mut self.extra, key.as_ref());
        }
        Some(value)
    }

    /// Keeps the keys `keep` accepts, judging each by its live entry; a key
    /// that goes takes every one of its entries with it.
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn retain<F>(&mut self, mut keep: F)
    where
        F: FnMut(&str, &mut V) -> bool,
    {
        self.clear_source();
        let map = map_mut(&mut self.map);
        let Some(shadows) = live_shadows_mut(&mut self.extra) else {
            map.retain(keep);
            if self.has_copied_merge() && !self.map.contains_key("<<") {
                self.clear_copied_merge();
            }
            self.forget_notes_of_absent_keys();
            return;
        };
        let mut new_slot: Vec<Option<usize>> = Vec::with_capacity(map.len());
        let mut kept = 0;
        map.retain(|key, value| {
            let k = keep(key, value);
            new_slot.push(if k {
                kept += 1;
                Some(kept - 1)
            } else {
                None
            });
            k
        });
        let map = &*map;
        shadows.order.retain_mut(|entry| match entry {
            Occurrence::Live(live) => match new_slot[*live] {
                Some(slot) => {
                    *live = slot;
                    true
                }
                None => false,
            },
            Occurrence::Shadow(shadow_key, _) => map.contains_key(shadow_key),
        });
        shadows.rebuild_live_pos(map.len());
        if shadows.has_no_shadow(map.len()) {
            clear_shadows_extra_cold(&mut self.extra);
        }
        if self.has_copied_merge() && !self.map.contains_key("<<") {
            self.clear_copied_merge();
        }
        self.forget_notes_of_absent_keys();
    }

    /// Forgets the notes of every key that [`retain`](Self::retain) dropped.
    fn forget_notes_of_absent_keys(&mut self) {
        let map = &self.map;
        let is_gone = |key: &str| !map.contains_key(key);
        if key_notes_of(&self.extra).is_some_and(|notes| notes.by_key.keys().any(is_gone)) {
            edit_key_notes_cold(&mut self.extra, |notes| {
                notes.by_key.retain(|key, _| !is_gone(key));
            });
        }
    }

    /// Removes every entry.
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn clear(&mut self) {
        map_mut(&mut self.map).clear();
        self.extra = None;
    }
}

/// The entry for one key of an [`ObjectMapOf`], from
/// [`ObjectMapOf::entry`]. Insertion only; see there for why.
pub enum ObjectMapEntry<'a, V> {
    /// The object already has the key.
    Occupied(OccupiedMapEntry<'a, V>),
    /// The object does not have the key.
    Vacant(VacantMapEntry<'a, V>),
}

/// An [`ObjectMapEntry`] for a key the object has: its live (last) entry.
pub struct OccupiedMapEntry<'a, V>(field_map::OccupiedEntry<'a, V>);

/// An [`ObjectMapEntry`] for a key the object lacks.
pub struct VacantMapEntry<'a, V> {
    entry: field_map::VacantEntry<'a, V>,
    extra: &'a mut Option<ExtraInnerOf<V>>,
}

impl<'a, V> OccupiedMapEntry<'a, V> {
    /// The key.
    #[inline]
    pub fn key(&self) -> &str {
        self.0.key()
    }

    /// The live value.
    #[inline]
    pub fn get(&self) -> &V {
        self.0.get()
    }

    /// The live value, mutably.
    #[inline]
    pub fn get_mut(&mut self) -> &mut V {
        self.0.get_mut()
    }

    /// The live value, mutably, for as long as the object is borrowed.
    #[inline]
    pub fn into_mut(self) -> &'a mut V {
        self.0.into_mut()
    }

    /// Replaces the live value, returning the old one.
    #[inline]
    pub fn insert(&mut self, value: V) -> V {
        self.0.insert(value)
    }
}

impl<V> VacantMapEntry<'_, V> {
    /// The key that would be inserted.
    #[inline]
    pub fn key(&self) -> &str {
        self.entry.key()
    }
}

impl<'a, V: Clone> VacantMapEntry<'a, V> {
    /// Appends the key with `value`.
    #[inline]
    pub fn insert(self, value: V) -> &'a mut V {
        let slot = self.entry.index();
        if let Some(shadows) = live_shadows_mut(self.extra) {
            shadows.push_live(slot);
        }
        if self.extra.is_some() {
            note_new_entry_cold(self.extra, self.entry.key());
        }
        self.entry.insert(value)
    }
}

impl<V> ObjectMapEntry<'_, V> {
    /// The key this entry is for.
    #[inline]
    pub fn key(&self) -> &str {
        match self {
            Self::Occupied(entry) => entry.key(),
            Self::Vacant(entry) => entry.key(),
        }
    }
}

impl<'a, V: Clone> ObjectMapEntry<'a, V> {
    /// Runs `f` on the key's live value if the object has the key, then
    /// returns the entry for chaining.
    #[inline]
    pub fn and_modify<F: FnOnce(&mut V)>(mut self, f: F) -> Self {
        if let Self::Occupied(entry) = &mut self {
            f(entry.get_mut());
        }
        self
    }

    /// The key's live value, inserting `default` first if the key is absent.
    #[inline]
    pub fn or_insert(self, default: V) -> &'a mut V {
        self.or_insert_with(|| default)
    }

    /// The key's live value, inserting `make()` first if the key is absent.
    #[inline]
    pub fn or_insert_with<F: FnOnce() -> V>(self, make: F) -> &'a mut V {
        match self {
            Self::Occupied(entry) => entry.into_mut(),
            Self::Vacant(entry) => entry.insert(make()),
        }
    }

    /// The key's live value, inserting `V::default()` first if the key is
    /// absent.
    #[inline]
    pub fn or_default(self) -> &'a mut V
    where
        V: Default,
    {
        self.or_insert_with(V::default)
    }
}

/// Iteration over every entry of an [`ObjectMapOf`] in document order; see
/// [`ObjectMapOf::occurrences`].
pub struct Occurrences<'a, V>(OccurrencesInner<'a, V>);

enum OccurrencesInner<'a, V> {
    /// No key repeats: the collapsed view's own iterator.
    Plain(field_map::Iter<'a, V>),
    /// Some key repeats: the side list, with live entries read from `map`.
    Ordered {
        map: &'a FieldMap<V>,
        entries: core::slice::Iter<'a, Occurrence<V>>,
    },
}

impl<'a, V> Occurrences<'a, V> {
    /// The same iteration, each entry flagged `true` when it is its key's live (last) entry and
    /// `false` when it is a shadow -- for a writer that keys per-entry presentation by key and must
    /// not hand a shadow its live entry's.
    #[inline]
    pub fn flagged(self) -> FlaggedOccurrences<'a, V> {
        FlaggedOccurrences(self)
    }

    #[inline]
    fn next_flagged(&mut self) -> Option<(&'a str, &'a V, bool)> {
        match &mut self.0 {
            OccurrencesInner::Plain(iter) => iter.next().map(|(k, v)| (k, v, true)),
            OccurrencesInner::Ordered { map, entries } => {
                let entry = entries.next()?;
                Self::resolve(map, entry).map(|(k, v)| (k, v, matches!(entry, Occurrence::Live(_))))
            }
        }
    }

    #[inline]
    fn resolve(map: &'a FieldMap<V>, entry: &'a Occurrence<V>) -> Option<(&'a str, &'a V)> {
        match entry {
            Occurrence::Shadow(key, value) => Some((key.as_str(), value)),
            Occurrence::Live(slot) => map.get_index(*slot),
        }
    }
}

/// [`Occurrences::flagged`]'s iterator.
pub struct FlaggedOccurrences<'a, V>(Occurrences<'a, V>);

impl<'a, V> Iterator for FlaggedOccurrences<'a, V> {
    type Item = (&'a str, &'a V, bool);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next_flagged()
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<'a, V> Iterator for Occurrences<'a, V> {
    type Item = (&'a str, &'a V);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            OccurrencesInner::Plain(iter) => iter.next(),
            OccurrencesInner::Ordered { map, entries } => Self::resolve(map, entries.next()?),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            OccurrencesInner::Plain(iter) => iter.size_hint(),
            OccurrencesInner::Ordered { entries, .. } => entries.size_hint(),
        }
    }
}

impl<V> DoubleEndedIterator for Occurrences<'_, V> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            OccurrencesInner::Plain(iter) => iter.next_back(),
            OccurrencesInner::Ordered { map, entries } => Self::resolve(map, entries.next_back()?),
        }
    }
}

impl<V> ExactSizeIterator for Occurrences<'_, V> {}

// Hand-written rather than derived: a derive would put a `V: Default`
// / `V: Clone` bound on the *container*, but an empty or cloned one
// needs nothing of its value type beyond what the clone itself needs.
// `OwnedValue` has no `Default` at all, so `#[derive(Default)]` would
// not even compile here.
impl<V: Teardown> Default for ObjectMapOf<V> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

/// A refcount bump per pointer: the copy is deferred to the first write
/// through either handle.
impl<V: Teardown + Clone> Clone for ObjectMapOf<V> {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            map: self.map.clone(),
            extra: self.extra.clone(),
        }
    }
}

/// jq-value equality: the collapsed views. [`ObjectMapOf::eq_occurrences`] is
/// the comparison that sees repeated keys.
impl<V: Teardown + PartialEq> PartialEq for ObjectMapOf<V> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

/// Transparent, so `{:?}` on an `OwnedValue` prints the bare
/// container exactly as it did before the wrapper existed. A derived
/// `Debug` would print the wrapper's name -- a cosmetic but real
/// change to what a downstream `println!("{:?}", value)` shows, for a
/// type whose whole purpose is to be invisible.
impl<V: Teardown + core::fmt::Debug> core::fmt::Debug for ObjectMapOf<V> {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&**self, f)
    }
}

impl<V: Teardown> Deref for ObjectMapOf<V> {
    type Target = FieldMap<V>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

/// The copy-on-write point, and the point where shadows, source handles and key
/// notes are dropped: a raw `&mut FieldMap` cannot keep them in step, so the caller gets
/// today's answer rather than a mix of today's answer and yq's.
impl<V: Teardown + Clone> DerefMut for ObjectMapOf<V> {
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.extra = None;
        map_mut(&mut self.map)
    }
}

impl<V: Teardown> From<IndexMap<String, V>> for ObjectMapOf<V> {
    #[inline]
    fn from(map: IndexMap<String, V>) -> Self {
        Self::from(FieldMap::from(map))
    }
}

impl<V: Teardown> From<FieldMap<V>> for ObjectMapOf<V> {
    #[inline]
    fn from(map: FieldMap<V>) -> Self {
        Self {
            map: ManuallyDrop::new(Rc::new(map)),
            extra: None,
        }
    }
}

impl<V: Teardown + Clone> From<ObjectMapOf<V>> for IndexMap<String, V> {
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn from(wrapper: ObjectMapOf<V>) -> Self {
        wrapper.into_index_map()
    }
}

impl<V: Teardown> FromIterator<(String, V)> for ObjectMapOf<V> {
    #[inline]
    fn from_iter<I: IntoIterator<Item = (String, V)>>(iter: I) -> Self {
        Self::from(FieldMap::from_iter(iter))
    }
}

impl<V: Teardown + Clone> ObjectMapOf<V> {
    /// Reserve capacity for `additional` more fields without dropping repeated-key shadows.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn reserve(&mut self, additional: usize) {
        map_mut(&mut self.map).reserve(additional);
    }

    /// Merge all collapsed entries of `other` into `self`, pre-sizing (and
    /// pre-promoting `Small -> Large` when needed) and preserving promoted
    /// [`SharableString`] key sharing without cloning keys to owned `String`s. A key both have
    /// keeps this object's note (#6547): it is this object's entry, with another value.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn extend_from_map(&mut self, other: Self) {
        if other.is_empty() {
            return;
        }
        let result_copied_merge = if self.extra.is_some() || other.extra.is_some() {
            if other.contains_key("<<") {
                other.has_copied_merge()
            } else {
                self.has_copied_merge()
            }
        } else {
            false
        };
        let notes = if self.extra.is_some() || other.extra.is_some() {
            self.extended_key_notes(&other)
        } else {
            KeyNotes::new()
        };
        let target = &mut **self;
        let (other_map, _extra) = other.into_parts();
        match Rc::try_unwrap(other_map) {
            Ok(owned_other) => target.extend_from_field_map(owned_other),
            Err(shared_other) => {
                note_forced_copy!(ObjectUnwrap);
                target.extend_from_field_map_ref(&shared_other);
            }
        }
        if result_copied_merge {
            self.set_copied_merge(true);
        }
        if !notes.is_empty() {
            self.set_key_notes(notes);
        }
    }

    /// The live entries' notes of this object extended with `other`.
    #[cold]
    #[inline(never)]
    fn extended_key_notes(&self, other: &Self) -> KeyNotes {
        let held = |map: &Self| {
            let mut notes = map.key_notes().cloned().unwrap_or_default();
            notes.collapse();
            notes
        };
        if self.map.is_empty() {
            return held(other);
        }
        let mut notes = held(self);
        if notes.rest.is_some() || other.key_notes().is_some() {
            for key in other.map.keys().filter(|key| !self.map.contains_key(key)) {
                notes.push(key, other.key_note(key).cloned());
            }
        }
        notes
    }
}

impl<V: Teardown + Clone> Extend<(String, V)> for ObjectMapOf<V> {
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn extend<I: IntoIterator<Item = (String, V)>>(&mut self, iter: I) {
        (**self).extend(iter);
    }
}

/// By-value iteration over an [`ObjectMapOf`]'s collapsed view preserving [`SharableString`] keys.
pub enum ObjectMapSharedIntoIter<V> {
    /// This handle owned the map outright.
    Owned(alloc::vec::IntoIter<(SharableString, V)>),
    /// Another handle still shares the map; entries in `next..end` are cloned on demand.
    Shared {
        map: Rc<FieldMap<V>>,
        next: usize,
        end: usize,
    },
}

impl<V: Clone> Iterator for ObjectMapSharedIntoIter<V> {
    type Item = (SharableString, V);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Owned(iter) => iter.next(),
            Self::Shared { map, next, end } => {
                if *next >= *end {
                    return None;
                }
                let k = map.key_at(*next)?.clone();
                let (_, v) = map.get_index(*next)?;
                *next += 1;
                Some((k, v.clone()))
            }
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Owned(iter) => iter.size_hint(),
            Self::Shared { next, end, .. } => {
                let n = end - next;
                (n, Some(n))
            }
        }
    }
}

impl<V: Clone> ExactSizeIterator for ObjectMapSharedIntoIter<V> {}

/// By-value iteration over an [`ObjectMapOf`]'s collapsed view.
///
/// The map's own iterator when this handle was the last one, otherwise one
/// pass over the shared map cloning each entry as it goes -- never a copy of
/// the whole map first and a second pass to consume it (#2999 review).
pub enum ObjectMapIntoIter<V> {
    /// This handle owned the map outright.
    Owned(field_map::IntoIter<V>),
    /// Another handle still shares the map; the entries in `next..end` are
    /// cloned out, from either end (`DoubleEndedIterator`, like the owned
    /// form).
    Shared {
        /// The map every remaining entry is cloned from.
        map: Rc<FieldMap<V>>,
        /// Index of the next entry from the front.
        next: usize,
        /// One past the next entry from the back.
        end: usize,
    },
}

impl<V: Clone> Iterator for ObjectMapIntoIter<V> {
    type Item = (String, V);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Owned(iter) => iter.next(),
            Self::Shared { map, next, end } => {
                if next >= end {
                    return None;
                }
                let (k, v) = map.get_index(*next)?;
                *next += 1;
                Some((k.to_owned(), v.clone()))
            }
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Owned(iter) => iter.size_hint(),
            Self::Shared { next, end, .. } => {
                let n = end - next;
                (n, Some(n))
            }
        }
    }
}

impl<V: Clone> DoubleEndedIterator for ObjectMapIntoIter<V> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Self::Owned(iter) => iter.next_back(),
            Self::Shared { map, next, end } => {
                if next >= end {
                    return None;
                }
                *end -= 1;
                let (k, v) = map.get_index(*end)?;
                Some((k.to_owned(), v.clone()))
            }
        }
    }
}

impl<V: Clone> ExactSizeIterator for ObjectMapIntoIter<V> {}

impl<V: Teardown + Clone> IntoIterator for ObjectMapOf<V> {
    type Item = (String, V);
    type IntoIter = ObjectMapIntoIter<V>;

    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn into_iter(self) -> Self::IntoIter {
        match Rc::try_unwrap(self.into_parts().0) {
            Ok(map) => ObjectMapIntoIter::Owned(map.into_iter()),
            Err(shared) => {
                note_forced_copy!(ObjectUnwrap);
                let end = shared.len();
                ObjectMapIntoIter::Shared {
                    map: shared,
                    next: 0,
                    end,
                }
            }
        }
    }
}

impl<'a, V: Teardown> IntoIterator for &'a ObjectMapOf<V> {
    type Item = (&'a str, &'a V);
    type IntoIter = field_map::Iter<'a, V>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.map.iter()
    }
}

impl<'a, V: Teardown + Clone> IntoIterator for &'a mut ObjectMapOf<V> {
    type Item = (&'a str, &'a mut V);
    type IntoIter = field_map::IterMut<'a, V>;

    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[cfg(test)]
impl<V: Teardown> ObjectMapOf<V> {
    /// Checks every structural invariant of the side data (I2 and the
    /// bookkeeping the shadow-aware methods rely on).
    fn assert_invariants(&self) {
        let map = &self.map;
        let Some(extra) = self.extra.as_deref() else {
            return;
        };
        assert!(
            extra.shadows.is_some() || extra.meta.is_some(),
            "I2: an empty ObjectExtra is kept"
        );
        if let Some(meta) = extra.meta.as_deref() {
            assert!(
                meta.src.is_some() || meta.copied_merge || meta.notes.is_some(),
                "I2: an empty ObjectMeta is kept"
            );
            if let Some(notes) = meta.notes.as_deref() {
                assert!(!notes.is_empty(), "I2: an empty KeyNotes is kept");
                for (key, slots) in &notes.by_key {
                    let entries = self.occurrences().filter(|(k, _)| *k == key);
                    assert!(
                        slots.earlier.len() < entries.count(),
                        "more notes than entries for {key}"
                    );
                    let rest = notes.rest_for(key);
                    assert!(
                        slots.live.as_ref() != rest
                            || slots.earlier.iter().any(|note| note.as_ref() != rest),
                        "slots that say nothing are kept for {key}"
                    );
                }
            }
        }
        let Some(shadows) = extra.shadows.as_deref() else {
            return;
        };
        let shadow_count = shadows
            .order
            .iter()
            .filter(|entry| matches!(entry, Occurrence::Shadow(..)))
            .count();
        assert!(shadow_count > 0, "I2: a side list with no shadow is kept");
        assert_eq!(shadows.order.len(), map.len() + shadow_count);
        assert_eq!(shadows.live_pos.len(), map.len());
        let mut seen = vec![false; map.len()];
        for (pos, entry) in shadows.order.iter().enumerate() {
            match entry {
                Occurrence::Live(slot) => {
                    assert!(!seen[*slot], "slot {slot} is live twice");
                    seen[*slot] = true;
                    assert_eq!(shadows.live_pos[*slot], pos, "live_pos[{slot}]");
                }
                Occurrence::Shadow(key, _) => {
                    assert!(map.contains_key(key), "shadow of a missing key {key}");
                }
            }
        }
        assert!(seen.iter().all(|s| *s), "a map slot is never live");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexMap;
    use proptest::prelude::*;

    type Map = ObjectMapOf<u32>;

    impl Teardown for u32 {}

    /// An element that counts how many were made and how many were dropped,
    /// to pin that every by-value conversion drops each exactly once (#5782:
    /// they move the fields out of a wrapper that has a `Drop`).
    #[derive(Debug)]
    struct Counted(std::rc::Rc<core::cell::Cell<(usize, usize)>>);

    impl Counted {
        fn new(counter: &std::rc::Rc<core::cell::Cell<(usize, usize)>>) -> Self {
            let (made, dropped) = counter.get();
            counter.set((made + 1, dropped));
            Self(counter.clone())
        }
    }

    impl Clone for Counted {
        fn clone(&self) -> Self {
            Self::new(&self.0)
        }
    }

    impl Drop for Counted {
        fn drop(&mut self) {
            let (made, dropped) = self.0.get();
            self.0.set((made, dropped + 1));
        }
    }

    impl Teardown for Counted {}

    /// [`ObjectMapOf::add_entries`] against the plain list it stands for: every entry of the right
    /// side overwrites the first one of its key and type, or is appended (#6547).
    #[test]
    fn add_entries_is_the_entry_by_entry_sum_6547() {
        type Entry = (&'static str, Option<KeyNote>);
        let kinds: [Entry; 5] = [
            ("1", Some(KeyNote::Plain)),
            ("1", Some(KeyNote::Str)),
            ("2", Some(KeyNote::Str)),
            ("k", None),
            ("<<", Some(KeyNote::Merge)),
        ];
        let same = |key: &str, a: Option<&KeyNote>, b: Option<&KeyNote>| key == "<<" || a == b;
        let build = |entries: &[(Entry, u32)]| {
            let mut map = ObjectMapOf::<u32>::new();
            let mut notes = KeyNotes::new();
            for ((key, note), value) in entries {
                notes.push(key, note.clone());
                map.push_occurrence((*key).to_string(), *value);
            }
            map.set_key_notes(notes);
            map
        };
        // Every left side of up to three entries with every right side of up to two.
        let sides = |len: usize, first: u32| {
            (0..kinds.len().pow(len as u32)).map(move |mut code| {
                (0..len as u32)
                    .map(|at| {
                        let kind = code % 5;
                        code /= 5;
                        (kind, first + at)
                    })
                    .collect::<Vec<_>>()
            })
        };
        let typed = |side: Vec<(usize, u32)>| -> Vec<(Entry, u32)> {
            let entry = |(kind, value): (usize, u32)| (kinds[kind].clone(), value);
            side.into_iter().map(entry).collect()
        };
        for left in (0..=3).flat_map(|len| sides(len, 0)).map(typed) {
            for right in (1..=2).flat_map(|len| sides(len, 10)).map(typed) {
                let mut want = left.clone();
                for ((key, note), value) in right.clone() {
                    let first = want.iter_mut().find(|((held, held_note), _)| {
                        *held == key && same(key, held_note.as_ref(), note.as_ref())
                    });
                    match first {
                        Some(entry) => *entry = ((key, note), value),
                        None => want.push(((key, note), value)),
                    }
                }
                let mut sum = build(&left);
                let shared = sum.clone();
                sum.add_entries(build(&right), same);
                sum.assert_invariants();
                let notes = sum.occurrence_notes();
                let got: Vec<(Entry, u32)> = sum
                    .occurrences()
                    .enumerate()
                    .map(|(at, (key, value))| {
                        let (text, _) = kinds.iter().find(|(text, _)| *text == key).unwrap();
                        ((*text, notes.get(at).copied().flatten().cloned()), *value)
                    })
                    .collect();
                assert_eq!(got, want, "{left:?} + {right:?}");
                assert!(
                    shared.eq_occurrences(&build(&left)),
                    "a shared handle changed"
                );
            }
        }
    }

    #[test]
    fn every_by_value_conversion_drops_each_element_exactly_once_5782() {
        let counter = std::rc::Rc::new(core::cell::Cell::new((0, 0)));
        let build = || {
            let mut map = ObjectMapOf::new();
            for key in ["a", "b", "c"] {
                map.insert(key.to_string(), Counted::new(&counter));
            }
            map.push_occurrence("a".to_string(), Counted::new(&counter));
            map
        };
        drop(build().into_index_map());
        drop(build().into_occurrences());
        drop(build().into_iter().collect::<Vec<_>>());
        // A shared handle copies on the way out; the copies are counted too.
        let shared = build();
        drop(shared.clone().into_index_map());
        drop(shared);
        let (made, dropped) = counter.get();
        assert!(made > 0);
        assert_eq!(made, dropped, "every element made is dropped exactly once");
    }

    /// The array twin, for an element type without the teardown: its `Drop`
    /// releases the `ManuallyDrop` storage on every path, unique or shared,
    /// whole or after a by-value conversion (#5868).
    #[test]
    fn every_array_release_drops_each_element_exactly_once_5868() {
        use super::super::ArrayOf;
        let counter = std::rc::Rc::new(core::cell::Cell::new((0, 0)));
        let build = || ArrayOf::from(vec![Counted::new(&counter), Counted::new(&counter)]);
        drop(build());
        drop(ArrayOf::<Counted>::new());
        drop(build().into_vec());
        drop(build().into_iter().collect::<Vec<_>>());
        let shared = build();
        let other = shared.clone();
        drop(shared.clone().into_vec());
        drop(shared.clone().into_iter().collect::<Vec<_>>());
        drop(shared);
        assert_eq!(
            counter.get().0,
            counter.get().1 + 2,
            "the last handle still holds two"
        );
        drop(other);
        let (made, dropped) = counter.get();
        assert_eq!(made, dropped, "every element made is dropped exactly once");
    }

    fn owned(map: &Map) -> Vec<(String, u32)> {
        map.occurrences().map(|(k, v)| (k.to_owned(), *v)).collect()
    }

    fn pairs(entries: &[(&str, u32)]) -> Vec<(String, u32)> {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), *v))
            .collect()
    }

    fn with_repeats(entries: &[(&str, u32)]) -> Map {
        let mut map = Map::new();
        for (k, v) in entries {
            map.push_occurrence((*k).to_string(), *v);
        }
        map.assert_invariants();
        map
    }

    #[test]
    fn a_map_without_a_repeat_has_no_shadows() {
        let map = with_repeats(&[("a", 1), ("b", 2)]);
        assert!(!map.has_shadows());
        assert_eq!(map.occurrence_len(), 2);
        assert_eq!(owned(&map), pairs(&[("a", 1), ("b", 2)]));
    }

    #[test]
    fn a_repeat_keeps_the_earlier_entry_and_collapses_to_the_last() {
        let map = with_repeats(&[("a", 1), ("a", 2), ("b", 3)]);
        assert!(map.has_shadows());
        assert_eq!(map.occurrence_len(), 3);
        assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 2), ("b", 3)]));
        let collapsed: Vec<_> = map.iter().map(|(k, v)| (k, *v)).collect();
        assert_eq!(collapsed, [("a", 2), ("b", 3)]);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get("a"), Some(&2));
    }

    #[test]
    fn an_interleaved_repeat_sits_at_its_first_entry_in_the_collapsed_view() {
        // yq: `[.[]]` on `b: 1 / a: 2 / b: 3` is `[3, 2]`.
        let map = with_repeats(&[("b", 1), ("a", 2), ("b", 3)]);
        let collapsed: Vec<_> = map.values().copied().collect();
        assert_eq!(collapsed, [3, 2]);
        assert_eq!(owned(&map), pairs(&[("b", 1), ("a", 2), ("b", 3)]));
    }

    #[test]
    fn a_write_through_a_key_reaches_only_the_last_entry() {
        let mut map = with_repeats(&[("a", 1), ("a", 2), ("b", 3)]);
        // `.a = 5`
        assert_eq!(map.insert("a".into(), 5), Some(2));
        assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 5), ("b", 3)]));
        // `.a |= . + 10`
        *map.get_mut("a").unwrap() += 10;
        assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 15), ("b", 3)]));
        // `.[] |= . + 1` and `map_values`
        for (_, v) in &mut map {
            *v += 1;
        }
        for v in map.values_mut() {
            *v += 1;
        }
        assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 17), ("b", 5)]));
        // `.c = 1`
        map.insert("c".into(), 1);
        assert_eq!(
            owned(&map),
            pairs(&[("a", 1), ("a", 17), ("b", 5), ("c", 1)])
        );
        map.assert_invariants();
    }

    #[test]
    fn a_removal_takes_every_entry_for_the_key() {
        let mut map = with_repeats(&[("a", 1), ("b", 2), ("a", 3), ("c", 4)]);
        assert_eq!(map.shift_remove("a"), Some(3));
        assert_eq!(owned(&map), pairs(&[("b", 2), ("c", 4)]));
        assert!(!map.has_shadows(), "the last shadow went with its key");
        map.assert_invariants();

        let mut map = with_repeats(&[("a", 1), ("b", 2), ("a", 3), ("c", 4)]);
        assert_eq!(map.shift_remove("b"), Some(2));
        assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 3), ("c", 4)]));
        assert!(map.has_shadows());
        map.assert_invariants();
    }

    #[test]
    fn swap_remove_moves_the_last_key_into_the_hole_and_keeps_document_order() {
        let mut map = with_repeats(&[("a", 1), ("b", 2), ("c", 3), ("a", 4)]);
        assert_eq!(map.swap_remove("a"), Some(4));
        let slots: Vec<_> = map.keys().collect();
        assert_eq!(slots, ["c", "b"]);
        // No shadow is left, so the full view is the collapsed view's own
        // (permuted) order.
        assert_eq!(owned(&map), pairs(&[("c", 3), ("b", 2)]));
        assert!(!map.has_shadows());
        map.assert_invariants();

        let mut map = with_repeats(&[("a", 1), ("b", 2), ("c", 3), ("c", 4), ("a", 5)]);
        assert_eq!(map.swap_remove("a"), Some(5));
        assert_eq!(owned(&map), pairs(&[("b", 2), ("c", 3), ("c", 4)]));
        map.assert_invariants();
    }

    #[test]
    fn retain_judges_the_live_entry_and_drops_the_whole_key() {
        let mut map = with_repeats(&[("a", 1), ("b", 2), ("a", 3), ("b", 4), ("c", 5)]);
        map.retain(|_, v| *v != 3);
        assert_eq!(owned(&map), pairs(&[("b", 2), ("b", 4), ("c", 5)]));
        map.assert_invariants();
    }

    #[test]
    fn a_raw_map_borrow_collapses_first() {
        let mut map = with_repeats(&[("a", 1), ("a", 2), ("b", 3)]);
        (*map).insert("c".into(), 9);
        assert!(!map.has_shadows());
        assert_eq!(owned(&map), pairs(&[("a", 2), ("b", 3), ("c", 9)]));
        map.assert_invariants();
    }

    #[test]
    fn the_by_value_conversions_collapse() {
        let map = with_repeats(&[("a", 1), ("a", 2), ("b", 3)]);
        let owned_map: IndexMap<String, u32> = map.clone().into_index_map();
        assert_eq!(owned_map.get("a"), Some(&2));
        assert_eq!(owned_map.len(), 2);
        assert_eq!(
            map.clone().into_iter().collect::<Vec<_>>(),
            pairs(&[("a", 2), ("b", 3)])
        );
        assert_eq!(
            map.into_occurrences(),
            pairs(&[("a", 1), ("a", 2), ("b", 3)])
        );
    }

    #[test]
    fn equality_is_the_collapsed_view_and_eq_occurrences_sees_every_entry() {
        let twice = with_repeats(&[("a", 1), ("a", 2)]);
        let once = with_repeats(&[("a", 2)]);
        assert_eq!(twice, once);
        assert!(!twice.eq_occurrences(&once));
        assert!(twice.eq_occurrences(&twice.clone()));
        let other = with_repeats(&[("a", 9), ("a", 2)]);
        assert_eq!(twice, other);
        assert!(!twice.eq_occurrences(&other));
    }

    #[test]
    fn first_occurrence_finds_the_earliest_entry_and_can_write_it() {
        let mut map = with_repeats(&[("b", 0), ("a", 1), ("a", 2), ("a", 3)]);
        assert_eq!(map.first_occurrence("a"), Some(&1));
        assert_eq!(map.first_occurrence("b"), Some(&0));
        assert_eq!(map.first_occurrence("z"), None);
        // yq's `. + {"a": 9}` overwrites the first entry.
        *map.first_occurrence_mut("a").unwrap() = 9;
        assert_eq!(
            owned(&map),
            pairs(&[("b", 0), ("a", 9), ("a", 2), ("a", 3)])
        );
        assert_eq!(map.get("a"), Some(&3));
        map.assert_invariants();
    }

    #[test]
    fn a_clone_is_unaffected_by_a_write_through_the_original() {
        let mut map = with_repeats(&[("a", 1), ("a", 2)]);
        let before = map.clone();
        map.push_occurrence("a".into(), 3);
        map.insert("b".into(), 4);
        assert_eq!(owned(&before), pairs(&[("a", 1), ("a", 2)]));
        assert_eq!(
            owned(&map),
            pairs(&[("a", 1), ("a", 2), ("a", 3), ("b", 4)])
        );
    }

    #[test]
    fn identity_follows_both_pointers_so_a_shadow_only_difference_is_not_the_same_node() {
        let map = with_repeats(&[("a", 1), ("a", 2)]);
        let mut copy = map.clone();
        assert!(map.ptr_eq(&copy));
        assert!(map.is_shared());
        // Writing a shadow copies the map as well as the side list.
        *copy.first_occurrence_mut("a").unwrap() = 9;
        assert!(!map.ptr_eq(&copy));
        assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 2)]));
        assert_eq!(owned(&copy), pairs(&[("a", 9), ("a", 2)]));
        // Dropping the shadows leaves the map shared but is not the same node.
        let mut collapsed = map.clone();
        collapsed.collapse();
        assert!(!map.ptr_eq(&collapsed));
        assert!(!collapsed.has_shadows());
        assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 2)]));
    }

    #[test]
    fn value_only_accessors_keep_the_shadows() {
        let mut map = with_repeats(&[("a", 1), ("b", 2), ("a", 3)]);
        *map.get_full_mut("a").unwrap().2 += 10;
        *map.get_key_value_mut("b").unwrap().1 += 10;
        *map.first_mut().unwrap().1 += 100;
        *map.last_mut().unwrap().1 += 1000;
        assert_eq!(owned(&map), pairs(&[("a", 1), ("b", 1012), ("a", 113)]));
        map.assert_invariants();
    }

    #[test]
    fn replacing_a_live_value_does_not_copy_a_shared_side_list() {
        let map = with_repeats(&[("a", 1), ("a", 2)]);
        let mut copy = map.clone();
        copy.insert("a".into(), 9);
        copy.entry("a".into()).and_modify(|v| *v += 1);
        assert!(
            Rc::ptr_eq(map.shadows_rc().unwrap(), copy.shadows_rc().unwrap()),
            "the side list was copied by a write that did not change it"
        );
        assert_eq!(owned(&copy), pairs(&[("a", 1), ("a", 10)]));
        // A new key does change it.
        copy.insert("b".into(), 5);
        assert!(!Rc::ptr_eq(
            map.shadows_rc().unwrap(),
            copy.shadows_rc().unwrap()
        ));
        assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 2)]));
    }

    #[test]
    fn the_entry_api_appends_a_vacant_key_in_document_order() {
        let mut map = with_repeats(&[("a", 1), ("a", 2)]);
        *map.entry("b".into()).or_insert(5) += 1;
        *map.entry("a".into()).or_insert(0) += 10;
        map.entry("a".into()).and_modify(|v| *v += 100).or_default();
        assert_eq!(owned(&map), pairs(&[("a", 1), ("a", 112), ("b", 6)]));
        map.assert_invariants();
    }

    #[test]
    fn clear_forgets_the_shadows() {
        let mut map = with_repeats(&[("a", 1), ("a", 2)]);
        map.clear();
        assert!(map.is_empty());
        assert!(!map.has_shadows());
        assert_eq!(map.occurrence_len(), 0);
    }

    /// The shortcut for short decimal keys gives what the tag resolver does (#6547).
    #[test]
    fn a_decimal_key_misleads_as_its_tag_says_6547() {
        for key in [
            "0",
            "7",
            "10",
            "2024",
            "20241231",
            "2024-01-02",
            "007",
            "08",
            "00",
            "1_0",
            "1e3",
            "1.5",
            "-1",
            "+1",
            "1a",
            "12 ",
            "",
            "x",
            "999999999999999999",
            "9999999999999999999",
            "99999999999999999999999",
        ] {
            assert_eq!(
                crate::jq::eval_generic::key_text_may_mislead(key),
                crate::yaml::go_yaml_resolved_tag(key) != "!!str",
                "{key:?}"
            );
        }
    }

    #[test]
    fn a_map_without_a_repeat_behaves_as_its_index_map() {
        let mut map: Map = [("a".to_string(), 1), ("b".to_string(), 2)]
            .into_iter()
            .collect();
        map.insert("c".into(), 3);
        map.shift_remove("a");
        map.swap_remove("c");
        assert!(!map.has_shadows());
        assert_eq!(owned(&map), pairs(&[("b", 2)]));
        assert_eq!(map.occurrences().len(), 1);
        assert_eq!(map.occurrences().next_back(), Some(("b", &2)));
    }

    /// One step of the model-based test.
    #[derive(Debug, Clone)]
    enum Op {
        Insert(u8, u32),
        PushOccurrence(u8, u32),
        GetMut(u8, u32),
        IterMutAdd(u32),
        EntryOrInsert(u8, u32),
        EntryAndModify(u8, u32),
        FirstOccurrenceMut(u8, u32),
        ShiftRemove(u8),
        SwapRemove(u8),
        Retain(u32),
        Clear,
        RawDerefMut(u8, u32),
        CloneThenWriteTheOriginal(u8, u32),
        IntoOccurrences,
    }

    fn key(k: u8) -> String {
        // A small alphabet, so repeats are common -- but more letters than
        // `SMALL_FIELDS`, so maps also take the indexed shape (#7260). The
        // digits are keys whose text misleads (#6547).
        match k % 22 {
            k @ 0..=9 => k.to_string(),
            k => char::from(b'a' + k).to_string(),
        }
    }

    fn op() -> impl Strategy<Value = Op> {
        let k = 0u8..44;
        let v = 0u32..1000;
        prop_oneof![
            4 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::Insert(k, v)),
            6 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::PushOccurrence(k, v)),
            2 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::GetMut(k, v)),
            1 => v.clone().prop_map(Op::IterMutAdd),
            2 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::EntryOrInsert(k, v)),
            2 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::EntryAndModify(k, v)),
            2 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::FirstOccurrenceMut(k, v)),
            3 => k.clone().prop_map(Op::ShiftRemove),
            2 => k.clone().prop_map(Op::SwapRemove),
            1 => (2u32..5).prop_map(Op::Retain),
            1 => Just(Op::Clear),
            1 => (k.clone(), v.clone()).prop_map(|(k, v)| Op::RawDerefMut(k, v)),
            1 => (k, v).prop_map(|(k, v)| Op::CloneThenWriteTheOriginal(k, v)),
            1 => Just(Op::IntoOccurrences),
        ]
    }

    /// A reference implementation: every entry in document order, plus the
    /// `IndexMap` the collapsed view must equal -- kept in step by applying
    /// each operation to a real `IndexMap` directly, so the slot order after
    /// a `swap_remove` is `IndexMap`'s, not a re-derivation of it.
    struct Reference {
        entries: Vec<(String, u32)>,
        collapsed: IndexMap<String, u32>,
    }

    impl Reference {
        fn last_index(&self, key: &str) -> Option<usize> {
            self.entries.iter().rposition(|(k, _)| k == key)
        }

        fn remove_key(&mut self, key: &str) {
            self.entries.retain(|(k, _)| k != key);
        }
    }

    fn check(map: &Map, reference: &mut Reference) {
        if reference.entries.len() == reference.collapsed.len() {
            // With no repeated key the full view *is* the collapsed view, in
            // its slot order -- which a `swap_remove` earlier in the run may
            // have permuted away from the document order.
            reference.entries = reference
                .collapsed
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect();
        }
        map.assert_invariants();
        // I1: the collapsed view is the reference IndexMap, slot for slot.
        assert!(
            map.iter()
                .eq(reference.collapsed.iter().map(|(k, v)| (k.as_str(), v))),
            "collapsed view {:?} != {:?}",
            map.iter().collect::<Vec<_>>(),
            reference.collapsed
        );
        // The full view is the reference's document order.
        assert_eq!(owned(map), reference.entries);
        assert_eq!(map.occurrence_len(), reference.entries.len());
        // I2.
        let repeats = reference.entries.len() != reference.collapsed.len();
        assert_eq!(map.has_shadows(), repeats);
        for k in 0..22 {
            let k = key(k);
            let first = reference.entries.iter().find(|(e, _)| *e == k);
            assert_eq!(map.first_occurrence(&k), first.map(|(_, v)| v));
        }
    }

    fn apply(map: &mut Map, reference: &mut Reference, op: &Op) {
        match op {
            Op::Insert(k, v) => {
                let k = key(*k);
                let old = map.insert(k.clone(), *v);
                assert_eq!(old, reference.collapsed.insert(k.clone(), *v));
                match reference.last_index(&k) {
                    Some(i) => reference.entries[i].1 = *v,
                    None => reference.entries.push((k, *v)),
                }
            }
            Op::PushOccurrence(k, v) => {
                let k = key(*k);
                map.push_occurrence(k.clone(), *v);
                reference.collapsed.insert(k.clone(), *v);
                reference.entries.push((k, *v));
            }
            Op::GetMut(k, v) => {
                let k = key(*k);
                if let Some(slot) = map.get_mut(&k) {
                    *slot = *v;
                    *reference.collapsed.get_mut(&k).unwrap() = *v;
                    let i = reference.last_index(&k).unwrap();
                    reference.entries[i].1 = *v;
                } else {
                    assert!(!reference.collapsed.contains_key(&k));
                }
            }
            Op::IterMutAdd(d) => {
                for (_, v) in map.iter_mut() {
                    *v += d;
                }
                for v in reference.collapsed.values_mut() {
                    *v += d;
                }
                let keys: Vec<String> = reference.collapsed.keys().cloned().collect();
                for k in keys {
                    let i = reference.last_index(&k).unwrap();
                    reference.entries[i].1 += d;
                }
            }
            Op::EntryOrInsert(k, v) => {
                let k = key(*k);
                let got = *map.entry(k.clone()).or_insert(*v);
                assert_eq!(got, *reference.collapsed.entry(k.clone()).or_insert(*v));
                if reference.last_index(&k).is_none() {
                    reference.entries.push((k, *v));
                }
            }
            Op::EntryAndModify(k, v) => {
                let k = key(*k);
                map.entry(k.clone())
                    .and_modify(|slot| *slot += v)
                    .or_default();
                reference
                    .collapsed
                    .entry(k.clone())
                    .and_modify(|slot| *slot += v)
                    .or_default();
                match reference.last_index(&k) {
                    Some(i) => reference.entries[i].1 += v,
                    None => reference.entries.push((k, 0)),
                }
            }
            Op::FirstOccurrenceMut(k, v) => {
                let k = key(*k);
                if let Some(slot) = map.first_occurrence_mut(&k) {
                    *slot = *v;
                    let first = reference.entries.iter().position(|(e, _)| *e == k).unwrap();
                    reference.entries[first].1 = *v;
                    // The collapsed view holds the last entry, which is the
                    // first one only when the key does not repeat.
                    if reference.last_index(&k) == Some(first) {
                        *reference.collapsed.get_mut(&k).unwrap() = *v;
                    }
                } else {
                    assert!(!reference.collapsed.contains_key(&k));
                }
            }
            Op::ShiftRemove(k) => {
                let k = key(*k);
                assert_eq!(map.shift_remove(&k), reference.collapsed.shift_remove(&k));
                reference.remove_key(&k);
            }
            Op::SwapRemove(k) => {
                let k = key(*k);
                assert_eq!(map.swap_remove(&k), reference.collapsed.swap_remove(&k));
                reference.remove_key(&k);
            }
            Op::Retain(m) => {
                let dropped: Vec<String> = reference
                    .collapsed
                    .iter()
                    .filter(|(_, v)| **v % m == 0)
                    .map(|(k, _)| k.clone())
                    .collect();
                map.retain(|_, v| *v % m != 0);
                reference.collapsed.retain(|_, v| *v % m != 0);
                for k in dropped {
                    reference.remove_key(&k);
                }
            }
            Op::Clear => {
                map.clear();
                reference.collapsed.clear();
                reference.entries.clear();
            }
            Op::RawDerefMut(k, v) => {
                // A raw `&mut IndexMap` collapses: the document order becomes
                // the collapsed view's slot order.
                let k = key(*k);
                (**map).insert(k.clone(), *v);
                reference.collapsed.insert(k, *v);
                reference.entries = reference
                    .collapsed
                    .iter()
                    .map(|(k, v)| (k.clone(), *v))
                    .collect();
                assert!(!map.has_shadows());
            }
            Op::CloneThenWriteTheOriginal(k, v) => {
                let before = map.clone();
                let was = owned(&before);
                apply(map, reference, &Op::PushOccurrence(*k, *v));
                assert_eq!(
                    owned(&before),
                    was,
                    "a clone saw a write through the original"
                );
                before.assert_invariants();
            }
            Op::IntoOccurrences => {
                assert_eq!(map.clone().into_occurrences(), reference.entries);
            }
        }
    }

    /// A step of the key-note model test: an object operation, or a note set
    /// on a key's live entry.
    #[derive(Debug, Clone)]
    enum NoteStep {
        Map(Op),
        SetNote(u8, Option<KeyNote>),
    }

    fn note() -> impl Strategy<Value = Option<KeyNote>> {
        prop_oneof![
            Just(None),
            Just(Some(KeyNote::Str)),
            Just(Some(KeyNote::Text)),
            Just(Some(KeyNote::Plain)),
            Just(Some(KeyNote::Alias)),
            Just(Some(KeyNote::Merge)),
            Just(Some(KeyNote::Tagged("!t".into()))),
        ]
    }

    fn note_step() -> impl Strategy<Value = NoteStep> {
        prop_oneof![
            op().prop_map(NoteStep::Map),
            (0u8..44, note()).prop_map(|(k, note)| NoteStep::SetNote(k, note)),
        ]
    }

    /// What `op` does to `entries`, every entry's key and note in document
    /// order. `map` is the object after the operation.
    fn apply_to_notes(entries: &mut Vec<(String, Option<KeyNote>)>, map: &Map, op: &Op) {
        match op {
            Op::Insert(k, _) | Op::EntryOrInsert(k, _) | Op::EntryAndModify(k, _) => {
                let k = key(*k);
                if entries.iter().all(|(held, _)| *held != k) {
                    entries.push((k, None));
                }
            }
            Op::PushOccurrence(k, _) | Op::CloneThenWriteTheOriginal(k, _) => {
                entries.push((key(*k), None));
            }
            Op::ShiftRemove(_) | Op::SwapRemove(_) | Op::Retain(_) | Op::Clear => {
                entries.retain(|(held, _)| map.contains_key(held));
            }
            Op::RawDerefMut(..) => {
                *entries = map.keys().map(|k| (k.to_owned(), None)).collect();
            }
            Op::GetMut(..)
            | Op::IterMutAdd(_)
            | Op::FirstOccurrenceMut(..)
            | Op::IntoOccurrences => {}
        }
    }

    fn check_notes(map: &Map, entries: &[(String, Option<KeyNote>)]) {
        map.assert_invariants();
        let rest = map.key_notes().is_some_and(|notes| notes.rest.is_some());
        let noted = entries.iter().any(|(_, note)| note.is_some());
        assert!(map.key_notes().is_some() == noted || rest);
        for k in 0..22 {
            let k = key(k);
            let notes = entries.iter().rev().filter(|(held, _)| *held == k);
            let mut entry_count = 0;
            for (later, (_, note)) in notes.enumerate() {
                let held = map.key_notes().and_then(|notes| notes.nth_back(&k, later));
                assert_eq!(held, note.as_ref(), "{k}, {later} from the last");
                if later == 0 {
                    assert_eq!(map.key_note(&k), note.as_ref(), "{k}, live");
                }
                entry_count += 1;
            }
            let past = map
                .key_notes()
                .and_then(|notes| notes.nth_back(&k, entry_count));
            assert!(
                past.is_none() || rest,
                "{k} has no entry {entry_count} from the last"
            );
        }
        // A `swap_remove` permutes the entries away from `entries`' order, but keeps each key's
        // own, so each entry of the map takes the next one of its key.
        let mut left = entries.to_vec();
        let expected: Vec<_> = map
            .occurrences()
            .map(|(k, _)| {
                let at = left.iter().position(|(held, _)| held == k).unwrap();
                left.remove(at).1
            })
            .collect();
        let expected: Vec<_> = match map.key_notes() {
            Some(_) => expected.iter().map(Option::as_ref).collect(),
            None => Vec::new(),
        };
        assert_eq!(map.occurrence_notes(), expected);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn key_notes_follow_their_entries_after_every_operation_6547(
            rest in prop_oneof![
                Just(None),
                Just(Some(KeyNote::Str)),
                Just(Some(KeyNote::Plain)),
            ],
            built in proptest::collection::vec((0u8..44, note()), 0..32),
            steps in proptest::collection::vec(note_step(), 0..128)
        ) {
            let mut map = Map::new();
            let mut reference = Reference {
                entries: Vec::new(),
                collapsed: IndexMap::new(),
            };
            let mut entries = Vec::new();
            // What a document walk builds: its keys' notes, most of them the one of the rest.
            let mut notes = rest.map_or_else(KeyNotes::new, KeyNotes::with_rest);
            for (k, note) in built {
                apply(&mut map, &mut reference, &Op::PushOccurrence(k, 1));
                let k = key(k);
                let note = note.filter(|note| {
                    !matches!(note, KeyNote::Str | KeyNote::Text | KeyNote::Plain)
                        || crate::jq::eval_generic::key_text_may_mislead(&k)
                });
                notes.push(&k, note.clone());
                entries.push((k, note));
            }
            map.set_key_notes(notes);
            check(&map, &mut reference);
            check_notes(&map, &entries);
            for step in &steps {
                match step {
                    NoteStep::Map(op) => {
                        apply(&mut map, &mut reference, op);
                        apply_to_notes(&mut entries, &map, op);
                    }
                    NoteStep::SetNote(k, note) => {
                        let k = key(*k);
                        map.set_key_note(&k, note.clone());
                        if let Some(entry) = entries.iter_mut().rev().find(|(held, _)| *held == k) {
                            entry.1 = note.clone();
                        }
                    }
                }
                // Notes change no value and no order.
                check(&map, &mut reference);
                check_notes(&map, &entries);
            }
        }

        #[test]
        fn matches_a_multimap_reference_after_every_operation(
            ops in proptest::collection::vec(op(), 0..128)
        ) {
            let mut map = Map::new();
            let mut reference = Reference {
                entries: Vec::new(),
                collapsed: IndexMap::new(),
            };
            check(&map, &mut reference);
            for op in &ops {
                apply(&mut map, &mut reference, op);
                check(&map, &mut reference);
            }
        }

        #[test]
        fn a_sequence_that_never_repeats_a_key_equals_its_index_map(
            ops in proptest::collection::vec(op(), 0..128)
        ) {
            let mut map = Map::new();
            let mut plain: IndexMap<String, u32> = IndexMap::new();
            for op in &ops {
                match op {
                    Op::Insert(k, v) | Op::PushOccurrence(k, v) => {
                        let k = key(*k);
                        if plain.contains_key(&k) {
                            continue;
                        }
                        map.push_occurrence(k.clone(), *v);
                        plain.insert(k, *v);
                    }
                    Op::ShiftRemove(k) => {
                        let k = key(*k);
                        prop_assert_eq!(map.shift_remove(&k), plain.shift_remove(&k));
                    }
                    Op::SwapRemove(k) => {
                        let k = key(*k);
                        prop_assert_eq!(map.swap_remove(&k), plain.swap_remove(&k));
                    }
                    Op::GetMut(k, v) => {
                        let k = key(*k);
                        prop_assert_eq!(map.get_mut(&k).map(|s| { *s = *v; *v }),
                                        plain.get_mut(&k).map(|s| { *s = *v; *v }));
                    }
                    Op::Retain(m) => {
                        map.retain(|_, v| *v % m != 0);
                        plain.retain(|_, v| *v % m != 0);
                    }
                    _ => {}
                }
                prop_assert!(!map.has_shadows());
                prop_assert!(map.iter().eq(plain.iter().map(|(k, v)| (k.as_str(), v))));
                prop_assert!(map
                    .occurrences()
                    .eq(plain.iter().map(|(k, v)| (k.as_str(), v))));
            }
        }
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn object_map_and_extra_sizes_match_carrier_2a_7243() {
        assert_eq!(core::mem::size_of::<ObjectMapOf<u32>>(), 16);
        assert_eq!(core::mem::size_of::<ObjectExtra<u32>>(), 16);
    }

    #[test]
    fn extra_tracks_none_shadows_only_src_only_and_both_7243() {
        let src = Rc::new(NodeSource::origin(2, 1));
        let src2 = Rc::new(NodeSource::origin(4, 3));

        // 1. Neither shadows nor source: `extra` stays `None`.
        let mut plain = Map::new();
        plain.insert("a".into(), 1);
        assert!(plain.extra.is_none());
        assert!(!plain.has_shadows());
        assert!(plain.source().is_none());
        plain.assert_invariants();

        // 2. Source-only: `extra` is `Some`, no shadows, `clear_source` restores `None` (I2).
        plain.set_source(Rc::clone(&src));
        assert!(plain.extra.is_some());
        assert!(!plain.has_shadows());
        assert_eq!(plain.source(), Some(&*src));
        plain.assert_invariants();
        // `collapse` is a no-op when there are no shadows, preserving `src`.
        plain.collapse();
        assert_eq!(plain.source(), Some(&*src));
        plain.clear_source();
        assert!(plain.extra.is_none());
        assert!(plain.source().is_none());
        plain.assert_invariants();

        // 3. Shadows-only: `extra` is `Some`, `src` is `None`.
        let mut with_shadow = with_repeats(&[("a", 1), ("a", 2), ("b", 3)]);
        assert!(with_shadow.extra.is_some());
        assert!(with_shadow.has_shadows());
        assert!(with_shadow.source().is_none());
        with_shadow.assert_invariants();

        // 4. Both shadows and source: `set_source`, `clone`, `clear_source`, and `collapse`.
        with_shadow.set_source(Rc::clone(&src));
        assert!(with_shadow.has_shadows());
        assert_eq!(with_shadow.source(), Some(&*src));
        with_shadow.assert_invariants();

        let mut cloned = with_shadow.clone();
        assert!(with_shadow.ptr_eq(&cloned));
        assert_eq!(with_shadow.storage_key(), cloned.storage_key());
        assert_eq!(with_shadow, cloned);
        assert!(with_shadow.eq_occurrences(&cloned));

        // Replacing `src` on a clone does not affect the original or storage identity.
        cloned.set_source(Rc::clone(&src2));
        assert_eq!(with_shadow.source(), Some(&*src));
        assert_eq!(cloned.source(), Some(&*src2));
        assert!(with_shadow.ptr_eq(&cloned));
        assert_eq!(with_shadow.storage_key(), cloned.storage_key());
        assert_eq!(with_shadow, cloned);

        // Clearing `src` keeps shadows intact and leaves `extra` unique to `cloned`.
        cloned.clear_source();
        assert!(cloned.has_shadows());
        assert!(cloned.source().is_none());
        assert_eq!(with_shadow.source(), Some(&*src));
        assert!(with_shadow.ptr_eq(&cloned));
        cloned.assert_invariants();

        // Collapsing drops both shadows and `src` (restoring `extra: None`).
        with_shadow.collapse();
        assert!(with_shadow.extra.is_none());
        assert!(!with_shadow.has_shadows());
        assert!(with_shadow.source().is_none());
        with_shadow.assert_invariants();
    }

    #[test]
    fn live_value_write_clears_source_without_copying_shared_shadows_7243() {
        let src = Rc::new(NodeSource::origin(1, 0));
        let map = with_repeats(&[("a", 1), ("a", 2)]).with_source(Rc::clone(&src));
        let mut copy = map.clone();
        copy.insert("a".into(), 9);
        assert!(copy.source().is_none());
        assert_eq!(map.source(), Some(&*src));
        assert!(
            Rc::ptr_eq(map.shadows_rc().unwrap(), copy.shadows_rc().unwrap()),
            "clearing src on a live-value write must not deep-copy shared shadows"
        );
        assert_eq!(owned(&copy), pairs(&[("a", 1), ("a", 9)]));
        copy.assert_invariants();
    }

    #[test]
    fn every_mutator_invalidates_object_source_and_conversions_do_not_leak_7243() {
        let src = Rc::new(NodeSource::origin(5, 2));
        let base = || {
            let mut m = Map::new();
            m.insert("a".into(), 1);
            m.insert("b".into(), 2);
            m.with_source(Rc::clone(&src))
        };

        // Equality, storage identity, and Debug ignore `src`.
        let plain: Map = [("a".to_string(), 1), ("b".to_string(), 2)]
            .into_iter()
            .collect();
        let sourced = base();
        assert_eq!(sourced, plain);
        assert!(sourced.eq_occurrences(&plain));
        assert_eq!(format!("{sourced:?}"), format!("{plain:?}"));
        let shared_plain = {
            let mut c = sourced.clone();
            c.clear_source();
            c
        };
        assert!(sourced.ptr_eq(&shared_plain));
        assert_eq!(sourced.storage_key(), shared_plain.storage_key());
        drop(shared_plain);
        drop(sourced);

        // Mutators on src-only objects clear `src` and restore `extra: None`.
        let mut m = base();
        m.insert("c".into(), 3);
        assert!(m.extra.is_none());
        m.assert_invariants();

        let mut m = base();
        *m.get_mut("a").unwrap() = 10;
        assert!(m.extra.is_none());

        let mut m = base();
        *m.get_index_mut(0).unwrap().1 = 10;
        assert!(m.extra.is_none());

        let mut m = base();
        *m.get_full_mut("a").unwrap().2 = 10;
        assert!(m.extra.is_none());

        let mut m = base();
        *m.get_key_value_mut("a").unwrap().1 = 10;
        assert!(m.extra.is_none());

        let mut m = base();
        *m.first_mut().unwrap().1 = 10;
        assert!(m.extra.is_none());

        let mut m = base();
        *m.last_mut().unwrap().1 = 10;
        assert!(m.extra.is_none());

        let mut m = base();
        for (_, v) in &mut m {
            *v += 1;
        }
        assert!(m.extra.is_none());

        let mut m = base();
        for v in m.values_mut() {
            *v += 1;
        }
        assert!(m.extra.is_none());

        let mut m = base();
        *m.first_occurrence_mut("a").unwrap() = 10;
        assert!(m.extra.is_none());

        let mut m = base();
        m.entry("c".into()).or_insert(3);
        assert!(m.extra.is_none());

        let mut m = base();
        m.push_occurrence("a".into(), 9);
        assert!(m.has_shadows());
        assert!(m.source().is_none());
        m.assert_invariants();

        let mut m = base();
        assert_eq!(m.shift_remove("a"), Some(1));
        assert!(m.extra.is_none());

        let mut m = base();
        assert_eq!(m.swap_remove("a"), Some(1));
        assert!(m.extra.is_none());

        let mut m = base();
        m.retain(|_, v| *v == 1);
        assert!(m.extra.is_none());

        let mut m = base();
        m.clear();
        assert!(m.extra.is_none());

        let mut m = base();
        (*m).insert("z".into(), 99);
        assert!(m.extra.is_none());

        // By-value conversions drop `Rc<NodeSource>` cleanly with no leak.
        let before = Rc::strong_count(&src);
        assert_eq!(before, 1);
        drop(base().into_index_map());
        drop(base().into_field_map());
        drop(base().into_occurrences());
        drop(base().into_iter().collect::<Vec<_>>());
        let with_both = with_repeats(&[("a", 1), ("a", 2)]).with_source(Rc::clone(&src));
        let shared = with_both.clone();
        drop(with_both.into_occurrences());
        drop(shared.into_iter().collect::<Vec<_>>());
        assert_eq!(
            Rc::strong_count(&src),
            1,
            "every by-value conversion must release Rc<NodeSource>"
        );
    }

    /// #8913: on an object with no `extra`, `get_index_mut_unsourced` reaches
    /// the same slot `get_index_mut` does, and leaves `extra` `None`.
    #[test]
    fn get_index_mut_unsourced_matches_get_index_mut_8913() {
        let mut map = Map::new();
        map.insert("a".into(), 1);
        map.insert("b".into(), 2);
        *map.get_index_mut_unsourced(1).expect("in bounds").1 = 20;
        assert_eq!(map.get_index_mut_unsourced(2), None);
        let (key, value) = map.get_index_mut(1).expect("in bounds");
        assert_eq!((key, *value), ("b", 20));
        assert!(map.extra.is_none());
        map.assert_invariants();
    }

    /// #8913: the precondition is checked in debug builds, for a source handle
    /// and for shadows alike: a caller that cannot rule both out must use
    /// `get_index_mut`.
    #[test]
    #[cfg(debug_assertions)]
    fn get_index_mut_unsourced_rejects_extra_in_debug_8913() {
        let call = |mut map: Map| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                map.get_index_mut_unsourced(0).map(|(_, v)| *v)
            }))
        };
        let mut sourced = Map::new();
        sourced.insert("a".into(), 1);
        sourced.set_source(Rc::new(NodeSource::origin(1, 0)));
        assert!(call(sourced).is_err(), "a source handle");
        let mut shadowed = Map::new();
        shadowed.push_occurrence("a".into(), 1);
        shadowed.push_occurrence("a".into(), 2);
        assert!(shadowed.has_shadows());
        assert!(call(shadowed).is_err(), "shadows");
    }

    /// `JsonIndex` is `Send`, and has to carry notes across the reindex bridge.
    const _: () = {
        const fn is_send<T: Send>() {}
        is_send::<KeyNote>();
    };

    #[test]
    fn key_notes_share_extra_with_the_other_metadata_6547() {
        let src = Rc::new(NodeSource::origin(1, 0));
        let mut map = Map::new();
        map.insert("1".into(), 1);
        map.insert("<<".into(), 2);
        map.set_key_note("absent", Some(KeyNote::Plain));
        assert!(map.extra.is_none(), "a note needs its key");
        map.set_key_note("1", None);
        assert!(map.extra.is_none(), "no note is nothing to keep");

        map.set_source(Rc::clone(&src));
        map.set_copied_merge(true);
        map.set_key_note("1", Some(KeyNote::Plain));
        assert_eq!(map.source(), Some(&*src), "a note is not a write");
        assert!(map.has_copied_merge());
        map.assert_invariants();

        // Each of the three goes by itself, in any order.
        let mut a = map.clone();
        a.clear_source();
        assert_eq!(a.key_note("1"), Some(&KeyNote::Plain));
        assert!(a.has_copied_merge());
        a.clear_copied_merge();
        assert_eq!(a.key_note("1"), Some(&KeyNote::Plain));
        a.assert_invariants();
        a.set_key_note("1", None);
        assert!(a.extra.is_none());

        let mut b = map.clone();
        b.set_key_note("1", None);
        assert!(b.key_notes().is_none());
        assert_eq!(b.source(), Some(&*src));
        assert!(b.has_copied_merge());
        b.assert_invariants();

        // The handle they were cloned from still has all three.
        assert_eq!(map.key_note("1"), Some(&KeyNote::Plain));
        assert_eq!(map.source(), Some(&*src));
        assert!(map.has_copied_merge());

        // Extending keeps this side's note of a key both have, and takes a new key's.
        let mut other = Map::from_iter([("1".into(), 3), ("2".into(), 4), ("z".into(), 5)]);
        other.set_key_note("1", Some(KeyNote::Str));
        other.set_key_note("2", Some(KeyNote::Alias));
        let mut c = map.clone();
        c.extend_from_map(other.clone());
        assert_eq!(c.key_note("1"), Some(&KeyNote::Plain));
        assert_eq!(c.key_note("2"), Some(&KeyNote::Alias));
        assert_eq!(c.key_note("z"), None);
        c.assert_invariants();
        let mut plain = Map::from_iter([("1".into(), 3)]);
        plain.extend_from_map(other);
        assert_eq!(plain.key_note("1"), None, "the key is not the other side's");
        assert_eq!(plain.key_note("2"), Some(&KeyNote::Alias));

        // The split into entries has nowhere to keep a note.
        let split: Map = map.clone().into_occurrences().into_iter().collect();
        assert!(split.key_notes().is_none());

        // A write keeps the note and drops the handle; `clear` drops all.
        map.insert("1".into(), 9);
        assert_eq!(map.key_note("1"), Some(&KeyNote::Plain));
        assert!(map.source().is_none());
        map.clear();
        assert!(map.extra.is_none());
    }

    #[test]
    fn a_repeated_key_has_a_note_per_entry_6547() {
        // `"1": a / x: b / 1: c / !t 1: d`, as a builder records it.
        let mut notes = KeyNotes::new();
        let mut map = Map::new();
        for (k, v, note) in [
            ("1", 1, None),
            ("1", 2, Some(KeyNote::Str)),
            ("x", 3, None),
            ("1", 4, Some(KeyNote::Plain)),
            ("1", 5, Some(KeyNote::Tagged("!t".into()))),
        ] {
            map.push_occurrence(k.into(), v);
            notes.push(k, note);
        }
        map.set_key_notes(notes);
        map.assert_invariants();
        let held = map.key_notes().unwrap();
        assert_eq!(held.live("1"), Some(&KeyNote::Tagged("!t".into())));
        assert_eq!(held.nth_back("1", 1), Some(&KeyNote::Plain));
        assert_eq!(held.nth_back("1", 2), Some(&KeyNote::Str));
        assert_eq!(
            held.nth_back("1", 3),
            None,
            "the entry before the first note"
        );
        assert_eq!(held.live("x"), None);

        // Without the shadows, only the live entry's note is left.
        let mut collapsed = map.clone();
        collapsed.collapse();
        collapsed.assert_invariants();
        let held = collapsed.key_notes().unwrap();
        assert_eq!(held.live("1"), Some(&KeyNote::Tagged("!t".into())));
        assert_eq!(held.nth_back("1", 1), None);

        // A live entry without a note leaves none behind.
        map.push_occurrence("1".into(), 6);
        assert_eq!(map.key_note("1"), None);
        assert_eq!(
            map.key_notes().unwrap().nth_back("1", 2),
            Some(&KeyNote::Plain)
        );
        map.collapse();
        assert!(map.extra.is_none());
    }

    /// The mappings whose keys are all integers share one note, and a change to one of them is not
    /// a change to the others.
    #[cfg(feature = "std")]
    #[test]
    fn objects_of_alike_keys_share_their_note_6547() {
        use crate::jq::OwnedValue;
        let build = |rest: KeyNote| {
            let mut map = ObjectMapOf::<OwnedValue>::new();
            map.insert("1".into(), OwnedValue::Null);
            map.set_key_notes(KeyNotes::with_rest(rest));
            map
        };
        let (mut one, two) = (build(KeyNote::Plain), build(KeyNote::Plain));
        let side = |map: &ObjectMapOf<OwnedValue>| Rc::as_ptr(map.extra.as_ref().unwrap());
        assert_eq!(side(&one), side(&two));
        assert_ne!(side(&one), side(&build(KeyNote::Str)));

        one.insert("2".into(), OwnedValue::Null);
        one.set_key_note("1", Some(KeyNote::Str));
        one.set_copied_merge(true);
        assert_eq!(one.key_note("1"), Some(&KeyNote::Str));
        assert_eq!(one.key_note("2"), None);
        for map in [two, build(KeyNote::Plain)] {
            assert_eq!(map.key_note("1"), Some(&KeyNote::Plain));
            assert_eq!(map.key_note("2"), Some(&KeyNote::Plain));
            assert!(!map.has_copied_merge());
            map.assert_invariants();
        }
        one.assert_invariants();
    }

    /// A mapping whose keys are alike has one note for them all, and an entry that comes later
    /// does not get it.
    #[test]
    fn the_rest_of_the_keys_share_one_note_6547() {
        let mut notes = KeyNotes::with_rest(KeyNote::Plain);
        let mut map = Map::new();
        for (k, note) in [
            ("1", Some(KeyNote::Plain)),
            ("x", None),
            ("2", Some(KeyNote::Str)),
            ("3", Some(KeyNote::Plain)),
            ("1", Some(KeyNote::Str)),
        ] {
            map.push_occurrence(k.into(), 0);
            notes.push(k, note);
        }
        assert_eq!(notes.by_key.len(), 2);
        map.set_key_notes(notes);
        let (str, plain) = (Some(&KeyNote::Str), Some(&KeyNote::Plain));
        assert_eq!(map.occurrence_notes(), [plain, None, str, plain, str]);

        // Every way to add a key: it has no note until it is given one.
        map.insert("4".into(), 0);
        map.entry("5".into()).or_insert(0);
        map.push_occurrence("6".into(), 0);
        map.push_occurrence("3".into(), 0);
        for key in ["4", "5", "6", "3"] {
            assert_eq!(map.key_note(key), None, "{key}");
        }
        assert_eq!(map.key_notes().unwrap().nth_back("3", 1), plain);
        map.set_key_note("4", Some(KeyNote::Plain));
        assert_eq!(map.key_note("4"), plain);
        map.shift_remove("2");
        map.insert("2".into(), 0);
        assert_eq!(map.key_note("2"), None);
        map.assert_invariants();

        // An object takes the notes of the keys that another adds to it, and keeps its own.
        let with = |rest: KeyNote, keys: &[&str]| {
            let mut notes = KeyNotes::with_rest(rest.clone());
            let mut map = Map::new();
            for key in keys {
                map.push_occurrence((*key).into(), 0);
                notes.push(key, Some(rest.clone()));
            }
            map.set_key_notes(notes);
            map
        };
        let mut sum = with(KeyNote::Plain, &["1", "2"]);
        sum.extend_from_map(with(KeyNote::Str, &["2", "3"]));
        assert_eq!(sum.occurrence_notes(), [plain, plain, str]);
        let mut unnoted = Map::new();
        unnoted.insert("1".into(), 0);
        sum = unnoted.clone();
        sum.extend_from_map(with(KeyNote::Str, &["2"]));
        assert_eq!(sum.occurrence_notes(), [None, str]);
        sum = with(KeyNote::Str, &["2"]);
        sum.extend_from_map(unnoted);
        assert_eq!(sum.occurrence_notes(), [str, None]);
        sum.assert_invariants();
    }

    /// Removing keys one by one from a noted object must not copy the other
    /// notes each time, which would be quadratic in the number of keys.
    #[test]
    fn removing_a_key_edits_the_notes_in_place_6547() {
        let mut map = Map::new();
        for k in 0..100 {
            map.insert(k.to_string(), k);
            map.set_key_note(&k.to_string(), Some(KeyNote::Plain));
        }
        let notes: *const KeyNotes = map.key_notes().unwrap();
        for k in 0..99 {
            if k % 2 == 0 {
                map.shift_remove(&k.to_string());
            } else {
                map.swap_remove(&k.to_string());
            }
            let held: *const KeyNotes = map.key_notes().unwrap();
            assert!(core::ptr::eq(held, notes), "copied when {k} was removed");
        }
        assert_eq!(map.key_note("99"), Some(&KeyNote::Plain));
        map.assert_invariants();
        map.retain(|_, _| false);
        assert!(map.extra.is_none());
    }

    #[test]
    fn copied_merge_flag_lifecycle_and_invariants_8766() {
        let src = Rc::new(NodeSource::origin(1, 0));
        let mut map = Map::new();
        map.insert("<<".into(), 1);
        map.insert("z".into(), 3);
        assert!(!map.has_copied_merge());
        map.set_copied_merge(true);
        assert!(map.has_copied_merge());
        assert!(map.extra.is_some());
        map.assert_invariants();

        // Attaching and clearing a source handle keeps `copied_merge` intact.
        map.set_source(Rc::clone(&src));
        assert_eq!(map.source(), Some(&*src));
        assert!(map.has_copied_merge());
        map.assert_invariants();

        // Writing or deleting another key clears `src` but preserves `copied_merge`.
        map.insert("z".into(), 9);
        assert!(map.source().is_none());
        assert!(map.has_copied_merge());
        map.assert_invariants();

        let mut del_other = map.clone();
        del_other.shift_remove("z");
        assert!(del_other.has_copied_merge());
        del_other.assert_invariants();

        // Replacing or deleting `"<<"` clears `copied_merge` and collapses `extra` back to `None`.
        let mut replaced = map.clone();
        replaced.insert("<<".into(), 99);
        assert!(!replaced.has_copied_merge());
        assert!(replaced.extra.is_none());
        replaced.assert_invariants();

        let mut deleted = map.clone();
        deleted.shift_remove("<<");
        assert!(!deleted.has_copied_merge());
        assert!(deleted.extra.is_none());
        deleted.assert_invariants();

        // `extend_from_map` propagates `copied_merge` unless the right operand replaces `"<<"`.
        let mut extra_key = Map::new();
        extra_key.insert("k".into(), 4);
        let mut sum_left = map.clone();
        sum_left.extend_from_map(extra_key.clone());
        assert!(sum_left.has_copied_merge());
        sum_left.assert_invariants();

        let mut sum_right = extra_key;
        sum_right.extend_from_map(map.clone());
        assert!(sum_right.has_copied_merge());
        sum_right.assert_invariants();

        let mut literal_merge = Map::new();
        literal_merge.insert("<<".into(), 7);
        let mut overwritten = map;
        overwritten.extend_from_map(literal_merge);
        assert!(!overwritten.has_copied_merge());
        assert!(overwritten.extra.is_none());
        overwritten.assert_invariants();
    }
}
