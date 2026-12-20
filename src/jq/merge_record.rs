//! SPIKE (ADR-0035): the mapping as it was written, beside the expanded copy every reader sees.
//!
//! A record holds the entries in written order; a `<<` holds the records of its sources, one per
//! source node, so a chain of double merges is a DAG. Records hold `Rc`s, so `JsonIndex` cannot:
//! they cross the reindex bridge in a thread-local registry keyed by the bridge text, as
//! `presentation_bridge` does, and the index only says that there are any.

use super::document::{DocumentCursor, DocumentFields, DocumentValue};
use super::eval::{EvalSemantics, EvalTag};
use super::value::{spike_trace, KeyNote, KeyNotes, ObjectMap, ObjectMapOf};
use super::OwnedValue;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use std::cell::{Cell, OnceCell, RefCell};

/// The node a mapping was copied from: its document and its node.
pub(crate) type NodeMark = (usize, usize);

/// What a mapping holds for ADR-0035: its own record, if it merges, and the node it is an
/// unwritten copy of, if that node has an anchor. Every mutator drops both.
#[derive(Clone, Default)]
pub struct MapFacts {
    pub(crate) record: Option<Rc<MergeRecord>>,
    pub(crate) mark: Option<NodeMark>,
}

enum Step {
    Key(String),
    Index(usize),
}

enum Entry {
    Own(String, Option<KeyNote>, OwnedValue),
    Merge {
        list: bool,
        sources: Vec<Rc<MergeRecord>>,
    },
}

pub struct MergeRecord {
    entries: Vec<Entry>,
    /// As a source: its node, and where the document holds it.
    mark: NodeMark,
    home: Option<Vec<Step>>,
    listed: OnceCell<ObjectMap>,
}

impl MergeRecord {
    /// yq's default lookup: the last match in written order, following a `<<` where it stands.
    pub(crate) fn get(&self, name: &str) -> Option<&OwnedValue> {
        fn walk<'r>(
            record: &'r MergeRecord,
            name: &str,
            missed: &mut BTreeSet<NodeMark>,
        ) -> Option<&'r OwnedValue> {
            if missed.contains(&record.mark) {
                return None;
            }
            for entry in record.entries.iter().rev() {
                let hit = match entry {
                    Entry::Own(key, _, value) => (key == name).then_some(value),
                    Entry::Merge { sources, .. } => {
                        sources.iter().rev().find_map(|s| walk(s, name, missed))
                    }
                };
                if hit.is_some() {
                    return hit;
                }
            }
            missed.insert(record.mark);
            None
        }
        walk(self, name, &mut BTreeSet::new())
    }

    /// This record and every record under it, each once.
    fn each(&self, seen: &mut BTreeSet<NodeMark>, f: &mut impl FnMut(&MergeRecord)) {
        if !seen.insert(self.mark) {
            return;
        }
        f(self);
        for entry in &self.entries {
            if let Entry::Merge { sources, .. } = entry {
                for source in sources {
                    source.each(seen, f);
                }
            }
        }
    }

    /// The mapping as `to_entries` hands on its `<<` value: its own entries, nothing expanded.
    fn listed(self: &Rc<Self>) -> OwnedValue {
        let mut map = self
            .listed
            .get_or_init(|| {
                let mut map = ObjectMap::new();
                let mut notes = None;
                for entry in &self.entries {
                    let (key, note, value) = entry.parts();
                    KeyNotes::push(&mut notes, &key, note);
                    map.push_occurrence(key, value);
                }
                map.set_key_notes(notes);
                map
            })
            .clone();
        if self.merges() {
            map.set_copied_merge(true);
            map.set_facts(Some(Rc::new(MapFacts {
                record: Some(self.clone()),
                mark: None,
            })));
        }
        OwnedValue::Object(map)
    }

    fn merges(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry, Entry::Merge { .. }))
    }

    /// `to_entries`, from the mapping as written.
    pub(crate) fn to_entries(&self) -> OwnedValue {
        OwnedValue::array_from(
            self.entries
                .iter()
                .map(|entry| {
                    let (key, note, value) = entry.parts();
                    let key = super::eval_generic::noted_key_value(&key, note.as_ref())
                        .unwrap_or_else(|| OwnedValue::String(key.into()));
                    OwnedValue::entry(key, value)
                })
                .collect(),
        )
    }
}

