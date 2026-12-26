//! yq's `+` and `-` refuse an alias node on their right (#9511).
//!
//! yq reads the alias itself, which has no tag. It accepts one after a `null`, after an alias, and
//! where a sequence appends it.
//! The generic evaluator sees the alias on its cursor. A write's right side runs on a value that has
//! none, so [`refused`] asks the alias table instead, before the right side runs.
//!
//! For the same reason [`read_as_yq`] puts yq's answer in place of a slice, `length`, `tag`, `type`,
//! `kind`, or `has` of an alias there (#8519).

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
pub(crate) use write::stage_may_refuse_after_write;
pub(super) use write::{may_check_alias, may_read_alias, read_as_yq, read_as_yq_at_target};
#[cfg(feature = "std")]
pub(super) use write::{refused, refused_after_write, refused_at_target};

#[cfg(not(feature = "std"))]
mod write {
    use super::super::{Expr as E, OwnedValue as V};
    type Opt = Option<alloc::boxed::Box<E>>;
    pub(in super::super) const fn read_as_yq(_: bool, _: Option<&V>, _: &E) -> Opt {
        None
    }
    pub(in super::super) const fn read_as_yq_at_target(_: &E, _: &V, _: &E) -> Opt {
        None
    }
    pub(in super::super) const fn may_read_alias(_: &E) -> bool {
        false
    }
    pub(in super::super) const fn may_check_alias(_: &E) -> bool {
        false
    }
}

#[cfg(feature = "std")]
mod write {
    use super::super::alias_identity::{
        followed_value, has_merge_at, is_live_alias_at, is_static_nav_stage,
        resolve_step_for_container, shows_what_yq_reads,
    };
    use super::super::{
        arith_combine, edits_no_node, input_free_operand, literal_to_owned, push_path_components,
        unwrap_paren, unwrap_path_component, yq_empty_left_skips_right, yq_together_rhs,
        yq_write_rhs, ArithOp, ArrayVec, AssignOp, BoundLink, Builtin, CompareOp, EmptyOperandOp,
        EvalError, Expr, Literal, ObjectKey, ObjectMap, OwnedValue, YqAssignTargets, YqBindSlot,
        YqBindStep, YqSemantics,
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
    enum AliasRead<'a> {
        Slice,
        Length,
        TagOrType,
        Kind,
        Has(&'a Expr),
    }

    impl AliasRead<'_> {
        fn into_expr(self, at: &[Expr], doc: &OwnedValue) -> Expr {
            match self {
                Self::Slice => Expr::Array(Box::new(Expr::Builtin(Builtin::Empty))),
                Self::Length => Expr::Literal(Literal::Int(0)),
                Self::TagOrType => Expr::Literal(Literal::String("".into())),
                Self::Kind => Expr::Literal(Literal::String("alias".into())),
                Self::Has(arg) if matches!(unwrap_paren(arg), Expr::Literal(_)) => {
                    Expr::Literal(Literal::Bool(false))
                }
                Self::Has(arg) => {
                    let arg = with_alias_reads(arg, at, doc).unwrap_or_else(|| arg.clone());
                    Expr::pipe(vec![
                        Expr::Array(Box::new(arg)),
                        Expr::Literal(Literal::Bool(false)),
                    ])
                }
            }
        }
    }

