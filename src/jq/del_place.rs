//! What a `del(.)` in the body of a yq update hits (#9222).
//!
//! yq deletes a node from its parent, so `.a |= (BODY | del(.))` depends on where the node that
//! `BODY` answers belongs. A value computed from the update's target keeps the target's place
//! (`length | del(.)` deletes the target), a node the body builds has none (`"k" | del(.)` deletes
//! nothing, and the update keeps the old value), and an item of a container is deleted from that
//! container, which the update does not write back. Evaluation here knows only that a `del(.)` ran, so
//! [`settle_dels`] resolves the last two in the program. The rules were captured from yq v4.53.3; a
//! stage with no captured rule makes the place [`Place::Unknown`] and leaves the `del` as written.

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::eval::{
    is_yq_slot_reader, unwrap_paren, yq_del_names_input, yq_del_targets_beside_input,
};
use super::expr::{Builtin, CompareOp, Expr, Literal, Pattern, TextCodec};
use super::walk::{search_subexpr, Visit};

/// Where the node a stage answers belongs, which is what a `del(.)` after it deletes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The update's target, or a value computed from it.
    Target,
    /// A node the body built, with no parent: nothing is deleted and nothing is answered.
    New,
    /// An item reached by steps alone (`.x`, `.[0]`), where evaluation already does as yq does.
    Below,
    /// A value computed from such an item, or one of several answers that a new node protects: the
    /// value itself is the answer.
    Loose,
    /// No rule is known.
    Unknown,
}

impl Place {
    /// The place of a value computed from a node in this place.
    fn computed(self) -> Self {
        match self {
            Self::Below => Self::Loose,
            other => other,
        }
    }

    /// The place of an item of a node in this place.
    fn item(self) -> Self {
        match self {
            Self::Unknown => Self::Unknown,
            _ => Self::Below,
        }
    }
}

/// An update's body with its `del(.)`s resolved.
pub(crate) struct SettledDels {
    /// The body, where a `del` changed.
    pub(crate) body: Option<Expr>,
    /// Whether a `del` that may name its input is left with no rule for what it deletes.
    pub(crate) unknown: bool,
}

/// Rewrites each `del(.)` of `body` that deletes no part of the document (see the module's notes).
pub(crate) fn settle_dels(body: &Expr) -> SettledDels {
    let mut settler = Settler {
        vars: Vec::new(),
        unknown: false,
    };
    let body = settler.stage(body, Place::Target).0;
    SettledDels {
        body,
        unknown: settler.unknown,
    }
}

struct Settler<'e> {
    /// The variables in scope and the places of their values.
    vars: Vec<(&'e str, Place)>,
    unknown: bool,
}

