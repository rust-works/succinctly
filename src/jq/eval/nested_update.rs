//! A yq `|=` whose targets stand one under another (#10126).
//!
//! yq's `assignUpdateOperator` finds (and creates) every target node first and then updates them
//! from the last to the first, so a container that is named before its members is updated after
//! them and reads what they became. One that is named after its members is updated before them:
//! the update replaces the container's children with copies, and a member's own update then lands
//! in the old, detached node and is lost. It still runs there, and raises what it raises.
//!
//! The loop of `eval_update_impl` writes by path, first to last, so an outer target that moved its
//! items left the later ones naming other nodes. This module runs such an update in yq's order, and
//! keeps a replaced container's old value for the members updated after it.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::super::eval_generic::update_order_is_seen;
use super::{
    alias_identity, any_subexpr, concrete_update_paths, counts_from_the_end, detached_targets,
    flatten_components, get_value_at_path, is_root_path, may_be_a_with_body, push_path_components,
    static_path_expr, unwrap_path_component, update_path, yq_ordered_update_paths_on_docs,
    yq_owned_at_doc_root, yq_path_targets_orderable, yq_targets_in_path_order,
    yq_update_replay_off, yq_update_rhs_replayable, yq_update_target_is_alias, ArithOp, Builtin,
    EvalEscape, Expr, OwnedValue, ScalarNoop, YqSemantics,
};

/// A target: the path to it, the same path as the steps the document spells, and their key.
type Target = (Expr, Vec<OwnedValue>, Vec<u8>);

/// `path_expr |= filter` over `doc` in yq's order, `paths` being the targets as the write loop
/// has them, or `None` to keep that loop: no target stands under another, or it cannot tell.
#[inline(never)]
pub(super) fn run_last_to_first(
    doc: &OwnedValue,
    paths: &[Expr],
    path_expr: &Expr,
    filter: &Expr,
    scalar_noop: ScalarNoop,
) -> Result<Option<OwnedValue>, EvalEscape> {
    if alias_identity::active()
        || yq_update_replay_off::active()
        || !detached_targets::may_nest(paths)
        || !runs_on_its_target_alone(filter)
        || update_order_is_seen(path_expr)
        || !leading_steps_may_nest(paths)
    {
        return Ok(None);
    }
    let mut doc = doc.clone();
    let Some(targets) = create_targets(&mut doc, paths, path_expr, scalar_noop)? else {
        return Ok(None);
    };
    // Per target, its last mention in the list, which is the first one updated.
    let last: BTreeMap<&Vec<u8>, usize> = targets
        .iter()
        .enumerate()
        .map(|(i, (_, _, key))| (key, i))
        .collect();
    let mut nested = false;
    // The targets updated before one that stands under them.
    let mut replaced_first: BTreeSet<Vec<u8>> = BTreeSet::new();
    for (i, (_, steps, _)) in targets.iter().enumerate() {
        for key in keys_above(steps) {
            if let Some(&above) = last.get(&key) {
                nested = true;
                if above > i {
                    replaced_first.insert(key);
                }
            }
        }
    }
    if !nested || (!replaced_first.is_empty() && !answers_another_node(filter)) {
        return Ok(None);
    }
    // Per replaced target, its value before that, which its old children are still in.
    let mut detached: BTreeMap<Vec<u8>, (OwnedValue, usize)> = BTreeMap::new();
    for (path, steps, key) in targets.iter().rev() {
        // The nearest one above: its old children hold this target, whatever became of the others.
        let home = keys_above(steps).find(|above| detached.contains_key(above));
        // A second update of the same target leaves the first one's children detached.
        let detaches = replaced_first.contains(key) && !detached.contains_key(key);
        let (into, depth) = match home.and_then(|above| detached.get_mut(&above)) {
            Some((old, depth)) => (old, *depth),
            None => (&mut doc, 0),
        };
        let mut parts = Vec::new();
        push_path_components(&mut parts, path);
        let below = flatten_components(parts.split_off(depth));
        let before = detaches
            .then(|| get_value_at_path(into, &steps[depth..]))
            .flatten();
        let _not_root = (!steps.is_empty()).then(|| yq_owned_at_doc_root::enter(false));
        let _not_alias = (!steps.is_empty()).then(|| yq_update_target_is_alias::enter(false));
        let wrote = update_path::<YqSemantics>(into, &below, filter, false, scalar_noop, None)?;
        if let Some(before) = before.filter(|_| wrote) {
            detached.insert(key.clone(), (before, steps.len()));
        }
    }
    Ok(Some(doc))
}

/// The keys of the positions above `steps`, the nearest first.
fn keys_above(steps: &[OwnedValue]) -> impl Iterator<Item = Vec<u8>> + '_ {
    (0..steps.len())
        .rev()
        .filter_map(move |len| alias_identity::position_key(&steps[..len]))
}

