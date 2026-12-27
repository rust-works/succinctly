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
