//! Carrying alias marks through assignments, compound writes and self-deleting updates.

use super::*;

/// Whether `expr` is *static navigation* — a chain of `Expr::Field`/
/// `Expr::Index` steps through `Expr::Paren`/`Expr::Optional`, e.g. `.b`,
/// `.a.b`, `.b?`, `(.b)` — and if so, the [`TreeStep`] path it names.
///
/// `.["b"]` needs no case of its own: the parser already folds a
/// constant-string index to [`Expr::Field`] (see that variant's own doc
/// comment), so it reaches the `Expr::Field` arm below like `.b` would.
/// A negative [`Expr::Index`] is deliberately excluded (`None`) — resolving
/// `.[-1]` needs the target array's length, which a purely syntactic path
/// can't supply, and this function only ever runs against a path/value pair
/// that must be statically knowable from the AST alone.
///
/// No `Expr::Identity` arm: the root node can never itself carry an
/// `Aliases` mark that survives to the emitter (a root `*name` result is
/// always resolved to its value — see `output_value`'s own note on why),
/// so treating bare `.` as an empty static path would only complicate this
/// function's callers for a case whose answer is always "no mark" anyway.
///
/// Used by [`propagate_assign_alias_marks`] (#2497) to recognise both an
/// assignment's `path` and its `value` operand as "just navigation", the
/// narrow class where copying a mark from one path to another is safe: an
/// arithmetic or other computed `value` (`.c = (.b + 1)`) returns `None`
/// here, so the pass leaves that assignment's target un-aliased — refusing
/// real yq's own data-loss bug on that shape rather than reproducing it
/// (rule 4(b), see the entry this issue adds to
/// `docs/compliance/yq/limitations.md`).
pub(super) fn static_nav_steps(expr: &Expr) -> Option<Vec<TreeStep<'_>>> {
    static_nav_steps_in(expr, None)
}

/// [`static_nav_steps`], with a spelled integer key (`.m[0x1]`, `.s[01]`, #7999) resolved against
/// `doc`, the document the navigation reads: the key of its text where it indexes a mapping, the
/// slot of its value anywhere else. With no document it is the slot, the integer index the parser
/// folded such a key to before #7999, so a navigation through one is static as it always was.
pub(super) fn static_nav_steps_in<'e>(
    expr: &'e Expr,
    doc: Option<&OwnedValue>,
) -> Option<Vec<TreeStep<'e>>> {
    let mut steps = Vec::new();
    push_static_nav_steps(expr, doc, &mut steps).then_some(steps)
}

/// The body of [`static_nav_steps_in`]: `expr`'s steps pushed onto `out`, which holds the steps
/// before it (what a spelled key is resolved under); `false` for anything else.
pub(super) fn push_static_nav_steps<'e>(
    expr: &'e Expr,
    doc: Option<&OwnedValue>,
    out: &mut Vec<TreeStep<'e>>,
) -> bool {
    match expr {
        Expr::Field(name) => {
            out.push(TreeStep::Key(name.as_str()));
            true
        }
        Expr::Index { idx, .. } if *idx >= 0 => {
            out.push(TreeStep::Index(*idx as usize));
            true
        }
        // #2126: a `del()` argument keeps `.["b"]` as a bracket on its target; the same
        // navigation as `.b`.
        Expr::IndexExpr { target, .. } => {
            // `.["b"]` is a bracket on the root node (`Identity`), which has no steps of its
            // own: the bare-root case this function otherwise declines.
            if !matches!(**target, Expr::Identity) && !push_static_nav_steps(target, doc, out) {
                return false;
            }
            if let Some((_, name)) = expr.literal_bracket_key() {
                // patchcov: coverage tolerate reason="unreachable from the CLI: the parser keeps `.["b"]` as a bracket on a navigable target only inside a `del()` argument (#2126), and no caller of `static_nav_steps` is handed one (a `(A + B)["k"]` target is refused above); kept so the two spellings of a field stay one step"
                out.push(TreeStep::Key(name));
                return true;
                // patchcov: coverage end
            }
            let Some((_, idx, text)) = expr.spelled_int_bracket() else {
                return false;
            };
            let on_mapping = doc
                .and_then(|doc| owned_value_at(doc, &meta_path_of(out)))
                .is_some_and(|node| matches!(node, OwnedValue::Object(_)));
            match (on_mapping, usize::try_from(idx)) {
                (true, _) => out.push(TreeStep::Key(text)),
                (false, Ok(idx)) => out.push(TreeStep::Index(idx)),
                // A negative slot is declined, as `.[-1]` is.
                (false, Err(_)) => return false,
            }
            true
        }
        Expr::Paren(inner) | Expr::Optional(inner) => push_static_nav_steps(inner, doc, out),
        Expr::Pipe(stages) => stages
            .iter()
            .all(|stage| push_static_nav_steps(stage, doc, out)),
        _ => false,
    }
}

/// Extract `expr`'s `(path, value)` pairs when its shape is a plain
/// [`Expr::Assign`] (`=`), or a [`Expr::Pipe`] containing one or more such
/// assigns applied in order (`.c = .b | .d = .c`), unwrapping
/// `Expr::Paren`/`Expr::Optional` around the whole expression or any one
/// stage.
///
/// A `Pipe` stage that is not itself a plain `=` (`Identity`, `select`,
/// `del`, `debug`, `|=`, a compound assign, ...) is skipped rather than
/// aborting the whole scan — [`propagate_assign_alias_marks`] is only ever
/// called once [`is_alias_sensitive_assign`] has already vetted `expr`'s
/// *overall* shape as path-preserving, so a pass-through stage sitting
/// between two `=` stages (`del(.z) | .c = .b`, `.c = .b | select(true)`,
/// `. | .c = .b`) is already known not to disturb any path this scan
/// cares about; only the stages this function doesn't know how to reason
/// about (a filter applied to the existing value, rather than a value
/// expression to copy) are left out. `.a |= .b`, `.a += .b`, etc. always
/// fall into that skipped category and are left for
/// `enforce_anchor_soundness` alone to settle (#2497's own scope note
/// excludes `|=`).
///
/// Returns `None` only when the *top-level* shape isn't one of
/// `Assign`/`Paren`/`Optional`/`Pipe` at all — a lone `select(...)` or
/// `del(...)` with no `=` anywhere reaches here only via a `Pipe`, since a
/// bare non-assign expression never satisfies `is_alias_sensitive_assign`'s
/// own `contains_assign` check on its own.
fn collect_assign_chain(expr: &Expr) -> Option<Vec<(&Expr, &Expr)>> {
    match expr {
        Expr::Assign { path, value } => Some(vec![(path.as_ref(), value.as_ref())]),
        Expr::Paren(inner) | Expr::Optional(inner) => collect_assign_chain(inner),
        Expr::Pipe(stages) => {
            let mut pairs = Vec::new();
            for stage in stages {
                if let Some(stage_pairs) = collect_assign_chain(stage) {
                    pairs.extend(stage_pairs);
                }
            }
            Some(pairs)
        }
        _ => None,
    }
}

/// One stage of a pipe inspected by [`propagate_assign_alias_marks`] (#8834).
enum AliasMarkStage<'e> {
    Assign(&'e Expr, &'e Expr),
    /// `+=` or `-=` (the two compound assignments that can place an existing node into a target,
    /// #5249).
    CompoundAssign(&'e AssignOp, &'e Expr, &'e Expr),
    Del(Vec<Vec<PathStep>>),
    /// A `del` / `delpaths` whose paths are not static (may renumber unknown arrays).
    UnknownDel,
    /// Any other non-passthrough stage (`|=`, `*=`, `//=`, `setpath`, ...).
    Other,
}