impl<'e> Settler<'e> {
    /// The rewritten `expr`, if it changed, and the place of its answer, for an input in `place`.
    fn stage(&mut self, expr: &'e Expr, place: Place) -> (Option<Expr>, Place) {
        match expr {
            Expr::Paren(inner) => {
                let (inner, place) = self.stage(inner, place);
                (inner.map(|inner| Expr::Paren(Box::new(inner))), place)
            }
            Expr::Optional(inner) => {
                let (inner, place) = self.stage(inner, place);
                (inner.map(|inner| Expr::Optional(Box::new(inner))), place)
            }
            Expr::Pipe(stages) => {
                let mut place = place;
                let mut rewritten: Option<Vec<Expr>> = None;
                for (i, stage) in stages.iter().enumerate() {
                    let (stage, answer) = self.stage(stage, place);
                    if let Some(stage) = stage {
                        rewritten.get_or_insert_with(|| stages.iter().cloned().collect())[i] =
                            stage;
                    }
                    place = answer;
                }
                (rewritten.map(Expr::pipe), place)
            }
            Expr::Comma(items) => {
                let mut rewritten: Option<Vec<Expr>> = None;
                let mut places = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    let (item, answer) = self.stage(item, place);
                    if let Some(item) = item {
                        rewritten.get_or_insert_with(|| items.clone())[i] = item;
                    }
                    places.push(answer);
                }
                (rewritten.map(Expr::Comma), comma_place(items, &places))
            }
            Expr::As {
                expr: source,
                var,
                body,
            } => {
                let (new_source, source_place) = self.stage(source, place);
                self.vars.push((var.as_str(), source_place.computed()));
                let (new_body, place) = self.stage(body, place);
                self.vars.pop();
                let rewritten = (new_source.is_some() || new_body.is_some()).then(|| Expr::As {
                    expr: new_source.map_or_else(|| source.clone(), Box::new),
                    var: var.clone(),
                    body: new_body.map_or_else(|| body.clone(), Box::new),
                });
                (rewritten, place)
            }
            Expr::Var(name) => {
                let bound = self.vars.iter().rev().find(|(var, _)| var == name);
                (None, bound.map_or(Place::Unknown, |&(_, place)| place))
            }
            Expr::Alternative(left, right)
            | Expr::And(left, right)
            | Expr::Or(left, right)
            | Expr::Arithmetic { left, right, .. }
            | Expr::Compare { left, right, .. } => {
                let (new_left, left_place) = self.stage(left, place);
                let (new_right, right_place) = self.stage(right, place);
                let place = match expr {
                    Expr::Alternative(..) => alternative_place(left, left_place, right_place),
                    // The left side's node carries the answer.
                    _ => left_place.computed(),
                };
                (with_sides(expr, new_left, new_right), place)
            }
            Expr::Array(inner) => {
                let inner = self.stage(inner, place).0;
                let rewritten = inner.map(|inner| Expr::Array(Box::new(inner)));
                (rewritten, place.computed())
            }
            Expr::Reduce {
                input,
                patterns,
                init,
                update,
            } => {
                // `with` writes its stages as the folds of an update, which resolves its own `del`s.
                self.unknown |= [input, init, update]
                    .into_iter()
                    .any(|part| holds_del_of_input(part));
                (None, self.reduce_place(patterns, init, update, place))
            }
            Expr::Literal(_)
            | Expr::Object(_)
            | Expr::StringInterpolation(_)
            | Expr::Loc { .. } => (None, Place::New),
            Expr::Identity
            | Expr::Assign { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
            | Expr::MetaAssign { .. } => (None, place),
            Expr::Update { filter, .. } => {
                // A `del` in the filter is resolved for the nested update's own target.
                if place != Place::Target && holds_del_of_input(filter) {
                    self.unknown = true;
                }
                (None, place)
            }
            Expr::Not | Expr::Format(_) | Expr::Slice { .. } | Expr::SliceExpr { .. } => {
                (None, place.computed())
            }
            Expr::Field(_) | Expr::Index { .. } | Expr::IndexExpr { .. } | Expr::Iterate => {
                (None, place.item())
            }
            Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys => match place {
                Place::Target | Place::New => (None, place),
                _ => (None, Place::Unknown),
            },
            Expr::Builtin(Builtin::Del(target)) => self.del(target, place),
            Expr::Builtin(builtin) => (None, builtin_place(expr, builtin, place)),
            other => {
                self.unknown |= holds_del_of_input(other);
                (None, Place::Unknown)
            }
        }
    }

    fn del(&mut self, target: &Expr, place: Place) -> (Option<Expr>, Place) {
        if matches!(place, Place::Target | Place::Below) {
            return (None, place);
        }
        if !yq_del_names_input(target) {
            self.unknown |= !matches!(place, Place::New | Place::Loose)
                || search_subexpr(target, &mut |e: &Expr| match e {
                    Expr::Builtin(Builtin::Select(_))
                    | Expr::RecursiveDescent
                    | Expr::RecursiveDescentWithKeys => Visit::Found,
                    _ => Visit::Descend,
                });
            return (None, place);
        }
        if yq_del_targets_beside_input(target).is_some() {
            self.unknown = true;
            return (None, Place::Unknown);
        }
        let stage = match place {
            // `5 | del(line)` answers the `5`, as nothing is deleted there.
            Place::New if !ends_in_identity(target) => Expr::Identity,
            Place::New => Expr::Builtin(Builtin::Select(Box::new(Expr::Literal(Literal::Bool(
                false,
            ))))),
            Place::Loose => Expr::Identity,
            _ => {
                self.unknown = true;
                return (None, Place::Unknown);
            }
        };
        (Some(stage), place)
    }

    /// yq changes the accumulator's node in place, so it stays where `init` is. `reduce STAGE as $_
    /// (.; .)` is how a discarded stage of a `with` is written, and answers its input.
    fn reduce_place(
        &mut self,
        patterns: &'e [Pattern],
        init: &'e Expr,
        update: &'e Expr,
        place: Place,
    ) -> Place {
        let answers_init =
            matches!(patterns, [Pattern::Var(_)]) && matches!(update, Expr::Identity);
        match self.stage(init, place).1 {
            Place::New => Place::New,
            init if answers_init => init,
            _ => Place::Unknown,
        }
    }
}

