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