/// Extract the full sequence of `Assign`, `CompoundAssign` (`+=`/`-=`), `Del`/`DelPaths`, and
/// opaque stages in `expr` (#8834, #5249), mirroring [`collect_assign_chain`]'s top-level shape
/// rules while keeping `del`/`delpaths` stages in place so assignment coordinates can be rebased
/// past array deletions.
fn collect_alias_mark_stages(expr: &Expr) -> Option<Vec<AliasMarkStage<'_>>> {
    match expr {
        Expr::Assign { path, value } => {
            Some(vec![AliasMarkStage::Assign(path.as_ref(), value.as_ref())])
        }
        Expr::CompoundAssign {
            op: op @ (AssignOp::Add | AssignOp::Sub),
            path,
            value,
        } => Some(vec![AliasMarkStage::CompoundAssign(
            op,
            path.as_ref(),
            value.as_ref(),
        )]),
        Expr::Builtin(Builtin::Del(inner)) => {
            let has_slice = jq::walk::any_subexpr(inner, &mut |e| {
                matches!(e, Expr::Slice { .. } | Expr::SliceExpr { .. })
            });
            Some(vec![if has_slice {
                AliasMarkStage::UnknownDel
            } else {
                match static_del_paths(inner) {
                    Some(paths) => AliasMarkStage::Del(paths),
                    None => AliasMarkStage::UnknownDel,
                }
            }])
        }
        Expr::Update { path, filter } if is_self_deleting_update_filter(filter) => {
            if !is_non_root_update_del_path(path) {
                return Some(Vec::new());
            }
            let has_slice = jq::walk::any_subexpr(path, &mut |e| {
                matches!(e, Expr::Slice { .. } | Expr::SliceExpr { .. })
            });
            Some(vec![if has_slice {
                AliasMarkStage::UnknownDel
            } else {
                match static_del_paths(path) {
                    Some(paths) => AliasMarkStage::Del(paths),
                    None => AliasMarkStage::UnknownDel,
                }
            }])
        }
        Expr::Builtin(Builtin::DelPaths(paths)) => {
            let Expr::Array(inner) = paths.as_ref() else {
                return Some(vec![AliasMarkStage::UnknownDel]);
            };
            let mut out = Vec::new();
            for item in array_literal_items(inner) {
                let mut steps = Vec::new();
                if !literal_path_steps(item, &mut steps) || steps.is_empty() {
                    return Some(vec![AliasMarkStage::UnknownDel]);
                }
                out.push(AliasMarkStage::Del(vec![steps]));
            }
            Some(out)
        }
        Expr::Identity
        | Expr::Builtin(
            Builtin::Select(_) | Builtin::Empty | Builtin::Debug | Builtin::DebugMsg(_),
        ) => Some(Vec::new()),
        Expr::Paren(inner) | Expr::Optional(inner) => collect_alias_mark_stages(inner),
        Expr::Pipe(stages) => {
            let mut out = Vec::new();
            for stage in stages {
                match collect_alias_mark_stages(stage) {
                    Some(stage_items) => out.extend(stage_items),
                    None => out.push(AliasMarkStage::Other),
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// What one `del` / `delpaths` stage did to array coordinates in [`propagate_assign_alias_marks`].
enum DelStageEffect {
    Known(Vec<StageRemovals>),
    /// An unresolvable `del` on one array (`Some(array)`) or any array (`None`).
    Unknown(Option<Vec<PathStep>>),
}

fn shift_through_del_effect(path: &[PathStep], effect: &DelStageEffect, backward: bool) -> Shifted {
    match effect {
        DelStageEffect::Known(removals) => shift_through_stage(path, removals, backward),
        DelStageEffect::Unknown(Some(array)) => {
            if path.len() > array.len()
                && path[..array.len()] == **array
                && matches!(path[array.len()], PathStep::Index(_))
            {
                Shifted::Unknown
            } else {
                Shifted::Path(path.to_vec())
            }
        }
        DelStageEffect::Unknown(None) => {
            if path.iter().any(|step| matches!(step, PathStep::Index(_))) {
                Shifted::Unknown
            } else {
                Shifted::Path(path.to_vec())
            }
        }
    }
}

enum NavResolve {
    Ok,
    UnresolvedNeg,
    NotStatic,
}

fn push_nav_steps_at_stage(
    expr: &Expr,
    tracker: &StageArrayTracker<'_>,
    out: &mut Vec<PathStep>,
) -> NavResolve {
    match expr {
        Expr::Field(name) => {
            out.push(PathStep::Key(name.clone()));
            NavResolve::Ok
        }
        Expr::Index { idx, .. } => {
            if *idx >= 0 {
                out.push(PathStep::Index(*idx));
                NavResolve::Ok
            } else {
                let Some(slot) = tracker
                    .current_node_and_len(out)
                    .and_then(|(_, _, len)| len)
                    .and_then(|len| resolve_index(*idx, len))
                else {
                    return NavResolve::UnresolvedNeg;
                };
                out.push(PathStep::Index(slot as i64));
                NavResolve::Ok
            }
        }
        Expr::IndexExpr { target, .. } => {
            if !matches!(**target, Expr::Identity) {
                match push_nav_steps_at_stage(target, tracker, out) {
                    NavResolve::Ok => {}
                    other => return other,
                }
            }
            if let Some((_, name)) = expr.literal_bracket_key() {
                out.push(PathStep::Key(name.to_string()));
                return NavResolve::Ok;
            }
            let Some((_, idx, text)) = expr.spelled_int_bracket() else {
                return NavResolve::NotStatic;
            };
            let on_mapping = tracker
                .current_node_and_len(out)
                .is_some_and(|(_, node, _)| matches!(node, OwnedValue::Object(_)));
            if on_mapping {
                out.push(PathStep::Key(text.to_string()));
                NavResolve::Ok
            } else if idx >= 0 {
                out.push(PathStep::Index(idx));
                NavResolve::Ok
            } else {
                let Some(slot) = tracker
                    .current_node_and_len(out)
                    .and_then(|(_, _, len)| len)
                    .and_then(|len| resolve_index(idx, len))
                else {
                    return NavResolve::UnresolvedNeg;
                };
                out.push(PathStep::Index(slot as i64));
                NavResolve::Ok
            }
        }
        Expr::Paren(inner) | Expr::Optional(inner) => push_nav_steps_at_stage(inner, tracker, out),
        Expr::Pipe(stages) => {
            for stage in stages {
                match push_nav_steps_at_stage(stage, tracker, out) {
                    NavResolve::Ok => {}
                    other => return other,
                }
            }
            NavResolve::Ok
        }
        _ => NavResolve::NotStatic,
    }
}

fn resolve_lhs_targets_at_stage(
    expr: &Expr,
    tracker: &StageArrayTracker<'_>,
) -> Option<Vec<Option<Vec<PathStep>>>> {
    match expr {
        Expr::Comma(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.extend(resolve_lhs_targets_at_stage(item, tracker)?);
            }
            Some(out)
        }
        Expr::Paren(inner) => resolve_lhs_targets_at_stage(inner, tracker),
        _ => {
            let mut steps = Vec::new();
            match push_nav_steps_at_stage(expr, tracker, &mut steps) {
                NavResolve::Ok if !steps.is_empty() => Some(vec![Some(steps)]),
                NavResolve::UnresolvedNeg => Some(vec![None]),
                NavResolve::Ok | NavResolve::NotStatic => None,
            }
        }
    }
}

pub(super) fn path_steps_to_tree_steps(steps: &[PathStep]) -> Option<Vec<TreeStep<'_>>> {
    steps
        .iter()
        .map(|step| match step {
            PathStep::Key(k) => Some(TreeStep::Key(k.as_str())),
            PathStep::Index(i) => usize::try_from(*i).ok().map(TreeStep::Index),
            PathStep::Each | PathStep::Spelled(..) => None,
        })
        .collect()
}

fn path_steps_to_expr(steps: &[PathStep]) -> Option<Expr> {
    if steps.is_empty() {
        return None;
    }
    let mut exprs = Vec::with_capacity(steps.len());
    for step in steps {
        match step {
            PathStep::Key(k) => exprs.push(Expr::Field(k.clone())),
            PathStep::Index(i) => exprs.push(Expr::index(*i)),
            PathStep::Each | PathStep::Spelled(..) => return None,
        }
    }
    Some(Expr::pipe(exprs))
}

pub(super) fn tree_steps_to_path_steps(steps: &[TreeStep<'_>]) -> Vec<PathStep> {
    steps
        .iter()
        .map(|step| match step {
            TreeStep::Key(k) => PathStep::Key((*k).to_string()),
            TreeStep::Index(i) => PathStep::Index(*i as i64),
        })
        .collect()
}

fn is_rhs_tree_read(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => is_rhs_tree_read(inner),
        Expr::Comma(items) => items.iter().any(is_rhs_tree_read),
        Expr::Array(inner) => is_rhs_tree_read(inner),
        Expr::Object(entries) => entries.iter().any(|e| is_rhs_tree_read(&e.value)),
        Expr::Literal(_) => false,
        _ => is_static_read(expr),
    }
}

fn rewrite_rhs_nav_expr(expr: &Expr, f: &dyn Fn(&Expr) -> Option<Expr>) -> Expr {
    match expr {
        Expr::Paren(inner) => Expr::paren(rewrite_rhs_nav_expr(inner, f)),
        Expr::Comma(items) => Expr::Comma(
            items
                .iter()
                .map(|item| rewrite_rhs_nav_expr(item, f))
                .collect(),
        ),
        Expr::Array(inner) => Expr::Array(Box::new(rewrite_rhs_nav_expr(inner, f))),
        Expr::Object(entries) => Expr::Object(
            entries
                .iter()
                .map(|entry| jq::ObjectEntry {
                    key: entry.key.clone(),
                    value: rewrite_rhs_nav_expr(&entry.value, f),
                })
                .collect(),
        ),
        _ => f(expr).unwrap_or_else(|| expr.clone()),
    }
}

/// Apply precomputed alias marks (`source` / construction `slots`, or clearing when both are
/// `None`) to `targets` in `tree`. When `clear_descendants` is true (used for the stage-order
/// working tree), replacing a container with a non-alias value clears any nested `*alias` marks so
/// later reads of that container do not observe stale aliases.
pub(super) fn apply_resolved_alias_marks(
    targets: &[Vec<TreeStep<'_>>],
    targets_len: usize,
    source: Option<&CommentTree>,
    slots: Option<&[(Vec<PathStep>, CommentTree)]>,
    clear_descendants: bool,
    tree: &mut CommentTree,
) {
    if let Some(slots) = slots {
        for path_steps in targets {
            if let Some(node) = comment_tree_at_path_mut(tree, path_steps) {
                clear_alias_marks(node);
            }
            for (rel_owned, src) in slots {
                let Some(rel) = path_steps_to_tree_steps(rel_owned) else {
                    continue;
                };
                let full: Vec<TreeStep<'_>> =
                    path_steps.iter().chain(rel.iter()).copied().collect();
                if let Some(node) = comment_tree_at_path_or_create_mut(tree, &full) {
                    clear_alias_marks(node);
                    if src.alias_name().is_some() {
                        node.meta_mut().copy_alias_from(src.meta());
                    }
                    copy_alias_marks(src, node);
                }
            }
        }
        return;
    }
    for path_steps in targets {
        match source {
            // The source node is an alias itself: the target becomes one too, created if
            // the write made it under a parent the tree has no node for (`.c.d = .b`, #2505).
            Some(src) if src.alias_name().is_some() => {
                if let Some(node) = comment_tree_at_path_or_create_mut(tree, path_steps) {
                    node.meta_mut().copy_alias_from(src.meta());
                }
            }
            // A container holding aliases is copied whole by go-yaml's `Set`, so each
            // alias inside it stays one in the copy (`.c = .b` on `b: [*x]`, #2505).
            Some(src) => {
                if let Some(node) = comment_tree_at_path_or_create_mut(tree, path_steps) {
                    clear_alias_marks(node);
                    copy_alias_marks(src, node);
                }
            }
            // A stale mark on the target goes when the write replaced its value. Only for
            // a lone target: a source that is absent writes nothing in yq, so a comma's
            // branches would lose a mark yq keeps (`(.c, .d) = .z` on `c: *x`), the flaw
            // the lone target already has and this pass does not widen.
            None if targets_len == 1 => {
                if let Some(node) = comment_tree_at_path_mut(tree, path_steps) {
                    if clear_descendants {
                        clear_alias_marks(node);
                    } else if matches!(node.anchor_mark(), Some(AnchorMark::Aliases(_))) {
                        node.meta_mut().clear_alias_mark();
                    }
                }
            }
            None => {}
        }
    }
}

/// Apply one assignment stage's alias-mark propagation or clearing to `targets` in `tree`.
/// When `reading` is `Some(pristine)`, the RHS is read from `pristine` instead of `tree`.
fn apply_alias_marks_to_targets(
    targets: &[Vec<TreeStep<'_>>],
    targets_len: usize,
    reading: Option<&CommentTree>,
    value_expr: &Expr,
    tree: &mut CommentTree,
) {
    let src_tree: &CommentTree = reading.unwrap_or(tree);
    let source = last_read_node(src_tree, value_expr)
        .filter(|node| contains_alias_mark(node))
        .cloned();
    // A construction of static reads (`.c = [.b]`, `.c = {"z": .b}`) is a node of its own whose
    // children are copies of the nodes it reads, so each alias among them stays one at its
    // slot (#5249). The slots are read before any target is written, like the source above.
    let slots: Option<Vec<(Vec<PathStep>, CommentTree)>> =
        construction_alias_slots(src_tree, value_expr).map(|found| {
            found
                .into_iter()
                .map(|(steps, node)| (tree_steps_to_path_steps(&steps), node.clone()))
                .collect()
        });
    apply_resolved_alias_marks(
        targets,
        targets_len,
        source.as_ref(),
        slots.as_deref(),
        false,
        tree,
    );
}

/// Apply one stage's already-redirected deletions to the working `CommentTree` in stage order:
/// mapping-key deletions run deepest-first before array deletions (so `del(.s[0], .s[1].k)` deletes
/// `.k` from pre-shift `s[1]`), and array removals run deepest-container-first, descending slot
/// order within each array.
fn apply_dels_to_work_tree(
    work: &mut CommentTree,
    stage_removals: &[StageRemovals],
    redirected_dels: &[Vec<PathStep>],
) {
    let mut key_dels: Vec<&[PathStep]> = Vec::new();
    for path in redirected_dels {
        if path.iter().any(|step| matches!(step, PathStep::Each)) {
            continue;
        }
        if path.is_empty() {
            *work = CommentTree::empty();
            return;
        }
        if matches!(path.last(), Some(PathStep::Key(_))) {
            key_dels.push(path.as_slice());
        }
    }
    key_dels.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for path in key_dels {
        let Some((PathStep::Key(key), parent)) = path.split_last() else {
            continue;
        };
        let Some(parent_steps) = path_steps_to_tree_steps(parent) else {
            continue;
        };
        if let Some(CommentTree::Object(_, fields, _)) =
            comment_tree_at_path_mut(work, &parent_steps)
        {
            fields.shift_remove(key.as_str());
        }
    }
    for (array, removed) in stage_removals.iter().rev() {
        let Some(steps) = path_steps_to_tree_steps(array) else {
            continue;
        };
        if let Some(CommentTree::Array(_, items)) = comment_tree_at_path_mut(work, &steps) {
            for &slot in removed.iter().rev() {
                if let Ok(idx) = usize::try_from(slot) {
                    if idx < items.len() {
                        items.remove(idx);
                    }
                }
            }
        }
    }
}

/// [`propagate_assign_alias_marks`] for a pipe that mixes plain assignments with `del` /
/// `delpaths` (#8834): simulates alias marks in true stage execution order on a working clone of
/// `pristine_tree` (so RHS reads see every earlier assignment and survive later `del`s, and both
/// LHS and RHS paths redirect strictly through live aliases onto their anchors), then applies each
/// assignment's precomputed marks to `tree` at LHS coordinates shifted forward past all later `del`
/// stages (dropping targets removed by a later `del`).
fn propagate_assign_alias_marks_with_dels(
    stages: Vec<AliasMarkStage<'_>>,
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    alias_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    tree: &mut CommentTree,
) {
    struct ResolvedAssign {
        stage: usize,
        targets_len: usize,
        lhs_targets: Vec<Option<Vec<PathStep>>>,
        source: Option<CommentTree>,
        slots: Option<Vec<(Vec<PathStep>, CommentTree)>>,
        clear_descendants: bool,
    }

    let has_compound = stages
        .iter()
        .any(|s| matches!(s, AliasMarkStage::CompoundAssign(..)));
    let mut cur_value: Option<OwnedValue> = has_compound.then(|| pristine_value.clone());
    let mut tracker = StageArrayTracker::new(pristine_value, alias_groups);
    let mut work = pristine_tree.clone();
    let mut work_desynced = false;
    let mut del_stages: BTreeMap<usize, DelStageEffect> = BTreeMap::new();
    let mut assigns: Vec<ResolvedAssign> = Vec::new();

    let redirect_lhs = |path_expr: &Expr, tracker: &StageArrayTracker<'_>| {
        resolve_lhs_targets_at_stage(path_expr, tracker).map(|list| {
            list.into_iter()
                .map(|opt| {
                    opt.map(|p| {
                        redirect_path_with_live_groups(
                            &p,
                            &tracker.live_groups,
                            &tracker.invalidated_alias_arrays,
                            tracker.hops,
                            false,
                        )
                    })
                })
                .collect::<Vec<Option<Vec<PathStep>>>>()
        })
    };
    let redirect_rhs = |value_expr: &Expr, tracker: &StageArrayTracker<'_>| {
        rewrite_rhs_nav_expr(value_expr, &|leaf| {
            let mut steps = Vec::new();
            match push_nav_steps_at_stage(leaf, tracker, &mut steps) {
                NavResolve::Ok if !steps.is_empty() => {
                    let redirected = redirect_path_with_live_groups(
                        &steps,
                        &tracker.live_groups,
                        &tracker.invalidated_alias_arrays,
                        tracker.hops,
                        false,
                    );
                    path_steps_to_expr(&redirected)
                }
                NavResolve::UnresolvedNeg => Some(Expr::Builtin(Builtin::Empty)),
                NavResolve::Ok | NavResolve::NotStatic => None,
            }
        })
    };

    for (stage_idx, stage) in stages.into_iter().enumerate() {
        match stage {
            AliasMarkStage::Assign(path_expr, value_expr) => {
                let lhs_targets = redirect_lhs(path_expr, &tracker);
                let resolved_rhs = redirect_rhs(value_expr, &tracker);
                let rhs_marks = if !work_desynced {
                    let source = last_read_node(&work, &resolved_rhs)
                        .filter(|node| contains_alias_mark(node))
                        .cloned();
                    let slots: Option<Vec<(Vec<PathStep>, CommentTree)>> =
                        construction_alias_slots(&work, &resolved_rhs).map(|found| {
                            found
                                .into_iter()
                                .map(|(steps, node)| {
                                    (tree_steps_to_path_steps(&steps), node.clone())
                                })
                                .collect()
                        });
                    Some((source, slots))
                } else if !is_rhs_tree_read(value_expr) {
                    Some((None, None))
                } else {
                    None
                };
                if let Some(lhs_targets) = lhs_targets {
                    let has_unresolved = lhs_targets.iter().any(Option::is_none);
                    let targets_len = lhs_targets.len();
                    let replaces_subtree = is_closed_literal(value_expr) || builds_bool(value_expr);
                    let stage_ops: Vec<(Vec<PathStep>, WriteKind, bool)> = lhs_targets
                        .iter()
                        .flatten()
                        .map(|p| (p.clone(), WriteKind::Set, replaces_subtree))
                        .collect();
                    if has_unresolved {
                        cur_value = None;
                    } else {
                        let concrete: Vec<Vec<PathStep>> =
                            lhs_targets.iter().flatten().cloned().collect();
                        if cur_value
                            .as_mut()
                            .is_some_and(|v| !advance_owned_assign(v, &concrete, &resolved_rhs))
                        {
                            cur_value = None;
                        }
                    }
                    if let Some((source, slots)) = rhs_marks {
                        if !work_desynced {
                            let work_targets: Vec<Vec<TreeStep<'_>>> = lhs_targets
                                .iter()
                                .flatten()
                                .filter_map(|p| path_steps_to_tree_steps(p))
                                .collect();
                            if !work_targets.is_empty() {
                                apply_resolved_alias_marks(
                                    &work_targets,
                                    targets_len,
                                    source.as_ref(),
                                    slots.as_deref(),
                                    true,
                                    &mut work,
                                );
                            }
                        }
                        assigns.push(ResolvedAssign {
                            stage: stage_idx,
                            targets_len,
                            lhs_targets,
                            source,
                            slots,
                            clear_descendants: false,
                        });
                    }
                    if has_unresolved {
                        work_desynced = true;
                    }
                    if !stage_ops.is_empty() {
                        tracker.apply_stage(&stage_ops);
                    }
                } else {
                    tracker.invalidate_all();
                    work_desynced = true;
                    cur_value = None;
                }
            }
            AliasMarkStage::CompoundAssign(op, path_expr, value_expr) => {
                let lhs_targets = redirect_lhs(path_expr, &tracker);
                let resolved_rhs = redirect_rhs(value_expr, &tracker);
                if let Some(lhs_targets) = lhs_targets {
                    let has_unresolved = lhs_targets.iter().any(Option::is_none);
                    let stage_ops: Vec<(Vec<PathStep>, WriteKind, bool)> = lhs_targets
                        .iter()
                        .flatten()
                        .map(|p| (p.clone(), WriteKind::Set, false))
                        .collect();
                    if has_unresolved {
                        cur_value = None;
                        work_desynced = true;
                    } else if let Some(mut v) = cur_value.take() {
                        let concrete: Vec<Vec<PathStep>> =
                            lhs_targets.iter().flatten().cloned().collect();
                        if !work_desynced {
                            let writes = resolve_compound_alias_writes(
                                op,
                                &concrete,
                                &resolved_rhs,
                                &v,
                                &work,
                            );
                            apply_compound_alias_writes(&writes, true, &mut work);
                            for write in writes {
                                assigns.push(ResolvedAssign {
                                    stage: stage_idx,
                                    targets_len: usize::from(write.clear_if_none),
                                    lhs_targets: vec![Some(write.target)],
                                    source: write.source,
                                    slots: write.slots,
                                    clear_descendants: write.clear_if_none,
                                });
                            }
                        }
                        if advance_owned_compound(&mut v, op, &concrete, &resolved_rhs) {
                            cur_value = Some(v);
                        }
                    } else {
                        work_desynced = true;
                    }
                    if !stage_ops.is_empty() {
                        tracker.apply_stage(&stage_ops);
                    }
                } else {
                    tracker.invalidate_all();
                    work_desynced = true;
                    cur_value = None;
                }
            }
            AliasMarkStage::Del(raw_paths) => {
                let mut resolved_dels: Vec<Vec<PathStep>> = Vec::new();
                let mut unresolved_dels: Vec<Vec<PathStep>> = Vec::new();
                let mut unknown_array: Option<Option<Vec<PathStep>>> = None;
                for raw in raw_paths {
                    let mut steps = Vec::with_capacity(raw.len());
                    let mut unresolved = false;
                    for step in raw {
                        match step {
                            PathStep::Key(text) => {
                                let on_array = tracker
                                    .current_node_and_len(&steps)
                                    .and_then(|(_, _, len)| len);
                                if let (Some(len), Ok(idx)) = (on_array, text.parse::<i64>()) {
                                    if idx >= 0 {
                                        steps.push(PathStep::Index(idx));
                                    } else if let Some(slot) = resolve_index(idx, len) {
                                        steps.push(PathStep::Index(slot as i64));
                                    } else {
                                        unknown_array = match unknown_array {
                                            None => Some(Some(steps.clone())),
                                            Some(Some(prev)) if prev == steps => Some(Some(prev)),
                                            _ => Some(None),
                                        };
                                        steps.push(PathStep::Index(idx));
                                        unresolved = true;
                                        break;
                                    }
                                } else {
                                    steps.push(PathStep::Key(text));
                                }
                            }
                            PathStep::Spelled(idx, text) => {
                                let on_mapping = tracker.current_node_and_len(&steps).is_some_and(
                                    |(_, node, _)| matches!(node, OwnedValue::Object(_)),
                                );
                                if on_mapping {
                                    steps.push(PathStep::Key(text));
                                } else if idx >= 0 {
                                    steps.push(PathStep::Index(idx));
                                } else if let Some(slot) = tracker
                                    .current_node_and_len(&steps)
                                    .and_then(|(_, _, len)| len)
                                    .and_then(|len| resolve_index(idx, len))
                                {
                                    steps.push(PathStep::Index(slot as i64));
                                } else {
                                    unknown_array = match unknown_array {
                                        None => Some(Some(steps.clone())),
                                        Some(Some(prev)) if prev == steps => Some(Some(prev)),
                                        _ => Some(None),
                                    };
                                    steps.push(PathStep::Index(idx));
                                    unresolved = true;
                                    break;
                                }
                            }
                            PathStep::Index(idx) if idx >= 0 => {
                                steps.push(PathStep::Index(idx));
                            }
                            PathStep::Index(idx) => {
                                if let Some(slot) = tracker
                                    .current_node_and_len(&steps)
                                    .and_then(|(_, _, len)| len)
                                    .and_then(|len| resolve_index(idx, len))
                                {
                                    steps.push(PathStep::Index(slot as i64));
                                } else {
                                    unknown_array = match unknown_array {
                                        None => Some(Some(steps.clone())),
                                        Some(Some(prev)) if prev == steps => Some(Some(prev)),
                                        _ => Some(None),
                                    };
                                    steps.push(PathStep::Index(idx));
                                    unresolved = true;
                                    break;
                                }
                            }
                            PathStep::Each => steps.push(PathStep::Each),
                        }
                    }
                    if unresolved {
                        unresolved_dels.push(steps);
                    } else {
                        resolved_dels.push(steps);
                    }
                }
                if let Some(array) = unknown_array {
                    let mut canon_array = array.map(|arr| {
                        redirect_path_with_live_groups(
                            &arr,
                            &tracker.live_groups,
                            &tracker.invalidated_alias_arrays,
                            tracker.hops,
                            true,
                        )
                    });
                    if let Some(ref arr) = canon_array {
                        let touches_other = resolved_dels.iter().any(|p| {
                            let redirected = redirect_path_with_live_groups(
                                p,
                                &tracker.live_groups,
                                &tracker.invalidated_alias_arrays,
                                tracker.hops,
                                false,
                            );
                            matches!(
                                redirected.split_last(),
                                Some((PathStep::Index(_), parent)) if parent != arr.as_slice()
                            )
                        });
                        if touches_other {
                            canon_array = None;
                        }
                    }
                    let stage_ops: Vec<(Vec<PathStep>, WriteKind, bool)> = resolved_dels
                        .into_iter()
                        .chain(unresolved_dels)
                        .map(|p| (p, WriteKind::Del, false))
                        .collect();
                    if stage_ops.is_empty() {
                        tracker.invalidate_all();
                    } else {
                        tracker.apply_stage(&stage_ops);
                        if canon_array.is_none() {
                            tracker.invalidate_all();
                        }
                    }
                    work_desynced = true;
                    cur_value = None;
                    del_stages.insert(stage_idx, DelStageEffect::Unknown(canon_array));
                } else {
                    let redirected_dels: Vec<Vec<PathStep>> = resolved_dels
                        .iter()
                        .map(|p| {
                            redirect_path_with_live_groups(
                                p,
                                &tracker.live_groups,
                                &tracker.invalidated_alias_arrays,
                                tracker.hops,
                                false,
                            )
                        })
                        .collect();
                    let stage_ops: Vec<(Vec<PathStep>, WriteKind, bool)> = resolved_dels
                        .into_iter()
                        .map(|p| (p, WriteKind::Del, false))
                        .collect();
                    let removals = tracker.apply_stage(&stage_ops);
                    if !work_desynced {
                        apply_dels_to_work_tree(&mut work, &removals, &redirected_dels);
                    }
                    if cur_value
                        .as_mut()
                        .is_some_and(|v| !apply_dels_to_owned_value(v, &removals, &redirected_dels))
                    {
                        cur_value = None;
                    }
                    if !removals.is_empty() {
                        del_stages.insert(stage_idx, DelStageEffect::Known(removals));
                    }
                }
            }
            AliasMarkStage::UnknownDel => {
                tracker.invalidate_all();
                work_desynced = true;
                cur_value = None;
                del_stages.insert(stage_idx, DelStageEffect::Unknown(None));
            }
            AliasMarkStage::Other => {
                tracker.invalidate_all();
                work_desynced = true;
                cur_value = None;
            }
        }
    }

    for assign in assigns {
        let mut surviving_paths: Vec<Vec<PathStep>> = Vec::with_capacity(assign.lhs_targets.len());
        for target in assign.lhs_targets {
            let Some(mut path) = target else {
                continue;
            };
            let mut ok = true;
            for (_, effect) in del_stages.range((assign.stage + 1)..) {
                match shift_through_del_effect(&path, effect, false) {
                    Shifted::Path(shifted) => path = shifted,
                    Shifted::Removed | Shifted::Unknown => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                surviving_paths.push(path);
            }
        }

        let tree_targets: Vec<Vec<TreeStep<'_>>> = surviving_paths
            .iter()
            .filter_map(|p| path_steps_to_tree_steps(p))
            .collect();
        if !tree_targets.is_empty() {
            apply_resolved_alias_marks(
                &tree_targets,
                assign.targets_len,
                assign.source.as_ref(),
                assign.slots.as_deref(),
                assign.clear_descendants,
                tree,
            );
        }
    }
}

/// Whether `expr` contains an unconditional non-root self-deleting `Expr::Update` that
/// [`collect_write_targets`] already records as `WriteKind::Del` (#8462).
pub(super) fn has_unconditional_self_deleting_update(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Update { path, filter }
                if is_non_root_update_del_path(path) && is_self_deleting_update_filter(filter)
        )
    })
}

