//! A write inside an operand, a collection, a comma or a binding's source stays in the document
//! (#9447).
//!
//! yq evaluates those over the document's own nodes, so `(.s[0] = 9 | 1) as $x | .` prints the changed
//! document. Here each of them answers a value and what it wrote is dropped. [`hoist`] moves such a
//! write in front of the stage that holds it: `.s[0] = 9 | 1 as $x | .`.
//!
//! That is the same filter where what is evaluated before the write answers the same after it. yq
//! keeps a path as the node it found, so `.n + (.n = 9 | 1)` is 10, and everything else as a copy:
//! `{"a": .n, "b": (.n = 9 | 1)}` has 5 at `a`. The filter is left as it was where an earlier part is a
//! copy of something the write changes or a node that it replaces, and for the writes that
//! [`rhs_writes`](super::rhs_writes) leaves alone too, such as one to a key that is not there.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::vec::Vec;

use super::rhs_writes::{is_plain_write, keeps, leading_writes, shifts_a_shared_node, Place};
use super::{
    any_subexpr, eval_owned_multi, flatten_components, flatten_stages, path_below, reads_no_input,
    reads_parent, unwrap_paren, vec_with_capacity, written_path, Builtin, EvalSemantics, Expr,
    ObjectKey, OwnedValue, StringPart,
};

/// Writes to make first, and the expression that is left.
type Lifted = (Vec<Expr>, Expr);

/// Whether `program` has a write that [`hoist`] may move, whatever the document.
pub fn writes_inside<S: EvalSemantics>(program: &Expr) -> bool {
    any_subexpr(program, &mut |e| written_path(e).is_some())
        && run::<S>(program, &Expr::Identity, None).is_some()
}

/// `program` over `doc` with the writes inside its operands in front of the stages that hold them.
pub fn hoist<S: EvalSemantics>(program: &Expr, doc: &OwnedValue) -> Option<Expr> {
    run::<S>(program, &Expr::Identity, Some(doc))
}

/// `expr`, evaluated at the node `at` of `doc`, with its inner writes in front. With no `doc`, as if
/// every check on the document passed.
fn run<S: EvalSemantics>(expr: &Expr, at: &Expr, doc: Option<&OwnedValue>) -> Option<Expr> {
    let mut doc = doc.map(Cow::Borrowed);
    let mut expr = Cow::Borrowed(expr);
    let (mut done, mut lifted) = (Vec::new(), false);
    loop {
        // The writes the filter makes itself are made first.
        let mut own = None;
        if let Some((nav, writes, rest)) = leading_writes(&expr, is_step) {
            if !rest.is_empty() {
                own = Some((under(&nav, cloned(&writes)), joined(&nav, rest)));
            }
        }
        let (writes, rest) = match own {
            Some(own) => own,
            None => {
                let mut scope = Scope {
                    at: at.clone(),
                    doc: doc.as_deref(),
                    earlier: Vec::new(),
                };
                let Some(found) = scope.lift::<S>(&expr, false) else {
                    break;
                };
                lifted = true;
                found
            }
        };
        // The rest is looked at again only where it may have more.
        let more = any_subexpr(&rest, &mut |e| written_path(e).is_some());
        if let (true, Some(now)) = (more && !writes.is_empty(), doc.as_deref()) {
            let write = Expr::Update {
                path: Box::new(at.clone()),
                filter: Box::new(Expr::Pipe(writes.clone().into())),
            };
            match eval_owned_multi::<S>(&write, now)
                .ok()
                .and_then(|mut out| out.pop())
            {
                Some(next) => doc = Some(Cow::Owned(next)),
                None => {
                    done.extend(writes);
                    expr = Cow::Owned(rest);
                    break;
                }
            }
        }
        done.extend(writes);
        expr = Cow::Owned(rest);
        if !more {
            break;
        }
    }
    lifted.then(|| {
        let mut rest = Vec::new();
        flatten_stages(&expr, &mut rest);
        done.extend(rest.into_iter().cloned());
        flatten_components(done)
    })
}

/// A place read before the write that is being moved, and whether yq kept the node or a copy of it.
struct Earlier {
    place: Place,
    live: bool,
}

struct Scope<'d> {
    /// Where the input of the expression is in the document.
    at: Expr,
    doc: Option<&'d OwnedValue>,
    earlier: Vec<Earlier>,
}

