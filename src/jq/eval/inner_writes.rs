//! A write inside an operand, a collection, a comma or a binding's source stays in the document, as
//! in yq (#9447): [`hoist`] moves it in front, `(.s[0] = 9 | 1) as $x | .` to
//! `.s[0] = 9 | 1 as $x | .`. yq keeps a path read before the write as its node (`.n + (.n = 9 | 1)`
//! is 10) and anything else as a copy (`{"a": .n, "b": (.n = 9 | 1)}` has 5 at `a`), so a filter
//! whose earlier part is a copy of what the write changes, or names a node it replaces, is left alone.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::vec::Vec;

use super::alias_identity::touches_shared_node;
use super::rhs_writes::{keeps, leading_writes, shifts_a_shared_node, write_target_path, Place};
use super::{
    any_subexpr, eval_owned_multi, flatten_components, flatten_stages, path_below, reads_no_input,
    reads_parent, unwrap_paren, vec_with_capacity, without_missing_keys, Builtin, EvalSemantics,
    Expr, ObjectKey, OwnedValue, StringPart, YqSemantics,
};
use crate::jq::deferred_bind::reads_yq_position_or_metadata;
use crate::jq::eval_generic::yq_body_style;
use crate::jq::expr::{ArithOp, AssignOp, CompareOp, FormatType, Literal, MetaSlot};
use crate::jq::parser::with_meta_stages;

/// Writes to make first, and the expression that is left.
type Lifted = (Vec<Expr>, Expr);

/// Whether `program` has a write that [`hoist`] may move, whatever the document.
pub fn writes_inside<S: EvalSemantics>(program: &Expr) -> bool {
    any_subexpr(program, &mut |e| write_target_path(e).is_some())
        && run::<S>(program, &Expr::Identity, None, true).is_some()
}

/// `program` over `doc` with the writes inside its operands in front of the stages that hold them.
pub fn hoist<S: EvalSemantics>(program: &Expr, doc: &OwnedValue) -> Option<Expr> {
    run::<S>(program, &Expr::Identity, Some(doc), true)
}

