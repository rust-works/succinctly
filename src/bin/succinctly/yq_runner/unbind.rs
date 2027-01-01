//! Rewriting an assignment chain with `as` bindings into one the presentation passes can read.

use super::*;

/// One assignment whose right side was a variable bound to a pristine node before a later stage
/// mutated or deleted that node (`.q as $v | .q = "new" | .d = $v`, #8742).
///
/// Deferred copies run after reconciliation and are evicted if a later stage writes over `target`
/// (e.g. `.q as $v | .q = "new" | .c = $v | .c = 5`, which still produces the right value without
/// copying stale presentation).
pub(super) struct PristineVarCopy {
    pub(super) target: Vec<MetaPathStep>,
    pub(super) source: Vec<MetaPathStep>,
    /// The anchor `source` names, where that node is an alias (#9135).
    pub(super) anchor: Option<Vec<MetaPathStep>>,
    /// Whether `target` was still untouched since the pristine document when this copy ran.
    pub(super) old_from_pristine: bool,
}

impl PristineVarCopy {
    /// Whether this copy of an alias still reads as its anchor does in `value`: a later write through
    /// the anchor or another alias changes both, and leaves the copy an alias (#9135).
    fn follows_anchor(&self, value: &OwnedValue) -> bool {
        self.anchor.as_ref().is_some_and(|anchor| {
            owned_value_at(value, anchor)
                .is_some_and(|held| owned_value_at(value, &self.target) == Some(held))
        })
    }
}

/// The result of resolving computed right sides and `as` bindings for the presentation passes.
pub(super) struct ResolvedAssignChain {
    pub(super) expr: Expr,
    pub(super) pristine_copies: Vec<PristineVarCopy>,
    /// `expr` before [`name_computed_targets`], where the filter has a `del` that may move items.
    pub(super) unnamed: Option<Expr>,
}

impl ResolvedAssignChain {
    /// The filter [`drop_replaced_tagged_text`] reads. It runs where the chain was not replayed by
    /// stage, and a named item may then be another one in the result, past a `del` (#9219).
    pub(super) fn drop_expr(&self) -> &Expr {
        self.unnamed.as_ref().unwrap_or(&self.expr)
    }
}

/// `expr` with computed value operands and `as` bindings resolved into static document reads for
/// the presentation passes (#5249, #8516, #8742).
///
/// Without `as`, only the first assignment of a pipe is resolved (`.c = (.b // 0)`,
/// `.c = (.a | select(true))`), because it reads the document as it came in. When the pipeline
/// contains one or more `as` bindings (at the start or part-way through), [`unbound_assign_chain`]
/// walks the chain stage by stage, tracking lexical bindings and document mutations so later
/// assignments reading bound variables or computed indices keep their source presentation too.
///
/// Without `as`, [`name_computed_targets`] also names the targets of an assignment to a computed
/// path (`.m[] = .z`), where the document has mis-tagged scalars to keep the text of (#9219).
pub(super) fn resolve_computed_assign_value(
    expr: &Expr,
    root: &OwnedValue,
    tree: &CommentTree,
    alias_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    int_keys: &[Vec<OwnedValue>],
    bail_on_mutation: bool,
) -> Option<ResolvedAssignChain> {
    if has_top_level_as(expr) {
        return unbound_assign_chain(expr, root, tree, alias_groups, int_keys, bail_on_mutation);
    }
    let valued = resolve_first_computed_assign_value(expr, root, tree);
    // Asked of the filter as written: a write in a right side is not in the read it resolves to.
    let named = (!bail_on_mutation && !has_unfollowed_write(expr))
        .then(|| name_computed_targets(valued.as_ref().unwrap_or(expr), root, tree))
        .flatten();
    let unnamed = (named.is_some() && may_move_items(expr))
        .then(|| valued.clone().unwrap_or_else(|| expr.clone()));
    named.or(valued).map(|expr| ResolvedAssignChain {
        expr,
        pristine_copies: Vec::new(),
        unnamed,
    })
}

/// The path and right side of `stage` where it is a write whose path is not static, leaving out
/// identity updates and sequence reshapes (`reconcile_presentation` needs `ArrayWriteShape` on
/// `analysed()` for exact-index reshapes).
fn computed_target(stage: &Expr) -> Option<(&Expr, &Expr)> {
    match strip_parens(stage) {
        Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. }
            if tagged_text_targets(path).is_none() =>
        {
            Some((path.as_ref(), value.as_ref()))
        }
        Expr::Update { path, filter }
            if tagged_text_targets(path).is_none()
                && !matches!(strip_parens(filter), Expr::Identity)
                && !ArrayWriteShape::of_reshape(filter).is_reshape() =>
        {
            Some((path.as_ref(), filter.as_ref()))
        }
        _ => None,
    }
}

/// `expr` with each write to a computed path (`.d[.n] = .z`, `.m[] = .z`, `.d[-1] |= "s"`,
/// `.d[.n] += .z`) rewritten as the same write to the nodes that path names (`.d[0] = .z`,
/// `(.m.t, .m.u) = .z`), so that the presentation passes follow it as they follow a static one
/// (#9219). Each path is read in the document the stages before it leave. Only for a document with
/// mis-tagged scalars, whose text those passes otherwise lose, and with no anchor or alias, through
/// which a write reaches nodes its path does not name. `None` where one of the paths cannot be told
/// ([`name_targets`]), and where more named items would make [`drop_replaced_tagged_text`] give up
/// text it keeps beside a computed path: next to `with(P; write)`, or to a key that counts from the
/// end (`.e["-1"] = 1`). `None` too for a target through `parent` beside a `del` that may move
/// items: the named chain puts the items' comments one off.
#[cold]
#[inline(never)]
fn name_computed_targets(expr: &Expr, root: &OwnedValue, tree: &CommentTree) -> Option<Expr> {
    let stages: &[Expr] = match strip_parens(expr) {
        Expr::Pipe(stages) => &stages[..],
        lone => std::slice::from_ref(lone),
    };
    let last = stages
        .iter()
        .rposition(|stage| computed_target(stage).is_some())?;
    let mut from_end =
        |e: &Expr| matches!(e, Expr::Field(key) if jq::yq_parse_int64(key).is_some_and(|i| i < 0));
    if !tree_has_any_mistagged_spelling(tree)
        || tree_has_anchor_or_alias(tree)
        || has_update_by_writes(expr)
        || (has_merge_write(expr) && may_move_items(expr))
        // The copy passes would read the named form where a `del` names its item by a string index.
        || (may_move_items(expr) && collect_copy_chain(expr).is_some())
        || jq::walk::any_subexpr(expr, &mut from_end)
        || (may_move_items(expr)
            && stages
                .iter()
                .filter_map(computed_target)
                .any(|(path, _)| reads_parent(path)))
    {
        return None;
    }
    // A chain is replayed by stage for no more targets than this (`chain_stages_of`).
    let most = if stages.len() == 1 { usize::MAX } else { 32 };
    let mut named = stages.to_vec();
    let mut doc = std::borrow::Cow::Borrowed(root);
    for (at, stage) in stages[..=last].iter().enumerate() {
        if let Some((path, value)) = computed_target(stage) {
            let target = name_targets(path, value, &doc, most, false)?;
            named[at] = retarget_write(stage, &mut |_| Some(target.clone()))?;
        }
        if at < last {
            if rereads_differently(stage) {
                return None;
            }
            let [next] = <[OwnedValue; 1]>::try_from(evaluate_input_quiet(&doc, stage)?).ok()?;
            doc = std::borrow::Cow::Owned(next);
        }
    }
    Some(Expr::pipe(named))
}

/// `expr` with each computed write written once for each node it names, beside a `del` (#9672).
///
/// Such a write's path is not static (`.[.K] = 5`, `.m[] += 1`), and the `del` may move a sequence's
/// items. The write analysis alone reads the result. With one write it cannot read, [`collect_write_targets`] names no target of the filter, the `del`'s
/// neither, and the items that stay take the comments of the slots they moved into. `None` where every
/// write can be read. A stage whose nodes cannot be told ([`name_targets`]) stays as it is: behind the
/// `del`, [`ChainStage::Rest`] still takes it.
#[cold]
#[inline(never)]
pub(super) fn name_writes_beside_del(
    expr: &Expr,
    root: &OwnedValue,
    int_keys: &[Vec<OwnedValue>],
) -> Option<Expr> {
    let moves_items = may_move_items(expr)
        || jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::DelPaths(_)));
    // An update that deletes moves items of its own (`with(.l[]; select(.x) | del(.))`).
    let mut updates_by_del = |e: &Expr| {
        matches!(e, Expr::Update { filter, .. } if jq::walk::contains_builtin(filter, |b| {
            matches!(b, Builtin::Del(_) | Builtin::DelPaths(_))
        }))
    };
    if !moves_items
        || jq::walk::any_subexpr(expr, &mut updates_by_del)
        || has_unfollowed_write(expr)
        || rereads_differently(expr)
    {
        return None;
    }
    let unread = |stage: &Expr| collect_write_targets(stage, None).is_none();
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let last = stages.iter().rposition(|stage| unread(stage))?;
    if collect_write_targets_with_aliases_and_int_keys(expr, Some(root), &[], int_keys).is_some() {
        return None;
    }
    let written_by = |stage: &Expr, doc: &OwnedValue| {
        let (path, value) = match strip_parens(stage) {
            Expr::Assign { path, value }
            | Expr::CompoundAssign { path, value, .. }
            | Expr::AlternativeAssign { path, value }
            | Expr::Update {
                path,
                filter: value,
            } => (path, value),
            _ => return None,
        };
        // A chain is replayed by stage for no more targets than this (`chain_stages_of`).
        name_targets(path, value, doc, 32, true)
    };
    let mut named = Vec::with_capacity(stages.len());
    let mut doc = std::borrow::Cow::Borrowed(root);
    for (at, stage) in stages.iter().enumerate() {
        let targets = if unread(stage) {
            written_by(stage, &doc)
        } else {
            None
        };
        match targets {
            Some(Expr::Comma(targets)) => {
                for target in targets {
                    named.push(retarget_write(stage, &mut |_| Some(target.clone()))?);
                }
            }
            Some(target) => named.push(retarget_write(stage, &mut |_| Some(target.clone()))?),
            None => named.push((*stage).clone()),
        }
        if at < last {
            let [next] = <[OwnedValue; 1]>::try_from(evaluate_input_quiet(&doc, stage)?).ok()?;
            doc = std::borrow::Cow::Owned(next);
        }
    }
    Some(Expr::pipe(named))
}

/// The static targets `path`, assigned `value`, names in `doc`. `None` where that is not certain to
/// be what the write reaches, or a static path would not say the same: a step that may read more
/// than values (`select(line_comment == "x")`: `doc` holds no presentation), a number naming a
/// mapping's key (`.m[.n]`, no string key), and a target around or inside another or the node
/// `value` reads (`.d[.n] = .d`), which the write changes under the copy. All targets have to be at
/// one depth, so that none can hold another, and no more than `most`. A path through `parent`
/// (`(.d[0] | parent) = .z`) is asked as [`parent_write_targets`] asks it, and one that then names a
/// key yq reads as no string (`.m[0]`) is left alone, since the value read back does not say which.
/// With `conditions`, a `select` that compares values is read too.
pub(super) fn name_targets(
    path: &Expr,
    value: &Expr,
    doc: &OwnedValue,
    most: usize,
    conditions: bool,
) -> Option<Expr> {
    let reads_more_than_values = jq::walk::any_subexpr(path, &mut |e| {
        let navigates = matches!(
            e,
            Expr::Identity
                | Expr::Field(_)
                | Expr::Index { .. }
                | Expr::IndexExpr { .. }
                | Expr::Iterate
                | Expr::Literal(_)
                | Expr::Arithmetic { .. }
                | Expr::Paren(_)
                | Expr::Optional(_)
                | Expr::Pipe(_)
                | Expr::Comma(_)
                | Expr::Builtin(Builtin::Parent | Builtin::ParentN(_))
        );
        let compares = matches!(
            e,
            Expr::Builtin(Builtin::Select(_))
                | Expr::Compare { .. }
                | Expr::And(..)
                | Expr::Or(..)
                | Expr::Not
        );
        !(navigates || conditions && compares)
    });
    if reads_more_than_values || strip_parens(path) == strip_parens(value) {
        return None;
    }
    let targets = if reads_parent(path) {
        parent_write_targets(path, doc).filter(|targets| {
            targets.iter().flatten().all(|step| match step {
                MetaPathStep::Key(key) => {
                    jq::yq_parse_int64(key).is_none()
                        && matches!(resolve_plain_yq(key), ResolvedScalar::Str)
                }
                MetaPathStep::Index(_) => true,
            })
        })?
    } else {
        let asked = Expr::Builtin(Builtin::Path(Box::new(path.clone())));
        evaluate_input_quiet(doc, &asked)?
            .iter()
            .map(|found| {
                let target = meta_path_from_value(found, doc)?;
                let keys_are_strings = matches!(found, OwnedValue::Array(steps)
                if steps.iter().zip(&target).all(|(step, named)| {
                    matches!(step, OwnedValue::String(_)) == matches!(named, MetaPathStep::Key(_))
                }));
                keys_are_strings.then_some(target)
            })
            .collect::<Option<Vec<_>>>()?
    };
    let depth = targets.first()?.len();
    let source = static_nav_steps(value).map(|steps| meta_path_of(&steps));
    let nested = |target: &Vec<MetaPathStep>| {
        target.len() != depth
            || source
                .as_ref()
                .is_some_and(|source| source.len() != depth && same_node_or_under(source, target))
    };
    if targets.len() > most || targets.iter().any(nested) {
        return None;
    }
    targets
        .iter()
        .map(|target| nav_expr_of(target))
        .collect::<Option<Vec<_>>>()
        .map(Expr::comma)
}

