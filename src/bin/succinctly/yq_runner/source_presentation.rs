//! The presentation of a built value, resolved from the handles its arrays carry (ADR-0030 P2,
//! #5429).
//!
//! An array the evaluator built from document nodes under the presentation gate
//! (`succinctly::jq::presentation_src`) carries one [`SrcRef`] per element that was copied from a
//! node, and a mapping it built one per entry, in its entry order. At output each handle is resolved to its node through the document's own cursor, and the
//! node's presentation tree (tag, comment, anchor, quoting, flow style) becomes the element's, as
//! the streaming route prints a sequence of nodes ([`reshape_presentation::sequence_of_nodes`]).
//! The cost is that of the nodes that reach the output, never of the document.
//!
//! Wrong presentation is worse than lost presentation, so a handle is used only when the node
//! still holds the element's value ([`node_tree`]'s O(1) check). Any other answer, a handle of another document, or a node that does
//! not decode, leaves that element with the empty tree, which is how it printed before P2. The
//! anchor soundness pass that runs over every printed tree then still drops an `*alias` the
//! document cannot resolve.

use super::{copied_presentation, reshape_presentation};
use super::{CommentTree, IndexMap, NodeMeta, OwnedValue};
use succinctly::jq::document::{DocumentCursor, DocumentValue};
use succinctly::jq::eval_generic::{KeyMeta, KEY_STYLE_STRING};
pub(super) use succinctly::jq::presentation_src::same_scalar;
use succinctly::jq::{
    presentation_src, EntrySource, KeyNote, ScalarKind, SrcRef, MAX_VALUE_TREE_DEPTH,
};
use succinctly::yaml::{go_yaml_resolved_tag, is_non_specific_tag};

/// The presentation tree of `value`, a result of the evaluation the gate of `root`'s document was
/// open for, or `None` where none of its arrays or mappings carries a handle that resolves. They
/// are found through arrays and mappings; a mapping's own keys are not resolved here.
pub(super) fn tree_of<C: DocumentCursor>(value: &OwnedValue, root: &C) -> Option<CommentTree> {
    if !presentation_src::stamped() {
        return None;
    }
    let key_entry = |entry, key: &str, item: &OwnedValue, note: Option<&KeyNote>| {
        resolve_key_entry(entry, key, item, note, root)
    };
    tree_at(
        value,
        &|src, item, as_root| node_tree(src, item, root, as_root),
        Some(&key_entry),
        &|src, flow_only| node_map_meta(src, flow_only, root),
        0,
    )
}

/// [`tree_of`] for a value a YAML encoder writes. Where the tree exists only because a plain date
/// or `0b11` was copied from the document (#10184), a string or key that no node holds
/// (`{"a": .date, "b": "2024-01-02"}`) keeps the quotes it has without a tree, in which the
/// printer would take its text for such a copy.
pub(super) fn encoded_tree_of<C: DocumentCursor>(
    value: &OwnedValue,
    root: &C,
) -> Option<CommentTree> {
    let mut tree = tree_of(value, root)?;
    if presentation_src::stamps_bare_text()
        && !root.document_may_hold_bad_int()
        && !holds_marked_node(value, root, 0)
    {
        quote_unsourced(value, &mut tree, root, 0);
    }
    Some(tree)
}

/// Whether `value` carries presentation other than the text of a plain scalar: a flow style or
/// sequence tag of its own, a key's handle, or the handle of a node whose lines may hold some. A
/// sum of arrays and a reshaped mapping name their source in `map_src` whatever its lines hold.
#[cold]
#[inline(never)]
fn holds_marked_node<C: DocumentCursor>(value: &OwnedValue, root: &C, depth: usize) -> bool {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return true;
    }
    let marked = |src: SrcRef| handle_is_marked(src, root, 0);
    let len = match value {
        OwnedValue::Array(items) => items.len(),
        OwnedValue::Object(map) => map.len(),
        _ => return false,
    };
    if let Some(src) = value.source() {
        if src.flow
            || src.tagged_seq
            || src.map_src.is_some_and(|(src, _)| marked(src))
            || src.node.is_some_and(marked)
            || src
                .entry_meta(len)
                .is_some_and(|meta| meta.iter().any(|entry| entry.key.is_some()))
            || src
                .elem_refs(len)
                .is_some_and(|refs| refs.iter().flatten().any(|&src| marked(src)))
        {
            return true;
        }
    }
    match value {
        OwnedValue::Array(items) => items
            .iter()
            .any(|item| holds_marked_node(item, root, depth + 1)),
        OwnedValue::Object(map) => map
            .iter()
            .any(|(_, item)| holds_marked_node(item, root, depth + 1)),
        _ => false,
    }
}

