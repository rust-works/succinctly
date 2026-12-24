//! A write that selects by `line` or `column` below nodes an earlier stage moved, copied or rebuilt
//! (#9645). The evaluator has no position for such a node and answers `0`, so the write would take
//! the wrong ones, often all of them. It is refused, on the program's syntax alone.

use super::*;
use succinctly::jq::CompareOp;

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

/// A node a stage wrote, and what is unknown there.
#[derive(Clone)]
struct Moved {
    at: Route,
    /// How many steps below `at` the nearest node with an unknown position is.
    below: usize,
    /// Whether the node at `at` is certain to be a container.
    container: bool,
    /// The unknown nodes stand beside others that kept their positions.
    added: bool,
    /// A merge put them there: a member of `at` is where it was, or on line `0` in yq too.
    merged: bool,
}

/// Nodes a write selects by position, and whether its condition may hold at line and column `0`.
type Selected = (Route, bool);

/// Whether a write that selects at `target` may take a node whose position is not known.
fn reaches(moved: &Moved, (target, at_zero): &Selected) -> bool {
    if moved.added && !at_zero {
        return false;
    }
    for (depth, step) in target.iter().enumerate() {
        match (step, moved.at.get(depth)) {
            // Which nodes a write through `..` took is not known, nor whether what a target with
            // `..` finds is more than a scalar. Only a wrong selection is reason to refuse.
            (_, Some(Step::Below)) => return *at_zero,
            (Step::Below, _) => return moved.container || *at_zero,
            (_, None) => break,
            (Step::Key(a), Some(Step::Key(b))) if a != b => return false,
            _ => {}
        }
    }
    let member = moved.merged && matches!(target.get(moved.at.len()), Some(Step::Key(_)));
    target.len() >= moved.at.len() + moved.below + usize::from(member)
}

/// Whether `cond` may hold for a node whose `line` and `column` read as `0`.
fn holds_at_zero(cond: &Expr) -> bool {
    match strip_parens(cond) {
        Expr::And(left, right) => holds_at_zero(left) && holds_at_zero(right),
        Expr::Or(left, right) => holds_at_zero(left) || holds_at_zero(right),
        Expr::Compare { op, left, right } => {
            let (Some(left), Some(right)) = (at_zero_value(left), at_zero_value(right)) else {
                return true;
            };
            match op {
                CompareOp::Eq => left == right,
                CompareOp::Ne => left != right,
                CompareOp::Lt => left < right,
                CompareOp::Le => left <= right,
                CompareOp::Gt => left > right,
                CompareOp::Ge => left >= right,
            }
        }
        _ => true,
    }
}

/// The value of a side of a comparison at line and column `0`: a position or an integer literal.
fn at_zero_value(side: &Expr) -> Option<i64> {
    match strip_parens(side) {
        Expr::Builtin(Builtin::Line | Builtin::Column) => Some(0),
        Expr::Literal(Literal::Int(n) | Literal::NumberLiteral(NumberRepr::Int(n), _)) => Some(*n),
        _ => None,
    }
}

/// Records what is `unknown` at each of `to`. `merges`: `None` for nodes that do not stand beside
/// others that kept their positions, else whether a merge added them.
fn record(moves: &mut Vec<Moved>, to: &[Route], (below, container): Unknown, merges: Option<bool>) {
    // What a write through `..` changed may be scalars alone, which keep their positions.
    let written = to
        .iter()
        .filter(|route| container || !route.contains(&Step::Below));
    moves.extend(written.map(|route| Moved {
        at: route.clone(),
        below,
        container,
        added: merges.is_some(),
        merged: merges == Some(true),
    }));
}

/// Records the nodes of the document that adding `value` to those at `to` puts there. `merges`: a
/// member that a merge puts there is on line `0` in yq too, unlike the items of a sequence.
fn record_added(moves: &mut Vec<Moved>, to: &[Route], value: &Expr, merges: bool) {
    if let Expr::Object(entries) = strip_parens(value) {
        for entry in entries {
            let step = match &entry.key {
                ObjectKey::Literal(name) => Step::Key(name.clone()),
                _ => Step::Any,
            };
            let at = stepped(to.to_vec(), &step);
            if matches!(strip_parens(&entry.value), Expr::Object(_)) {
                record_added(moves, &at, &entry.value, merges);
            } else if let Some((below, _)) = copied(&entry.value) {
                record(
                    moves,
                    &at,
                    (below.max(usize::from(merges)), true),
                    Some(merges),
                );
            }
        }
    } else if let Some((below, container)) = copied(value) {
        record(moves, to, (below.max(1), container), Some(merges));
    }
}

fn stepped(mut routes: Vec<Route>, step: &Step) -> Vec<Route> {
    for route in &mut routes {
        route.push(step.clone());
    }
    routes
}