/// `expr`, evaluated at the node `at` of `doc`, with its inner writes in front. With no `doc`, as if
/// every check on the document passed. `top`: whether `expr` is the filter itself, or a binding's
/// body in it, rather than a part of a stage.
fn run<S: EvalSemantics>(
    expr: &Expr,
    at: &Expr,
    doc: Option<&OwnedValue>,
    top: bool,
) -> Option<Expr> {
    if let Some(out) = lift_under_nav::<S>(expr, at, doc, top) {
        return Some(out);
    }
    let mut doc = doc.map(Cow::Borrowed);
    let mut expr = Cow::Borrowed(expr);
    let (mut done, mut lifted) = (Vec::new(), false);
    loop {
        // The writes the filter makes itself are made first.
        let own = leading_writes(&expr, is_step)
            .filter(|(_, _, rest)| !rest.is_empty())
            .map(|(nav, writes, rest)| (under(&nav, cloned(&writes)), joined(&nav, rest)));
        let (writes, rest) = match own {
            Some(own) => own,
            None => {
                let mut scope = Scope {
                    at: at.clone(),
                    doc: doc.as_deref(),
                    earlier: Vec::new(),
                    top,
                    in_top: top,
                    no_auto_create: false,
                };
                let Some(found) = scope.lift::<S>(&expr, false) else {
                    break;
                };
                lifted = true;
                let (writes, rest) = found;
                (writes.into_iter().map(yq_body_style).collect(), rest)
            }
        };
        // The rest is looked at again only where it may have more.
        let more = any_subexpr(&rest, &mut |e| write_target_path(e).is_some());
        let advanced = match doc.as_deref() {
            Some(now) if more && !writes.is_empty() => advance_doc(at, &writes, now)
                .map(|next| doc = Some(Cow::Owned(next)))
                .is_some(),
            _ => true,
        };
        done.extend(writes);
        expr = Cow::Owned(rest);
        if !(more && advanced) {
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
    /// Whether the place walks `[]` or indexes from the end, so padding or removing a list item
    /// would change which nodes it names.
    length_sensitive: bool,
}

struct Scope<'d> {
    /// Where the input of the expression is in the document.
    at: Expr,
    doc: Option<&'d OwnedValue>,
    earlier: Vec<Earlier>,
    /// Whether the expression that is looked at next is a stage of the filter.
    top: bool,
    /// Whether lifted writes land at a pipeline stage rather than inside an embedded `as` body.
    in_top: bool,
    /// Whether yq suppresses missing-key auto-creation (`dontAutoCreate`) in this context.
    no_auto_create: bool,
}

impl Scope<'_> {
    /// Takes the first write out of `expr`. `seen`: whether something reads the document after it.
    fn lift<S: EvalSemantics>(&mut self, expr: &Expr, seen: bool) -> Option<Lifted> {
        let saved = self.no_auto_create;
        self.no_auto_create |= matches!(
            expr,
            Expr::Arithmetic { .. }
                | Expr::Compare {
                    op: CompareOp::Ne,
                    ..
                }
                | Expr::And(..)
                | Expr::Or(..)
                | Expr::Builtin(Builtin::Select(_))
                | Expr::Assign { .. }
                | Expr::CompoundAssign { .. }
        );
        let out = self.lift_in::<S>(expr, seen);
        self.no_auto_create = saved;
        out
    }

    fn lift_in<S: EvalSemantics>(&mut self, expr: &Expr, seen: bool) -> Option<Lifted> {
        // A part of a stage is not one, unless an arm below says so.
        let top = core::mem::replace(&mut self.top, false);
        let mut out = expr.clone();
        let writes = match &mut out {
            Expr::Paren(inner) | Expr::Array(inner) => {
                self.top = top && matches!(expr, Expr::Paren(_));
                let (writes, rest) = self.lift::<S>(inner, seen)?;
                **inner = rest;
                writes
            }
            Expr::As {
                expr: source,
                var,
                body,
            } => {
                // Only the source is evaluated without creating what is missing.
                let body_creates = core::mem::replace(&mut self.no_auto_create, true);
                let found = self.lift::<S>(source, seen || !reads_no_input(body));
                self.no_auto_create = body_creates;
                match found {
                    Some((writes, rest)) => {
                        **source = rest;
                        writes
                    }
                    // A binding holds a copy, so a write in the body stays there.
                    None if !any_subexpr(source, &mut |e| write_target_path(e).is_some()) => {
                        if !top {
                            if let Some(found) = self.lift_bound::<S>(source, var, body, seen) {
                                return Some(found);
                            }
                        }
                        **body = run::<S>(body, &self.at, self.doc, top)?;
                        Vec::new()
                    }
                    None => return None,
                }
            }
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
            Expr::Builtin(Builtin::Select(inner)) | Expr::Reduce { input: inner, .. } => {
                let (writes, rest) = self.lift::<S>(inner, true)?;
                **inner = rest;
                writes
            }
            Expr::Builtin(Builtin::Map(body)) => {
                let at = path_below(&self.at, &Expr::Iterate);
                **body = run::<S>(body, &at, self.doc, true)?;
                Vec::new()
            }
            Expr::Comma(items) => {
                let seen = seen || items.iter().filter(|e| !reads_no_input(e)).nth(1).is_some();
                self.lift_first::<S>(&mut items.iter_mut(), true, seen)?
            }
            Expr::Object(entries) => {
                let mut parts = entries.iter_mut().flat_map(|entry| {
                    let key = match &mut entry.key {
                        ObjectKey::Expr(key) => Some(&mut **key),
                        ObjectKey::Literal(_) | ObjectKey::Bare => None,
                    };
                    key.into_iter().chain(core::iter::once(&mut entry.value))
                });
                self.lift_first::<S>(&mut parts, false, true)?
            }
            Expr::StringInterpolation(parts) => {
                let seen = seen || parts.len() > 1;
                let mut parts = parts.iter_mut().filter_map(|part| match part {
                    StringPart::Expr(slot) => Some(&mut **slot),
                    StringPart::Literal(_) => None,
                });
                self.lift_first::<S>(&mut parts, false, seen)?
            }
            // Only brought to the front of the right side, where `rhs_writes` finds it.
            Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. }
                if leading_writes(value, is_step).is_none() =>
            {
                let (mut stages, rest) = self.lift::<S>(value, true)?;
                if stages.iter().any(is_meta_assign) {
                    if !top {
                        return None;
                    }
                    let reads_target = matches!(expr, Expr::CompoundAssign { .. });
                    self.lift_assign_meta::<S>(path, value, reads_target)?
                } else {
                    stages.push(rest);
                    **value = Expr::Paren(Box::new(Expr::Pipe(stages.into())));
                    Vec::new()
                }
            }
            Expr::Update { path, filter } if is_path(path) => {
                let at = path_below(&self.at, path);
                let body = run::<S>(filter, &at, self.doc, true)?;
                // A metadata write works only as a stage of the filter. The parser has made one of
                // each that was a stage of this body, but not of one out of an assignment in it.
                if !has_meta_stage(filter) {
                    if let Some(stages) = with_meta_stages(path, &body, false, false) {
                        return Some((Vec::new(), stages));
                    }
                }
                **filter = body;
                Vec::new()
            }
            Expr::MetaAssign {
                target,
                slot,
                value,
                is_update: false,
            } if self.in_top
                && is_meta_slot(*slot)
                && (is_path(target) || (top && takes_target(*slot, target))) =>
            {
                let target_idx = self.earlier.len();
                let res = self.lift_meta_assign::<S>(target, *slot, value, top, target_idx);
                self.earlier.truncate(target_idx);
                if res.is_none() && top {
                    return self.comment_first(target, *slot, value);
                }
                let (mut writes, keep) = res?;
                if !top {
                    if keep {
                        writes.push(out);
                    }
                    out = Expr::Identity;
                }
                writes
            }
            _ => {
                self.top = top;
                return self.lift_stages::<S>(expr, seen);
            }
        };
        Some((writes, out))
    }

    /// [`Self::lift`] over `parts`, evaluated one after the other, each kept as its node or as a copy.
    fn lift_first<S: EvalSemantics>(
        &mut self,
        parts: &mut dyn Iterator<Item = &mut Expr>,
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
                if !nav.is_empty() && deletes_root(stage) {
                    return None;
                }
                let path = path_below(&nav_path, &write_target_path(stage)?);
                let at = Place::new(path_below(&self.at, &path), doc)?;
                if !at.lands(doc)
                    || shifts_a_shared_node(stage, &at, doc)
                    || places
                        .iter()
                        .any(|(stage, first)| !keeps(stage, first, &at, doc))
                    || !self.earlier.iter().all(|read| {
                        keeps(stage, &at, &read.place, doc)
                            && (read.live || !at.overlaps(&read.place))
                            && !(read.length_sensitive
                                && (!at.exists(doc) || at.removes_list_item(stage))
                                && at.same_container(&read.place))
                    })
                {
                    return None;
                }
                places.push((stage, at));
            }
            let writes = writes.into_iter().map(without_missing_keys).collect();
            return Some((under(&nav, writes), joined(&nav, rest)));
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
        self.top &= nav.is_empty();
        let found = self.lift::<S>(rest[0], seen);
        self.at = at;
        let (writes, first) = found?;
        let writes = under_nav_writes(&nav, writes, &self.at, self.doc)?;
        let mut left = cloned(&nav);
        if !matches!(first, Expr::Identity) || later.is_empty() {
            left.push(first);
        }
        left.extend(later.into_iter().cloned());
        Some((writes, flatten_components(left)))
    }

    /// Lifts writes out of a `MetaAssign` right side (atomically when embedded, #9475).
    fn lift_meta_assign<S: EvalSemantics>(
        &mut self,
        target: &Expr,
        slot: MetaSlot,
        value: &mut Expr,
        top: bool,
        target_idx: usize,
    ) -> Option<(Vec<Expr>, bool)> {
        let creates = self.hold_target(target, slot, top)?;
        let (missing, pads) = match (creates, self.doc, self.earlier.get(target_idx)) {
            (true, Some(d), Some(e)) => (!e.place.lands(d), e.place.pads(d)),
            _ => (false, false),
        };
        let drop_missing = !top && missing && self.no_auto_create && !pads;
        let check_create = creates && !drop_missing;
        if !top
            && !drop_missing
            && (self.meta_conflicts_earlier(target_idx, creates)
                || (missing && self.no_auto_create))
        {
            return None;
        }
        let (mut cur_doc, mut cur_val, mut all_writes) =
            (self.doc.map(Cow::Borrowed), value.clone(), Vec::new());
        let saved_len = self.earlier.len();
        loop {
            let mut inner = Scope {
                at: core::mem::replace(&mut self.at, Expr::Identity),
                doc: cur_doc.as_deref(),
                earlier: core::mem::take(&mut self.earlier),
                top: false,
                in_top: self.in_top,
                no_auto_create: true,
            };
            let found = inner
                .lift_stages::<S>(&cur_val, true)
                .or_else(|| inner.lift::<S>(&cur_val, true));
            inner.earlier.truncate(saved_len);
            self.at = inner.at;
            self.earlier = inner.earlier;
            let (writes, rest) = found?;
            if writes.is_empty()
                || (top
                    && (matches!(slot, MetaSlot::Tag | MetaSlot::Style | MetaSlot::Anchor)
                        || !is_path(target))
                    && self.updates_shared(&writes, target))
                || (check_create
                    && cur_doc.as_deref().is_some_and(|d| {
                        !writes
                            .iter()
                            .all(|w| self.write_ignores_creation(w, target_idx, d))
                    }))
            {
                return None;
            }
            let more = !top && any_subexpr(&rest, &mut |e| write_target_path(e).is_some());
            if let Some(now) = more.then_some(cur_doc.as_deref()).flatten() {
                cur_doc = Some(Cow::Owned(advance_doc(&self.at, &writes, now)?));
            }
            all_writes.extend(writes);
            cur_val = rest;
            if !more {
                break;
            }
        }
        if (check_create
            && !matches!(unwrap_paren(&cur_val), Expr::Identity)
            && cur_doc
                .as_deref()
                .is_some_and(|d| !self.ignores_creation(&cur_val, target_idx, d)))
            || (drop_missing
                && !is_pure_no_op_meta_rhs(slot, &cur_val, &self.at, cur_doc.as_deref()))
        {
            return None;
        }
        *value = cur_val;
        Some((all_writes, !drop_missing))
    }

    /// Whether one of `writes` updates a node with more than one position that `target` may name too.
    /// yq drops an `op=` on an alias and keeps the alias, where the write as a stage rebinds it.
    fn updates_shared(&self, writes: &[Expr], target: &Expr) -> bool {
        let Some(doc) = self.doc else {
            return false;
        };
        let shared = |path: &Expr| touches_shared_node(&path_below(&self.at, path), doc);
        (!is_path(target) || shared(target))
            && writes.iter().any(|write| {
                matches!(
                    unwrap_paren(write),
                    Expr::CompoundAssign { .. } | Expr::Update { .. }
                ) && write_target_path(write).is_none_or(|path| shared(&path))
            })
    }

    /// Notes the node at `target` that a metadata write of `slot` found, and returns whether
    /// `target` creates a missing key or pads a list. `None` where the slot cannot take the lifted
    /// write. yq finds the target of `tag =`, `style =` and `anchor =` after it has evaluated the
    /// right side, so a stage of the filter (`top`) has nothing to hold for them.
    fn hold_target(&mut self, target: &Expr, slot: MetaSlot, top: bool) -> Option<bool> {
        let Some(doc) = self.doc else {
            return Some(false);
        };
        if top && matches!(slot, MetaSlot::Tag | MetaSlot::Style) {
            return Some(false);
        }
        let path = path_below(&self.at, target);
        // A new anchor on an alias, or on what one names, would break the alias.
        if matches!(slot, MetaSlot::Anchor | MetaSlot::Alias) && touches_shared_node(&path, doc) {
            return None;
        }
        if top && slot == MetaSlot::Anchor {
            return Some(false);
        }
        if !is_path(target) {
            return self.hold_parts(target, doc);
        }
        let place = Place::new(path, doc)?;
        let length_sensitive = is_length_sensitive(target);
        let creates = !place.exists(doc);
        if creates && length_sensitive {
            return None;
        }
        self.earlier.push(Earlier {
            place,
            live: true,
            length_sensitive,
        });
        Some(creates)
    }

    /// [`Self::hold_target`] for the paths of a comma, or for one narrowed by `select`. A `select` is
    /// read before the write in yq and after it here, so nothing may be written where it reads.
    fn hold_parts(&mut self, target: &Expr, doc: &OwnedValue) -> Option<bool> {
        let mut parts = Vec::new();
        if !push_target_parts(target, &mut parts) || !parts.iter().all(|part| part.by_value) {
            return None;
        }
        let mut creates = false;
        for part in &parts {
            let place = Place::new(path_below(&self.at, &part.read), doc)?;
            if !place.exists(doc) {
                return None;
            }
            creates |= !Place::new(path_below(&self.at, &part.path), doc)?.exists(doc);
            self.earlier.push(Earlier {
                place,
                live: !part.narrowed,
                length_sensitive: is_length_sensitive(&part.read),
            });
        }
        // The checks on what the target creates look at one place.
        (!creates || parts.len() == 1).then_some(creates)
    }

    /// Whether lifting a metadata write at `self.earlier[target_idx]` would alter an earlier read
    /// in the same stage.
    fn meta_conflicts_earlier(&self, target_idx: usize, creates: bool) -> bool {
        let Some(doc) = self.doc else {
            return false;
        };
        let target = &self.earlier[target_idx].place;
        self.earlier[..target_idx].iter().any(|read| {
            (!read.live
                && (target.overlaps(&read.place) || target.shares_node_with(&read.place, doc)))
                || (creates
                    && (!read.place.exists(doc)
                        || (read.length_sensitive
                            && (target.same_container(&read.place)
                                || target.shares_node_with(&read.place, doc)))))
        })
    }

    /// Whether `expr` answers the same before `self.earlier[target_idx]` creates a missing key or
    /// pads a list as after it.
    fn ignores_creation(&self, expr: &Expr, target_idx: usize, doc: &OwnedValue) -> bool {
        reads_no_input(expr)
            || (!matches!(unwrap_paren(expr), Expr::Identity)
                && is_fixed_path(expr)
                && Place::new(path_below(&self.at, expr), doc).is_some_and(|place| {
                    place.exists(doc) && !place.overlaps(&self.earlier[target_idx].place)
                }))
    }

    /// Whether lifted `write` produces the same document before `self.earlier[target_idx]` creates
    /// a missing key or pads a list as after it.
    fn write_ignores_creation(&self, write: &Expr, target_idx: usize, doc: &OwnedValue) -> bool {
        let target = &self.earlier[target_idx].place;
        if any_subexpr(write, &mut from_the_end)
            && write_target_path(write)
                .and_then(|path| Place::new(path_below(&self.at, &path), doc))
                .is_none_or(|at| at.same_container(target) || at.shares_node_with(target, doc))
        {
            return false;
        }
        match unwrap_paren(write) {
            Expr::Assign { value, .. } | Expr::CompoundAssign { value, .. } => {
                self.ignores_creation(value, target_idx, doc)
            }
            Expr::MetaAssign { target, value, .. } => {
                self.ignores_creation(target, target_idx, doc)
                    && self.ignores_creation(value, target_idx, doc)
            }
            Expr::Builtin(Builtin::Del(_)) => true,
            _ => false,
        }
    }

    /// [`Self::lift`] of a metadata write in the `body` of an embedded `source as $var`, which goes
    /// in front with the write in its right side. The binding is dropped, so nothing may read it.
    fn lift_bound<S: EvalSemantics>(
        &mut self,
        source: &Expr,
        var: &str,
        body: &Expr,
        seen: bool,
    ) -> Option<Lifted> {
        // The body has to run exactly once.
        let source = unwrap_paren(source);
        let single = matches!(source, Expr::Literal(_))
            || (is_fixed_path(source)
                && self.doc.is_none_or(|doc| {
                    Place::new(path_below(&self.at, source), doc)
                        .is_some_and(|place| place.exists(doc))
                }));
        let mut bound = |e: &Expr| matches!(e, Expr::Var(name) if name == var);
        if !single || !any_subexpr(body, &mut is_meta_assign) || any_subexpr(body, &mut bound) {
            return None;
        }
        self.lift::<S>(body, seen)
            .filter(|(writes, _)| !writes.is_empty())
    }

    /// The writes that the right side of `path =` or `path op=` makes where a metadata write is one
    /// of them, for in front of the assignment.
    fn lift_assign_meta<S: EvalSemantics>(
        &mut self,
        path: &Expr,
        value: &mut Expr,
        reads_target: bool,
    ) -> Option<Vec<Expr>> {
        // yq evaluates the right side once for each target.
        if !is_path(path) || any_subexpr(path, &mut |e| matches!(e, Expr::Iterate)) {
            return None;
        }
        let held = self.earlier.len();
        if reads_target {
            self.hold(path, false)?;
        }
        let target_idx = self.earlier.len();
        // yq finds the target first, as for a comment.
        let slot = MetaSlot::LineComment;
        let found = self.lift_meta_assign::<S>(path, slot, value, true, target_idx);
        self.earlier.truncate(held);
        let (writes, _) = found?;
        let Some(doc) = self.doc else {
            return Some(writes);
        };
        let place = |path: &Expr| Place::new(path_below(&self.at, path), doc);
        // An assignment does not take over the metadata of the node it reads, nor drop the target's.
        let mut nodes = Vec::from([place(path)?]);
        if !reads_no_input(value) {
            if !is_path(value) {
                return None;
            }
            nodes.push(place(value)?);
        }
        writes
            .iter()
            .filter_map(|write| match unwrap_paren(write) {
                Expr::MetaAssign { target, .. } => Some(target),
                _ => None,
            })
            .all(|target| {
                place(target).is_some_and(|at| {
                    nodes
                        .iter()
                        .all(|node| !at.overlaps(node) && !at.shares_node_with(node, doc))
                })
            })
            .then_some(writes)
    }

    /// `target line_comment = (writes | "c")` with the comment set first, as yq finds the target of a
    /// comment before it evaluates the right side. It sets the comment after, so the writes have to
    /// leave the nodes that `target` names in their places.
    fn comment_first(&self, target: &Expr, slot: MetaSlot, value: &Expr) -> Option<Lifted> {
        let doc = self.doc?;
        let (nav, writes, rest) = leading_writes(value, is_step)?;
        if !nav.is_empty()
            || matches!(
                slot,
                MetaSlot::Tag | MetaSlot::Style | MetaSlot::Anchor | MetaSlot::Alias
            )
        {
            return None;
        }
        let place = |path: &Expr| Place::new(path_below(&self.at, path), doc);
        let text = if rest.is_empty() {
            // The text is that of the input itself, and a collection has none.
            if place(&Expr::Identity)?.is_scalar(doc, false) {
                return None;
            }
            Expr::Literal(Literal::String("".into()))
        } else {
            // `.s[1]` is two stages.
            flatten_components(cloned(&rest))
        };
        // One scalar that is there.
        let scalar =
            |expr: &Expr| place(expr).filter(|at| is_fixed_path(expr) && at.is_scalar(doc, false));
        let mut parts = Vec::new();
        // `None` where the target does not say which nodes it may name.
        let targets: Option<Vec<Place>> = if push_target_parts(target, &mut parts) {
            parts.iter().map(|part| place(&part.path)).collect()
        } else {
            None
        };
        let literal_text = matches!(text, Expr::Literal(_));
        // Writes that change what a later one finds run in their own order, so they may be made
        // after the comment where every one of them leaves a plain path's nodes in place.
        let mut may_interact =
            literal_text && is_path(target) && place(target).is_some_and(|at| at.lands(doc));
        let mut interact = false;
        let mut places: Vec<(&Expr, Place)> = vec_with_capacity(writes.len());
        for &write in &writes {
            let at = place(&write_target_path(write)?)?;
            // What is written, and whether it is computed from what is there.
            let (value, updates) = match write {
                Expr::Assign { value, .. } => (Some(unwrap_paren(value)), false),
                // A string divided by a string is a list.
                Expr::CompoundAssign { op, value, .. } if !matches!(op, AssignOp::Div) => {
                    (Some(unwrap_paren(value)), true)
                }
                Expr::Update { filter, .. } => (Some(unwrap_paren(filter)), true),
                Expr::Builtin(Builtin::Del(_)) => (None, false),
                _ => return None,
            };
            if !at.lands(doc)
                || shifts_a_shared_node(write, &at, doc)
                // yq does not create a key again that an earlier write removed.
                || (value.is_some()
                    && places
                        .iter()
                        .any(|(first, other)| at.is_under_removed_key(first, other)))
            {
                return None;
            }
            interact |= places.iter().any(|(first, other)| {
                !keeps(first, other, &at, doc) || !keeps(write, &at, other, doc)
            });
            let leaves = |node: &Place| {
                keeps(write, &at, node, doc)
                    && !(value.is_some() && at.exists(doc) && at.overlaps(node))
            };
            let leaves_targets = targets
                .as_ref()
                .is_some_and(|targets| targets.iter().all(leaves));
            may_interact &= leaves_targets && !updates && value.is_none_or(reads_no_input);
            // The node that is written.
            let own = |expr: &Expr| {
                if matches!(write, Expr::Update { .. }) {
                    matches!(expr, Expr::Identity)
                } else {
                    scalar(expr).is_some_and(|read| read.overlaps(&at))
                }
            };
            // A scalar written over a scalar leaves every node, and its comments, in place, and so
            // does the removal of a mapping key for the nodes that are left.
            let in_place = !at.shares_node_with(&at, doc)
                && match value {
                    Some(value) => at.is_scalar(doc, true) && computes_scalar(value, &own),
                    None => !at.removes_list_item(write),
                };
            if !in_place {
                if updates {
                    return None;
                }
                let targets = targets.as_ref()?;
                // What is assigned may not be a node that gets the comment.
                let assignable = value.is_none_or(|value| {
                    reads_no_input(value)
                        || (writes.len() == 1
                            && scalar(value).is_some_and(|read| {
                                !read.shares_node_with(&read, doc)
                                    && !targets.iter().any(|node| node.overlaps(&read))
                            }))
                });
                if !assignable || !leaves_targets {
                    return None;
                }
            }
            places.push((write, at));
        }
        let same_text = literal_text
            || scalar(&text).is_some_and(|read| {
                places
                    .iter()
                    .all(|(write, at)| !at.overlaps(&read) && keeps(write, at, &read, doc))
            });
        if !same_text || (interact && !may_interact) {
            return None;
        }
        let comment = Expr::MetaAssign {
            target: Box::new(target.clone()),
            slot,
            value: Box::new(text),
            is_update: false,
        };
        let writes = writes.into_iter().map(without_missing_keys).collect();
        Some((Vec::from([comment]), flatten_components(writes)))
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
            Expr::Pipe(stages)
                if stages.len() >= 2
                    && matches!(
                        stages.last().map(unwrap_paren),
                        Some(
                            Expr::Builtin(Builtin::ToString)
                                | Expr::Format(FormatType::Yaml | FormatType::YqYaml(_))
                        )
                    ) =>
            {
                self.hold(
                    &flatten_components(stages[..stages.len() - 1].to_vec()),
                    false,
                )
            }
            _ if is_path(expr) => {
                if let Some(doc) = self.doc {
                    let place = Place::new(path_below(&self.at, expr), doc)?;
                    self.earlier.push(Earlier {
                        place,
                        live,
                        length_sensitive: is_length_sensitive(expr),
                    });
                }
                Some(())
            }
            _ => None,
        }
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