    fn alias_read_of(expr: &Expr) -> Option<AliasRead<'_>> {
        match expr {
            Expr::Slice { .. } => Some(AliasRead::Slice),
            Expr::Builtin(Builtin::Length) => Some(AliasRead::Length),
            Expr::Builtin(Builtin::Tag | Builtin::Type) => Some(AliasRead::TagOrType),
            Expr::Builtin(Builtin::Kind) => Some(AliasRead::Kind),
            Expr::Builtin(Builtin::Has(arg)) => Some(AliasRead::Has(arg)),
            _ => None,
        }
    }

    /// Whether `expr` holds a slice, `length`, `tag`, `type`, `kind`, or `has` (#8519).
    #[cold]
    #[inline(never)]
    pub(in super::super) fn may_read_alias(expr: &Expr) -> bool {
        any_subexpr(expr, &mut |e| alias_read_of(e).is_some())
    }

    /// Whether `expr` reads or refuses an alias node directly (#8519, #9511).
    #[cold]
    #[inline(never)]
    pub(in super::super) fn may_check_alias(expr: &Expr) -> bool {
        may_read_alias(expr) || may_refuse_add_sub(expr)
    }

    /// Rewrite alias-node reads (`slice`, `length`, `tag`, `type`, `kind`, `has`) on a write RHS (#8519).
    #[cold]
    #[inline(never)]
    pub(in super::super) fn read_as_yq(
        first_write: bool,
        doc: Option<&OwnedValue>,
        value: &Expr,
    ) -> Option<Box<Expr>> {
        (table_tells(first_write) && may_read_alias(value))
            .then(|| with_alias_reads(value, &[], doc?).map(Box::new))
            .flatten()
    }

    /// Like [`read_as_yq`], for an update body (`|=`, `with`) running at `path` (#8519).
    #[cold]
    #[inline(never)]
    pub(in super::super) fn read_as_yq_at_target(
        path: &Expr,
        doc: &OwnedValue,
        filter: &Expr,
    ) -> Option<Box<Expr>> {
        if !shows_what_yq_reads()
            || yq_together_rhs::from_several_documents()
            || !may_read_alias(filter)
        {
            return None;
        }
        let mut steps = Vec::new();
        push_path_components(&mut steps, path);
        with_alias_reads(filter, &steps, doc).map(Box::new)
    }

    fn is_single_static_path(expr: &Expr) -> bool {
        match unwrap_path_component(expr).0 {
            Expr::Identity | Expr::Index { key: None, .. } => true,
            Expr::Field(name) => !name.contains(['*', '?']),
            Expr::Pipe(stages) => !stages.is_empty() && stages.iter().all(is_single_static_path),
            _ => false,
        }
    }

    /// `expr`, which runs on the node at `at`, with the reads [`read_as_yq`] replaces, or `None`
    /// where it has none.
    fn with_alias_reads(expr: &Expr, at: &[Expr], doc: &OwnedValue) -> Option<Expr> {
        if let Some(read) = alias_read_of(expr) {
            let mut alias = false;
            walk_nodes(doc, &mut Vec::new(), at, doc, &mut |at, _| {
                alias = is_live_alias_at(doc, at);
                false
            });
            return if alias {
                Some(read.into_expr(at, doc))
            } else if let AliasRead::Has(arg) = read {
                with_alias_reads(arg, at, doc).map(|a| Expr::Builtin(Builtin::Has(Box::new(a))))
            } else {
                None
            };
        }
        match expr {
            Expr::Pipe(stages) => stages_with_alias_reads(stages, at, doc),
            Expr::Assign { path, value } if is_single_static_path(path) => Some(Expr::Assign {
                path: path.clone(),
                value: Box::new(with_alias_reads(value, at, doc)?),
            }),
            Expr::CompoundAssign { op, path, value } if is_single_static_path(path) => {
                Some(Expr::CompoundAssign {
                    op: *op,
                    path: path.clone(),
                    value: Box::new(with_alias_reads(value, at, doc)?),
                })
            }
            Expr::Update { path, filter } if is_single_static_path(path) => {
                let mut steps = at.to_vec();
                push_path_components(&mut steps, path);
                Some(Expr::Update {
                    path: path.clone(),
                    filter: Box::new(with_alias_reads(filter, &steps, doc)?),
                })
            }
            // Each part runs on the same node; multi-child forms require no mutating subexpr.
            Expr::Paren(_)
            | Expr::Optional(_)
            | Expr::Array(_)
            | Expr::Object(_)
            | Expr::Comma(_)
            | Expr::Arithmetic { .. }
            | Expr::Compare { .. }
            | Expr::And(..)
            | Expr::Or(..)
            | Expr::Alternative(..)
            | Expr::Builtin(Builtin::Select(_))
                if matches!(expr, Expr::Paren(_) | Expr::Optional(_)) || edits_no_node(expr) =>
            {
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
            } else if matches!(unwrap_paren(stage), Expr::Identity) {
                continue;
            } else if is_static_nav_stage(stage) {
                push_path_components(&mut steps, stage);
            } else if let Expr::Builtin(Builtin::Select(c)) = unwrap_paren(stage) {
                let cond = with_alias_reads(c, &steps, doc);
                let tail: Vec<Expr> = rest.into_iter().rev().cloned().collect();
                let tail_read = stages_with_alias_reads(&tail, &steps, doc);
                if cond.is_none() && tail_read.is_none() {
                    return None;
                }
                let mut out = steps.split_off(at.len());
                let c = cond.unwrap_or_else(|| (**c).clone());
                if let Some(t) = tail_read {
                    out.push(Expr::If {
                        cond: Box::new(c),
                        then_branch: Box::new(t),
                        else_branch: Box::new(empty_select_tail(&tail)),
                    });
                } else {
                    out.push(Expr::Builtin(Builtin::Select(Box::new(c))));
                    out.extend(tail);
                }
                return Some(Expr::pipe(out));
            } else if matches!(unwrap_paren(stage), Expr::Iterate) {
                let tail: Vec<Expr> = rest.into_iter().rev().cloned().collect();
                return iterate_with_alias_reads(&steps, at.len(), &tail, doc);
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

    fn empty_select_tail(tail: &[Expr]) -> Expr {
        let mut fb = vec![Expr::Builtin(Builtin::Select(Box::new(Expr::Literal(
            Literal::Bool(false),
        ))))];
        fb.extend_from_slice(tail);
        Expr::pipe(fb)
    }

    fn iterate_with_alias_reads(
        steps: &[Expr],
        base_len: usize,
        tail: &[Expr],
        doc: &OwnedValue,
    ) -> Option<Expr> {
        if tail.is_empty() {
            return None;
        }
        let mut children: Option<Vec<Expr>> = None;
        walk_nodes(doc, &mut Vec::new(), steps, doc, &mut |at, node| {
            children = match node {
                OwnedValue::Object(map)
                    if !map.has_shadows()
                        && !has_merge_at(doc, at)
                        && !map.keys().any(|k| k.contains(['*', '?'])) =>
                {
                    Some(map.keys().map(|k| Expr::Field(k.into())).collect())
                }
                OwnedValue::Array(items) => (0..items.len())
                    .map(|i| i64::try_from(i).ok().map(Expr::index))
                    .collect(),
                _ => None,
            };
            false
        });
        let sel = match tail {
            [f, r @ ..] if !r.is_empty() => match unwrap_paren(f) {
                Expr::Builtin(Builtin::Select(c)) => Some((&**c, r)),
                _ => None,
            },
            _ => None,
        };
        let mut branches = Vec::new();
        let (mut cs, mut any) = (steps.to_vec(), false);
        for child in children? {
            cs.push(child.clone());
            let read = match sel {
                Some((cond, rest)) => {
                    let c = with_alias_reads(cond, &cs, doc);
                    let r = stages_with_alias_reads(rest, &cs, doc);
                    any |= c.is_some() || r.is_some();
                    Some(Expr::If {
                        cond: Box::new(c.unwrap_or_else(|| cond.clone())),
                        then_branch: Box::new(r.unwrap_or_else(|| Expr::pipe(rest.to_vec()))),
                        else_branch: Box::new(Expr::Builtin(Builtin::Empty)),
                    })
                }
                None => stages_with_alias_reads(tail, &cs, doc).inspect(|_| any = true),
            };
            cs.pop();
            branches.push(match read {
                Some(r) if input_free_operand(&r) => r,
                read => {
                    let mut out = steps[base_len..].to_vec();
                    out.push(child);
                    out.extend(read.map_or_else(|| tail.to_vec(), |r| vec![r]));
                    Expr::pipe(out)
                }
            });
        }
        let comma = any.then_some(Expr::Comma(branches))?;
        let Some((_, rest)) = sel else {
            return Some(comma);
        };
        Some(Expr::pipe(vec![
            Expr::Array(Box::new(comma)),
            Expr::If {
                cond: Box::new(Expr::Compare {
                    op: CompareOp::Gt,
                    left: Box::new(Expr::Builtin(Builtin::Length)),
                    right: Box::new(Expr::Literal(Literal::Int(0))),
                }),
                then_branch: Box::new(Expr::Iterate),
                else_branch: Box::new(empty_select_tail(rest)),
            },
        ]))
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
        if !table_tells(first_write)
            || (!matches!(op, Some(ArithOp::Add | ArithOp::Sub)) && !may_refuse_add_sub(value))
        {
            return None;
        }
        let targets = targets?;
        let doc = &targets.doc;
        let rhs = match with_first(first_write, || eval_expr(value, &[], doc)) {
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

    /// Whether `expr` holds a `+`/`-`/`+=`/`-=` with a non-literal right operand (#9511).
    fn may_refuse_add_sub(expr: &Expr) -> bool {
        any_subexpr(expr, &mut |e| {
            let r = match e {
                Expr::Arithmetic {
                    op: ArithOp::Add | ArithOp::Sub,
                    right,
                    ..
                } => right,
                Expr::CompoundAssign {
                    op: AssignOp::Add | AssignOp::Sub,
                    value,
                    ..
                } => value,
                _ => return false,
            };
            !matches!(unwrap_paren(r), Expr::Literal(_))
        })
    }

    /// Whether `first` is a direct write stage whose trailing stages may refuse an alias (#9511).
    pub(crate) fn stage_may_refuse_after_write(mut first: &Expr, rest: &[Expr]) -> bool {
        if yq_alias_operands() != AliasOperands::InWrites || !rest.iter().any(may_refuse_add_sub) {
            return false;
        }
        while let Expr::Pipe(inner) = unwrap_paren(first) {
            let Some(last) = inner.last() else { break };
            first = last;
        }
        matches!(
            unwrap_paren(first),
            Expr::Assign { .. } | Expr::CompoundAssign { .. } | Expr::Update { .. }
        )
    }

    std::thread_local! {
        static FIRST_WRITE: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
    }
    fn with_first<R>(first: bool, f: impl FnOnce() -> R) -> R {
        let prev = FIRST_WRITE.with(|c| c.replace(first));
        let res = f();
        FIRST_WRITE.with(|c| c.set(prev));
        res
    }

    #[cold]
    #[inline(never)]
    pub(in super::super) fn refused_after_write(s: &[Expr], doc: &OwnedValue) -> Option<EvalError> {
        table_tells(false)
            .then(|| eval_pipe(s, &[], doc).err().flatten())
            .flatten()
    }
    #[cold]
    #[inline(never)]
    pub(in super::super) fn refused_at_target(
        first_write: bool,
        path: &Expr,
        doc: &OwnedValue,
        filter: &Expr,
    ) -> Option<EvalError> {
        (table_tells(first_write) && may_refuse_add_sub(filter))
            .then(|| {
                let mut steps = Vec::new();
                push_path_components(&mut steps, path);
                let out = with_first(first_write, || eval_expr(filter, &steps, doc));
                out.err().flatten()
            })
            .flatten()
    }

    type Val = (OwnedValue, bool);
    /// `Err(Some(e))` is yq's alias refusal; `Err(None)` bails out where the result is unknown.
    type Out = Result<Vec<Val>, Option<EvalError>>;
    const MAX_OUT: usize = 64;

    fn eval_nav(expr: &Expr, base: &[Expr], doc: &OwnedValue) -> Out {
        let mut steps = base.to_vec();
        push_path_components(&mut steps, expr);
        let mut out = Vec::new();
        walk_nodes(doc, &mut Vec::new(), &steps, doc, &mut |at, node| {
            (out.len() < MAX_OUT)
                .then(|| out.push((node.clone(), is_live_alias_at(doc, at))))
                .is_some()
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
            Expr::Assign { path, value } if is_single_static_path(path) => {
                eval_expr(value, base, doc).and(Err(None))
            }
            Expr::CompoundAssign { op, path, value }
                if matches!(op, AssignOp::Add | AssignOp::Sub) && is_single_static_path(path) =>
            {
                let op = if *op == AssignOp::Add {
                    ArithOp::Add
                } else {
                    ArithOp::Sub
                };
                eval_arith(op, path, value, base, doc).and(Err(None))
            }
            Expr::TrackedVar(tv) => {
                let is_alias = match tv.yq_bind_slot.as_ref().ok_or(None)? {
                    slot if slot.is_alias_node() => true,
                    YqBindSlot::Live(_, st) if matches!(st.link, BoundLink::Subtree(_)) => false,
                    YqBindSlot::Live(steps, st)
                        if FIRST_WRITE.with(core::cell::Cell::get)
                            && matches!(st.link, BoundLink::Unknown)
                            && pristine_non_alias_at(steps, doc) =>
                    {
                        false
                    }
                    _ => return Err(None),
                };
                let val = followed_value(tv).unwrap_or_else(|| tv.value.clone());
                Ok(vec![(val, is_alias)])
            }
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
                    return match (err, ok, rest.as_slice()) {
                        (Some(e), _, _) => Err(e),
                        (_, Some(()), []) => Ok(out),
                        (_, Some(()), [Expr::Literal(l)]) => {
                            Ok(vec![(literal_to_owned(l), false); out.len()])
                        }
                        _ => Err(None),
                    };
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
        if left_items.len().saturating_mul(right_items.len()) > MAX_OUT {
            return Err(None);
        }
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

    /// Whether `steps` in an untouched doc reaches a plain non-alias with no shadows or merges.
    fn pristine_non_alias_at(steps: &[YqBindStep], doc: &OwnedValue) -> bool {
        let mut exprs = Vec::new();
        for s in steps {
            exprs.push(match s {
                YqBindStep::Field(k) => Expr::Field(k.clone()),
                YqBindStep::Index(i) => Expr::index(*i as i64),
            });
            if is_live_alias_at(doc, &exprs) {
                return false;
            }
        }
        let mut hit = false;
        let ok = walk_nodes(doc, &mut Vec::new(), &exprs, doc, &mut |_, _| {
            hit = true;
            true
        });
        ok.is_some() && hit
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
        if matches!(node, OwnedValue::Object(map) if map.has_shadows() || has_merge_at(doc, at)) {
            return None;
        }
        let mut enter = |step: Expr, child: &OwnedValue| {
            at.push(step);
            let ok = walk_nodes(child, at, rest, doc, visit);
            at.pop();
            ok
        };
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
