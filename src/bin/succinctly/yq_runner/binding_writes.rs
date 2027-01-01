//! Writes under a binding over several values (`.names[] as $s | .m[$s] = 1 | .m`), made on one
//! document (#10137).
//!
//! In yq every value's writes land on the document's own nodes, and each value answers the one node the
//! rest of the pipe names. The evaluator writes a copy per value, so the writes are unrolled over the
//! values of the document at hand (`.m.x = 1 | .m.y = 1 | .m`), a chain of static writes that the
//! presentation passes follow, and its one result is repeated.

use super::fold_copies::nodes_at;
use super::*;

/// The most values unrolled: each has its own copy of the one result's [`CommentTree`].
const MAX_TURNS: usize = 256;

/// The value of the binding in one turn.
struct Turn<'a> {
    var: &'a str,
    /// Where the value stands in the document, which no write touches.
    at: &'a [MetaPathStep],
    value: &'a OwnedValue,
}

/// One write of a turn.
struct Write {
    target: Vec<MetaPathStep>,
    made: Expr,
    deletes: bool,
    /// The write replaces the node by a construction.
    rebuilds: bool,
}

/// The results of `expr` over `cursor`'s document, one for each value, where `expr` is writes under a
/// binding over several items of sequences.
///
/// `None` leaves `expr` to run as written, and to report the error where the writes fail.
#[cold]
#[inline(never)]
pub(super) fn evaluate<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
) -> Result<Option<Vec<ResultWithComments>>> {
    let Some((unrolled, turns)) = in_turn(cursor, expr) else {
        return Ok(None);
    };
    let _tail_write = jq::enter_yq_tail_write_scope(&unrolled);
    let mut scratch = ErrorSink::silent();
    let mut results = evaluate_yaml_cursor(
        cursor,
        &unrolled,
        &mut scratch,
        need_comments,
        strip_style,
        sort_keys,
    )?;
    let Some(one) = results
        .pop()
        .filter(|_| results.is_empty() && scratch.report_count() == 0)
    else {
        clear_last_dom_origins();
        return Ok(None);
    };
    repeat_last_dom_origin(turns);
    Ok(Some(vec![one; turns]))
}

/// The source, the variable, the stages that run on each value, and the `-o` encoder.
type BoundWrites<'e> = (&'e Expr, &'e str, Vec<&'e Expr>, Option<&'e Expr>);

/// `SRC as $v | STAGES` or `(SRC as $v | STAGES) | STAGES`, the first stage a write.
fn bound_writes(expr: &Expr) -> Option<BoundWrites<'_>> {
    let (program, encoder) = match expr {
        Expr::Pipe(stages)
            if stages.len() == 2 && matches!(stages[1], Expr::Format(FormatType::YqOutput(_))) =>
        {
            (&stages[0], Some(&stages[1]))
        }
        program => (program, None),
    };
    let (binding, rest) = match strip_parens(program) {
        Expr::Pipe(stages) => {
            let (first, rest) = stages.split_first()?;
            (strip_parens(first), rest)
        }
        binding => (binding, &[][..]),
    };
    let Expr::As { expr, var, body } = binding else {
        return None;
    };
    let mut stages = Vec::new();
    flat_stages(body, &mut stages);
    let under = stages.len();
    for stage in rest {
        flat_stages(stage, &mut stages);
    }
    // A write behind the group runs on every value's answer, and would be made once per value.
    let bound = is_write(stages[0]) && !stages[under..].iter().any(|stage| is_write(stage));
    bound.then_some((&**expr, var.as_str(), stages, encoder))
}

fn is_write(stage: &Expr) -> bool {
    matches!(
        stage,
        Expr::Assign { .. }
            | Expr::CompoundAssign { .. }
            | Expr::Update { .. }
            | Expr::Builtin(Builtin::Del(_))
    )
}