/// Whether which nodes `path` names depends on how long a list is.
fn is_length_sensitive(path: &Expr) -> bool {
    any_subexpr(path, &mut |e| matches!(e, Expr::Iterate) || from_the_end(e))
}

/// One path of a metadata write's target.
struct TargetPart {
    /// The path up to its first `select`, which holds all that the conditions read.
    read: Expr,
    /// The path without its `select`s.
    path: Expr,
    narrowed: bool,
    /// Whether its `select`s read only the value of the node each is given.
    by_value: bool,
}

/// The paths of `target`, a comma of keys, indexes, `[]` and `select`s. Answers `false` for any
/// other target.
fn push_target_parts(target: &Expr, out: &mut Vec<TargetPart>) -> bool {
    if let Expr::Comma(items) = unwrap_paren(target) {
        return items.iter().all(|item| push_target_parts(item, out));
    }
    let mut stages = Vec::new();
    flatten_stages(target, &mut stages);
    let walked = stages.iter().take_while(|stage| is_step(stage)).count();
    let (read, later) = stages.split_at(walked);
    if !later.iter().all(|stage| {
        is_step(stage) || matches!(unwrap_paren(stage), Expr::Builtin(Builtin::Select(_)))
    }) {
        return false;
    }
    out.push(TargetPart {
        read: flatten_components(cloned(read)),
        path: flatten_components(
            stages
                .iter()
                .copied()
                .filter(|stage| is_step(stage))
                .cloned()
                .collect(),
        ),
        narrowed: !later.is_empty(),
        by_value: later.iter().all(|stage| match unwrap_paren(stage) {
            Expr::Builtin(Builtin::Select(cond)) => !reads_yq_position_or_metadata(cond),
            _ => true,
        }),
    });
    true
}

