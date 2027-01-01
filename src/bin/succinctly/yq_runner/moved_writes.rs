//! The writes of a pipe that moves an array's items, each written as writes to fixed nodes, for the
//! stage-by-stage reconcile (#5431).
//!
//! That reconcile follows a stage only where [`keeps_items`] knows it. `.[.k][0] = "z"`,
//! `(.d[0], .k) = "z"`, `with(.d; .[0] = "z")` and `.d |= (.[0] = "z" | reverse)` are such stages in
//! another spelling, and yq answers each as it answers the plain one.

use super::*;

/// The most stages a pipe is written as: each is evaluated and reconciled on its own.
const MOST_STAGES: usize = 32;

/// Update window whose intermediate value-making step emptied `path` (#5431).
pub(super) struct KeepFlowWindow {
    pub(super) first_stage: usize,
    pub(super) last_stage: usize,
    pub(super) path: Vec<PathStep>,
}

/// The rewritten pipe of [`name_writes_beside_moves`] and any flow-preserving update windows.
pub(super) struct MovedWrites {
    pub(super) expr: Expr,
    pub(super) keep_flow: Vec<KeepFlowWindow>,
}

/// The stages found so far, and the document they leave.
struct FixedWrites<'d> {
    stages: Vec<Expr>,
    keep_flow: Vec<KeepFlowWindow>,
    /// The document after the first `applied` of `stages`.
    doc: std::borrow::Cow<'d, OwnedValue>,
    applied: usize,
}

/// `expr` as a pipe of writes that [`keeps_items`] knows.
///
/// `None` where it is one already, moves no items, or holds a stage that cannot be written so. Not
/// for a document with an alias or a `<<`, through which a path reaches another node.
#[cold]
#[inline(never)]
pub(super) fn name_writes_beside_moves(
    expr: &Expr,
    root: &OwnedValue,
    tree: &CommentTree,
) -> Option<MovedWrites> {
    // A tree that says nothing has nothing to put on a wrong item.
    if matches!(tree, CommentTree::Silent(_))
        || !jq::walk::any_subexpr(expr, &mut moves_items)
        || rereads_differently(expr)
    {
        return None;
    }
    let mut stages = Vec::new();
    push_steps(expr, &mut stages);
    if stages.iter().all(|stage| keeps_items(stage))
        || stages.iter().any(|stage| written_path(stage).is_none())
    {
        return None;
    }
    let mut writes = FixedWrites {
        stages: Vec::new(),
        keep_flow: Vec::new(),
        doc: std::borrow::Cow::Borrowed(root),
        applied: 0,
    };
    for stage in stages {
        writes.push(stage)?;
    }
    Some(MovedWrites {
        expr: Expr::pipe(writes.stages),
        keep_flow: writes.keep_flow,
    })
}

/// Whether `e` puts the items of a sequence in another order or at other slots, a `del` aside.
fn moves_items(e: &Expr) -> bool {
    match e {
        Expr::Slice { .. }
        | Expr::Builtin(
            Builtin::Reverse
            | Builtin::Sort
            | Builtin::SortBy(_)
            | Builtin::Unique
            | Builtin::UniqueBy(_),
        ) => true,
        Expr::Builtin(Builtin::Map(body)) => {
            filters_items(e) || is_map_drop_step(body) || splittable_map_body(e).is_some()
        }
        Expr::Builtin(Builtin::Filter(_)) => filters_items(e),
        Expr::Arithmetic {
            op: ArithOp::Sub,
            right: items,
            ..
        }
        | Expr::Arithmetic { left: items, .. }
        | Expr::CompoundAssign {
            op: AssignOp::Sub,
            value: items,
            ..
        } => matches!(strip_parens(items), Expr::Array(_)),
        _ => false,
    }
}

/// The parts of `expr`, out of their parentheses and nested pipes, without the `.` among them.
fn push_steps<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Identity => {}
        Expr::Paren(inner) => push_steps(inner, out),
        Expr::Pipe(stages) => stages.iter().for_each(|stage| push_steps(stage, out)),
        _ => out.push(expr),
    }
}

/// The branches of the comma `path` is, out of their parentheses.
fn push_branches<'e>(path: &'e Expr, out: &mut Vec<&'e Expr>) {
    match strip_parens(path) {
        Expr::Comma(branches) => branches.iter().for_each(|b| push_branches(b, out)),
        branch => out.push(branch),
    }
}