fn handle_is_marked<C: DocumentCursor>(src: SrcRef, root: &C, depth: usize) -> bool {
    let token = root.document_token();
    match presentation_src::resolve_merged(src, token) {
        Some(_) if depth >= MAX_VALUE_TREE_DEPTH => true,
        Some((left, right, _)) => {
            handle_is_marked(left, root, depth + 1)
                || right.is_some_and(|right| handle_is_marked(right, root, depth + 1))
        }
        None => presentation_src::resolve(src, token)
            .and_then(|id| root.at_node_id(id))
            .is_none_or(|node| node.may_hold_presentation()),
    }
}

/// Quotes, in `tree`, each string and key of `value` that reads as another type and that no node
/// of the document at `root` holds.
#[cold]
#[inline(never)]
fn quote_unsourced<C: DocumentCursor>(
    value: &OwnedValue,
    tree: &mut CommentTree,
    root: &C,
    depth: usize,
) {
    if depth >= MAX_VALUE_TREE_DEPTH || own_node(value).is_some() {
        return;
    }
    let quote = |item: &OwnedValue, src: Option<SrcRef>, tree: Option<&mut CommentTree>| {
        let Some(tree) = tree.filter(|_| src.is_none_or(|src| !node_holds(src, item, root))) else {
            return;
        };
        match item {
            OwnedValue::String(_) => {
                if tree.meta().style.is_empty() && tree.meta().tag().is_none() {
                    tree.meta_mut().style = "double";
                }
            }
            _ => quote_unsourced(item, tree, root, depth + 1),
        }
    };
    let needs_quotes = |item: &OwnedValue| match item {
        OwnedValue::String(text) => presentation_src::reads_as_number_or_date(text),
        OwnedValue::Array(items) => !items.is_empty(),
        OwnedValue::Object(map) => !map.is_empty(),
        _ => false,
    };
    match value {
        OwnedValue::Array(items) => {
            let len = items.len();
            let refs = items.source().and_then(|src| src.elem_refs(len));
            for (at, item) in items.iter().enumerate() {
                if needs_quotes(item) {
                    let src = refs.and_then(|refs| refs[at]);
                    quote(item, src, tree.item_mut_or_fill(at, len));
                }
            }
        }
        // A mapping with a repeated key has no tree of its own (`tree_at`).
        OwnedValue::Object(map) if !map.has_shadows() => {
            let refs = map.source().and_then(|src| src.elem_refs(map.len()));
            for (at, (key, item)) in map.iter().enumerate() {
                if go_yaml_resolved_tag(key) != "!!str" {
                    tree.mark_key_double_quoted(key);
                }
                if needs_quotes(item) {
                    let src = refs.and_then(|refs| refs[at]);
                    quote(item, src, tree.field_mut_or_insert(key));
                }
            }
        }
        _ => {}
    }
}

/// Whether the node `src` names still holds `item`, as [`node_tree`] asks it: a collection with a
/// handle is the node's copy, and a string must be the node's own text.
fn node_holds<C: DocumentCursor>(src: SrcRef, item: &OwnedValue, root: &C) -> bool {
    let OwnedValue::String(text) = item else {
        return true;
    };
    let token = root.document_token();
    let mut at = src;
    while let Some((_, right, _)) = presentation_src::resolve_merged(at, token) {
        let Some(right) = right else { return false };
        at = right;
    }
    presentation_src::resolve(at, token)
        .and_then(|id| root.at_node_id(id))
        .is_some_and(|node| {
            node.value()
                .as_str()
                .is_some_and(|own| own == text.as_str())
        })
}