/// Whether `value` is a scalar, or an error, made of literals and of the scalar that `own` accepts.
fn computes_scalar(value: &Expr, own: &dyn Fn(&Expr) -> bool) -> bool {
    match unwrap_paren(value) {
        Expr::Literal(_) => true,
        // A string divided by a string is a list.
        Expr::Arithmetic {
            op, left, right, ..
        } => {
            !matches!(op, ArithOp::Div) && computes_scalar(left, own) && computes_scalar(right, own)
        }
        value => own(value),
    }
}

/// Whether `target` writes itself, or may.
fn writes_in_target(target: &Expr) -> bool {
    any_subexpr(target, &mut |e| {
        write_target_path(e).is_some()
            || matches!(
                e,
                Expr::MetaAssign { .. } | Expr::Builtin(Builtin::EvalExpr(..))
            )
    })
}

/// Whether a metadata write of `slot`, as a stage of the filter, may have a `target` that is not a
/// path. yq finds the target of a tag, a style and an anchor after the right side, as such a stage
/// does, and the target of a comment before it.
fn takes_target(slot: MetaSlot, target: &Expr) -> bool {
    match slot {
        MetaSlot::Tag | MetaSlot::Style | MetaSlot::Anchor => true,
        MetaSlot::Alias => false,
        _ => !writes_in_target(target),
    }
}

