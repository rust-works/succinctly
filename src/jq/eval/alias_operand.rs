//! yq's `+` and `-` refuse an alias node on their right (#9511).
//!
//! yq reads the alias itself, which has no tag. It accepts one after a `null`, after an alias, and
//! where a sequence appends it.
//! The generic evaluator sees the alias on its cursor. A write's right side runs on a value that has
//! none, so [`refused`] asks the alias table instead, before the right side runs.
//!
//! For the same reason [`read_as_yq`] puts yq's answer in place of a slice, `length`, `tag`, `type`,
//! `kind`, or literal-key `has` of an alias there (#8519).

use super::{yq_operand_tag, ArithOp, EvalError, OwnedValue};
use alloc::format;

/// yq's error for `left op alias`, where `left` is no alias, or `None` where yq accepts it.
///
/// Each operand's path is `()`, as in every arithmetic error here (`limitations.md`).
#[cold]
#[inline(never)]
pub(crate) fn alias_operand_error(op: ArithOp, left: &OwnedValue) -> Option<EvalError> {
    let tag = yq_operand_tag(left);
    Some(EvalError::new(match (op, left) {
        _ if left.is_null() => return None,
        (ArithOp::Add, OwnedValue::Array(_)) => return None,
        (ArithOp::Add, _) => format!(" () cannot be added to a {tag} ()"),
        (ArithOp::Sub, OwnedValue::Object(_)) => "maps not yet supported for subtraction".into(),
        (ArithOp::Sub, _) => format!(" () cannot be subtracted from {tag}"),
        _ => return None,
    }))
}

#[cfg(feature = "std")]
pub(super) use write::{read_as_yq, refused};

#[cfg(feature = "std")]
mod write {
    use super::super::alias_identity::{
        has_merge_at, is_live_alias_at, is_static_nav_stage, resolve_step_for_container,
        shows_what_yq_reads,
    };
    use super::super::{
        arith_combine, input_free_operand, literal_to_owned, push_path_components, unwrap_paren,
        unwrap_path_component, yq_empty_left_skips_right, yq_together_rhs, yq_write_rhs, ArithOp,
        ArrayVec, Builtin, EmptyOperandOp, EvalError, Expr, Literal, ObjectKey, ObjectMap,
        OwnedValue, YqAssignTargets, YqSemantics,
    };
    use super::alias_operand_error;
    use crate::jq::eval_generic::{yq_alias_operands, AliasOperands};
    use crate::jq::walk::{any_subexpr, map_subexprs};
    use alloc::boxed::Box;
    use alloc::vec;
    use alloc::vec::Vec;

    /// Whether the alias table tells what this write's right side reads.
    ///
    /// For top-level pipe writes (`InWrites`), the table tracks every earlier write's rebinds;
    /// otherwise only for the program's one write (`InTheWrite`), the first time it runs.
    fn table_tells(first_write: bool) -> bool {
        let write_ok = match yq_alias_operands() {
            AliasOperands::InWrites => true,
            AliasOperands::InTheWrite => first_write,
            _ => false,
        };
        write_ok
            && !yq_write_rhs::active()
            && !yq_together_rhs::from_several_documents()
            && shows_what_yq_reads()
    }

    /// A read of an alias node whose answer yq takes from the alias node itself rather than its
    /// anchor's value (#8519).
    enum AliasRead {
        Slice,
        Length,
        TagOrType,
        Kind,
        Has,
    }

    impl AliasRead {
        fn into_expr(self) -> Expr {
            match self {
                Self::Slice => Expr::Array(Box::new(Expr::Builtin(Builtin::Empty))),
                Self::Length => Expr::Literal(Literal::Int(0)),
                Self::TagOrType => Expr::Literal(Literal::String("".into())),
                Self::Kind => Expr::Literal(Literal::String("alias".into())),
                Self::Has => Expr::Literal(Literal::Bool(false)),
            }
        }
    }

    fn alias_read_of(expr: &Expr) -> Option<AliasRead> {
        match expr {
            Expr::Slice { .. } => Some(AliasRead::Slice),
            Expr::Builtin(Builtin::Length) => Some(AliasRead::Length),
            Expr::Builtin(Builtin::Tag | Builtin::Type) => Some(AliasRead::TagOrType),
            Expr::Builtin(Builtin::Kind) => Some(AliasRead::Kind),
            Expr::Builtin(Builtin::Has(arg)) if matches!(unwrap_paren(arg), Expr::Literal(_)) => {
                Some(AliasRead::Has)
            }
            _ => None,
        }
    }