/// The path `stage` writes or deletes, where it is a write that [`keeps_items`] may know.
pub(super) fn written_path(stage: &Expr) -> Option<&Expr> {
    match strip_parens(stage) {
        Expr::Assign { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::Update { path, .. }
        | Expr::Builtin(Builtin::Del(path)) => Some(path),
        _ => None,
    }
}

/// The steps of a multi-step `map(s1 | s2 | ...)` where every step is an atomic `map` stage
/// accepted by [`keeps_items`] (pure `select(c)`, in-place updates, or comment-dropping builtins)
/// (#5431).
fn splittable_map_body(expr: &Expr) -> Option<Vec<&Expr>> {
    let Expr::Builtin(Builtin::Map(body)) = strip_parens(expr) else {
        return None;
    };
    let mut steps = Vec::new();
    push_steps(body, &mut steps);
    let ok = steps.len() >= 2
        && steps.iter().all(|&s| {
            keeps_items(&Expr::Update {
                path: Box::new(Expr::Identity),
                filter: Box::new(Expr::Builtin(Builtin::Map(Box::new(s.clone())))),
            })
        });
    ok.then_some(steps)
}

/// Join `node` ahead of each comma branch of `path` (#5431).
fn join_path(node: &Expr, path: &Expr) -> Expr {
    let mut branches = Vec::new();
    push_branches(path, &mut branches);
    let joined: Vec<Expr> = branches
        .into_iter()
        .map(|branch| {
            let mut steps = Vec::new();
            push_steps(node, &mut steps);
            push_steps(branch, &mut steps);
            // `with(.; . = [1])` writes the root itself.
            if steps.is_empty() {
                Expr::Identity
            } else {
                Expr::pipe(steps.into_iter().cloned().collect())
            }
        })
        .collect();
    match <[Expr; 1]>::try_from(joined) {
        Ok([one]) => one,
        Err(many) => Expr::Comma(many),
    }
}

/// `part`, one part of the filter that updates `node`, as a stage of its own.
///
/// That is a write to a path below `node`, or `node |= part`. `None` for a write whose right side
/// reads `node` and that does not replace it.
fn below(node: &Expr, part: &Expr) -> Option<Expr> {
    let update = |filter: &Expr| Expr::Update {
        path: Box::new(node.clone()),
        filter: Box::new(filter.clone()),
    };
    if written_path(part).is_none() {
        return Some(update(part));
    }
    if let Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. } =
        strip_parens(part)
    {
        if !is_closed_literal(value) {
            let replaces = matches!(strip_parens(part), Expr::Assign { .. })
                && matches!(strip_parens(path), Expr::Identity);
            return replaces.then(|| update(value));
        }
    }
    retarget_write(part, &mut |path| Some(join_path(node, path)))
}

/// `expr`, a pipe with `as` bindings, with each stage that `lift` rewrites. `None` where it does none.
fn lift_stages(expr: &Expr, lift: &dyn Fn(&Expr) -> Option<Expr>) -> Option<Expr> {
    match expr {
        Expr::Paren(inner) => lift(inner).map(Expr::paren),
        Expr::As { expr, var, body } => Some(Expr::As {
            expr: expr.clone(),
            var: var.clone(),
            body: Box::new(lift(body)?),
        }),
        Expr::Pipe(stages) => {
            let lifted: Vec<Option<Expr>> = stages.iter().map(lift).collect();
            lifted.iter().any(Option::is_some).then(|| {
                let written = lifted
                    .into_iter()
                    .zip(stages.iter())
                    .map(|(lifted, stage)| lifted.unwrap_or_else(|| stage.clone()));
                Expr::pipe(written.collect())
            })
        }
        _ => None,
    }
}

/// `expr` with each update that copies below its target written as writes from the document (#9967).
///
/// `with(P; .k = .j | .m = $x)` and `P |= (.k = .j | .m = $x)` are `P.k = P.j | P.m = $x`, and
/// `with(P; . *= {"n": $x})` and `P |= . * {"n": $x}` are `P *= {"n": $x}`, in yq too. The copy
/// passes find the nodes a write reads and writes only in a path from the document.
///
/// `None` where there is no such update, and for one that holds anything but copies, literals, and
/// `del`s of a key, or has a `P` that is not fixed steps down. Over a `P` with several nodes only a
/// merge that reads variables alone, or one `=` of a variable (#10149), is written so: any other right
/// side is read at each node.
///
/// `P |= .x` is `P = P.x` in the same way ([`own_member_as_write`]). `root` is the document.
#[cold]
#[inline(never)]
pub(super) fn lift_scoped_copies(expr: &Expr, root: &OwnedValue) -> Option<Expr> {
    match expr {
        Expr::Update { path, filter } => own_member_as_write(path, filter, root)
            .or_else(|| scoped_copies_as_writes(path, filter)),
        _ => lift_stages(expr, &|stage| lift_scoped_copies(stage, root)),
    }
}