/// [`tree_of`] for a result whose handles name nodes of several documents (`--eval-all`, #5429):
/// `node_tree` answers the tree of the node a handle names, when it still holds the item.
pub(super) fn tree_with(
    value: &OwnedValue,
    node_tree: &dyn Fn(SrcRef, &OwnedValue) -> Option<CommentTree>,
    map_meta: &dyn Fn(SrcRef, bool) -> (bool, bool),
) -> Option<CommentTree> {
    if !presentation_src::stamped() {
        return None;
    }
    tree_at(
        value,
        &|src, item, _| node_tree(src, item),
        None,
        map_meta,
        0,
    )
}

type NodeTree<'a> = &'a dyn Fn(SrcRef, &OwnedValue, bool) -> Option<CommentTree>;
type KeyParts = (Vec<String>, Vec<String>, Option<KeyMeta>);
type KeyEntry<'a> =
    &'a dyn Fn(EntrySource, &str, &OwnedValue, Option<&KeyNote>) -> Option<KeyParts>;
type MapMeta<'a> = &'a dyn Fn(SrcRef, bool) -> (bool, bool);

fn tree_at(
    value: &OwnedValue,
    node_tree: NodeTree<'_>,
    key_entry: Option<KeyEntry<'_>>,
    map_meta: MapMeta<'_>,
    depth: usize,
) -> Option<CommentTree> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    // A container read out of a built value at a place its table named a node (`[.b] | [.[0]]`)
    // carries that node as its own handle, and is that node's copy as a table entry is.
    if let Some((mut tree, unflow)) = own_node(value)
        .and_then(|(src, unflow)| node_tree(src, value, depth == 0 && !unflow).map(|t| (t, unflow)))
    {
        if unflow {
            reshape_presentation::strip_document_leading(&mut tree);
            reshape_presentation::unflow_mappings(value, &mut tree);
        }
        return Some(tree);
    }
    // Step 5d of ADR-0034 (#6547) and #7018: a container carrying `NodeSource::flow` without a
    // document node handle keeps flow style without discarding any element presentation trees.
    // Never override a `node_tree` rejection when `src.node.is_some()`.
    let (own_flow, own_tagged) = match value.source().filter(|src| src.node.is_none()) {
        Some(src) if src.tagged_seq => (src.flow, true),
        Some(src) => {
            let (ms_flow, ms_tagged) = src
                .map_src
                .map_or((false, false), |(ms, fo)| map_meta(ms, fo));
            (src.flow || ms_flow, ms_tagged)
        }
        None => (false, false),
    };
    let arr = match value {
        OwnedValue::Array(arr) => arr,
        // A built mapping names, beside each entry copied from a node, that node (`{"k": $x}`,
        // `{"a": .a} | .`); another entry may hold an array or mapping that does (`{"k": [$x]}`).
        // A mapping with a repeated key is left as it was: its tree is keyed by key text, which
        // cannot tell the occurrences apart.
        OwnedValue::Object(map) if !map.has_shadows() => {
            let entries = map.source().and_then(|src| src.elem_refs(map.len()));
            let entry_meta = map.source().and_then(|src| src.entry_meta(map.len()));
            // Allocated at the first entry with a tree, so that a mapping with none (a copy, or
            // a construction over plain nodes) costs the walk only.
            let mut trees: Option<IndexMap<String, CommentTree>> = None;
            let mut keys: IndexMap<String, KeyMeta> = IndexMap::new();
            for (at, (key, item)) in map.iter().enumerate() {
                let pos =
                    usize::from(!own_flow && entry_meta.map_or(at > 0, |meta| meta[at].unflow));
                let mut tree = entries
                    .and_then(|entries| entries[at])
                    .and_then(|src| node_tree(src, item, false))
                    .map(|mut tree| {
                        reshape_presentation::as_mapping_entry(pos, item, &mut tree);
                        tree
                    })
                    .or_else(|| tree_at(item, node_tree, key_entry, map_meta, depth + 1));
                if let Some((head, mut foot, meta)) = key_entry
                    .zip(entry_meta.map(|meta| meta[at]))
                    .filter(|(_, entry)| entry.key.is_some())
                    .and_then(|(resolve, entry)| resolve(entry, key, item, map.key_note(key)))
                {
                    if !head.is_empty() || !foot.is_empty() {
                        let slot = tree.get_or_insert_with(CommentTree::empty);
                        let head = if head.is_empty() {
                            slot.meta().head_comment().to_vec()
                        } else {
                            head
                        };
                        foot.extend(slot.meta().foot_comment().iter().cloned());
                        *slot.meta_mut() = slot.meta().with_head_foot(head, foot);
                    }
                    if let Some(meta) = meta {
                        keys.insert(key.to_string(), meta);
                    }
                }
                if let Some(trees) = trees.as_mut() {
                    trees.insert(key.to_string(), tree.unwrap_or_else(CommentTree::empty));
                } else if let Some(tree) = tree {
                    let mut first = IndexMap::with_capacity(map.len());
                    for (key, _) in map.iter().take(at) {
                        first.insert(key.to_string(), CommentTree::empty());
                    }
                    first.insert(key.to_string(), tree);
                    trees = Some(first);
                }
            }
            if trees.is_none() && keys.is_empty() && !own_flow {
                return None;
            }
            let meta = if own_flow {
                NodeMeta::empty().with_style("flow")
            } else {
                NodeMeta::empty()
            };
            return Some(CommentTree::object(meta, trees.unwrap_or_default(), keys));
        }
        _ => return None,
    };
    // A slice of a built array carries its table from a later start (ADR-0030 P2 decision 4).
    let elems = arr.source().and_then(|src| src.elem_refs(arr.len()));
    // Allocated at the first element with a tree, as for a mapping above.
    let mut trees: Option<Vec<CommentTree>> = None;
    for (at, item) in arr.iter().enumerate() {
        let tree = elems
            .and_then(|elems| elems[at])
            .and_then(|src| node_tree(src, item, false))
            .or_else(|| tree_at(item, node_tree, key_entry, map_meta, depth + 1));
        if let Some(trees) = trees.as_mut() {
            trees.push(tree.unwrap_or_else(CommentTree::empty));
        } else if let Some(tree) = tree {
            let mut first = Vec::with_capacity(arr.len());
            first.resize_with(at, CommentTree::empty);
            first.push(tree);
            trees = Some(first);
        }
    }
    if trees.is_none() && !own_flow && !own_tagged {
        return None;
    }
    let mut tree = CommentTree::array(NodeMeta::empty(), trees.unwrap_or_default());
    super::apply_yq_map_meta(&mut tree, own_flow, own_tagged);
    Some(tree)
}

