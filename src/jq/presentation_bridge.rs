//! A built value's presentation handles across the re-index bridge (ADR-0030 P2, slice 4, #5429).
//!
//! A stage after a construction (`[.a[]] | select(..)`, `[.b] | [.[0]]`, `[.a[]] | to_entries`)
//! is evaluated over the value the construction built, which the bridge writes out as JSON and
//! indexes again (`eval_generic::eval_on_owned_over`). The handles beside the built containers
//! ([`NodeSource`]) do not survive that text, so every such stage printed its result without the
//! presentation the construction had kept.
//!
//! Under the presentation gate, and only for a value that carries a handle, the bridge document
//! is registered here with the value it was written from, as `bridge_provenance` registers one in
//! jq mode. A read out of it then answers, for the node at a BP position:
//!
//! - **a container** (`eval::presented_for_value`, from `eval::to_owned`'s depth-0 entry): the
//!   source storage it was written from, with its own per-element table, so a stage that hands a
//!   container on (`select`, `. as $y | $y`, `[.] | .[0]`) hands on its handles too. A container
//!   that stood where its parent's table named a node carries that node as its own handle
//!   (`NodeSource::node`), which the printer resolves as it resolves a table entry. Only a
//!   container whose fresh decode is the source, value for value and spelling for spelling
//!   ([`same_tree`]), is handed back: anything else reads fresh, as before, and keeps no
//!   presentation rather than a wrong value.
//! - **any node** (`eval::presented_at`): the handle its parent's table names for it, with the
//!   source value, for a builder in the bridged evaluation that copies the node into a new
//!   container (`to_entries`). A scalar keeps the source's spelling, which the bridge's text may
//!   not (`1` reads back as the literal `1`), so the printer's value check still finds it the
//!   node's copy.
//!
//! Nothing else is registered: jq mode, `-o=json`, a write, and a value without handles cross the
//! bridge as they did. The printer's value check (`source_presentation::node_tree`) stays the
//! backstop for every handle a read hands out.
//!
//! `#[cfg(feature = "std")]` only, as `bridge_provenance`: without `std` nothing is registered.

use super::value::{NodeSource, SrcRef};
use super::OwnedValue;

/// Whether `value` carries a presentation handle a bridge read could hand back: a built
/// container's table, or a container's own node, at the top or one of its children.
pub(crate) fn carries_handles(value: &OwnedValue) -> bool {
    fn own(value: &OwnedValue) -> bool {
        let src = match value {
            OwnedValue::Array(arr) => arr.source(),
            OwnedValue::Object(map) => map.source(),
            _ => None,
        };
        src.is_some_and(|s| {
            s.elems.is_some() || s.node.is_some() || s.flow || s.tagged_seq || s.map_src.is_some()
        })
    }
    own(value)
        || match value {
            OwnedValue::Array(arr) => arr.iter().any(carries_handles),
            OwnedValue::Object(map) => map.values().any(carries_handles),
            _ => false,
        }
}

/// Whether `shared`, the source subtree a bridge node was written from, is `fresh`, the value a
/// read of that node decodes, exactly: same kinds, keys, values and spellings (a null's own,
/// `~` or an empty value, included: #9106). The one difference the bridge is allowed is the one its
/// text makes: a bare `Int(n)` reads back as the literal `n` (`bridge_round_trip_eq`).
pub(crate) fn same_tree(shared: &OwnedValue, fresh: &OwnedValue) -> bool {
    use super::value::NumberRepr;
    match (shared, fresh) {
        (OwnedValue::Array(a), OwnedValue::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| same_tree(x, y))
        }
        (OwnedValue::Object(a), OwnedValue::Object(b)) => {
            a.occurrence_len() == b.occurrence_len()
                && a.has_shadows() == b.has_shadows()
                && a.occurrences()
                    .zip(b.occurrences())
                    .all(|((ka, va), (kb, vb))| ka == kb && same_tree(va, vb))
        }
        (OwnedValue::Null, OwnedValue::Null) => true,
        (OwnedValue::Bool(x), OwnedValue::Bool(y)) => x == y,
        (OwnedValue::Int(x), OwnedValue::Int(y)) => x == y,
        (OwnedValue::Int(n), OwnedValue::NumberLiteral(NumberRepr::Int(m), text)) => {
            n == m && **text == *alloc::format!("{n}")
        }
        (OwnedValue::Float(x), OwnedValue::Float(y)) => x.to_bits() == y.to_bits(),
        (OwnedValue::NumberLiteral(rx, x), OwnedValue::NumberLiteral(ry, y)) => {
            **x == **y
                && match (rx, ry) {
                    (NumberRepr::Int(a), NumberRepr::Int(b)) => a == b,
                    (NumberRepr::Float(a), NumberRepr::Float(b)) => a.to_bits() == b.to_bits(),
                    _ => false,
                }
        }
        (OwnedValue::SpelledScalar(xk, x), OwnedValue::SpelledScalar(yk, y)) => {
            xk == yk && **x == **y
        }
        (OwnedValue::String(x), OwnedValue::String(y)) => **x == **y,
        _ => false,
    }
}