/// `path |= filter` as an assignment, where `filter` is a member of the node at `path` (`.x`,
/// `.[0].k`), or a literal added to, taken from or merged into one (#10081).
///
/// `None` where `root` has no such member: yq's `|=` writes a `null` there, and its `=` nothing.
fn own_member_as_write(path: &Expr, filter: &Expr, root: &OwnedValue) -> Option<Expr> {
    let mut nav = Vec::new();
    push_steps(path, &mut nav);
    let depth = nav.len();
    let (member, literal) = match strip_parens(filter) {
        Expr::Arithmetic {
            op: op @ (ArithOp::Add | ArithOp::Sub | ArithOp::Mul(_)),
            left,
            right,
            ..
        } if depth > 0 && is_closed_literal(right) && !holds_comma_outside_an_array(right) => {
            (&**left, Some((*op, &**right)))
        }
        member => (member, None),
    };
    push_steps(member, &mut nav);
    if nav.len() == depth || !are_fixed_steps(&nav) {
        return None;
    }
    let read = Expr::pipe(nav.into_iter().cloned().collect());
    owned_value_at(root, &meta_path_of(&static_nav_steps(&read)?))?;
    let value = match literal {
        Some((op, literal)) => Expr::arithmetic(op, read, literal.clone()),
        None => read,
    };
    Some(Expr::Assign {
        path: Box::new(strip_parens(path).clone()),
        value: Box::new(value),
    })
}

/// Whether `steps` go down by plain keys and indexes, not by a key that yq may read as an index or a
/// pattern.
fn are_fixed_steps(steps: &[&Expr]) -> bool {
    steps.iter().all(|step| match step {
        Expr::Field(key) => is_plain_key(key),
        Expr::Index { idx, key: None } => *idx >= 0,
        _ => false,
    })
}

/// Whether `.key` names the one key `key`, not an index or a pattern.
pub(super) fn is_plain_key(key: &str) -> bool {
    !key.contains(['*', '?']) && !key_reads_as_non_string(key) && jq::yq_parse_int64(key).is_none()
}

/// Whether `filter`, the right side of an update, builds a new node around its input or around each
/// item of it (`{"k": .}`, `[1, .]`, `map([.])`, `to_entries`), out of that and literals alone (#10073).
///
/// Not `[., .]`: yq adds the one node to the sequence once.
fn wraps_its_node(filter: &Expr) -> bool {
    fn builds(expr: &Expr) -> bool {
        let closed = |e: &Expr| is_closed_literal(e) && !holds_comma_outside_an_array(e);
        let input = |e: &Expr| matches!(strip_parens(e), Expr::Identity) || builds(e);
        match strip_parens(expr) {
            Expr::Array(items) => {
                let mut open = comma_items(items).into_iter().filter(|item| !closed(item));
                open.next().is_some_and(input) && open.next().is_none()
            }
            Expr::Object(entries) => {
                entries.iter().any(|entry| !closed(&entry.value))
                    && entries.iter().all(|entry| {
                        matches!(entry.key, ObjectKey::Literal(_))
                            && (closed(&entry.value) || input(&entry.value))
                    })
            }
            _ => false,
        }
    }
    match strip_parens(filter) {
        Expr::Builtin(Builtin::ToEntries) => true,
        Expr::Builtin(Builtin::Map(body)) => builds(body),
        built => builds(built),
    }
}

/// Whether a node or key in `tree` has a comment or an explicit tag, on it or on lines of its own.
fn holds_a_comment_or_tag(tree: &CommentTree) -> bool {
    let meta = tree.meta();
    let lines = [
        meta.head_comment(),
        meta.foot_comment(),
        meta.value_head(),
        meta.value_foot(),
    ];
    meta.comment.is_some()
        || meta.tag().is_some()
        || lines.iter().any(|lines| !lines.is_empty())
        || match tree {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
            CommentTree::Array(_, items) => items.iter().any(holds_a_comment_or_tag),
            CommentTree::Object(_, fields, keys) => {
                keys.iter()
                    .any(|(key, _)| tree.key_comment(key).is_some() || tree.key_tag(key).is_some())
                    || fields.values().any(holds_a_comment_or_tag)
            }
        }
}

