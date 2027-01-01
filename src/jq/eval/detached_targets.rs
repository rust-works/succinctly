//! yq's assignment targets are nodes, resolved before any of them is written (#8142).
//!
//! yq's `=`, `|=` and `op=` collect every target node of their left side first and then update
//! each node in place (`CandidateNode.UpdateFrom`, yq v4.53.3). An update replaces the node's
//! children with copies of the new value's, so a node that stood *under* an updated one is no
//! longer in the document: a later write to it lands in the old, detached subtree and is lost.
//! `(.m, .m[1]) = .o` over `m: [p, q]` / `o: {"1": 5}` writes `m: {"1": 5}`; writing the paths in
//! turn instead resolved `.m[1]` against the new mapping and wrote `m: {"1": {"1": 5}}`.
//!
//! succinctly writes by path, so this module tells a write loop which of its paths stand under
//! a path written before them, and keeps the detached copy such a write goes to: the replaced
//! node's value just before the earlier write. The write still runs there, since yq runs it on the
//! detached node (`(.d, .d.b.x) += {"c": 1}` raises for the integer `x`), but nothing it writes
//! reaches the result.
//!
//! Here `=` and `op=` (`always_detaches`) detach what is under an earlier write even when the new
//! value equals the old, matching yq; `//=` leaves a truthy target intact and detaches only when
//! the value changes. Only the `=` and `op=`/`//=` write loops take this route, and only for the
//! nestings [`nests_safely`] accepts (one level, plain fields and non-negative indexes the input
//! resolves, the outer path present in the input, each target named once); the caller adds the
//! conditions on the path expression (`yq_detach_safe`). Every other set of paths
//! keeps the write loop as it was. A `|=` has its own route ([`super::nested_update`]).
//!
//! A `=` whose right side answers the same whatever its targets become needs no copy at all: a
//! write to a detached node can neither raise nor be seen, so [`drop_lost`] takes such targets off
//! the list, through any nesting and any path expression (#10068).

use alloc::borrow::Cow;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

use super::{Expr, OwnedValue};

/// One static step of a target path, spelled as the document resolves it: a member key, or an
/// array position counted from the front.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Step<'p> {
    Key(Cow<'p, str>),
    At(usize),
    /// An index the document does not resolve (past the end, or on a scalar or `null`): kept as
    /// written, so it only ever matches the same spelling.
    Raw(i64),
}

/// A target path's leading static steps, and whether they are the whole path.
struct Spelled<'p> {
    steps: Vec<Step<'p>>,
    complete: bool,
    /// The whole path is fields and indexes that are not negative and that the document resolves.
    plain: bool,
}

/// The static steps `path` begins with, resolved against `doc` as far as it reaches. Mirrors
/// `push_path_components` for the shapes a resolved target takes (a pipe of fields and indexes,
/// each possibly under `?` or parentheses); anything else ends the static part.
fn spell<'p>(path: &'p Expr, doc: &OwnedValue) -> Spelled<'p> {
    fn walk<'p>(expr: &'p Expr, out: &mut Vec<&'p Expr>) -> bool {
        match expr {
            Expr::Identity => true,
            Expr::Pipe(stages) => stages.iter().all(|stage| walk(stage, out)),
            Expr::Paren(inner) => walk(inner, out),
            Expr::Optional(inner) => match super::unwrap_path_component(inner).0 {
                step @ (Expr::Field(_) | Expr::Index { key: None, .. }) => {
                    out.push(step);
                    true
                }
                _ => false,
            },
            Expr::Field(_) | Expr::Index { key: None, .. } => {
                out.push(expr);
                true
            }
            _ => false,
        }
    }
    let mut raw = Vec::new();
    let complete = walk(path, &mut raw);
    let mut plain = complete;
    let mut at = Some(doc);
    let steps = raw
        .into_iter()
        .map(|step| {
            let (step, next) = match (step, at) {
                (Expr::Field(name), Some(OwnedValue::Object(map))) => (
                    Step::Key(Cow::Borrowed(name.as_str())),
                    map.get(name.as_str()),
                ),
                (Expr::Field(name), _) => (Step::Key(Cow::Borrowed(name.as_str())), None),
                // #4079: an index on a mapping is the member named by its text.
                (Expr::Index { idx, .. }, Some(OwnedValue::Object(map))) => {
                    let name = idx.to_string();
                    let next = map.get(name.as_str());
                    (Step::Key(Cow::Owned(name)), next)
                }
                (Expr::Index { idx, .. }, Some(OwnedValue::Array(items))) if *idx >= 0 => {
                    match super::resolve_read_index(&OwnedValue::Int(*idx), items.len()) {
                        Some(slot) => (Step::At(slot), items.get(slot)),
                        None => (Step::Raw(*idx), None),
                    }
                }
                (Expr::Index { idx, .. }, _) => (Step::Raw(*idx), None),
                _ => unreachable!("`walk` keeps only fields and indexes"), // patchcov: coverage tolerate-line reason="unreachable: walk pushes only Field and Index steps"
            };
            plain &= !matches!(step, Step::Raw(_));
            at = next;
            step
        })
        .collect();
    Spelled {
        steps,
        complete,
        plain,
    }
}