/// `expr`, an operator with two sides, with the sides that changed.
fn with_sides(expr: &Expr, new_left: Option<Expr>, new_right: Option<Expr>) -> Option<Expr> {
    if new_left.is_none() && new_right.is_none() {
        return None;
    }
    let mut changed = expr.clone();
    if let Expr::Alternative(left, right)
    | Expr::And(left, right)
    | Expr::Or(left, right)
    | Expr::Arithmetic { left, right, .. }
    | Expr::Compare { left, right, .. } = &mut changed
    {
        if let Some(new_left) = new_left {
            **left = new_left;
        }
        if let Some(new_right) = new_right {
            **right = new_right;
        }
    }
    Some(changed)
}

/// yq deletes a comma's answers from the last one back, and stops at a new node, so a last one that is
/// new keeps all the others. An item that may answer nothing leaves open which answer is the first or
/// the last.
fn comma_place(items: &[Expr], places: &[Place]) -> Place {
    let (Some(first), Some(last)) = (items.first(), items.last()) else {
        return Place::Unknown;
    };
    match places {
        all if all.iter().all(|place| *place == all[0]) && all[0] != Place::New => all[0],
        all if all
            .iter()
            .all(|place| matches!(place, Place::Target | Place::Below)) =>
        {
            Place::Target
        }
        [.., Place::New] if !may_answer_nothing(first) => Place::Loose,
        [.., Place::Target] if !may_answer_nothing(last) => Place::Target,
        _ => Place::Unknown,
    }
}

/// Whether `expr` holds a stage that may answer nothing.
fn may_answer_nothing(expr: &Expr) -> bool {
    search_subexpr(expr, &mut |e: &Expr| match e {
        Expr::Builtin(
            Builtin::Select(_) | Builtin::Parent | Builtin::ParentN(_) | Builtin::Match(_),
        )
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        | Expr::Optional(_) => Visit::Found,
        Expr::Array(_) | Expr::Object(_) => Visit::Skip,
        _ => Visit::Descend,
    })
}

/// Whether a `del(target)` that names its input does so last by `.`, not by a reader of its metadata.
fn ends_in_identity(target: &Expr) -> bool {
    match unwrap_paren(target) {
        Expr::Optional(inner) => ends_in_identity(inner),
        Expr::Comma(branches) => branches.last().is_some_and(ends_in_identity),
        Expr::Pipe(stages) => stages.iter().all(ends_in_identity),
        other => matches!(other, Expr::Identity),
    }
}

/// The side of `left // right` that is taken, where the program says which.
fn alternative_place(left: &Expr, left_place: Place, right_place: Place) -> Place {
    match unwrap_paren(left) {
        Expr::Literal(Literal::Null | Literal::Bool(false)) => right_place,
        Expr::Literal(_) | Expr::Object(_) | Expr::StringInterpolation(_) => Place::New,
        _ if left_place == right_place => left_place.computed(),
        _ => Place::Unknown,
    }
}