/// `expr` with the update it starts with, where that [`wraps_its_node`], written as an assignment
/// (#10073): `P |= {"k": .}` is `P = {"k": P}`, and `P |= map([.])` is `P = (P | map([.]))`.
///
/// The passes match the items of an update with the document's by position, and gave a scalar's tag
/// and comment to the mapping or sequence around it. They follow what an assignment builds to its nodes.
///
/// `None` where no node of `P` has a comment or tag to misplace: following the nodes takes a snapshot of
/// the whole document, several times the size of a pruned one. `tree` may be the pruned one.
///
/// `None` too where a later stage is anything but a write to a node apart from `P`, where `P` is not
/// fixed steps down, and where an assignment does worse: over an anchor, which it drops, an empty
/// collection, a mis-tagged scalar, or a flow mapping with a comment put after the first entry of another
/// mapping.
#[cold]
#[inline(never)]
pub(super) fn lift_leading_wrap(
    expr: &Expr,
    root: &OwnedValue,
    tree: &CommentTree,
) -> Option<Expr> {
    let (path, filter) = match expr {
        Expr::Update { path, filter } => (strip_parens(path), strip_parens(filter)),
        Expr::Paren(inner) => return lift_leading_wrap(inner, root, tree).map(Expr::paren),
        Expr::Pipe(stages) => {
            let (first, later) = stages.split_first()?;
            let target = meta_path_of(&static_nav_steps(written_path(first)?)?);
            let stays_apart = |stage: &Expr| {
                !may_move_items(stage)
                    && written_path(stage)
                        .and_then(static_nav_steps)
                        .is_some_and(|steps| !meta_paths_overlap(&meta_path_of(&steps), &target))
            };
            if !later.iter().all(stays_apart) {
                return None;
            }
            let mut lifted = vec![lift_leading_wrap(first, root, tree)?];
            lifted.extend(later.iter().cloned());
            return Some(Expr::pipe(lifted));
        }
        _ => return None,
    };
    let mut nav = Vec::new();
    push_steps(path, &mut nav);
    if nav.is_empty() || !are_fixed_steps(&nav) || !wraps_its_node(filter) {
        return None;
    }
    let steps = static_nav_steps(path)?;
    let node = comment_tree_at_path(tree, &steps).filter(|node| holds_a_comment_or_tag(node))?;
    let is_empty = match owned_value_at(root, &meta_path_of(&steps)) {
        Some(OwnedValue::Array(items)) => items.is_empty(),
        Some(OwnedValue::Object(fields)) => fields.is_empty(),
        _ => false,
    };
    let after_an_entry = jq::walk::any_subexpr(filter, &mut |e| {
        matches!(e, Expr::Object(entries)
            if entries.iter().skip(1).any(|entry| !is_closed_literal(&entry.value)))
    });
    let is_commented_flow = |node: &CommentTree| {
        matches!(node, CommentTree::Object(meta, fields, _)
            if meta.style == "flow" && meta.comment.is_some() && !fields.is_empty())
    };
    let loses_a_comment = after_an_entry
        && (is_commented_flow(node)
            || match node {
                CommentTree::Array(_, items) => items.iter().any(is_commented_flow),
                CommentTree::Object(_, fields, _) => fields.values().any(is_commented_flow),
                _ => false,
            });
    if is_empty
        || loses_a_comment
        || tree_has_anchor_or_alias(node)
        || tree_has_any_mistagged_spelling(tree)
    {
        return None;
    }
    let value = if matches!(filter, Expr::Builtin(_)) {
        Expr::paren(Expr::pipe(vec![path.clone(), filter.clone()]))
    } else {
        let nav: Vec<Expr> = nav.into_iter().cloned().collect();
        made_at(filter, &nav)?
    };
    Some(Expr::Assign {
        path: Box::new(path.clone()),
        value: Box::new(value),
    })
}

