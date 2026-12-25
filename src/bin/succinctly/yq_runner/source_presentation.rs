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

use super::reshape_presentation;
use super::{CommentTree, IndexMap, NodeMeta, OwnedValue};
use succinctly::jq::document::DocumentCursor;
pub(super) use succinctly::jq::presentation_src::same_scalar;
use succinctly::jq::{presentation_src, SrcRef, MAX_VALUE_TREE_DEPTH};

/// The presentation tree of `value`, a result of the evaluation the gate of `root`'s document was
/// open for, or `None` where none of its arrays or mappings carries a handle that resolves. They
/// are found through arrays and mappings; a mapping's own keys are not resolved here.
pub(super) fn tree_of<C: DocumentCursor>(value: &OwnedValue, root: &C) -> Option<CommentTree> {
    if !presentation_src::stamped() {
        return None;
    }
    tree_at(
        value,
        &|src, item, as_root| node_tree(src, item, root, as_root),
        0,
    )
}

/// [`tree_of`] for a result whose handles name nodes of several documents (`--eval-all`, #5429):
/// `node_tree` answers the tree of the node a handle names, when it still holds the item.
pub(super) fn tree_with(
    value: &OwnedValue,
    node_tree: &dyn Fn(SrcRef, &OwnedValue) -> Option<CommentTree>,
) -> Option<CommentTree> {
    if !presentation_src::stamped() {
        return None;
    }
    tree_at(value, &|src, item, _| node_tree(src, item), 0)
}

type NodeTree<'a> = &'a dyn Fn(SrcRef, &OwnedValue, bool) -> Option<CommentTree>;

fn tree_at(value: &OwnedValue, node_tree: NodeTree<'_>, depth: usize) -> Option<CommentTree> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    // A container read out of a built value at a place its table named a node (`[.b] | [.[0]]`)
    // carries that node as its own handle, and is that node's copy as a table entry is.
    if let Some(tree) = own_node(value).and_then(|src| node_tree(src, value, depth == 0)) {
        return Some(tree);
    }
    // Step 5d of ADR-0034 (#6547) and #7018: a container carrying `NodeSource::flow` without a
    // document node handle keeps flow style without discarding any element presentation trees.
    // Never override a `node_tree` rejection when `src.node.is_some()`.
    let own_flow = value
        .source()
        .is_some_and(|src| src.node.is_none() && src.flow);
    let arr = match value {
        OwnedValue::Array(arr) => arr,
        // A built mapping names, beside each entry copied from a node, that node (`{"k": $x}`,
        // `{"a": .a} | .`); another entry may hold an array or mapping that does (`{"k": [$x]}`).
        // A mapping with a repeated key is left as it was: its tree is keyed by key text, which
        // cannot tell the occurrences apart.
        OwnedValue::Object(map) if !map.has_shadows() => {
            let entries = map.source().and_then(|src| src.elem_refs(map.len()));
            // Allocated at the first entry with a tree, so that a mapping with none (a copy, or
            // a construction over plain nodes) costs the walk only.
            let mut trees: Option<IndexMap<String, CommentTree>> = None;
            for (at, (key, item)) in map.iter().enumerate() {
                let tree = entries
                    .and_then(|entries| entries[at])
                    .and_then(|src| node_tree(src, item, false))
                    .map(|mut tree| {
                        reshape_presentation::as_mapping_entry(at, item, &mut tree);
                        tree
                    })
                    .or_else(|| tree_at(item, node_tree, depth + 1));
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
            if trees.is_none() && !own_flow {
                return None;
            }
            let meta = if own_flow {
                NodeMeta::empty().with_style("flow")
            } else {
                NodeMeta::empty()
            };
            return Some(CommentTree::object(
                meta,
                trees.unwrap_or_default(),
                IndexMap::new(),
            ));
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
            .or_else(|| tree_at(item, node_tree, depth + 1));
        if let Some(trees) = trees.as_mut() {
            trees.push(tree.unwrap_or_else(CommentTree::empty));
        } else if let Some(tree) = tree {
            let mut first = Vec::with_capacity(arr.len());
            first.resize_with(at, CommentTree::empty);
            first.push(tree);
            trees = Some(first);
        }
    }
    if trees.is_none() && !own_flow {
        return None;
    }
    let meta = if own_flow {
        NodeMeta::empty().with_style("flow")
    } else {
        NodeMeta::empty()
    };
    Some(CommentTree::array(meta, trees.unwrap_or_default()))
}

/// The node a container is itself a copy of, when one is named beside it.
fn own_node(value: &OwnedValue) -> Option<SrcRef> {
    match value {
        OwnedValue::Array(arr) => arr.source()?.node,
        OwnedValue::Object(map) => map.source()?.node,
        _ => None,
    }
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
    let node = root.at_node_id(presentation_src::resolve(src, root.document_token())?)?;
    if let Some(tree) = reshape_presentation::node_tree_matching(&node, item, as_root) {
        return Some(tree);
    }
    let (value, tree) = reshape_presentation::node_pair_pruned(&node, as_root).ok()?;
    values_hold(item, &value, same_scalar).then_some(tree)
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