/// Replay runtime self-delete [`jq::RemovalOp`] batches from `with` / `|=` updates onto a
/// cloned `(pristine_value, pristine_tree)` pair before positional [`reconcile_presentation`]
/// runs (#8462), so surviving elements keep their exact comments, styles, anchors, and aliases.
pub(super) fn apply_self_delete_batches(
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    batches: &[Vec<jq::RemovalOp>],
) -> Option<(OwnedValue, CommentTree)> {
    fn owned_path_to_path_steps(path: &[OwnedValue]) -> Option<Vec<PathStep>> {
        path.iter()
            .map(|step| match step {
                OwnedValue::String(k) => Some(PathStep::Key(k.as_str().to_string())),
                OwnedValue::Int(i) => (*i >= 0).then_some(PathStep::Index(*i)),
                _ => None,
            })
            .collect()
    }

    let mut value = pristine_value.clone();
    let mut tree = pristine_tree.clone();
    for ops in batches {
        let mut next = value.clone();
        let mut targets = Vec::new();
        for op in ops {
            match op {
                jq::RemovalOp::ArrayIndices(container, indices) => {
                    let base = owned_path_to_path_steps(container)?;
                    let OwnedValue::Array(arr) = read_owned_at(&next, &base)? else {
                        return None;
                    };
                    let len = arr.len();
                    if indices.iter().any(|&slot| slot >= len) {
                        return None;
                    }
                    for &slot in indices.iter().rev() {
                        let mut path = base.clone();
                        path.push(PathStep::Index(slot as i64));
                        del_owned_at(&mut next, &path)?;
                    }
                    for &slot in indices {
                        let mut path = base.clone();
                        path.push(PathStep::Index(slot as i64));
                        targets.push(WriteTarget {
                            path,
                            kind: WriteKind::Del,
                            fresh: false,
                            copies: false,
                            stage: 0,
                            array_shape: ArrayWriteShape::None,
                            literal_keys: None,
                            spelled_keys: Vec::new(),
                        });
                    }
                }
                jq::RemovalOp::ObjectKeys(container, keys) => {
                    let base = owned_path_to_path_steps(container)?;
                    let OwnedValue::Object(map) = read_owned_at(&next, &base)? else {
                        return None;
                    };
                    if keys.iter().any(|key| !map.contains_key(key.as_str())) {
                        return None;
                    }
                    for key in keys {
                        let mut path = base.clone();
                        path.push(PathStep::Key(key.clone()));
                        del_owned_at(&mut next, &path)?;
                        targets.push(WriteTarget {
                            path,
                            kind: WriteKind::Del,
                            fresh: false,
                            copies: false,
                            stage: 0,
                            array_shape: ArrayWriteShape::None,
                            literal_keys: None,
                            spelled_keys: Vec::new(),
                        });
                    }
                }
                jq::RemovalOp::Root
                | jq::RemovalOp::MergeCleared(_)
                | jq::RemovalOp::MergeListIndices(..) => return None,
            }
        }
        if !targets.is_empty() {
            tree = reconcile_presentation(&value, &tree, &next, &targets);
            value = next;
        }
    }
    Some((value, tree))
}

