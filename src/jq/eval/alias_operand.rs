//! yq's `+` and `-` refuse an alias node on their right, and `*`, `/` and `%` on either side (#9511).
//!
//! yq reads the alias itself, which has no tag. `+` and `-` accept one after a `null`, after an
//! alias, and where a sequence appends it. `*` accepts one before a `null`, and repeats its name.
//! The generic evaluator sees the alias on its cursor. A write's right side runs on a value that has
//! none, so [`refused`] asks the alias table instead, before the right side runs.
//!
//! For the same reason [`read_as_yq`] puts yq's answer in place of a slice, `length`, `tag`, `type`,
//! `kind`, `has`, or raising builtin of an alias there, in update bodies, and in post-write reads (#8519).

use super::{yq_operand_tag, ArithOp, EvalError, OwnedValue};
use crate::yaml::{go_yaml_resolved_tag, tagged_int_failure};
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

/// yq's error for `left op right` where either is an alias node (`None`), or `None` for an `op`
/// other than `/` and `%`, which refuse every one (#9511).
#[cold]
#[inline(never)]
pub(crate) fn alias_division_error(
    op: ArithOp,
    left: Option<&OwnedValue>,
    right: Option<&OwnedValue>,
) -> Option<EvalError> {
    let verb = match op {
        ArithOp::Div => "cannot be divided by",
        ArithOp::Mod => "cannot modulo by",
        _ => return None,
    };
    if left.is_some() && right.is_some() {
        return None;
    }
    let (left, right) = (
        left.map_or("", yq_operand_tag),
        right.map_or("", yq_operand_tag),
    );
    Some(EvalError::new(format!("{left} () {verb} {right} ()")))
}

/// yq's error for `left * right` where one side is an alias node (`None`) of any name, or `None`
/// where the name may decide whether yq answers (#9511).
///
/// yq multiplies a mapping, a sequence, a boolean or a `null` by no scalar at all, whatever the
/// alias is named. It keeps an alias times `null`.
#[cold]
#[inline(never)]
fn unnamed_alias_product_error(
    left: Option<&OwnedValue>,
    right: Option<&OwnedValue>,
) -> Option<EvalError> {
    let never = |value: &OwnedValue| {
        let tag = yq_operand_tag(value);
        matches!(tag, "!!map" | "!!seq" | "!!bool" | "!!null").then_some(tag)
    };
    Some(EvalError::new(match (left, right) {
        (Some(left), None) => format!("cannot multiply {} with ", never(left)?),
        (None, Some(right)) if !right.is_null() => {
            format!("cannot multiply  with {}", never(right)?)
        }
        _ => return None,
    }))
}

/// yq's error for `left * right`, where a side with a name is the alias node of that name, or `None`
/// where yq answers (#9511).
///
/// yq multiplies by the text of an alias node, which is its name. Beside a number or a string, only a
/// name that reads as a string is refused, since yq computes with a numeric one (`*2`).
#[cold]
#[inline(never)]
pub(crate) fn alias_product_error(
    left: &OwnedValue,
    left_name: Option<&str>,
    right: &OwnedValue,
    right_name: Option<&str>,
) -> Option<EvalError> {
    let unnamed = unnamed_alias_product_error(
        left_name.is_none().then_some(left),
        right_name.is_none().then_some(right),
    );
    if unnamed.is_some() {
        return unnamed;
    }
    let is_text = |name: &str| go_yaml_resolved_tag(name) == "!!str";
    let message = match (left_name, right_name) {
        (Some(name), _) if is_text(name) => {
            let tag = match right_name.map(go_yaml_resolved_tag) {
                None => yq_operand_tag(right),
                Some("!!int") => "!!int",
                Some(_) => "",
            };
            match tag {
                "!!null" => return None,
                "!!int" => tagged_int_failure(name),
                tag => format!("cannot multiply  with {tag}"),
            }
        }
        (None, Some(name)) if is_text(name) => match (yq_operand_tag(left), left) {
            // yq repeats the name.
            ("!!int", _) => {
                let count = left.as_i64().filter(|count| *count < 0)?;
                format!("cannot repeat string by a negative number ({count})")
            }
            // `!foo "3"` is a number to yq, and its tag is lost here.
            (_, OwnedValue::String(text)) if go_yaml_resolved_tag(text.as_str()) == "!!int" => {
                return None;
            }
            (tag, _) => format!("cannot multiply {tag} with "),
        },
        _ => return None,
    };
    Some(EvalError::new(message))
}

