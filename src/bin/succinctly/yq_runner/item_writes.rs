//! Writes behind a `select` that asks where the item it is given stands (#9854):
//! `.s[] | select(line == 9).n = "z"`, `with(.s[]; select(key == 1) = 9)`.
//!
//! The evaluator resolves the target of such a write over a value, which has no line and no key, so
//! each `line` was `0` and each `key` empty: the write took every item or none, with exit code 0.
//! As its target starts with the `select`, the write is `if COND then WRITE else . end`, whose
//! condition is evaluated at the item.

use super::*;

/// Whether `expr` answers one value for every node and is made of `line`, `column`, `key`, `.`,
/// fields, literals, comparisons, `and`, `or` and `not`.
fn is_condition(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Literal(_)
        | Expr::Identity
        | Expr::Not
        | Expr::Builtin(Builtin::Line | Builtin::Column | Builtin::Key) => true,
        Expr::Compare { left, right, .. } | Expr::And(left, right) | Expr::Or(left, right) => {
            is_condition(left) && is_condition(right)
        }
        Expr::Pipe(stages) => match &**stages {
            [condition, Expr::Not] => is_condition(condition),
            fields => fields.iter().all(is_plain_field),
        },
        step => is_plain_field(step),
    }
}

/// The condition of `stage` where it is a `select` of an [`is_condition`].
fn condition_of(stage: &Expr) -> Option<&Expr> {
    match stage {
        Expr::Builtin(Builtin::Select(condition)) if is_condition(condition) => Some(condition),
        _ => None,
    }
}

fn asks_where(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |builtin| {
        matches!(builtin, Builtin::Line | Builtin::Column | Builtin::Key)
    })
}

/// Whether `expr` reads where a node stands or how it is written.
fn reads_node(expr: &Expr) -> bool {
    jq::walk::uses_cursor_metadata_builtins(expr) || jq::needs_path_context(expr)
}

/// Whether `stage` steps down from the node it is given.
fn is_step(stage: &Expr) -> bool {
    is_plain_field(stage) || matches!(stage, Expr::Iterate | Expr::Index { key: None, .. })
}

/// `(COND, WRITE)` for a `stage` that is a write to `select(COND)` or to fields of it. `None` where
/// the right side reads the node, and for a `del` of the item itself, which deletes nothing in yq.
fn conditional_write(stage: &Expr) -> Option<(Expr, Expr)> {
    let stage = strip_parens(stage);
    let (path, right) = match stage {
        Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. } => {
            (path, Some(value))
        }
        Expr::Update { path, filter } => (path, Some(filter)),
        Expr::Builtin(Builtin::Del(path)) => (path, None),
        _ => return None,
    };
    let mut steps = Vec::new();
    flat_stages(path, &mut steps);
    steps.retain(|step| !matches!(step, Expr::Identity));
    let conditions: Vec<&Expr> = steps.iter().map_while(|step| condition_of(step)).collect();
    let fields = &steps[conditions.len()..];
    if !conditions.iter().any(|condition| asks_where(condition))
        || !fields.iter().all(|step| is_plain_field(step))
        || match right {
            Some(right) => reads_node(right),
            None => fields.is_empty(),
        }
    {
        return None;
    }
    let path = Box::new(if fields.is_empty() {
        Expr::Identity
    } else {
        Expr::pipe(fields.iter().map(|step| (*step).clone()).collect())
    });
    let write = match stage {
        Expr::Assign { value, .. } => Expr::Assign {
            path,
            value: value.clone(),
        },
        Expr::CompoundAssign { op, value, .. } => Expr::CompoundAssign {
            op: *op,
            path,
            value: value.clone(),
        },
        Expr::Update { filter, .. } => Expr::Update {
            path,
            filter: filter.clone(),
        },
        _ => Expr::Builtin(Builtin::Del(path)),
    };
    let condition = conditions
        .into_iter()
        .cloned()
        .reduce(|all, next| Expr::And(Box::new(all), Box::new(next)))?;
    Some((condition, write))
}