/// Whether `expr`'s top-level pipeline contains any `as` binding (at the start, part-way through a
/// pipe, or inside parentheses/optionals).
fn has_top_level_as(expr: &Expr) -> bool {
    match expr {
        Expr::As { .. } | Expr::YqAsWithOuter(_) => true,
        Expr::Paren(inner) | Expr::Optional(inner) => has_top_level_as(inner),
        Expr::Pipe(stages) => stages.iter().any(has_top_level_as),
        _ => false,
    }
}

/// Whether `stage` is a static-target `|=` / `with` whose filter is variable-free and contains no
/// deletions, escapes, or side-effecting / context-dependent builtins, so [`UnbindState::walk`]
/// can advance `cur_doc` past it (#9135).
fn is_var_free_update(stage: &Expr) -> bool {
    matches!(
        strip_parens(stage),
        Expr::Update { path, filter }
            if static_nav_targets(path, true).is_some()
                && writes_without_del(stage)
                && !has_unfollowed_write(stage)
                && !has_update_escape(filter)
                && !rereads_differently(filter)
                && !jq::walk::any_subexpr(filter, &mut |e| {
                    matches!(
                        e,
                        Expr::DefCall { .. }
                            | Expr::Builtin(
                                Builtin::Debug | Builtin::DebugMsg(_) | Builtin::Stderr
                            )
                    )
                })
    )
}

/// Whether `expr` contains a plain or spelled integer bracket (`[0]`, `[0x1]`, `[01]`), whose
/// key-vs-index resolution depends on the container kind in `cur_doc` (#7999, #8071, #9135).
fn has_int_bracket(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(e, Expr::Index { .. }) || e.spelled_int_bracket().is_some()
    })
}

fn container_kind(val: Option<&OwnedValue>) -> u8 {
    match val {
        Some(OwnedValue::Object(_)) => 1,
        Some(OwnedValue::Array(_)) => 2,
        _ => 0,
    }
}

/// Extract static mapping-key paths from a `del(...)` argument (single path or comma of paths).
fn collect_key_del_paths(expr: &Expr, out: &mut Vec<Vec<PathStep>>) -> bool {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) => collect_key_del_paths(inner, out),
        Expr::Comma(branches) => {
            !branches.is_empty() && branches.iter().all(|b| collect_key_del_paths(b, out))
        }
        _ => {
            let mut steps = Vec::new();
            let ok = static_path_steps(expr, &mut steps)
                && matches!(steps.last(), Some(PathStep::Key(_)));
            if ok {
                out.push(steps);
            }
            ok
        }
    }
}

/// Cheap O(AST) pre-check that every top-level stage of `expr` is one [`UnbindState::walk`] can
/// accept, so unsupported `as` queries bail out before cloning `root` or running any probe.
fn has_unbindable_shape(expr: &Expr) -> bool {
    match expr {
        Expr::Identity
        | Expr::Assign { .. }
        | Expr::CompoundAssign {
            op: AssignOp::Add | AssignOp::Sub | AssignOp::Mul(_),
            ..
        } => true,
        Expr::Update { filter, .. } => {
            matches!(strip_parens(filter), Expr::Var(_)) || is_var_free_update(expr)
        }
        Expr::Builtin(Builtin::Del(inner)) => collect_key_del_paths(inner, &mut Vec::new()),
        Expr::Paren(inner) | Expr::Optional(inner) | Expr::As { body: inner, .. } => {
            has_unbindable_shape(inner)
        }
        Expr::YqAsWithOuter(b) => has_unbindable_shape(&b.body),
        Expr::Pipe(stages) => stages.iter().all(has_unbindable_shape),
        _ => false,
    }
}

/// [`resolve_computed_assign_value`] for a chain with no `as` binding (#5249): resolves only the
/// first plain or `+=`/`-=` assignment when its value operand is a computed read of one node, a
/// construction containing such reads or slots only the document can count (#2505), or (for `=`) a
/// comma containing them.
fn resolve_first_computed_assign_value(
    expr: &Expr,
    root: &OwnedValue,
    tree: &CommentTree,
) -> Option<Expr> {
    match expr {
        Expr::Assign { path, value } => {
            let read = resolve_open_construction(path, value, root, tree)
                .or_else(|| resolve_assign_rhs(value, root, tree, true))?;
            Some(Expr::Assign {
                path: path.clone(),
                value: Box::new(read),
            })
        }
        Expr::CompoundAssign {
            op: op @ (AssignOp::Add | AssignOp::Sub),
            path,
            value,
        } => {
            let read = resolve_open_construction(path, value, root, tree)
                .or_else(|| resolve_assign_rhs(value, root, tree, false))?;
            Some(Expr::CompoundAssign {
                op: *op,
                path: path.clone(),
                value: Box::new(read),
            })
        }
        Expr::Paren(inner) => {
            resolve_first_computed_assign_value(inner, root, tree).map(Expr::paren)
        }
        Expr::Pipe(stages) => {
            let resolved = resolve_first_computed_assign_value(stages.first()?, root, tree)?;
            let mut stages = stages.to_vec();
            stages[0] = resolved;
            Some(Expr::pipe(stages))
        }
        _ => None,
    }
}

/// Resolve computed single-node reads on an assignment's right side, including inside array/object
/// constructions (`[(.b // 0)]`, `{"z": (.b | select(true))}`) and, when `allow_comma` is true,
/// comma right sides (`(.d, (.b // 0))`, #2505).
#[cold]
#[inline(never)]
fn resolve_assign_rhs(
    value: &Expr,
    root: &OwnedValue,
    tree: &CommentTree,
    allow_comma: bool,
) -> Option<Expr> {
    if static_nav_steps(value).is_some() {
        return None;
    }
    if may_name_a_node(value) {
        return static_read_of(value, root, tree);
    }
    match value {
        Expr::Paren(inner) => resolve_assign_rhs(inner, root, tree, allow_comma).map(Expr::paren),
        Expr::Array(_) | Expr::Object(_) => resolve_rhs_member(value, root, tree),
        Expr::Comma(items) if allow_comma => {
            let mut changed = false;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let should_try =
                    may_name_a_node(item) || matches!(strip_parens(item), Expr::Comma(_));
                if should_try {
                    if let Some(resolved) = resolve_assign_rhs(item, root, tree, true) {
                        out.push(resolved);
                        changed = true;
                        continue;
                    }
                }
                out.push(item.clone());
            }
            changed.then(|| Expr::comma(out))
        }
        _ => None,
    }
}

/// Resolve computed single-node reads inside an array or literal-keyed object construction member
/// without touching iterators (`.b[]`), commas, or dynamic keys (#2505).
#[cold]
#[inline(never)]
fn resolve_rhs_member(expr: &Expr, root: &OwnedValue, tree: &CommentTree) -> Option<Expr> {
    match expr {
        Expr::Paren(inner) => {
            if matches!(strip_parens(inner), Expr::Array(_) | Expr::Object(_)) {
                return resolve_rhs_member(inner, root, tree).map(Expr::paren);
            }
            if is_static_read(expr) || !is_single_node_read_shape(expr) {
                return None;
            }
            static_read_of(expr, root, tree)
        }
        Expr::Array(inner) => match inner.as_ref() {
            Expr::Comma(items) => {
                let mut changed = false;
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    if let Some(resolved) = resolve_rhs_member(item, root, tree) {
                        out.push(resolved);
                        changed = true;
                    } else {
                        out.push(item.clone());
                    }
                }
                changed.then(|| Expr::array(Expr::comma(out)))
            }
            one => resolve_rhs_member(one, root, tree).map(Expr::array),
        },
        Expr::Object(entries) => {
            if !entries
                .iter()
                .all(|entry| matches!(entry.key, ObjectKey::Literal(_)))
            {
                return None;
            }
            let mut changed = false;
            let mut out = Vec::with_capacity(entries.len());
            for entry in entries {
                if let Some(resolved) = resolve_rhs_member(&entry.value, root, tree) {
                    out.push(jq::ObjectEntry {
                        key: entry.key.clone(),
                        value: resolved,
                    });
                    changed = true;
                } else {
                    out.push(entry.clone());
                }
            }
            changed.then(|| Expr::object(out))
        }
        _ if !is_static_read(expr) && is_single_node_read_shape(expr) => {
            static_read_of(expr, root, tree)
        }
        _ => None,
    }
}

/// `value`, an array or object construction, with every slot spelled as one static read or literal
/// where only the document says how many there are (#2505): `[.l[], 3]` over a two-item `.l` is
/// `[.l[0], .l[1], 3]`, `{(.k): .b}` takes the key `.k` holds, and a read of a key the document
/// lacks, which yq leaves out, is dropped. The passes then place each node's alias as they do for
/// the construction written that way.
///
/// Computed reads of one node (`[(.b // 0)]`) are resolved on the way, as [`resolve_rhs_member`]
/// does. `None` when nothing needs spelling out, when a slot is none of those shapes, when `path`
/// is not static (each target would read what the last one wrote), or when the spelled-out
/// construction does not build the value the evaluator does.
///
/// A document without an alias is read too, for the comments, quoting and tags of its nodes (#9171),
/// and there a slot may be scalar arithmetic. `NAV | map(f)` is read as `[NAV[] | f]`
/// ([`map_as_construction`]).
#[cold]
#[inline(never)]
fn resolve_open_construction(
    path: &Expr,
    value: &Expr,
    root: &OwnedValue,
    tree: &CommentTree,
) -> Option<Expr> {
    let mapped = map_as_construction(value, tree);
    let built = mapped.as_ref().unwrap_or_else(|| strip_parens(value));
    if !matches!(built, Expr::Array(_) | Expr::Object(_)) || matches!(tree, CommentTree::Silent(_))
    {
        return None;
    }
    let targets = static_nav_targets(path, false)?;
    let doc = SpelledFrom {
        root,
        tree,
        aliases: contains_alias_mark(tree),
    };
    let mut opened = Opened::default();
    let [spelled] = <[Expr; 1]>::try_from(spell_out_construction(built, doc, &mut opened)?).ok()?;
    if !opened.any {
        // Only computed reads of one node were resolved, each checked as it was.
        return (spelled != *built).then_some(spelled);
    }
    // Asked of the write: only as a right side does `[.zz, .b]` leave the absent key out. Read by
    // itself it is `[null, 1]`, in yq too.
    let write = Expr::Assign {
        path: Box::new(path.clone()),
        value: Box::new(value.clone()),
    };
    let [written] = <[OwnedValue; 1]>::try_from(evaluate_input_quiet(root, &write)?).ok()?;
    let built = spelled_value(&spelled, doc)?;
    targets
        .iter()
        .all(|target| owned_value_at(&written, &meta_path_of(target)) == Some(&built))
        .then_some(spelled)
}

/// The most slots [`resolve_open_construction`] spells out in a document without an alias, and from
/// what a member builds in any: passes that read the result compare its slots with each other.
const MAX_SPELLED_SLOTS: usize = 1000;

/// What [`spell_out_construction`] did so far.
#[derive(Default)]
struct Opened {
    /// A slot changed.
    any: bool,
    /// The reads, literals and sums spelled.
    slots: usize,
}

/// The value of a spelled-out construction, each slot read in place: evaluating the construction
/// itself settles every sum in it over the whole document (#9171).
fn spelled_value(expr: &Expr, doc: SpelledFrom<'_>) -> Option<OwnedValue> {
    match expr {
        _ if is_closed_literal(expr) => eval_static_rhs_owned(doc.root, expr),
        Expr::Array(inner) => comma_items(inner)
            .into_iter()
            .map(|item| spelled_value(item, doc))
            .collect::<Option<Vec<_>>>()
            .map(|items| OwnedValue::Array(items.into())),
        Expr::Object(entries) => {
            let mut map = IndexMap::with_capacity(entries.len());
            for entry in entries {
                let ObjectKey::Literal(key) = &entry.key else {
                    return None;
                };
                map.insert(key.clone(), spelled_value(&entry.value, doc)?);
            }
            Some(OwnedValue::Object(map.into()))
        }
        Expr::Arithmetic { .. } => {
            scalar_arithmetic_node(expr, doc.root, doc.tree).map(|(sum, _)| sum)
        }
        read => eval_static_rhs_owned(doc.root, read),
    }
}

/// The document [`resolve_open_construction`] reads.
#[derive(Clone, Copy)]
struct SpelledFrom<'a> {
    root: &'a OwnedValue,
    tree: &'a CommentTree,
    /// `tree` holds an alias mark.
    aliases: bool,
}

