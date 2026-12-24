//! A write that selects by `line` or `column` below nodes an earlier stage moved, copied or rebuilt
//! (#9645). The evaluator has no position for such a node and answers `0`, so the write would take
//! the wrong ones, often all of them. It is refused, on the program's syntax alone.

use super::*;

/// A step from the document's root.
#[derive(Clone, PartialEq)]
enum Step {
    Key(String),
    /// `[]`, or an index, which a `del` or a slice may have shifted.
    Any,
    /// `..`
    Below,
}

type Route = Vec<Step>;

/// How many steps below a value its nearest node with an unknown position is, and whether the value
/// is certain to be a container.
type Unknown = (usize, bool);

/// Nodes a stage wrote, and what is unknown below them.
type Moved = (Route, Unknown);

/// Whether a node at `target` may be one whose position is not known.
fn reaches((at, (below, container)): &Moved, target: &[Step]) -> bool {
    for (depth, step) in target.iter().enumerate() {
        match (step, at.get(depth)) {
            // `..` gives the scalars too, so what may be one alone is not reason to refuse.
            (Step::Below, _) => return *container,
            (_, None) => break,
            (Step::Key(a), Some(Step::Key(b))) if a != b => return false,
            _ => {}
        }
    }
    // The written node itself keeps its position, or has none in yq either.
    target.len() >= at.len() + (*below).max(1)
}

fn stepped(mut routes: Vec<Route>, step: &Step) -> Vec<Route> {
    for route in &mut routes {
        route.push(step.clone());
    }
    routes
}

/// The nodes `path` names from those at `from`, with those it selects by position added to
/// `selects`. `None` for a path that does more than step down and select.
fn walk(path: &Expr, from: Vec<Route>, selects: &mut Vec<Route>) -> Option<Vec<Route>> {
    match path {
        Expr::Identity | Expr::Slice { .. } => Some(from),
        Expr::Builtin(Builtin::Select(cond)) => {
            if jq::walk::uses_position_builtins(cond) {
                selects.extend(from.iter().cloned());
            }
            Some(from)
        }
        Expr::Paren(target) | Expr::Optional(target) | Expr::SliceExpr { target, .. } => {
            walk(target, from, selects)
        }
        Expr::Pipe(stages) => stages
            .iter()
            .try_fold(from, |at, stage| walk(stage, at, selects)),
        Expr::Comma(paths) => {
            let mut all = Vec::new();
            for path in paths {
                all.extend(walk(path, from.clone(), selects)?);
            }
            // A bound on what a pipe of commas multiplies to: a longer target is not looked at.
            (all.len() <= 256).then_some(all)
        }
        Expr::Field(name) if !name.contains(['*', '?']) => {
            Some(stepped(from, &Step::Key(name.clone())))
        }
        Expr::Field(_) | Expr::Iterate | Expr::Index { .. } => Some(stepped(from, &Step::Any)),
        Expr::IndexExpr { target, .. } => Some(stepped(walk(target, from, selects)?, &Step::Any)),
        Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys => {
            Some(stepped(from, &Step::Below))
        }
        _ => None,
    }
}

/// Whether `stage` hands on the node it is given, whatever it writes below it.
fn keeps_node(stage: &Expr) -> bool {
    use Builtin::{Del, Select, SortKeys, SortKeysOneLevel};
    if let Expr::Arithmetic {
        op, left, right, ..
    } = stage
    {
        // A merge leaves the members of `.` where they are, and a literal adds none that moved.
        return matches!(op, ArithOp::Mul(_))
            && matches!(strip_parens(left), Expr::Identity)
            && is_closed_literal(right);
    }
    matches!(
        stage,
        Expr::Identity | Expr::Assign { .. } | Expr::Update { .. }
    ) || matches!(stage, Expr::CompoundAssign { .. } | Expr::MetaAssign { .. })
        || matches!(
            stage,
            Expr::Builtin(Select(_) | Del(_) | SortKeys(_) | SortKeysOneLevel)
        )
}

/// Where the value of `expr` holds nodes of the document. `None` where it is built from literals or
/// by a function whose result has no position in yq (`length`, `to_yaml`), or is not one of these.
fn copied(expr: &Expr) -> Option<Unknown> {
    use Builtin::{Filter, Flatten, FlattenDepth, GroupBy, Map, MapValues, Reverse, Shuffle};
    use Builtin::{Sort, SortBy, ToEntries, Unique, UniqueBy};
    let below = |(depth, _): Unknown| (depth + 1, true);
    match strip_parens(expr) {
        stage if keeps_node(stage) => Some((0, false)),
        Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Iterate
        | Expr::IndexExpr { .. }
        | Expr::Slice { .. }
        | Expr::SliceExpr { .. }
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys => Some((0, false)),
        Expr::Optional(inner) => copied(inner),
        Expr::Pipe(stages) => stages.iter().try_fold((0, false), |at, stage| {
            if keeps_node(strip_parens(stage)) {
                Some(at)
            } else {
                copied(stage)
            }
        }),
        Expr::Comma(parts) => parts.iter().filter_map(copied).min(),
        // yq gives a result the left operand's position.
        Expr::Arithmetic { left, right, .. } | Expr::Alternative(left, right) => {
            [left, right].into_iter().filter_map(|e| copied(e)).min()
        }
        Expr::Array(items) => copied(items).map(below),
        Expr::Object(entries) => {
            let values = entries.iter().filter_map(|entry| copied(&entry.value));
            values.min().map(below)
        }
        Expr::Builtin(
            Reverse | Sort | SortBy(_) | Unique | UniqueBy(_) | Shuffle | Flatten | FlattenDepth(_)
            | Filter(_) | MapValues(_),
        ) => Some((0, true)),
        Expr::Builtin(GroupBy(_) | ToEntries) => Some((2, true)),
        Expr::Builtin(Map(f)) => copied(f).map(below),
        _ => None,
    }
}