/// Restore anchor/alias marks on a positionally reconciled [`CommentTree`] when `alias_identity`
/// rebased tracked groups past a non-static deletion (e.g.
/// `with(.l[]; select(length == 3) | del(.[1:])) | .l[0][0] = 99`) that
/// [`reconcile_presentation_by_stage`] could not replay statically (#8462).
pub(super) fn restore_rebased_alias_marks(
    expr: &Expr,
    value: &OwnedValue,
    pristine_tree: &CommentTree,
    comments: &mut CommentTree,
    rebased_groups: &[alias_identity::RebasedAliasGroup],
) {
    fn owned_path_to_tree_steps(path: &[OwnedValue]) -> Option<Vec<TreeStep<'_>>> {
        path.iter()
            .map(|step| match step {
                OwnedValue::String(k) => Some(TreeStep::Key(k.as_str())),
                OwnedValue::Int(i) => usize::try_from(*i).ok().map(TreeStep::Index),
                _ => None,
            })
            .collect()
    }

    fn owned_value_at_path<'a>(
        mut cur: &'a OwnedValue,
        path: &[OwnedValue],
    ) -> Option<&'a OwnedValue> {
        for step in path {
            cur = match (cur, step) {
                (OwnedValue::Object(map), OwnedValue::String(k)) => map.get(k.as_str())?,
                (OwnedValue::Array(arr), OwnedValue::Int(i)) => {
                    arr.get(usize::try_from(*i).ok()?)?
                }
                _ => return None,
            };
        }
        Some(cur)
    }

    fn path_matches_owned(steps: &[PathStep], path: &[OwnedValue]) -> bool {
        steps.len() == path.len()
            && steps.iter().zip(path.iter()).all(|(s, p)| match (s, p) {
                (PathStep::Key(k), OwnedValue::String(s)) => k == s.as_str(),
                (PathStep::Index(i), OwnedValue::Int(idx)) => *i >= 0 && *i == *idx,
                _ => false,
            })
    }

    fn collect_direct_literal_assigns(
        expr: &Expr,
        after_update: &mut bool,
        out: &mut Vec<Vec<PathStep>>,
    ) {
        match strip_parens(expr) {
            Expr::Pipe(stages) => {
                for stage in stages {
                    collect_direct_literal_assigns(stage, after_update, out);
                }
            }
            Expr::Update { .. } => {
                *after_update = true;
            }
            Expr::Assign { path, value }
                if *after_update && (is_closed_literal(value) || builds_bool(value)) =>
            {
                let mut steps = Vec::new();
                if static_path_steps(path, &mut steps) {
                    out.push(steps);
                }
            }
            _ => {}
        }
    }

    let mut direct_assigns = Vec::new();
    let mut after_update = false;
    collect_direct_literal_assigns(expr, &mut after_update, &mut direct_assigns);

    // First pass: clear stale anchor declarations left at old indices when an anchor shifted, so
    // they do not collide with another surviving node moving into that slot.
    for group in rebased_groups {
        if group.pristine_def == group.def {
            continue;
        }
        let Some(orig_steps) = owned_path_to_tree_steps(&group.pristine_def) else {
            continue;
        };
        let Some(anchor_name) = comment_tree_at_path(pristine_tree, &orig_steps).and_then(|node| {
            match node.anchor_mark() {
                Some(AnchorMark::Declares(name)) => Some(name.as_str()),
                _ => None,
            }
        }) else {
            continue;
        };
        if let Some(node) = comment_tree_at_path_mut(comments, &orig_steps) {
            if matches!(node.anchor_mark(), Some(AnchorMark::Declares(name)) if name == anchor_name)
            {
                node.meta_mut().anchor = None;
            }
        }
    }

    // Second pass: restore shifted anchor declarations (preserving container style) and surviving
    // alias marks at their post-rebase positions whenever the live values still agree.
    for group in rebased_groups {
        let Some(orig_steps) = owned_path_to_tree_steps(&group.pristine_def) else {
            continue;
        };
        let Some(pristine_def_node) = comment_tree_at_path(pristine_tree, &orig_steps) else {
            continue;
        };
        let Some(AnchorMark::Declares(anchor_name)) = pristine_def_node.anchor_mark() else {
            continue;
        };
        let Some(def_val) = owned_value_at_path(value, &group.def) else {
            continue;
        };
        if group.pristine_def != group.def {
            if let Some(def_steps) = owned_path_to_tree_steps(&group.def) {
                if let Some(node) = comment_tree_at_path_or_create_mut(comments, &def_steps) {
                    node.meta_mut().anchor = Some(AnchorMark::Declares(anchor_name.clone()));
                    if node.meta().style.is_empty() && !pristine_def_node.meta().style.is_empty() {
                        node.meta_mut().style = pristine_def_node.meta().style;
                    }
                }
            }
        }
        for alias_path in &group.aliases {
            let Some(alias_steps) = owned_path_to_tree_steps(alias_path) else {
                continue;
            };
            if direct_assigns
                .iter()
                .any(|assigned| path_matches_owned(assigned, alias_path))
            {
                if let Some(node) = comment_tree_at_path_mut(comments, &alias_steps) {
                    node.meta_mut().clear_alias_mark();
                    node.meta_mut().style = "";
                }
                continue;
            }
            if owned_value_at_path(value, alias_path) != Some(def_val) {
                continue;
            }
            if let Some(node) = comment_tree_at_path_or_create_mut(comments, &alias_steps) {
                if !matches!(node.anchor_mark(), Some(AnchorMark::Declares(_))) {
                    node.meta_mut().anchor = Some(AnchorMark::Aliases(anchor_name.clone()));
                }
            }
        }
    }
}