fn key_type<'a>(key: &str, style: &str, tag: Option<&'a str>) -> &'a str {
    match tag {
        Some(t) if t.starts_with("!!") => t,
        _ if matches!(style, "single" | "double" | KEY_STYLE_STRING) => "!!str",
        _ => go_yaml_resolved_tag(key),
    }
}

#[cold]
#[inline(never)]
fn resolve_key_entry<C: DocumentCursor>(
    entry: EntrySource,
    key: &str,
    item: &OwnedValue,
    key_note: Option<&KeyNote>,
    root: &C,
) -> Option<KeyParts> {
    let at = |src| {
        root.at_node_id(presentation_src::resolve(src, root.document_token())?)
            .filter(|n| {
                !n.is_container()
                    && !n.is_alias()
                    && n.value().as_str().is_none_or(|text| text == key)
            })
    };
    let parts = |n: &C| {
        let (h, f) = if n.document_has_standalone_comments() {
            (n.head_comment_raw(), n.foot_comment_raw())
        } else {
            (Vec::new(), Vec::new())
        };
        (
            h,
            f,
            n.joined_line_comments_raw(),
            if n.style_less() { "" } else { n.style() },
            n.explicit_tag_of_non_alias().map(str::to_string),
            n.anchor().map(str::to_string),
        )
    };
    let left = at(entry.key?)?;
    let (lh, lf, lc, ls, lt, la) = parts(&left);
    let (head, foot, comment, style, tag, anchor) = if entry.mul_overwritten {
        let fallback_style = if matches!(key_note, Some(KeyNote::Plain)) {
            ""
        } else {
            KEY_STYLE_STRING
        };
        let (rh, rf, rc, rs, rt, ra) = entry.key_right.and_then(at).map_or(
            (Vec::new(), Vec::new(), None, fallback_style, None, None),
            |r| parts(&r),
        );
        let custom = |t: &str| !t.starts_with("!!") && !is_non_specific_tag(t);
        let plain =
            matches!(ls, "" | KEY_STYLE_STRING) && lt.as_deref().is_none_or(is_non_specific_tag);
        let takes = copied_presentation::copy_takes_style(
            plain,
            key_type(key, ls, lt.as_deref()),
            key_type(key, rs, rt.as_deref()),
        );
        let tag = copied_presentation::copied_tag(
            lt.as_deref().filter(|t| custom(t)),
            rt.as_deref(),
            lt.as_deref(),
            takes,
        )
        .map(str::to_string);
        let mut style = if takes { rs } else { ls };
        if style == KEY_STYLE_STRING && tag.as_deref().is_some_and(custom) {
            style = "";
        }
        (
            if rh.is_empty() { lh } else { rh },
            if rf.is_empty() { lf } else { rf },
            rc.or(lc),
            style,
            tag,
            ra,
        )
    } else {
        (lh, lf, lc, ls, lt, la)
    };
    let absent = comment.is_some()
        && matches!(item, OwnedValue::SpelledScalar(ScalarKind::Null, text) if text.is_empty());
    let meta = KeyMeta::with_properties(comment, absent, style, anchor, tag);
    (!head.is_empty() || !foot.is_empty() || meta.is_some()).then_some((head, foot, meta))
}