/// Records what `stage` moves, run on the nodes at `from`, and answers the nodes the stage after it
/// runs on. `None` for a stage that is not followed.
fn follow(stage: &Expr, from: Vec<Route>, moves: &mut Vec<Moved>) -> Option<Vec<Route>> {
    let record = |moves: &mut Vec<Moved>, routes: &[Route], unknown: Unknown| {
        let known = routes.iter().filter(|route| !route.contains(&Step::Below));
        moves.extend(known.map(|route| (route.clone(), unknown)));
    };
    let targets = |path: &Expr| walk(path, from.clone(), &mut Vec::new()).unwrap_or_default();
    // What is written over or deleted takes the nodes below it along: a path of fields alone.
    let forget = |moves: &mut Vec<Moved>, path: &Expr| {
        let mut steps = Vec::new();
        pipe_stages(path, &mut steps);
        if steps.iter().all(|step| matches!(step, Expr::Field(_))) {
            for target in targets(path) {
                moves.retain(|(at, _)| !at.starts_with(&target));
            }
        }
    };
    let stage = strip_parens(stage);
    match stage {
        // The items that a `-=` leaves lose their positions, whatever it takes away.
        Expr::CompoundAssign { op, path, value } if *op == AssignOp::Sub => {
            if !matches!(strip_parens(value), Expr::Literal(_)) {
                let container = matches!(strip_parens(value), Expr::Array(_));
                record(moves, &targets(path), (0, container));
            }
        }
        Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. } => {
            if let Some(unknown) = copied(value) {
                record(moves, &targets(path), unknown);
            } else if matches!(stage, Expr::Assign { .. }) && is_closed_literal(value) {
                forget(moves, path);
            }
        }
        Expr::Update { path, filter } => {
            let targets = targets(path);
            let mut stages = Vec::new();
            pipe_stages(filter, &mut stages);
            if stages.iter().all(|stage| keeps_node(stage)) {
                for stage in stages {
                    follow(stage, targets.clone(), moves)?;
                }
            } else if let Some(unknown) = copied(filter) {
                record(moves, &targets, unknown);
            }
        }
        Expr::Builtin(Builtin::Del(path)) => forget(moves, path),
        _ if keeps_node(stage) => {}
        Expr::Array(_) | Expr::Object(_) | Expr::Builtin(_) | Expr::Slice { .. } => {
            record(moves, &from, copied(stage)?);
        }
        _ => return walk(stage, from.clone(), &mut Vec::new()),
    }
    Some(from)
}

/// The stages of `expr`, out of their parentheses and nested pipes.
fn pipe_stages<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match strip_parens(expr) {
        Expr::Pipe(stages) if stages.len() > 1 => {
            for stage in stages {
                pipe_stages(stage, out);
            }
        }
        stage => out.push(stage),
    }
}

/// `program` with its first write that selects by position among nodes an earlier stage moved,
/// copied or rebuilt made an error, which is raised only where the write would run. `None` for a
/// program with no such write.
#[cold]
#[inline(never)]
pub(super) fn refuse_unknown_positions(program: &Expr) -> Option<Expr> {
    let mut stages = Vec::new();
    pipe_stages(program, &mut stages);
    let mut moves: Vec<Moved> = Vec::new();
    let mut from = vec![Route::new()];
    for (at, stage) in stages.iter().enumerate() {
        if let Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::Builtin(Builtin::Del(path)) = stage
        {
            let mut selects = Vec::new();
            // What the target selects before a step that is not followed is still selected.
            let _ = walk(path, from.clone(), &mut selects);
            let unknown = |target: &Route| moves.iter().any(|moved| reaches(moved, target));
            if selects.iter().any(unknown) {
                let message = "cannot select what to write by line or column here: an earlier \
                    stage moved, copied or rebuilt the nodes (#9645)";
                let message = Expr::Literal(Literal::String(message.into()));
                let mut refused: Vec<Expr> = stages[..at].iter().map(|s| (*s).clone()).collect();
                // An update, as over no node it raises nothing, where `error` alone does in yq.
                refused.push(Expr::Update {
                    path: Box::new(Expr::Identity),
                    filter: Box::new(Expr::Error(Some(Box::new(message)))),
                });
                return Some(Expr::pipe(refused));
            }
        }
        from = follow(stage, from, &mut moves)?;
    }
    None
}