/// `container` with `node` as its own handle, its table (if any) kept beside it; `unflow` marks
/// extraction from a non-first object entry (#7099).
pub(crate) fn with_own_node(container: OwnedValue, node: SrcRef, unflow: bool) -> OwnedValue {
    fn source(old: Option<&NodeSource>, node: SrcRef, unflow: bool) -> alloc::rc::Rc<NodeSource> {
        let mut src = old.cloned().unwrap_or(NodeSource::origin(0, 0));
        src.node = Some(node);
        // `source_presentation` and `concat_with_elem_sources` ignore `map_src` when
        // `node.is_some()`, so `Some((node, true))` carries `unflow` without growing `NodeSource`.
        src.map_src = unflow.then_some((node, true));
        alloc::rc::Rc::new(src)
    }
    match container {
        OwnedValue::Array(arr) => {
            let src = source(arr.source(), node, unflow);
            OwnedValue::Array(arr.with_source(src))
        }
        OwnedValue::Object(map) => {
            let src = source(map.source(), node, unflow);
            OwnedValue::Object(map.with_source(src))
        }
        other => other,
    }
}

/// Marks a container (and nested mappings, stopping at sequences) as non-first-entry extracted (#7099).
#[cold]
#[inline(never)]
pub(crate) fn mark_object_unflow(value: OwnedValue, depth: usize) -> OwnedValue {
    match value {
        OwnedValue::Array(mut arr) => {
            if let Some((mut src, node)) = arr.source().and_then(|s| Some((s.clone(), s.node?))) {
                src.map_src = Some((node, true));
                arr.set_source(alloc::rc::Rc::new(src));
            }
            OwnedValue::Array(arr)
        }
        OwnedValue::Object(mut obj) => {
            if depth >= super::value::MAX_VALUE_TREE_DEPTH {
                return OwnedValue::Object(obj);
            }
            let old_src = obj.source().cloned();
            let needs_recurse = |v: &OwnedValue| match v {
                OwnedValue::Object(_) => carries_handles(v),
                OwnedValue::Array(a) => a.source().is_some_and(|s| s.node.is_some()),
                _ => false,
            };
            if obj.values().any(needs_recurse) {
                for child in obj.values_mut() {
                    if needs_recurse(child) {
                        let taken = core::mem::replace(child, OwnedValue::Null);
                        *child = mark_object_unflow(taken, depth + 1);
                    }
                }
            }
            if let Some(mut src) = old_src {
                if let Some(node) = src.node {
                    src.map_src = Some((node, true));
                }
                if !obj.has_shadows() && src.elems.is_some() {
                    let mut meta = src.entry_meta(obj.len()).map_or_else(
                        || alloc::vec![super::value::EntrySource::default(); obj.len()],
                        <[super::value::EntrySource]>::to_vec,
                    );
                    for e in &mut meta {
                        e.unflow = true;
                    }
                    src = src.with_entry_meta(meta.into());
                }
                obj.set_source(alloc::rc::Rc::new(src));
            }
            OwnedValue::Object(obj)
        }
        other => other,
    }
}

#[cfg(feature = "std")]
mod imp {
    use super::super::value::SrcRef;
    use super::OwnedValue;
    use alloc::vec::Vec;
    use core::cell::OnceCell;
    use std::cell::{Cell, RefCell};