/// Whether some path of `paths` may stand under another, by the plain fields and indexes each
/// begins with. Sorted, a list of steps is followed by one it begins, if there is any.
fn leading_steps_may_nest(paths: &[Expr]) -> bool {
    let mut leads: Vec<Vec<String>> = paths
        .iter()
        .map(|path| {
            let mut steps = Vec::new();
            push_path_components(&mut steps, path);
            steps
                .iter()
                .map_while(|step| match unwrap_path_component(step).0 {
                    Expr::Field(name) => Some(name.clone()),
                    Expr::Index { idx, .. } if *idx >= 0 => Some(idx.to_string()),
                    _ => None,
                })
                .collect()
        })
        .collect();
    leads.sort_unstable();
    leads.windows(2).any(|pair| pair[1].starts_with(&pair[0]))
}

/// Creates the targets in `doc` in the order they are named, as yq does while it finds them, and
/// lists them in that order. A path that still names nothing (a key of a scalar) has no node in
/// yq either, and is left out, so it nests under nothing. `None` where the targets cannot be listed.
fn create_targets(
    doc: &mut OwnedValue,
    paths: &[Expr],
    path_expr: &Expr,
    scalar_noop: ScalarNoop,
) -> Result<Option<Vec<Target>>, EvalEscape> {
    let in_order = yq_targets_in_path_order(path_expr);
    if !in_order && (counts_from_the_end(path_expr) || !yq_path_targets_orderable(path_expr, true))
    {
        return Ok(None);
    }
    let mut targets = Vec::new();
    for path in paths {
        if target_at(path, doc).is_none() {
            update_path::<YqSemantics>(doc, path, &Expr::Identity, false, scalar_noop, None)?;
        }
        if !in_order {
            continue;
        }
        if alias_identity::concrete_steps(path, doc).is_some() {
            targets.extend(target_at(path, doc));
        } else {
            let Some(named) = concrete_update_paths::<YqSemantics>(path, doc) else {
                return Ok(None);
            };
            targets.extend(named.iter().filter_map(|path| target_at(path, doc)));
        }
    }
    if !in_order {
        let Some(named) = yq_ordered_update_paths_on_docs(path_expr, core::slice::from_ref(doc))
        else {
            return Ok(None);
        };
        targets.extend(named.iter().filter_map(|(_, path)| target_at(path, doc)));
    }
    Ok(Some(targets))
}

/// The target `path` names in `doc`, with an index from the end counted from the front, when it
/// names one.
fn target_at(path: &Expr, doc: &OwnedValue) -> Option<Target> {
    let steps = alias_identity::concrete_steps(path, doc)?;
    get_value_at_path(doc, &steps)?;
    let path = static_path_expr(&OwnedValue::array_from(steps.clone()))?;
    let key = alias_identity::position_key(&steps)?;
    Some((path, steps, key))
}

/// Whether running `filter` at the targets in another order shows nothing but the order, and it
/// takes no node out of the document: not the body of a `with`, which runs first to last.
fn runs_on_its_target_alone(filter: &Expr) -> bool {
    !may_be_a_with_body(filter)
        && yq_update_rhs_replayable(filter)
        && !any_subexpr(filter, &mut |e| {
            matches!(
                e,
                Expr::Builtin(
                    Builtin::Del(_)
                        | Builtin::DelPaths(_)
                        | Builtin::SortKeys(_)
                        | Builtin::SortKeysOneLevel
                        | Builtin::Explode
                )
            )
        })
}

/// Whether what `filter` answers is never the node it ran on, so writing it replaces that node's
/// children (captured from yq v4.53.3). A filter that may hand the node back, changed in place or
/// not (`select(f)`, `.x = 1`), leaves them attached.
fn answers_another_node(filter: &Expr) -> bool {
    let steps_down = |e: &Expr| {
        matches!(
            e,
            Expr::Field(_) | Expr::Index { .. } | Expr::Slice { .. } | Expr::Iterate
        )
    };
    let filled_object = |e: &Expr| matches!(e, Expr::Object(entries) if !entries.is_empty());
    match filter {
        Expr::Literal(_) | Expr::Array(_) | Expr::Object(_) => true,
        Expr::Builtin(
            Builtin::Length
            | Builtin::Keys
            | Builtin::Reverse
            | Builtin::Sort
            | Builtin::ToEntries
            | Builtin::Map(_)
            | Builtin::Filter(_)
            | Builtin::WithEntries(_),
        ) => true,
        Expr::Paren(inner) => answers_another_node(inner),
        Expr::Alternative(left, right) => answers_another_node(left) && answers_another_node(right),
        Expr::Arithmetic {
            op: ArithOp::Add | ArithOp::Mul(_),
            left,
            right,
            ..
        } => filled_object(left) || filled_object(right),
        Expr::Assign { path, value } => is_root_path(path) && answers_another_node(value),
        Expr::Pipe(stages) => {
            stages.iter().all(steps_down)
                || stages
                    .last()
                    .is_some_and(|last| !steps_down(last) && answers_another_node(last))
        }
        other => steps_down(other),
    }
}