impl Scope<'_> {
    /// Takes the first write out of `expr`. `seen`: whether something reads the document after it.
    fn lift<S: EvalSemantics>(&mut self, expr: &Expr, seen: bool) -> Option<Lifted> {
        let mut out = expr.clone();
        let writes = match &mut out {
            Expr::Paren(inner) => {
                let (writes, rest) = self.lift::<S>(inner, seen)?;
                **inner = rest;
                writes
            }
            Expr::As {
                expr: source, body, ..
            } => match self.lift::<S>(source, seen || !reads_no_input(body)) {
                Some((writes, rest)) => {
                    **source = rest;
                    writes
                }
                // A binding holds a copy, so a write in the body stays there.
                None if !any_subexpr(source, &mut |e| written_path(e).is_some()) => {
                    **body = run::<S>(body, &self.at, self.doc)?;
                    Vec::new()
                }
                None => return None,
            },
            Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
                let seen_left = seen || !reads_no_input(right);
                if let Some((writes, rest)) = self.lift::<S>(left, seen_left) {
                    **left = rest;
                    writes
                } else {
                    self.hold(left, true)?;
                    let (writes, rest) = self.lift::<S>(right, seen || !reads_no_input(left))?;
                    **right = rest;
                    writes
                }
            }
            // The right side may not be evaluated.
            Expr::And(left, right) | Expr::Or(left, right) | Expr::Alternative(left, right) => {
                let (writes, rest) = self.lift::<S>(left, seen || !reads_no_input(right))?;
                **left = rest;
                writes
            }
            Expr::Builtin(Builtin::Select(cond)) => {
                let (writes, rest) = self.lift::<S>(cond, true)?;
                **cond = rest;
                writes
            }
            Expr::Builtin(Builtin::Map(body)) => {
                **body = run::<S>(body, &path_below(&self.at, &Expr::Iterate), self.doc)?;
                Vec::new()
            }
            Expr::Reduce { input, .. } => {
                let (writes, rest) = self.lift::<S>(input, true)?;
                **input = rest;
                writes
            }
            Expr::Array(inner) => {
                let (writes, rest) = self.lift::<S>(inner, seen)?;
                **inner = rest;
                writes
            }
            Expr::Comma(items) => {
                let seen = seen || items.iter().filter(|e| !reads_no_input(e)).nth(1).is_some();
                self.lift_first::<S>(items.iter_mut(), true, seen)?
            }
            Expr::Object(entries) => {
                let parts = entries.iter_mut().flat_map(|entry| {
                    let key = match &mut entry.key {
                        ObjectKey::Expr(key) => Some(&mut **key),
                        ObjectKey::Literal(_) | ObjectKey::Bare => None,
                    };
                    key.into_iter().chain(core::iter::once(&mut entry.value))
                });
                self.lift_first::<S>(parts, false, true)?
            }
            Expr::StringInterpolation(parts) => {
                let parts = parts.iter_mut().filter_map(|part| match part {
                    StringPart::Expr(slot) => Some(&mut **slot),
                    StringPart::Literal(_) => None,
                });
                self.lift_first::<S>(parts, false, true)?
            }
            // Only brought to the front of the right side, where `rhs_writes` finds it.
            Expr::Assign { value, .. } | Expr::CompoundAssign { value, .. }
                if leading_writes(value, is_step).is_none() =>
            {
                let (mut stages, rest) = self.lift::<S>(value, true)?;
                stages.push(rest);
                **value = Expr::Paren(Box::new(Expr::Pipe(stages.into())));
                Vec::new()
            }
            Expr::Update { path, filter } if is_path(path) => {
                **filter = run::<S>(filter, &path_below(&self.at, path), self.doc)?;
                Vec::new()
            }
            Expr::MetaAssign {
                target,
                value,
                is_update: false,
                ..
            } if is_path(target) => {
                if let Some(doc) = self.doc {
                    let place = Place::new(path_below(&self.at, target), doc)?;
                    if !place.lands(doc) {
                        return None;
                    }
                    self.earlier.push(Earlier { place, live: true });
                }
                let (writes, rest) = self.lift::<S>(value, true)?;
                **value = rest;
                writes
            }
            _ => return self.lift_stages::<S>(expr, seen),
        };
        Some((writes, out))
    }

    /// [`Self::lift`] over `parts`, evaluated one after the other, each kept as its node or as a copy.
    fn lift_first<'e, S: EvalSemantics>(
        &mut self,
        parts: impl Iterator<Item = &'e mut Expr>,
        live: bool,
        seen: bool,
    ) -> Option<Vec<Expr>> {
        for part in parts {
            if let Some((writes, rest)) = self.lift::<S>(part, seen) {
                *part = rest;
                return Some(writes);
            }
            self.hold(part, live)?;
        }
        None
    }

    /// [`Self::lift`] of keys and indexes, then writes or a stage that has one inside.
    fn lift_stages<S: EvalSemantics>(&mut self, expr: &Expr, seen: bool) -> Option<Lifted> {
        if let Some((nav, writes, rest)) = leading_writes(expr, is_step) {
            if !seen {
                return None;
            }
            let nav_path = flatten_components(cloned(&nav));
            let mut places: Vec<(&Expr, Place)> = vec_with_capacity(writes.len());
            for &stage in self.doc.map_or(&[][..], |_| &writes) {
                let doc = self.doc?;
                let path = path_below(&nav_path, written_path(stage)?);
                let at = Place::new(path_below(&self.at, &path), doc)?;
                if !at.lands(doc)
                    || shifts_a_shared_node(stage, &at, doc)
                    || places
                        .iter()
                        .any(|(stage, first)| !keeps(stage, first, &at, doc))
                    || !self
                        .earlier
                        .iter()
                        .all(|read| read.survives(stage, &at, doc))
                {
                    return None;
                }
                places.push((stage, at));
            }
            return Some((under(&nav, cloned(&writes)), joined(&nav, rest)));
        }
        if !matches!(expr, Expr::Pipe(_)) {
            return None;
        }
        let mut stages = Vec::new();
        flatten_stages(expr, &mut stages);
        let walked = stages.iter().take_while(|stage| is_step(stage)).count();
        let mut rest = stages.split_off(walked);
        let nav = stages;
        if rest.is_empty() || (nav.is_empty() && rest.len() == 1) {
            return None;
        }
        let later = rest.split_off(1);
        let seen = seen || later.iter().any(|stage| reads_parent(stage));
        let below = path_below(&self.at, &flatten_components(cloned(&nav)));
        let at = core::mem::replace(&mut self.at, below);
        let found = self.lift::<S>(rest[0], seen);
        self.at = at;
        let (writes, first) = found?;
        let mut left = cloned(&nav);
        left.push(first);
        left.extend(later.into_iter().cloned());
        Some((under(&nav, writes), flatten_components(left)))
    }

    /// Notes what `expr`, evaluated before the write, reads. `None` where that cannot be told.
    fn hold(&mut self, expr: &Expr, live: bool) -> Option<()> {
        match expr {
            _ if reads_no_input(expr) => Some(()),
            Expr::Paren(inner) => self.hold(inner, live),
            Expr::Comma(items) => items.iter().try_for_each(|item| self.hold(item, live)),
            Expr::Array(inner) => self.hold(inner, false),
            Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
                self.hold(left, false)?;
                self.hold(right, false)
            }
            Expr::Object(entries) => entries.iter().try_for_each(|entry| {
                if let ObjectKey::Expr(key) = &entry.key {
                    self.hold(key, false)?;
                }
                self.hold(&entry.value, false)
            }),
            _ if is_path(expr) => {
                if let Some(doc) = self.doc {
                    let place = Place::new(path_below(&self.at, expr), doc)?;
                    self.earlier.push(Earlier { place, live });
                }
                Some(())
            }
            _ => None,
        }
    }
}