impl Entry {
    fn parts(&self) -> (String, Option<KeyNote>, OwnedValue) {
        match self {
            Self::Own(key, note, value) => (key.clone(), note.clone(), value.clone()),
            Self::Merge { list, sources } => (
                "<<".into(),
                Some(KeyNote::Merge),
                if *list {
                    OwnedValue::array_from(sources.iter().map(MergeRecord::listed).collect())
                } else {
                    sources[0].listed()
                },
            ),
        }
    }
}

/// The names for which `map`'s record and its expanded view disagree, with the record's answer:
/// what a lookup in the bridge's text would get wrong.
pub(crate) fn winners_text_lacks(map: &ObjectMap) -> Vec<(String, OwnedValue)> {
    let Some(record) = map.facts().and_then(|f| f.record.as_ref()) else {
        return Vec::new();
    };
    let mut names = BTreeSet::new();
    record.each(&mut BTreeSet::new(), &mut |r| {
        for entry in &r.entries {
            if let Entry::Own(key, ..) = entry {
                names.insert(key.clone());
            }
        }
    });
    names
        .into_iter()
        .filter_map(|name| {
            let value = record.get(&name)?;
            let same = map
                .get_in_expanded(&name)
                .is_some_and(|v| super::presentation_bridge::same_tree(v, value) || v == value);
            (!same).then(|| (name, value.clone()))
        })
        .collect()
}

thread_local! {
    static BRIDGED: RefCell<Vec<(usize, Vec<(usize, Rc<MapFacts>)>)>> =
        const { RefCell::new(Vec::new()) };
    static MEMO: RefCell<BTreeMap<NodeMark, Option<Rc<MergeRecord>>>> =
        const { RefCell::new(BTreeMap::new()) };
    static BUILT: Cell<usize> = const { Cell::new(0) };
    static CHECKED: Cell<bool> = const { Cell::new(false) };
}

/// Registers the facts of a bridge document, by the offset of each mapping's `{`.
pub(crate) fn register(text: usize, facts: Vec<(usize, Rc<MapFacts>)>) {
    BRIDGED.with(|b| b.borrow_mut().push((text, facts)));
}

pub(crate) fn unregister(text: usize) {
    BRIDGED.with(|b| {
        let mut b = b.borrow_mut();
        if let Some(i) = b.iter().rposition(|(t, _)| *t == text) {
            b.remove(i);
        }
    });
}

pub(crate) fn bridged(text: usize, offset: usize) -> Option<Rc<MapFacts>> {
    BRIDGED.with(|b| {
        let b = b.borrow();
        let (_, facts) = b.iter().rev().find(|(t, _)| *t == text)?;
        let i = facts.binary_search_by_key(&offset, |(at, _)| *at).ok()?;
        Some(facts[i].1.clone())
    })
}

/// The facts of the mapping `value`, whose expanded copy is `map`.
pub(crate) fn facts_of<S: EvalSemantics, V: DocumentValue>(
    value: &V,
    map: &ObjectMap,
) -> Option<Rc<MapFacts>> {
    if S::TAG != EvalTag::Yq {
        return None;
    }
    let rendered = value.as_object_rendered()?;
    if let Some(facts) = rendered.bridged_facts() {
        return Some(facts);
    }
    let listed = value.as_object_listed()?;
    let (head, ..) = listed.uncons_cursors()?;
    if !head.may_have_merge_keys() || crate::yaml::merge_anchor_to_spec() {
        return None;
    }
    let container = head.document_parent()?;
    let mark = container
        .anchor()
        .is_some()
        .then(|| (container.document_token(), container.node_id()));
    let record = if has_merge::<V::Fields>(&listed) {
        // The expanded copy already holds most own values: share them, so that a record never
        // copies a subtree the mapping has.
        let mut at = BTreeMap::new();
        let mut rest = rendered;
        while let Some((key_cursor, value_cursor, next)) = rest.uncons_cursors() {
            if let Some(key) = super::document::key_display_string(&key_cursor.value()) {
                at.insert(key.into_owned(), value_cursor.node_id());
            }
            rest = next;
        }
        record_of::<S, _>(&container, &|key, node| {
            (at.get(key) == Some(&node))
                .then(|| map.get(key).cloned())
                .flatten()
        })
    } else {
        None
    };
    (mark.is_some() || record.is_some()).then(|| Rc::new(MapFacts { record, mark }))
}

