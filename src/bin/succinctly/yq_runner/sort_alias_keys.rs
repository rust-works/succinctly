//! yq's `sort_keys` orders an alias key (`*a : 1`) by its anchor's name (#9174).
//!
//! The evaluator sorts the text a key resolves to and holds no anchor names; a result's
//! [`CommentTree`] does, so the mappings are put in yq's order here, against the tree that prints
//! them. A later stage may add a key, which yq leaves where the write put it, so only two shapes are
//! covered: the run of `sort_keys` stages the filter ends with, and an update that sorts its node
//! and then only writes fields, or only deletes (`with(.a; sort_keys(.) | .z = 1)`).

use std::collections::HashMap;

use succinctly::jq::eval_generic::{AnchorMark, CommentTree};
use succinctly::jq::{Builtin, Expr, ObjectMap, OwnedValue, MAX_VALUE_TREE_DEPTH};

use super::{values_render_identically, ResultWithComments};

/// The keys a sorted mapping held when it was sorted.
#[derive(Clone, Copy)]
enum Held<'a> {
    /// Every key it has now: nothing ran after the sort.
    All,
    /// The keys of this node of the input document, if it has one.
    Input(Option<&'a OwnedValue>),
}

impl Held<'_> {
    fn field(self, name: &str) -> Self {
        match self {
            Self::All => Self::All,
            Self::Input(node) => Self::Input(node.and_then(|node| node.as_object()?.get(name))),
        }
    }

    fn at_index(self, at: usize) -> Self {
        match self {
            Self::All => Self::All,
            Self::Input(node) => Self::Input(node.and_then(|node| node.as_array()?.get(at))),
        }
    }

    fn contains(self, key: &str) -> bool {
        match self {
            Self::All => true,
            Self::Input(node) => node
                .and_then(OwnedValue::as_object)
                .is_some_and(|map| map.contains_key(key)),
        }
    }
}

/// Puts each mapping that a `sort_keys` of `expr` sorted into yq's order. `input` is the document
/// before the filter's writes, where the runner holds it.
#[cold]
#[inline(never)]
pub(super) fn sort_alias_keys(
    expr: &Expr,
    input: Option<&OwnedValue>,
    docs: &mut [ResultWithComments],
) {
    let mut stages = Vec::new();
    push_stages(expr, &mut stages);
    let mut targets: Vec<_> = stages
        .iter()
        .rev()
        .copied()
        .map_while(sorted_target)
        .collect();
    let mut held = Held::All;
    // A stage ahead of the update could add a key that the input does not have.
    if let ([only], Some(input), true) = (&stages[..], input, targets.is_empty()) {
        if let Some(steps) = sorted_then_written(only) {
            targets.push(steps);
            held = Held::Input(Some(input));
        }
    }
    for (value, tree) in docs.iter_mut() {
        let mut changed = false;
        for steps in &targets {
            walk(value, tree, steps, held, &mut changed, 0);
        }
        if changed {
            follow_anchors(value, tree, &mut HashMap::new(), 0);
        }
    }
}

/// Gives each alias that differs from its anchor only in key order the anchor's value, in one pass
/// in document order. The soundness pass drops an alias whose entries are ordered differently.
fn follow_anchors<'t>(
    value: &mut OwnedValue,
    tree: &'t CommentTree,
    anchors: &mut HashMap<&'t str, OwnedValue>,
    depth: usize,
) {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return; // patchcov: coverage tolerate-line reason="defensive: OwnedValue nesting is bounded by MAX_VALUE_TREE_DEPTH (#9174)"
    }
    if let Some(AnchorMark::Aliases(name)) = tree.anchor_mark() {
        if let Some(anchor) = anchors.get(name.as_str()) {
            if equal_but_for_key_order(value, anchor, 0)
                && !values_render_identically(anchor, value)
            {
                *value = anchor.clone();
            }
        }
        return;
    }
    let declared = tree.declared_anchor();
    if let Some(name) = declared {
        anchors.remove(name);
    }
    match value {
        OwnedValue::Object(map) => {
            for (key, child) in map.iter_mut() {
                // A key's `&name` shadows an earlier value's.
                if let Some(name) = tree.key_anchor(key) {
                    anchors.remove(name);
                }
                follow_anchors(child, tree.field(key), anchors, depth + 1);
            }
        }
        OwnedValue::Array(items) => {
            for (i, child) in items.make_vec().iter_mut().enumerate() {
                follow_anchors(child, tree.at_index(i), anchors, depth + 1);
            }
        }
        _ => {}
    }
    if let Some(name) = declared {
        // A redeclaration inside this node is the later one.
        anchors.entry(name).or_insert_with(|| value.clone());
    }
}

