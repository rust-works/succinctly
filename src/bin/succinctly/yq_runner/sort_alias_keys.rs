//! yq's `sort_keys` orders an alias key (`*a : 1`) by its anchor's name (#9174).
//!
//! The evaluator sorts the text a key resolves to and holds no anchor names; a result's
//! [`CommentTree`] does, so the mappings are put in yq's order here, against the tree that prints
//! them. Keys added by a write after the sort (or deleted after it and written back) stay last.

use std::collections::HashMap;

use succinctly::jq::eval_generic::{AnchorMark, CommentTree};
use succinctly::jq::{Builtin, Expr, MetaSlot, ObjectMap, OwnedValue, MAX_VALUE_TREE_DEPTH};

use super::{values_render_identically, ResultWithComments};

const MAX_TARGET_PATHS: usize = 64;

/// Whether `expr` contains any `sort_keys` call.
pub(crate) fn expr_sorts_keys(expr: &Expr) -> bool {
    succinctly::jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::SortKeys(_)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step<'a> {
    Field(&'a str),
    Index(i64),
    Iterate,
    Descent,
}

#[derive(Default)]
struct KeyMods<'a> {
    pre: Vec<(&'a str, bool)>,
    post_del: Vec<&'a str>,
    may_add: bool,
    bad_del: bool,
    exploded: bool,
}

/// The keys a sorted mapping held when it was sorted.
#[derive(Clone, Copy)]
enum Held<'a> {
    /// Every key it has now: nothing ran after the sort.
    All,
    /// The keys of this node of the input document, if it has one.
    Input(Option<&'a OwnedValue>, &'a KeyMods<'a>),
}

impl Held<'_> {
    fn field(self, name: &str) -> Self {
        match self {
            Self::All => Self::All,
            Self::Input(node, mods) => {
                Self::Input(node.and_then(|node| node.as_object()?.get(name)), mods)
            }
        }
    }

    fn at_index(self, at: usize) -> Self {
        match self {
            Self::All => Self::All,
            Self::Input(node, mods) => {
                Self::Input(node.and_then(|node| node.as_array()?.get(at)), mods)
            }
        }
    }

    fn contains(self, key: &str) -> bool {
        let Self::Input(node, mods) = self else {
            return true;
        };
        if mods.post_del.contains(&key) {
            return false;
        }
        let mut present = node
            .and_then(OwnedValue::as_object)
            .is_some_and(|map| map.contains_key(key));
        for &(pre_key, added) in &mods.pre {
            if pre_key == key {
                present = added;
            }
        }
        present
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
    let actions = build_plan(expr, input);
    for (value, tree) in docs.iter_mut() {
        let mut changed = false;
        for (steps, mods) in &actions {
            let held = if mods.may_add {
                Held::Input(input, mods)
            } else {
                Held::All
            };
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

type SortSpec<'a> = (Vec<Vec<Step<'a>>>, Vec<&'a Expr>, Vec<&'a Expr>);

fn build_plan<'a>(expr: &'a Expr, input: Option<&OwnedValue>) -> Vec<(Vec<Step<'a>>, KeyMods<'a>)> {
    let mut stages = Vec::new();
    push_stages(expr, &mut stages);
    let mut actions = Vec::new();
    for (idx, stage) in stages.iter().enumerate() {
        let Some((targets, pre, post)) = stage_sort_spec(stage) else {
            continue;
        };
        if stages[..idx]
            .iter()
            .chain(&pre)
            .any(|st| has_meta(st, true))
        {
            continue;
        }
        for target in targets {
            let mut mods = KeyMods::default();
            if !record_stages(&post, &[], false, &mut mods)
                || !record_stages(&stages[idx + 1..], &target, false, &mut mods)
            {
                continue;
            }
            let outer_ok = !mods.may_add
                || (input.is_some()
                    && !mods.bad_del
                    && record_stages(&stages[..idx], &target, true, &mut mods));
            if outer_ok && record_stages(&pre, &[], true, &mut mods) {
                actions.push((target, mods));
            }
        }
    }
    actions
}

fn stage_sort_spec(stage: &Expr) -> Option<SortSpec<'_>> {
    match unwrap_parens(stage) {
        Expr::Builtin(Builtin::SortKeys(Some(path))) => {
            Some((target_paths(path)?, Vec::new(), Vec::new()))
        }
        Expr::Update { path, filter } => {
            let bases = target_paths(path)?;
            if let Some((inner, pre, post)) = stage_sort_spec(filter) {
                if pre.is_empty() && post.is_empty() {
                    let mut out = Vec::new();
                    for base in &bases {
                        for tail in &inner {
                            if out.len() >= MAX_TARGET_PATHS {
                                return None;
                            }
                            out.push(base.iter().chain(tail).copied().collect());
                        }
                    }
                    return Some((out, Vec::new(), Vec::new()));
                }
            }
            let mut body = Vec::new();
            push_stages(filter, &mut body);
            let at = body.iter().rposition(|part| {
                matches!(
                    unwrap_parens(part),
                    Expr::Builtin(Builtin::SortKeys(Some(arg)))
                        if matches!(unwrap_parens(arg), Expr::Identity)
                )
            })?;
            let post = body.split_off(at + 1);
            body.pop();
            Some((bases, body, post))
        }
        _ => None,
    }
}

fn unwrap_parens(mut expr: &Expr) -> &Expr {
    while let Expr::Paren(inner) = expr {
        expr = inner;
    }
    expr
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

fn is_static(steps: &[Step<'_>]) -> bool {
    steps
        .iter()
        .all(|st| matches!(st, Step::Field(_) | Step::Index(0..)))
}

/// Whether a write/delete at `steps` may overwrite or delete a mapping reached by `target` (or an
/// ancestor of one). A literal scalar write under root `..` (`sort_keys(..) | .d = 1`) cannot
/// overwrite a mapping with an unsorted alias-key mapping.
fn steps_may_hit_target(target: &[Step<'_>], steps: &[Step<'_>], scalar_write: bool) -> bool {
    if target.is_empty() || (target == [Step::Descent] && scalar_write) {
        return false;
    }
    for (&t_step, &w_step) in target.iter().zip(steps) {
        let alias = match (t_step, w_step) {
            (Step::Field(a), Step::Field(b)) => a == b,
            (Step::Index(a), Step::Index(b)) => a == b || a < 0 || b < 0,
            (Step::Field(_), Step::Index(_)) | (Step::Index(_), Step::Field(_)) => false,
            _ => true,
        };
        if !alias {
            return false;
        }
        if t_step == Step::Descent || w_step == Step::Descent {
            return true;
        }
    }
    steps.len() <= target.len()
}

fn record_stages<'a>(
    stages: &[&'a Expr],
    target: &[Step<'a>],
    before: bool,
    mods: &mut KeyMods<'a>,
) -> bool {
    let target_static = is_static(target);
    let is_lit = |expr| matches!(unwrap_parens(expr), Expr::Literal(_));
    for &stage in stages {
        if !before && mods.exploded && expr_sorts_keys(stage) {
            return false;
        }
        let (path, is_del, scalar_write) = match unwrap_parens(stage) {
            Expr::Identity => continue,
            Expr::Pipe(ps) if ps.iter().all(|p| record_stages(&[p], target, before, mods)) => {
                continue;
            }
            Expr::MetaAssign { slot, .. } if *slot == MetaSlot::Explode && !before => {
                mods.exploded = true;
                continue;
            }
            Expr::Builtin(Builtin::SortKeys(Some(p))) => {
                let Some(ps) = target_paths(p) else {
                    return false;
                };
                if !before
                    && (mods.may_add || !mods.post_del.is_empty() || mods.bad_del)
                    && (target.is_empty()
                        || ps.iter().any(|s| steps_may_hit_target(target, s, false)))
                {
                    return false;
                }
                continue;
            }
            Expr::Assign { path, value }
            | Expr::CompoundAssign { path, value, .. }
            | Expr::AlternativeAssign { path, value }
                if !has_meta(value, false) =>
            {
                (path, false, is_lit(value))
            }
            Expr::Update { path, filter } if !has_meta(filter, false) => {
                (path, false, is_lit(filter))
            }
            Expr::Builtin(Builtin::Del(path)) => (path, true, false),
            _ => return false,
        };
        let Some(paths) = target_paths(path) else {
            return false;
        };
        if paths.is_empty()
            || !paths
                .iter()
                .all(|st| matches!(st.first(), Some(Step::Field(_))))
        {
            return false;
        }
        for steps in paths {
            let steps_static = is_static(&steps);
            if (before && (!target_static || !steps_static))
                || (is_del && !matches!(steps.last(), Some(Step::Field(_))))
                || steps_may_hit_target(target, &steps, scalar_write)
            {
                return false;
            }
            if !is_del && !before {
                mods.may_add = true;
                continue;
            }
            let len_ok = if is_del {
                steps.len() == target.len() + 1
            } else {
                steps.len() > target.len()
            };
            if target_static && steps_static && steps.starts_with(target) && len_ok {
                if let Step::Field(key) = steps[target.len()] {
                    if before {
                        mods.pre.push((key, !is_del));
                    } else {
                        mods.post_del.push(key);
                    }
                }
            } else if is_del && !before && (!target_static || !steps_static) {
                mods.bad_del = true;
            }
        }
    }
    true
}

fn has_meta(expr: &Expr, only_explode: bool) -> bool {
    succinctly::jq::walk::any_subexpr(expr, &mut |sub| {
        matches!(sub, Expr::MetaAssign { slot, .. } if *slot == MetaSlot::Explode)
            || (!only_explode
                && matches!(
                    sub,
                    Expr::Builtin(Builtin::Del(_) | Builtin::DelPaths(_) | Builtin::Empty)
                ))
    })
}

fn target_paths(path: &Expr) -> Option<Vec<Vec<Step<'_>>>> {
    let mut paths = vec![Vec::new()];
    push_target_paths(path, &mut paths).then_some(paths)
}

fn push_target_paths<'e>(path: &'e Expr, out: &mut Vec<Vec<Step<'e>>>) -> bool {
    let push_all = |out: &mut Vec<Vec<Step<'e>>>, step: Step<'e>| {
        for target in out {
            target.push(step);
        }
        true
    };
    match path {
        Expr::Identity => true,
        Expr::Field(name) => push_all(out, Step::Field(name.as_str())),
        Expr::Index { idx, .. } => push_all(out, Step::Index(*idx)),
        Expr::Iterate => push_all(out, Step::Iterate),
        Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys => push_all(out, Step::Descent),
        Expr::Paren(inner) | Expr::Optional(inner) => push_target_paths(inner, out),
        Expr::Pipe(parts) => parts.iter().all(|part| push_target_paths(part, out)),
        Expr::Comma(items) if !items.is_empty() => {
            let bases = std::mem::take(out);
            for item in items {
                let mut branch = bases.clone();
                if !push_target_paths(item, &mut branch)
                    || out.len().saturating_add(branch.len()) > MAX_TARGET_PATHS
                {
                    return false;
                }
                out.extend(branch);
            }
            true
        }
        _ => false,
    }
}

/// Reorders each mapping `steps` reach from `value`, whose presentation is `tree`, and sets
/// `changed` if one may have moved.
fn walk(
    value: &mut OwnedValue,
    tree: &CommentTree,
    steps: &[Step<'_>],
    held: Held<'_>,
    changed: &mut bool,
    depth: usize,
) {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return; // patchcov: coverage tolerate-line reason="defensive: OwnedValue nesting is bounded by MAX_VALUE_TREE_DEPTH (#9174)"
    }
    let Some((&step, rest)) = steps.split_first() else {
        if let OwnedValue::Object(map) = value {
            *changed |= reorder(map, tree, held);
        }
        return;
    };
    match step {
        Step::Field(name) => {
            if let OwnedValue::Object(map) = value {
                if let Some(child) = map.get_mut(name) {
                    let held = held.field(name);
                    walk(child, tree.field(name), rest, held, changed, depth + 1);
                }
            }
        }
        Step::Index(idx) => {
            if let OwnedValue::Array(items) = value {
                let mut items = items.make_vec();
                let back = usize::try_from(idx.unsigned_abs()).unwrap_or(usize::MAX);
                let at = if idx < 0 {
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
        Step::Iterate => for_each_child(value, tree, held, |child, sub, held| {
            walk(child, sub, rest, held, changed, depth + 1);
        }),
        // `..` or `...`: each child, then the node itself.
        Step::Descent => {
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