/// `NAV | map(f)` as the construction `[NAV[] | f]` (#9171), which builds the same value. `None`
/// where [`reshape_presentation`] replays the `map`, and where the node at `NAV` has a style, tag or
/// comment of its own (or its key's), since `map` keeps the first two and a construction neither.
pub(super) fn map_as_construction(value: &Expr, tree: &CommentTree) -> Option<Expr> {
    if !matches!(strip_parens(value), Expr::Pipe(_))
        || reshape_presentation::assign_entries_rhs_supported(value)
    {
        return None;
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(value, &mut stages);
    let Some(Expr::Builtin(Builtin::Map(f))) = stages.pop() else {
        return None;
    };
    let mut steps = Vec::new();
    for stage in stages.iter().copied() {
        steps.extend(static_nav_steps(stage)?);
    }
    let plain = comment_tree_at_path(tree, &steps).is_none_or(|mapped| mapped.meta().is_empty());
    plain.then(|| {
        let mut members: Vec<Expr> = stages.into_iter().cloned().collect();
        members.push(Expr::Iterate);
        members.push((**f).clone());
        Expr::array(Expr::pipe(members))
    })
}

/// [`resolve_open_construction`] for one construction, setting `opened` where a slot changed. No
/// expression for a mapping whose every entry reads an absent key: yq builds nothing there.
fn spell_out_construction(
    expr: &Expr,
    doc: SpelledFrom<'_>,
    opened: &mut Opened,
) -> Option<Vec<Expr>> {
    match expr {
        Expr::Array(inner) => {
            // `[(.a, .b)]` fills two slots, which the passes do not look for under parentheses.
            opened.any |= array_literal_items(inner)
                .iter()
                .any(|item| matches!(strip_parens(item), Expr::Comma(_)));
            let mut slots = Vec::new();
            for item in comma_items(inner) {
                slots.extend(spell_out_member(item, doc, opened)?);
            }
            (!slots.is_empty()).then(|| vec![Expr::array(Expr::comma(slots))])
        }
        Expr::Object(entries) => {
            let mut out = Vec::with_capacity(entries.len());
            for entry in entries {
                let key = match &entry.key {
                    ObjectKey::Literal(key) => key.clone(),
                    ObjectKey::Expr(key) if is_pure_target_expr(key) => {
                        let keys = evaluate_input_quiet(doc.root, key)?;
                        let [OwnedValue::String(key)] = keys.as_slice() else {
                            return None;
                        };
                        // A literal key is a string's: a date's would be quoted.
                        if key.time_mark() != jq::TimeMark::Text && key_reads_as_non_string(key) {
                            return None;
                        }
                        opened.any = true;
                        key.to_string()
                    }
                    ObjectKey::Expr(_) | ObjectKey::Bare => return None,
                };
                let mut members = spell_out_member(strip_parens(&entry.value), doc, opened)?;
                // yq keeps the last of several results, merging mappings: not one node's copy.
                if members.len() > 1 {
                    return None;
                }
                if let Some(value) = members.pop() {
                    out.push(jq::ObjectEntry {
                        key: ObjectKey::Literal(key),
                        value,
                    });
                }
            }
            Some(if out.is_empty() {
                Vec::new()
            } else {
                vec![Expr::object(out)]
            })
        }
        _ => None,
    }
}

/// Split a member that builds or computes from the nodes it names (`.l[] | {"n": .n}`,
/// `.l[].n + 1`) into the navigation to those nodes and what it makes of each (#9171).
fn split_built_member(item: &Expr) -> Option<(Expr, Expr)> {
    if let Expr::Arithmetic {
        op, left, right, ..
    } = item
    {
        return is_closed_literal(right).then(|| {
            let made = Expr::arithmetic(*op, Expr::Identity, (**right).clone());
            ((**left).clone(), made)
        });
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(item, &mut stages);
    let made = stages.pop()?;
    let builds = matches!(
        made,
        Expr::Array(_) | Expr::Object(_) | Expr::Arithmetic { .. }
    );
    (builds && !stages.is_empty()).then(|| {
        let nodes = stages.into_iter().cloned().collect();
        (Expr::pipe(nodes), made.clone())
    })
}

/// `made`, a construction, arithmetic or navigation run on the node at `nav`, as the same thing run
/// on the document. A variable, and a navigation from one, is the same wherever it is read. `None`
/// for any other part, and for a key that is not spelled.
pub(super) fn made_at(made: &Expr, nav: &[Expr]) -> Option<Expr> {
    if is_closed_literal(made) || is_variable_read(made) {
        return Some(made.clone());
    }
    let at = |e: &Expr| made_at(e, nav);
    match made {
        Expr::Paren(inner) => at(inner),
        Expr::Array(inner) => at(inner).map(Expr::array),
        Expr::Comma(items) => items.iter().map(at).collect::<Option<_>>().map(Expr::comma),
        Expr::Object(entries) => entries
            .iter()
            .map(|entry| {
                matches!(entry.key, ObjectKey::Literal(_)).then_some(jq::ObjectEntry {
                    key: entry.key.clone(),
                    value: at(&entry.value)?,
                })
            })
            .collect::<Option<_>>()
            .map(Expr::object),
        Expr::Arithmetic {
            op, left, right, ..
        } => Some(Expr::arithmetic(*op, at(left)?, at(right)?)),
        _ => {
            let navigates = !jq::walk::any_subexpr(made, &mut |e| {
                !matches!(
                    e,
                    Expr::Identity
                        | Expr::Field(_)
                        | Expr::Index { .. }
                        | Expr::Iterate
                        | Expr::Pipe(_)
                        | Expr::Paren(_)
                )
            });
            navigates.then(|| {
                let mut stages = nav.to_vec();
                if !matches!(made, Expr::Identity) {
                    stages.push(made.clone());
                }
                Expr::pipe(stages)
            })
        }
    }
}

/// The slots one member of a construction fills, each a static read, a literal, a construction or,
/// in a document without an alias, scalar arithmetic on those reads.
fn spell_out_member(item: &Expr, doc: SpelledFrom<'_>, opened: &mut Opened) -> Option<Vec<Expr>> {
    let SpelledFrom {
        root,
        tree,
        aliases,
    } = doc;
    let closed = is_closed_literal(item);
    if !closed && matches!(item, Expr::Array(_) | Expr::Object(_)) {
        return spell_out_construction(item, doc, opened);
    }
    opened.slots += 1;
    if opened.slots > MAX_SPELLED_SLOTS && !aliases {
        return None;
    }
    if closed {
        return Some(vec![item.clone()]);
    }
    let holds = |steps: &[MetaPathStep]| owned_value_at(root, steps).is_some();
    if static_nav_steps(item).is_some_and(|steps| holds(&meta_path_of(&steps))) {
        return Some(vec![item.clone()]);
    }
    // yq compares an alias node itself in a `select`, not the value it stands for. A comma with a
    // literal branch is declined too: the literal is a result, but no path.
    let named = |nodes: &Expr| {
        let selects = aliases
            && jq::walk::any_subexpr(nodes, &mut |e| {
                matches!(e, Expr::Builtin(Builtin::Select(_)))
            });
        (!selects)
            .then(|| expand_iterated_targets(nodes, root, Some(tree), false))
            .flatten()
    };
    if matches!(item, Expr::Arithmetic { .. }) {
        if aliases {
            return None;
        }
        if scalar_arithmetic_node(item, root, tree).is_some() {
            return Some(vec![item.clone()]);
        }
    }
    if let Some((nodes, made)) = split_built_member(item) {
        opened.any = true;
        opened.slots -= 1;
        let mut slots = Vec::new();
        for path in named(&nodes)? {
            let steps = meta_path_of_path_steps(&path)?;
            if steps.is_empty() || !holds(&steps) {
                return None;
            }
            let nav = match nav_expr_of(&steps)? {
                Expr::Pipe(stages) => stages.to_vec(),
                step => vec![step],
            };
            let made = made_at(&made, &nav)?;
            // Arithmetic on an absent key is no arithmetic on a node, and would be split again.
            if matches!(made, Expr::Arithmetic { .. })
                && scalar_arithmetic_node(&made, root, tree).is_none()
            {
                return None;
            }
            slots.extend(spell_out_member(&made, doc, opened)?);
            if opened.slots > MAX_SPELLED_SLOTS {
                return None;
            }
        }
        return Some(slots);
    }
    let Some(paths) = named(item) else {
        return resolve_rhs_member(item, root, tree).map(|read| vec![read]);
    };
    opened.any = true;
    opened.slots += paths.len().saturating_sub(1);
    if opened.slots > MAX_SPELLED_SLOTS && !aliases {
        return None;
    }
    let mut reads = Vec::with_capacity(paths.len());
    for path in &paths {
        let steps = meta_path_of_path_steps(path)?;
        let held = (1..=steps.len())
            .take_while(|&n| holds(&steps[..n]))
            .count();
        let missing = &steps[held..];
        if missing.is_empty() {
            reads.push(nav_expr_of(&steps)?);
        } else if missing.iter().any(|s| matches!(s, MetaPathStep::Index(_))) {
            // yq leaves out an absent key, but reads an index past the end as a `null`.
            return None;
        }
    }
    Some(reads)
}

/// Whether `expr` can only name at most one document node (never an iterator, slice, or comma),
/// so resolving it inside a construction cannot change the construction's slot count (#2505).
#[cold]
#[inline(never)]
fn is_single_node_read_shape(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => is_single_node_read_shape(inner),
        Expr::Field(_) | Expr::Index { .. } | Expr::Identity => true,
        Expr::IndexExpr { .. } => expr
            .static_bracket_target()
            .is_some_and(is_single_node_read_shape),
        Expr::Alternative(left, right) => {
            is_single_node_read_shape(left)
                && (matches!(right.as_ref(), Expr::Literal(_)) || is_single_node_read_shape(right))
        }
        Expr::Pipe(stages) => stages.iter().all(|s| {
            is_single_node_read_shape(s) || matches!(s, Expr::Builtin(Builtin::Select(_)))
        }),
        _ => false,
    }
}

/// Static navigation expression for a non-empty [`MetaPathStep`] path.
pub(super) fn nav_expr_of(steps: &[MetaPathStep]) -> Option<Expr> {
    if steps.is_empty() {
        return None;
    }
    let navigation: Vec<Expr> = steps
        .iter()
        .map(|step| match step {
            MetaPathStep::Key(key) => Expr::Field(key.clone()),
            MetaPathStep::Index(idx) => Expr::Index {
                idx: *idx as i64,
                key: None,
            },
        })
        .collect();
    Some(if navigation.len() == 1 {
        navigation.into_iter().next()?
    } else {
        Expr::pipe(navigation)
    })
}

pub(super) fn meta_path_to_tree_steps(path: &[MetaPathStep]) -> Vec<TreeStep<'_>> {
    path.iter()
        .map(|step| match step {
            MetaPathStep::Key(k) => TreeStep::Key(k.as_str()),
            MetaPathStep::Index(i) => TreeStep::Index(*i),
        })
        .collect()
}

fn meta_path_to_path_steps(path: &[MetaPathStep]) -> Vec<PathStep> {
    path.iter()
        .map(|step| match step {
            MetaPathStep::Key(k) => PathStep::Key(k.clone()),
            MetaPathStep::Index(i) => PathStep::Index(*i as i64),
        })
        .collect()
}

pub(super) fn meta_paths_overlap(a: &[MetaPathStep], b: &[MetaPathStep]) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn owned_value_to_expr(value: &OwnedValue) -> Expr {
    jq::substitute_vars(&Expr::Var("v".to_string()), [("v", value)])
}

fn owned_path_to_meta_path(path: &[OwnedValue]) -> Option<Vec<MetaPathStep>> {
    path.iter()
        .map(|step| match step {
            OwnedValue::String(k) => Some(MetaPathStep::Key(k.to_string())),
            OwnedValue::Int(i) => usize::try_from(*i).ok().map(MetaPathStep::Index),
            _ => None,
        })
        .collect()
}

/// What one active `as` binding stands for at the point it ran in [`unbound_assign_chain`].
pub(super) struct BoundVar<'e> {
    pub(super) var: &'e str,
    /// Static path of the bound document node (`Some(vec![])` for root `.`), if any.
    pub(super) node_path: Option<Vec<MetaPathStep>>,
    /// Index into `UnbindState::mutated_paths` at the point `node_path` was bound.
    pub(super) bound_at: usize,
    /// Whether `node_path` came directly from a variable-free static navigation (or a copy of such
    /// a binding), matching `YqBindSlot::Live` in the evaluator (#9135).
    pub(super) direct_slot: bool,
    pub(super) absent_read: bool,
    pub(super) value: OwnedValue,
}

/// If `expr` is a navigation chain rooted at a variable (`$d.b`, `$d[0]`, `$d.a[$i]`, `$d[$k]`,
/// `($d).b`), return `(var_name, tail)` where `tail` is the same navigation rooted at `.`.
fn split_var_rooted_nav(expr: &Expr) -> Option<(&str, Expr)> {
    match strip_parens(expr) {
        Expr::Pipe(stages) => {
            let (first, rest) = stages.split_first()?;
            if rest.is_empty() {
                return None;
            }
            if let Expr::Var(name) = strip_parens(first) {
                let tail = if rest.len() == 1 {
                    rest[0].clone()
                } else {
                    Expr::pipe(rest.to_vec())
                };
                return Some((name.as_str(), tail));
            }
            let (name, head_tail) = split_var_rooted_nav(first)?;
            let mut combined = Vec::with_capacity(rest.len() + 1);
            combined.push(head_tail);
            combined.extend_from_slice(rest);
            Some((name, Expr::pipe(combined)))
        }
        Expr::IndexExpr { target, key } => {
            if let Expr::Var(name) = strip_parens(target) {
                return Some((
                    name.as_str(),
                    Expr::IndexExpr {
                        target: Box::new(Expr::Identity),
                        key: key.clone(),
                    },
                ));
            }
            let (name, target_tail) = split_var_rooted_nav(target)?;
            Some((
                name,
                Expr::IndexExpr {
                    target: Box::new(target_tail),
                    key: key.clone(),
                },
            ))
        }
        _ => None,
    }
}

/// Whether `expr` is a variable or fixed steps down from one (`$v`, `$d.b[0]`).
pub(super) fn is_variable_read(expr: &Expr) -> bool {
    matches!(strip_parens(expr), Expr::Var(_))
        || split_var_rooted_nav(expr).is_some_and(|(_, tail)| static_nav_steps(&tail).is_some())
}

/// What one assignment's right side resolved to in [`unbound_assign_chain`].
enum ResolvedRhs {
    /// Reads an absent node or yields nothing: no-op on existing targets (keeps aliases) and sets
    /// absent targets to `null`.
    Absent,
    /// Rewritten right side for the unbound chain.
    Expr(Expr),
    /// A variable bound to a pristine node at `source` that was later mutated or deleted before
    /// this assignment ran; emit `literal` in the unbound chain and defer copying from `pristine`.
    PristineCopy {
        literal: Expr,
        source: Vec<MetaPathStep>,
    },
}

/// What a plain `=` puts at its targets, for the unbinder's alias groups (#9009).
enum Rebound {
    /// A node the value builds: no alias.
    Built,
    /// The node at this position of the document.
    Read(Vec<MetaPathStep>),
}