/// The writes of every turn of `expr`'s binding as one chain, and the number of turns.
fn in_turn<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<(Expr, usize)> {
    let (source, var, stages, encoder) = bound_writes(expr)?;
    let writes = stages.iter().take_while(|stage| is_write(stage)).count();
    let (writes, answer) = stages.split_at(writes);
    // Writes that leave the same in every turn are right as written.
    let accumulates = writes.iter().any(|write| {
        jq::walk::any_subexpr(write, &mut |e| matches!(e, Expr::Var(_)))
            || match write {
                Expr::Assign { value, .. } => !matches!(strip_parens(value), Expr::Literal(_)),
                Expr::Builtin(_) => false,
                _ => true,
            }
    });
    let (mut steps, mut answers) = (Vec::new(), Vec::new());
    if !accumulates
        || node_info::enabled()
        || SPLIT_NODES.with_borrow(Option::is_some)
        || cursor.index().has_aliases()
        || cursor.index().has_explicit_tags()
        || succinctly::yaml::may_hold_merge_keys(cursor)
        || !static_path_steps_each(source, true, &mut steps)
        || !steps.contains(&PathStep::Each)
        || !answer
            .iter()
            .all(|step| push_steps(step, None, &mut answers))
    {
        return None;
    }
    let root = generic_to_owned_cursor::<YqSemantics, _>(&cursor).ok()?;
    let values = nodes_at(&root, &steps)?;
    // An item of a mapping is left out: `root` holds one of two equal keys, and yq binds both.
    let listed = |at: &Vec<MetaPathStep>| {
        at.iter().zip(&steps).all(|(at, step)| {
            !matches!(at, MetaPathStep::Key(key) if *step == PathStep::Each || !is_plain_key(key))
        })
    };
    if !(2..=MAX_TURNS).contains(&values.len()) || !values.iter().all(listed) {
        return None;
    }
    // The node that holds the values, which no write may touch.
    let fixed = steps.iter().take_while(|step| **step != PathStep::Each);
    let bound = &values[0][..fixed.count()];
    let inside = |node: &[MetaPathStep], holder: &[MetaPathStep]| node.starts_with(holder);

    let mut chain = Vec::with_capacity(values.len() * writes.len() + 2);
    let mut reaches_answer = false;
    let mut answer_is_there = owned_value_at(&root, &answers).is_some();
    for at in &values {
        let turn = Turn {
            var,
            at,
            value: owned_value_at(&root, at)?,
        };
        let made = writes
            .iter()
            .map(|write| turn.write(write))
            .collect::<Option<Vec<_>>>()?;
        for (nth, Write { target, .. }) in made.iter().enumerate() {
            // An answer below a replaced node, or a deleted one, is another node in each turn.
            if inside(target, bound)
                || inside(bound, target)
                || (inside(&answers, target)
                    && (made[nth].deletes || answers.len() > target.len()))
                // A node emptied and filled again would take the style it had.
                || (made[nth].rebuilds
                    && made.iter().enumerate().any(|(other, write)| {
                        other != nth && inside(&write.target, target)
                    }))
            {
                return None;
            }
            reaches_answer |= inside(target, &answers);
            answer_is_there |= inside(target, &answers) && !made[nth].deletes;
        }
        // The first turn answers the node that the later ones write only where it is there by then.
        if !answer_is_there {
            return None;
        }
        chain.extend(made.into_iter().map(|write| write.made));
    }
    chain.extend(nav_expr_of(&answers));
    let chain = Expr::pipe(chain);
    let program = std::iter::once(chain).chain(encoder.cloned()).collect();
    // An answer that no write reaches is right as written.
    reaches_answer.then(|| (Expr::pipe(program), values.len()))
}

/// Whether `.key` names the one string key `key`, and matches no others.
fn is_plain_key(key: &str) -> bool {
    !key.contains(['*', '?']) && !key_reads_as_non_string(key)
}

/// Append the fixed steps of `expr` to `out`, a key read from the variable of `turn` resolved.
/// `false` for any other path, and for a key that is not plain ([`is_plain_key`]).
fn push_steps(expr: &Expr, turn: Option<&Turn<'_>>, out: &mut Vec<MetaPathStep>) -> bool {
    let step = match expr {
        Expr::Identity => return true,
        Expr::Paren(inner) => return push_steps(inner, turn, out),
        Expr::Pipe(stages) => return stages.iter().all(|stage| push_steps(stage, turn, out)),
        Expr::Field(key) if is_plain_key(key) => Some(MetaPathStep::Key(key.clone())),
        Expr::Index { idx, key: None } => usize::try_from(*idx).ok().map(MetaPathStep::Index),
        Expr::IndexExpr { target, key } if push_steps(target, turn, out) => turn
            .and_then(|turn| turn.text(key))
            .filter(|key| is_plain_key(key))
            .map(|key| MetaPathStep::Key(key.to_string())),
        _ => None,
    };
    let known = step.is_some();
    out.extend(step);
    known
}