/// [`values_render_identically`], but for the order of a mapping's keys. `==` would not do: it
/// takes `1` for `1.0`, so the anchor's value would overwrite one the filter wrote.
fn equal_but_for_key_order(a: &OwnedValue, b: &OwnedValue, depth: usize) -> bool {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return false; // patchcov: coverage tolerate-line reason="defensive: OwnedValue nesting is bounded by MAX_VALUE_TREE_DEPTH (#9174)"
    }
    match (a, b) {
        (OwnedValue::Object(a), OwnedValue::Object(b)) => {
            a.len() == b.len()
                && !a.has_shadows()
                && !b.has_shadows()
                && a.iter().all(|(key, x)| {
                    b.get(key)
                        .is_some_and(|y| equal_but_for_key_order(x, y, depth + 1))
                })
        }
        (OwnedValue::Array(a), OwnedValue::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| equal_but_for_key_order(x, y, depth + 1))
        }
        _ => values_render_identically(a, b),
    }
}

/// The path, from the stage's input, of the mappings `stage` sorts: `sort_keys(p)`, or
/// `p |= sort_keys(q)`. `None` for any other stage, or a path that is not only navigation.
fn sorted_target(stage: &Expr) -> Option<Vec<&Expr>> {
    let mut steps = Vec::new();
    match stage {
        Expr::Paren(inner) => sorted_target(inner),
        Expr::Builtin(Builtin::SortKeys(Some(path))) => {
            push_steps(path, &mut steps).then_some(steps)
        }
        Expr::Update { path, filter } => {
            if !push_steps(path, &mut steps) {
                return None;
            }
            steps.extend(sorted_target(filter)?);
            Some(steps)
        }
        _ => None,
    }
}

/// The path of the mapping `stage` sorts and then writes: `p |= (sort_keys(.) | .z = 1)`, which
/// `with` reads as too. The writes after the sort must all assign below a field, or all delete below
/// one, so that no key the mapping held moves (one deleted and written again would be appended) and
/// the sorted node stays where the input has it. A `..` or `...` path is refused.
fn sorted_then_written(stage: &Expr) -> Option<Vec<&Expr>> {
    let Expr::Update { path, filter } = stage else {
        return None;
    };
    let mut steps = Vec::new();
    let descends = |step: &&Expr| {
        matches!(
            step,
            Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys
        )
    };
    if !push_steps(path, &mut steps) || steps.iter().any(descends) {
        return None;
    }
    let mut body = Vec::new();
    push_stages(filter, &mut body);
    let (first, writes) = body.split_first()?;
    let sorts_itself = sorted_target(first).is_some_and(|inner| inner.is_empty());
    let keeps_order = writes.iter().all(|write| assigns_a_field(write))
        || writes.iter().all(|write| deletes_a_field(write));
    (sorts_itself && keeps_order).then_some(steps)
}

/// The stages of `expr` in the order they run, through parentheses and nested pipes. `.` is left
/// out: it changes nothing, so the sort ahead of it is still the last one.
fn push_stages<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Paren(inner) => push_stages(inner, out),
        Expr::Pipe(parts) => {
            for part in parts {
                push_stages(part, out);
            }
        }
        Expr::Identity => {}
        stage => out.push(stage),
    }
}

fn assigns_a_field(stage: &Expr) -> bool {
    match stage {
        Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::AlternativeAssign { path, .. } => starts_at_a_field(path),
        _ => false,
    }
}

/// `del(.m)`, not `del(.)` or `del(select(..))`, which can remove the sorted node and shift the
/// list items after it.
fn deletes_a_field(stage: &Expr) -> bool {
    matches!(stage, Expr::Builtin(Builtin::Del(path)) if starts_at_a_field(path))
}

fn starts_at_a_field(path: &Expr) -> bool {
    let mut steps = Vec::new();
    push_steps(path, &mut steps) && matches!(steps.first(), Some(Expr::Field(_)))
}