fn write_if((condition, write): (Expr, Expr)) -> Expr {
    Expr::If {
        cond: Box::new(condition),
        then_branch: Box::new(write),
        else_branch: Box::new(Expr::Identity),
    }
}

/// [`write_if`] as the parser reads `with(PATH; select(COND) | WRITE)`, whose `select` decides.
fn write_if_selected((condition, write): (Expr, Expr)) -> Expr {
    let select = Expr::Builtin(Builtin::Select(Box::new(condition)));
    let passes = Expr::Reduce {
        input: Box::new(select),
        patterns: vec![jq::Pattern::Var("_".to_string())],
        init: Box::new(Expr::Literal(Literal::Bool(false))),
        update: Box::new(Expr::Literal(Literal::Bool(true))),
    };
    write_if((passes, write))
}

/// Whether `path` is steps down, with or without [`condition_of`] `select`s between them.
fn names_items(path: &Expr) -> bool {
    let mut stages = Vec::new();
    flat_stages(path, &mut stages);
    stages.iter().any(|stage| is_step(stage))
        && stages.iter().all(|stage| {
            is_step(stage) || matches!(stage, Expr::Identity) || condition_of(stage).is_some()
        })
}

/// `stage` with such writes in it rewritten: the body of a `with`, `|=` or `map`, or the items of a
/// `[..]`. `known`: the stages before it only step down or write a literal, which leaves every node
/// its position. A `with` body asks through a `select`, which refuses a position that was lost.
fn rewritten_stage(stage: &Expr, known: bool) -> Option<Expr> {
    match stage {
        Expr::Array(items) if known => {
            writes_by_item(items).map(|items| Expr::Array(Box::new(items)))
        }
        Expr::Builtin(Builtin::Map(body)) if known => {
            let body = write_if(conditional_write(body)?);
            Some(Expr::Builtin(Builtin::Map(Box::new(body))))
        }
        Expr::Update { path, filter } if names_items(path) => {
            let filter = match &**filter {
                // The body of a `|=`: that of a `with` has no parentheses.
                Expr::Paren(body) if known => {
                    Expr::Paren(Box::new(write_if(conditional_write(body)?)))
                }
                Expr::Paren(_) => return None,
                body => write_if_selected(conditional_write(body)?),
            };
            Some(Expr::Update {
                path: path.clone(),
                filter: Box::new(filter),
            })
        }
        _ => None,
    }
}

/// `program` with each write behind a `select` by `line`, `column` or `key` of the item it is given
/// as an `if`, or `None` where there is none (#9854). For an input without an alias or a merge
/// key: a write to a node that others share is followed only as it is written. A write that a later
/// stage reads the position or the presentation of is left alone too, unless each later stage steps
/// down, selects by [`is_condition`] or is such a write itself: the evaluator keeps the item's place
/// for those. So is a program that writes presentation (`style=`), which is read by stages of its own
/// (`select_bodies`).
pub(super) fn writes_by_item(program: &Expr) -> Option<Expr> {
    if !asks_where(program)
        || jq::walk::any_subexpr(program, &mut |e| matches!(e, Expr::MetaAssign { .. }))
    {
        return None;
    }
    let mut stages = Vec::new();
    flat_stages(program, &mut stages);
    let (mut known, mut on_item) = (true, false);
    let mut rewritten: Vec<Option<Expr>> = Vec::with_capacity(stages.len());
    for stage in &stages {
        if let Some(write) = on_item.then(|| conditional_write(stage)).flatten() {
            rewritten.push(Some(write_if(write)));
            continue;
        }
        if matches!(stage, Expr::Identity) || condition_of(stage).is_some() {
            rewritten.push(None);
            continue;
        }
        on_item = known && is_step(stage);
        let writes_literal = matches!(stage, Expr::Assign { value, .. }
            if matches!(strip_parens(value), Expr::Literal(_)));
        rewritten.push(rewritten_stage(stage, known));
        known &= on_item || writes_literal;
    }
    // What the stages after the one at hand do. `selects`: ask where the item stands in a `select`.
    // `builds`: anything but steps, such `select`s and writes that are an `if`.
    let (mut reads, mut selects, mut positions, mut builds) = (false, false, false, false);
    for (new, stage) in rewritten.iter_mut().zip(&stages).rev() {
        let loses_place = if matches!(new, Some(Expr::If { .. })) {
            builds && (selects || positions)
        } else {
            selects
        };
        if reads || loses_place {
            *new = None;
        }
        let is_select = condition_of(stage).is_some();
        let asks = new.is_none() && reads_node(stage);
        selects |= asks && is_select;
        reads |= asks && !is_select;
        positions |= jq::walk::uses_position_builtins(stage);
        builds |= !is_select
            && !is_step(stage)
            && !matches!(stage, Expr::Identity)
            && !matches!(new, Some(Expr::If { .. }));
    }
    if rewritten.iter().all(Option::is_none) {
        return None;
    }
    let stages = rewritten.into_iter().zip(stages);
    Some(Expr::pipe(
        stages
            .map(|(new, stage)| new.unwrap_or_else(|| stage.clone()))
            .collect(),
    ))
}

