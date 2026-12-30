//! Splitting off a program that writes below a node and then reads its `parent`.

use super::*;

/// `NAV | WRITE... | REST`, where `REST` reads `parent` (#9102). yq writes in place, so `parent` of
/// any written node shows every write; here the node's ancestors are the ones from before the
/// write. So the writes go into the whole document first, `(NAV) |= (WRITE | ...)`, and
/// `NAV | REST` reads what they leave.
pub(super) struct WriteThenParent<'e> {
    /// Fields, indexes and `.[]`, which select the same positions after the write, and `select`,
    /// which may not: it is resolved to the positions it picks before the write (#9110).
    pub(super) nav: Vec<&'e Expr>,
    pub(super) writes: Vec<&'e Expr>,
    pub(super) rest: Vec<&'e Expr>,
}

impl WriteThenParent<'_> {
    /// The navigation to the written nodes, or `None` to leave the filter as it is: a `select`
    /// picked nothing, a node is at a key that no navigation spells or at the same path as
    /// another, a node does not exist yet and [`Self::may_create`] says no, or `setpath` would reach
    /// more than one node, which yq refuses and the ordinary route does too (#9096).
    pub(super) fn target<W: AsRef<[u64]> + Clone>(
        &self,
        cursor: YamlCursor<'_, W>,
        sink: &mut ErrorSink,
    ) -> Result<Option<Expr>> {
        let sets_path = self
            .writes
            .iter()
            .any(|stage| matches!(strip_parens(stage), Expr::Builtin(Builtin::SetPath(..))));
        let selects = self.nav.iter().any(|stage| is_select_stage(stage));
        if !sets_path && !selects {
            return Ok(Some(pipe_of(&self.nav)));
        }
        let path = Expr::Builtin(Builtin::PathNoArg);
        let listed: Vec<&Expr> = self.nav.iter().copied().chain([&path]).collect();
        let paths = eval_write_on_state(&None, cursor, &pipe_of(&listed), sink)?;
        if !selects {
            // Without a `select` the navigation selects the same positions after the write, so the
            // paths only say how many nodes `setpath` would reach; a node that does not exist yet
            // (`.a.nope | setpath(["q"]; 1)`) is written by its own navigation all the same.
            return Ok((paths.len() <= 1).then(|| pipe_of(&self.nav)));
        }
        let docs = eval_write_on_state(&None, cursor, &Expr::Identity, sink)?;
        let Some((doc, _)) = docs.first() else {
            return Ok(None);
        };
        let Some(spelled) = paths
            .iter()
            .map(|(path, _)| path_spells(doc, path))
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        if spelled.iter().any(|at| matches!(at, Spelled::Missing))
            && !self.may_create(cursor, sink)?
        {
            return Ok(None);
        }
        let mut seen = std::collections::BTreeSet::new();
        let Some(mut targets) = paths
            .iter()
            .map(|(path, _)| {
                seen.insert(format!("{path:?}"))
                    .then(|| path_as_navigation(path))
                    .flatten()
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        Ok(match targets.len() {
            0 => None,
            1 => targets.pop(),
            _ if sets_path => None,
            _ => Some(Expr::Comma(targets)),
        })
    }

    /// Whether a node that the document lacks may be a target (`.a.nope | select(true)`). yq creates
    /// it before it asks the `select`, so the conditions have to be ones that read the same on our
    /// document, without it ([`reads_the_same_on_missing`]). One that reads a field may do so only
    /// where every node it is asked of is a mapping: a read of `.["q"]` turns a null node into a
    /// mapping in yq, `.q` does not, and the two parse to the same expression. A document with
    /// merge keys is left alone: the write expands them.
    fn may_create<W: AsRef<[u64]> + Clone>(
        &self,
        cursor: YamlCursor<'_, W>,
        sink: &mut ErrorSink,
    ) -> Result<bool> {
        if succinctly::yaml::may_hold_merge_keys(cursor) {
            return Ok(false);
        }
        for (at, stage) in self.nav.iter().enumerate() {
            let Expr::Builtin(Builtin::Select(cond)) = strip_parens(stage) else {
                continue;
            };
            if reads_the_same_on_missing(cond, false) {
                continue;
            }
            if !reads_the_same_on_missing(cond, true) {
                return Ok(false);
            }
            let asked = match &self.nav[..at] {
                [] => Expr::Identity,
                before => pipe_of(before),
            };
            let nodes = eval_write_on_state(&None, cursor, &asked, sink)?;
            if !nodes.iter().all(|(node, _)| node.as_object().is_some()) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The program with each write made from the root, before the navigation, for a document with
    /// aliases (#9110): `.l[0] | .p = 9 | parent` as `.l[0].p = 9 | .l[0] | parent`. A `select` is
    /// resolved first, and each write then made on every node it picked, as yq runs one stage over
    /// all of them.
    ///
    /// `None` leaves the filter as it is. The rewrite reads the written document back from its text,
    /// so this takes only what was checked against yq: keys, plain indexes and `.[]`; a `select` of
    /// the conditions [`reads_the_same_on_missing`] takes that asks no alias; the writes of
    /// [`is_plain_write`]; and nothing but `parent` after them, whose answer is the point of it. Not
    /// in a document with merge keys: a write there expands them, which can put a merged value in
    /// place of a mapping's own (#9310).
    pub(super) fn written_first<W: AsRef<[u64]> + Clone>(
        &self,
        cursor: YamlCursor<'_, W>,
    ) -> Result<Option<Expr>> {
        let plain_nav = |stage: &Expr| match strip_parens(stage) {
            Expr::Iterate => true,
            Expr::Builtin(Builtin::Select(cond)) => reads_the_same_on_missing(cond, true),
            step => is_plain_step(step),
        };
        let climbs = |stage: &Expr| match strip_parens(stage) {
            Expr::Builtin(Builtin::Parent) => true,
            Expr::Builtin(Builtin::ParentN(n)) => climbs_or_is_root(n),
            _ => false,
        };
        if !self.nav.iter().all(|stage| plain_nav(stage))
            || !self.writes.iter().all(|stage| is_plain_write(stage))
            || !self.rest.iter().all(|stage| climbs(stage))
            || succinctly::yaml::may_hold_merge_keys(cursor)
            || !aliases_expand_within_bounds(&cursor)
        {
            return Ok(None);
        }
        let target = if self.nav.iter().any(|stage| is_select_stage(stage)) {
            if self.selects_by_alias(cursor) {
                return Ok(None);
            }
            let mut scratch = ErrorSink::silent();
            let target = self.target(cursor, &mut scratch)?;
            target.filter(|_| scratch.report_count() == 0 && scratch.halted().is_none())
        } else {
            Some(pipe_of(&self.nav))
        };
        Ok(target.and_then(|target| self.writes_from_root(cursor, target)))
    }

    /// [`Self::written_first`] once `target` leads to the written nodes. `None` as well for
    ///
    /// - more than 16 nodes, as each write goes over the document once for each;
    /// - a `del` below a node that is no mapping or sequence, which yq may turn into one;
    /// - an update of an alias itself from its own value (`.b += 1`), which yq drops;
    /// - an index after `.[]`, where yq writes the key `0` into a mapping and ours may refuse it.
    fn writes_from_root<W: AsRef<[u64]> + Clone>(
        &self,
        cursor: YamlCursor<'_, W>,
        target: Expr,
    ) -> Option<Expr> {
        const MOST_NODES: usize = 16;
        let steps_of = |node: &Expr| {
            let mut steps = Vec::new();
            flatten_plain_pipe(node, &mut steps);
            steps.into_iter().cloned().collect::<Vec<Expr>>()
        };
        let nodes: Vec<Vec<Expr>> = match &target {
            Expr::Comma(nodes) if nodes.len() > MOST_NODES => return None,
            Expr::Comma(nodes) => nodes.iter().map(steps_of).collect(),
            one => vec![steps_of(one)],
        };
        let mut stages = Vec::with_capacity(self.writes.len() * nodes.len() + self.rest.len() + 1);
        for write in &self.writes {
            for nav in &nodes {
                let may_del =
                    || reaches_containers(&pipe_of(&nav.iter().collect::<Vec<_>>()), cursor);
                let moved = write_below_navigation(write, nav, &may_del)?;
                let updated = match &moved {
                    Expr::CompoundAssign { path, .. } => Some(path),
                    Expr::Update { path, filter } if !is_closed_literal(filter) => Some(path),
                    _ => None,
                };
                if updated.is_some_and(|path| leads_to_an_alias(path, cursor))
                    || (nav.iter().any(iterates) && starts_at_an_index(write))
                {
                    return None;
                }
                stages.push(moved);
            }
        }
        stages.push(target);
        stages.extend(self.rest.iter().map(|stage| (*stage).clone()));
        Some(Expr::Pipe(stages.into_iter().collect()))
    }

    /// Whether a `select` of the navigation is asked of an alias, or reads one in its condition: yq
    /// does not follow the alias in every comparison.
    fn selects_by_alias<W: AsRef<[u64]> + Clone>(&self, cursor: YamlCursor<'_, W>) -> bool {
        self.nav.iter().enumerate().any(|(at, stage)| {
            let Expr::Builtin(Builtin::Select(cond)) = strip_parens(stage) else {
                return false;
            };
            let asked = &self.nav[..at];
            let is_alias = |read: Option<&Expr>| {
                let stages: Vec<&Expr> = asked.iter().copied().chain(read).collect();
                !stages.is_empty() && leads_to_an_alias(&pipe_of(&stages), cursor)
            };
            is_alias(None)
                || jq::walk::any_subexpr(cond, &mut |e| {
                    matches!(e, Expr::Field(_)) && is_alias(Some(e))
                })
        })
    }

    /// The write over the whole document, and the reads to run over what it leaves.
    pub(super) fn around(&self, target: Expr) -> (Expr, Expr) {
        let tail: Vec<&Expr> = core::iter::once(&target)
            .chain(self.rest.iter().copied())
            .collect();
        let tail = pipe_of(&tail);
        let write = Expr::Update {
            path: Box::new(target),
            filter: Box::new(pipe_of(&self.writes)),
        };
        (write, tail)
    }
}

/// Whether `n`, of a `parent(n)`, is a literal that climbs (`1`, `2`) or `root`'s `-1`. `parent(0)`
/// is the node itself, and `parent(-3)` can be.
fn climbs_or_is_root(n: &Expr) -> bool {
    let int = |expr: &Expr| match strip_parens(expr) {
        Expr::Literal(Literal::Int(n) | Literal::NumberLiteral(NumberRepr::Int(n), _)) => Some(*n),
        _ => None,
    };
    match strip_parens(n) {
        Expr::Negate(inner) => int(inner) == Some(1),
        n => int(n).is_some_and(|n| n > 0 || n == -1),
    }
}

/// Whether `step` is a key or an index written in the usual way. Not `<<`, whose write changes the
/// merge.
fn is_plain_step(step: &Expr) -> bool {
    match strip_parens(step) {
        Expr::Field(name) => name != "<<",
        Expr::Index { key, .. } => key.is_none(),
        _ => false,
    }
}

/// Whether `stage` writes a literal, or an update that does not write itself, to one node below the
/// one it stands at, or deletes one there (#9110).
fn is_plain_write(stage: &Expr) -> bool {
    let plain_value = match strip_parens(stage) {
        Expr::Assign { value, .. } | Expr::CompoundAssign { value, .. } => is_closed_literal(value),
        Expr::Update { filter, .. } => !holds_write(filter),
        _ => true,
    };
    plain_value
        && written_path(stage).is_some_and(|path| {
            let mut steps = Vec::new();
            flatten_plain_pipe(path, &mut steps);
            steps.iter().all(|step| is_plain_step(step))
        })
}

/// Whether the path `stage` writes to starts at an index (`.[0] = 9`).
fn starts_at_an_index(stage: &Expr) -> bool {
    written_path(stage).is_some_and(|path| {
        let mut steps = Vec::new();
        flatten_plain_pipe(path, &mut steps);
        steps
            .first()
            .is_some_and(|step| matches!(strip_parens(step), Expr::Index { .. }))
    })
}

/// Whether `cond`, of a `select`, holds for a node that yq has just created where it holds for the
/// `null` we read there. yq's own answers are uneven (`.q | not` and `[.q] | length == 1` do not
/// hold, `. >= .q` does not, `.q == null` does), so this is the part checked against it: literals,
/// `==` and `!=` of a literal with the node or its `length`, `tag` or `type`, and `and` and `or` of
/// those. With `fields` also a comparison with one field of the node, which is for a mapping only.
/// Never an index (`.[0]`), which pads or creates a sequence in yq, or a longer path: `.q["r"]`
/// turns a null `q` into a mapping.
fn reads_the_same_on_missing(cond: &Expr, fields: bool) -> bool {
    let plain_read = |side: &Expr| match strip_parens(side) {
        Expr::Identity
        | Expr::Literal(_)
        | Expr::Builtin(Builtin::Length | Builtin::Tag | Builtin::Type) => true,
        Expr::Field(_) => fields,
        _ => false,
    };
    let literal = |side: &Expr| matches!(strip_parens(side), Expr::Literal(_));
    match strip_parens(cond) {
        Expr::Literal(_) => true,
        Expr::And(left, right) | Expr::Or(left, right) => {
            reads_the_same_on_missing(left, fields) && reads_the_same_on_missing(right, fields)
        }
        Expr::Compare {
            op: jq::CompareOp::Eq | jq::CompareOp::Ne,
            left,
            right,
        } => (literal(left) && plain_read(right)) || (literal(right) && plain_read(left)),
        _ => false,
    }
}

/// What a `path` result stands for in a document, spelled as a navigation ([`path_spells`]).
enum Spelled {
    /// A node of the document.
    Node,
    /// A node that the document lacks, which a write by that navigation creates.
    Missing,
}

/// What `path`, a `path` result, names in `doc` when spelled as a navigation, or `None` if that may
/// be another node than the path's own: a string is a mapping's key and an integer a sequence's
/// index. yq reports the key `0x1F` as the integer 31, which `.[31]` does not find there, and would
/// write as a new key. Below a `null` or a missing node there is no such key.
fn path_spells(doc: &OwnedValue, path: &OwnedValue) -> Option<Spelled> {
    let mut at = Some(doc);
    for component in path.as_array()? {
        let index = || usize::try_from(component.as_i64()?).ok();
        at = match at.filter(|node| !node.is_null()) {
            None => {
                if component.as_str().is_none() {
                    index()?;
                }
                None
            }
            Some(node) => {
                if let Some(fields) = node.as_object() {
                    fields.get(component.as_str()?)
                } else {
                    node.as_array()?.get(index()?)
                }
            }
        };
    }
    Some(if at.is_some() {
        Spelled::Node
    } else {
        Spelled::Missing
    })
}

/// The navigation that `path`, a `path` result, spells: `.a[0]` for `["a", 0]`.
fn path_as_navigation(path: &OwnedValue) -> Option<Expr> {
    let OwnedValue::Array(components) = path else {
        return None;
    };
    let steps = components
        .iter()
        .map(|component| match component {
            OwnedValue::String(key) => Some(Expr::Field(key.to_string())),
            other => Some(Expr::Index {
                idx: other.as_i64()?,
                key: None,
            }),
        })
        .collect::<Option<Vec<_>>>()?;
    let steps: Vec<&Expr> = steps.iter().collect();
    (!steps.is_empty()).then(|| pipe_of(&steps))
}

fn is_select_stage(stage: &Expr) -> bool {
    matches!(strip_parens(stage), Expr::Builtin(Builtin::Select(_)))
}

/// `expr` as a [`WriteThenParent`]. A write that asks its node where it stands (`.x = key`) is left
/// alone, as is a `del` that could remove the node itself (`del(.)`, `del(select(..))`). So is a
/// filter that reads where in the source a node is (`line`, `filename`): the written document is
/// read back from its own text, where those differ.
pub(super) fn split_write_then_parent(expr: &Expr) -> Option<WriteThenParent<'_>> {
    let reads_source_position = jq::walk::contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::Line
                | Builtin::Column
                | Builtin::DocumentIndex
                | Builtin::FileIndex
                | Builtin::Filename
                | Builtin::InputLineNumber
                | Builtin::AtOffset(_)
                | Builtin::AtPosition(..)
        )
    });
    if reads_source_position {
        return None;
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    fn navigates(stage: &Expr) -> bool {
        match strip_parens(stage) {
            Expr::Iterate | Expr::Index { .. } => true,
            Expr::Optional(inner) => navigates(inner),
            other => static_nav_steps(other).is_some_and(|steps| !steps.is_empty()),
        }
    }
    let writes = |stage: &Expr| {
        let written = match strip_parens(stage) {
            Expr::Assign { .. }
            | Expr::Update { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
            | Expr::Builtin(Builtin::SetPath(..) | Builtin::SortKeys(_)) => true,
            Expr::Builtin(Builtin::Del(path)) => {
                let mut targets = Vec::new();
                flatten_plain_pipe(path, &mut targets);
                targets.iter().all(|target| navigates(target))
            }
            _ => false,
        };
        written && !reads_node_context(stage)
    };
    let nav = stages
        .iter()
        .take_while(|stage| navigates(stage) || is_select_stage(stage))
        .count();
    let end = nav
        + stages[nav..]
            .iter()
            .take_while(|stage| writes(stage))
            .count();
    let reads_parent = stages[end..].iter().any(|stage| {
        jq::walk::contains_builtin(stage, |b| {
            matches!(b, Builtin::Parent | Builtin::ParentN(_))
        })
    });
    if !stages[..nav].iter().any(|stage| navigates(stage)) || end == nav || !reads_parent {
        return None;
    }
    Some(WriteThenParent {
        nav: stages[..nav].to_vec(),
        writes: stages[nav..end].to_vec(),
        rest: stages[end..].to_vec(),
    })
}

/// The top-level pipe stages of `expr`, looking through parenthesised pipes only.
pub(super) fn flatten_plain_pipe<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Pipe(stages) => stages.iter().for_each(|s| flatten_plain_pipe(s, out)),
        Expr::Paren(inner) if matches!(strip_parens(inner), Expr::Pipe(_)) => {
            flatten_plain_pipe(strip_parens(inner), out);
        }
        other => out.push(other),
    }
}