#[cfg(feature = "std")]
pub(crate) use write::raises_in_doubt;
pub use write::stage_may_read_after_write;
#[cfg(feature = "std")]
pub use write::stage_may_refuse_after_write;
pub(crate) use write::{
    is_alias_read_expr, is_reordering_alias_builtin, may_read_alias, read_as_yq_after_write,
    rewrite_as_after_write, rewrite_expr_after_write,
};
#[cfg(feature = "std")]
pub(super) use write::{is_built_alias_read, refuse_at, refused, refused_after_write};
pub(super) use write::{may_check_alias, read_as_yq, read_as_yq_at_target};

#[cfg(not(feature = "std"))]
mod write {
    use super::super::{Expr as E, OwnedValue as V};
    type Opt = Option<alloc::boxed::Box<E>>;
    type Doc<'a> = &'a mut dyn FnMut() -> Option<V>;
    pub(in super::super) const fn read_as_yq(_: bool, _: Option<&V>, _: &E) -> Opt {
        None
    }
    pub(in super::super) const fn read_as_yq_at_target(_: bool, _: &E, _: &V, _: &E) -> Opt {
        None
    }
    pub(crate) const fn read_as_yq_after_write(_: &[E], _: &V) -> Option<E> {
        None
    }
    pub(crate) fn rewrite_expr_after_write(_: &E, _: Doc<'_>) -> Opt {
        None
    }
    pub(crate) fn rewrite_as_after_write(_: &E, _: &str, _: &E, _: Doc<'_>) -> Opt {
        None
    }
    pub const fn stage_may_read_after_write(_: &E, _: &[E]) -> bool {
        false
    }
    pub(crate) const fn is_alias_read_expr(_: &E) -> bool {
        false
    }
    pub(crate) const fn is_reordering_alias_builtin(_: &E) -> bool {
        false
    }
    pub(crate) const fn may_read_alias(_: &E) -> bool {
        false
    }
    pub(in super::super) const fn may_check_alias(_: &E, _: &[E], _: bool, _: &V) -> bool {
        false
    }
}