impl Earlier {
    /// Whether this read answers the same once the write `stage` has run at `at`.
    fn survives(&self, stage: &Expr, at: &Place, doc: &OwnedValue) -> bool {
        keeps(stage, at, &self.place, doc) && (self.live || !at.overlaps(&self.place))
    }
}

/// Whether `stage` is a key, an index or `[]`.
fn is_step(stage: &Expr) -> bool {
    matches!(unwrap_paren(stage), Expr::Iterate)
        || super::alias_identity::is_static_nav_stage(stage)
}

/// Whether `expr` is `.`, or keys, indexes and `[]` only.
fn is_path(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_stages(expr, &mut stages);
    stages.into_iter().all(is_step)
}

fn cloned(stages: &[&Expr]) -> Vec<Expr> {
    stages.iter().copied().cloned().collect()
}

/// `writes` made at the nodes that `nav` finds.
fn under(nav: &[&Expr], writes: Vec<Expr>) -> Vec<Expr> {
    if nav.is_empty() || writes.is_empty() {
        return writes;
    }
    let write = Expr::Update {
        path: Box::new(flatten_components(cloned(nav))),
        filter: Box::new(flatten_components(writes)),
    };
    Vec::from([write])
}

/// `nav`, then `rest`.
fn joined(nav: &[&Expr], rest: Vec<&Expr>) -> Expr {
    let mut stages = cloned(nav);
    stages.extend(rest.into_iter().cloned());
    flatten_components(stages)
}