/// Propagate an alias mark through a plain assignment whose value is a
/// static read of an aliased node (#2497, split from #1351's "case 2"):
/// real `yq` prints `c: *x` for `.c = .b` when the source has `b: *x`,
/// because go-yaml's `Set` copies the RHS node's `Kind`/`Tag`/`Value`
/// wholesale, and an alias node's `Kind` says "I am an alias" — so the
/// destination becomes an alias node too. `reconcile_presentation_at_depth`
/// has no notion of a write's *source* path (it only diffs pristine vs.
/// result value shape at matching keys/indices), so a key that's brand new
/// in the result — `.c` did not exist before this write — gets
/// `CommentTree::empty()` and never had a chance to pick up `.b`'s mark on
/// its own.
///
/// Walks `expr`'s assignment stages in order, mutating `tree` — the
/// already-[`reconcile_presentation`]d tree for one result document — as it
/// goes, rather than reading a separate pristine snapshot: for every path
/// this pass hasn't touched yet, `tree` already agrees with the pristine
/// tree exactly (`reconcile_presentation_at_depth`'s "both scalars: mark
/// survives" rule), and for a path an *earlier* stage in this same chain
/// just wrote to (`.c` in `.c = .b | .d = .c`), `tree` holds the fresher
/// answer pristine never had at all. Reading `tree` uniformly is therefore
/// both simpler and gives the chain case exactly the "second stage sees the
/// first stage's mark" behaviour it needs, with no separate fallback logic.
/// When `expr` mixes assignments with `del` / `delpaths`,
/// [`propagate_assign_alias_marks_with_dels`] resolves each stage against its
/// own array lengths and rebases coordinates past later deletions (#8834).
///
/// Each target node is updated **in place** (`meta_mut().anchor = ...`),
/// never replaced wholesale — a plain assignment overwrites a go-yaml
/// node's `Value`/`Kind`/`Tag`, but its comment and style live in
/// succinctly's own side-tree, not on that node, and real yq keeps a
/// target's trailing comment across a write that turns it into an alias
/// (`c: 2 # keep` + `.c = .b` -> `c: *x # keep`, verified against the
/// pinned binary) exactly as it does for any other scalar overwrite.
///
/// The mark only ever moves the two ways a plain `=` can actually leave it:
///
/// - **Set to `Aliases(name)`** when `value` is [`static_nav_steps`] and its
///   current mark is `Aliases(name)` — copying `.b`'s alias onto `.c`.
/// - **Cleared to `None`**, but *only* if the target already carried an
///   `Aliases` mark, whenever `value` is anything else: not static
///   navigation at all (`.c = (.b + 1)`, rule 4(b) — see the entry this
///   issue adds to `docs/compliance/yq/limitations.md`), or static
///   navigation to a plain value or an anchor *declaration*
///   (`.c = .a`). A plain `=` always replaces the target's node wholesale,
///   so a stale `Aliases` mark left over from an earlier stage in the same
///   chain (`.c = .b | .c = 1`) or from the target's own pristine value
///   (`.b = 1` on `b: *x`) must not survive just because the write happens
///   to leave the value looking unchanged. A `Declares` mark is never
///   touched by this arm — `.a = 5` on `a: &x 1` keeps `&x` (the
///   declaration's own identity persists across a value-only overwrite,
///   matching real yq) — only `Aliases` is ever this pass's to clear.
///
/// [`enforce_anchor_soundness`], run after this pass, is what decides
/// whether a surviving `Aliases` mark is actually safe to keep: writing an
/// alias *onto* the very node that declares its own anchor destroys the
/// only remaining declaration, so `.a = .b` on `a: &x 1\nb: *x` comes out
/// of this pass with both `.a` and `.b` marked `Aliases(x)` and no
/// `Declares` left anywhere — `enforce_anchor_soundness` then drops both
/// (rule 4(a), `a: 1` / `b: 1`, recorded in
/// `docs/compliance/yq/limitations.md` next to the `del(.a)` example).
pub(super) fn propagate_assign_alias_marks(
    expr: &Expr,
    value: &OwnedValue,
    pristine: Option<(&OwnedValue, &CommentTree)>,
    alias_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    tree: &mut CommentTree,
) {
    if let Some((pristine_value, pristine_tree)) = pristine {
        if let Some(all_stages) = collect_alias_mark_stages(expr) {
            if all_stages
                .iter()
                .any(|s| matches!(s, AliasMarkStage::Del(_) | AliasMarkStage::UnknownDel))
            {
                propagate_assign_alias_marks_with_dels(
                    all_stages,
                    pristine_value,
                    pristine_tree,
                    alias_groups,
                    tree,
                );
                return;
            }
            let replay = all_stages.iter().any(|s| match s {
                AliasMarkStage::CompoundAssign(..) => true,
                AliasMarkStage::Assign(p, v) => {
                    has_dynamic_target(p)
                        || (all_stages.len() > 1
                            && (has_negative_index(p) || has_negative_index(v)))
                }
                _ => false,
            });
            if replay {
                propagate_assign_alias_marks_with_compound(
                    all_stages,
                    pristine_value,
                    pristine_tree,
                    tree,
                );
                return;
            }
        }
    }
    let pristine = pristine.map(|(_, tree)| tree);
    let Some(stages) = collect_assign_chain(expr) else {
        return;
    };
    // A negative index (`.a[-1] = .a[0]`) counts from the end of an array a write to an existing
    // element leaves as long as it was, so a lone plain assignment resolves it against the
    // finished value. With more stages a later write may have grown the array (#5407).
    // A spelled key (#7999) names a field or a slot by the kind of node it indexes, which a later
    // write rarely changes, so it is resolved against the finished value in every stage.
    let resolve = stages.len() == 1 && is_plain_assign_chain(expr);
    for (stage, (path_expr, value_expr)) in stages.into_iter().enumerate() {
        let resolved = if resolve {
            resolve_static_steps(path_expr, value, false)
        } else {
            resolve_spelled_brackets(path_expr, value, false)
        };
        let path_expr = resolved.as_ref().unwrap_or(path_expr);
        let Some(targets) = static_nav_targets(path_expr, false) else {
            continue;
        };
        // The source is read before any target is written: `(.c, .d) = .c` must copy the
        // mark `.c` held going in. A negative index counts from the end of the node's array
        // (#2505), which only the tree can say, so the source walks the tree rather than a
        // path ([`static_nav_steps`] declines `.[-1]`).
        // The first stage reads the document as it came in, so a target that replaces the node
        // it reads (`.b = [.b]`) still finds the source's mark there (#6716); a later stage
        // reads what an earlier one wrote.
        let reading = pristine.filter(|_| stage == 0);
        let targets_len = targets.len();
        apply_alias_marks_to_targets(&targets, targets_len, reading, value_expr, tree);
    }
}

/// The value `expr` reads from `node` when `expr` is static navigation, mirroring [`nav_node`]
/// over an [`OwnedValue`] so negative indices and spelled keys resolve against the stage's value.
fn nav_owned_value<'v>(node: &'v OwnedValue, expr: &Expr) -> Option<&'v OwnedValue> {
    match expr {
        Expr::Field(name) => match node {
            OwnedValue::Object(fields) => fields.get(name.as_str()),
            _ => None,
        },
        Expr::Index { idx, .. } => match node {
            OwnedValue::Array(items) => items.get(resolved_index(*idx, items.len())?),
            _ => None,
        },
        Expr::IndexExpr { .. } => {
            let (target, name, idx) = match expr.literal_bracket_key() {
                Some((target, name)) => (target, name, None),
                None => {
                    let (target, idx, text) = expr.spelled_int_bracket()?;
                    (target, text, Some(idx))
                }
            };
            let base = if matches!(target, Expr::Identity) {
                node
            } else {
                nav_owned_value(node, target)?
            };
            match (base, idx) {
                (OwnedValue::Object(fields), _) => fields.get(name),
                (OwnedValue::Array(..), Some(idx)) => nav_owned_value(base, &Expr::index(idx)),
                _ => None,
            }
        }
        Expr::Paren(inner) | Expr::Optional(inner) => nav_owned_value(node, inner),
        Expr::Pipe(stages) => stages
            .iter()
            .try_fold(node, |current, stage| nav_owned_value(current, stage)),
        _ => None,
    }
}

/// Evaluate an assignment RHS statically against `cur` when it is a closed literal, static read,
/// or container construction of those; `None` for any computed expression.
fn eval_static_rhs_owned(cur: &OwnedValue, expr: &Expr) -> Option<OwnedValue> {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) => eval_static_rhs_owned(cur, inner),
        _ if is_closed_literal(expr) => evaluate_input_quiet(&OwnedValue::Null, expr)?
            .into_iter()
            .last(),
        Expr::Array(inner) => {
            let items: Vec<OwnedValue> = array_literal_items(inner)
                .into_iter()
                .map(|item| eval_static_rhs_owned(cur, item))
                .collect::<Option<_>>()?;
            Some(OwnedValue::Array(items.into()))
        }
        Expr::Object(entries) => {
            let mut map = IndexMap::with_capacity(entries.len());
            for entry in entries {
                let ObjectKey::Literal(key) = &entry.key else {
                    return None;
                };
                map.insert(key.clone(), eval_static_rhs_owned(cur, &entry.value)?);
            }
            Some(OwnedValue::Object(map.into()))
        }
        _ => nav_owned_value(cur, expr).cloned(),
    }
}

/// Combine `held` and `rhs` under yq's `+=` or `-=` for stage tracking (#5249).
pub(super) fn apply_compound_op_owned(
    op: &AssignOp,
    held: Option<&OwnedValue>,
    rhs: &OwnedValue,
) -> Option<OwnedValue> {
    if held.is_none_or(OwnedValue::is_null) {
        return matches!(op, AssignOp::Add | AssignOp::Sub).then(|| rhs.clone());
    }
    let left = held?;
    let as_int = |v: &OwnedValue| match v {
        OwnedValue::Int(n) | OwnedValue::NumberLiteral(NumberRepr::Int(n), _) => Some(*n),
        _ => None,
    };
    match op {
        AssignOp::Add => match (left, rhs) {
            (OwnedValue::Array(a), OwnedValue::Array(b)) => Some(OwnedValue::Array(
                a.iter().chain(b.iter()).cloned().collect::<Vec<_>>().into(),
            )),
            (OwnedValue::Array(a), r) if r.is_null() => Some(OwnedValue::Array(a.clone())),
            (OwnedValue::Array(a), r) => {
                let mut out: Vec<OwnedValue> = a.iter().cloned().collect();
                out.push(r.clone());
                Some(OwnedValue::Array(out.into()))
            }
            (OwnedValue::Object(l), OwnedValue::Object(r)) => {
                let mut merged = l.clone();
                for (key, value) in r {
                    merged.insert_shared(succinctly::jq::SharableString::from(key), value.clone());
                }
                Some(OwnedValue::Object(merged))
            }
            (OwnedValue::String(l), OwnedValue::String(r)) => Some(OwnedValue::String(
                format!("{}{}", l.as_str(), r.as_str()).into(),
            )),
            _ => Some(OwnedValue::Int(as_int(left)?.wrapping_add(as_int(rhs)?))),
        },
        AssignOp::Sub => Some(OwnedValue::Int(as_int(left)?.wrapping_sub(as_int(rhs)?))),
        _ => None,
    }
}