fn push_steps<'e>(path: &'e Expr, out: &mut Vec<&'e Expr>) -> bool {
    match path {
        Expr::Identity => true,
        Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys => {
            out.push(path);
            true
        }
        Expr::Paren(inner) | Expr::Optional(inner) => push_steps(inner, out),
        Expr::Pipe(parts) => parts.iter().all(|part| push_steps(part, out)),
        _ => false,
    }
}

/// Reorders each mapping `steps` reach from `value`, whose presentation is `tree`, and sets
/// `changed` if one may have moved.
fn walk(
    value: &mut OwnedValue,
    tree: &CommentTree,
    steps: &[&Expr],
    held: Held<'_>,
    changed: &mut bool,
    depth: usize,
) {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return; // patchcov: coverage tolerate-line reason="defensive: OwnedValue nesting is bounded by MAX_VALUE_TREE_DEPTH (#9174)"
    }
    let Some((step, rest)) = steps.split_first() else {
        if let OwnedValue::Object(map) = value {
            *changed |= reorder(map, tree, held);
        }
        return;
    };
    match *step {
        Expr::Field(name) => {
            if let OwnedValue::Object(map) = value {
                if let Some(child) = map.get_mut(name.as_str()) {
                    let held = held.field(name);
                    walk(child, tree.field(name), rest, held, changed, depth + 1);
                }
            }
        }
        Expr::Index { idx, .. } => {
            if let OwnedValue::Array(items) = value {
                let mut items = items.make_vec();
                let back = usize::try_from(idx.unsigned_abs()).unwrap_or(usize::MAX);
                let at = if *idx < 0 {
                    items.len().checked_sub(back)
                } else {
                    Some(back)
                };
                if let Some(at) = at {
                    if let Some(child) = items.get_mut(at) {
                        let held = held.at_index(at);
                        walk(child, tree.at_index(at), rest, held, changed, depth + 1);
                    }
                }
            }
        }
        Expr::Iterate => for_each_child(value, tree, held, |child, sub, held| {
            walk(child, sub, rest, held, changed, depth + 1);
        }),
        // `..` or `...`: the node itself, then the same from each child.
        _ => {
            for_each_child(value, tree, held, |child, sub, held| {
                walk(child, sub, steps, held, changed, depth + 1);
            });
            walk(value, tree, rest, held, changed, depth + 1);
        }
    }
}

fn for_each_child(
    value: &mut OwnedValue,
    tree: &CommentTree,
    held: Held<'_>,
    mut visit: impl FnMut(&mut OwnedValue, &CommentTree, Held<'_>),
) {
    match value {
        OwnedValue::Object(map) => {
            for (key, child) in map.iter_mut() {
                visit(child, tree.field(key), held.field(key));
            }
        }
        OwnedValue::Array(items) => {
            for (i, child) in items.make_vec().iter_mut().enumerate() {
                visit(child, tree.at_index(i), held.at_index(i));
            }
        }
        _ => {}
    }
}

/// Sorts `map` by each key's anchor name where `tree` writes it as an alias, else by its text. yq
/// writes one entry over another where two names are equal; every entry is kept here. A key that
/// was not `held` when the sort ran was appended by a later write, and stays last. A mapping
/// with a repeated key is left in the evaluator's order. `true` if the mapping was re-sorted.
fn reorder(map: &mut ObjectMap, tree: &CommentTree, held: Held<'_>) -> bool {
    if map.has_shadows() || !map.keys().any(|key| tree.key_alias(key).is_some()) {
        return false;
    }
    let copied_merge = map.has_copied_merge();
    let key_notes = map.key_notes().cloned();
    let mut entries = std::mem::take(map).into_occurrences();
    crate::util::sort::sort_slice_by(&mut entries, |a, b| {
        match (held.contains(&a.0), held.contains(&b.0)) {
            (true, true) => {
                let left = tree.key_alias(&a.0).unwrap_or(&a.0);
                left.cmp(tree.key_alias(&b.0).unwrap_or(&b.0))
            }
            // Appended keys keep the order they were written in.
            (left, right) => right.cmp(&left),
        }
    });
    for (key, value) in entries {
        map.push_occurrence(key, value);
    }
    if copied_merge && map.contains_key("<<") {
        map.set_copied_merge(true);
    }
    if let Some(key_notes) = key_notes {
        map.set_key_notes(key_notes);
    }
    true
}