    /// One node of a registered document a read can be answered for.
    struct Node {
        /// Its BP position in the bridge document.
        position: usize,
        /// The handle its parent's table names for it.
        src: Option<SrcRef>,
        /// The source value: every container's, and a scalar's that a table names.
        value: Option<OwnedValue>,
        /// Whether this node sits in a non-first mapping entry (or a mapping nested in one).
        unflow: bool,
    }

    struct Registration {
        text: usize,
        source: OwnedValue,
        /// Built on the first read, in BP order.
        table: OnceCell<Vec<Node>>,
        /// Byte offsets of `tostring`-marked strings in `text`, in ascending order (#9492).
        marked_offsets: Vec<(usize, OwnedValue)>,
    }

    thread_local! {
        static DOCS: RefCell<Vec<Registration>> = const { RefCell::new(Vec::new()) };
        static ACTIVE: Cell<bool> = const { Cell::new(false) };
    }

    /// Whether any document is registered: the one check a bridge read makes first.
    #[inline]
    pub(crate) fn active() -> bool {
        ACTIVE.with(Cell::get)
    }

    pub(crate) fn register(
        text: usize,
        source: OwnedValue,
        marked_offsets: Vec<(usize, OwnedValue)>,
    ) {
        DOCS.with(|d| {
            d.borrow_mut().push(Registration {
                text,
                source,
                table: OnceCell::new(),
                marked_offsets,
            });
        });
        ACTIVE.with(|a| a.set(true));
    }

    /// Removes the registration for `text` wherever it sits, as `bridge_provenance::unregister`.
    pub(crate) fn unregister(text: usize) {
        DOCS.with(|d| {
            let mut d = d.borrow_mut();
            if let Some(i) = d.iter().rposition(|r| r.text == text) {
                d.remove(i);
            }
            ACTIVE.with(|a| a.set(!d.is_empty()));
        });
    }

    /// Whether `text` is a registered bridge document.
    pub(crate) fn has_document(text: usize) -> bool {
        DOCS.with(|d| d.borrow().iter().any(|r| r.text == text))
    }

    /// The handle and source value recorded for the node at BP `position` of the document whose
    /// text starts at `text`.
    pub(crate) fn lookup(
        text: usize,
        position: usize,
    ) -> Option<(Option<SrcRef>, Option<OwnedValue>)> {
        let (src, value, _) = lookup_with_unflow(text, position)?;
        Some((src, value))
    }

    /// [`lookup`], also reporting whether the node sat in a non-first mapping entry (#7099).
    pub(crate) fn lookup_with_unflow(
        text: usize,
        position: usize,
    ) -> Option<(Option<SrcRef>, Option<OwnedValue>, bool)> {
        DOCS.with(|d| {
            let d = d.borrow();
            let reg = d.iter().rev().find(|r| r.text == text)?;
            let table = reg.table.get_or_init(|| table_of(&reg.source));
            let i = table.binary_search_by_key(&position, |n| n.position).ok()?;
            Some((table[i].src, table[i].value.clone(), table[i].unflow))
        })
    }

    /// The `tostring`-marked string recorded at byte offset `byte_start` of the document whose
    /// text starts at `text`, when its text matches `decoded` (#9492).
    #[cold]
    #[inline(never)]
    pub(crate) fn lookup_marked_string(
        text: usize,
        byte_start: usize,
        decoded: &str,
    ) -> Option<OwnedValue> {
        DOCS.with(|d| {
            let d = d.borrow();
            let reg = d.iter().rev().find(|r| r.text == text)?;
            if reg.marked_offsets.is_empty() {
                return None;
            }
            let i = reg
                .marked_offsets
                .binary_search_by_key(&byte_start, |(pos, _)| *pos)
                .ok()?;
            let shared = &reg.marked_offsets[i].1;
            match shared {
                OwnedValue::String(marked)
                    if super::super::tostring_style::has_any_flag(marked)
                        && marked.as_str() == decoded =>
                {
                    Some(shared.clone())
                }
                _ => None,
            }
        })
    }