pub(super) fn advance_owned_assign(
    cur: &mut OwnedValue,
    targets: &[Vec<PathStep>],
    value_expr: &Expr,
) -> bool {
    let Some(rhs) = eval_static_rhs_owned(cur, value_expr) else {
        return false;
    };
    for target in targets {
        if set_owned_at(cur, target, rhs.clone()).is_none() {
            return false;
        }
    }
    true
}

pub(super) fn advance_owned_compound(
    cur: &mut OwnedValue,
    op: &AssignOp,
    targets: &[Vec<PathStep>],
    value_expr: &Expr,
) -> bool {
    let Some(rhs) = eval_static_rhs_owned(cur, value_expr) else {
        return false;
    };
    let updates: Option<Vec<OwnedValue>> = targets
        .iter()
        .map(|target| apply_compound_op_owned(op, read_owned_at(cur, target), &rhs))
        .collect();
    let Some(updates) = updates else {
        return false;
    };
    for (target, next_val) in targets.iter().zip(updates) {
        if set_owned_at(cur, target, next_val).is_none() {
            return false;
        }
    }
    true
}

fn apply_dels_to_owned_value(
    cur: &mut OwnedValue,
    stage_removals: &[StageRemovals],
    redirected_dels: &[Vec<PathStep>],
) -> bool {
    if redirected_dels.iter().any(Vec::is_empty) {
        *cur = OwnedValue::Null;
        return true;
    }
    let mut key_dels: Vec<&[PathStep]> = redirected_dels
        .iter()
        .filter(|path| matches!(path.last(), Some(PathStep::Key(_))))
        .map(Vec::as_slice)
        .collect();
    key_dels.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for path in key_dels {
        if del_owned_at(cur, path).is_none() {
            return false;
        }
    }
    for (array, removed) in stage_removals.iter().rev() {
        for &slot in removed.iter().rev() {
            let mut path = array.clone();
            path.push(PathStep::Index(slot));
            if del_owned_at(cur, &path).is_none() {
                return false;
            }
        }
    }
    true
}

/// One alias-mark update produced by a `+=` or `-=` stage (#5249).
struct CompoundAliasWrite {
    target: Vec<PathStep>,
    source: Option<CommentTree>,
    slots: Option<Vec<(Vec<PathStep>, CommentTree)>>,
    clear_if_none: bool,
}