/// What the unbinder knows of the evaluator's alias links (#9135).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupLinks {
    /// Each is in [`UnbindState::alias_groups`] or [`UnbindState::linked`].
    Known,
    /// As `Known`, after a write [`UnbindState::admit`] let pass: a write that would make them
    /// unknown gives the chain up, as that write did before.
    Admitted,
    /// A write went through a group, which `cur_doc` does not follow: no other write is read.
    Closed,
    /// The evaluator may have a link the unbinder does not know.
    Unknown,
}

/// Outcome of resolving a bare variable or variable-rooted navigation (`$v`, `$d.b`, `$d.a[$i]`).
enum VarNav {
    Absent,
    Node(Vec<MetaPathStep>, usize, OwnedValue),
}

pub(super) struct UnbindState<'a, 'e> {
    pub(super) tree: &'a CommentTree,
    pub(super) cur_doc: OwnedValue,
    /// The alias groups of the document as it came in.
    pub(super) document_groups: &'a [alias_identity::AliasGroup],
    pub(super) alias_groups: Vec<(Vec<MetaPathStep>, Vec<Vec<MetaPathStep>>)>,
    pub(super) links: GroupLinks,
    /// Positions outside `alias_groups` that took an alias after an earlier write (#9135).
    pub(super) linked: Vec<Vec<MetaPathStep>>,
    /// Whether any `del` stage has run: a copy of an anchor bound before it is not followed (#9135).
    pub(super) has_del: bool,
    pub(super) bail_on_mutation: bool,
    pub(super) live_int_keys: Vec<Vec<OwnedValue>>,
    pub(super) mutated_paths: Vec<Vec<MetaPathStep>>,
    pub(super) bindings: Vec<BoundVar<'e>>,
    pub(super) out_stages: Vec<Expr>,
    pub(super) pristine_copies: Vec<PristineVarCopy>,
    /// Unlinked copies from a pristine node, promoted to `pristine_copies` at the end of
    /// [`unbound_assign_chain`] if their source is later mutated and their target is not
    /// overwritten (#9135).
    pub(super) pending_unlinked_copies: Vec<PristineVarCopy>,
    /// Copies of a pristine alias, which [`Self::replace_aliases`] moves to `pristine_copies` once a
    /// later stage replaces or deletes that alias (#9135).
    pub(super) alias_copies: Vec<PristineVarCopy>,
    /// Whether a stage wrote below an alias in `pristine_copies`, which the evaluator does to its
    /// anchor: `cur_doc` and `mutated_paths` say nothing of that, so the chain is given up (#9135).
    pub(super) wrote_through_copy: bool,
    /// Whether a stage was followed by [`Self::resolve_iterated_target`]. The chain is then given up,
    /// as it was before #10149, where a deferred copy has a target written before it: that copy does
    /// not know what the target was, and would take its tag, quoting and block style away.
    pub(super) names_iterated: bool,
}