/// [`lift_scoped_copies`] for the one update `path |= filter`.
fn scoped_copies_as_writes(path: &Expr, filter: &Expr) -> Option<Expr> {
    let is_root = |e: &Expr| matches!(strip_parens(e), Expr::Identity);
    let binds = |e: &Expr| jq::walk::any_subexpr(e, &mut |e| matches!(e, Expr::Var(_)));
    let mut steps = Vec::new();
    push_steps(path, &mut steps);
    if steps.is_empty() || binds(path) {
        return None;
    }
    let one_node = are_fixed_steps(&steps);
    let nav: Vec<Expr> = steps.into_iter().cloned().collect();
    let mut parts = Vec::new();
    push_steps(filter, &mut parts);
    if let [part] = parts.as_slice() {
        let combined = match part {
            Expr::Arithmetic {
                op, left, right, ..
            } if is_root(left) => match op {
                ArithOp::Add => Some((AssignOp::Add, right)),
                ArithOp::Mul(flags) => Some((AssignOp::Mul(*flags), right)),
                _ => None,
            },
            Expr::CompoundAssign {
                op: op @ AssignOp::Mul(_),
                path,
                value,
            } if is_root(path) => Some((*op, value)),
            _ => None,
        };
        if let Some((op, value)) = combined {
            // The merge pass follows one that reads no variable as it is written.
            let value = if !binds(value) {
                return None;
            } else if one_node {
                made_at(value, &nav)?
            } else if matches!(op, AssignOp::Mul(_)) && reads_variables_alone(value) {
                (**value).clone()
            } else {
                return None;
            };
            return Some(Expr::CompoundAssign {
                op,
                path: Box::new(path.clone()),
                value: Box::new(value),
            });
        }
    }
    let below = |target: &Expr| {
        let mut steps = Vec::new();
        push_steps(target, &mut steps);
        are_fixed_steps(&steps).then(|| Box::new(join_path(path, target)))
    };
    if !one_node {
        // Not with a second write: a `select` in `path` may name other nodes after the first.
        let [Expr::Assign { path, value }] = parts.as_slice() else {
            return None;
        };
        let names_nodes = nav.iter().all(|step| {
            matches!(
                step,
                Expr::Field(_)
                    | Expr::Index { .. }
                    | Expr::Iterate
                    | Expr::Comma(_)
                    | Expr::Builtin(Builtin::Select(_))
            )
        });
        return (names_nodes && is_variable_read(value))
            .then(|| below(path))
            .flatten()
            .map(|path| Expr::Assign {
                path,
                value: value.clone(),
            });
    }
    let mut writes = Vec::with_capacity(parts.len());
    let mut copies = false;
    for part in parts {
        writes.push(match part {
            Expr::Assign { path, value } => {
                copies |= !is_closed_literal(value);
                Expr::Assign {
                    path: below(path)?,
                    value: Box::new(made_at(value, &nav)?),
                }
            }
            Expr::CompoundAssign {
                op: op @ (AssignOp::Add | AssignOp::Sub | AssignOp::Mul(_)),
                path,
                value,
            } => {
                copies |= !is_closed_literal(value);
                Expr::CompoundAssign {
                    op: *op,
                    path: below(path)?,
                    value: Box::new(made_at(value, &nav)?),
                }
            }
            Expr::Builtin(Builtin::Del(target)) if !is_root(target) && !may_move_items(part) => {
                Expr::Builtin(Builtin::Del(below(target)?))
            }
            _ => return None,
        });
    }
    copies.then(|| Expr::pipe(writes))
}

/// Whether `expr`, the right side of a merge, reads no node but those of variables.
fn reads_variables_alone(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Array(inner) => reads_variables_alone(inner),
        Expr::Comma(items) => items.iter().all(reads_variables_alone),
        Expr::Object(entries) => entries.iter().all(|entry| {
            matches!(entry.key, ObjectKey::Literal(_)) && reads_variables_alone(&entry.value)
        }),
        read => is_closed_literal(read) || is_variable_read(read),
    }
}