/// Resolve the alias-mark updates a `+=` or `-=` stage performs on `targets` given the document
/// value (`stage_value`) and alias tree (`src_tree`) as the stage finds them (#5249):
///
/// - Into an absent or `null` target (`+=` or `-=`): behaves as a copy of the source node (scalar
///   or container alias, container holding aliases, or construction).
/// - Onto an existing sequence (`+=`): appends a non-array/non-null alias or object holding
///   aliases at `items.len()`, or shifts the alias elements of an appended sequence/array
///   construction onto `items.len() + i`.
/// - Onto an existing mapping (`+=`): merges each field's alias marks from a non-alias mapping
///   source or object construction onto the target key (clearing stale aliases on overwritten keys).
/// - Any other target computes a value with no new alias marks.
fn resolve_compound_alias_writes(
    op: &AssignOp,
    targets: &[Vec<PathStep>],
    value_expr: &Expr,
    stage_value: &OwnedValue,
    src_tree: &CommentTree,
) -> Vec<CompoundAliasWrite> {
    let source = nav_node(src_tree, value_expr);
    let read = nav_owned_value(stage_value, value_expr);
    let slots: Option<Vec<(Vec<PathStep>, CommentTree)>> =
        construction_alias_slots(src_tree, value_expr).map(|found| {
            found
                .into_iter()
                .map(|(steps, node)| (tree_steps_to_path_steps(&steps), node.clone()))
                .collect()
        });
    let rhs_stripped = strip_parens(value_expr);
    let mut out = Vec::new();
    for target in targets {
        let held = read_owned_at(stage_value, target);
        if held.is_none_or(OwnedValue::is_null) {
            if let Some(slots) = &slots {
                out.push(CompoundAliasWrite {
                    target: target.clone(),
                    source: None,
                    slots: Some(slots.clone()),
                    clear_if_none: false,
                });
            } else if let Some(src) = source.filter(|node| contains_alias_mark(node)) {
                out.push(CompoundAliasWrite {
                    target: target.clone(),
                    source: Some(src.clone()),
                    slots: None,
                    clear_if_none: false,
                });
            }
            continue;
        }
        if !matches!(op, AssignOp::Add) {
            continue;
        }
        match held {
            Some(OwnedValue::Array(items)) => {
                let base = items.len();
                if let Some(slots) = &slots {
                    match rhs_stripped {
                        Expr::Array(_) => {
                            for (rel, node) in slots {
                                let Some((PathStep::Index(i), rest)) = rel.split_first() else {
                                    continue;
                                };
                                let Ok(u) = usize::try_from(*i) else {
                                    continue;
                                };
                                let mut full = target.clone();
                                full.push(PathStep::Index((base + u) as i64));
                                full.extend_from_slice(rest);
                                out.push(CompoundAliasWrite {
                                    target: full,
                                    source: Some(node.clone()),
                                    slots: None,
                                    clear_if_none: false,
                                });
                            }
                        }
                        Expr::Object(_) => {
                            let mut full = target.clone();
                            full.push(PathStep::Index(base as i64));
                            out.push(CompoundAliasWrite {
                                target: full,
                                source: None,
                                slots: Some(slots.clone()),
                                clear_if_none: false,
                            });
                        }
                        _ => {}
                    }
                } else if let (Some(src), Some(read_val)) = (source, read) {
                    if src.alias_name().is_some() {
                        // A sequence alias concatenates in jq/succinctly's model, and null is a
                        // no-op on a sequence; scalars and mappings append as one element at `base`.
                        if !matches!(read_val, OwnedValue::Array(_)) && !read_val.is_null() {
                            let mut full = target.clone();
                            full.push(PathStep::Index(base as i64));
                            out.push(CompoundAliasWrite {
                                target: full,
                                source: Some(src.clone()),
                                slots: None,
                                clear_if_none: false,
                            });
                        }
                    } else if matches!(read_val, OwnedValue::Array(_)) {
                        if let CommentTree::Array(_, src_items) = src {
                            for (i, item) in src_items.iter().enumerate() {
                                if contains_alias_mark(item) {
                                    let mut full = target.clone();
                                    full.push(PathStep::Index((base + i) as i64));
                                    out.push(CompoundAliasWrite {
                                        target: full,
                                        source: Some(item.clone()),
                                        slots: None,
                                        clear_if_none: false,
                                    });
                                }
                            }
                        }
                    } else if matches!(read_val, OwnedValue::Object(_)) && contains_alias_mark(src)
                    {
                        let mut full = target.clone();
                        full.push(PathStep::Index(base as i64));
                        out.push(CompoundAliasWrite {
                            target: full,
                            source: Some(src.clone()),
                            slots: None,
                            clear_if_none: false,
                        });
                    }
                }
            }
            Some(OwnedValue::Object(_)) => {
                if let Some(slots) = &slots {
                    if let Expr::Object(entries) = rhs_stripped {
                        for entry in entries {
                            if let ObjectKey::Literal(key) = &entry.key {
                                let mut full = target.clone();
                                full.push(PathStep::Key(key.clone()));
                                out.push(CompoundAliasWrite {
                                    target: full,
                                    source: None,
                                    slots: None,
                                    clear_if_none: true,
                                });
                            }
                        }
                        for (rel, node) in slots {
                            let mut full = target.clone();
                            full.extend_from_slice(rel);
                            out.push(CompoundAliasWrite {
                                target: full,
                                source: Some(node.clone()),
                                slots: None,
                                clear_if_none: false,
                            });
                        }
                    }
                } else if let Some(OwnedValue::Object(read_fields)) = read {
                    let src_fields = match source {
                        Some(CommentTree::Object(_, fields, _))
                            if source.and_then(CommentTree::alias_name).is_none() =>
                        {
                            Some(fields)
                        }
                        _ => None,
                    };
                    for (key, _) in read_fields {
                        let mut full = target.clone();
                        full.push(PathStep::Key(key.to_owned()));
                        let field = src_fields.and_then(|fields| fields.get(key));
                        let (field_source, clear_if_none) = match field {
                            Some(f) if contains_alias_mark(f) => (Some(f.clone()), false),
                            _ => (None, true),
                        };
                        out.push(CompoundAliasWrite {
                            target: full,
                            source: field_source,
                            slots: None,
                            clear_if_none,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn apply_compound_alias_writes(
    writes: &[CompoundAliasWrite],
    clear_descendants: bool,
    tree: &mut CommentTree,
) {
    for write in writes {
        let Some(steps) = path_steps_to_tree_steps(&write.target) else {
            continue;
        };
        let targets_len = usize::from(write.clear_if_none);
        apply_resolved_alias_marks(
            std::slice::from_ref(&steps),
            targets_len,
            write.source.as_ref(),
            write.slots.as_deref(),
            clear_descendants || write.clear_if_none,
            tree,
        );
    }
}

/// Whether `expr` contains a negative array index (direct or spelled).
pub(super) fn has_negative_index(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| match e {
        Expr::Index { idx, .. } => *idx < 0,
        Expr::IndexExpr { .. } => e.spelled_int_bracket().is_some_and(|(_, idx, _)| idx < 0),
        _ => false,
    })
}

/// Whether `expr` contains an element iteration (`.[]`), filter (`select(...)`), or non-literal
/// bracket index (`.c[.i]`) that needs expansion against the stage's document (#2505).
pub(super) fn has_dynamic_target(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(e, Expr::Iterate | Expr::Builtin(Builtin::Select(_)))
            || (matches!(e, Expr::IndexExpr { .. })
                && e.literal_bracket_key().is_none()
                && e.spelled_int_bracket().is_none())
    })
}

/// Whether `expr` reads only values from its input node (no writes, side effects, variables, or
/// context/presentation builtins such as `key`, `alias`, `anchor`, `tag`, `line`, `parent`).
fn is_pure_target_expr(expr: &Expr) -> bool {
    !jq::walk::any_subexpr(expr, &mut |e| {
        !matches!(
            e,
            Expr::Identity
                | Expr::Literal(_)
                | Expr::Field(_)
                | Expr::Index { .. }
                | Expr::IndexExpr { .. }
                | Expr::Iterate
                | Expr::Pipe(_)
                | Expr::Paren(_)
                | Expr::Optional(_)
                | Expr::Compare { .. }
                | Expr::And(..)
                | Expr::Or(..)
                | Expr::Not
                | Expr::Negate(_)
                | Expr::Arithmetic { .. }
                | Expr::Alternative(..)
                | Expr::If { .. }
        )
    })
}

/// Expand a target path holding `.[]`, `select(...)`, or a computed bracket index into concrete
/// [`PathStep`] paths against `doc` (skipping YAML `<<` merge mappings and duplicate-key mappings
/// when `tree` or `doc` marks one, #2505).
#[cold]
#[inline(never)]
pub(super) fn expand_iterated_targets(
    expr: &Expr,
    doc: &OwnedValue,
    tree: Option<&CommentTree>,
    for_copy: bool,
) -> Option<Vec<Vec<PathStep>>> {
    fn step(
        expr: &Expr,
        ctx: (&OwnedValue, Option<&CommentTree>, bool),
        prefixes: Vec<Vec<PathStep>>,
    ) -> Option<Vec<Vec<PathStep>>> {
        let (doc, tree, for_copy) = ctx;
        let mut out = Vec::new();
        match expr {
            Expr::Paren(e) | Expr::Optional(e) => return step(e, ctx, prefixes),
            Expr::Pipe(ss) => return ss.iter().try_fold(prefixes, |acc, s| step(s, ctx, acc)),
            Expr::Comma(xs) => {
                for x in xs {
                    if !(for_copy && matches!(x, Expr::Literal(_))) {
                        out.extend(step(x, ctx, prefixes.clone())?);
                    }
                }
            }
            Expr::Field(name) => {
                for mut p in prefixes {
                    p.push(PathStep::Key(name.clone()));
                    out.push(p);
                }
            }
            Expr::Index { idx, .. } => {
                for mut p in prefixes {
                    let node = read_owned_at(doc, &p);
                    let s = if for_copy && *idx >= 0 && matches!(node, Some(OwnedValue::Object(_)))
                    {
                        PathStep::Key(idx.to_string())
                    } else if *idx >= 0 {
                        PathStep::Index(*idx)
                    } else {
                        let OwnedValue::Array(items) = node? else {
                            return None;
                        };
                        PathStep::Index(resolve_index(*idx, items.len())? as i64)
                    };
                    p.push(s);
                    out.push(p);
                }
            }
            Expr::Iterate => {
                for prefix in prefixes {
                    match read_owned_at(doc, &prefix) {
                        Some(OwnedValue::Array(items)) => {
                            for i in 0..items.len() {
                                let mut p = prefix.clone();
                                p.push(PathStep::Index(i as i64));
                                out.push(p);
                            }
                        }
                        Some(OwnedValue::Object(fields)) => {
                            if fields.has_shadows() {
                                return None;
                            }
                            let tree_node = tree.and_then(|t| {
                                comment_tree_at_path(t, &path_steps_to_tree_steps(&prefix)?)
                            });
                            if tree_node.is_some_and(|n| n.meta().merge_record().is_some()) {
                                return None;
                            }
                            let merge = tree_node.is_some_and(is_tree_merge_key);
                            for k in fields.keys() {
                                if !(k == "<<" && merge) {
                                    let mut p = prefix.clone();
                                    p.push(PathStep::Key(k.to_owned()));
                                    out.push(p);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Expr::Builtin(Builtin::Select(cond)) => {
                if !is_pure_target_expr(cond) {
                    return None;
                }
                for p in prefixes {
                    if read_owned_at(doc, &p)
                        .and_then(|node| evaluate_input_quiet(node, cond))?
                        .iter()
                        .any(OwnedValue::is_truthy)
                    {
                        out.push(p);
                    }
                }
            }
            Expr::IndexExpr { target, key } => {
                if expr.spelled_int_bracket().is_some() || !is_pure_target_expr(key) {
                    return None;
                }
                for prefix in prefixes {
                    let idx_vals = evaluate_input_quiet(read_owned_at(doc, &prefix)?, key)?;
                    let base = if matches!(**target, Expr::Identity) {
                        vec![prefix]
                    } else {
                        step(target, ctx, vec![prefix])?
                    };
                    if idx_vals.is_empty() {
                        out.extend(step(&Expr::Iterate, ctx, base)?);
                        continue;
                    }
                    for b in base {
                        let node = read_owned_at(doc, &b);
                        let merged = tree
                            .and_then(|t| comment_tree_at_path(t, &path_steps_to_tree_steps(&b)?))
                            .is_some_and(|n| {
                                n.meta().merge_record().is_some() || is_tree_merge_key(n)
                            });
                        for iv in &idx_vals {
                            let step = match (node, iv) {
                                (Some(OwnedValue::Object(fs)), OwnedValue::String(k))
                                    if !fs.has_shadows() && !merged =>
                                {
                                    PathStep::Key(k.to_string())
                                }
                                (
                                    Some(OwnedValue::Array(items)),
                                    OwnedValue::Int(i)
                                    | OwnedValue::NumberLiteral(NumberRepr::Int(i), _),
                                ) => PathStep::Index(if *i >= 0 {
                                    *i
                                } else {
                                    resolve_index(*i, items.len())? as i64
                                }),
                                (node, iv)
                                    if node.is_none_or(OwnedValue::is_null) && iv.is_null() =>
                                {
                                    continue;
                                }
                                _ => return None,
                            };
                            let mut p = b.clone();
                            p.push(step);
                            out.push(p);
                        }
                    }
                }
            }
            _ => return None,
        }
        Some(out)
    }
    step(expr, (doc, tree, for_copy), vec![Vec::new()])
}

/// Collect static navigation reads from an assignment RHS, including inside array/object
/// constructions and commas, for [`safe_target_prefix`] overlap checks (#2505).
fn rhs_nav_reads<'e>(expr: &'e Expr, out: &mut Vec<Vec<TreeStep<'e>>>) {
    match expr {
        Expr::Paren(e) | Expr::Optional(e) | Expr::Array(e) => rhs_nav_reads(e, out),
        Expr::Comma(xs) => xs.iter().for_each(|x| rhs_nav_reads(x, out)),
        Expr::Object(es) => es.iter().for_each(|e| rhs_nav_reads(&e.value, out)),
        Expr::Literal(_) => {}
        _ => {
            if let Some(steps) = static_nav_steps(expr) {
                out.push(steps);
            }
        }
    }
}

/// Number of leading targets safe to update from a snapshot read of `reads`: stops after the
/// first target overlapping a different read path (`.m[] = .m.a.k?` vs `.[] = .a`).
pub(super) fn safe_target_prefix(
    targets: &[Vec<TreeStep<'_>>],
    reads: &[Vec<TreeStep<'_>>],
) -> usize {
    let rps: Vec<Vec<MetaPathStep>> = reads.iter().map(|r| meta_path_of(r)).collect();
    targets
        .iter()
        .position(|t| {
            let tm = meta_path_of(t);
            rps.iter()
                .any(|rm| *rm != tm && meta_paths_overlap(rm, &tm))
        })
        .map_or(targets.len(), |i| i + 1)
}

/// Resolve an assignment target (iterated/filtered/computed or static/negative-index) into
/// concrete paths.
pub(super) fn resolve_stage_targets(
    path_expr: &Expr,
    doc: Option<&OwnedValue>,
    tree: Option<&CommentTree>,
    for_copy: bool,
) -> Option<(Vec<Vec<PathStep>>, bool)> {
    if has_dynamic_target(path_expr) {
        return Some((
            expand_iterated_targets(path_expr, doc?, tree, for_copy)?,
            true,
        ));
    }
    let resolved = doc.and_then(|v| resolve_static_steps(path_expr, v, for_copy));
    let paths = static_nav_targets(resolved.as_ref().unwrap_or(path_expr), for_copy)?
        .iter()
        .map(|s| tree_steps_to_path_steps(s))
        .collect();
    Some((paths, false))
}

/// Resolve spelled keys and negative indices in every static-navigation leaf of `value_expr`
/// against `stage_value` so reads against `work` use the stage's true array lengths rather than
/// `work`'s potentially stale ones (#5249). When a negative index cannot be resolved (out of bounds
/// or `stage_value` is unknown), replace that leaf with `empty` so it reads no stale alias.
fn resolve_rhs_against_value(value_expr: &Expr, stage_value: Option<&OwnedValue>) -> Expr {
    rewrite_rhs_nav_expr(value_expr, &|leaf| {
        let resolved = stage_value.and_then(|v| resolve_static_steps(leaf, v, false));
        let candidate = resolved.as_ref().unwrap_or(leaf);
        if has_negative_index(candidate) {
            Some(Expr::Builtin(Builtin::Empty))
        } else {
            resolved
        }
    })
}

/// [`propagate_assign_alias_marks`] for a chain that includes one or more `+=`/`-=` stages and no
/// `del` (#5249): replays alias marks and document values in stage order so each `+=`/`-=` knows
/// whether its target was absent, `null`, a sequence or a mapping when that stage ran, and later
/// stages see the marks earlier ones placed or cleared.
fn propagate_assign_alias_marks_with_compound(
    stages: Vec<AliasMarkStage<'_>>,
    pristine_value: &OwnedValue,
    pristine_tree: &CommentTree,
    tree: &mut CommentTree,
) {
    if let [AliasMarkStage::CompoundAssign(op, path_expr, value_expr)] = stages.as_slice() {
        let Some((path_targets, _)) =
            resolve_stage_targets(path_expr, Some(pristine_value), Some(pristine_tree), false)
        else {
            return;
        };
        let writes = resolve_compound_alias_writes(
            op,
            &path_targets,
            value_expr,
            pristine_value,
            pristine_tree,
        );
        apply_compound_alias_writes(&writes, false, tree);
        return;
    }

    let mut cur_value: Option<OwnedValue> = Some(pristine_value.clone());
    let mut work = pristine_tree.clone();
    let mut work_desynced = false;

    for stage in stages {
        match stage {
            AliasMarkStage::Assign(path_expr, value_expr) => {
                let spelled = cur_value
                    .is_none()
                    .then(|| resolve_spelled_brackets(path_expr, pristine_value, false))
                    .flatten();
                let Some((path_targets, iterated)) = resolve_stage_targets(
                    spelled.as_ref().unwrap_or(path_expr),
                    cur_value.as_ref(),
                    (!work_desynced).then_some(&work),
                    false,
                ) else {
                    cur_value = None;
                    work_desynced = true;
                    continue;
                };
                let targets: Vec<Vec<TreeStep<'_>>> = path_targets
                    .iter()
                    .filter_map(|p| path_steps_to_tree_steps(p))
                    .collect();
                let targets_len = targets.len();
                let resolved_rhs = resolve_rhs_against_value(value_expr, cur_value.as_ref());
                let safe_count = if targets_len > 1 {
                    let mut reads = Vec::new();
                    rhs_nav_reads(&resolved_rhs, &mut reads);
                    if reads.is_empty() {
                        targets_len
                    } else {
                        safe_target_prefix(&targets, &reads)
                    }
                } else {
                    targets_len
                };
                let active_targets = &targets[..safe_count];
                let (source, slots, read_present) = if !work_desynced {
                    let read_node = last_read_node(&work, &resolved_rhs);
                    let source = read_node.filter(|node| contains_alias_mark(node)).cloned();
                    let slots: Option<Vec<(Vec<PathStep>, CommentTree)>> =
                        construction_alias_slots(&work, &resolved_rhs).map(|found| {
                            found
                                .into_iter()
                                .map(|(steps, node)| {
                                    (tree_steps_to_path_steps(&steps), node.clone())
                                })
                                .collect()
                        });
                    (source, slots, read_node.is_some())
                } else if !is_rhs_tree_read(value_expr) {
                    (None, None, false)
                } else {
                    cur_value = None;
                    continue;
                };
                let no_alias = source.is_none() && slots.is_none();
                let clear_all = no_alias
                    && (read_present
                        || is_closed_literal(value_expr)
                        || matches!(strip_parens(value_expr), Expr::Arithmetic { .. }));
                let opaque_rhs = no_alias && !clear_all && !is_static_read(&resolved_rhs);
                let eff_len = if clear_all {
                    1
                } else if iterated {
                    0
                } else {
                    targets_len
                };
                let writes_shared = writes_through_pristine_alias(&work, &targets);
                if safe_count < targets_len || (targets_len > 0 && opaque_rhs) {
                    work_desynced = true;
                }
                if !work_desynced {
                    apply_resolved_alias_marks(
                        active_targets,
                        eff_len,
                        source.as_ref(),
                        slots.as_deref(),
                        true,
                        &mut work,
                    );
                }
                apply_resolved_alias_marks(
                    active_targets,
                    eff_len,
                    source.as_ref(),
                    slots.as_deref(),
                    clear_all,
                    tree,
                );
                if cur_value.as_mut().is_some_and(|v| {
                    safe_count < targets_len
                        || writes_shared
                        || !advance_owned_assign(v, &path_targets, value_expr)
                }) {
                    cur_value = None;
                }
            }
            AliasMarkStage::CompoundAssign(op, path_expr, value_expr) => {
                let Some(mut v) = cur_value.take() else {
                    work_desynced = true;
                    continue;
                };
                let path_targets = resolve_stage_targets(
                    path_expr,
                    Some(&v),
                    (!work_desynced).then_some(&work),
                    false,
                )
                .map(|(p, _)| p)
                .or_else(|| {
                    matches!(strip_parens(path_expr), Expr::Identity).then(|| vec![Vec::new()])
                });
                let Some(path_targets) = path_targets else {
                    work_desynced = true;
                    continue;
                };
                let targets: Vec<Vec<TreeStep<'_>>> = path_targets
                    .iter()
                    .filter_map(|p| path_steps_to_tree_steps(p))
                    .collect();
                let writes_shared = writes_through_pristine_alias(&work, &targets);
                if !work_desynced {
                    let resolved_rhs = resolve_rhs_against_value(value_expr, Some(&v));
                    let writes =
                        resolve_compound_alias_writes(op, &path_targets, &resolved_rhs, &v, &work);
                    apply_compound_alias_writes(&writes, true, &mut work);
                    apply_compound_alias_writes(&writes, false, tree);
                }
                if !writes_shared && advance_owned_compound(&mut v, op, &path_targets, value_expr) {
                    cur_value = Some(v);
                }
            }
            AliasMarkStage::Other | AliasMarkStage::Del(_) | AliasMarkStage::UnknownDel => {
                cur_value = None;
                work_desynced = true;
            }
        }
    }
}

/// The node an assignment's right side leaves in its target, when it is static navigation or a
/// comma of it: a target takes each result in turn, so the last member that names a node wins
/// and one that names none (a key the tree lacks) is skipped (`.c = (.a, .b)` keeps `.b`'s alias,
/// #5249). `None` for a comma with a member that is not static navigation.
fn last_read_node<'t>(node: &'t CommentTree, expr: &Expr) -> Option<&'t CommentTree> {
    match expr {
        Expr::Paren(inner) => last_read_node(node, inner),
        Expr::Comma(items) => items.iter().rev().find_map(|item| {
            match last_read_node(node, item) {
                Some(found) => Some(Some(found)),
                // An absent static read yields nothing; anything else is not known.
                None if is_static_read(item) => None,
                None => Some(None),
            }
        })?,
        _ => nav_node(node, expr),
    }
}

/// Whether `expr` is static navigation, or a comma or parenthesis of it.
pub(super) fn is_static_read(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => is_static_read(inner),
        Expr::Comma(items) => items.iter().all(is_static_read),
        // `nav_node` also reads a negative index, which `static_nav_steps` declines, and a spelled
        // integer key, which only the node can name (#7999).
        Expr::Index { .. } => true,
        _ => match expr.spelled_int_bracket() {
            Some((target, ..)) => matches!(target, Expr::Identity) || is_static_read(target),
            None => static_nav_steps(expr).is_some(),
        },
    }
}

/// The node `expr` reads from `node` when `expr` is static navigation, like [`static_nav_steps`]
/// but walking the comment tree itself so a negative index can count from the end of the array
/// it lands on (`.b[-1]`, #2505).
fn nav_node<'t>(node: &'t CommentTree, expr: &Expr) -> Option<&'t CommentTree> {
    match expr {
        Expr::Field(name) => match node {
            CommentTree::Object(_, fields, _) => fields.get(name.as_str()),
            _ => None,
        },
        Expr::Index { idx, .. } => match node {
            CommentTree::Array(_, items) => {
                let i = match usize::try_from(*idx) {
                    Ok(i) => i,
                    Err(_) => items
                        .len()
                        .checked_sub(usize::try_from(idx.unsigned_abs()).ok()?)?,
                };
                items.get(i)
            }
            _ => None,
        },
        Expr::IndexExpr { .. } => {
            // #7999: a spelled integer key is the field of its text on a mapping and the index of
            // its value on a sequence.
            let (target, name, idx) = match expr.literal_bracket_key() {
                Some((target, name)) => (target, name, None),
                None => {
                    let (target, idx, text) = expr.spelled_int_bracket()?;
                    (target, text, Some(idx))
                }
            };
            let base = if matches!(target, Expr::Identity) {
                node
            } else {
                nav_node(node, target)?
            };
            match (base, idx) {
                (CommentTree::Object(_, fields, _), _) => fields.get(name),
                (CommentTree::Array(..), Some(idx)) => nav_node(base, &Expr::index(idx)),
                _ => None,
            }
        }
        Expr::Paren(inner) | Expr::Optional(inner) => nav_node(node, inner),
        Expr::Pipe(stages) => stages
            .iter()
            .try_fold(node, |current, stage| nav_node(current, stage)),
        _ => None,
    }
}

/// The slots of a construction (`[.b, .c]`, `{"z": .b}`, nested) that hold a node with an alias
/// mark in `tree`: each slot's steps under the constructed value and the node it reads (#5249).
/// `None` when `expr` is not a construction, or when a member could yield a number of outputs the
/// slot index cannot be known for (`[.b[]]`, a dynamic key, a read of a key the tree lacks); a
/// literal fills a slot but carries no mark.
fn construction_alias_slots<'t, 'e>(
    tree: &'t CommentTree,
    expr: &'e Expr,
) -> Option<Vec<(Vec<TreeStep<'e>>, &'t CommentTree)>> {
    fn member<'t, 'e>(
        tree: &'t CommentTree,
        expr: &'e Expr,
        prefix: &[TreeStep<'e>],
        out: &mut Vec<(Vec<TreeStep<'e>>, &'t CommentTree)>,
    ) -> Option<()> {
        match expr {
            Expr::Paren(inner) => member(tree, inner, prefix, out),
            Expr::Array(_) | Expr::Object(_) => {
                out.extend(construction_alias_slots_under(tree, expr, prefix)?);
                Some(())
            }
            Expr::Literal(_) => Some(()),
            _ => {
                if let Some(src) = nav_node(tree, expr) {
                    if contains_alias_mark(src) {
                        out.push((prefix.to_vec(), src));
                    }
                    Some(())
                } else {
                    // An absent key read is empty in yq (`[.nope, .b]` has one element), so a
                    // member the tree cannot find shifts every slot after it: not known.
                    None
                }
            }
        }
    }
    fn construction_alias_slots_under<'t, 'e>(
        tree: &'t CommentTree,
        expr: &'e Expr,
        prefix: &[TreeStep<'e>],
    ) -> Option<Vec<(Vec<TreeStep<'e>>, &'t CommentTree)>> {
        let mut out = Vec::new();
        match expr {
            Expr::Paren(inner) => return construction_alias_slots_under(tree, inner, prefix),
            Expr::Array(inner) => {
                let items: &[Expr] = match &**inner {
                    Expr::Comma(items) => items,
                    one => std::slice::from_ref(one),
                };
                for (i, item) in items.iter().enumerate() {
                    let mut at = prefix.to_vec();
                    at.push(TreeStep::Index(i));
                    member(tree, item, &at, &mut out)?;
                }
            }
            Expr::Object(entries) => {
                for entry in entries {
                    let ObjectKey::Literal(key) = &entry.key else {
                        return None;
                    };
                    let mut at = prefix.to_vec();
                    at.push(TreeStep::Key(key.as_str()));
                    out.retain(|(path, _)| !path.starts_with(&at));
                    member(tree, &entry.value, &at, &mut out)?;
                }
            }
            _ => return None,
        }
        Some(out)
    }
    construction_alias_slots_under(tree, expr, &[])
}

/// [`static_nav_steps`] for an assignment's target, which may also be a comma of such paths
/// (`(.c, .d) = .b`, #2505): every branch names a node the write sets. For the comment and quoting
/// copy (`for_copy`), a literal branch names no path and is passed over, as yq's write passes over
/// it (`(.c, 1) = .b` sets `.c` alone, #8071); the alias passes take no such comma.
pub(super) fn static_nav_targets(expr: &Expr, for_copy: bool) -> Option<Vec<Vec<TreeStep<'_>>>> {
    static_nav_targets_in(expr, for_copy, None)
}

/// [`static_nav_targets`], with a spelled integer key resolved against `doc` ([`static_nav_steps_in`]).
pub(super) fn static_nav_targets_in<'e>(
    expr: &'e Expr,
    for_copy: bool,
    doc: Option<&OwnedValue>,
) -> Option<Vec<Vec<TreeStep<'e>>>> {
    match expr {
        Expr::Comma(items) => {
            let mut targets = Vec::with_capacity(items.len());
            for item in items {
                if !(for_copy && matches!(item, Expr::Literal(_))) {
                    targets.extend(static_nav_targets_in(item, for_copy, doc)?);
                }
            }
            Some(targets)
        }
        Expr::Paren(inner) => static_nav_targets_in(inner, for_copy, doc),
        _ => static_nav_steps_in(expr, doc).map(|steps| vec![steps]),
    }
}

/// Whether `node` or anything under it is an `*alias` reference.
pub(super) fn contains_alias_mark(node: &CommentTree) -> bool {
    node.alias_name().is_some()
        || match node {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
            CommentTree::Array(_, items) => items.iter().any(contains_alias_mark),
            CommentTree::Object(_, fields, keys) => {
                fields.values().any(contains_alias_mark)
                    || keys
                        .values()
                        .any(|km| km.shadows().iter().any(contains_alias_mark))
            }
        }
}

/// Drop every `*alias` mark at or under `node`: the value a plain `=` replaced no longer holds
/// the node those marks named.
fn clear_alias_marks(node: &mut CommentTree) {
    if node.alias_name().is_some() {
        node.meta_mut().clear_alias_mark();
    }
    match node {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => items.iter_mut().for_each(clear_alias_marks),
        CommentTree::Object(_, fields, keys) => {
            fields.values_mut().for_each(clear_alias_marks);
            for km in keys.values_mut() {
                km.shadows_mut().iter_mut().for_each(clear_alias_marks);
            }
        }
    }
}

/// Copy each `*alias` mark under `src` onto the node at the same position under `dst`, growing
/// `dst` where the write left it without one. Marks only: the copy's comments and styles stay
/// whatever the reconciled tree gave it.
fn copy_alias_marks(src: &CommentTree, dst: &mut CommentTree) {
    if src.alias_name().is_some() {
        dst.meta_mut().copy_alias_from(src.meta());
    }
    match src {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => {
            for (i, item) in items.iter().enumerate() {
                if contains_alias_mark(item) {
                    if let Some(child) =
                        comment_tree_at_path_or_create_mut(dst, &[TreeStep::Index(i)])
                    {
                        copy_alias_marks(item, child);
                    }
                }
            }
        }
        CommentTree::Object(_, fields, keys) => {
            for (key, field) in fields.iter() {
                if contains_alias_mark(field) {
                    if let Some(child) =
                        comment_tree_at_path_or_create_mut(dst, &[TreeStep::Key(key.as_str())])
                    {
                        copy_alias_marks(field, child);
                    }
                }
            }
            for (key, km) in keys.iter() {
                for (ord, shadow) in km.shadows().iter().enumerate() {
                    if contains_alias_mark(shadow) {
                        if let Some(dst_shadow) = comment_tree_at_soundness_path_mut(
                            dst,
                            &[SoundnessStep::Shadow(key.as_str(), ord)],
                        ) {
                            copy_alias_marks(shadow, dst_shadow);
                        }
                    }
                }
            }
        }
    }
}