/// A `with(T; del(.))`.
struct Deletes<'e> {
    /// `T`.
    target: &'e Expr,
    /// The steps of each path of `T`, without its `select`s.
    paths: Vec<Vec<&'e Expr>>,
    /// Whether fields follow the last `select` of `T`: the `with` adds the last of them where it is
    /// missing and deletes it again, so a `del` need not find it.
    ends_in_field: bool,
}

/// The [`Deletes`] that `stage` is, `T |= del(.)` included, where a later write can resolve `T`, all
/// its steps are fields, `[]` and indexes, and none of its paths leads to or through another's nodes.
fn deletes_selected(stage: &Expr) -> Option<Deletes<'_>> {
    let Expr::Update { path, filter } = stage else {
        return None;
    };
    if !matches!(strip_parens(filter), Expr::Builtin(Builtin::Del(node))
        if matches!(strip_parens(node), Expr::Identity))
    {
        return None;
    }
    let write = Expr::Update {
        path: path.clone(),
        filter: Box::new(Expr::Literal(Literal::Bool(true))),
    };
    if !jq::yq_update_selects_by_position(&write) {
        return None;
    }
    let target = strip_parens(path);
    let mut stages = Vec::new();
    flat_stages(target, &mut stages);
    let paths: Vec<&Expr> = match stages.first().copied() {
        Some(Expr::Comma(paths)) => paths.iter().collect(),
        _ => vec![target],
    };
    let ends_in_field = paths.len() == 1 && matches!(stages.last(), Some(Expr::Field(_)));
    let steps_of = |path| {
        let mut steps = Vec::new();
        flat_stages(path, &mut steps);
        steps.retain(|step| !matches!(step, Expr::Builtin(Builtin::Select(_))));
        steps.iter().all(|step| is_step(step)).then_some(steps)
    };
    let paths: Vec<Vec<&Expr>> = paths.into_iter().map(steps_of).collect::<Option<_>>()?;
    let apart = paths
        .iter()
        .enumerate()
        .all(|(at, path)| paths[..at].iter().all(|other| are_apart(path, other)));
    apart.then_some(Deletes {
        target,
        paths,
        ends_in_field,
    })
}

/// Whether two paths of steps part at a field or an index, so that neither leads to a node of the
/// other's or to one above or below it.
fn are_apart(left: &[&Expr], right: &[&Expr]) -> bool {
    let parting = left.iter().zip(right).find(|(left, right)| left != right);
    matches!(
        parting,
        Some((Expr::Field(_), Expr::Field(_)) | (Expr::Index { .. }, Expr::Index { .. }))
    )
}