    /// The right side of a yq write with each slice, `length`, `tag`, `type`, `kind`, and
    /// literal-key `has` of an alias node as yq answers it.
    ///
    /// Those are `[]`, `0`, `""`, `"alias"`, and `false`, since the alias node itself has no
    /// members (#8519). `None` where the right side has no such read.
    #[cold]
    #[inline(never)]
    pub(in super::super) fn read_as_yq(
        first_write: bool,
        targets: Option<&YqAssignTargets>,
        value: &Expr,
    ) -> Option<Box<Expr>> {
        let may_read_one =
            table_tells(first_write) && any_subexpr(value, &mut |e| alias_read_of(e).is_some());
        if !may_read_one {
            return None;
        }
        let targets = targets?;
        let doc = &targets.doc;
        let read = with_alias_reads(value, &[], doc)?;
        // yq reads the right side again for each target, where an earlier one may have replaced the
        // alias (`(.b, .c) = (.b | length)`). A scalar that is no alias holds none.
        let stays = |path: &Expr| {
            find_at(path, doc, &mut |at, node| {
                let holds_none = !matches!(node, OwnedValue::Array(_) | OwnedValue::Object(_));
                Some(holds_none && !is_live_alias_at(doc, at))
            }) == Some(true)
        };
        (targets.paths.len() == 1 || targets.paths.iter().all(stays)).then(|| Box::new(read))
    }

    /// `expr`, which runs on the node at `at`, with the reads [`read_as_yq`] replaces, or `None`
    /// where it has none.
    ///
    /// Does not descend into `Builtin::Has(_)`'s argument so `has(error("boom"))` and
    /// `has(.b | length)` are left untouched.
    fn with_alias_reads(expr: &Expr, at: &[Expr], doc: &OwnedValue) -> Option<Expr> {
        if let Some(read) = alias_read_of(expr) {
            let mut alias = false;
            walk_nodes(doc, &mut Vec::new(), at, doc, &mut |at, _| {
                alias = is_live_alias_at(doc, at);
                false
            });
            return alias.then(|| read.into_expr());
        }
        match expr {
            Expr::Pipe(stages) => stages_with_alias_reads(stages, at, doc),
            // Each part runs on the same node.
            Expr::Paren(_)
            | Expr::Array(_)
            | Expr::Object(_)
            | Expr::Comma(_)
            | Expr::Arithmetic { .. }
            | Expr::Compare { .. }
            | Expr::And(..)
            | Expr::Or(..)
            | Expr::Alternative(..) => {
                let mut replaced = false;
                let read = map_subexprs(expr, &mut |part| {
                    let read = with_alias_reads(part, at, doc);
                    replaced |= read.is_some();
                    read.unwrap_or_else(|| part.clone())
                });
                replaced.then_some(read)
            }
            _ => None,
        }
    }

    /// [`with_alias_reads`] for a pipe: in its first stage after the fixed steps, the last one whose
    /// input is known to be a node of the document.
    fn stages_with_alias_reads(stages: &[Expr], at: &[Expr], doc: &OwnedValue) -> Option<Expr> {
        let mut steps = at.to_vec();
        let mut rest: Vec<&Expr> = stages.iter().rev().collect();
        while let Some(stage) = rest.pop() {
            if let Expr::Pipe(inner) = unwrap_paren(stage) {
                rest.extend(inner.iter().rev());
            } else if is_static_nav_stage(stage) {
                push_path_components(&mut steps, stage);
            } else {
                let read = with_alias_reads(stage, &steps, doc)?;
                // The steps name one node, so a stage that no longer reads it runs once without them.
                let mut out = if input_free_operand(&read) {
                    Vec::new()
                } else {
                    steps.split_off(at.len())
                };
                out.push(read);
                out.extend(rest.into_iter().rev().cloned());
                return Some(Expr::pipe(out));
            }
        }
        None
    }

    /// yq's refusal of an alias node in a yq write: the right side itself, for the `op` of an `op=`,
    /// or an operand of a `+` or `-` in it.
    #[cold]
    #[inline(never)]
    pub(in super::super) fn refused(
        op: Option<ArithOp>,
        first_write: bool,
        targets: Option<&YqAssignTargets>,
        value: &Expr,
    ) -> Option<EvalError> {
        if !table_tells(first_write) {
            return None;
        }
        let targets = targets?;
        let doc = &targets.doc;
        let rhs = match eval_expr(value, &[], doc) {
            Ok(rhs) => rhs,
            Err(Some(e)) => {
                // yq runs the right side once for each node written, so not at all for `.em[]`.
                let any = targets
                    .paths
                    .iter()
                    .any(|p| find_at(p, doc, &mut |_, _| Some(())).is_some());
                return any.then_some(e);
            }
            Err(None) => return None,
        };
        let op = op.filter(|op| matches!(op, ArithOp::Add | ArithOp::Sub))?;
        if !rhs.iter().any(|(_, a)| *a) {
            return None;
        }
        targets.paths.iter().find_map(|path| {
            find_at(path, doc, &mut |at, node| {
                alias_operand_error(op, node).filter(|_| !is_live_alias_at(doc, at))
            })
        })
    }

