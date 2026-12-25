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
        is_alias_at, is_static_nav_stage, resolve_step_for_container, shows_what_yq_reads,
    };
    use super::super::{
        input_free_operand, literal_to_owned, push_path_components, unwrap_paren,
        unwrap_path_component, yq_together_rhs, yq_write_rhs, ArithOp, Builtin, EvalError, Expr,
        Literal, OwnedValue, YqAssignTargets,
    };
    use super::alias_operand_error;
    use crate::jq::eval_generic::{yq_alias_operands, AliasOperands};
    use crate::jq::walk::{any_subexpr, map_subexprs};
    use alloc::boxed::Box;
    use alloc::vec::Vec;

    /// Whether the alias table tells what this write's right side reads.
    ///
    /// Only for the program's one write, the first time it runs: another may have rebound an alias
    /// to an equal value, which the table does not tell. One in an update's body has its own input.
    fn table_tells(first_write: bool) -> bool {
        first_write
            && yq_alias_operands() == AliasOperands::InTheWrite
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
                Some(holds_none && !is_alias_at(doc, at))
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
            let alias = find_node(doc, &mut Vec::new(), at, &mut |at, _| {
                Some(is_alias_at(doc, at))
            });
            return (alias == Some(true)).then(|| read.into_expr());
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
            | Expr::Or(..) => {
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
        let by_the_write =
            op.filter(|op| matches!(op, ArithOp::Add | ArithOp::Sub) && names_alias(value, doc));
        // The same for every target, so asked once.
        let in_the_value = match by_the_write {
            Some(_) => None,
            None => Some(refused_operand(value, doc)?),
        };
        // yq runs the right side once for each node written, so not at all for `.empty[]`.
        targets.paths.iter().find_map(|path| {
            find_at(path, doc, &mut |at, node| match by_the_write {
                Some(op) => alias_operand_error(op, node).filter(|_| !is_alias_at(doc, at)),
                None => in_the_value.clone(),
            })
        })
    }

    /// The refusal of the first `+` or `-` in `expr`, in yq's order, with an alias on its right.
    fn refused_operand(expr: &Expr, doc: &OwnedValue) -> Option<EvalError> {
        let Expr::Arithmetic {
            op, left, right, ..
        } = unwrap_paren(expr)
        else {
            return None;
        };
        refused_operand(left, doc).or_else(|| {
            // yq skips the right operand of a left one that is not there.
            let (left, left_is_alias) = operand(left, doc)?;
            refused_operand(right, doc).or_else(|| {
                let refusable = !left_is_alias && names_alias(right, doc);
                refusable.then(|| alias_operand_error(*op, &left))?
            })
        })
    }

    /// What a literal or a static path that names something answers, and whether that is an alias.
    fn operand(expr: &Expr, doc: &OwnedValue) -> Option<(OwnedValue, bool)> {
        match unwrap_paren(expr) {
            Expr::Literal(literal) => Some((literal_to_owned(literal), false)),
            path if is_static_nav_stage(path) => find_at(path, doc, &mut |at, node| {
                Some((node.clone(), is_alias_at(doc, at)))
            }),
            _ => None,
        }
    }

    fn names_alias(expr: &Expr, doc: &OwnedValue) -> bool {
        is_static_nav_stage(expr)
            && find_at(expr, doc, &mut |at, _| Some(is_alias_at(doc, at))) == Some(true)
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
        find_node(doc, &mut Vec::new(), &steps, visit)
    }

    fn find_node<R>(
        node: &OwnedValue,
        at: &mut Vec<Expr>,
        steps: &[Expr],
        visit: &mut dyn FnMut(&[Expr], &OwnedValue) -> Option<R>,
    ) -> Option<R> {
        let Some((step, rest)) = steps.split_first() else {
            return visit(at, node);
        };
        let mut enter = |step: Expr, child: &OwnedValue| {
            at.push(step);
            let found = find_node(child, at, rest, visit);
            at.pop();
            found
        };
        if matches!(node, OwnedValue::Object(map) if map.has_shadows()) {
            return None;
        }
        if matches!(unwrap_path_component(step).0, Expr::Iterate) {
            return match node {
                OwnedValue::Object(map) => map
                    .iter()
                    .find_map(|(key, child)| enter(Expr::Field(key.into()), child)),
                OwnedValue::Array(items) => items.iter().enumerate().find_map(|(i, child)| {
                    let idx = i64::try_from(i).ok()?;
                    enter(Expr::Index { idx, key: None }, child)
                }),
                _ => None,
            };
        }
        match (resolve_step_for_container(step, Some(node), true)?, node) {
            (OwnedValue::String(key), OwnedValue::Object(map)) => {
                let child = map.get(key.as_str())?;
                enter(Expr::Field(key.as_str().into()), child)
            }
            (OwnedValue::Int(idx), OwnedValue::Array(items)) => {
                let child = items.get(usize::try_from(idx).ok()?)?;
                enter(Expr::Index { idx, key: None }, child)
            }
            _ => None,
        }
    }
}
