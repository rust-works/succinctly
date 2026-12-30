//! A write inside the right side of a yq write stays in the document (#9407).
//!
//! yq evaluates the right side of `=` and `op=` over the document's own nodes, so
//! `.n = (.s[0] = 9 | .s[0])` changes `.s[0]` as well as `.n`. Here a right side answers a value and
//! what it wrote is dropped. [`split`] runs such a write as two: `.s[0] = 9 | .n = .s[0]`.
//!
//! That is the same filter only where the writes leave the target as yq found it, since yq resolves
//! the target first; [`split`] answers `None` everywhere else, and `limitations.md` lists those cases.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use super::alias_identity::{is_static_nav_stage, touches_shared_node};
use super::{
    any_subexpr, array_slot, contains_assign, flatten_components, flatten_stages, path_below,
    push_path_components, reads_no_input, unwrap_paren, unwrap_path_component, vec_with_capacity,
    without_missing_keys, written_path, yq_assign_rhs_unused, Builtin, EvalSemantics, Expr,
    OwnedValue,
};
use crate::jq::expr::MetaSlot;

/// Whether `stage` is an `explode(...)` write (#9438).
pub(super) fn is_explode(stage: &Expr) -> bool {
    matches!(
        unwrap_paren(stage),
        Expr::MetaAssign {
            slot: MetaSlot::Explode,
            ..
        }
    )
}

/// The path a write or `explode(P)` targets, for [`Place::new`] (#9438).
/// `explode(P)` is parsed as `(P | ..)` (or `..` for `explode(.)`); its target path is `P` (or `.`).
pub(super) fn write_target_path(stage: &Expr) -> Option<Expr> {
    if let Expr::MetaAssign {
        target,
        slot: MetaSlot::Explode,
        ..
    } = unwrap_paren(stage)
    {
        let mut stages = Vec::new();
        flatten_stages(target, &mut stages);
        return matches!(stages.last(), Some(Expr::RecursiveDescent)).then(|| {
            stages.pop();
            flatten_components(stages.into_iter().cloned().collect())
        });
    }
    written_path(stage).cloned()
}

/// One step of a path, as the document resolves it.
#[derive(PartialEq)]
enum Step {
    Key(String),
    At(usize),
    Each,
}

pub(super) struct Place {
    path: Expr,
    steps: Vec<Step>,
}

impl Place {
    pub(super) fn new(path: Expr, doc: &OwnedValue) -> Option<Self> {
        let mut components = Vec::new();
        push_path_components(&mut components, &path);
        let mut node = Some(doc);
        let mut steps = vec_with_capacity(components.len());
        for component in &components {
            let (step, next) = match (unwrap_path_component(component), node) {
                ((Expr::Field(name), false), Some(OwnedValue::Object(map))) => {
                    (Step::Key(name.clone()), map.get(name.as_str()))
                }
                // Nothing is there yet, or the walk is past a `[]`.
                ((Expr::Field(name), false), None) => (Step::Key(name.clone()), None),
                ((Expr::Index { idx, key: None }, false), Some(OwnedValue::Array(items))) => {
                    let at = match array_slot(items.len(), *idx) {
                        Some(at) => at,
                        None => usize::try_from(*idx).ok()?,
                    };
                    (Step::At(at), items.get(at))
                }
                ((Expr::Index { idx, key: None }, false), None) => {
                    (Step::At(usize::try_from(*idx).ok()?), None)
                }
                ((Expr::Iterate, false), _) => (Step::Each, None),
                _ => return None,
            };
            steps.push(step);
            node = next;
        }
        Some(Self { path, steps })
    }

    /// Whether a write here changes a node of `doc`, or pads a list, and creates no key.
    pub(super) fn lands(&self, doc: &OwnedValue) -> bool {
        self.lands_inner(doc, true)
    }

    /// Whether every branch of `self` hits an existing node of `doc` without creating keys or
    /// padding a list.
    pub(super) fn exists(&self, doc: &OwnedValue) -> bool {
        self.lands_inner(doc, false)
    }

    fn lands_inner(&self, doc: &OwnedValue, allow_pad: bool) -> bool {
        fn walk(node: &OwnedValue, steps: &[Step], allow_pad: bool) -> bool {
            let Some((step, rest)) = steps.split_first() else {
                return true;
            };
            match (step, node) {
                (Step::Key(name), OwnedValue::Object(map)) => map
                    .get(name.as_str())
                    .is_some_and(|node| walk(node, rest, allow_pad)),
                (Step::At(at), OwnedValue::Array(items)) => match items.get(*at) {
                    Some(node) => walk(node, rest, allow_pad),
                    None => allow_pad && rest.is_empty(),
                },
                (Step::Each, OwnedValue::Array(items)) => {
                    items.iter().all(|n| walk(n, rest, allow_pad))
                }
                (Step::Each, OwnedValue::Object(map)) => {
                    map.values().all(|n| walk(n, rest, allow_pad))
                }
                _ => false,
            }
        }
        walk(doc, &self.steps, allow_pad)
    }