/// The nodes `path` names from those at `from`, with those it selects by position added to
/// `selects`. `None` for a path that does more than step down and select.
fn walk(path: &Expr, from: Vec<Route>, selects: &mut Vec<Selected>) -> Option<Vec<Route>> {
    match path {
        Expr::Identity | Expr::Slice { .. } => Some(from),
        Expr::Builtin(Builtin::Select(cond)) => {
            if jq::walk::uses_position_builtins(cond) {
                let at_zero = holds_at_zero(cond);
                selects.extend(from.iter().map(|at| (at.clone(), at_zero)));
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
    if let Expr::Arithmetic { op, left, .. } = stage {
        // A merge leaves the members of `.` where they are.
        return matches!(op, ArithOp::Mul(_)) && keeps_node(strip_parens(left));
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
        | Expr::RecursiveDescentWithKeys
        | Expr::Var(_) => Some((0, false)),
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
        Expr::Arithmetic { left, right, .. } => {
            let sides = [strip_parens(left), strip_parens(right)];
            let built = |e: &&Expr| matches!(e, Expr::Array(_) | Expr::Object(_));
            let container = sides.iter().any(built);
            let nearest = sides.into_iter().filter_map(copied).min();
            nearest.map(|(depth, known)| (depth, known || container))
        }
        Expr::Alternative(left, right) => [left, right].into_iter().filter_map(|e| copied(e)).min(),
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
    // The written node itself keeps its position, or has none in yq either.
    let moved = |moves: &mut Vec<Moved>, to: &[Route], (below, container): Unknown| {
        record(moves, to, (below.max(1), container), None);
    };
    let targets = |path: &Expr| walk(path, from.clone(), &mut Vec::new()).unwrap_or_default();
    // What is written over or deleted takes the nodes below it along: a path of fields alone.
    let forget = |moves: &mut Vec<Moved>, path: &Expr| {
        let mut steps = Vec::new();
        pipe_stages(path, &mut steps);
        if steps.iter().all(|step| matches!(step, Expr::Field(_))) {
            for target in targets(path) {
                moves.retain(|old| !old.at.starts_with(&target));
            }
        }
    };
    let stage = strip_parens(stage);
    match stage {
        // The items that a `-=` leaves lose their positions, whatever it takes away.
        Expr::CompoundAssign { op, path, value } if *op == AssignOp::Sub => {
            if !matches!(strip_parens(value), Expr::Literal(_)) {
                let container = matches!(strip_parens(value), Expr::Array(_));
                moved(moves, &targets(path), (0, container));
            }
        }
        Expr::CompoundAssign {
            op: op @ (AssignOp::Add | AssignOp::Mul(_)),
            path,
            value,
        } => record_added(moves, &targets(path), value, *op != AssignOp::Add),
        Expr::Assign { path, value } => {
            if let Some(unknown) = copied(value) {
                moved(moves, &targets(path), unknown);
            } else if is_closed_literal(value) {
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
                moved(moves, &targets, unknown);
            }
        }
        Expr::Builtin(Builtin::Del(path)) => forget(moves, path),
        Expr::Arithmetic { left, right, .. } if keeps_node(stage) => {
            follow(left, from.clone(), moves)?;
            record_added(moves, &from, right, true);
        }
        _ if keeps_node(stage) => {}
        Expr::SliceExpr { target, .. } => {
            let at = walk(target, from, &mut Vec::new())?;
            moved(moves, &at, (0, false));
            return Some(at);
        }
        Expr::Array(_) | Expr::Object(_) | Expr::Builtin(_) | Expr::Slice { .. } => {
            moved(moves, &from, copied(stage)?);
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
    refuse_below(program, vec![Route::new()], Vec::new())
}

/// [`refuse_unknown_positions`] for a `program` that runs on the nodes at `from`, after `moves`.
fn refuse_below(program: &Expr, mut from: Vec<Route>, mut moves: Vec<Moved>) -> Option<Expr> {
    let mut stages = Vec::new();
    pipe_stages(program, &mut stages);
    for (at, stage) in stages.iter().enumerate() {
        if let Some(refused) = refuse_stage(stage, &from, &moves) {
            let mut all: Vec<Expr> = stages[..at].iter().map(|s| (*s).clone()).collect();
            all.push(refused);
            // The stages after it still run over no node: a literal there prints.
            all.extend(stages[at + 1..].iter().map(|s| (*s).clone()));
            return Some(Expr::pipe(all));
        }
        from = follow(stage, from, &mut moves)?;
    }
    None
}

/// `stage` made an error, or with an error in it, where it writes as [`refuse_unknown_positions`]
/// says.
fn refuse_stage(stage: &Expr, from: &[Route], moves: &[Moved]) -> Option<Expr> {
    if let Expr::Assign { path, .. }
    | Expr::Update { path, .. }
    | Expr::CompoundAssign { path, .. }
    | Expr::Builtin(Builtin::Del(path)) = stage
    {
        let mut selects = Vec::new();
        // What the target selects before a step that is not followed is still selected.
        let targets = walk(path, from.to_vec(), &mut selects);
        let unknown = |target: &Selected| moves.iter().any(|moved| reaches(moved, target));
        if selects.iter().any(unknown) {
            let message = "cannot select what to write by line or column here: an earlier \
                stage moved, copied or rebuilt the nodes (#9645)";
            let message = Expr::Literal(Literal::String(message.into()));
            // An update, as over no node it raises nothing, where `error` alone does in yq.
            return Some(Expr::Update {
                path: Box::new(Expr::Identity),
                filter: Box::new(Expr::Error(Some(Box::new(message)))),
            });
        }
        let Expr::Update { filter, .. } = stage else {
            return None;
        };
        return Some(Expr::Update {
            path: path.clone(),
            filter: Box::new(refuse_below(filter, targets?, moves.to_vec())?),
        });
    }
    let Expr::As { expr, var, body } = stage else {
        return None;
    };
    Some(Expr::As {
        expr: expr.clone(),
        var: var.clone(),
        body: Box::new(refuse_below(body, from.to_vec(), moves.to_vec())?),
    })
}
