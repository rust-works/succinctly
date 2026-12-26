//! yq's `sort_keys` orders an alias key (`*a : 1`) by its anchor's name (#9174).
//!
//! The evaluator sorts the text a key resolves to and holds no anchor names; a result's
//! [`CommentTree`] does, so the mappings are put in yq's order here, against the tree that prints
//! them. Keys added by a write after the sort (or deleted after it and written back) stay last.

use std::borrow::Cow;
use std::collections::HashMap;

use succinctly::jq::eval_generic::{AnchorMark, CommentTree};
use succinctly::jq::{Builtin, Expr, MetaSlot, ObjectMap, OwnedValue, MAX_VALUE_TREE_DEPTH};

use super::{
    alias_identity, calls_a_def, condition_has_effect, evaluate_input_quiet, holds_write,
    reads_node_context, values_render_identically, ResultWithComments,
};

const MAX_TARGET_PATHS: usize = 64;
pub(super) type PathResolver<'r> = &'r mut dyn FnMut(&Expr, bool) -> Option<Vec<Vec<OwnedValue>>>;

/// Whether `expr` contains any `sort_keys` call.
pub(crate) fn expr_sorts_keys(expr: &Expr) -> bool {
    succinctly::jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::SortKeys(_)))
}

/// Whether `expr` contains a metadata write other than `explode` or key rename (#2679, #9174).
pub(crate) fn has_non_explode_meta(expr: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(
        expr,
        &mut |sub| matches!(sub, Expr::MetaAssign { slot, .. } if !matches!(slot, MetaSlot::Explode | MetaSlot::KeyName)),
    )
}

#[derive(Clone, PartialEq, Eq)]
enum Step<'a> {
    Field(Cow<'a, str>),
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
    self_del: bool,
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
    alias_groups: &[alias_identity::AliasGroup],
    docs: &mut [ResultWithComments],
    mut resolve_pristine: Option<PathResolver<'_>>,
) {
    let post_doc = (docs.len() == 1).then(|| &docs[0].0);
    let actions = build_plan(expr, input, post_doc, alias_groups, &mut resolve_pristine);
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

enum SortTargets<'a> {
    Static(Vec<Vec<Step<'a>>>),
    Dynamic(&'a Expr, Vec<Vec<Step<'a>>>),
}

type SortSpec<'a> = (SortTargets<'a>, Vec<&'a Expr>, Vec<&'a Expr>);
type AliasLink<'a> = (Vec<Step<'a>>, Vec<Step<'a>>);

fn owned_steps<'a>(path: &[OwnedValue]) -> Option<Vec<Step<'a>>> {
    path.iter()
        .map(|p| match p {
            OwnedValue::String(name) => Some(Step::Field(Cow::Owned(name.as_str().to_owned()))),
            OwnedValue::Int(idx) => Some(Step::Index(*idx)),
            _ => None,
        })
        .collect()
}

fn alias_links(groups: &[alias_identity::AliasGroup]) -> Vec<AliasLink<'_>> {
    fn to_steps(path: &[OwnedValue]) -> Option<Vec<Step<'_>>> {
        path.iter()
            .map(|p| match p {
                OwnedValue::String(name) => Some(Step::Field(Cow::Borrowed(name.as_str()))),
                OwnedValue::Int(idx) => Some(Step::Index(*idx)),
                _ => None,
            })
            .collect()
    }
    let mut links = Vec::new();
    for (anchor, aliases) in groups {
        if let Some(a) = to_steps(anchor) {
            links.extend(
                aliases
                    .iter()
                    .filter_map(|p| Some((to_steps(p)?, a.clone()))),
            );
        }
    }
    links
}

/// Rewrites any strict prefix of `steps` naming an active value alias to its anchor path,
/// repeating for chained aliases. Returns `None` on a cycle.
fn redirect_strict_prefix<'a>(
    steps: &[Step<'a>],
    aliases: &[AliasLink<'a>],
) -> Option<Vec<Step<'a>>> {
    let mut out = steps.to_vec();
    for _ in 0..=aliases.len() {
        let Some((alias, anchor)) = aliases
            .iter()
            .filter(|(a, _)| a.len() < out.len() && out.starts_with(a))
            .max_by_key(|(a, _)| a.len())
        else {
            return Some(out);
        };
        let mut next = Vec::with_capacity(anchor.len() + out.len() - alias.len());
        next.extend_from_slice(anchor);
        next.extend_from_slice(&out[alias.len()..]);
        out = next;
    }
    None
}