    /// Whether this is one node of `doc` that is a scalar, or with `or_pads` the place of a new list
    /// item.
    pub(super) fn is_scalar(&self, doc: &OwnedValue, or_pads: bool) -> bool {
        let mut node = doc;
        for (depth, step) in self.steps.iter().enumerate() {
            let next = match (step, node) {
                (Step::Key(name), OwnedValue::Object(map)) => map.get(name.as_str()),
                (Step::At(at), OwnedValue::Array(items)) => {
                    if *at >= items.len() {
                        return or_pads && depth + 1 == self.steps.len();
                    }
                    items.get(*at)
                }
                _ => None,
            };
            let Some(next) = next else {
                return false;
            };
            node = next;
        }
        !matches!(node, OwnedValue::Array(_) | OwnedValue::Object(_))
    }

    /// Whether a write here pads a list first.
    pub(super) fn pads(&self, doc: &OwnedValue) -> bool {
        let mut node = Some(doc);
        for step in &self.steps {
            node = match (step, node) {
                (Step::Key(name), Some(OwnedValue::Object(map))) => map.get(name.as_str()),
                (Step::At(at), Some(OwnedValue::Array(items))) if *at >= items.len() => {
                    return true
                }
                (Step::At(at), Some(OwnedValue::Array(items))) => items.get(*at),
                (Step::Each, _) => return true,
                _ => None,
            };
        }
        false
    }

    /// Whether `stage` removes an item from a sequence rather than a mapping key.
    pub(super) fn removes_list_item(&self, stage: &Expr) -> bool {
        matches!(stage, Expr::Builtin(Builtin::Del(_)))
            && !matches!(self.steps.last(), Some(Step::Key(_)))
    }

    /// Whether `self` and `other` both touch a shared node (anchor, alias, or merge).
    pub(super) fn shares_node_with(&self, other: &Self, doc: &OwnedValue) -> bool {
        touches_shared_node(&self.path, doc) && touches_shared_node(&other.path, doc)
    }

    /// Whether this is, or is below, a mapping key that the write `stage` at `other` removes.
    pub(super) fn is_under_removed_key(&self, stage: &Expr, other: &Self) -> bool {
        matches!(stage, Expr::Builtin(Builtin::Del(_)))
            && matches!(other.steps.last(), Some(Step::Key(_)))
            && self.steps.len() >= other.steps.len()
            && self.overlaps(other)
    }

    /// Whether one of the two places may be the other, or hold it.
    pub(super) fn overlaps(&self, other: &Self) -> bool {
        meet(&self.steps, &other.steps)
    }

    /// Whether `self`'s parent container may hold or overlap `other` (e.g. `.s[3]` vs `.s[-1]`).
    pub(super) fn same_container(&self, other: &Self) -> bool {
        let parent = self.steps.split_last().map_or(&self.steps[..], |(_, p)| p);
        meet(parent, &other.steps)
    }
}

fn meet(a: &[Step], b: &[Step]) -> bool {
    a.iter()
        .zip(b)
        .all(|(a, b)| a == b || matches!((a, b), (Step::Each, _) | (_, Step::Each)))
}

/// Whether the node at `other`, found before the write `stage` ran at `at`, is still the one that
/// its path names.
pub(super) fn keeps(stage: &Expr, at: &Place, other: &Place, doc: &OwnedValue) -> bool {
    if at.shares_node_with(other, doc) {
        return false;
    }
    if is_explode(stage) {
        return true;
    }
    let (written, steps) = (&at.steps, &other.steps);
    if !matches!(stage, Expr::Builtin(Builtin::Del(_))) {
        return written.len() >= steps.len() || !meet(written, steps);
    }
    let Some((gone, list)) = written.split_last() else {
        return false;
    };
    steps.len() < written.len()
        || !meet(list, steps)
        || match (gone, &steps[list.len()]) {
            // A removal also moves the later items of its list.
            (Step::At(gone), Step::At(at)) => at < gone,
            (gone, step) => !meet(core::slice::from_ref(gone), core::slice::from_ref(step)),
        }
}

/// Whether the write `stage` takes an item out of a list that has a shared node in it.
pub(super) fn shifts_a_shared_node(stage: &Expr, at: &Place, doc: &OwnedValue) -> bool {
    if !at.removes_list_item(stage) {
        return false;
    }
    let mut list = Vec::new();
    push_path_components(&mut list, &at.path);
    list.pop();
    touches_shared_node(&flatten_components(list), doc)
}