/// The place of what `builtin` (the call `stage`) answers.
fn builtin_place(stage: &Expr, builtin: &Builtin, place: Place) -> Place {
    match builtin {
        // Written values, and the collections yq builds anew.
        Builtin::EnvVar(_)
        | Builtin::EnvObject(_)
        | Builtin::StrEnv(_)
        | Builtin::Now
        | Builtin::Load(..)
        | Builtin::Map(_)
        | Builtin::Filter(_)
        | Builtin::WithEntries(_)
        | Builtin::Keys
        | Builtin::KeysUnsorted
        | Builtin::ArrayToMap => Place::New,
        // One of the input's own items.
        Builtin::Min | Builtin::Max if place != Place::Unknown => Place::Loose,
        Builtin::Parent | Builtin::ParentN(_) => Place::Unknown,
        // It may drop the answer that protects the others of a comma.
        Builtin::Select(_) if place == Place::Loose => Place::Unknown,
        Builtin::Select(_)
        | Builtin::MapValues(_)
        | Builtin::SortKeys(_)
        | Builtin::SetPath(..)
        | Builtin::DelPaths(_) => place,
        Builtin::Type
        | Builtin::Length
        | Builtin::Has(_)
        | Builtin::Contains(_)
        | Builtin::Any
        | Builtin::All
        | Builtin::AnyC(..)
        | Builtin::AllC(..)
        | Builtin::Upcase
        | Builtin::Downcase
        | Builtin::Trim
        | Builtin::Split(_)
        | Builtin::Join(_)
        | Builtin::Test(_)
        | Builtin::Match(_)
        | Builtin::Capture(_)
        | Builtin::Sub(..)
        | Builtin::Reverse
        | Builtin::Shuffle
        | Builtin::Sort
        | Builtin::SortBy(_)
        | Builtin::GroupBy(_)
        | Builtin::Unique
        | Builtin::UniqueBy(_)
        | Builtin::Flatten
        | Builtin::FlattenDepth(_)
        | Builtin::ToEntries
        | Builtin::FromEntries
        | Builtin::Pick(_)
        | Builtin::Omit(_)
        | Builtin::ToString
        | Builtin::ToNumber
        | Builtin::ToJson
        | Builtin::FromJson
        | Builtin::FromYaml
        | Builtin::TextCodec(TextCodec::ToXml(_))
        | Builtin::PathNoArg => place.computed(),
        _ if is_yq_slot_reader(stage) => place.computed(),
        // Whatever is computed from a new node is new.
        _ if place == Place::New => Place::New,
        _ => Place::Unknown,
    }
}

/// Whether `expr` holds a `del` of its own input.
fn holds_del_of_input(expr: &Expr) -> bool {
    search_subexpr(expr, &mut |e: &Expr| match e {
        Expr::Builtin(Builtin::Del(target)) if yq_del_names_input(target) => Visit::Found,
        _ => Visit::Descend,
    })
}

/// Whether `stage` answers the node it is given, written or not, so a stage after it still runs on
/// that node.
fn keeps_root(stage: &Expr) -> bool {
    matches!(
        unwrap_paren(stage),
        Expr::Identity
            | Expr::Assign { .. }
            | Expr::Update { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
            | Expr::Builtin(Builtin::Select(_) | Builtin::Del(_) | Builtin::SortKeys(_))
    )
}

/// The stages of `expr` without parentheses and without `.`.
fn flat_stages<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match unwrap_paren(expr) {
        Expr::Pipe(stages) => {
            for stage in stages.iter() {
                flat_stages(stage, out);
            }
        }
        Expr::Identity => {}
        other => out.push(other),
    }
}

/// `program` with the targets that end a `del` of the document written as `null` (#9968).
///
/// yq deletes a group's targets from the last one back and ends at one with no parent: a slice of the
/// root, or a variable bound to it (`. as $v`), which is a copy. Where a target is chosen by its
/// `key`, evaluation resolves the group by path, which takes such a variable for the root itself
/// (`. as $v | del((.a | select(key == "a")), $v)` deleted the document) and such a slice for one that
/// ends nothing. A `null` has no parent either, and ends the group on every route.
///
/// Only in stages that run on the root of a document: a `|=` body's `.` has a parent, and
/// `$v | del($v)` names its own input. `None` if nothing changed.
#[doc(hidden)]
#[cold]
#[inline(never)]
pub fn yq_end_dels_at_root(program: &Expr) -> Option<Expr> {
    end_dels(program, &mut Vec::new())
}

/// [`yq_end_dels_at_root`] of `expr`, with the variables in scope and whether each is a copy of the
/// root as it is now.
fn end_dels<'e>(expr: &'e Expr, vars: &mut Vec<(&'e str, bool)>) -> Option<Expr> {
    match expr {
        Expr::Paren(inner) => end_dels(inner, vars).map(|inner| Expr::Paren(Box::new(inner))),
        Expr::As {
            expr: source,
            var,
            body,
        } => {
            vars.push((var.as_str(), matches!(unwrap_paren(source), Expr::Identity)));
            let body = end_dels(body, vars);
            vars.pop();
            body.map(|body| Expr::As {
                expr: source.clone(),
                var: var.clone(),
                body: Box::new(body),
            })
        }
        Expr::Pipe(stages) => {
            let mut changed: Option<Vec<Expr>> = None;
            for (i, stage) in stages.iter().enumerate() {
                if let Some(stage) = end_dels(stage, vars) {
                    changed.get_or_insert_with(|| stages.to_vec())[i] = stage;
                }
                if !keeps_root(stage) {
                    break;
                }
                // A variable bound before a write is refused in such a group after it.
                if !matches!(
                    unwrap_paren(stage),
                    Expr::Identity | Expr::Builtin(Builtin::Select(_))
                ) {
                    for (_, is_root) in vars.iter_mut() {
                        *is_root = false;
                    }
                }
            }
            changed.map(Expr::pipe)
        }
        Expr::Builtin(Builtin::Del(target)) => {
            end_group(target, vars).map(|target| Expr::Builtin(Builtin::Del(Box::new(target))))
        }
        _ => None,
    }
}