/// The value `steps` names in `doc`, when it names one.
fn value_at<'d>(doc: &'d OwnedValue, steps: &[Step<'_>]) -> Option<&'d OwnedValue> {
    steps.iter().try_fold(doc, |at, step| match (step, at) {
        (Step::Key(name), OwnedValue::Object(map)) => map.get(name.as_ref()),
        (Step::At(slot), OwnedValue::Array(items)) => items.get(*slot),
        _ => None,
    })
}

/// How many navigation components `path` spells (a pipe's stages summed, parentheses and `?`
/// looked through), counted without allocating. Two paths of the same count cannot stand one
/// under the other: a path under a wholly static one spells all of its steps and more.
fn component_count(path: &Expr) -> usize {
    match path {
        Expr::Identity => 0,
        Expr::Pipe(stages) => stages.iter().map(component_count).sum(),
        Expr::Paren(inner) | Expr::Optional(inner) => component_count(inner),
        _ => 1,
    }
}

/// Which write of a loop over `paths` lands in a detached copy, and that copy (#8142).
pub(super) struct DetachedTargets<'p> {
    paths: &'p [Expr],
    /// Per path: its static steps, spelled against the document the targets were resolved in.
    spelled: Vec<Spelled<'p>>,
    /// Per path: its identity when it is wholly static (the first path spelled the same way).
    key: Vec<Option<usize>>,
    /// Per path: the static paths written before it that stand over it, outermost first.
    under: Vec<Vec<usize>>,
    /// Per identity: whether a later path stands under it, so writing it needs a snapshot.
    over: Vec<bool>,
    /// Per identity: the index of the first write that changed its value.
    changed_at: Vec<Option<usize>>,
    /// Per identity: its value just before that write, the detached node what stood under it
    /// now lives in.
    detached: Vec<Option<OwnedValue>>,
}

/// Every path of `paths` spelled over `doc`, or `None` without spelling anything when no path
/// can stand under another: one path, or paths that are all as long as each other.
fn spell_all<'p>(paths: &'p [Expr], doc: &OwnedValue) -> Option<Vec<Spelled<'p>>> {
    if !may_nest(paths) {
        return None;
    }
    Some(paths.iter().map(|path| spell(path, doc)).collect())
}

