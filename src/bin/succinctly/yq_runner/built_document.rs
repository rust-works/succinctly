//! The presentation of a document that an assignment builds anew from its own nodes (#10147).

use super::*;

/// The node a construction takes from `nodes`, the tree of the whole document, at `steps`: with the
/// comments of the value alone. Those above and below an entry are its key's, and those around the
/// document, like its `---`, stay with the document.
fn node_read_at(nodes: &CommentTree, steps: &[TreeStep<'_>]) -> CommentTree {
    let mut node = copy_source(tree_node_at(nodes, steps), steps);
    if matches!(steps.last(), Some(TreeStep::Index(_))) {
        return node;
    }
    let meta = node.meta();
    if meta.preamble().is_some() || !meta.value_head().is_empty() || !meta.value_foot().is_empty() {
        // `copy_source` made these the node's own head and foot.
        let bare = meta.with_preamble(None).with_value_head(Vec::new());
        *node.meta_mut() = bare.with_value_foot(Vec::new());
    }
    node
}

/// What `expr` builds from the document `doc` and its tree `nodes`, each node it reads with its
/// presentation, anchors and aliases included: no result for a read of an absent node, which yq
/// leaves out of the collection around it. `None` unless `expr` is made of literals, static reads
/// and constructions of those, each key a literal one that is not repeated. `in_flow` says that the
/// document stays a flow collection, in which yq writes no entry as a block.
fn built_node(
    expr: &Expr,
    doc: &OwnedValue,
    nodes: &CommentTree,
    in_flow: bool,
) -> Option<Vec<ResultWithComments>> {
    let built = match strip_parens(expr) {
        literal if is_closed_literal(literal) => {
            reshape_presentation::closed_literal_pair(literal)?
        }
        Expr::Identity => (doc.clone(), node_read_at(nodes, &[])),
        Expr::Array(items) => {
            let (mut values, mut trees) = (Vec::new(), Vec::new());
            for item in comma_items(items) {
                if let Some((value, node)) = built_node(item, doc, nodes, in_flow)?.pop() {
                    values.push(value);
                    trees.push(node);
                }
            }
            let tree = CommentTree::array(NodeMeta::empty(), trees);
            (OwnedValue::array_from(values), tree)
        }
        Expr::Object(entries) => {
            let (mut values, mut trees) = (IndexMap::new(), IndexMap::new());
            let mut keys = IndexMap::new();
            for entry in entries {
                let ObjectKey::Literal(key) = &entry.key else {
                    return None;
                };
                if key == "<<" || values.contains_key(key.as_str()) {
                    return None;
                }
                let Some((value, mut node)) = built_node(&entry.value, doc, nodes, in_flow)?.pop()
                else {
                    continue;
                };
                // A flow mapping after the first entry is written as a block, except within a flow one.
                let position = if in_flow { 0 } else { values.len() };
                reshape_presentation::as_mapping_entry(position, &value, &mut node);
                if let Some(meta) = KeyMeta::new(None, false, KEY_STYLE_STRING) {
                    keys.insert(key.clone(), meta);
                }
                values.insert(key.clone(), value);
                trees.insert(key.clone(), node);
            }
            if values.is_empty() {
                return Some(Vec::new());
            }
            let tree = CommentTree::object(NodeMeta::empty(), trees, keys);
            (OwnedValue::Object(values.into()), tree)
        }
        read => {
            let resolved = resolve_static_steps(read, doc, true);
            let steps = static_nav_steps(resolved.as_ref().unwrap_or(read))?;
            let Some(value) = owned_value_at(doc, &meta_path_of(&steps)) else {
                return Some(Vec::new());
            };
            (value.clone(), node_read_at(nodes, &steps))
        }
    };
    Some(vec![built])
}

/// Give the document that `. = {"R": .}`, `. |= {"R": .}` or `. = [.a, .b]` builds the presentation of
/// the nodes it reads (#10147), as yq's construction holds copies of them. `tree` is the reconciled one, which
/// matched the new members to the old ones of the same name or place: only the root's own
/// metadata is kept from it, since yq writes the new content into the document's node, which keeps
/// its comments, tag and anchor, and its flow style unless it was empty.
///
/// The anchors and aliases below it are copied too, for [`enforce_anchor_soundness`] to settle: no
/// node of the document before the write is left beside them. The writes after the construction
/// are then made on the document it built. Answers whether `tree` is the built document's.
#[cold]
#[inline(never)]
pub(super) fn propagate_built_document(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let Some((first, later)) = stages.split_first() else {
        return false; // patchcov: coverage tolerate-line reason="unreachable: a pipe has a stage (#10147)"
    };
    let (Expr::Assign { path, value: built }
    | Expr::Update {
        path,
        filter: built,
    }) = strip_parens(first)
    else {
        return false;
    };
    if !matches!(strip_parens(path), Expr::Identity)
        || !matches!(strip_parens(built), Expr::Array(_) | Expr::Object(_))
        || is_closed_literal(built)
    {
        return false;
    }
    let in_flow = tree.meta().style == "flow" && is_non_empty_collection(pristine_value);
    let Some((made, mut node)) =
        built_node(built, pristine_value, pristine, in_flow).and_then(|mut built| built.pop())
    else {
        return false;
    };
    // An absent read can leave the document as it was (`. = {"R": ., "k": .zz}`).
    let is_made = if later.is_empty() {
        values_align_eq(&made, value)
    } else {
        evaluate_input_quiet(pristine_value, first)
            .is_some_and(|out| matches!(out.as_slice(), [one] if values_align_eq(&made, one)))
    };
    if !is_made {
        return false;
    }
    let mut root = tree.meta().clone();
    if is_non_empty_collection(&made) && !is_non_empty_collection(pristine_value) {
        // `{} # c` filled is a block mapping, and its comment goes with the node that was read.
        root.style = "";
        root.comment = None;
    }
    *node.meta_mut() = root;
    if later.is_empty() {
        *tree = node;
        return true;
    }
    let later = pipe_of(later);
    if !is_write_chain(&later) {
        return false;
    }
    let Some(targets) = collect_write_targets(&later, Some(&made)) else {
        return false;
    };
    let mut next = reconcile_presentation(&made, &node, value, &targets);
    propagate_assign_copied_presentation(&later, value, &made, &node, &mut next);
    *tree = next;
    true
}