/// The node a container is itself a copy of, when one is named beside it, plus whether it was
/// extracted from a non-first object entry (`unflow`, #7099).
fn own_node(value: &OwnedValue) -> Option<(SrcRef, bool)> {
    let src = value.source()?;
    Some((src.node?, src.map_src.is_some_and(|(_, unflow)| unflow)))
}

#[cold]
#[inline(never)]
fn node_map_meta<C: DocumentCursor>(src: SrcRef, flow_only: bool, root: &C) -> (bool, bool) {
    presentation_src::resolve(src, root.document_token())
        .and_then(|id| root.at_node_id(id))
        .filter(|n| !n.is_alias())
        .map_or((false, false), |n| {
            (
                n.style() == "flow",
                !flow_only && n.explicit_tag_of_non_alias().is_some(),
            )
        })
}

/// The presentation tree of the node `src` names, when that node still holds `item`.
///
/// The check is O(1) (ADR-0030 P2 point 6): a scalar must be the node's own value, of the same
/// kind and spelling ([`same_scalar`]), and a collection of the same kind and length. A collection
/// needs no more: its handle was stamped from the very node it was copied from, and any write to
/// the array that holds it clears the array's handles with it, so a collection that still has one
/// is that node's unchanged copy. The check turns a handle a stage failed to clear into lost
/// presentation rather than another value's.
fn node_tree<C: DocumentCursor>(
    src: SrcRef,
    item: &OwnedValue,
    root: &C,
    as_root: bool,
) -> Option<CommentTree> {
    let mut cur = src;
    if presentation_src::resolve_merged(cur, root.document_token()).is_some() {
        if let Some((meta, _)) = resolve_merged_scalar(cur, Some(item), root, 0) {
            return Some(CommentTree::leaf(meta));
        }
        while let Some((_, right, _)) = presentation_src::resolve_merged(cur, root.document_token())
        {
            cur = right?;
        }
    }
    let node = root.at_node_id(presentation_src::resolve(cur, root.document_token())?)?;
    if let Some(tree) = reshape_presentation::node_tree_matching(&node, item, as_root) {
        return Some(tree);
    }
    let (value, tree) = reshape_presentation::node_pair_pruned(&node, as_root).ok()?;
    values_hold(item, &value, same_scalar).then_some(tree)
}

const SCALAR_TAGS: [&str; 5] = ["!!null", "!!bool", "!!int", "!!float", "!!str"];

fn scalar_resolved_type<'a>(meta: &'a NodeMeta, fallback: &'a str) -> &'a str {
    match meta.tag() {
        Some(tag) if !super::is_custom_tag(tag) && !is_non_specific_tag(tag) => tag,
        _ => meta
            .spelling()
            .and_then(succinctly::jq::yq_bad_int_spelling)
            .unwrap_or(fallback),
    }
}