fn prune_aliases_after_write(
    raw: &[Step<'_>],
    redirected: &[Step<'_>],
    is_del: bool,
    aliases: &mut Vec<AliasLink<'_>>,
) {
    if is_del && !matches!(raw.last(), Some(Step::Field(_))) {
        aliases.clear();
    } else if !aliases.is_empty() {
        aliases.retain(|(alias, anchor)| {
            [alias, anchor].into_iter().all(|t| {
                !steps_may_hit_target(t, raw, false) && !steps_may_hit_target(t, redirected, false)
            })
        });
    }
}

fn prune_aliases_for_stage(stage: &Expr, aliases: &mut Vec<AliasLink<'_>>) {
    if aliases.is_empty() {
        return;
    }
    let (path, is_del) = match unwrap_parens(stage) {
        Expr::Builtin(Builtin::SortKeys(_)) => return,
        Expr::Assign { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::AlternativeAssign { path, .. } => (path, false),
        Expr::Update { path, filter } if !has_meta(filter, false) => (path, false),
        Expr::Builtin(Builtin::Del(path)) => (path, true),
        _ => {
            aliases.clear();
            return;
        }
    };
    let Some(paths) = target_paths(path) else {
        aliases.clear();
        return;
    };
    for raw in paths {
        let redirected = redirect_strict_prefix(&raw, aliases);
        prune_aliases_after_write(&raw, redirected.as_deref().unwrap_or(&raw), is_del, aliases);
    }
}

fn build_plan<'a>(
    expr: &'a Expr,
    input: Option<&OwnedValue>,
    post_doc: Option<&OwnedValue>,
    alias_groups: &'a [alias_identity::AliasGroup],
    resolve_pristine: &mut Option<PathResolver<'_>>,
) -> Vec<(Vec<Step<'a>>, KeyMods<'a>)> {
    let mut stages = Vec::new();
    push_stages(expr, &mut stages);
    let initial_aliases = alias_links(alias_groups);
    let mut live_before = initial_aliases.clone();
    let mut actions = Vec::new();
    for (idx, stage) in stages.iter().enumerate() {
        let prev_aliases = live_before.clone();
        prune_aliases_for_stage(stage, &mut live_before);
        let Some((spec_targets, pre, post)) = stage_sort_spec(stage) else {
            continue;
        };
        if stages[..idx]
            .iter()
            .chain(&pre)
            .any(|st| has_meta(st, true))
        {
            continue;
        }
        let targets = match spec_targets {
            SortTargets::Static(paths) => paths,
            SortTargets::Dynamic(base, tail) => {
                let has_tail = !matches!(tail.as_slice(), [only] if only.is_empty());
                let no_pre = stages[..idx].is_empty();
                let no_post = pre.is_empty()
                    && post.is_empty()
                    && stages[idx + 1..].iter().copied().all(is_explode);
                let flags = (no_pre, no_post, has_tail);
                let Some(bases) = resolve_dynamic(base, flags, (input, post_doc), resolve_pristine)
                else {
                    continue;
                };
                if has_tail {
                    bases
                        .iter()
                        .flat_map(|b| tail.iter().map(|t| b.iter().chain(t).cloned().collect()))
                        .collect()
                } else {
                    bases
                }
            }
        };
        for raw_target in targets {
            let Some(target) = redirect_strict_prefix(&raw_target, &prev_aliases) else {
                continue;
            };
            let mut mods = KeyMods::default();
            let mut post_live = prev_aliases.clone();
            if !record_stages(&post, &[], false, &mut Vec::new(), &mut mods)
                || (mods.self_del && matches!(target.last(), Some(Step::Index(_))))
                || !record_stages(
                    &stages[idx + 1..],
                    &target,
                    false,
                    &mut post_live,
                    &mut mods,
                )
            {
                continue;
            }
            let mut pre_live = initial_aliases.clone();
            let outer_ok = !mods.may_add
                || (input.is_some()
                    && !mods.bad_del
                    && record_stages(&stages[..idx], &target, true, &mut pre_live, &mut mods));
            if outer_ok && record_stages(&pre, &[], true, &mut Vec::new(), &mut mods) {
                actions.push((target, mods));
            }
        }
    }
    actions
}

fn is_explode(stage: &Expr) -> bool {
    matches!(
        unwrap_parens(stage),
        Expr::MetaAssign {
            slot: MetaSlot::Explode,
            ..
        }
    )
}

#[cold]
#[inline(never)]
fn resolve_dynamic<'a>(
    base: &Expr,
    (no_pre, no_post, has_tail): (bool, bool, bool),
    (input, post_doc): (Option<&OwnedValue>, Option<&OwnedValue>),
    resolve_pristine: &mut Option<PathResolver<'_>>,
) -> Option<Vec<Vec<Step<'a>>>> {
    if no_pre {
        if let Some(resolver) = resolve_pristine.as_mut() {
            return resolver(base, has_tail)
                .map(|raw| raw.iter().filter_map(|p| owned_steps(p)).collect());
        }
        return input
            .filter(|_| !owned_inexact(base))
            .and_then(|doc| resolve_paths_on_owned(base, doc, has_tail));
    }
    (no_post && !owned_inexact(base) && !reads_key_order(base))
        .then(|| post_doc.and_then(|doc| resolve_paths_on_owned(base, doc, has_tail)))
        .flatten()
}