/// `expr` with each update that deletes below its target written as writes from the document (#9215).
///
/// `with(P; del(Q) | R = 1)` is `del(P | Q) | (P | R) = 1`, and so are `P |= del(Q)` and
/// `P |= map(del(Q))`. The presentation passes follow a `del` by the path it names, and read an update
/// as a write to all of `P`.
///
/// `None` where there is no such update, or none that can be written so: its body has a part that is no
/// write, one that reads another node, or one that asks where a node stands or for its metadata, but for
/// the key of an item ([`asks_items_for_keys_alone`]). Nor for a `P` that is not there, which the update
/// creates.
#[cold]
#[inline(never)]
pub(super) fn lift_scoped_dels(expr: &Expr, root: &OwnedValue) -> Option<Expr> {
    match expr {
        Expr::Update { path, filter } if may_move_items(filter) => {
            if holds_write(path)
                || reads_node_context(path)
                || !asks_items_for_keys_alone(filter)
                || rereads_differently(path)
                || rereads_differently(filter)
            {
                return None;
            }
            let mut steps = Vec::new();
            push_steps(path, &mut steps);
            let selects = |step: &Expr| matches!(step, Expr::Builtin(Builtin::Select(_)));
            let mut fixed = Vec::new();
            let mut one_node = true;
            for step in &steps {
                if matches!(step, Expr::Iterate) || selects(step) {
                    one_node = false;
                } else if !static_path_steps(step, &mut fixed) {
                    return None;
                }
            }
            let node = one_node.then(|| read_owned_at(root, &fixed)).flatten();
            if one_node && !matches!(node, Some(OwnedValue::Array(_) | OwnedValue::Object(_))) {
                return None;
            }
            let (target, body) = match strip_parens(filter) {
                Expr::Builtin(Builtin::Map(each)) => {
                    if !matches!(node, Some(OwnedValue::Array(_))) {
                        return None;
                    }
                    let items = Expr::pipe(vec![path.as_ref().clone(), Expr::Iterate]);
                    (items, each.as_ref())
                }
                body => (path.as_ref().clone(), body),
            };
            let mut parts = Vec::new();
            push_steps(body, &mut parts);
            // A condition is asked once for all the parts.
            if parts.len() > 1 && steps.iter().any(|step| selects(step)) {
                return None;
            }
            let writes: Option<Vec<Expr>> = parts
                .iter()
                .map(|part| {
                    if deletes_its_node(part) {
                        return None;
                    }
                    written_path(part)?;
                    let write = below(&target, part)?;
                    Some(lift_scoped_dels(&write, root).unwrap_or(write))
                })
                .collect();
            Some(Expr::pipe(writes?))
        }
        _ => lift_stages(expr, &|stage| lift_scoped_dels(stage, root)),
    }
}

/// Whether `filter`, the filter of an update, asks where a node stands only as a `del` in it that
/// selects items by their key does (`del(.a[] | select(key == 0))`, #5431).
///
/// Such a `key` is the same when the path starts at the document. Anywhere else in an update (`[key]`,
/// `.a[-1] | select(key == 2)`, `path`) the evaluator may answer it otherwise than from there.
fn asks_items_for_keys_alone(filter: &Expr) -> bool {
    fn compares_key(condition: &Expr) -> bool {
        match strip_parens(condition) {
            Expr::Builtin(Builtin::Key) => true,
            Expr::Compare { left, right, .. }
            | Expr::Arithmetic { left, right, .. }
            | Expr::And(left, right)
            | Expr::Or(left, right) => compares_key(left) && compares_key(right),
            read => !reads_node_context(read),
        }
    }
    fn selects_by_key(path: &Expr) -> bool {
        let mut branches = Vec::new();
        push_branches(path, &mut branches);
        branches.iter().all(|branch| {
            let mut steps = Vec::new();
            push_steps(branch, &mut steps);
            let mut on_item = false;
            steps.iter().all(|step| match step {
                Expr::Builtin(Builtin::Select(condition)) => {
                    !reads_node_context(condition) || (on_item && compares_key(condition))
                }
                step => {
                    on_item = matches!(step, Expr::Iterate);
                    !reads_node_context(step)
                }
            })
        })
    }
    let mut parts = Vec::new();
    push_steps(filter, &mut parts);
    parts.iter().all(|part| match part {
        Expr::Builtin(Builtin::Del(path)) => selects_by_key(path),
        Expr::Builtin(Builtin::Map(each)) => asks_items_for_keys_alone(each),
        Expr::Update { path, filter } => {
            !reads_node_context(path) && asks_items_for_keys_alone(filter)
        }
        part => !reads_node_context(part),
    })
}

/// Whether `expr` moves the items of a sequence, a `del` aside, in any of its stages.
///
/// A `del` of items beside such a stage is not always replayed on the document the stage leaves (#9215).
pub(super) fn moves_a_sequence(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        moves_items(e)
            || matches!(e, Expr::Builtin(Builtin::Map(_) | Builtin::Filter(_)))
            || matches!(e, Expr::Update { filter, .. } if ArrayWriteShape::of_reshape(filter).is_reshape())
    })
}

/// Whether `expr` has an assignment whose right side is no literal, and so may copy a node.
pub(super) fn may_copy_a_node(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Assign { value, .. }
                | Expr::CompoundAssign { value, .. }
                | Expr::AlternativeAssign { value, .. }
                if !is_closed_literal(value)
        )
    })
}