#[cold]
#[inline(never)]
fn resolve_merged_scalar<C: DocumentCursor>(
    src: SrcRef,
    expected: Option<&OwnedValue>,
    root: &C,
    depth: usize,
) -> Option<(NodeMeta, &'static str)> {
    let token = (depth < MAX_VALUE_TREE_DEPTH).then(|| root.document_token())?;
    if let Some((left, right, right_tag)) = presentation_src::resolve_merged(src, token) {
        let Some((lmeta, lcore)) = resolve_merged_scalar(left, None, root, depth + 1) else {
            return right.and_then(|rsrc| resolve_merged_scalar(rsrc, expected, root, depth + 1));
        };
        let (rmeta, rcore) = match right {
            Some(rsrc) => resolve_merged_scalar(rsrc, expected, root, depth + 1)?,
            None => {
                let rcore = SCALAR_TAGS
                    .get(usize::from(right_tag.wrapping_sub(1)))
                    .copied()
                    .filter(|_| {
                        expected.is_none_or(|v| {
                            !matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_))
                        })
                    })?;
                (NodeMeta::empty(), rcore)
            }
        };
        let ltype = scalar_resolved_type(&lmeta, lcore);
        let rtype = scalar_resolved_type(&rmeta, rcore);
        let left_plain = lmeta.style.is_empty() && lmeta.tag().is_none_or(is_non_specific_tag);
        let takes = copied_presentation::copy_takes_style(left_plain, ltype, rtype);
        let lcustom = lmeta
            .tag()
            .filter(|t| super::is_custom_tag(t) && !is_non_specific_tag(t));
        let rtag = rmeta.tag().filter(|t| !is_non_specific_tag(t));
        let ltag = lmeta.tag().filter(|t| !is_non_specific_tag(t));
        let tag = copied_presentation::copied_tag(lcustom, rtag, ltag, takes).map(str::to_string);
        let mut meta = reshape_presentation::assigned_comments(
            &lmeta.without_declared_anchor(),
            &rmeta.without_declared_anchor(),
        )
        .with_style(if takes { rmeta.style } else { lmeta.style })
        .with_tag(tag)
        .with_spelling(rmeta.spelling().map(str::to_string));
        meta.anchor = rmeta.anchor;
        return Some((meta, rcore));
    }
    let node = root.at_node_id(presentation_src::resolve(src, token)?)?;
    if node.is_container() || node.is_alias() {
        return None;
    }
    let (value, tree) = reshape_presentation::node_pair_pruned(&node, false).ok()?;
    expected
        .is_none_or(|item| same_scalar(item, &value))
        .then(|| {
            let meta = tree.meta();
            let core = match (meta.tag(), &value) {
                (None, _) => copied_presentation::untagged_scalar_type(&value, meta.style),
                // A custom tag does not count towards the type, which is the text's: a date over
                // `!foo "2020-01-01"` keeps the quotes (#10051).
                (Some(tag), OwnedValue::String(text))
                    if super::is_custom_tag(tag)
                        && !is_non_specific_tag(tag)
                        && copied_presentation::ONE_COPY
                            .load(std::sync::atomic::Ordering::Relaxed) =>
                {
                    go_yaml_resolved_tag(text)
                }
                _ => super::core_tag_of(&value),
            };
            (meta.clone(), core)
        })
}

/// Whether `item` still matches the decoded `source` value (O(1) check, ADR-0030 P2 point 6).
pub(super) fn values_hold(
    item: &OwnedValue,
    source: &OwnedValue,
    scalar_holds: fn(&OwnedValue, &OwnedValue) -> bool,
) -> bool {
    match (item, source) {
        (OwnedValue::Array(x), OwnedValue::Array(y)) => x.len() == y.len(),
        (OwnedValue::Object(x), OwnedValue::Object(y)) => {
            x.len() == y.len() && x.has_shadows() == y.has_shadows()
        }
        (x, y) => scalar_holds(x, y),
    }
}