/// Whether `expr` is `.`, or keys and indexes from the start only: one node, however long a list is.
fn is_fixed_path(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_stages(expr, &mut stages);
    stages.into_iter().all(|stage| {
        matches!(
            unwrap_paren(stage),
            Expr::Field(_)
                | Expr::Index {
                    idx: 0..,
                    key: None
                }
        )
    })
}

/// Keeps leading navigation in front when lifting inside a metadata write behind it (#9475): the
/// metadata pass refuses a write placed ahead of a navigation stage.
fn lift_under_nav<S: EvalSemantics>(
    expr: &Expr,
    at: &Expr,
    doc: Option<&OwnedValue>,
    top: bool,
) -> Option<Expr> {
    if !top {
        return None;
    }
    let mut stages = Vec::new();
    flatten_stages(expr, &mut stages);
    let walked = stages.iter().take_while(|stage| is_step(stage)).count();
    if walked == 0 || walked == stages.len() {
        return None;
    }
    let (nav, rest) = stages.split_at(walked);
    if !rest.iter().any(|s| any_subexpr(s, &mut is_meta_assign))
        || rest.iter().any(|stage| reads_parent(stage))
    {
        return None;
    }
    let below = path_below(at, &flatten_components(cloned(nav)));
    let tail = run::<S>(&flatten_components(cloned(rest)), &below, doc, true)?;
    if !super::is_alias_sensitive_assign(&tail) {
        return None;
    }
    let mut out = cloned(nav);
    let mut tail_stages = Vec::new();
    flatten_stages(&tail, &mut tail_stages);
    out.extend(tail_stages.into_iter().cloned());
    Some(flatten_components(out))
}

