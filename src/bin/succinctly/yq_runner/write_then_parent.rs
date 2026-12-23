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
    /// another, or `setpath` would reach more than one node, which yq refuses and the ordinary
    /// route does too (#9096).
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
        let mut seen = std::collections::BTreeSet::new();
        let Some(mut targets) = paths
            .iter()
            .map(|(path, _)| {
                (path_spells_a_node(doc, path) && seen.insert(format!("{path:?}")))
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

/// Whether `path`, a `path` result, names the same node of `doc` when spelled as a navigation: a
/// string is a mapping's key and an integer a sequence's index. yq reports the key `0x1F` as the
/// integer 31, which `.[31]` does not find there, and would write as a new key.
fn path_spells_a_node(doc: &OwnedValue, path: &OwnedValue) -> bool {
    let Some(components) = path.as_array() else {
        return false;
    };
    let mut at = doc;
    for component in components {
        let next = if let Some(fields) = at.as_object() {
            component.as_str().and_then(|key| fields.get(key))
        } else {
            at.as_array()
                .and_then(|items| items.get(usize::try_from(component.as_i64()?).ok()?))
        };
        let Some(next) = next else {
            return false;
        };
        at = next;
    }
    true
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
                    | Expr::Builtin(Builtin::Recurse | Builtin::RecurseDown | Builtin::RecurseF(_))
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