fn owned_inexact(expr: &Expr) -> bool {
    reads_node_context(expr)
        || succinctly::jq::walk::contains_builtin(expr, |b| {
            matches!(b, Builtin::Kind | Builtin::Type | Builtin::InputFilename)
        })
}

fn reads_key_order(expr: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(expr, &mut |sub| {
        let Expr::Builtin(Builtin::Select(cond)) = sub else {
            return false;
        };
        succinctly::jq::walk::any_subexpr(cond, &mut |e| match e {
            Expr::Iterate
            | Expr::RecursiveDescent
            | Expr::RecursiveDescentWithKeys
            | Expr::Format(_)
            | Expr::StringInterpolation(_) => true,
            Expr::Builtin(b) => matches!(
                b,
                Builtin::Keys
                    | Builtin::KeysUnsorted
                    | Builtin::ToEntries
                    | Builtin::WithEntries(_)
                    | Builtin::ToJson
                    | Builtin::ToString
                    | Builtin::TextCodec(_)
                    | Builtin::ToJsonStream
                    | Builtin::ToStream
                    | Builtin::Map(_)
                    | Builtin::MapValues(_)
                    | Builtin::Values
                    | Builtin::Join(_)
                    | Builtin::Flatten
                    | Builtin::FlattenDepth(_)
                    | Builtin::Add
                    | Builtin::Reverse
                    | Builtin::FormatNamed(_)
                    | Builtin::First
                    | Builtin::Last
                    | Builtin::Nth(_)
                    | Builtin::Recurse
                    | Builtin::RecurseF(_)
                    | Builtin::RecurseCond(..)
                    | Builtin::Walk(_)
            ),
            _ => false,
        })
    })
}

fn parse_targets(path: &Expr) -> Option<SortTargets<'_>> {
    target_paths(path)
        .map(SortTargets::Static)
        .or_else(|| is_dynamic_target(path).then(|| SortTargets::Dynamic(path, vec![Vec::new()])))
}