    type Val = (OwnedValue, bool);
    /// `Err(Some(e))` is yq's alias refusal; `Err(None)` bails out where the result is unknown.
    type Out = Result<Vec<Val>, Option<EvalError>>;

    fn eval_nav(expr: &Expr, base: &[Expr], doc: &OwnedValue) -> Out {
        let mut steps = base.to_vec();
        push_path_components(&mut steps, expr);
        let mut out = Vec::new();
        walk_nodes(doc, &mut Vec::new(), &steps, doc, &mut |at, node| {
            out.push((node.clone(), is_live_alias_at(doc, at)));
            true
        })
        .map(|()| out)
        .ok_or(None)
    }

    fn eval_expr(expr: &Expr, base: &[Expr], doc: &OwnedValue) -> Out {
        match unwrap_paren(expr) {
            Expr::Literal(lit) => Ok(vec![(literal_to_owned(lit), false)]),
            e @ (Expr::Identity | Expr::Field(_) | Expr::Index { .. } | Expr::Iterate) => {
                eval_nav(e, base, doc)
            }
            Expr::Comma(parts) => {
                let mut out = Vec::new();
                for part in parts {
                    out.extend(eval_expr(part, base, doc)?);
                }
                Ok(out)
            }
            Expr::Array(inner) => {
                eval_expr(inner, base, doc)?;
                Ok(vec![(OwnedValue::Array(ArrayVec::new()), false)])
            }
            Expr::Object(entries) => {
                let mut any = entries.is_empty();
                for entry in entries {
                    if let ObjectKey::Expr(k) = &entry.key {
                        if eval_expr(k, base, doc)?.is_empty() {
                            continue;
                        }
                    }
                    any |= !eval_expr(&entry.value, base, doc)?.is_empty();
                }
                Ok(if any {
                    vec![(OwnedValue::Object(ObjectMap::new()), false)]
                } else {
                    Vec::new()
                })
            }
            Expr::Pipe(stages) => eval_pipe(stages, base, doc),
            Expr::Alternative(l, r) => eval_alt(l, r, base, doc),
            Expr::Arithmetic {
                op, left, right, ..
            } => eval_arith(*op, left, right, base, doc),
            _ => Err(None),
        }
    }

    fn eval_alt(left: &Expr, right: &Expr, base: &[Expr], doc: &OwnedValue) -> Out {
        let left_items = eval_expr(left, base, doc)?;
        if left_items.is_empty() {
            return eval_expr(right, base, doc);
        }
        let mut out = Vec::new();
        for (val, is_alias) in left_items {
            let alt = if is_alias || val.is_truthy() {
                Vec::new()
            } else {
                eval_expr(right, base, doc)?
            };
            if alt.is_empty() {
                out.push((val, is_alias));
            } else {
                out.extend(alt);
            }
        }
        Ok(out)
    }

    fn eval_pipe(stages: &[Expr], base: &[Expr], doc: &OwnedValue) -> Out {
        let mut steps = base.to_vec();
        let mut rest: Vec<&Expr> = stages.iter().rev().collect();
        while let Some(stage) = rest.pop() {
            match unwrap_paren(stage) {
                Expr::Pipe(inner) => rest.extend(inner.iter().rev()),
                s @ (Expr::Identity | Expr::Field(_) | Expr::Index { .. } | Expr::Iterate) => {
                    push_path_components(&mut steps, s);
                }
                stage => {
                    let (mut out, mut err) = (Vec::new(), None);
                    let mut run = |at: &[Expr], _: &OwnedValue| match eval_expr(stage, at, doc) {
                        Ok(items) => {
                            out.extend(items);
                            true
                        }
                        Err(e) => {
                            err = Some(e);
                            false
                        }
                    };
                    let ok = walk_nodes(doc, &mut Vec::new(), &steps, doc, &mut run);
                    return err.map_or_else(
                        || (ok.is_some() && rest.is_empty()).then_some(out).ok_or(None),
                        Err,
                    );
                }
            }
        }
        eval_nav(&Expr::Identity, &steps, doc)
    }