impl<'e> UnbindState<'_, 'e> {
    fn is_pristine(&self, path: &[MetaPathStep]) -> bool {
        !self
            .mutated_paths
            .iter()
            .any(|mutated| meta_paths_overlap(mutated, path))
    }

    fn was_mutated_before(&self, bound_at: usize, path: &[MetaPathStep]) -> bool {
        self.mutated_paths[..bound_at]
            .iter()
            .any(|mutated| meta_paths_overlap(mutated, path))
    }

    fn was_mutated_since(&self, bound_at: usize, path: &[MetaPathStep]) -> bool {
        self.mutated_paths[bound_at..]
            .iter()
            .any(|mutated| meta_paths_overlap(mutated, path))
    }

    fn pristine_source_for(&self, path: &[MetaPathStep]) -> Option<Vec<MetaPathStep>> {
        self.pristine_copies.iter().rev().find_map(|copy| {
            path.strip_prefix(copy.target.as_slice()).map(|rest| {
                let mut src = copy.source.clone();
                src.extend_from_slice(rest);
                src
            })
        })
    }

    /// The anchor that the alias at `path` of the document names, if there is one.
    fn anchor_of(&self, path: &[MetaPathStep]) -> Option<Vec<MetaPathStep>> {
        let is_path = |alias: &Vec<OwnedValue>| {
            alias.len() == path.len() && owned_path_to_meta_path(alias).as_deref() == Some(path)
        };
        let (anchor, _) = self
            .document_groups
            .iter()
            .find(|(_, aliases)| aliases.iter().any(is_path))?;
        owned_path_to_meta_path(anchor)
    }

    /// The copies of the node at `source` that a write leaves at `targets`, asked before that write
    /// is noted.
    fn copies_to(
        &self,
        source: &[MetaPathStep],
        targets: &[Vec<MetaPathStep>],
    ) -> Vec<PristineVarCopy> {
        let anchor = self.anchor_of(source);
        targets
            .iter()
            .map(|target| PristineVarCopy {
                target: target.clone(),
                source: source.to_vec(),
                anchor: anchor.clone(),
                old_from_pristine: self.is_pristine(target),
            })
            .collect()
    }

    /// Let a write or mapping-key `del` pass that replaces aliases whole after an earlier write
    /// (`.c as $v | .y = $v | del(.c)`, #9135). It reaches no other position, so the document and
    /// the links stay as known as they were: the aliases leave their groups, unless the write puts
    /// an alias of the same anchor back (`restores`). The passes read the finished document, where
    /// an earlier copy no longer finds its source, so each copy of such an alias is taken from the
    /// document as it came in. `false`, with nothing changed, for any other write, and where a
    /// position took an alias in a way no copy tells of: its alias mark would be lost.
    #[cold]
    #[inline(never)]
    fn replace_aliases(&mut self, targets: &[Vec<MetaPathStep>], restores: bool) -> bool {
        if self.ensure_can_write(targets, false).is_some()
            || self.ensure_can_write(targets, true).is_none()
            || self.overlaps_linked(targets)
        {
            return false;
        }
        let told = |position: &Vec<MetaPathStep>| {
            targets.contains(position)
                || self.is_pristine(position)
                || self
                    .alias_copies
                    .iter()
                    .chain(&self.pristine_copies)
                    .any(|copy| copy.target == *position)
        };
        let mut positions = self
            .alias_groups
            .iter()
            .flat_map(|(_, aliases)| aliases)
            .chain(&self.linked);
        if !positions.all(told) {
            return false;
        }
        if !restores {
            for (_, aliases) in &mut self.alias_groups {
                aliases.retain(|alias| !targets.contains(alias));
            }
        }
        let (replaced, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.alias_copies)
            .into_iter()
            .partition(|copy| targets.contains(&copy.source));
        self.pristine_copies.extend(replaced);
        self.alias_copies = kept;
        true
    }

    /// Whether `written` overlaps an anchor or an alias of the document; with `rebinds`, a write
    /// of exactly one alias position is not counted: it replaces the alias node itself, which
    /// reaches no other position (#9009).
    fn touches_alias_group(&self, written: &[MetaPathStep], rebinds: bool) -> bool {
        self.alias_groups.iter().any(|(anchor, aliases)| {
            meta_paths_overlap(written, anchor)
                || aliases.iter().any(|alias| {
                    !(rebinds && alias.as_slice() == written) && meta_paths_overlap(written, alias)
                })
        })
    }

    /// `UnbindState` runs before `alias_identity::enter` and does not mirror writes onto
    /// alias-group peers or `<<` merge targets, so any mutation on a merge-key document or
    /// overlapping an alias-group member bails out cleanly (#8742).
    fn ensure_can_mutate(&self, targets: &[Vec<MetaPathStep>]) -> Option<()> {
        self.ensure_can_write(targets, false)
    }

    /// What the filter's first write, a plain `=` of `value_expr` (resolved to `rhs`), puts at
    /// its targets, where the unbinder can tell it as the evaluator does (#9009): a closed
    /// literal, or a static read (`.b`, `$x` bound to a node), which `alias_identity` also reads at
    /// that position. `None` for anything else.
    ///
    /// After an earlier write, the evaluator leaves a variable's alias link as it was, so a read
    /// is told only where there is no link to keep (#9081): its node is no alias, holds none, and
    /// holds no anchor. Such a node, an anchor or a plain one, is copied, as yq copies it.
    /// A read of an alias position is told too where every target is still an alias of the same
    /// anchor (#9095): the write leaves the group as it was. Any other target (one the document
    /// lacks, or one an earlier write took out of the group) is linked by the evaluator alone
    /// (#9051): to join it here would refuse a later write through it (`.x = $v | .x.d = 9`).
    fn rebound_of(
        &self,
        value_expr: &Expr,
        rhs: &Expr,
        targets: &[Vec<MetaPathStep>],
    ) -> Option<Rebound> {
        let value = strip_parens(value_expr);
        let after_write = !self.mutated_paths.is_empty();
        if is_closed_literal(value) {
            return (!after_write).then_some(Rebound::Built);
        }
        let source = Self::static_source(value, rhs)?;
        let stays_in_group = || {
            self.alias_groups.iter().any(|(_, aliases)| {
                aliases.contains(&source) && targets.iter().all(|target| aliases.contains(target))
            })
        };
        (!after_write || !self.holds_link(&source) || stays_in_group())
            .then_some(Rebound::Read(source))
    }

    /// Whether the node at `source` is an alias or below one, or holds an alias or an anchor.
    fn holds_link(&self, source: &[MetaPathStep]) -> bool {
        self.alias_groups.iter().any(|(anchor, aliases)| {
            (anchor.len() > source.len() && anchor.starts_with(source))
                || aliases
                    .iter()
                    .any(|alias| meta_paths_overlap(alias, source))
        })
    }

    /// Whether `targets` is non-empty, pairwise disjoint, and disjoint from `source`.
    fn targets_disjoint_from(targets: &[Vec<MetaPathStep>], source: &[MetaPathStep]) -> bool {
        !targets.is_empty()
            && targets.iter().enumerate().all(|(at, target)| {
                !meta_paths_overlap(target, source)
                    && !targets[..at]
                        .iter()
                        .any(|other| meta_paths_overlap(other, target))
            })
    }

    /// Whether this write copies a node with no link to disjoint positions outside it, and the
    /// evaluator also detaches any alias target (#9039, #9135): a static read, a direct variable
    /// bound since the last write (`bound_at == mutated_paths.len()`), or a direct variable bound
    /// to an anchor at any time. The evaluator knows an anchor by its aliases, so one bound after a
    /// write has to have some left; a group gains none back while its links are known.
    fn copies_unlinked(
        &self,
        value_expr: &Expr,
        rebound: Option<&Rebound>,
        targets: &[Vec<MetaPathStep>],
    ) -> bool {
        let Some(Rebound::Read(source)) = rebound else {
            return false;
        };
        if self.links == GroupLinks::Unknown
            || self.holds_link(source)
            || !Self::targets_disjoint_from(targets, source)
        {
            return false;
        }
        match strip_parens(value_expr) {
            Expr::Var(name) => self.lookup(name).is_some_and(|binding| {
                binding.direct_slot
                    && (binding.bound_at == self.mutated_paths.len()
                        || (!self.has_del
                            && !self.was_mutated_since(binding.bound_at, source)
                            && self.alias_groups.iter().any(|(anchor, aliases)| {
                                anchor == source && (binding.bound_at == 0 || !aliases.is_empty())
                            })))
            }),
            value => static_nav_steps(value).is_some(),
        }
    }

    /// The position the bare variable or static navigation `value` reads, resolved to `rhs`.
    fn static_source(value: &Expr, rhs: &Expr) -> Option<Vec<MetaPathStep>> {
        let reads = static_nav_steps(value).is_some() || matches!(value, Expr::Var(_));
        Some(meta_path_of(
            &reads.then(|| static_nav_steps(rhs)).flatten()?,
        ))
    }

    /// The non-alias document position a plain `=` reads, where it touches neither an alias group
    /// nor a linked position nor any target (#9135).
    fn non_alias_read(
        &self,
        value_expr: &Expr,
        rhs: &Expr,
        targets: &[Vec<MetaPathStep>],
    ) -> Option<Vec<MetaPathStep>> {
        let source = Self::static_source(strip_parens(value_expr), rhs)?;
        let disjoint = !self.touches_alias_group(&source, false)
            && !self
                .linked
                .iter()
                .any(|linked| meta_paths_overlap(linked, &source))
            && targets
                .iter()
                .all(|target| !meta_paths_overlap(target, &source));
        disjoint.then_some(source)
    }

    /// The alias a plain `=` reads whole, where neither it nor another target overlaps a target: the
    /// evaluator then links each target to the anchor of that alias, and nothing else (#9135).
    fn alias_read(
        &self,
        value_expr: &Expr,
        rhs: &Expr,
        targets: &[Vec<MetaPathStep>],
    ) -> Option<Vec<MetaPathStep>> {
        let source = Self::static_source(strip_parens(value_expr), rhs)?;
        let disjoint = Self::targets_disjoint_from(targets, &source);
        let aliased = || {
            self.alias_groups
                .iter()
                .any(|(_, aliases)| aliases.contains(&source))
        };
        (disjoint && aliased()).then_some(source)
    }

    fn overlaps_linked(&self, targets: &[Vec<MetaPathStep>]) -> bool {
        targets.iter().any(|target| {
            self.linked
                .iter()
                .any(|linked| meta_paths_overlap(linked, target))
        })
    }

    /// Whether a target is, holds or lies below a position outside `alias_groups` that took an alias
    /// (#9135). yq refuses a merge at such a node or replaces it, and the evaluator detaches it, so
    /// neither the alias nor its comment can be told from the copy (#2651).
    fn overlaps_copied_alias(&self, targets: &[Vec<MetaPathStep>]) -> bool {
        self.overlaps_linked(targets)
            || self.pristine_copies.iter().any(|copy| {
                copy.anchor.is_some()
                    && targets
                        .iter()
                        .any(|target| meta_paths_overlap(target, &copy.target))
            })
    }

    fn overlaps_pending(&self, targets: &[Vec<MetaPathStep>]) -> bool {
        targets.iter().any(|target| {
            self.pending_unlinked_copies
                .iter()
                .any(|copy| meta_paths_overlap(&copy.target, target))
        })
    }

    /// Admit a write or mapping-key `del` in `Known`, `Admitted`, or `Closed`: redirect targets
    /// strictly below an anchor or alias onto the anchor, reject targets overlapping `linked` or
    /// `pending_unlinked_copies` in `Admitted`/`Closed`, and transition `Admitted` to `Closed`
    /// (#9135). Returns `Some(redirected)`.
    #[cold]
    #[inline(never)]
    fn admit_or_close(
        &mut self,
        resolved_path: &mut Expr,
        targets: &mut [Vec<MetaPathStep>],
        rebinds: bool,
        forget_known: bool,
        check_kinds: bool,
    ) -> Option<bool> {
        let over_linked = self.overlaps_linked(targets);
        if self.ensure_can_write(targets, rebinds).is_none() {
            if over_linked {
                return None;
            }
            return self.redirect_group_targets(resolved_path, targets, check_kinds);
        }
        match self.links {
            GroupLinks::Known | GroupLinks::Unknown => {
                if forget_known || over_linked {
                    self.forget_links()?;
                }
            }
            GroupLinks::Admitted | GroupLinks::Closed => {
                if over_linked || self.overlaps_pending(targets) {
                    return None;
                }
                self.links = GroupLinks::Closed;
            }
        }
        Some(false)
    }

    fn matches_live_int_key(&self, steps: &[PathStep]) -> bool {
        !self.live_int_keys.is_empty()
            && path_steps_as_values(steps).is_some_and(|vals| {
                self.live_int_keys
                    .iter()
                    .any(|entry| path_matches_live_int_key(&vals, entry))
            })
    }

    /// Note a write that may link a position the unbinder does not know. `None` after a write that
    /// [`Self::admit`] let pass: the chain is given up, as it was at that write before #9135.
    fn forget_links(&mut self) -> Option<()> {
        match self.links {
            GroupLinks::Known | GroupLinks::Unknown => {
                self.links = GroupLinks::Unknown;
                Some(())
            }
            GroupLinks::Admitted | GroupLinks::Closed => None,
        }
    }

    /// Let a write that [`Self::ensure_can_write`] refuses pass where every write so far kept the
    /// alias links known, so that `cur_doc` and the links are the evaluator's (#9135):
    /// - a copy of `alias` onto aliases of the same anchor and positions outside every group, which
    ///   all join the group;
    /// - a scalar literal (plain `=` or `+=`/`-=`) or static non-alias read strictly below group
    ///   positions, with each alias-prefixed target redirected to its anchor. `cur_doc` does not
    ///   follow it to the group's other positions, so `links` becomes [`GroupLinks::Closed`].
    #[cold]
    #[inline(never)]
    fn admit(
        &mut self,
        resolved_path: &mut Expr,
        targets: &mut [Vec<MetaPathStep>],
        alias: Option<Vec<MetaPathStep>>,
        rebound: &mut Option<Rebound>,
    ) -> Option<()> {
        if self.bail_on_mutation || self.links == GroupLinks::Unknown {
            return None;
        }
        if let Some(source) = alias {
            let (_, aliases) = self
                .alias_groups
                .iter()
                .find(|(_, aliases)| aliases.contains(&source))?;
            if !targets
                .iter()
                .all(|target| aliases.contains(target) || !self.touches_alias_group(target, false))
            {
                return None;
            }
            self.links = GroupLinks::Admitted;
            *rebound = Some(Rebound::Read(source));
            return Some(());
        }
        self.redirect_group_targets(resolved_path, targets, false)?;
        Some(())
    }

    /// Redirect every target strictly below an anchor or alias onto the anchor, closing
    /// [`Self::links`]. Returns `None` when any target sits at or above an anchor or alias, or
    /// writes inside an anchored node that holds a nested anchor or alias (#9135).
    #[cold]
    #[inline(never)]
    fn redirect_group_targets(
        &mut self,
        resolved_path: &mut Expr,
        targets: &mut [Vec<MetaPathStep>],
        check_kinds: bool,
    ) -> Option<bool> {
        if self.bail_on_mutation || self.links == GroupLinks::Unknown {
            return None;
        }
        let mut redirected = false;
        for written in &mut *targets {
            let mut replacement = None;
            for (anchor, aliases) in &self.alias_groups {
                let mut touched_any = false;
                for path in std::iter::once(anchor).chain(aliases) {
                    if !meta_paths_overlap(path, written) {
                        continue;
                    }
                    touched_any = true;
                    if path.len() >= written.len() {
                        return None;
                    }
                }
                if !touched_any {
                    continue;
                }
                // Of an anchored node that holds an alias or an anchor, the write may replace a
                // position that a group has under another name.
                let nested = |path: &Vec<MetaPathStep>| {
                    path.len() > anchor.len() && path.starts_with(anchor.as_slice())
                };
                if self
                    .alias_groups
                    .iter()
                    .any(|(other, aliases)| nested(other) || aliases.iter().any(nested))
                {
                    return None;
                }
                if let Some(alias_path) = aliases
                    .iter()
                    .find(|alias_path| written.starts_with(alias_path.as_slice()))
                {
                    let mut via_anchor = anchor.clone();
                    via_anchor.extend_from_slice(&written[alias_path.len()..]);
                    if check_kinds
                        && self.links == GroupLinks::Closed
                        && (alias_path.len()..written.len()).any(|p| {
                            container_kind(owned_value_at(&self.cur_doc, &written[..p]))
                                != container_kind(owned_value_at(
                                    &self.cur_doc,
                                    &via_anchor[..anchor.len() + p - alias_path.len()],
                                ))
                        })
                    {
                        return None;
                    }
                    replacement = Some(via_anchor);
                }
            }
            if let Some(via_anchor) = replacement {
                *written = via_anchor;
                redirected = true;
            }
        }
        if self.overlaps_pending(targets) {
            return None;
        }
        if redirected {
            *resolved_path = targets
                .iter()
                .map(|target| nav_expr_of(target))
                .collect::<Option<Vec<_>>>()
                .map(Expr::comma)?;
        }
        self.links = GroupLinks::Closed;
        Some(redirected)
    }

    /// After a plain `=` that put `rebound` at `targets`, as `alias_identity::sever_rebound` does:
    /// an alias target is detached, and a target that took an alias node joins its anchor's
    /// group (#9009).
    fn rebind_targets(&mut self, targets: &[Vec<MetaPathStep>], rebound: &Rebound) {
        let joins = match rebound {
            Rebound::Read(source) => self
                .alias_groups
                .iter()
                .position(|(_, aliases)| aliases.contains(source)),
            Rebound::Built => None,
        };
        for (idx, (_, aliases)) in self.alias_groups.iter_mut().enumerate() {
            if Some(idx) != joins {
                aliases.retain(|alias| !targets.contains(alias));
            }
        }
        if let Some(group) = joins {
            let (anchor, aliases) = &mut self.alias_groups[group];
            for target in targets {
                if target != anchor && !aliases.contains(target) {
                    aliases.push(target.clone());
                }
            }
        }
    }

    /// [`Self::ensure_can_mutate`] for a write that may replace an alias position whole: one whose
    /// [`Rebound`] is known (`rebinds`).
    fn ensure_can_write(&self, targets: &[Vec<MetaPathStep>], rebinds: bool) -> Option<()> {
        if self.bail_on_mutation
            || targets
                .iter()
                .any(|written| self.touches_alias_group(written, rebinds))
        {
            return None;
        }
        Some(())
    }

    fn note_mutation(&mut self, written: &[MetaPathStep]) {
        self.wrote_through_copy |= self.pristine_copies.iter().any(|copy| {
            copy.anchor.is_some()
                && written.len() > copy.target.len()
                && written.starts_with(&copy.target)
        });
        self.mutated_paths.push(written.to_vec());
        self.pristine_copies
            .retain(|copy| !meta_paths_overlap(&copy.target, written));
        self.pending_unlinked_copies
            .retain(|copy| !meta_paths_overlap(&copy.target, written));
        self.alias_copies
            .retain(|copy| !meta_paths_overlap(&copy.target, written));
    }

    fn lookup(&self, name: &str) -> Option<&BoundVar<'e>> {
        self.bindings.iter().rev().find(|b| b.var == name)
    }

    fn visible_var_subs(&self) -> Vec<(&str, &OwnedValue)> {
        let mut seen: Vec<&str> = Vec::new();
        let mut subs: Vec<(&str, &OwnedValue)> = Vec::new();
        for binding in self.bindings.iter().rev() {
            if !seen.contains(&binding.var) {
                seen.push(binding.var);
                if !binding.absent_read {
                    subs.push((binding.var, &binding.value));
                }
            }
        }
        subs
    }

    fn substitute_visible(&self, expr: &Expr) -> Expr {
        let subs = self.visible_var_subs();
        if subs.is_empty() {
            expr.clone()
        } else {
            jq::substitute_vars_yq(expr, subs)
        }
    }

    fn slice_tree(&self) -> Option<&CommentTree> {
        self.mutated_paths.is_empty().then_some(self.tree)
    }

    fn has_unbound_var(&self, expr: &Expr) -> bool {
        jq::walk::any_subexpr(
            expr,
            &mut |e| matches!(e, Expr::Var(name) if self.lookup(name).is_none()),
        )
    }

    fn resolve_static_nav_in_val(
        expr: &Expr,
        val: &OwnedValue,
    ) -> Option<(Vec<MetaPathStep>, Expr)> {
        let resolved = resolve_static_steps(expr, val, true);
        let named = resolved.as_ref().unwrap_or(expr);
        let steps = static_nav_steps_in(named, Some(val))?;
        let meta = meta_path_of(&steps);
        let nav = nav_expr_of(&meta)?;
        Some((meta, nav))
    }

    fn resolve_static_nav_in_cur(&self, expr: &Expr) -> Option<(Vec<MetaPathStep>, Expr)> {
        Self::resolve_static_nav_in_val(expr, &self.cur_doc)
    }

    /// Resolve a bare variable (`$v`) or variable-rooted navigation (`$d.b`, `$v.a`, `$d.a[$i]`)
    /// into [`VarNav::Node`], or [`VarNav::Absent`] when the bound var or member is absent.
    /// Returns `None` when `expr` is not rooted at a node-bound variable.
    fn resolve_var_nav(&self, expr: &Expr) -> Option<VarNav> {
        let stripped = strip_parens(expr);
        if let Expr::Var(name) = stripped {
            let binding = self.lookup(name)?;
            if binding.absent_read {
                return Some(VarNav::Absent);
            }
            let path = binding.node_path.as_ref()?;
            if path.is_empty() {
                return None;
            }
            return Some(VarNav::Node(
                path.clone(),
                binding.bound_at,
                binding.value.clone(),
            ));
        }
        let (var_name, tail) = split_var_rooted_nav(stripped)?;
        let binding = self.lookup(var_name)?;
        if binding.absent_read {
            return Some(VarNav::Absent);
        }
        let base_path = binding.node_path.as_ref()?;
        if self.has_unbound_var(&tail) {
            return None;
        }
        let sub_tail = self.substitute_visible(&tail);
        let rel_path = if let Some((rel, _)) =
            Self::resolve_static_nav_in_val(&sub_tail, &binding.value)
        {
            rel
        } else if may_name_a_node(&sub_tail)
            && !jq::walk::any_subexpr(
                &sub_tail,
                &mut |e| matches!(e, Expr::IndexExpr { key, .. } if !is_closed_literal(key)),
            )
        {
            let slice_tree = (base_path.is_empty() && binding.bound_at == 0).then_some(self.tree);
            static_read_path_of(&sub_tail, &binding.value, slice_tree)?
        } else {
            return None;
        };
        let Some(val) = owned_value_at(&binding.value, &rel_path) else {
            return Some(VarNav::Absent);
        };
        let mut full_path = base_path.clone();
        full_path.extend(rel_path);
        if full_path.is_empty() {
            return None;
        }
        Some(VarNav::Node(full_path, binding.bound_at, val.clone()))
    }

    fn bind_var(&mut self, bound_expr: &'e Expr, var: &'e str) -> Option<()> {
        if self.links == GroupLinks::Closed {
            return None;
        }
        let stripped = strip_parens(bound_expr);
        if let Expr::Var(src_name) = stripped {
            let src = self.lookup(src_name)?;
            // #8963: binding an absent/empty source to `$var` keeps any enclosing `$var`.
            if src.absent_read && self.lookup(var).is_some() {
                return Some(());
            }
            let cloned = BoundVar {
                var,
                node_path: src.node_path.clone(),
                bound_at: src.bound_at,
                direct_slot: src.direct_slot,
                absent_read: src.absent_read,
                value: src.value.clone(),
            };
            self.bindings.push(cloned);
            return Some(());
        }
        if let Some(var_nav) = self.resolve_var_nav(stripped) {
            match var_nav {
                VarNav::Node(path, bound_at, val) => {
                    let (node_path, bound_at) = if !self.was_mutated_since(bound_at, &path) {
                        if let Some(pristine_src) = self.pristine_source_for(&path) {
                            (Some(pristine_src), 0)
                        } else {
                            (Some(path), bound_at)
                        }
                    } else {
                        (Some(path), bound_at)
                    };
                    self.bindings.push(BoundVar {
                        var,
                        node_path,
                        bound_at,
                        direct_slot: false,
                        absent_read: false,
                        value: val,
                    });
                }
                VarNav::Absent => {
                    // #8963: an absent source keeps any enclosing `$var` binding.
                    if self.lookup(var).is_none() {
                        self.bindings.push(BoundVar {
                            var,
                            node_path: None,
                            bound_at: self.mutated_paths.len(),
                            direct_slot: false,
                            absent_read: true,
                            value: OwnedValue::Null,
                        });
                    }
                }
            }
            return Some(());
        }
        if self.has_unbound_var(bound_expr) {
            return None;
        }
        let eval_expr = self.substitute_visible(bound_expr);
        // Single probe: `[[]]` means the source produced no candidate while running the body once;
        // `[[v]]` means one bound value `v`; any other outer length means the body ran != 1 time.
        const PROBE_VAR: &str = "\u{1}unbind-probe";
        let probe = Expr::As {
            expr: Box::new(eval_expr.clone()),
            var: PROBE_VAR.to_string(),
            body: Box::new(Expr::Array(Box::new(Expr::Var(PROBE_VAR.to_string())))),
        };
        let probed = evaluate_input_quiet(&self.cur_doc, &probe)?;
        let [OwnedValue::Array(bound_vals)] = <[OwnedValue; 1]>::try_from(probed).ok()? else {
            return None;
        };
        let val = match &*bound_vals {
            [] => {
                // #8963: an absent/empty source keeps any enclosing `$var` binding.
                if self.lookup(var).is_none() {
                    self.bindings.push(BoundVar {
                        var,
                        node_path: None,
                        bound_at: self.mutated_paths.len(),
                        direct_slot: false,
                        absent_read: true,
                        value: OwnedValue::Null,
                    });
                }
                return Some(());
            }
            [only] => only.clone(),
            _ => return None,
        };
        let mut direct_slot = false;
        let raw_node_path = if matches!(strip_parens(&eval_expr), Expr::Identity) {
            Some(Vec::new())
        } else if let Some((path, _)) = self.resolve_static_nav_in_cur(&eval_expr) {
            let matched = owned_value_at(&self.cur_doc, &path) == Some(&val);
            direct_slot =
                matched && !jq::walk::any_subexpr(bound_expr, &mut |e| matches!(e, Expr::Var(_)));
            matched.then_some(path)
        } else if may_name_a_node(&eval_expr) {
            static_read_path_of(&eval_expr, &self.cur_doc, self.slice_tree())
        } else {
            None
        };
        let (node_path, bound_at, direct_slot) = match raw_node_path {
            Some(path) if !path.is_empty() => {
                if let Some(pristine_src) = self.pristine_source_for(&path) {
                    (Some(pristine_src), 0, false)
                } else {
                    (Some(path), self.mutated_paths.len(), direct_slot)
                }
            }
            other => (other, self.mutated_paths.len(), false),
        };
        self.bindings.push(BoundVar {
            var,
            node_path,
            bound_at,
            direct_slot,
            absent_read: false,
            value: val,
        });
        Some(())
    }

    fn resolve_target_path(&self, path_expr: &Expr) -> Option<(Expr, Vec<Vec<MetaPathStep>>)> {
        if static_nav_targets(path_expr, true).is_some() {
            let resolved = resolve_static_steps(path_expr, &self.cur_doc, true);
            let named = resolved.as_ref().unwrap_or(path_expr);
            let targets = static_nav_targets(named, true)?;
            let meta_targets = targets.iter().map(|t| meta_path_of(t)).collect();
            return Some((named.clone(), meta_targets));
        }
        if let Some(resolved) = resolve_static_steps(path_expr, &self.cur_doc, true) {
            if let Some(targets) = static_nav_targets(&resolved, true) {
                let meta_targets = targets.iter().map(|t| meta_path_of(t)).collect();
                return Some((resolved, meta_targets));
            }
        }
        if !self.has_unbound_var(path_expr)
            && jq::walk::any_subexpr(path_expr, &mut |e| matches!(e, Expr::Var(_)))
        {
            let sub = self.substitute_visible(path_expr);
            let asked = Expr::Builtin(Builtin::Path(Box::new(sub)));
            let paths = evaluate_input_quiet(&self.cur_doc, &asked)?;
            let [path] = paths.as_slice() else {
                return None;
            };
            let steps = meta_path_from_value(path, &self.cur_doc)?;
            let nav = nav_expr_of(&steps)?;
            return Some((nav, vec![steps]));
        }
        None
    }

    /// [`Self::resolve_target_path`] for a `*=` stage, whose path may also be the document or name
    /// its nodes with `[]` or a `select` (#2651). Such a path stays as written.
    fn resolve_merge_target(&self, path: &Expr) -> Option<(Expr, Vec<Vec<MetaPathStep>>)> {
        if matches!(strip_parens(path), Expr::Identity) {
            return Some((path.clone(), vec![Vec::new()]));
        }
        if let Some(resolved) = self.resolve_target_path(path) {
            return Some(resolved);
        }
        let targets = expand_iterated_targets(path, &self.cur_doc, Some(self.tree), true)?
            .iter()
            .map(|steps| meta_path_of_path_steps(steps))
            .collect::<Option<Vec<_>>>()?;
        Some((path.clone(), targets))
    }

    /// The nodes a plain `=` of `value` writes through `[]`, a `select` or a computed index, each
    /// named by its own path (`.p[].y = $d` is `(.p[0].y, .p[1].y) = $d`, #10149), so that the
    /// presentation passes follow it as they follow a fixed one.
    ///
    /// `None` in a document with an alias or an integer key, where `value` is computed, reads the
    /// whole document or an absent node, or reads a node that a target is, holds or lies in (yq
    /// reads it again for each target), and where a target's path would not say the same spelled out.
    #[cold]
    #[inline(never)]
    fn resolve_iterated_target(
        &self,
        path: &Expr,
        value: &Expr,
    ) -> Option<(Expr, Vec<Vec<MetaPathStep>>)> {
        /// Each target is compared with every other one and with those of the other stages.
        const MOST_TARGETS: usize = 1000;
        if !has_dynamic_target(path)
            || self.bail_on_mutation
            || !self.document_groups.is_empty()
            || !self.live_int_keys.is_empty()
        {
            return None;
        }
        let value = strip_parens(value);
        let source = if is_closed_literal(value) {
            None
        } else if let Some(read) = self.resolve_var_nav(value) {
            let VarNav::Node(source, ..) = read else {
                return None;
            };
            Some(source)
        } else if let Expr::Var(name) = value {
            // A variable with a node that is not read above holds the whole document.
            if self.lookup(name)?.node_path.is_some() {
                return None;
            }
            None
        } else {
            let (source, _) = self.resolve_static_nav_in_cur(value)?;
            owned_value_at(&self.cur_doc, &source)?;
            Some(source)
        };
        let targets = expand_iterated_targets(path, &self.cur_doc, Some(self.tree), true)?
            .iter()
            .map(|steps| meta_path_of_path_steps(steps))
            .collect::<Option<Vec<_>>>()?;
        let depth = targets.first()?.len();
        let followed = |target: &Vec<MetaPathStep>| {
            target.len() == depth
                && target.iter().all(|step| match step {
                    MetaPathStep::Key(key) => is_plain_key(key),
                    MetaPathStep::Index(_) => true,
                })
                && source
                    .as_ref()
                    .is_none_or(|source| !meta_paths_overlap(source, target))
        };
        if targets.len() > MOST_TARGETS || !targets.iter().all(followed) {
            return None;
        }
        let named = targets
            .iter()
            .map(|target| nav_expr_of(target))
            .collect::<Option<Vec<_>>>()
            .map(Expr::comma)?;
        Some((named, targets))
    }

    fn resolve_comma_rhs(&self, items: &[Expr]) -> Option<ResolvedRhs> {
        let mut resolved = Vec::with_capacity(items.len());
        for item in items {
            let stripped = strip_parens(item);
            if let Some(var_nav) = self.resolve_var_nav(stripped) {
                match var_nav {
                    VarNav::Absent => continue,
                    VarNav::Node(src_path, bound_at, _) => {
                        if self.was_mutated_since(bound_at, &src_path)
                            || self.pristine_source_for(&src_path).is_some()
                        {
                            return None;
                        }
                        resolved.push(nav_expr_of(&src_path)?);
                    }
                }
            } else if let Some((path, nav)) = self.resolve_static_nav_in_cur(stripped) {
                if owned_value_at(&self.cur_doc, &path).is_some() {
                    resolved.push(nav);
                }
            } else {
                return None;
            }
        }
        Some(match resolved.len() {
            0 => ResolvedRhs::Absent,
            1 => ResolvedRhs::Expr(resolved.into_iter().next()?),
            _ => ResolvedRhs::Expr(Expr::Comma(resolved)),
        })
    }

    fn resolve_construction_rhs(&self, expr: &Expr) -> Option<Expr> {
        match expr {
            Expr::Paren(inner) => self.resolve_construction_rhs(inner).map(Expr::paren),
            Expr::Array(inner) => self
                .resolve_construction_rhs(inner)
                .map(|e| Expr::Array(Box::new(e))),
            Expr::Comma(items) => items
                .iter()
                .map(|item| self.resolve_construction_rhs(item))
                .collect::<Option<Vec<_>>>()
                .map(Expr::Comma),
            Expr::Object(entries) => {
                let mut out = Vec::with_capacity(entries.len());
                for entry in entries {
                    if !matches!(entry.key, ObjectKey::Literal(_)) {
                        return None;
                    }
                    out.push(jq::ObjectEntry {
                        key: entry.key.clone(),
                        value: self.resolve_construction_rhs(&entry.value)?,
                    });
                }
                Some(Expr::Object(out))
            }
            Expr::Literal(_) => Some(expr.clone()),
            _ => {
                if let Some(var_nav) = self.resolve_var_nav(expr) {
                    let VarNav::Node(src_path, bound_at, val) = var_nav else {
                        return None;
                    };
                    if !self.was_mutated_since(bound_at, &src_path) {
                        return nav_expr_of(&src_path);
                    }
                    return Some(owned_value_to_expr(&val));
                }
                if let Expr::Var(name) = strip_parens(expr) {
                    let binding = self.lookup(name)?;
                    if binding.absent_read {
                        return None;
                    }
                    return Some(owned_value_to_expr(&binding.value));
                }
                let (path, nav) = self.resolve_static_nav_in_cur(expr)?;
                owned_value_at(&self.cur_doc, &path)
                    .is_some()
                    .then_some(nav)
            }
        }
    }

    /// Substitute variables bound to unmutated document nodes with static paths inside a `+` / `*`
    /// assignment RHS (`.a as $x | .c = $x + "z"`, #9171). With `lists`, inside a sequence it builds
    /// too (`.d as $x | .g *= {"o": [$x]}`, #9967).
    fn substitute_visible_nav(&self, expr: &Expr, lists: bool) -> Option<Expr> {
        let stripped = strip_parens(expr);
        if let Some(var_nav) = self.resolve_var_nav(stripped) {
            let VarNav::Node(src_path, bound_at, _) = var_nav else {
                return None;
            };
            let ok = !self.was_mutated_since(bound_at, &src_path)
                && self.pristine_source_for(&src_path).is_none();
            return ok.then(|| nav_expr_of(&src_path)).flatten();
        }
        match stripped {
            Expr::Arithmetic {
                op: op @ (ArithOp::Add | ArithOp::Mul(_)),
                left,
                right,
                ..
            } => Some(Expr::arithmetic(
                *op,
                self.substitute_visible_nav(left, lists)?,
                self.substitute_visible_nav(right, lists)?,
            )),
            Expr::Array(items) if lists => comma_items(items)
                .into_iter()
                .map(|item| self.substitute_visible_nav(item, lists))
                .collect::<Option<Vec<_>>>()
                .map(|items| Expr::array(Expr::comma(items))),
            Expr::Object(entries) => entries
                .iter()
                .map(|e| {
                    matches!(e.key, ObjectKey::Literal(_))
                        .then(|| self.substitute_visible_nav(&e.value, lists))
                        .flatten()
                        .map(|value| jq::ObjectEntry {
                            key: e.key.clone(),
                            value,
                        })
                })
                .collect::<Option<Vec<_>>>()
                .map(Expr::Object),
            other if !jq::walk::any_subexpr(other, &mut |e| matches!(e, Expr::Var(_))) => {
                Some(other.clone())
            }
            _ => None,
        }
    }

    fn is_pristine_root_var(&self, expr: &Expr) -> bool {
        matches!(
            strip_parens(expr),
            Expr::Var(name)
                if self.lookup(name).is_some_and(|b| {
                    !b.absent_read
                        && b.bound_at == 0
                        && b.node_path.as_ref().is_some_and(Vec::is_empty)
                })
        )
    }

    fn resolve_assign_rhs(
        &self,
        value_expr: &Expr,
        is_compound: bool,
        one: bool,
    ) -> Option<ResolvedRhs> {
        let stripped = strip_parens(value_expr);
        if let Some(var_nav) = self.resolve_var_nav(stripped) {
            return Some(match var_nav {
                VarNav::Absent => ResolvedRhs::Absent,
                VarNav::Node(src_path, bound_at, val) => {
                    if !self.was_mutated_since(bound_at, &src_path) {
                        if let Some(pristine_src) = self.pristine_source_for(&src_path) {
                            ResolvedRhs::PristineCopy {
                                literal: owned_value_to_expr(&val),
                                source: pristine_src,
                            }
                        } else {
                            ResolvedRhs::Expr(nav_expr_of(&src_path)?)
                        }
                    } else if !self.was_mutated_before(bound_at, &src_path) {
                        ResolvedRhs::PristineCopy {
                            literal: owned_value_to_expr(&val),
                            source: src_path,
                        }
                    } else {
                        ResolvedRhs::Expr(owned_value_to_expr(&val))
                    }
                }
            });
        }
        if let Expr::Var(name) = stripped {
            let binding = self.lookup(name)?;
            if binding.absent_read {
                return Some(ResolvedRhs::Absent);
            }
            if binding.bound_at == 0 && binding.node_path.as_ref().is_some_and(Vec::is_empty) {
                return Some(ResolvedRhs::PristineCopy {
                    literal: owned_value_to_expr(&binding.value),
                    source: Vec::new(),
                });
            }
            return Some(ResolvedRhs::Expr(owned_value_to_expr(&binding.value)));
        }
        if let Some((path, nav)) = self.resolve_static_nav_in_cur(stripped) {
            return Some(match owned_value_at(&self.cur_doc, &path) {
                Some(val) => {
                    if let Some(source) = self.pristine_source_for(&path) {
                        ResolvedRhs::PristineCopy {
                            literal: owned_value_to_expr(val),
                            source,
                        }
                    } else {
                        ResolvedRhs::Expr(nav)
                    }
                }
                None => ResolvedRhs::Absent,
            });
        }
        if is_closed_literal(stripped) {
            return Some(ResolvedRhs::Expr(value_expr.clone()));
        }
        if !is_compound {
            if let Expr::Comma(items) = stripped {
                if let Some(resolved) = self.resolve_comma_rhs(items) {
                    return Some(resolved);
                }
            }
        }
        if matches!(stripped, Expr::Array(_) | Expr::Object(_)) {
            if let Some(constructed) = self.resolve_construction_rhs(stripped) {
                return Some(ResolvedRhs::Expr(constructed));
            }
        }
        if self.has_unbound_var(stripped) {
            return None;
        }
        if let Some(nav_sub) = (!is_compound && one)
            .then(|| self.substitute_visible_nav(stripped, false))
            .flatten()
            .filter(is_assign_merge_rhs)
        {
            return Some(ResolvedRhs::Expr(nav_sub));
        }
        let sub = self.substitute_visible(stripped);
        if may_name_a_node(&sub) {
            if let Some(steps) = static_read_path_of(&sub, &self.cur_doc, self.slice_tree()) {
                return Some(ResolvedRhs::Expr(nav_expr_of(&steps)?));
            }
        }
        if !is_compound && is_assign_merge_rhs(&sub) {
            return Some(ResolvedRhs::Expr(sub));
        }
        let outputs = evaluate_input_quiet(&self.cur_doc, &sub)?;
        if outputs.is_empty() {
            return Some(ResolvedRhs::Absent);
        }
        let [val] = <[OwnedValue; 1]>::try_from(outputs).ok()?;
        Some(ResolvedRhs::Expr(owned_value_to_expr(&val)))
    }

    fn advance_stage(
        &mut self,
        stage_expr: &Expr,
        compound_op: Option<AssignOp>,
        target_meta_paths: &[Vec<MetaPathStep>],
    ) -> Option<()> {
        let path_targets: Vec<Vec<PathStep>> = target_meta_paths
            .iter()
            .map(|p| meta_path_to_path_steps(p))
            .collect();
        let value_expr = match stage_expr {
            Expr::Assign { value, .. } | Expr::CompoundAssign { value, .. } => value.as_ref(),
            _ => return None,
        };
        if path_targets.len() == 1 {
            let fast_ok = match compound_op {
                None => advance_owned_assign(&mut self.cur_doc, &path_targets, value_expr),
                Some(op) => {
                    advance_owned_compound(&mut self.cur_doc, &op, &path_targets, value_expr)
                }
            };
            if fast_ok {
                return Some(());
            }
        }
        let outputs = evaluate_input_quiet(&self.cur_doc, stage_expr)?;
        let [next] = <[OwnedValue; 1]>::try_from(outputs).ok()?;
        self.cur_doc = next;
        Some(())
    }

    /// [`Self::advance_stage`] for a stage of [`Self::walk_assign`]. One whose targets were named from
    /// the path `iterated` runs as written: `[]` turns a `null` into a list, which no target shows.
    fn advance_assign(
        &mut self,
        iterated: Option<&Expr>,
        stage_expr: &Expr,
        compound_op: Option<AssignOp>,
        target_meta_paths: &[Vec<MetaPathStep>],
    ) -> Option<()> {
        let (Some(path), Expr::Assign { value, .. }) = (iterated, stage_expr) else {
            return self.advance_stage(stage_expr, compound_op, target_meta_paths);
        };
        let as_written = Expr::Assign {
            path: Box::new(path.clone()),
            value: value.clone(),
        };
        self.advance_stage(&as_written, None, &[])
    }

    fn advance_int_keys_for_set(&mut self, target_meta_paths: &[Vec<MetaPathStep>]) {
        if self.live_int_keys.is_empty() {
            return;
        }
        let path_targets: Vec<Vec<PathStep>> = target_meta_paths
            .iter()
            .map(|p| meta_path_to_path_steps(p))
            .collect();
        let ops: Vec<(&[PathStep], WriteKind, bool)> = path_targets
            .iter()
            .map(|p| (p.as_slice(), WriteKind::Set, true))
            .collect();
        advance_live_int_keys(&ops, &mut self.live_int_keys);
    }

    #[cold]
    #[inline(never)]
    fn walk_closed_assign(
        &mut self,
        compound_op: Option<AssignOp>,
        path_expr: &'e Expr,
        value_expr: &'e Expr,
    ) -> Option<()> {
        static_nav_targets(path_expr, true)?;
        let (mut resolved_path, mut target_meta_paths) = self.resolve_target_path(path_expr)?;
        if target_meta_paths.is_empty() {
            return Some(());
        }
        let (rhs_expr, pending_source) = if matches!(strip_parens(value_expr), Expr::Literal(_)) {
            (value_expr.clone(), None)
        } else if compound_op.is_none()
            && (static_nav_steps(strip_parens(value_expr)).is_some()
                || matches!(strip_parens(value_expr), Expr::Var(_)))
        {
            let ResolvedRhs::Expr(rhs) = self.resolve_assign_rhs(value_expr, false, false)? else {
                return None;
            };
            let source = self
                .non_alias_read(value_expr, &rhs, &target_meta_paths)
                .filter(|src| self.is_pristine(src))?;
            (rhs, Some(source))
        } else {
            return None;
        };
        let replaced = compound_op.is_none()
            && pending_source.is_none()
            && self.replace_aliases(&target_meta_paths, false);
        if !replaced {
            self.admit_or_close(
                &mut resolved_path,
                &mut target_meta_paths,
                false,
                false,
                has_int_bracket(path_expr),
            )?;
        }
        let stage_expr = match compound_op {
            None => Expr::Assign {
                path: Box::new(resolved_path),
                value: Box::new(rhs_expr),
            },
            Some(op) => Expr::CompoundAssign {
                op,
                path: Box::new(resolved_path),
                value: Box::new(rhs_expr),
            },
        };
        let pending_copies = pending_source
            .map(|source| self.copies_to(&source, &target_meta_paths))
            .unwrap_or_default();
        self.advance_stage(&stage_expr, compound_op, &target_meta_paths)?;
        if compound_op.is_none() {
            self.advance_int_keys_for_set(&target_meta_paths);
        }
        for target in &target_meta_paths {
            self.note_mutation(target);
        }
        self.pending_unlinked_copies.extend(pending_copies);
        self.out_stages.push(stage_expr);
        Some(())
    }

    fn walk_assign(
        &mut self,
        compound_op: Option<AssignOp>,
        path_expr: &'e Expr,
        value_expr: &'e Expr,
    ) -> Option<()> {
        if self.links == GroupLinks::Closed {
            return self.walk_closed_assign(compound_op, path_expr, value_expr);
        }
        let merges = matches!(compound_op, Some(AssignOp::Mul(_)));
        let mut iterated = None;
        let (mut resolved_path, mut target_meta_paths) = if merges {
            self.resolve_merge_target(path_expr)?
        } else if let Some(fixed) = self.resolve_target_path(path_expr) {
            fixed
        } else if compound_op.is_none() {
            iterated = Some(path_expr);
            self.names_iterated = true;
            self.resolve_iterated_target(path_expr, value_expr)?
        } else {
            return None;
        };
        if target_meta_paths.is_empty() {
            return Some(());
        }
        if merges && self.overlaps_copied_alias(&target_meta_paths) {
            return None;
        }
        let one = target_meta_paths.len() == 1;
        let resolved_rhs = if merges {
            // Only a read says which node a merge copies: a value in its place would lose it.
            ResolvedRhs::Expr(self.substitute_visible_nav(value_expr, true)?)
        } else {
            self.resolve_assign_rhs(value_expr, compound_op.is_some(), one)?
        };
        match resolved_rhs {
            ResolvedRhs::Absent => {
                self.forget_links()?;
                for target in &target_meta_paths {
                    if owned_value_at(&self.cur_doc, target).is_none() {
                        self.ensure_can_mutate(std::slice::from_ref(target))?;
                        let path_steps = meta_path_to_path_steps(target);
                        set_owned_at(&mut self.cur_doc, &path_steps, OwnedValue::Null)?;
                        self.note_mutation(target);
                    }
                }
                Some(())
            }
            ResolvedRhs::Expr(rhs_expr) => {
                let alias = compound_op
                    .is_none()
                    .then(|| self.alias_read(value_expr, &rhs_expr, &target_meta_paths))
                    .flatten();
                let copied_alias = alias.clone().filter(|source| self.is_pristine(source));
                let scalar = !merges && matches!(strip_parens(value_expr), Expr::Literal(_));
                let over_linked = self.overlaps_linked(&target_meta_paths);
                let mut rebound = compound_op
                    .is_none()
                    .then(|| self.rebound_of(value_expr, &rhs_expr, &target_meta_paths))
                    .flatten();
                let copies_unlinked =
                    self.copies_unlinked(value_expr, rebound.as_ref(), &target_meta_paths);
                let non_alias_read = compound_op
                    .is_none()
                    .then(|| self.non_alias_read(value_expr, &rhs_expr, &target_meta_paths))
                    .flatten();
                if self
                    .ensure_can_write(&target_meta_paths, rebound.is_some())
                    .is_none()
                {
                    let replaced = scalar
                        && compound_op.is_none()
                        && self.replace_aliases(&target_meta_paths, false);
                    if !replaced {
                        if over_linked || (!scalar && alias.is_none() && non_alias_read.is_none()) {
                            return None;
                        }
                        self.admit(
                            &mut resolved_path,
                            &mut target_meta_paths,
                            alias,
                            &mut rebound,
                        )?;
                    }
                } else {
                    if over_linked || !(scalar || alias.is_some() || copies_unlinked) {
                        self.forget_links()?;
                    }
                    if alias.is_some() && rebound.is_none() {
                        self.linked.extend(target_meta_paths.iter().cloned());
                    }
                }
                let stage_expr = match compound_op {
                    None => Expr::Assign {
                        path: Box::new(resolved_path),
                        value: Box::new(rhs_expr),
                    },
                    Some(op) => Expr::CompoundAssign {
                        op,
                        path: Box::new(resolved_path),
                        value: Box::new(rhs_expr),
                    },
                };
                let pending_source = match (&rebound, copies_unlinked) {
                    (Some(Rebound::Read(source)), true) if self.is_pristine(source) => {
                        Some(source.clone())
                    }
                    _ => non_alias_read.filter(|source| self.is_pristine(source)),
                };
                let copies_of = |source: Option<Vec<MetaPathStep>>| {
                    source
                        .map(|source| self.copies_to(&source, &target_meta_paths))
                        .unwrap_or_default()
                };
                let pending_copies = copies_of(pending_source);
                let alias_copies = copies_of(copied_alias);
                self.advance_assign(iterated, &stage_expr, compound_op, &target_meta_paths)?;
                if compound_op.is_none() {
                    self.advance_int_keys_for_set(&target_meta_paths);
                }
                if let Some(rebound) = &rebound {
                    self.rebind_targets(&target_meta_paths, rebound);
                }
                for target in &target_meta_paths {
                    self.note_mutation(target);
                }
                self.pending_unlinked_copies.extend(pending_copies);
                self.alias_copies.extend(alias_copies);
                self.out_stages.push(stage_expr);
                Some(())
            }
            ResolvedRhs::PristineCopy { literal, source } => {
                self.forget_links()?;
                // An alias put back over one of the same anchor (`.c as $v | del(.c) | .c2 = $v`).
                let restores = compound_op.is_none()
                    && self.anchor_of(&source).is_some_and(|anchor| {
                        target_meta_paths.iter().all(|target| {
                            !self.touches_alias_group(target, false)
                                || self.anchor_of(target).as_ref() == Some(&anchor)
                        })
                    });
                if !(restores && self.replace_aliases(&target_meta_paths, true)) {
                    self.ensure_can_mutate(&target_meta_paths)?;
                }
                let stage_expr = match compound_op {
                    None => Expr::Assign {
                        path: Box::new(resolved_path),
                        value: Box::new(literal),
                    },
                    Some(op) => Expr::CompoundAssign {
                        op,
                        path: Box::new(resolved_path),
                        value: Box::new(literal),
                    },
                };
                let mut new_copies = self.copies_to(&source, &target_meta_paths);
                new_copies.retain(|copy| {
                    compound_op.is_none()
                        || owned_value_at(&self.cur_doc, &copy.target)
                            .is_none_or(OwnedValue::is_null)
                });
                self.advance_assign(iterated, &stage_expr, compound_op, &target_meta_paths)?;
                if compound_op.is_none() {
                    self.advance_int_keys_for_set(&target_meta_paths);
                }
                for target in &target_meta_paths {
                    self.note_mutation(target);
                }
                self.pristine_copies.extend(new_copies);
                self.out_stages.push(stage_expr);
                Some(())
            }
        }
    }

    pub(super) fn walk(&mut self, expr: &'e Expr) -> Option<()> {
        match expr {
            Expr::Identity => Some(()),
            Expr::Paren(inner) | Expr::Optional(inner) => self.walk(inner),
            Expr::Pipe(stages) => {
                for stage in stages {
                    self.walk(stage)?;
                }
                Some(())
            }
            Expr::As { expr, var, body } => {
                let saved_len = self.bindings.len();
                self.bind_var(expr, var)?;
                let res = self.walk(body);
                self.bindings.truncate(saved_len);
                res
            }
            Expr::YqAsWithOuter(b) => {
                let saved_len = self.bindings.len();
                self.bind_var(&b.expr, &b.var)?;
                if self.bindings.len() > saved_len
                    && self.bindings.last().is_some_and(|bv| bv.absent_read)
                {
                    self.bindings.truncate(saved_len);
                    return None;
                }
                let res = self.walk(&b.body);
                self.bindings.truncate(saved_len);
                res
            }
            Expr::Assign { path, value } => self.walk_assign(None, path, value),
            // #9135: `P |= $v` of a variable bound to a node writes that node as `P = $v` does,
            // in yq and in `alias_identity`, so the presentation passes read it as that. A node
            // written both before and after the binding resolves to a closed literal, which would
            // lose its comments and style, so that chain is still given up.
            Expr::Update { path, filter }
                if matches!(strip_parens(filter), Expr::Var(_))
                    && (self.is_pristine_root_var(filter)
                        || matches!(
                            self.resolve_var_nav(strip_parens(filter)),
                            Some(VarNav::Node(src, bound_at, _))
                                if !(self.was_mutated_since(bound_at, &src)
                                    && self.was_mutated_before(bound_at, &src))
                        )) =>
            {
                self.walk_assign(None, path, filter)
            }
            Expr::Update { path, filter } if is_var_free_update(expr) => {
                let (mut resolved_path, mut target_meta_paths) = self.resolve_target_path(path)?;
                if target_meta_paths.is_empty() {
                    return Some(());
                }
                let replaces = is_closed_literal(filter);
                let rebinds = self.mutated_paths.is_empty() && replaces;
                let replaced = !rebinds
                    && matches!(strip_parens(filter), Expr::Literal(_))
                    && self.replace_aliases(&target_meta_paths, false);
                if !replaced {
                    self.admit_or_close(
                        &mut resolved_path,
                        &mut target_meta_paths,
                        rebinds,
                        true,
                        has_int_bracket(path),
                    )?;
                }
                let stage_expr = Expr::Update {
                    path: Box::new(resolved_path),
                    filter: filter.clone(),
                };
                let outputs = evaluate_input_quiet(&self.cur_doc, &stage_expr)?;
                let [next] = <[OwnedValue; 1]>::try_from(outputs).ok()?;
                self.cur_doc = next;
                if replaces {
                    self.advance_int_keys_for_set(&target_meta_paths);
                }
                if rebinds {
                    self.rebind_targets(&target_meta_paths, &Rebound::Built);
                }
                // An update in place may write below the alias itself (`with(.c; .d = 9)`).
                self.wrote_through_copy |= !replaces
                    && self.pristine_copies.iter().any(|copy| {
                        copy.anchor.is_some()
                            && target_meta_paths
                                .iter()
                                .any(|target| meta_paths_overlap(target, &copy.target))
                    });
                for target in &target_meta_paths {
                    self.note_mutation(target);
                }
                self.out_stages.push(stage_expr);
                Some(())
            }
            Expr::CompoundAssign {
                op: op @ (AssignOp::Add | AssignOp::Sub),
                path,
                value,
            } => self.walk_assign(Some(*op), path, value),
            // #2651: a merge through an alias group, or beside integer keys, is not followed.
            Expr::CompoundAssign {
                op: op @ AssignOp::Mul(_),
                path,
                value,
            } if self.links != GroupLinks::Closed && self.live_int_keys.is_empty() => {
                self.walk_assign(Some(*op), path, value)
            }
            Expr::Builtin(Builtin::Del(inner)) => {
                let mut path_list = Vec::new();
                if !collect_key_del_paths(inner, &mut path_list) {
                    return None;
                }
                let mut target_meta_paths: Vec<Vec<MetaPathStep>> = path_list
                    .iter()
                    .map(|steps| {
                        steps
                            .iter()
                            .map(|step| match step {
                                PathStep::Key(k) => Some(MetaPathStep::Key(k.clone())),
                                PathStep::Index(i) | PathStep::Spelled(i, _) => {
                                    usize::try_from(*i).ok().map(MetaPathStep::Index)
                                }
                                PathStep::Each => None,
                            })
                            .collect::<Option<Vec<_>>>()
                    })
                    .collect::<Option<_>>()?;
                self.has_del = true;
                if path_list
                    .iter()
                    .any(|steps| self.matches_live_int_key(steps))
                {
                    return (path_list.len() == 1 && self.alias_groups.is_empty()).then_some(());
                }
                let mut resolved_inner = inner.clone();
                let redirected = !self.replace_aliases(&target_meta_paths, false)
                    && self.admit_or_close(
                        &mut resolved_inner,
                        &mut target_meta_paths,
                        false,
                        false,
                        has_int_bracket(inner),
                    )?;
                if redirected
                    && target_meta_paths
                        .iter()
                        .any(|meta| self.matches_live_int_key(&meta_path_to_path_steps(meta)))
                {
                    return None;
                }
                for (steps, meta) in path_list.iter().zip(&target_meta_paths) {
                    let live_steps;
                    let del_steps = if redirected {
                        live_steps = meta_path_to_path_steps(meta);
                        live_steps.as_slice()
                    } else {
                        steps.as_slice()
                    };
                    del_owned_at(&mut self.cur_doc, del_steps)?;
                    if !self.live_int_keys.is_empty() {
                        advance_live_int_keys(
                            &[(del_steps, WriteKind::Del, false)],
                            &mut self.live_int_keys,
                        );
                    }
                    self.note_mutation(meta);
                }
                self.out_stages.push(if redirected {
                    Expr::Builtin(Builtin::Del(resolved_inner))
                } else {
                    expr.clone()
                });
                Some(())
            }
            _ => None,
        }
    }
}