fn stage_sort_spec(stage: &Expr) -> Option<SortSpec<'_>> {
    match unwrap_parens(stage) {
        Expr::Builtin(Builtin::SortKeys(Some(path))) => {
            Some((parse_targets(path)?, Vec::new(), Vec::new()))
        }
        Expr::Update { path, filter } => {
            let base = parse_targets(path)?;
            if let Some((SortTargets::Static(inner), pre, post)) = stage_sort_spec(filter) {
                if pre.is_empty() && post.is_empty() {
                    let combined = match base {
                        SortTargets::Static(bases) => {
                            let mut out = Vec::new();
                            for b in &bases {
                                for tail in &inner {
                                    if out.len() >= MAX_TARGET_PATHS {
                                        return None;
                                    }
                                    out.push(b.iter().chain(tail).cloned().collect());
                                }
                            }
                            SortTargets::Static(out)
                        }
                        SortTargets::Dynamic(base, _) => SortTargets::Dynamic(base, inner),
                    };
                    return Some((combined, Vec::new(), Vec::new()));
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
            Some((base, body, post))
        }
        _ => None,
    }
}

fn is_pure_expr(expr: &Expr) -> bool {
    !holds_write(expr)
        && !condition_has_effect(expr)
        && !calls_a_def(expr)
        && !succinctly::jq::walk::any_subexpr(expr, &mut |sub| {
            matches!(
                sub,
                Expr::Var(_)
                    | Expr::TrackedVar(_)
                    | Expr::Error(_)
                    | Expr::DefCall { .. }
                    | Expr::Builtin(Builtin::EvalExpr(..) | Builtin::Load(..))
            )
        })
}

fn is_dynamic_target(path: &Expr) -> bool {
    fn walk(expr: &Expr, dyn_seen: &mut bool) -> bool {
        match expr {
            Expr::Identity
            | Expr::Field(_)
            | Expr::Index { .. }
            | Expr::Iterate
            | Expr::RecursiveDescent
            | Expr::RecursiveDescentWithKeys => true,
            Expr::Paren(e) | Expr::Optional(e) => walk(e, dyn_seen),
            Expr::Pipe(ps) => ps.iter().all(|p| walk(p, dyn_seen)),
            Expr::Comma(is) => !is.is_empty() && is.iter().all(|i| walk(i, dyn_seen)),
            Expr::Alternative(l, r) => {
                *dyn_seen = true;
                walk(l, dyn_seen) && walk(r, dyn_seen)
            }
            Expr::Builtin(Builtin::Select(c)) => {
                *dyn_seen = true;
                is_pure_expr(c)
            }
            _ => false,
        }
    }
    let mut dyn_seen = false;
    walk(path, &mut dyn_seen) && dyn_seen
}

fn is_self_del(path: &Expr) -> bool {
    match unwrap_parens(path) {
        Expr::Identity => true,
        Expr::Builtin(Builtin::Select(cond)) => is_pure_expr(cond),
        Expr::Pipe(parts) => !parts.is_empty() && parts.iter().all(is_self_del),
        _ => false,
    }
}

#[cold]
#[inline(never)]
fn resolve_paths_on_owned<'a>(
    path: &Expr,
    doc: &OwnedValue,
    has_tail: bool,
) -> Option<Vec<Vec<Step<'a>>>> {
    let raw = evaluate_input_quiet(doc, &Expr::Builtin(Builtin::Path(Box::new(path.clone()))))?;
    let mut out = Vec::new();
    for item in raw {
        let OwnedValue::Array(parts) = item else {
            return None; // patchcov: coverage tolerate-line reason="defensive: path() always emits Arrays (#9174)"
        };
        if let Some(steps) = owned_path_to_mapping_steps(doc, &parts, has_tail) {
            out.push(steps);
        }
    }
    Some(out)
}

fn owned_path_to_mapping_steps<'a>(
    mut cur: &OwnedValue,
    parts: &[OwnedValue],
    has_tail: bool,
) -> Option<Vec<Step<'a>>> {
    let mut steps = Vec::with_capacity(parts.len());
    for part in parts {
        match (cur, part) {
            (OwnedValue::Object(map), OwnedValue::String(s)) => {
                cur = map.get(s.as_str())?;
                steps.push(Step::Field(Cow::Owned(s.as_str().to_owned())));
            }
            (OwnedValue::Object(map), OwnedValue::Int(i)) => {
                let key = i.to_string();
                cur = map.get(key.as_str())?;
                steps.push(Step::Field(Cow::Owned(key)));
            }
            (OwnedValue::Array(items), _) => {
                let idx = part.as_i64()?;
                cur = items.get(usize::try_from(idx).ok()?)?;
                steps.push(Step::Index(idx));
            }
            _ => return None,
        }
    }
    (matches!(cur, OwnedValue::Object(_)) || (has_tail && matches!(cur, OwnedValue::Array(_))))
        .then_some(steps)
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
    for (t_step, w_step) in target.iter().zip(steps) {
        let alias = match (t_step, w_step) {
            (Step::Field(a), Step::Field(b)) => a == b,
            (Step::Index(a), Step::Index(b)) => a == b || *a < 0 || *b < 0,
            (Step::Field(_), Step::Index(_)) | (Step::Index(_), Step::Field(_)) => false,
            _ => true,
        };
        if !alias {
            return false;
        }
        if matches!(t_step, Step::Descent) || matches!(w_step, Step::Descent) {
            return true;
        }
    }
    steps.len() <= target.len()
}

