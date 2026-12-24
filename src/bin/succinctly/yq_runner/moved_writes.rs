//! The writes of a pipe that moves an array's items, each written as writes to fixed nodes, for the
//! stage-by-stage reconcile (#5431).
//!
//! That reconcile follows a stage only where [`keeps_items`] knows it. `.[.k][0] = "z"`,
//! `(.d[0], .k) = "z"`, `with(.d; .[0] = "z")` and `.d |= (.[0] = "z" | reverse)` are such stages in
//! another spelling, and yq answers each as it answers the plain one.

use super::*;

/// The most stages a pipe is written as: each is evaluated and reconciled on its own.
const MOST_STAGES: usize = 32;

/// The stages found so far, and the document they leave.
struct FixedWrites<'d> {
    stages: Vec<Expr>,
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
) -> Option<Expr> {
    let mut moves_items = |e: &Expr| match e {
        Expr::Slice { .. }
        | Expr::Builtin(
            Builtin::Reverse
            | Builtin::Sort
            | Builtin::SortBy(_)
            | Builtin::Unique
            | Builtin::UniqueBy(_),
        ) => true,
        Expr::Arithmetic { left, .. } => matches!(strip_parens(left), Expr::Array(_)),
        _ => false,
    };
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
        doc: std::borrow::Cow::Borrowed(root),
        applied: 0,
    };
    for stage in stages {
        writes.push(stage)?;
    }
    Some(Expr::pipe(writes.stages))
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
fn written_path(stage: &Expr) -> Option<&Expr> {
    match strip_parens(stage) {
        Expr::Assign { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::Update { path, .. }
        | Expr::Builtin(Builtin::Del(path)) => Some(path),
        _ => None,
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
    retarget_write(part, &mut |path| {
        let mut steps = Vec::new();
        push_steps(node, &mut steps);
        push_steps(path, &mut steps);
        // `with(.; . = [1])` writes the root itself.
        Some(if steps.is_empty() {
            Expr::Identity
        } else {
            Expr::pipe(steps.into_iter().cloned().collect())
        })
    })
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
        let path = written_path(stage)?;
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
        if !are_independent(&targets, deletes) {
            return None;
        }
        targets.iter().try_for_each(|target| {
            self.push(&retarget_write(stage, &mut |_| Some(target.clone()))?)
        })
    }

    /// Add each of `parts`, which run one after the other on the nodes at `path`.
    ///
    /// A part that is no write (`.[1:]`, `reverse`) makes a new value, and only the last one's is
    /// stored: in `.arr |= (.[1:] | . + ["n"])` yq's `arr` is never empty and keeps its style and
    /// comment. As stages of their own the parts would empty it, so `None` where one does.
    fn push_parts(&mut self, path: &Expr, parts: &[&Expr]) -> Option<()> {
        let mut makes_value = false;
        for (at, part) in parts.iter().enumerate() {
            self.push(&below(path, part)?)?;
            makes_value |= written_path(part).is_none();
            if makes_value && at + 1 < parts.len() {
                let nodes = evaluate_input_quiet(self.document()?, path)?;
                let is_empty = |node: &OwnedValue| matches!(node, OwnedValue::Array(items) if items.is_empty());
                if nodes.iter().any(is_empty) {
                    return None;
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