fn is_merge_key<C: DocumentCursor>(key: &str, cursor: &C) -> bool {
    match super::eval_generic::key_note_of_cursor(key, cursor) {
        Some(KeyNote::Merge) => true,
        Some(KeyNote::Tagged(tag)) => &*tag == "!!merge",
        _ => false,
    }
}

fn has_merge<F: DocumentFields>(listed: &F) -> bool {
    let mut rest = listed.clone();
    while let Some((key_cursor, _, next)) = rest.uncons_cursors() {
        let key = key_cursor.value();
        if let Some(key) = super::document::key_display_string(&key) {
            if is_merge_key(&key, &key_cursor) {
                return true;
            }
        }
        rest = next;
    }
    false
}

/// The record of the mapping at `container`, built once per node. `None` for a mapping yq refuses
/// to expand (a bad source) and for a cycle.
fn record_of<S: EvalSemantics, C: DocumentCursor>(
    container: &C,
    shared: &dyn Fn(&str, usize) -> Option<OwnedValue>,
) -> Option<Rc<MergeRecord>> {
    let mark = (container.document_token(), container.node_id());
    if let Some(known) = MEMO.with(|m| m.borrow().get(&mark).cloned()) {
        return known;
    }
    MEMO.with(|m| m.borrow_mut().insert(mark, None));
    let mut entries = Vec::new();
    let mut rest = container.value().as_object_listed()?;
    while let Some((key_cursor, value_cursor, next)) = rest.uncons_cursors() {
        let key = super::document::key_display_string(&key_cursor.value())?.into_owned();
        if is_merge_key(&key, &key_cursor) {
            let sources =
                super::eval_generic::collect_yq_merge_source_cursors(value_cursor, false).ok()?;
            let list = value_cursor.value().as_array().is_some();
            let sources = sources
                .iter()
                .map(|source| record_of::<S, _>(source, &|_, _| None))
                .collect::<Option<Vec<_>>>()?;
            entries.push(Entry::Merge { list, sources });
        } else {
            let note = super::eval_generic::key_note_of_cursor(&key, &key_cursor);
            let value = match shared(&key, value_cursor.node_id()) {
                Some(value) => value,
                None => super::eval_generic::to_owned_cursor::<S, _>(&value_cursor).ok()?,
            };
            entries.push(Entry::Own(key, note, value));
        }
        rest = next;
    }
    BUILT.with(|n| n.set(n.get() + 1));
    spike_trace(|| alloc::format!("merge record {} built", BUILT.with(Cell::get)));
    let record = Rc::new(MergeRecord {
        entries,
        mark,
        home: home_of(container),
        listed: OnceCell::new(),
    });
    MEMO.with(|m| m.borrow_mut().insert(mark, Some(record.clone())));
    Some(record)
}

/// The path of the node at `cursor` in its document.
fn home_of<C: DocumentCursor>(cursor: &C) -> Option<Vec<Step>> {
    let mut path = Vec::new();
    let mut at = *cursor;
    while let Some(parent) = at.document_parent() {
        let value = parent.value();
        if let Some(mut rest) = value.as_object_listed() {
            let mut found = None;
            while let Some((key_cursor, value_cursor, next)) = rest.uncons_cursors() {
                if value_cursor.node_id() == at.node_id() {
                    found = super::document::key_display_string(&key_cursor.value())
                        .map(|k| k.to_string());
                }
                rest = next;
            }
            path.push(Step::Key(found?));
        } else {
            let elements = value.as_array()?;
            let items =
                super::document::DocumentElements::collect_cursors_checked(&elements).ok()?;
            let i = items.iter().position(|c| c.node_id() == at.node_id())?;
            path.push(Step::Index(i));
        }
        at = parent;
    }
    path.reverse();
    Some(path)
}

/// Whether the write `expr` needs [`drop_stale`] on what it returns. Answers once per call: the
/// evaluator asks, evaluates the same expression again, and is told no.
pub(crate) fn checks_write<S: EvalSemantics>(expr: &super::Expr) -> bool {
    use super::expr::Builtin;
    if S::TAG != EvalTag::Yq {
        return false;
    }
    let is_write = super::eval::is_assignment_expr(expr)
        || matches!(
            expr,
            super::Expr::Builtin(
                Builtin::Del(_)
                    | Builtin::SetPath(..)
                    | Builtin::DelPaths(_)
                    | Builtin::SortKeys(_)
            )
        );
    is_write && !CHECKED.with(|c| c.replace(false))
}