fn advance_doc(at: &Expr, writes: &[Expr], now: &OwnedValue) -> Option<OwnedValue> {
    let write = Expr::Update {
        path: Box::new(at.clone()),
        filter: Box::new(Expr::Pipe(writes.to_vec().into())),
    };
    eval_owned_multi::<YqSemantics>(&write, now)
        .ok()
        .and_then(|mut out| out.pop())
}

fn is_pure_no_op_meta_rhs(
    slot: MetaSlot,
    expr: &Expr,
    at: &Expr,
    doc: Option<&OwnedValue>,
) -> bool {
    match (slot, unwrap_paren(expr)) {
        (_, Expr::Identity) => true,
        (MetaSlot::Style, Expr::Literal(Literal::String(s))) => matches!(
            s.as_ref(),
            "" | "flow" | "double" | "single" | "literal" | "folded" | "tagged"
        ),
        (MetaSlot::Style, _) => false,
        (_, Expr::Literal(_)) => true,
        (
            _,
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            },
        ) => {
            matches!(unwrap_paren(left), Expr::Literal(Literal::String(_)))
                && matches!(unwrap_paren(right), Expr::Literal(Literal::String(_)))
        }
        (_, other) => {
            is_fixed_path(other)
                && doc.is_some_and(|d| {
                    Place::new(path_below(at, other), d).is_some_and(|p| p.exists(d))
                })
        }
    }
}