/// An assignment chain with `as` bindings anywhere in its pipe, rewritten into the bare chain the
/// presentation passes read (#8516, #8742).
///
/// Walks the chain left-to-right, tracking each binding's lexical scope, bound document path, and
/// document mutations so both leading bindings (`.q as $v | .c = .q | .d = $v`) and mid-pipe
/// bindings (`.c = .q | 1 as $i | .d = .q`) copy presentation, aliases, and spellings. Returns
/// `None` if any binding produces more than one output or any stage is outside the copy-chain set.
fn unbound_assign_chain(
    expr: &Expr,
    root: &OwnedValue,
    tree: &CommentTree,
    alias_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    int_keys: &[Vec<OwnedValue>],
    bail_on_mutation: bool,
) -> Option<ResolvedAssignChain> {
    if !has_unbindable_shape(expr) {
        return None;
    }
    let converted_groups = alias_groups
        .iter()
        .map(|(anchor, aliases)| {
            let anchor = owned_path_to_meta_path(anchor)?;
            let aliases = aliases
                .iter()
                .map(|p| owned_path_to_meta_path(p))
                .collect::<Option<Vec<_>>>()?;
            Some((anchor, aliases))
        })
        .collect::<Option<Vec<_>>>();
    let (meta_alias_groups, bail_on_mutation) =
        converted_groups.map_or_else(|| (Vec::new(), true), |groups| (groups, bail_on_mutation));
    let mut state = UnbindState {
        tree,
        cur_doc: root.clone(),
        document_groups: alias_groups,
        alias_groups: meta_alias_groups,
        links: GroupLinks::Known,
        linked: Vec::new(),
        has_del: false,
        bail_on_mutation,
        live_int_keys: int_keys.to_vec(),
        mutated_paths: Vec::new(),
        bindings: Vec::new(),
        out_stages: Vec::new(),
        pristine_copies: Vec::new(),
        pending_unlinked_copies: Vec::new(),
        alias_copies: Vec::new(),
        wrote_through_copy: false,
        names_iterated: false,
    };
    state.walk(expr)?;
    if state.wrote_through_copy {
        return None;
    }
    let wrote_below_linked = state.linked.iter().any(|linked| {
        state
            .mutated_paths
            .iter()
            .any(|m| m.len() > linked.len() && m.starts_with(linked.as_slice()))
    });
    for copy in std::mem::take(&mut state.pending_unlinked_copies) {
        if wrote_below_linked || !state.is_pristine(&copy.source) {
            state.pristine_copies.push(copy);
        }
    }
    let written_before = |copy: &PristineVarCopy| !copy.old_from_pristine;
    if state.names_iterated && state.pristine_copies.iter().any(written_before) {
        return None;
    }
    let out_expr = match state.out_stages.len() {
        0 => Expr::Identity,
        1 => state.out_stages.into_iter().next()?,
        _ => Expr::pipe(state.out_stages),
    };
    Some(ResolvedAssignChain {
        expr: out_expr,
        pristine_copies: state.pristine_copies,
        unnamed: None,
    })
}