/// The group `target` with its parentless targets as `null`, where one of the others is chosen by its
/// `key` and the last parentless one is a variable, or a slice after such a target: a slice before
/// them all already ends the group.
fn end_group(target: &Expr, vars: &[(&str, bool)]) -> Option<Expr> {
    let Expr::Comma(items) = unwrap_paren(target) else {
        return None;
    };
    let (mut keyed, mut sliced, mut slices_fit) = (false, false, true);
    // Whether the last parentless target is a variable, and whether a `key` was read before it.
    let mut last = None;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let mut stages = Vec::new();
        flat_stages(item, &mut stages);
        let is_copy = matches!(stages.as_slice(), [Expr::Var(name)]
            if vars.iter().rev().find(|(var, _)| var == name).is_some_and(|&(_, is_root)| is_root));
        let is_slice = is_slice_run(&stages);
        if is_copy || is_slice {
            sliced |= is_slice;
            last = Some((is_copy, keyed));
            out.push(Expr::Literal(Literal::Null));
            continue;
        }
        let (by_key, beside_slice) = group_target(&stages)?;
        keyed |= by_key;
        slices_fit &= beside_slice;
        out.push(item.clone());
    }
    let (is_copy, keyed_before) = last?;
    let ends = if is_copy { keyed } else { keyed_before };
    (ends && (slices_fit || !sliced)).then_some(Expr::Comma(out))
}

/// Whether `stages` slice the root and do nothing else (`.[2:3]`, `.[2:3][0:1]`).
fn is_slice_run(stages: &[&Expr]) -> bool {
    !stages.is_empty()
        && stages.iter().all(|stage| {
            matches!(
                stage,
                Expr::Slice {
                    start_key: None,
                    end_key: None,
                    ..
                }
            )
        })
}

/// Whether a target of a group is chosen by its `key`, and whether it may stand beside a slice: not
/// where it steps by an index, which can pad an array, or iterates below the root (`.x[]`, refused on
/// a scalar), as only the group as written does both right.
///
/// `None` unless the target goes down by keys, then at most one index or `.[]`, and then only chooses
/// with [`compares_key`] conditions.
fn group_target(stages: &[&Expr]) -> Option<(bool, bool)> {
    let (mut by_key, mut beside_slice) = (false, true);
    // Whether a step down may follow, and whether there was one.
    let (mut open, mut stepped) = (true, false);
    for stage in stages {
        match stage {
            // `.0` indexes an array, and a wildcard names several keys.
            Expr::Field(name)
                if open && name.parse::<i64>().is_err() && !name.contains(['*', '?']) => {}
            Expr::Iterate if open => (open, beside_slice) = (false, !stepped),
            Expr::Index { key: None, .. } if open => (open, beside_slice) = (false, false),
            Expr::Builtin(Builtin::Select(cond)) if stepped => {
                by_key |= compares_key(cond)?;
                open = false;
            }
            _ => return None,
        }
        stepped = true;
    }
    stepped.then_some((by_key, beside_slice))
}

/// Whether a condition made of `==` and `!=` between `key`, `.` and literals reads the `key`. `None`
/// for any other condition, which may raise or create.
fn compares_key(cond: &Expr) -> Option<bool> {
    let operand = |side: &Expr| match unwrap_paren(side) {
        Expr::Builtin(Builtin::Key) => Some(true),
        Expr::Identity | Expr::Literal(_) => Some(false),
        _ => None,
    };
    match unwrap_paren(cond) {
        Expr::And(left, right) | Expr::Or(left, right) => {
            Some(compares_key(left)? | compares_key(right)?)
        }
        Expr::Compare {
            op: CompareOp::Eq | CompareOp::Ne,
            left,
            right,
        } => Some(operand(left)? | operand(right)?),
        _ => None,
    }
}
