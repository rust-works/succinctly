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
use super::expr::{Builtin, Expr, Literal, Pattern, TextCodec};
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