/// `writes` made at `nav`, lifting metadata writes onto prefixed paths (#9475).
fn under_nav_writes(
    nav: &[&Expr],
    writes: Vec<Expr>,
    at: &Expr,
    doc: Option<&OwnedValue>,
) -> Option<Vec<Expr>> {
    if nav.is_empty() || !writes.iter().any(is_meta_assign) {
        return Some(under(nav, writes));
    }
    let prefix = flatten_components(cloned(nav));
    if doc.is_some_and(|d| Place::new(path_below(at, &prefix), d).is_none_or(|p| !p.exists(d))) {
        return None;
    }
    let single = nav
        .iter()
        .all(|s| !matches!(unwrap_paren(s), Expr::Iterate));
    let (mut out, mut plain) = (Vec::new(), Vec::new());
    for write in writes {
        match unwrap_paren(&write) {
            Expr::MetaAssign {
                target,
                slot,
                value,
                is_update: false,
            } if is_meta_slot(*slot) => {
                out.extend(under(nav, core::mem::take(&mut plain)));
                if any_subexpr(value, &mut reads_parent) || (!reads_no_input(value) && !single) {
                    return None;
                }
                let new_value = if reads_no_input(value) {
                    value.clone()
                } else if matches!(unwrap_paren(value), Expr::Identity) {
                    Box::new(prefix.clone())
                } else {
                    Box::new(Expr::Pipe(
                        Vec::from([prefix.clone(), (**value).clone()]).into(),
                    ))
                };
                out.push(Expr::MetaAssign {
                    target: Box::new(path_below(&prefix, target)),
                    slot: *slot,
                    value: new_value,
                    is_update: false,
                });
            }
            _ => plain.push(write),
        }
    }
    out.extend(under(nav, plain));
    Some(out)
}

