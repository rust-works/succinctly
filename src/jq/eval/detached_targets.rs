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
//! a path written before them, and keeps the detached copy such a write goes to: the document as
//! it stood just before the earlier write replaced the node. The write still runs there, since
//! yq runs it on the detached node (`(.d, .d.b.x) += {"c": 1}` raises for the integer `x`), but
//! nothing it writes reaches the result.
//!
//! An earlier write detaches what is under it only when it changed the value: yq's `UpdateFrom`
//! returns at once when the new value is the node itself (`(.a, .a.b) |= .`), and a value equal
//! to the old one keeps the write below it landing as it did before. Only a path of plain fields
//! and indexes can stand over another; one through `.[]`, a slice or anything else is left to
//! the write loop as it was.

use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

use super::{vec_with_capacity, Expr, OwnedValue};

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
                (Expr::Index { idx, .. }, Some(OwnedValue::Array(items))) => {
                    match super::resolve_read_index(&OwnedValue::Int(*idx), items.len()) {
                        Some(slot) => (Step::At(slot), items.get(slot)),
                        None => (Step::Raw(*idx), None),
                    }
                }
                (Expr::Index { idx, .. }, _) => (Step::Raw(*idx), None),
                _ => unreachable!("`walk` keeps only fields and indexes"), // patchcov: coverage tolerate-line reason="unreachable: walk pushes only Field and Index steps"
            };
            at = next;
            step
        })
        .collect();
    Spelled { steps, complete }
}

/// The value `steps` names in `doc`, when it names one.
fn value_at<'d>(doc: &'d OwnedValue, steps: &[Step<'_>]) -> Option<&'d OwnedValue> {
    steps.iter().try_fold(doc, |at, step| match (step, at) {
        (Step::Key(name), OwnedValue::Object(map)) => map.get(name.as_ref()),
        (Step::At(slot), OwnedValue::Array(items)) => items.get(*slot),
        _ => None,
    })
}

/// Whether one of `paths` stands under another, in either order: the only shape in which the
/// order of the writes, or a node an earlier write detached, can show. Cheap to answer no for
/// the common shapes: one path, or paths that are all as long as each other.
pub(super) fn nested(paths: &[Expr], doc: &OwnedValue) -> bool {
    Plan::build(paths, doc).is_some_and(|plan| plan.nested)
}

/// Which write of a loop over `paths` lands in a detached copy, and that copy (#8142).
pub(super) struct DetachedTargets<'p> {
    /// Per path: its identity when it is wholly static (the first path spelled the same way).
    key: Vec<Option<usize>>,
    /// Per path: the static paths written before it that stand over it, outermost first.
    under: Vec<Vec<usize>>,
    /// Per identity: whether a later path stands under it, so writing it needs a snapshot.
    over: Vec<bool>,
    /// Per identity: the index of the first write that changed its value.
    changed_at: Vec<Option<usize>>,
    /// Per identity: the document just before that write, where what stood under it now lives.
    detached: Vec<Option<OwnedValue>>,
    /// Per path: its static steps, for comparing the value before and after its write.
    spelled: Vec<Spelled<'p>>,
}

struct Plan<'p> {
    spelled: Vec<Spelled<'p>>,
    key: Vec<Option<usize>>,
    under: Vec<Vec<usize>>,
    /// A path stands under another one, written before or after it.
    nested: bool,
    /// A path stands under one written before it.
    under_earlier: bool,
}

impl<'p> Plan<'p> {
    fn build(paths: &'p [Expr], doc: &OwnedValue) -> Option<Self> {
        if paths.len() < 2 {
            return None;
        }
        let spelled: Vec<Spelled<'p>> = paths.iter().map(|path| spell(path, doc)).collect();
        // A path stands under a wholly static one only if it is longer than it, or as long and
        // followed by more than plain steps.
        let shortest = spelled
            .iter()
            .filter(|s| s.complete)
            .map(|s| s.steps.len())
            .min()?;
        let longest = spelled
            .iter()
            .map(|s| s.steps.len() + usize::from(!s.complete))
            .max()?;
        if longest <= shortest {
            return None;
        }
        // The first path spelled each wholly static way.
        let mut first: BTreeMap<&[Step<'p>], usize> = BTreeMap::new();
        let mut key = vec_with_capacity(paths.len());
        for (i, s) in spelled.iter().enumerate() {
            key.push(
                s.complete
                    .then(|| *first.entry(s.steps.as_slice()).or_insert(i)),
            );
        }
        let mut under = vec_with_capacity(paths.len());
        let mut nested = false;
        let mut under_earlier = false;
        for (i, s) in spelled.iter().enumerate() {
            // Every proper prefix of the static steps, and the steps themselves when more
            // follows them.
            let mut over_me = Vec::new();
            for len in 0..s.steps.len() + usize::from(!s.complete) {
                if let Some(&j) = first.get(&s.steps[..len]) {
                    nested = true;
                    if j < i {
                        under_earlier = true;
                        over_me.push(j);
                    }
                }
            }
            under.push(over_me);
        }
        Some(Plan {
            spelled,
            key,
            under,
            nested,
            under_earlier,
        })
    }
}

impl<'p> DetachedTargets<'p> {
    /// The plan for writing `paths` in order over `doc` (the document every target was resolved
    /// in), or `None` when no path stands under one written before it, which leaves the loop as
    /// it was.
    pub(super) fn plan(paths: &'p [Expr], doc: &OwnedValue) -> Option<Self> {
        let plan = Plan::build(paths, doc)?;
        if !plan.under_earlier {
            return None;
        }
        let mut over = vec![false; paths.len()];
        for over_me in &plan.under {
            for &j in over_me {
                over[j] = true;
            }
        }
        Some(DetachedTargets {
            key: plan.key,
            under: plan.under,
            over,
            changed_at: vec![None; paths.len()],
            detached: vec![None; paths.len()],
            spelled: plan.spelled,
        })
    }

    /// Forget what an earlier pass wrote: each right-side output writes a fresh document.
    pub(super) fn reset(&mut self) {
        self.changed_at.iter_mut().for_each(|c| *c = None);
        self.detached.iter_mut().for_each(|d| *d = None);
    }

    /// The detached copy path `i`'s write goes to, when a write before it replaced the value of
    /// a node above it (the first such write, which is the one that took it out of the
    /// document). `None`: it writes the document.
    pub(super) fn detached_copy(&mut self, i: usize) -> Option<&mut OwnedValue> {
        let j = self.under[i]
            .iter()
            .filter_map(|&j| self.changed_at[j].map(|at| (at, j)))
            .min()?
            .1;
        self.detached[j].as_mut()
    }

    /// The document as it stands before path `i` writes it, kept only when a later path stands
    /// under `i` and nothing has replaced `i`'s value yet.
    pub(super) fn before_write(&self, i: usize, doc: &OwnedValue) -> Option<OwnedValue> {
        let key = self.key[i]?;
        (self.over[key] && self.changed_at[key].is_none()).then(|| doc.clone())
    }

    /// Record path `i`'s write into `doc`, given [`before_write`](Self::before_write)'s copy: a
    /// changed value detaches what stood under it.
    pub(super) fn after_write(&mut self, i: usize, before: Option<OwnedValue>, doc: &OwnedValue) {
        let (Some(before), Some(key)) = (before, self.key[i]) else {
            return;
        };
        let steps = &self.spelled[i].steps;
        if value_at(&before, steps) != value_at(doc, steps) {
            self.changed_at[key] = Some(i);
            self.detached[key] = Some(before);
        }
    }
}