/// Apply presentation copies deferred for variables bound to a pristine node before a later stage
/// mutated or deleted that node (#8742).
pub(super) fn apply_pristine_var_copies(
    copies: &[PristineVarCopy],
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    for copy in copies {
        let Some(read) = owned_value_at(pristine_value, &copy.source) else {
            continue;
        };
        let same_value = owned_value_at(value, &copy.target) == Some(read);
        if !same_value && !copy.follows_anchor(value) {
            continue;
        }
        let src_steps = meta_path_to_tree_steps(&copy.source);
        let Some(source) = comment_tree_at_path(pristine, &src_steps) else {
            continue;
        };
        let dst_steps = meta_path_to_tree_steps(&copy.target);
        let Some(target) = comment_tree_at_path_or_create_mut(tree, &dst_steps) else {
            continue;
        };
        if !same_value {
            // Written through its anchor since: printed as an alias, it has a comment and no more.
            if source.meta().comment.is_some() {
                let mut meta = target.meta().clone();
                meta.comment.clone_from(&source.meta().comment);
                *target.meta_mut() = meta;
            }
            continue;
        }
        let old = if copy.old_from_pristine {
            comment_tree_at_path(pristine, &dst_steps)
                .zip(owned_value_at(pristine_value, &copy.target))
        } else {
            None
        };
        let mut meta = target.meta().clone();
        if source.alias_name().is_none()
            && matches!(target.anchor_mark(), Some(AnchorMark::Aliases(_)))
        {
            meta.clear_alias_mark();
        }
        *target = copied_node(meta, source, read, old);
    }
}