impl Turn<'_> {
    /// The steps from the bound value that `expr` reads (`$v`, `$v.name`).
    fn below(&self, expr: &Expr) -> Option<Vec<MetaPathStep>> {
        let (head, rest) = match strip_parens(expr) {
            Expr::Pipe(stages) => stages.split_first()?,
            lone => (lone, &[][..]),
        };
        let mut steps = Vec::new();
        (matches!(strip_parens(head), Expr::Var(name) if name == self.var)
            && rest.iter().all(|step| push_steps(step, None, &mut steps)))
        .then_some(steps)
    }

    /// The string that `expr` reads from the bound value.
    fn text(&self, expr: &Expr) -> Option<&str> {
        match owned_value_at(self.value, &self.below(expr)?)? {
            OwnedValue::String(text) => Some(text.as_str()),
            _ => None,
        }
    }

    /// `write` as this turn makes it, with the variable resolved.
    fn write(&self, write: &Expr) -> Option<Write> {
        let (path, value) = match write {
            Expr::Assign { path, value }
            | Expr::CompoundAssign {
                op: AssignOp::Add | AssignOp::Sub | AssignOp::Mul(_),
                path,
                value,
            } => (path, Some(value)),
            // `|= $v` copies the node, which the text of it does not.
            Expr::Update { path, filter } if self.below(filter).is_none() => (path, Some(filter)),
            Expr::Builtin(Builtin::Del(path)) => (path, None),
            _ => return None,
        };
        let mut target = Vec::new();
        if !push_steps(path, Some(self), &mut target)
            || (value.is_none() && !matches!(target.last(), Some(MetaPathStep::Key(_))))
        {
            return None;
        }
        let nav = nav_expr_of(&target)?;
        let mut made = write.clone();
        match &mut made {
            Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. } => {
                **value = self.read(value, Some(&target))?;
                **path = nav;
            }
            Expr::Update { path, filter } => {
                **filter = self.read(filter, None)?;
                **path = nav;
            }
            _ => made = Expr::Builtin(Builtin::Del(Box::new(nav))),
        }
        Some(Write {
            target,
            made,
            deletes: value.is_none(),
            rebuilds: value.is_some_and(|value| {
                matches!(strip_parens(value), Expr::Array(_) | Expr::Object(_))
            }),
        })
    }

    /// The right side `expr` of a write with the variable resolved: literals, nodes of the document
    /// and of the variable, arithmetic and constructions, which answer one value each.
    ///
    /// The right side of a write to `target` is read from the document, so the variable is the node it
    /// is bound to there. A node around the target or below it is not read, since the write changes it
    /// under the copy. An update's (`target` is `None`) is read from the node it updates, where the
    /// variable can only be its text.
    #[allow(clippy::suspicious_operation_groupings)] // Either path may stand under the other.
    fn read(&self, expr: &Expr, target: Option<&[MetaPathStep]>) -> Option<Expr> {
        let read = |expr: &Expr| self.read(expr, target);
        if let Some(below) = self.below(expr) {
            return match target {
                Some(_) => nav_expr_of(&[self.at, &below[..]].concat()),
                None => Some(Expr::Literal(Literal::String(self.text(expr)?.into()))),
            };
        }
        Some(match expr {
            Expr::Literal(_) => expr.clone(),
            Expr::Identity if target.is_none() => Expr::Identity,
            Expr::Paren(inner) => Expr::paren(read(inner)?),
            Expr::Arithmetic {
                op, left, right, ..
            } => Expr::arithmetic(*op, read(left)?, read(right)?),
            Expr::Array(items) => Expr::array(match &**items {
                Expr::Comma(items) => {
                    // yq keeps one of a node listed twice (#4183), which the copies are not.
                    let bound = |item: &&Expr| self.below(item).is_some_and(|at| at.is_empty());
                    if items.iter().filter(bound).count() > 1 {
                        return None;
                    }
                    Expr::Comma(items.iter().map(read).collect::<Option<_>>()?)
                }
                item => read(item)?,
            }),
            Expr::Object(entries) => Expr::object(
                entries
                    .iter()
                    .map(|entry| {
                        matches!(&entry.key, ObjectKey::Literal(key) if key != "<<")
                            .then_some(())?;
                        Some(jq::ObjectEntry {
                            key: entry.key.clone(),
                            value: read(&entry.value)?,
                        })
                    })
                    .collect::<Option<_>>()?,
            ),
            path => {
                let mut steps = Vec::new();
                if !push_steps(path, Some(self), &mut steps)
                    || target.is_some_and(|target| {
                        steps != target && (target.starts_with(&steps) || steps.starts_with(target))
                    })
                {
                    return None;
                }
                nav_expr_of(&steps)?
            }
        })
    }
}