const fn is_meta_slot(slot: MetaSlot) -> bool {
    !matches!(slot, MetaSlot::KeyName | MetaSlot::Explode)
}

fn is_meta_assign(expr: &Expr) -> bool {
    matches!(
        unwrap_paren(expr),
        Expr::MetaAssign {
            slot,
            is_update: false,
            ..
        } if is_meta_slot(*slot)
    )
}

fn has_meta_stage(body: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_stages(body, &mut stages);
    stages.into_iter().any(is_meta_assign)
}

const fn from_the_end(expr: &Expr) -> bool {
    matches!(expr, Expr::Index { idx: ..0, .. })
}

fn deletes_root(stage: &Expr) -> bool {
    let Expr::Builtin(Builtin::Del(target)) = unwrap_paren(stage) else {
        return false;
    };
    let mut stages = Vec::new();
    flatten_stages(target, &mut stages);
    stages.is_empty()
}

fn cloned(stages: &[&Expr]) -> Vec<Expr> {
    stages.iter().copied().cloned().collect()
}

/// `writes` made at the nodes that `nav` finds.
fn under(nav: &[&Expr], writes: Vec<Expr>) -> Vec<Expr> {
    if nav.is_empty() || writes.is_empty() {
        return writes;
    }
    let prefix = flatten_components(cloned(nav));
    if let [write] = writes.as_slice() {
        if let Expr::MetaAssign {
            target,
            slot: MetaSlot::Explode,
            value,
            is_update,
        } = unwrap_paren(write)
        {
            return Vec::from([Expr::MetaAssign {
                target: Box::new(path_below(&prefix, target)),
                slot: MetaSlot::Explode,
                value: value.clone(),
                is_update: *is_update,
            }]);
        }
    }
    let write = Expr::Update {
        path: Box::new(prefix),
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