/// The steps to the one node that `stage` writes a literal to, or to the field it deletes, and
/// whether it adds the items of a `[..]` there. `None` for a write through a `[]` or a `select` or a
/// `+=` of a mapping, behind which a `del` can put comments on the wrong node, and for one of a copy,
/// which keeps the line of the node it was made from.
fn literal_write(stage: &Expr) -> Option<(Vec<&Expr>, bool)> {
    let (path, value, adds) = match stage {
        Expr::Assign { path, value } => (path, Some(value), false),
        Expr::Update { path, filter } => (path, Some(filter), false),
        Expr::CompoundAssign {
            op: AssignOp::Add,
            path,
            value,
        } if !matches!(strip_parens(value), Expr::Object(_)) => {
            let adds = matches!(strip_parens(value), Expr::Array(_));
            (path, Some(value), adds)
        }
        Expr::Builtin(Builtin::Del(path)) => (path, None, false),
        _ => return None,
    };
    let mut steps = Vec::new();
    flat_stages(path, &mut steps);
    steps.retain(|step| !matches!(step, Expr::Identity));
    let writes = match value {
        Some(value) => is_closed_literal(value),
        // Not an item (`.a[5]`, `.a.5`): past the end of a sequence, yq's `del` makes it longer.
        None => matches!(steps.last(), Some(Expr::Field(name))
            if jq::yq_parse_int64(name.as_str()).is_none()),
    };
    (writes && steps.iter().all(|step| names_a_node(step))).then_some((steps, adds))
}

/// Whether `stage` is a [`literal_write`] after which the mapping or sequence at `fields` is still
/// one: it writes elsewhere, below that node, or adds to it.
fn keeps_container(stage: &Expr, fields: &[&Expr]) -> bool {
    let Some((steps, adds)) = literal_write(stage) else {
        return false;
    };
    match steps.iter().zip(fields).find(|(step, field)| step != field) {
        Some((step, _)) => matches!(step, Expr::Field(_)),
        None => steps.len() > fields.len() || (adds && steps.len() == fields.len()),
    }
}

/// Whether `stage` is a [`literal_write`] that leaves each node that `path` steps to in place and
/// gives it no others: one below another field, or one to a node that is there and that `path` does
/// not step through (`.a[0].x`, where `path` is `.a[].y`).
fn keeps_nodes<W: AsRef<[u64]> + Clone>(
    stage: &Expr,
    path: &[&Expr],
    root: YamlCursor<'_, W>,
) -> bool {
    let Some((steps, _)) = literal_write(stage) else {
        return false;
    };
    let deletes = matches!(stage, Expr::Builtin(Builtin::Del(_)));
    // A step beside a `[]` is one of those that the `[]` takes, so the steps after it decide.
    let parting = steps
        .iter()
        .zip(path)
        .position(|(step, other)| step != other && !matches!(other, Expr::Iterate));
    let keeps = match parting {
        Some(at) => match (steps[at], path[at]) {
            // Nothing that this write creates is under a node that `path` steps to.
            (Expr::Field(_), Expr::Field(_))
                if path[..at].iter().all(|step| names_a_node(step)) =>
            {
                return true;
            }
            (Expr::Field(_), Expr::Field(_)) | (Expr::Index { .. }, Expr::Index { .. }) => true,
            _ => false,
        },
        None => steps.len() > path.len() || (steps.len() == path.len() && !deletes),
    };
    keeps && each_document(root, |document| finds_all(document, &steps, false))
}

/// Whether `stage` steps to one node, whatever the length of the sequence it is in.
fn names_a_node(stage: &Expr) -> bool {
    is_plain_field(stage) || matches!(stage, Expr::Index { idx, key: None } if *idx >= 0)
}