fn record_stages<'a>(
    stages: &[&'a Expr],
    target: &[Step<'a>],
    before: bool,
    aliases: &mut Vec<AliasLink<'a>>,
    mods: &mut KeyMods<'a>,
) -> bool {
    let target_static = is_static(target);
    let is_lit = |expr| matches!(unwrap_parens(expr), Expr::Literal(_));
    for &stage in stages {
        if !before && mods.exploded && expr_sorts_keys(stage) {
            return false;
        }
        let (path, is_del, is_update, scalar_write) = match unwrap_parens(stage) {
            Expr::Identity => continue,
            Expr::Pipe(ps)
                if ps
                    .iter()
                    .all(|p| record_stages(&[p], target, before, aliases, mods)) =>
            {
                continue;
            }
            Expr::MetaAssign { slot, .. } if *slot == MetaSlot::Explode && !before => {
                mods.exploded = true;
                aliases.clear();
                continue;
            }
            Expr::Builtin(Builtin::SortKeys(Some(p))) => {
                let Some(ps) = target_paths(p) else {
                    return false;
                };
                if !before
                    && (mods.may_add || !mods.post_del.is_empty() || mods.bad_del)
                    && (target.is_empty()
                        || ps.iter().any(|s| {
                            redirect_strict_prefix(s, aliases)
                                .is_none_or(|r| steps_may_hit_target(target, &r, false))
                        }))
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
                (path, false, false, is_lit(value))
            }
            Expr::Update { path, filter } if !has_meta(filter, false) => {
                (path, false, true, is_lit(filter))
            }
            Expr::Builtin(Builtin::Del(path))
                if !before && target.is_empty() && is_self_del(path) =>
            {
                mods.bad_del = true;
                mods.self_del = true;
                aliases.clear();
                continue;
            }
            Expr::Builtin(Builtin::Del(path)) => (path, true, false, false),
            _ => return false,
        };
        let Some(paths) = target_paths(path) else {
            return false;
        };
        if paths.is_empty()
            || !paths
                .iter()
                .all(|st| matches!(st.first(), Some(Step::Field(_) | Step::Index(_))))
        {
            return false;
        }
        for raw_steps in paths {
            let Some(steps) = redirect_strict_prefix(&raw_steps, aliases) else {
                return false;
            };
            let steps_static = is_static(&steps);
            if (before && (!target_static || !steps_static))
                || (is_del && !matches!(steps.last(), Some(Step::Field(_))))
                || steps_may_hit_target(target, &steps, scalar_write)
                || (is_update
                    && !scalar_write
                    && aliases
                        .iter()
                        .any(|(a, _)| steps_may_hit_target(a, &steps, false)))
            {
                return false;
            }
            prune_aliases_after_write(&raw_steps, &steps, is_del, aliases);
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
                if let Step::Field(Cow::Borrowed(key)) = &steps[target.len()] {
                    if before {
                        mods.pre.push((*key, !is_del));
                    } else {
                        mods.post_del.push(*key);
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
            target.push(step.clone());
        }
        true
    };
    match path {
        Expr::Identity => true,
        Expr::Field(name) => push_all(out, Step::Field(Cow::Borrowed(name.as_str()))),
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
    let Some((step, rest)) = steps.split_first() else {
        if let OwnedValue::Object(map) = value {
            *changed |= reorder(map, tree, held);
        }
        return;
    };
    match step {
        Step::Field(name) => {
            let name: &str = name;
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

#[cfg(test)]
mod tests {
    use super::*;
    use succinctly::jq::{parse_with_mode, ParserMode};

    #[test]
    fn redirect_bails_on_cycle_and_skips_non_static_alias_paths_9174() {
        let s = OwnedValue::string;
        let groups = vec![
            (vec![s("b")], vec![vec![s("a")]]),
            (vec![s("a")], vec![vec![s("b")]]),
            (vec![OwnedValue::Null], vec![vec![s("c")]]),
        ];
        for f in [
            "sort_keys(.a.x)",
            "sort_keys(.e) | .a.x.z = 1",
            "sort_keys(.e) | .e.z = 1 | sort_keys(.a.x)",
            "sort_keys(.missing // .e)",
            ".d = 1 | sort_keys(.e | select(.m == 1)) | .e.z = 1",
            "sort_keys(.e | select(.m == $x))",
            "sort_keys(keys | select(true))",
        ] {
            let expr = parse_with_mode(f, ParserMode::Yq).unwrap();
            assert!(
                build_plan(&expr, None, None, &groups, &mut None).is_empty(),
                "{f}"
            );
        }
        let mut live = alias_links(&groups);
        let dyn_w = parse_with_mode("(.b | select(true)) = 1", ParserMode::Yq).unwrap();
        prune_aliases_for_stage(&dyn_w, &mut live);
        assert!(live.is_empty());
        assert!(owned_steps(&[OwnedValue::Null]).is_none());
        let mut map = ObjectMap::default();
        map.insert("1".to_owned(), OwnedValue::Object(ObjectMap::default()));
        let obj = OwnedValue::Object(map);
        fn step_of(v: &OwnedValue, p: &[OwnedValue]) -> Option<usize> {
            owned_path_to_mapping_steps(v, p, false).map(|s| s.len())
        }
        assert_eq!(step_of(&OwnedValue::Int(1), &[s("a")]), None);
        assert_eq!(step_of(&obj, &[OwnedValue::Null]), None);
        assert_eq!(step_of(&obj, &[OwnedValue::Int(1)]), Some(1));
    }
}