    /// Every container of `source`'s serialization, and every node a table names, at the BP
    /// position its node opens at: the `k`th value or key node (from 0) at depth `depth` opens at
    /// `2k - depth`, as `bridge_provenance` places them.
    fn table_of(source: &OwnedValue) -> Vec<Node> {
        fn walk(
            value: &OwnedValue,
            src: Option<SrcRef>,
            unflow: bool,
            depth: usize,
            k: &mut usize,
            out: &mut Vec<Node>,
        ) {
            let position = 2 * *k - depth;
            *k += 1;
            match value {
                OwnedValue::Array(items) => {
                    out.push(Node {
                        position,
                        src: src.or_else(|| items.source().and_then(|s| s.node)),
                        value: Some(value.clone()),
                        unflow,
                    });
                    let elems = items.source().and_then(|s| s.elem_refs(items.len()));
                    for (at, item) in items.iter().enumerate() {
                        walk(item, elems.and_then(|e| e[at]), false, depth + 1, k, out);
                    }
                }
                OwnedValue::Object(map) => {
                    out.push(Node {
                        position,
                        src: src.or_else(|| map.source().and_then(|s| s.node)),
                        value: Some(value.clone()),
                        unflow,
                    });
                    // A table is in entry order, which is occurrence order only without a
                    // repeated key; a mapping with one is walked for its positions alone.
                    let own_flow = map.source().is_some_and(|s| s.flow);
                    let map_src = map.source().filter(|_| !map.has_shadows());
                    let elems = map_src.and_then(|s| s.elem_refs(map.len()));
                    let entry_meta = map_src.and_then(|s| s.entry_meta(map.len()));
                    for (at, (_, field)) in map.occurrences().enumerate() {
                        *k += 1; // the key's own node
                        let child_unflow =
                            unflow || (!own_flow && entry_meta.map_or(at > 0, |m| m[at].unflow));
                        walk(
                            field,
                            elems.and_then(|e| e[at]),
                            child_unflow,
                            depth + 1,
                            k,
                            out,
                        );
                    }
                }
                OwnedValue::String(s)
                    if src.is_some() || super::super::tostring_style::has_any_flag(s) =>
                {
                    out.push(Node {
                        position,
                        src,
                        value: Some(value.clone()),
                        unflow,
                    });
                }
                _ => {
                    if src.is_some() {
                        out.push(Node {
                            position,
                            src,
                            value: Some(value.clone()),
                            unflow,
                        });
                    }
                }
            }
        }
        let root_src = source.source();
        let root = root_src.and_then(|s| s.node);
        let root_unflow =
            root_src.is_some_and(|s| s.node.is_some() && s.map_src.is_some_and(|(_, u)| u));
        let mut out = Vec::new();
        walk(source, root, root_unflow, 0, &mut 0, &mut out);
        out
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    use super::super::value::SrcRef;
    use super::OwnedValue;
    use alloc::vec::Vec;

    #[inline]
    pub(crate) fn active() -> bool {
        false
    }

    pub(crate) fn register(
        _text: usize,
        _source: OwnedValue,
        _marked_offsets: Vec<(usize, OwnedValue)>,
    ) {
    }

    pub(crate) fn unregister(_text: usize) {}

    pub(crate) fn has_document(_text: usize) -> bool {
        false
    }

    pub(crate) fn lookup(
        _text: usize,
        _position: usize,
    ) -> Option<(Option<SrcRef>, Option<OwnedValue>)> {
        None
    }

    pub(crate) fn lookup_with_unflow(
        _text: usize,
        _position: usize,
    ) -> Option<(Option<SrcRef>, Option<OwnedValue>, bool)> {
        None
    }

    pub(crate) fn lookup_marked_string(
        _text: usize,
        _byte_start: usize,
        _decoded: &str,
    ) -> Option<OwnedValue> {
        None
    }
}

pub(crate) use imp::{
    active, has_document, lookup, lookup_marked_string, lookup_with_unflow, register, unregister,
};

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::jq::YqSemantics;
    use crate::json::light::JsonCursor;
    use alloc::rc::Rc;
    use alloc::vec;
    use alloc::vec::Vec;

    fn at(node: usize) -> SrcRef {
        SrcRef::at(0, node).expect("small position")
    }