    fn eval_arith(op: ArithOp, left: &Expr, right: &Expr, base: &[Expr], doc: &OwnedValue) -> Out {
        let left_items = eval_expr(left, base, doc)?;
        if left_items.is_empty() {
            return if yq_empty_left_skips_right(EmptyOperandOp::Arith(op)) {
                Ok(Vec::new())
            } else {
                eval_expr(right, base, doc)
            };
        }
        let right_items = eval_expr(right, base, doc)?;
        let mut out = Vec::new();
        for (lv, l_alias) in left_items {
            if right_items.is_empty() {
                if matches!(op, ArithOp::Add) {
                    out.push((lv, l_alias));
                }
                continue;
            }
            for (rv, r_alias) in &right_items {
                out.push(combine_pair(op, &lv, l_alias, rv.clone(), *r_alias)?);
            }
        }
        Ok(out)
    }

    fn combine_pair(
        op: ArithOp,
        lv: &OwnedValue,
        l_alias: bool,
        rv: OwnedValue,
        r_alias: bool,
    ) -> Result<Val, Option<EvalError>> {
        match op {
            ArithOp::Add | ArithOp::Sub if l_alias => return Ok((lv.clone(), true)),
            ArithOp::Add | ArithOp::Sub if lv.is_null() => return Ok((rv, r_alias)),
            ArithOp::Add | ArithOp::Sub if r_alias => {
                return match alias_operand_error(op, lv) {
                    Some(e) => Err(Some(e)),
                    None => Ok((OwnedValue::Array(ArrayVec::new()), false)),
                };
            }
            ArithOp::Mul(_) if l_alias && rv.is_null() => return Ok((lv.clone(), true)),
            ArithOp::Mul(_) | ArithOp::Div | ArithOp::Mod if l_alias || r_alias => {
                return Err(None);
            }
            _ => {}
        }
        arith_combine::<YqSemantics>(op, lv.clone(), rv)
            .map(|v| (v, false))
            .map_err(|_| None)
    }

    /// `visit`'s first answer over the nodes the fixed steps and `[]` of `path` name in `doc`, each
    /// with its own path. Another step (a slice) names none, nor does one in a mapping that repeats a
    /// key: the alias may be the entry yq does not read.
    fn find_at<R>(
        path: &Expr,
        doc: &OwnedValue,
        visit: &mut dyn FnMut(&[Expr], &OwnedValue) -> Option<R>,
    ) -> Option<R> {
        let mut steps = Vec::new();
        push_path_components(&mut steps, path);
        let mut found = None;
        walk_nodes(doc, &mut Vec::new(), &steps, doc, &mut |at, node| {
            found = visit(at, node);
            found.is_none()
        });
        found
    }

    fn walk_nodes(
        node: &OwnedValue,
        at: &mut Vec<Expr>,
        steps: &[Expr],
        doc: &OwnedValue,
        visit: &mut dyn FnMut(&[Expr], &OwnedValue) -> bool,
    ) -> Option<()> {
        let Some((step, rest)) = steps.split_first() else {
            return visit(at, node).then_some(());
        };
        let mut enter = |step: Expr, child: &OwnedValue| {
            at.push(step);
            let ok = walk_nodes(child, at, rest, doc, visit);
            at.pop();
            ok
        };
        if matches!(node, OwnedValue::Object(map) if map.has_shadows() || has_merge_at(doc, at)) {
            return None;
        }
        if matches!(unwrap_path_component(step).0, Expr::Iterate) {
            return match node {
                OwnedValue::Object(map) => map
                    .iter()
                    .try_for_each(|(key, child)| enter(Expr::Field(key.into()), child)),
                OwnedValue::Array(items) => items.iter().enumerate().try_for_each(|(i, child)| {
                    let idx = i64::try_from(i).ok()?;
                    enter(Expr::Index { idx, key: None }, child)
                }),
                _ => None,
            };
        }
        match (resolve_step_for_container(step, Some(node), true)?, node) {
            (OwnedValue::String(key), OwnedValue::Object(map)) => {
                if key.contains(['*', '?']) {
                    None
                } else if let Some(child) = map.get(key.as_str()) {
                    enter(Expr::Field(key.as_str().into()), child)
                } else {
                    Some(())
                }
            }
            (OwnedValue::Int(idx), OwnedValue::Array(items)) => {
                let child = items.get(usize::try_from(idx).ok()?)?;
                enter(Expr::Index { idx, key: None }, child)
            }
            _ => None,
        }
    }
}