/// The presentation tree of `node`, when it still holds `item`, with `scalar_holds` telling
/// whether a scalar `item` is the node's own value ([`node_tree`]'s check).
pub(super) fn node_tree_where<C: DocumentCursor>(
    node: &C,
    item: &OwnedValue,
    scalar_holds: fn(&OwnedValue, &OwnedValue) -> bool,
) -> Option<CommentTree> {
    if let Some(tree) = reshape_presentation::node_tree_matching(node, item, false) {
        return Some(tree);
    }
    let (value, tree) = reshape_presentation::node_pair_pruned(node, false).ok()?;
    values_hold(item, &value, scalar_holds).then_some(tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    use succinctly::jq::document::{DocumentFields, DocumentValue};
    use succinctly::yaml::YamlIndex;

    fn cfg() -> super::super::OutputConfig {
        super::super::OutputConfig {
            output_format: super::super::OutputFormat::Yaml,
            compact: false,
            raw_output: false,
            nul_output: false,
            join_output: false,
            ascii_output: false,
            sort_keys: false,
            no_doc: false,
            no_doc_flag: false,
            indent_str: "  ".to_string(),
            compact_seq_indent: false,
            use_color: false,
            json_sourced_floats: false,
            results_are_copies: false,
        }
    }

    #[test]
    fn same_scalar_is_kind_and_spelling_strict_5429() {
        assert!(same_scalar(&OwnedValue::Int(1), &OwnedValue::Int(1)));
        assert!(same_scalar(&OwnedValue::Null, &OwnedValue::Null));
        assert!(!same_scalar(&OwnedValue::Int(1), &OwnedValue::Float(1.0)));
        assert!(!same_scalar(
            &OwnedValue::Int(5),
            &OwnedValue::String("5".into())
        ));
        let one = OwnedValue::Array(vec![OwnedValue::Int(1)].into());
        assert!(!same_scalar(&one, &one));
    }

    #[test]
    fn node_tree_matching_emits_same_yaml_as_node_pair_pruned_8992() {
        let yaml = b"# head\nusers:\n  # elem\n  - name: \"a\" # c\n    flag: True\n";
        let index = YamlIndex::build(yaml).expect("valid yaml");
        let doc = index.root(yaml).first_child().expect("doc");
        let dv = doc.value();
        let (_, users, _) = dv.as_object_rendered().unwrap().uncons_cursors().unwrap();
        let uv = users.value();
        let (first, _) = uv.as_array().unwrap().uncons_cursor().unwrap();
        let config = cfg();
        let check = |node: &_, keep: bool| {
            let (v, pruned) = reshape_presentation::node_pair_pruned(node, keep).unwrap();
            let fast = reshape_presentation::node_tree_matching(node, &v, keep).unwrap();
            assert_eq!(
                super::super::emit_yaml_value(&v, &fast, &config, "", false),
                super::super::emit_yaml_value(&v, &pruned, &config, "", false)
            );
            (v, pruned)
        };
        let (fv, fp) = check(&first, false);
        let wt = node_tree_where(&first, &fv, same_scalar).unwrap();
        assert_eq!(
            super::super::emit_yaml_value(&fv, &wt, &config, "", false),
            super::super::emit_yaml_value(&fv, &fp, &config, "", false)
        );
        check(&users, false);
        check(&doc, true);
        let dash = b"- # d\n  name: b\n";
        let didx = YamlIndex::build(dash).expect("valid yaml");
        let ddoc = didx.root(dash).first_child().expect("doc");
        let ddv = ddoc.value();
        let (second, _) = ddv.as_array().unwrap().uncons_cursor().unwrap();
        let (sv, sp) = reshape_presentation::node_pair_pruned(&second, false).unwrap();
        assert!(reshape_presentation::node_tree_matching(&second, &sv, false).is_none());
        let swt = node_tree_where(&second, &sv, same_scalar).unwrap();
        assert_eq!(
            super::super::emit_yaml_value(&sv, &swt, &config, "", false),
            super::super::emit_yaml_value(&sv, &sp, &config, "", false)
        );
        assert!(
            reshape_presentation::node_tree_matching(&doc, &OwnedValue::Int(1), false).is_none()
        );
    }
}