    fn built(items: Vec<OwnedValue>, refs: Vec<Option<SrcRef>>) -> OwnedValue {
        let value = OwnedValue::array_from(items);
        let OwnedValue::Array(arr) = value else {
            unreachable!()
        };
        OwnedValue::Array(
            arr.with_source(Rc::new(NodeSource::origin(0, 0).with_elems(refs.into()))),
        )
    }

    /// Every node of the bridge document, depth first, with the source value written there.
    fn nodes<'a>(c: JsonCursor<'a>, out: &mut Vec<JsonCursor<'a>>) {
        out.push(c);
        let mut child = c.first_child();
        while let Some(x) = child {
            nodes(x, out);
            child = x.next_sibling();
        }
    }

    /// The table's BP arithmetic places each handle on the node the yq bridge wrote its element
    /// at, nested built sequences and mapping entries included, and a key's node names nothing.
    #[test]
    fn handles_land_on_the_bridge_nodes_their_elements_were_written_at_5429() {
        let _gate = crate::jq::presentation_src::enter(1);
        assert!(crate::jq::presentation_src::stamp(1, 3).is_some());
        let inner = built(
            vec![OwnedValue::Bool(true), OwnedValue::String("z".into())],
            vec![None, Some(at(40))],
        );
        let mut map = crate::jq::value::ObjectMap::new();
        map.insert("k".into(), OwnedValue::Int(7));
        let value = built(
            vec![
                OwnedValue::Int(1),
                OwnedValue::Object(map),
                inner,
                OwnedValue::Null,
            ],
            vec![Some(at(10)), Some(at(20)), None, Some(at(30))],
        );
        assert!(carries_handles(&value));
        let doc = value.reindexed::<YqSemantics>().expect("indexes");
        let mut all = Vec::new();
        nodes(doc.root(), &mut all);
        let text = doc.text().as_ptr() as usize;
        let found: Vec<Option<SrcRef>> = all
            .iter()
            .map(|c| lookup(text, c.bp_position()).and_then(|(src, _)| src))
            .collect();
        // root, 1, {..}, "k" (key), 7, [..], true, "z", null
        assert_eq!(
            found,
            vec![
                None,
                Some(at(10)),
                Some(at(20)),
                None,
                None,
                None,
                None,
                Some(at(40)),
                Some(at(30)),
            ]
        );
        drop(doc);
        assert!(!active(), "dropping the document unregisters it");
    }

    #[test]
    fn same_tree_is_exact_but_for_a_bare_integer_5429() {
        let lit = |n: i64| {
            OwnedValue::NumberLiteral(
                crate::jq::value::NumberRepr::Int(n),
                alloc::format!("{n}").into(),
            )
        };
        assert!(same_tree(&OwnedValue::Int(5), &lit(5)));
        assert!(!same_tree(&lit(5), &OwnedValue::Int(5)));
        assert!(!same_tree(&OwnedValue::Int(1), &OwnedValue::Float(1.0)));
        assert!(!same_tree(
            &OwnedValue::String("5".into()),
            &OwnedValue::Int(5)
        ));
        let a = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
        let b = OwnedValue::array_from(vec![lit(1)]);
        assert!(same_tree(&a, &b));
        assert!(!same_tree(&a, &OwnedValue::array_from(vec![])));
        // The bridge carries a spelled null's text (#9106), so a plain null is another value.
        let tilde = OwnedValue::SpelledScalar(crate::jq::ScalarKind::Null, "~".into());
        assert!(same_tree(&tilde, &tilde.clone()));
        assert!(!same_tree(&tilde, &OwnedValue::Null));
        assert!(!same_tree(&OwnedValue::Null, &tilde));
        let truthy = OwnedValue::SpelledScalar(crate::jq::ScalarKind::True, "True".into());
        assert!(!same_tree(&truthy, &OwnedValue::Null));
    }

    /// A value with no handle anywhere is not registered, so the bridge reads it as before.
    #[test]
    fn a_value_without_handles_is_not_registered_5429() {
        let _gate = crate::jq::presentation_src::enter(2);
        assert!(crate::jq::presentation_src::stamp(2, 3).is_some());
        let value = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
        assert!(!carries_handles(&value));
        let _doc = value.reindexed::<YqSemantics>().expect("indexes");
        assert!(!active());
    }
}
