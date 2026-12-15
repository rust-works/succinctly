//! The presentation of a built value, resolved from the handles its arrays carry (ADR-0030 P2,
//! #5429).
//!
//! An array the evaluator built from document nodes under the presentation gate
//! (`succinctly::jq::presentation_src`) carries one [`SrcRef`] per element that was copied from a
//! node. At output each handle is resolved to its node through the document's own cursor, and the
//! node's presentation tree (tag, comment, anchor, quoting, flow style) becomes the element's, as
//! the streaming route prints a sequence of nodes ([`reshape_presentation::sequence_of_nodes`]).
//! The cost is that of the nodes that reach the output, never of the document.
//!
//! Wrong presentation is worse than lost presentation, so a handle is used only when the node
//! still holds exactly the element's value: the same kind and the same spelling, scalar by
//! scalar ([`same_value`]). Any other answer, a handle of another document, or a node that does
//! not decode, leaves that element with the empty tree, which is how it printed before P2. The
//! anchor soundness pass that runs over every printed tree then still drops an `*alias` the
//! document cannot resolve.

use super::reshape_presentation;
use super::{CommentTree, IndexMap, NodeMeta, OwnedValue};
use succinctly::jq::document::DocumentCursor;
use succinctly::jq::{presentation_src, SrcRef, MAX_VALUE_TREE_DEPTH};

/// The presentation tree of `value`, a result of the evaluation the gate of `root`'s document was
/// open for, or `None` where none of its arrays carries a handle that resolves. The arrays are
/// found through arrays and mappings; a mapping's own keys and comments are not resolved here.
pub(super) fn tree_of<C: DocumentCursor>(value: &OwnedValue, root: &C) -> Option<CommentTree> {
    if !presentation_src::stamped() {
        return None;
    }
    tree_at(value, root, 0)
}

fn tree_at<C: DocumentCursor>(value: &OwnedValue, root: &C, depth: usize) -> Option<CommentTree> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    let arr = match value {
        OwnedValue::Array(arr) => arr,
        // A built mapping carries no handles of its own in this slice; one of its values may be an
        // array that does (`{"k": [$x]}`). A mapping with a repeated key is left as it was: its
        // tree is keyed by key text, which cannot tell the occurrences apart.
        OwnedValue::Object(map) if !map.has_shadows() => {
            let mut trees = IndexMap::with_capacity(map.len());
            let mut any = false;
            for (key, item) in map.iter() {
                let tree = tree_at(item, root, depth + 1);
                any |= tree.is_some();
                trees.insert(key.to_string(), tree.unwrap_or_else(CommentTree::empty));
            }
            return any.then(|| CommentTree::object(NodeMeta::empty(), trees, IndexMap::new()));
        }
        _ => return None,
    };
    let elems = arr
        .source()
        .and_then(|src| src.elems.as_deref())
        .filter(|elems| elems.len() == arr.len());
    let mut trees = Vec::with_capacity(arr.len());
    let mut any = false;
    for (at, item) in arr.iter().enumerate() {
        let tree = elems
            .and_then(|elems| elems[at])
            .and_then(|src| node_tree(src, item, root))
            .or_else(|| tree_at(item, root, depth + 1));
        any |= tree.is_some();
        trees.push(tree.unwrap_or_else(CommentTree::empty));
    }
    any.then(|| CommentTree::array(NodeMeta::empty(), trees))
}

/// The presentation tree of the node `src` names, when that node still holds `item` exactly.
fn node_tree<C: DocumentCursor>(src: SrcRef, item: &OwnedValue, root: &C) -> Option<CommentTree> {
    let node = root.at_node_id(presentation_src::resolve(src, root.document_token())?)?;
    let (value, tree) = reshape_presentation::node_pair(&node).ok()?;
    same_value(item, &value, 0).then_some(tree)
}

/// Whether `a` and `b` are the same value spelled the same way: the same kind at every node, and
/// the same text for every scalar (`1` is not `1.0`, `"5"` is not `5`, `~` is not `null`), with a
/// mapping's keys in the same order. Stricter than jq's `==`, so that no element takes a node's
/// presentation for a value the node does not print as.
fn same_value(a: &OwnedValue, b: &OwnedValue, depth: usize) -> bool {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return false;
    }
    match (a, b) {
        (OwnedValue::Null, OwnedValue::Null) => true,
        (OwnedValue::Bool(x), OwnedValue::Bool(y)) => x == y,
        (OwnedValue::Int(x), OwnedValue::Int(y)) => x == y,
        (OwnedValue::Float(x), OwnedValue::Float(y)) => x.to_bits() == y.to_bits(),
        (OwnedValue::NumberLiteral(_, x), OwnedValue::NumberLiteral(_, y)) => **x == **y,
        (OwnedValue::SpelledScalar(xk, x), OwnedValue::SpelledScalar(yk, y)) => {
            xk == yk && **x == **y
        }
        (OwnedValue::String(x), OwnedValue::String(y)) => **x == **y,
        (OwnedValue::Array(x), OwnedValue::Array(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|(x, y)| same_value(x, y, depth + 1))
        }
        (OwnedValue::Object(x), OwnedValue::Object(y)) => {
            x.len() == y.len()
                && x.has_shadows() == y.has_shadows()
                && x.iter()
                    .zip(y.iter())
                    .all(|((xk, xv), (yk, yv))| xk == yk && same_value(xv, yv, depth + 1))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_value_is_kind_and_spelling_strict_5429() {
        assert!(same_value(&OwnedValue::Int(1), &OwnedValue::Int(1), 0));
        assert!(!same_value(&OwnedValue::Int(1), &OwnedValue::Float(1.0), 0));
        assert!(!same_value(
            &OwnedValue::Int(5),
            &OwnedValue::String("5".into()),
            0
        ));
        assert!(!same_value(
            &OwnedValue::Array(vec![OwnedValue::Int(1)].into()),
            &OwnedValue::Array(vec![OwnedValue::Float(1.0)].into()),
            0
        ));
        assert!(same_value(
            &OwnedValue::Array(vec![OwnedValue::Null].into()),
            &OwnedValue::Array(vec![OwnedValue::Null].into()),
            0
        ));
    }
}