/// For writes over `spelled` in order (`backwards`: last to first; indexes are always counted
/// from the front): each path's identity when it is wholly static (the first path written that is
/// spelled the same way), and the static paths written before it that stand over it, outermost
/// first.
fn relation(spelled: &[Spelled<'_>], backwards: bool) -> (Vec<Option<usize>>, Vec<Vec<usize>>) {
    let n = spelled.len();
    let at = |pos: usize| if backwards { n - 1 - pos } else { pos };
    let mut first: BTreeMap<&[Step<'_>], usize> = BTreeMap::new();
    let mut key = vec![None; n];
    for pos in 0..n {
        let i = at(pos);
        let s = &spelled[i];
        if s.complete {
            key[i] = Some(*first.entry(s.steps.as_slice()).or_insert(i));
        }
    }
    let mut under = vec![Vec::new(); n];
    for pos in 0..n {
        let i = at(pos);
        let s = &spelled[i];
        // Every proper prefix of the static steps, and the steps themselves when more follows.
        for len in 0..s.steps.len() + usize::from(!s.complete) {
            if let Some(&j) = first.get(&s.steps[..len]) {
                // `j` is the identity's first write; it is before `i` when its position is.
                let j_pos = if backwards { n - 1 - j } else { j };
                if j_pos < pos {
                    under[i].push(j);
                }
            }
        }
    }
    (key, under)
}

/// Whether some path of `spelled` stands under another, in either order, and every such nesting is
/// one this module is sure to answer as yq does (#8142's second review narrowed it to these): both
/// paths are plain fields and indexes ([`Spelled::plain`]: no negative index, none the document
/// does not resolve), the outer one names a value `doc` holds, no path stands under two different
/// paths, none both stands under one and has one under it, and no path is spelled twice. Any
/// other set keeps the write loop as it was.
fn nests_safely(spelled: &[Spelled<'_>], doc: &OwnedValue) -> bool {
    let mut nested = false;
    // Per path: the steps of the one path it stands under.
    let mut over_of: Vec<Option<&[Step<'_>]>> = vec![None; spelled.len()];
    for backwards in [false, true] {
        let (_, under) = relation(spelled, backwards);
        for (i, over_me) in under.iter().enumerate() {
            for &j in over_me {
                nested = true;
                let (inner, outer) = (&spelled[i], &spelled[j]);
                if !inner.plain || !outer.plain || value_at(doc, &outer.steps).is_none() {
                    return false;
                }
                match over_of[i] {
                    Some(seen) if seen != outer.steps.as_slice() => return false,
                    _ => over_of[i] = Some(outer.steps.as_slice()),
                }
            }
        }
    }
    // No target spelled twice: one named again after the one it stands under would be dropped,
    // while the one between holds the right side as first read, where yq reads it once per target.
    let mut seen = BTreeSet::new();
    let distinct = spelled
        .iter()
        .all(|s| !s.complete || seen.insert(s.steps.as_slice()));
    // One level only: a path that stands under another has nothing under it.
    nested
        && distinct
        && spelled.iter().enumerate().all(|(i, s)| {
            over_of[i].is_none()
                || !over_of
                    .iter()
                    .flatten()
                    .any(|outer| *outer == s.steps.as_slice())
        })
}

impl<'p> DetachedTargets<'p> {
    /// The plan for writing `paths` in order over `doc` (the input, before any target was
    /// created), or `None` when no path stands under another or the nesting is not one
    /// [`nests_safely`] accepts, which leaves the loop as it was.
    pub(super) fn new(paths: &'p [Expr], doc: &OwnedValue) -> Option<Self> {
        let spelled = spell_all(paths, doc)?;
        if !nests_safely(&spelled, doc) {
            return None;
        }
        let (key, under) = relation(&spelled, false);
        let mut over = vec![false; paths.len()];
        for over_me in &under {
            for &j in over_me {
                over[j] = true;
            }
        }
        Some(DetachedTargets {
            paths,
            spelled,
            key,
            under,
            over,
            changed_at: vec![None; paths.len()],
            detached: vec![None; paths.len()],
        })
    }

    /// Forget what an earlier pass wrote: each right-side output writes a fresh document.
    pub(super) fn reset(&mut self) {
        self.changed_at.iter_mut().for_each(|c| *c = None);
        self.detached.iter_mut().for_each(|d| *d = None);
    }

    /// Where path `i`'s write goes when a write before it replaced the value of a node above it
    /// (the first such write, which is the one that took it out of the document): that node's
    /// old value, and the rest of the path below it. `None`: it writes the document.
    pub(super) fn detached_copy(&mut self, i: usize) -> Option<(&mut OwnedValue, Expr)> {
        let j = self.under[i]
            .iter()
            .filter_map(|&j| self.changed_at[j].map(|at| (at, j)))
            .min()?
            .1;
        let depth = self.spelled[j].steps.len();
        let mut components = Vec::new();
        super::push_path_components(&mut components, &self.paths[i]);
        // The steps over the node are the path's own leading fields and indexes.
        if components.len() <= depth
            || !components[..depth].iter().all(|c| {
                matches!(
                    super::unwrap_path_component(c).0,
                    Expr::Field(_) | Expr::Index { .. }
                )
            })
        {
            return None; // patchcov: coverage tolerate-line reason="unreachable for the resolved paths a write loop holds: spell walks the same leading fields and indexes push_path_components flattens"
        }
        let rest = super::flatten_components(components.split_off(depth));
        Some((self.detached[j].as_mut()?, rest))
    }

    /// Path `i`'s value as it stands before the path writes it, kept only when a later path
    /// stands under `i` and nothing has replaced `i`'s value yet. A refcounted copy of that one
    /// value, not of the document.
    pub(super) fn before_write(&self, i: usize, doc: &OwnedValue) -> Option<OwnedValue> {
        let key = self.key[i]?;
        if !self.over[key] || self.changed_at[key].is_some() {
            return None;
        }
        value_at(doc, &self.spelled[i].steps).cloned()
    }

    /// Record path `i`'s write into `doc`, given [`before_write`](Self::before_write)'s copy: a
    /// replacing write (`always_detaches`: `=`/`op=`) or a changed value (`//=`) detaches what
    /// stood under it.
    pub(super) fn after_write(
        &mut self,
        i: usize,
        before: Option<OwnedValue>,
        doc: &OwnedValue,
        always_detaches: bool,
    ) {
        let (Some(before), Some(key)) = (before, self.key[i]) else {
            return;
        };
        if always_detaches || value_at(doc, &self.spelled[i].steps) != Some(&before) {
            self.changed_at[key] = Some(i);
            self.detached[key] = Some(before);
        }
    }
}

/// Whether `paths` may stand one under another at all: more than one path, not all spelling the
/// same number of components. Counted without allocating, so a caller can ask before it keeps a
/// copy of the input for [`DetachedTargets::new`].
pub(super) fn may_nest(paths: &[Expr]) -> bool {
    paths.get(1).is_some_and(|second| {
        let count = component_count(second);
        paths.iter().any(|path| component_count(path) != count)
    })
}

/// Whether any path after `i` spells more navigation components than `paths[i]`, so writing
/// `paths[i]` may detach a later target under it (#9510).
pub(super) fn has_deeper_later(paths: &[Expr], i: usize) -> bool {
    let depth = component_count(&paths[i]);
    paths[i + 1..]
        .iter()
        .any(|path| component_count(path) > depth)
}

/// Takes out of `paths` every target that stands under one written before it (#10068). Only for a
/// yq `=` in a document without aliases, where such a write reaches nothing.
///
/// Linear in the steps of `paths`: each is looked up from the root and no further than the written
/// node above it, so `..` over a replaced root stops at the root.
pub(super) fn drop_lost(paths: &mut Vec<Expr>) {
    let mut lost = lost_targets(paths).into_iter();
    paths.retain(|_| !lost.next().unwrap_or(false));
}

/// For each of `paths`, whether it stands under one written before it, as their spelling tells. A
/// step that names no one child (`.[]`, a slice, a negative index, a pattern key) may end up under
/// a written node, and is not followed as one.
fn lost_targets(paths: &[Expr]) -> Vec<bool> {
    /// The steps of `expr`, or `false` where one is no step down.
    fn walk<'p>(expr: &'p Expr, out: &mut Vec<&'p Expr>) -> bool {
        match expr {
            Expr::Identity => true,
            Expr::Pipe(stages) => stages.iter().all(|stage| walk(stage, out)),
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, out),
            Expr::Field(_) | Expr::Index { .. } | Expr::Iterate | Expr::Slice { .. } => {
                out.push(expr);
                true
            }
            _ => false,
        }
    }
    // Each place a target named, by the place above it and the child's name; the root is 0. An
    // index is named by its text, as a mapping reads it (#4079).
    let mut places: BTreeMap<(usize, Cow<'_, str>), usize> = BTreeMap::new();
    let mut written = vec![false];
    let mut steps = Vec::new();
    paths
        .iter()
        .map(|path| {
            steps.clear();
            if !walk(path, &mut steps) {
                return false;
            }
            let mut at = Some(0);
            for step in &steps {
                let Some(place) = at else {
                    return false;
                };
                if written[place] {
                    return true;
                }
                let name = match *step {
                    Expr::Field(name) if !name.contains(['*', '?']) => {
                        Some(Cow::Borrowed(name.as_str()))
                    }
                    Expr::Index { idx, key: None } if *idx >= 0 => {
                        Some(Cow::Owned(idx.to_string()))
                    }
                    _ => None,
                };
                at = name.map(|name| {
                    *places.entry((place, name)).or_insert_with(|| {
                        written.push(false);
                        written.len() - 1
                    })
                });
            }
            if let Some(place) = at {
                written[place] = true;
            }
            false
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jq::{parse_with_mode, ParserMode};

    #[test]
    fn a_target_under_a_written_one_is_lost_10068() {
        for (paths, expected) in [
            (&[".", ".a", ".a.b"][..], &[false, true, true][..]),
            (&[".a.b.c", ".a.b", ".a"], &[false, false, false]),
            (&[".a.b", ".a", ".a.b.c"], &[false, false, true]),
            (
                &[".a", ".a[]", ".a[-1]", ".a[0:1]"],
                &[false, true, true, true],
            ),
            (&[".a[0]", ".a[\"0\"].b", ".a[1].b"], &[false, true, false]),
            (&[".a", ".a.b", ".a", ".ab"], &[false, true, false, false]),
            // What names no one child is not taken for a node that was written.
            (&[".a[]", ".a[0].b", ".a[-1]", ".a[-1].b"], &[false; 4]),
            (&[".[\"a*\"]", ".[\"a*\"].b"], &[false; 2]),
            // A step up leaves the path as it is.
            (&[".a", ".a.b | parent"], &[false; 2]),
        ] {
            let parsed: Vec<Expr> = paths
                .iter()
                .map(|path| parse_with_mode(path, ParserMode::Yq).unwrap())
                .collect();
            assert_eq!(lost_targets(&parsed), expected, "{paths:?}");
        }
    }
}