/// Apply alias-mark copies deferred for variables bound to a pristine node before a later stage
/// mutated or deleted that node (#8742).
pub(super) fn apply_pristine_var_copy_aliases(
    copies: &[PristineVarCopy],
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    for copy in copies {
        let Some(read) = owned_value_at(pristine_value, &copy.source) else {
            continue;
        };
        if owned_value_at(value, &copy.target) != Some(read) && !copy.follows_anchor(value) {
            continue;
        }
        let src_steps = meta_path_to_tree_steps(&copy.source);
        let Some(source) =
            comment_tree_at_path(pristine, &src_steps).filter(|node| contains_alias_mark(node))
        else {
            continue;
        };
        let dst_steps = meta_path_to_tree_steps(&copy.target);
        apply_resolved_alias_marks(
            std::slice::from_ref(&dst_steps),
            1,
            Some(source),
            None,
            false,
            tree,
        );
    }
}

pub(super) fn copy_spellings_recursive(
    source: &CommentTree,
    written: &OwnedValue,
    target: &mut CommentTree,
) {
    match (source, written, target) {
        (CommentTree::Leaf(_), _, node @ CommentTree::Leaf(_)) => {
            let spelling = source
                .meta()
                .spelling()
                .filter(|spelling| spelling_names_value(spelling, written))
                .or_else(|| tagged_spelling(source.meta(), written))
                .map(str::to_string);
            let meta = node.meta().with_spelling(spelling);
            *node.meta_mut() = meta;
        }
        (
            CommentTree::Array(_, src_items),
            OwnedValue::Array(vals),
            CommentTree::Array(_, dst_items),
        ) => {
            for ((src, val), dst) in src_items.iter().zip(vals.iter()).zip(dst_items.iter_mut()) {
                copy_spellings_recursive(src, val, dst);
            }
        }
        (
            CommentTree::Object(_, src_fields, _),
            OwnedValue::Object(vals),
            CommentTree::Object(_, dst_fields, _),
        ) => {
            for (key, val) in vals {
                if let (Some(src), Some(dst)) = (src_fields.get(key), dst_fields.get_mut(key)) {
                    copy_spellings_recursive(src, val, dst);
                }
            }
        }
        _ => {}
    }
}

/// Apply scalar-spelling copies deferred for variables bound to a pristine node before a later
/// stage mutated or deleted that node (#8742).
pub(super) fn apply_pristine_var_copy_spellings(
    copies: &[PristineVarCopy],
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    for copy in copies {
        let Some(written) = owned_value_at(value, &copy.target) else {
            continue;
        };
        if owned_value_at(pristine_value, &copy.source) != Some(written) {
            continue;
        }
        let src_steps = meta_path_to_tree_steps(&copy.source);
        let Some(source) = comment_tree_at_path(pristine, &src_steps) else {
            continue;
        };
        let dst_steps = meta_path_to_tree_steps(&copy.target);
        if let Some(target) = comment_tree_at_path_or_create_mut(tree, &dst_steps) {
            copy_spellings_recursive(source, written, target);
        }
    }
}

/// Whether `value` can be a read of a node at all: a literal, a `strenv(NAME)`, a construction,
/// arithmetic and a comma are values of their own or several, so they skip the two evaluations
/// [`static_read_of`] costs, each over a copy of the document.
fn may_name_a_node(value: &Expr) -> bool {
    match value {
        Expr::Paren(inner) => may_name_a_node(inner),
        Expr::Literal(_)
        | Expr::Array(_)
        | Expr::Object(_)
        | Expr::Arithmetic { .. }
        | Expr::Comma(_)
        | Expr::Builtin(Builtin::StrEnv(_))
        | Expr::Identity => false,
        _ => true,
    }
}
