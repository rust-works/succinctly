//! yq's `+` and `-` refuse an alias node on their right (#9511).
//!
//! yq reads the alias itself, which has no tag. It accepts one after a `null`, after an alias, and
//! where a sequence appends it.
//!
//! The generic evaluator sees the alias on its cursor. A write's right side runs on a value that has
//! none, so [`refused`] asks the alias table instead, before the right side runs.

use super::{yq_operand_tag, ArithOp, EvalError, OwnedValue};
use alloc::format;

/// yq's error for `left op alias`, where `left` is no alias, or `None` where yq accepts it.
///
/// Each operand's path is `()`, as in every arithmetic error here (`limitations.md`).
#[cold]
#[inline(never)]
pub(crate) fn alias_operand_error(op: ArithOp, left: &OwnedValue) -> Option<EvalError> {
    if left.is_null() || matches!((op, left), (ArithOp::Add, OwnedValue::Array(_))) {
        return None;
    }
    let tag = yq_operand_tag(left);
    match (op, left) {
        (ArithOp::Add, _) => Some(EvalError::new(format!(" () cannot be added to a {tag} ()"))),
        (ArithOp::Sub, OwnedValue::Object(_)) => {
            Some(EvalError::new("maps not yet supported for subtraction"))
        }
        (ArithOp::Sub, _) => Some(EvalError::new(format!(
            " () cannot be subtracted from {tag}"
        ))),
        _ => None,
    }
}

#[cfg(feature = "std")]
pub(super) use write::refused;

#[cfg(feature = "std")]
mod write {
    use super::super::alias_identity::{
        is_alias_at, is_static_nav_stage, resolve_step_for_container, shows_what_yq_reads,
    };
    use super::super::{
        literal_to_owned, push_path_components, unwrap_paren, unwrap_path_component,
        yq_together_rhs, yq_write_rhs, ArithOp, EvalError, Expr, OwnedValue, YqAssignTargets,
    };
    use super::alias_operand_error;
    use crate::jq::eval_generic::yq_alias_writes;
    use alloc::vec::Vec;

    /// yq's refusal of an alias node in a yq write: the right side itself, for the `op` of an `op=`,
    /// or an operand of a `+` or `-` in it.
    ///
    /// Only for the program's one write ([`yq_alias_writes`]), the first time it runs: another may
    /// have rebound an alias to an equal value (`.b = 1 | .a += .b`, which yq adds), and the table
    /// does not tell. One in an update's body stands on a value of its own.
    #[cold]
    #[inline(never)]
    pub(in super::super) fn refused(
        op: Option<ArithOp>,
        first_write: bool,
        targets: Option<&YqAssignTargets>,
        value: &Expr,
    ) -> Option<EvalError> {
        if !first_write
            || yq_alias_writes() != Some(1)
            || yq_write_rhs::active()
            || yq_together_rhs::from_several_documents()
            || !shows_what_yq_reads()
        {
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
            find_node(doc, &steps_of(path), &mut |at, node| match by_the_write {
                Some(op) => alias_operand_error(op, node).filter(|_| !is_alias_at(doc, at)),
                None => in_the_value.clone(),
            })
        })
    }

    /// The refusal of the first `+` or `-` in `expr` whose right operand is an alias node, in the
    /// order yq evaluates them.
    fn refused_operand(expr: &Expr, doc: &OwnedValue) -> Option<EvalError> {
        let Expr::Arithmetic {
            op, left, right, ..
        } = unwrap_paren(expr)
        else {
            return None;
        };
        if let Some(refusal) = refused_operand(left, doc) {
            return Some(refusal);
        }
        // yq skips the right operand of a left one that is not there.
        let (left, left_is_alias) = operand(left, doc)?;
        if let Some(refusal) = refused_operand(right, doc) {
            return Some(refusal);
        }
        if left_is_alias || !names_alias(right, doc) {
            return None;
        }
        alias_operand_error(*op, &left)
    }

    /// What a literal or a static path answers, and whether that is an alias node. `None` where the
    /// path names nothing, and for any other expression.
    fn operand(expr: &Expr, doc: &OwnedValue) -> Option<(OwnedValue, bool)> {
        match unwrap_paren(expr) {
            Expr::Literal(literal) => Some((literal_to_owned(literal), false)),
            path if is_static_nav_stage(path) => {
                find_node(doc, &steps_of(path), &mut |at, node| {
                    Some((node.clone(), is_alias_at(doc, at)))
                })
            }
            _ => None,
        }
    }

    fn names_alias(expr: &Expr, doc: &OwnedValue) -> bool {
        is_static_nav_stage(expr)
            && find_node(doc, &steps_of(expr), &mut |at, _| {
                Some(is_alias_at(doc, at))
            }) == Some(true)
    }

    fn steps_of(path: &Expr) -> Vec<Expr> {
        let mut steps = Vec::new();
        push_path_components(&mut steps, path);
        steps
    }

    /// `visit`'s first answer over the nodes the fixed steps and `[]` of `steps` name in `doc`, each
    /// with its own path. Another step (a slice) names none, nor does one in a mapping that repeats a
    /// key: the alias may be the entry yq does not read.
    fn find_node<R>(
        doc: &OwnedValue,
        steps: &[Expr],
        visit: &mut dyn FnMut(&[Expr], &OwnedValue) -> Option<R>,
    ) -> Option<R> {
        fn walk<R>(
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
                let found = walk(child, at, rest, visit);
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
        walk(doc, &mut Vec::new(), steps, visit)
    }
}