#[cfg(feature = "std")]
mod write {
    use super::super::alias_identity::{
        any_target_holds_alias, followed_value, has_merge_at, is_live_alias_at,
        is_live_alias_below_orig, is_static_nav_stage, resolve_step_for_container,
        shows_what_yq_reads,
    };
    use super::super::{
        arith_combine, edits_no_node, input_free_operand, literal_to_owned, push_path_components,
        unwrap_paren, unwrap_path_component, yq_empty_left_skips_right, yq_together_rhs,
        yq_write_rhs, ArithOp, ArrayVec, AssignOp, BoundLink, Builtin, CompareOp, EmptyOperandOp,
        EvalError, Expr, Literal, ObjectKey, ObjectMap, OwnedValue, YqAssignTargets, YqBindSlot,
        YqBindStep, YqSemantics,
    };
    use super::{alias_division_error, alias_operand_error, unnamed_alias_product_error};
    use crate::jq::eval_generic::{yq_alias_operands, yq_alias_raises_in_doubt, AliasOperands};
    use crate::jq::expr::BoundAlias;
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
        Str(&'static str),
        Has(&'a Expr),
        Raise(&'static str),
        Reorder(&'static str),
        /// As `Reorder`, but kept as the anchor's value where [`raises_in_doubt`].
        Refuse(&'static str),
        Join(&'a Expr),
        Contains(&'a Expr),
        Pick(&'a Expr),
    }

    impl AliasRead<'_> {
        /// Whether yq raises for this read rather than answering it.
        fn raises(&self) -> bool {
            !matches!(
                self,
                Self::Slice | Self::Length | Self::Str(_) | Self::Has(_)
            )
        }

        /// Whether this read keeps the anchor's value in a program that [`raises_in_doubt`].
        fn yields_to_doubt(&self) -> bool {
            matches!(self, Self::Refuse(_) | Self::Pick(_))
        }

        /// Whether the running program is sure to reach this read where yq does.
        fn is_reached(&self) -> bool {
            !(self.yields_to_doubt() && yq_alias_raises_in_doubt())
        }

        fn into_expr(self, at: &[Expr], doc: &OwnedValue) -> Expr {
            let err =
                |m: &str| Expr::Error(Some(Box::new(Expr::Literal(Literal::String(m.into())))));
            let eval_then = |arg: &Expr, out: Expr| {
                if matches!(unwrap_paren(arg), Expr::Literal(_)) {
                    out
                } else {
                    let arg = with_alias_reads(arg, at, doc).unwrap_or_else(|| arg.clone());
                    Expr::pipe(vec![Expr::Array(Box::new(arg)), out])
                }
            };
            match self {
                Self::Slice => Expr::Array(Box::new(Expr::Builtin(Builtin::Empty))),
                Self::Length => Expr::Literal(Literal::Int(0)),
                Self::Str(s) => Expr::Literal(Literal::String(s.into())),
                Self::Has(arg) => eval_then(arg, Expr::Literal(Literal::Bool(false))),
                Self::Raise(msg) | Self::Reorder(msg) | Self::Refuse(msg) => err(msg),
                Self::Join(sep) => eval_then(
                    sep,
                    err("cannot join with , can only join arrays of scalars"),
                ),
                Self::Pick(keys) => eval_then(keys, err("cannot pick indices from type  ()")),
                Self::Contains(arg) => Expr::pipe(vec![
                    Expr::Array(Box::new(
                        with_alias_reads(arg, at, doc).unwrap_or_else(|| arg.clone()),
                    )),
                    Expr::Iterate,
                    Expr::Error(Some(Box::new(Expr::arithmetic(
                        ArithOp::Add,
                        Expr::Builtin(Builtin::Tag),
                        Expr::Literal(Literal::String(" cannot check contained in".into())),
                    )))),
                ]),
            }
        }
    }

    fn alias_read_of(expr: &Expr) -> Option<AliasRead<'_>> {
        use {AliasRead as R, Builtin as B};
        let (r, o) = (R::Raise, R::Reorder);
        match expr {
            Expr::Slice { .. } => Some(R::Slice),
            Expr::Builtin(b) => Some(match b {
                B::Length => R::Length,
                B::Tag | B::Type => R::Str(""),
                B::Kind => R::Str("alias"),
                B::Has(a) => R::Has(a),
                B::Keys | B::KeysUnsorted => {
                    r("cannot get keys of , keys only works for maps and arrays")
                }
                B::Sort | B::SortBy(_) => o("node at path [] is not an array or map (it's a )"),
                B::Reverse => o("node at path [] is not an array (it's a )"),
                B::Shuffle => R::Refuse("node at path [] is not an array (it's a )"),
                B::Pivot => R::Refuse("cannot pivot node of type "),
                B::Pick(keys) => R::Pick(keys),
                B::ToNumber => R::Refuse("cannot convert node at path  of tag  to number"),
                B::FromUnix => R::Refuse("from_unix only works on numbers, found  instead"),
                B::Unique | B::UniqueBy(_) => o("only arrays are supported for unique"),
                B::Join(s) => R::Join(s),
                B::Any | B::AnyC(..) => r("any only supports arrays, was"),
                B::All | B::AllC(..) => r("all only supports arrays, was"),
                B::Flatten | B::FlattenDepth(_) => o("only arrays are supported for flatten"),
                B::GroupBy(_) => o("only arrays are supported for group by"),
                B::Contains(a) => R::Contains(a),
                B::ToEntries | B::WithEntries(_) => o(" has no keys"),
                B::FromEntries => o("from entries only runs against arrays"),
                _ => return None,
            }),
            _ => None,
        }
    }

    pub(crate) fn is_alias_read_expr(expr: &Expr) -> bool {
        alias_read_of(expr).is_some()
    }

    pub(crate) fn is_reordering_alias_builtin(expr: &Expr) -> bool {
        matches!(
            alias_read_of(expr),
            Some(AliasRead::Reorder(_) | AliasRead::Refuse(_) | AliasRead::Pick(_))
        )
    }

    pub(in super::super) fn is_built_alias_read(expr: &Expr) -> bool {
        alias_read_of(expr).is_some() && !is_reordering_alias_builtin(expr)
    }

    /// Whether `expr` holds a slice or builtin that yq reads from an alias node itself (#8519).
    #[cold]
    #[inline(never)]
    pub(crate) fn may_read_alias(expr: &Expr) -> bool {
        any_subexpr(expr, &mut |e| {
            alias_read_of(e).is_some_and(|r| r.is_reached())
        })
    }

    /// Whether `program` holds a [`AliasRead::Refuse`] or `pick` and something that may let a node
    /// through to a raising read that yq does not: a condition that compares an alias, which yq reads
    /// as the anchor's name, or a `select` in a write's path. Those reads then keep the anchor's
    /// value, and every other one does what it does in a program that holds an unknown builtin.
    #[cold]
    #[inline(never)]
    pub(crate) fn raises_in_doubt(program: &Expr) -> bool {
        fn raises(expr: &Expr) -> bool {
            any_subexpr(expr, &mut |e| alias_read_of(e).is_some_and(|r| r.raises()))
        }
        fn selects(expr: &Expr) -> bool {
            any_subexpr(expr, &mut |e| {
                matches!(e, Expr::Builtin(Builtin::Select(_)))
            })
        }
        any_subexpr(program, &mut |e| {
            alias_read_of(e).is_some_and(|r| r.yields_to_doubt())
        }) && any_subexpr(program, &mut |e| match e {
            Expr::Builtin(Builtin::Select(cond)) | Expr::If { cond, .. } => {
                !is_settled(cond, false)
            }
            Expr::Assign { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::Update { path, .. } => selects(path),
            Expr::And(left, right) | Expr::Or(left, right) | Expr::Alternative(left, right) => {
                raises(right) && !is_settled(left, false)
            }
            _ => false,
        })
    }

    /// Whether `expr` answers as in yq whichever nodes it reads are aliases: it is made of literals
    /// and of what [`with_alias_reads`] replaces. `fresh` is whether its input is such an answer.
    fn is_settled(expr: &Expr, mut fresh: bool) -> bool {
        match unwrap_paren(expr) {
            Expr::Literal(_)
            | Expr::Builtin(Builtin::Length | Builtin::Tag | Builtin::Type | Builtin::Kind) => true,
            Expr::Builtin(Builtin::Has(key)) => is_settled(key, fresh),
            Expr::Identity | Expr::Not | Expr::Field(_) | Expr::Index { .. } => fresh,
            Expr::Compare { left, right, .. }
            | Expr::Arithmetic { left, right, .. }
            | Expr::And(left, right)
            | Expr::Or(left, right) => is_settled(left, fresh) && is_settled(right, fresh),
            Expr::Pipe(stages) => {
                for stage in stages {
                    if is_settled(stage, fresh) {
                        fresh = true;
                        continue;
                    }
                    match unwrap_paren(stage) {
                        Expr::Identity | Expr::Field(_) | Expr::Index { .. } => {}
                        Expr::Var(_) | Expr::TrackedVar(_) => fresh = false,
                        stage if is_alias_read_expr(stage) => fresh = false,
                        _ => return false,
                    }
                }
                fresh
            }
            _ => false,
        }
    }

    /// Whether the update body `expr` reads or refuses an alias node directly in one of `targets`
    /// (#8519, #9511), so that they run one after another, each with the table up to date.
    ///
    /// A division refuses only a variable, or an alias at or below a target: with none there, the
    /// linear passes stay. `named` is whether a target was reached by an alias's own path.
    #[cold]
    #[inline(never)]
    pub(in super::super) fn may_check_alias(
        expr: &Expr,
        targets: &[Expr],
        named: bool,
        doc: &OwnedValue,
    ) -> bool {
        let reads_variable = |expr: &Expr| {
            any_subexpr(expr, &mut |e| {
                matches!(e, Expr::Var(_) | Expr::TrackedVar(_))
            })
        };
        may_read_alias(expr)
            || may_refuse_add_sub(expr)
            || (may_divide_by_alias(expr)
                && (named || reads_variable(expr) || any_target_holds_alias(targets, doc)))
    }

    /// Rewrite alias-node reads (`slice`, `length`, `tag`, `type`, `kind`, `has`, raising builtins)
    /// on a write RHS (#8519).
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
        first_write: bool,
        path: &Expr,
        doc: &OwnedValue,
        filter: &Expr,
    ) -> Option<Box<Expr>> {
        if (!first_write && yq_alias_operands() != AliasOperands::InWrites)
            || !shows_what_yq_reads()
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

    fn path_matches(bound: &[OwnedValue], at: &[Expr]) -> bool {
        bound.iter().zip(at).all(|(b, s)| {
            matches!((b, s), (OwnedValue::String(k), Expr::Field(f)) if k.as_str() == f)
                || matches!((b, s), (OwnedValue::Int(i), Expr::Index { idx, .. }) if i == idx)
        })
    }

    fn subtree_alias(
        aliases: &[BoundAlias],
        root: &OwnedValue,
        steps: &[Expr],
        doc: &OwnedValue,
    ) -> bool {
        let mut hit = false;
        walk_nodes_in(root, &mut Vec::new(), steps, None, &mut |at, _| {
            hit = aliases
                .iter()
                .filter(|(p, _, m)| !*m && p.len() < at.len() && path_matches(p, at))
                .min_by_key(|(p, _, _)| p.len())
                .and_then(|(p, orig, _)| is_live_alias_below_orig(doc, orig, &at[p.len()..]))
                .unwrap_or_else(|| {
                    aliases
                        .iter()
                        .any(|(p, _, m)| !*m && p.len() == at.len() && path_matches(p, at))
                });
            false
        });
        hit
    }

    fn is_alias_at(at: &[Expr], doc: &OwnedValue) -> bool {
        if let Some((Expr::TrackedVar(tv), rest)) = at.split_first() {
            let sub = |a: &[BoundAlias]| {
                !a.is_empty()
                    && subtree_alias(
                        a,
                        followed_value(tv).as_ref().unwrap_or(&tv.value),
                        rest,
                        doc,
                    )
            };
            return match tv
                .yq_bind_slot
                .as_ref()
                .and_then(YqBindSlot::stamp)
                .map(|s| &s.link)
            {
                Some(BoundLink::Alias(b)) => {
                    rest.is_empty() || is_live_alias_below_orig(doc, &b.0, rest).unwrap_or(false)
                }
                Some(BoundLink::Followed(b)) => rest.is_empty() || b.1.as_deref().is_some_and(sub),
                Some(BoundLink::Subtree(b)) => sub(&b.0),
                Some(BoundLink::Computed(b)) => b.1.as_ref().is_some_and(|(s, _)| sub(s)),
                _ => false,
            };
        }
        let mut alias = false;
        walk_nodes(doc, &mut Vec::new(), at, doc, &mut |at, _| {
            alias = is_live_alias_at(doc, at);
            false
        });
        alias
    }

    /// `expr`, which runs on the node at `at`, with the reads [`read_as_yq`] replaces, or `None`
    /// where it has none.
    fn with_alias_reads(expr: &Expr, at: &[Expr], doc: &OwnedValue) -> Option<Expr> {
        if let Some(read) = alias_read_of(expr) {
            return if read.is_reached() && is_alias_at(at, doc) {
                Some(read.into_expr(at, doc))
            } else {
                let (arg, wrap): (&Expr, fn(Box<Expr>) -> Builtin) = match read {
                    AliasRead::Has(a) => (a, Builtin::Has),
                    AliasRead::Join(a) => (a, Builtin::Join),
                    AliasRead::Contains(a) => (a, Builtin::Contains),
                    AliasRead::Pick(a) => (a, Builtin::Pick),
                    _ => return None,
                };
                with_alias_reads(arg, at, doc).map(|a| Expr::Builtin(wrap(Box::new(a))))
            };
        }
        match expr {
            Expr::Pipe(stages) => stages_with_alias_reads(stages, at, doc, false),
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
            Expr::Reduce {
                input,
                patterns,
                init,
                update,
            } if matches!((&**init, &**update), (Expr::Identity, Expr::Identity)) => {
                Some(Expr::Reduce {
                    input: Box::new(with_alias_reads(input, at, doc)?),
                    patterns: patterns.clone(),
                    init: init.clone(),
                    update: update.clone(),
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
    fn stages_with_alias_reads(
        stages: &[Expr],
        at: &[Expr],
        doc: &OwnedValue,
        skip_write: bool,
    ) -> Option<Expr> {
        let mut steps = at.to_vec();
        let (mut base_len, mut pre_var) = (at.len(), Vec::new());
        let mut rest: Vec<&Expr> = stages.iter().rev().collect();
        while let Some(stage) = rest.pop() {
            if let Expr::Pipe(inner) = unwrap_paren(stage) {
                rest.extend(inner.iter().rev());
            } else if matches!(unwrap_paren(stage), Expr::Identity) {
                continue;
            } else if let tv @ Expr::TrackedVar(_) = unwrap_paren(stage) {
                pre_var.extend(steps.split_off(base_len));
                steps = vec![tv.clone()];
                base_len = 0;
            } else if is_static_nav_stage(stage) {
                push_path_components(&mut steps, stage);
            } else if let Expr::Builtin(Builtin::Select(c)) = unwrap_paren(stage) {
                let cond = with_alias_reads(c, &steps, doc);
                let tail: Vec<Expr> = rest.into_iter().rev().cloned().collect();
                let tail_read = stages_with_alias_reads(&tail, &steps, doc, skip_write);
                if cond.is_none() && tail_read.is_none() {
                    return None;
                }
                let mut out = pre_var;
                out.extend(steps.split_off(base_len));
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
                let iter = iterate_with_alias_reads(&steps, base_len, &tail, doc)?;
                if pre_var.is_empty() {
                    return Some(iter);
                }
                pre_var.push(iter);
                return Some(Expr::pipe(pre_var));
            } else {
                if skip_write && is_write_stage(stage) {
                    return None;
                }
                let read = with_alias_reads(stage, &steps, doc)?;
                // The steps name one node, so a stage that no longer reads it runs once without them.
                let mut out = pre_var;
                if !input_free_operand(&read) {
                    out.extend(steps.split_off(base_len));
                }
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
        let (f, v, ws, md) = match steps.split_first() {
            Some((Expr::TrackedVar(tv), rest)) => (followed_value(tv), &tv.value, rest, None),
            _ => (None, doc, steps, Some(doc)),
        };
        let r = f.as_ref().unwrap_or(v);
        let mut children: Option<Vec<Expr>> = None;
        walk_nodes_in(r, &mut Vec::new(), ws, md, &mut |at, node| {
            children = match node {
                OwnedValue::Object(map)
                    if !map.has_shadows()
                        && md.is_none_or(|d| !has_merge_at(d, at))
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
                    let r = stages_with_alias_reads(rest, &cs, doc, false);
                    any |= c.is_some() || r.is_some();
                    Some(Expr::If {
                        cond: Box::new(c.unwrap_or_else(|| cond.clone())),
                        then_branch: Box::new(r.unwrap_or_else(|| Expr::pipe(rest.to_vec()))),
                        else_branch: Box::new(Expr::Builtin(Builtin::Empty)),
                    })
                }
                None => stages_with_alias_reads(tail, &cs, doc, false).inspect(|_| any = true),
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
    /// or an operand of an arithmetic operator in it.
    #[cold]
    #[inline(never)]
    pub(in super::super) fn refused(
        op: Option<ArithOp>,
        first_write: bool,
        targets: Option<&YqAssignTargets>,
        value: &Expr,
    ) -> Option<EvalError> {
        if !table_tells(first_write)
            || (!matches!(op, Some(ArithOp::Add | ArithOp::Sub | ArithOp::Mul(_)))
                && !may_refuse_arith(value)
                && !may_refuse_product(value))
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
        let op = op.filter(|op| matches!(op, ArithOp::Add | ArithOp::Sub | ArithOp::Mul(_)))?;
        if !rhs.iter().any(|(_, a)| *a) {
            return None;
        }
        targets.paths.iter().find_map(|path| {
            find_at(path, doc, &mut |at, node| {
                let error = match op {
                    ArithOp::Mul(_) => unnamed_alias_product_error(Some(node), None),
                    _ => alias_operand_error(op, node),
                };
                error.filter(|_| !is_live_alias_at(doc, at))
            })
        })
    }

    /// Whether `expr` holds a `/` or `%` whose right side may be an alias.
    fn may_divide_by_alias(expr: &Expr) -> bool {
        any_subexpr(expr, &mut |e| {
            matches!(
                e,
                Expr::Arithmetic { op: ArithOp::Div | ArithOp::Mod, right, .. }
                    if !matches!(unwrap_paren(right), Expr::Literal(_))
            )
        })
    }

    /// Whether `expr` holds a `+`, `-`, `/` or `%` that may refuse an alias on its right.
    ///
    /// An update of many targets flushes each one before such a body, so `. / 2` is left to
    /// [`may_refuse_arith`].
    fn may_refuse_right(expr: &Expr) -> bool {
        may_refuse_add_sub(expr) || may_divide_by_alias(expr)
    }

    fn may_refuse_add_sub(expr: &Expr) -> bool {
        any_subexpr(expr, &mut |e| match e {
            Expr::Arithmetic {
                op: ArithOp::Add | ArithOp::Sub,
                right: r,
                ..
            }
            | Expr::CompoundAssign {
                op: AssignOp::Add | AssignOp::Sub,
                value: r,
                ..
            } => !matches!(unwrap_paren(r), Expr::Literal(_)),
            _ => false,
        })
    }

    /// Like [`may_refuse_right`], or on the left of a `/` or `%`.
    fn may_refuse_arith(expr: &Expr) -> bool {
        may_refuse_right(expr)
            || any_subexpr(expr, &mut |e| {
                matches!(
                    e,
                    Expr::Arithmetic { op: ArithOp::Div | ArithOp::Mod, left, .. }
                        if !matches!(unwrap_paren(left), Expr::Literal(_))
                )
            })
    }

    /// Whether `expr` holds a `*` that may refuse an alias whatever its name is.
    ///
    /// Only a write's right side is asked. The body of an update may merge into an alias target
    /// (`. * {..}`), which writes the resolved mapping, a recorded divergence. A read after a write
    /// may run on the written document printed again, where a slot that a merge gave the anchor's
    /// own value is an alias again (`. *= {"b": {..}} | .m * .b`), which yq answers.
    fn may_refuse_product(expr: &Expr) -> bool {
        let is_literal = |side: &Expr| matches!(unwrap_paren(side), Expr::Literal(_));
        any_subexpr(expr, &mut |e| {
            matches!(
                e,
                Expr::Arithmetic { op: ArithOp::Mul(_), left, right, .. }
                    if !is_literal(left) && !is_literal(right)
            )
        })
    }

    fn is_write_stage(mut first: &Expr) -> bool {
        while let Expr::Pipe(inner) = unwrap_paren(first) {
            let Some(last) = inner.last() else { break };
            first = last;
        }
        matches!(
            unwrap_paren(first),
            Expr::Assign { .. } | Expr::CompoundAssign { .. } | Expr::Update { .. }
        )
    }

    pub fn stage_may_refuse_after_write(first: &Expr, rest: &[Expr]) -> bool {
        yq_alias_operands() == AliasOperands::InWrites
            && rest.iter().any(may_refuse_arith)
            && is_write_stage(first)
    }

    pub fn stage_may_read_after_write(first: &Expr, rest: &[Expr]) -> bool {
        yq_alias_operands() == AliasOperands::InWrites
            && rest.iter().any(may_read_alias)
            && is_write_stage(first)
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn read_as_yq_after_write(stages: &[Expr], doc: &OwnedValue) -> Option<Expr> {
        (yq_alias_operands() == AliasOperands::InWrites
            && !yq_together_rhs::from_several_documents()
            && shows_what_yq_reads())
        .then(|| stages_with_alias_reads(stages, &[], doc, true))
        .flatten()
    }

    fn read_expr_after_write(expr: &Expr, doc: &OwnedValue) -> Option<Expr> {
        let s = match unwrap_paren(expr) {
            Expr::Pipe(s) => s.as_slice(),
            e => core::slice::from_ref(e),
        };
        read_as_yq_after_write(s, doc)
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn rewrite_expr_after_write(
        expr: &Expr,
        doc: &mut dyn FnMut() -> Option<OwnedValue>,
    ) -> Option<Box<Expr>> {
        (yq_alias_operands() == AliasOperands::InWrites
            && shows_what_yq_reads()
            && may_read_alias(expr))
        .then(|| read_expr_after_write(expr, &doc()?).map(Box::new))
        .flatten()
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn rewrite_as_after_write(
        expr: &Expr,
        var: &str,
        body: &Expr,
        doc: &mut dyn FnMut() -> Option<OwnedValue>,
    ) -> Option<Box<Expr>> {
        if yq_alias_operands() != AliasOperands::InWrites
            || !shows_what_yq_reads()
            || !(may_read_alias(expr) || may_read_alias(body))
        {
            return None;
        }
        let doc = doc()?;
        let mk = |e, b| {
            Box::new(Expr::As {
                expr: Box::new(e),
                var: var.into(),
                body: Box::new(b),
            })
        };
        if let Some(rw) = read_expr_after_write(expr, &doc) {
            return Some(mk(rw, body.clone()));
        }
        (!super::super::as_body_reads_var_for::<YqSemantics>(body, var).reads)
            .then(|| read_expr_after_write(body, &doc))
            .flatten()
            .map(|rw| mk(expr.clone(), rw))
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
    pub(in super::super) fn refused_after_write(s: &[Expr], d: &OwnedValue) -> Option<EvalError> {
        table_tells(false)
            .then(|| eval_pipe(s, &[], d).err().flatten())
            .flatten()
    }
    /// The refusal of an alias node in the update body `e` that runs at `p`.
    ///
    /// `settled` is whether the table has seen every write this update has made so far.
    #[cold]
    #[inline(never)]
    pub(in super::super) fn refuse_at(
        f: bool,
        settled: bool,
        p: &Expr,
        d: &OwnedValue,
        e: &Expr,
    ) -> Option<EvalError> {
        (table_tells(f) && (may_refuse_right(e) || (settled && may_refuse_arith(e))))
            .then(|| {
                let mut steps = Vec::new();
                push_path_components(&mut steps, p);
                with_first(f, || eval_expr(e, &steps, d)).err().flatten()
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
                let a = if *op == AssignOp::Add {
                    ArithOp::Add
                } else {
                    ArithOp::Sub
                };
                eval_arith(a, path, value, base, doc).and(Err(None))
            }
            Expr::TrackedVar(tv) => {
                let is_alias = match tv.yq_bind_slot.as_ref().ok_or(None)? {
                    slot if slot.is_alias_node() => true,
                    YqBindSlot::Live(s, st)
                        if matches!(st.link, BoundLink::Subtree(_))
                            || (FIRST_WRITE.with(core::cell::Cell::get)
                                && matches!(st.link, BoundLink::Anchor | BoundLink::Unknown)
                                && pristine_non_alias_at(s, doc)) =>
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
            _ if l_alias || r_alias => {
                let left = (!l_alias).then_some(lv);
                let right = (!r_alias).then_some(&rv);
                return Err(match op {
                    ArithOp::Mul(_) => unnamed_alias_product_error(left, right),
                    _ => alias_division_error(op, left, right),
                });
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
        walk_nodes_in(node, at, steps, Some(doc), visit)
    }

    fn walk_nodes_in(
        node: &OwnedValue,
        at: &mut Vec<Expr>,
        steps: &[Expr],
        doc: Option<&OwnedValue>,
        visit: &mut dyn FnMut(&[Expr], &OwnedValue) -> bool,
    ) -> Option<()> {
        let Some((step, rest)) = steps.split_first() else {
            return visit(at, node).then_some(());
        };
        if matches!(node, OwnedValue::Object(map) if map.has_shadows() || doc.is_some_and(|d| has_merge_at(d, at)))
        {
            return None;
        }
        let mut enter = |step: Expr, child: &OwnedValue| {
            at.push(step);
            let ok = walk_nodes_in(child, at, rest, doc, visit);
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