/// Says that the next evaluation of a write is the one [`checks_write`] asked for.
pub(crate) fn checking() {
    CHECKED.with(|c| c.set(true));
}

/// Drops every record of `root`, the result of a write, that the write could have made stale: one
/// with a source that is no longer where the document holds it, as an unwritten copy of its node.
/// (A mutator has already dropped the record of every mapping it wrote through.)
pub(crate) fn drop_stale(root: &mut OwnedValue) {
    if BUILT.with(Cell::get) == 0 {
        return;
    }
    fn collect(
        root: &OwnedValue,
        at: &OwnedValue,
        done: &mut BTreeMap<NodeMark, bool>,
        stale: &mut bool,
    ) {
        match at {
            OwnedValue::Array(items) => items.iter().for_each(|v| collect(root, v, done, stale)),
            OwnedValue::Object(map) => {
                if let Some(record) = map.facts().and_then(|f| f.record.as_ref()) {
                    *stale |= !fresh(root, record, done);
                }
                map.occurrences()
                    .for_each(|(_, v)| collect(root, v, done, stale));
            }
            _ => {}
        }
    }
    fn fresh(
        root: &OwnedValue,
        record: &Rc<MergeRecord>,
        done: &mut BTreeMap<NodeMark, bool>,
    ) -> bool {
        if let Some(known) = done.get(&record.mark) {
            return *known;
        }
        let mut ok = true;
        for entry in &record.entries {
            match entry {
                Entry::Own(_, _, value) => {
                    let mut stale = false;
                    collect(root, value, done, &mut stale);
                    ok &= !stale;
                }
                Entry::Merge { sources, .. } => {
                    for source in sources {
                        ok &= at_home(root, source) && fresh(root, source, done);
                    }
                }
            }
        }
        done.insert(record.mark, ok);
        ok
    }
    fn at_home(root: &OwnedValue, source: &MergeRecord) -> bool {
        let Some(home) = &source.home else {
            return false;
        };
        let mut at = root;
        for step in home {
            at = match (step, at) {
                (Step::Key(key), OwnedValue::Object(map)) => match map.get(key.as_str()) {
                    Some(next) => next,
                    None => return false,
                },
                (Step::Index(i), OwnedValue::Array(items)) => match items.get(*i) {
                    Some(next) => next,
                    None => return false,
                },
                _ => return false,
            };
        }
        matches!(at, OwnedValue::Object(map)
            if map.facts().and_then(|f| f.mark) == Some(source.mark))
    }
    fn sweep(at: &mut OwnedValue, done: &BTreeMap<NodeMark, bool>) {
        match at {
            OwnedValue::Array(items) => {
                if items.iter().any(|v| holds_stale(v, done)) {
                    items.iter_mut().for_each(|v| sweep(v, done));
                }
            }
            OwnedValue::Object(map) => {
                let own = is_stale(map, done);
                if own {
                    let mark = map.facts().and_then(|f| f.mark);
                    map.set_facts(mark.map(|mark| {
                        Rc::new(MapFacts {
                            record: None,
                            mark: Some(mark),
                        })
                    }));
                }
                if map.values().any(|v| holds_stale(v, done)) {
                    map.for_each_value_in_place(|v| sweep(v, done));
                }
            }
            _ => {}
        }
    }
    fn is_stale(map: &ObjectMapOf<OwnedValue>, done: &BTreeMap<NodeMark, bool>) -> bool {
        map.facts()
            .and_then(|f| f.record.as_ref())
            .is_some_and(|r| done.get(&r.mark) == Some(&false))
    }
    fn holds_stale(at: &OwnedValue, done: &BTreeMap<NodeMark, bool>) -> bool {
        match at {
            OwnedValue::Array(items) => items.iter().any(|v| holds_stale(v, done)),
            OwnedValue::Object(map) => {
                is_stale(map, done) || map.values().any(|v| holds_stale(v, done))
            }
            _ => false,
        }
    }
    let mut done = BTreeMap::new();
    let mut stale = false;
    collect(root, root, &mut done, &mut stale);
    if stale {
        spike_trace(|| "a write dropped stale merge records".into());
        sweep(root, &done);
    }
}