/// `parts` as one expression: the stage itself, or the pipe of them.
pub(super) fn pipe_of(parts: &[&Expr]) -> Expr {
    match parts {
        [one] => (*one).clone(),
        many => Expr::Pipe(many.iter().map(|e| (*e).clone()).collect()),
    }
}

/// Whether `expr` is a pipe of writes to the document followed by stages that only read it
/// (`.a.p = 2 | [.b]`, `.[0].p = 2 | .[1:]`), a shape [`is_alias_sensitive_assign`] refuses because
/// its result is not the document (#8774). The writes still have to see which positions share a
/// node, or an alias is read back with the value from before them. The evaluator's own redirect does
/// that whatever their paths are (#9295), with two exceptions that keep another route:
///
/// - A path that descends with `..` reaches a shared node once for each alias in our copy of the
///   document and only once in yq (`(.. | select(tag == "!!int")) |= . + 1 | [.a]`).
/// - A last write that deletes a list item, after none but writes at one fixed position each
///   (`.a.p = 2 | del(.a.l[0]) | [.a, .b]`): [`evaluate_alias_write_remainder`] gets those right
///   and also keeps the marks of what is read.
pub(super) fn writes_before_reads(expr: &Expr) -> bool {
    fn descends(path: &Expr) -> bool {
        jq::walk::any_subexpr(path, &mut |e| {
            matches!(
                e,
                Expr::RecursiveDescent
                    | Expr::RecursiveDescentWithKeys
                    | Expr::Builtin(
                        Builtin::Recurse
                            | Builtin::RecurseDown
                            | Builtin::RecurseF(_)
                            | Builtin::RecurseCond(..),
                    )
            )
        })
    }
    fn deletes_list_item(stage: &Expr) -> bool {
        fn names_one(path: &Expr) -> bool {
            match path {
                Expr::Index { .. } => true,
                Expr::Paren(inner) | Expr::Optional(inner) => names_one(inner),
                Expr::Comma(items) => items.iter().any(names_one),
                Expr::Pipe(stages) => stages.last().is_some_and(names_one),
                _ => false,
            }
        }
        matches!(stage, Expr::Builtin(Builtin::Del(path)) if names_one(path))
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let Some(last) = stages.iter().rposition(|stage| !only_reads(stage)) else {
        return false;
    };
    if last + 1 == stages.len() {
        return false;
    }
    let mut all_fixed = true;
    for (at, stage) in stages[..=last].iter().enumerate() {
        let (path, body_writes) = match strip_parens(stage) {
            Expr::Identity => continue,
            Expr::Update { path, filter } => (path, holds_write(filter)),
            Expr::Assign { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::AlternativeAssign { path, .. }
            | Expr::Builtin(Builtin::Del(path)) => (path, false),
            Expr::MetaAssign { target, .. } => (target, false),
            _ => return false,
        };
        if descends(path) {
            return false;
        }
        all_fixed &= at == last || (!body_writes && static_nav_steps(path).is_some());
    }
    !(all_fixed && deletes_list_item(strip_parens(stages[last])))
}

/// Whether no write in `targets` moves or replaces what `groups` records, so that copying each
/// anchor's new value to its aliases by position is right: none writes where an alias stands or
/// above one, and none replaces a node that holds an anchor below it (yq's aliases keep the old
/// node there). A target through an alias is checked where the redirect moves it, too.
pub(super) fn writes_leave_aliases_in_place(
    targets: &[Vec<OwnedValue>],
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> bool {
    let in_place = |path: &[OwnedValue]| {
        !groups.iter().any(|(anchor, aliases)| {
            (path.len() < anchor.len() && path_starts_with(anchor, path))
                || aliases.iter().any(|alias| path_starts_with(alias, path))
        })
    };
    let hops = groups
        .iter()
        .map(|(_, aliases)| aliases.len())
        .sum::<usize>()
        + 1;
    targets.iter().all(|target| {
        let mut path = target.clone();
        for _ in 0..hops {
            if !in_place(&path) {
                return false;
            }
            let through = (1..path.len()).find_map(|cut| {
                let (anchor, _) = groups
                    .iter()
                    .find(|(_, aliases)| aliases.iter().any(|a| path_eq(a, &path[..cut])))?;
                Some(anchor.iter().chain(&path[cut..]).cloned().collect())
            });
            match through {
                Some(moved) => path = moved,
                None => return true,
            }
        }
        // A cycle of aliases.
        false
    })
}