/// Whether the write `stage` gives the same document when it runs again.
fn repeats(stage: &Expr, at: &Place) -> bool {
    match stage {
        Expr::Assign { value, .. } => reads_no_input(value),
        Expr::Builtin(Builtin::Del(_)) => matches!(at.steps.last(), Some(Step::Key(_))),
        _ => is_explode(stage),
    }
}

/// The two writes that the yq write `write` over `doc` is: those its right side makes, and itself with
/// the rest of that right side.
pub(super) fn split<S: EvalSemantics>(write: &Expr, doc: &OwnedValue) -> Option<[Expr; 2]> {
    let (Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. }) = write else {
        return None;
    };
    let (nav, writes, rest) = leading_writes(value, is_static_nav_stage)?;
    let target = Place::new((**path).clone(), doc)?;
    let nav = Expr::Pipe(nav.into_iter().cloned().collect());
    let from_the_end = |e: &Expr| matches!(e, Expr::Index { idx, .. } if *idx < 0);
    if any_subexpr(value, &mut |e| from_the_end(e)) && target.pads(doc) {
        return None;
    }
    let many = target.steps.contains(&Step::Each);
    let operator = matches!(write, Expr::CompoundAssign { .. });
    let mut places: Vec<(&Expr, Place)> = vec_with_capacity(writes.len());
    for stage in writes {
        let at = Place::new(path_below(&nav, &write_target_path(stage)?), doc)?;
        if !at.lands(doc)
            || !keeps(stage, &at, &target, doc)
            || (operator && !is_explode(stage) && at.overlaps(&target))
            || (many && !repeats(stage, &at))
            || shifts_a_shared_node(stage, &at, doc)
            || ((many || any_subexpr(path, &mut |e| from_the_end(e))) && at.pads(doc))
            || places
                .iter()
                .any(|(stage, earlier)| !keeps(stage, earlier, &at, doc))
        {
            return None;
        }
        places.push((stage, at));
    }
    if yq_assign_rhs_unused::<S>(path, doc) {
        return None;
    }
    let writes = flatten_components(
        places
            .into_iter()
            .map(|(stage, _)| without_missing_keys(stage))
            .collect(),
    );
    let at_root = matches!(&nav, Expr::Pipe(stages) if stages.is_empty());
    let first = if at_root {
        writes
    } else {
        Expr::Update {
            path: Box::new(nav.clone()),
            filter: Box::new(writes),
        }
    };
    let mut stages = match nav {
        Expr::Pipe(stages) => stages.to_vec(),
        _ => Vec::new(),
    };
    stages.extend(rest.into_iter().cloned());
    let rest = if stages.is_empty() {
        Expr::Identity
    } else {
        Expr::Pipe(stages.into())
    };
    let mut last = write.clone();
    if let Expr::Assign { value, .. } | Expr::CompoundAssign { value, .. } = &mut last {
        **value = rest;
    }
    Some([first, last])
}

/// Whether the right side `value` writes before it answers, without asking where.
pub(super) fn may_split(value: &Expr) -> bool {
    leading_writes(value, is_static_nav_stage).is_some()
}

/// The stages that `value` walks before its first write, each one a `step`, those writes, and the
/// stages after them. `None` for a value that does not write first.
#[allow(clippy::type_complexity)]
pub(super) fn leading_writes(
    value: &Expr,
    step: fn(&Expr) -> bool,
) -> Option<(Vec<&Expr>, Vec<&Expr>, Vec<&Expr>)> {
    if !matches!(value, Expr::Paren(_) | Expr::Pipe(_)) && write_target_path(value).is_none() {
        return None;
    }
    let mut nav = Vec::new();
    flatten_stages(value, &mut nav);
    let walked = nav.iter().take_while(|stage| step(stage)).count();
    let mut writes = nav.split_off(walked);
    let written = writes
        .iter()
        .take_while(|stage| is_plain_write(stage))
        .count();
    let rest = writes.split_off(written);
    (!writes.is_empty()).then_some((nav, writes, rest))
}

/// Whether `stage` is a write whose own operands write nothing.
fn is_plain_write(stage: &Expr) -> bool {
    match stage {
        Expr::Assign { value, .. } | Expr::CompoundAssign { value, .. } => {
            !contains_assign(value) && !any_subexpr(value, &mut |e| write_target_path(e).is_some())
        }
        Expr::Update { .. } | Expr::Builtin(Builtin::Del(_)) => true,
        _ => is_explode(stage),
    }
}