/// Whether the presentation passes follow `expr`, the answer of [`lift_scoped_dels`], as well as the
/// update it was written from (#9215).
///
/// Beside a `del` of items, a copy keeps its presentation only where the whole pipe is replayed a stage
/// at a time ([`ChainStage`]), which a `+= 1` ends too.
pub(super) fn follows_lifted_dels(expr: &Expr) -> bool {
    let replayed = |stage: &&Expr| {
        chain_stages_of(stage).is_some_and(|read| {
            read.iter().all(|stage| match stage {
                ChainStage::Add(_, added, _) => matches!(
                    added,
                    OwnedValue::Array(_) | OwnedValue::Object(_) | OwnedValue::String(_)
                ),
                _ => true,
            })
        })
    };
    if moves_a_sequence(expr) {
        return false;
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    !may_copy_a_node(expr) || stages.iter().all(replayed)
}

/// Whether `part`, one part of the filter that updates a node, may delete that node or a slice of it
/// (`del(.)`, `del(select(..))`, `del(..)`): a path that does not start with a step down.
fn deletes_its_node(part: &Expr) -> bool {
    // `(.a, .b)[0]` starts with the steps of each branch.
    fn may_stay_at_its_node(path: &Expr) -> bool {
        let mut branches = Vec::new();
        push_branches(path, &mut branches);
        branches.iter().any(|branch| {
            let mut steps = Vec::new();
            push_steps(branch, &mut steps);
            match steps.first().copied() {
                Some(
                    Expr::Field(_) | Expr::Index { .. } | Expr::IndexExpr { .. } | Expr::Iterate,
                ) => false,
                Some(union @ Expr::Comma(_)) => may_stay_at_its_node(union),
                _ => true,
            }
        })
    }
    match part {
        Expr::Builtin(Builtin::Del(path)) => may_stay_at_its_node(path),
        _ => is_self_deleting_update_filter(part),
    }
}

/// Whether writes to `targets`, all static, do the same one after the other as they do at once.
///
/// None may be at or below another, and no `del` may renumber the items another one goes through.
fn are_independent(targets: &[Expr], deletes: bool) -> bool {
    let paths: Vec<Vec<PathStep>> = targets
        .iter()
        .map(|target| {
            let mut steps = Vec::new();
            static_path_steps(target, &mut steps);
            steps
        })
        .collect();
    let disturbs = |a: &[PathStep], b: &[PathStep]| {
        let renumbers = || match a.split_last() {
            Some((PathStep::Key(key), _)) if jq::yq_parse_int64(key).is_none() => false,
            Some((_, array)) => path_prefix_may_overlap(b, array),
            None => true,
        };
        a == b || path_prefix_may_overlap(b, a) || (deletes && renumbers())
    };
    paths.iter().enumerate().all(|(at, a)| {
        paths
            .iter()
            .enumerate()
            .all(|(other, b)| at == other || !disturbs(a, b))
    })
}

impl FixedWrites<'_> {
    /// Add `stage`, as one stage or as several.
    fn push(&mut self, stage: &Expr) -> Option<()> {
        if keeps_items(stage) {
            self.stages.push(stage.clone());
            return (self.stages.len() <= MOST_STAGES).then_some(());
        }
        if self.push_split_map(stage).is_some() {
            return Some(());
        }
        let path = written_path(stage)?;
        // A node copied to several places is read once, not again after each of the writes.
        // Nor are the nodes that a `+=` adds to several.
        let reads_nodes = match strip_parens(stage) {
            Expr::Assign { value, .. } => static_path_steps(value, &mut Vec::new()),
            Expr::CompoundAssign { value, .. } => !is_closed_literal(value),
            _ => false,
        };
        if reads_nodes {
            return None;
        }
        let mut steps = Vec::new();
        if static_path_steps_each(path, true, &mut steps) {
            // `with(P; A | B)` and `P |= (A | B)` run each part on the nodes at `P`.
            if let Expr::Update { filter, .. } = strip_parens(stage) {
                let mut parts = Vec::new();
                push_steps(filter, &mut parts);
                if parts.len() > 1 || parts.iter().any(|part| written_path(part).is_some()) {
                    return self.push_parts(path, &parts);
                }
            }
            if !steps.contains(&PathStep::Each) {
                return None;
            }
        }
        let targets = self.targets(path)?;
        let deletes = matches!(strip_parens(stage), Expr::Builtin(_));
        if deletes && targets.len() > 1 {
            let combined = Expr::Builtin(Builtin::Del(Box::new(Expr::Comma(targets.clone()))));
            if keeps_items(&combined) {
                self.stages.push(combined);
                return (self.stages.len() <= MOST_STAGES).then_some(());
            }
        }
        if !are_independent(&targets, deletes) {
            return None;
        }
        targets.iter().try_for_each(|target| {
            self.push(&retarget_write(stage, &mut |_| Some(target.clone()))?)
        })
    }

    /// Split `P |= map(s1 | s2 | ...)` or `P = (P | map(s1 | s2 | ...))` into one stage per step
    /// when `P` is a static path currently holding an array (#5431).
    fn push_split_map(&mut self, stage: &Expr) -> Option<()> {
        let mut steps = Vec::new();
        let (path, filter) = match strip_parens(stage) {
            Expr::Update { path, filter } if static_path_steps(path, &mut steps) => {
                (path.as_ref(), filter.as_ref())
            }
            Expr::Assign { path, value } if static_path_steps(path, &mut steps) => {
                (path.as_ref(), self_pipe_tail(&steps, value)?)
            }
            _ => return None,
        };
        let body_steps = splittable_map_body(filter)?;
        if self.stages.len() + body_steps.len() > MOST_STAGES
            || !matches!(
                read_owned_at(self.document()?, &steps),
                Some(OwnedValue::Array(_))
            )
        {
            return None;
        }
        for step in body_steps {
            self.stages.push(Expr::Update {
                path: Box::new(path.clone()),
                filter: Box::new(Expr::Builtin(Builtin::Map(Box::new(step.clone())))),
            });
        }
        Some(())
    }

    /// Add each of `parts`, recording any path emptied midway after a value-making step (#5431).
    fn push_parts(&mut self, path: &Expr, parts: &[&Expr]) -> Option<()> {
        let (mut first_value_stage, mut emptied) = (None, Vec::new());
        let is_empty = |v: &OwnedValue| matches!(v, OwnedValue::Array(items) if items.is_empty());
        for (at, part) in parts.iter().enumerate() {
            if first_value_stage.is_none() && written_path(part).is_none() {
                first_value_stage = Some(self.stages.len());
            }
            self.push(&below(path, part)?)?;
            if first_value_stage.is_some()
                && at + 1 < parts.len()
                && evaluate_input_quiet(self.document()?, path)?
                    .iter()
                    .any(is_empty)
            {
                for target in self.targets(path)? {
                    let mut steps = Vec::new();
                    if static_path_steps(&target, &mut steps)
                        && read_owned_at(self.document()?, &steps).is_some_and(is_empty)
                        && !emptied.contains(&steps)
                    {
                        emptied.push(steps);
                    }
                }
            }
        }
        if let (Some(first_stage), Some(last_stage)) =
            (first_value_stage, self.stages.len().checked_sub(1))
        {
            if last_stage >= first_stage {
                for path in emptied {
                    self.keep_flow.push(KeepFlowWindow {
                        first_stage,
                        last_stage,
                        path,
                    });
                }
            }
        }
        Some(())
    }

    /// The static paths of the nodes `path` names in the document the stages so far leave.
    fn targets(&mut self, path: &Expr) -> Option<Vec<Expr>> {
        let mut branches = Vec::new();
        push_branches(path, &mut branches);
        let mut targets = Vec::new();
        for branch in branches {
            if static_path_steps(branch, &mut Vec::new()) {
                targets.push(branch.clone());
                continue;
            }
            // No right side to look at: `keeps_items` takes only those that read no other node.
            let nothing = Expr::Literal(Literal::Null);
            match name_targets(branch, &nothing, self.document()?, MOST_STAGES, true)? {
                Expr::Comma(named) => targets.extend(named),
                one => targets.push(one),
            }
        }
        Some(targets)
    }

    /// The document the stages so far leave.
    fn document(&mut self) -> Option<&OwnedValue> {
        if self.applied < self.stages.len() {
            let stages = Expr::pipe(self.stages[self.applied..].to_vec());
            let [next] =
                <[OwnedValue; 1]>::try_from(evaluate_input_quiet(&self.doc, &stages)?).ok()?;
            self.doc = std::borrow::Cow::Owned(next);
            self.applied = self.stages.len();
        }
        Some(&self.doc)
    }
}