/// Whether `steps` find each node they step to from `node`, so that a write to them creates none.
/// `may_miss`: but for a field that ends them, in a mapping.
fn finds_all<W: AsRef<[u64]> + Clone>(
    node: YamlCursor<'_, W>,
    steps: &[&Expr],
    may_miss: bool,
) -> bool {
    let Some((step, rest)) = steps.split_first() else {
        return true;
    };
    match (step, node.value()) {
        (Expr::Field(name), YamlValue::Mapping(members)) => match members.find_cursor(name) {
            Some(member) => finds_all(member, rest, may_miss),
            None => may_miss && rest.is_empty(),
        },
        (Expr::Iterate, YamlValue::Mapping(mut members)) => {
            while let Some((member, others)) = members.uncons() {
                if !finds_all(member.value_cursor(), rest, may_miss) {
                    return false;
                }
                members = others;
            }
            true
        }
        (Expr::Iterate, YamlValue::Sequence(mut items)) => {
            while let Some((item, others)) = items.uncons_cursor() {
                if !finds_all(item, rest, may_miss) {
                    return false;
                }
                items = others;
            }
            true
        }
        (Expr::Index { idx, key: None }, YamlValue::Sequence(mut items)) if *idx >= 0 => {
            let mut before = *idx;
            while let Some((item, others)) = items.uncons_cursor() {
                if before == 0 {
                    return finds_all(item, rest, may_miss);
                }
                before -= 1;
                items = others;
            }
            false
        }
        _ => false,
    }
}

/// Whether `holds` for each document below `root`.
fn each_document<'a, W: AsRef<[u64]> + Clone>(
    root: YamlCursor<'a, W>,
    holds: impl Fn(YamlCursor<'a, W>) -> bool,
) -> bool {
    let YamlValue::Sequence(mut documents) = root.value() else {
        return false;
    };
    while let Some((document, rest)) = documents.uncons_cursor() {
        if !holds(document) {
            return false;
        }
        documents = rest;
    }
    true
}

/// `program` with its `with(T; del(.))` as the `del(T)` it is, where that selects by `line` or
/// `column` after earlier writes (#9854), or `None`. A `del` resolves its target from the positions
/// that those left, and takes the comments of what it deletes along; the update read each position
/// as `0`. Only where nothing sets the two apart. yq's `with` also creates what its target misses, so
/// the nodes that `T` steps to have to be there, before the program and at the `del`. And a `del`
/// keeps each comment on its item only after one write as in [`literal_write`], or several `=`, and
/// before stages that step to one node. For an input without an alias or a merge key, as
/// [`writes_by_item`].
pub(super) fn deletes_by_line<W: AsRef<[u64]> + Clone>(
    program: &Expr,
    root: YamlCursor<'_, W>,
) -> Option<Expr> {
    if !jq::walk::uses_position_builtins(program) {
        return None;
    }
    let mut stages = Vec::new();
    flat_stages(program, &mut stages);
    stages.retain(|stage| !matches!(stage, Expr::Identity));
    let (at, deletes) = stages
        .iter()
        .enumerate()
        .find_map(|(at, stage)| Some((at, deletes_selected(stage)?)))?;
    let Deletes {
        target,
        paths,
        ends_in_field,
    } = deletes;
    let (before, after) = (&stages[..at], &stages[at + 1..]);
    let assigns = |stage: &&Expr| matches!(stage, Expr::Assign { .. });
    // The mapping or sequence whose items `T` selects from, which a write may also add to.
    let container = match paths.as_slice() {
        [path] => match path.split_last() {
            Some((Expr::Iterate, fields)) if fields.iter().all(|step| is_plain_field(step)) => {
                Some(fields)
            }
            _ => None,
        },
        _ => None,
    };
    let keeps = |stage: &Expr| {
        container.is_some_and(|fields| keeps_container(stage, fields))
            || paths.iter().all(|path| keeps_nodes(stage, path, root))
    };
    let same = jq::walk::uses_position_builtins(target)
        && !before.is_empty()
        && (before.len() == 1 || before.iter().all(assigns))
        && before.iter().all(|stage| keeps(stage))
        && after.iter().all(|stage| names_a_node(stage))
        && paths
            .iter()
            .all(|path| each_document(root, |document| finds_all(document, path, ends_in_field)));
    if !same {
        return None;
    }
    let mut rewritten: Vec<Expr> = stages.iter().map(|&stage| stage.clone()).collect();
    rewritten[at] = Expr::Builtin(Builtin::Del(Box::new(target.clone())));
    Some(Expr::pipe(rewritten))
}
