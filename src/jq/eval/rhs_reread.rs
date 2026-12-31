//! yq reads the right side of `=` and `op=` again for every target (#9395).
//!
//! yq's `assignUpdateOperator` runs its right side inside the loop over the targets, so it sees
//! what the writes before it left: `.l[] = .l[0] + 1` over `l: [1, 2, 3]` writes `[2, 3, 3]`.
//!
//! Reading it again costs an evaluation over the document, which would make every fan-out write
//! quadratic. Almost all of them read something they do not write (`.items[].region = .region`), so
//! this module works out which positions the right side reads and has it read again only after a
//! write that overlaps one of them.
//!
//! Three right sides are still read once: one that reads a node's layout or metadata (`line`,
//! `style`), which the document being written does not carry; one with an effect (`system`); and,
//! for `=`, a plain path to a node that holds a target (`.l[] = .l`), where yq puts the live node
//! inside itself and prints a partly emptied copy.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::{
    alias_identity, unwrap_paren, unwrap_path_component, Builtin, EvalError, EvalEscape, Expr,
    ObjectKey, OwnedValue, StringPart, YqSemantics,
};

/// A value the right side builds from its own earlier answers may double at every target, and yq
/// runs out of memory there. A re-read value past this many nodes and bytes, and past
/// [`MAX_GROWTH`] times the first, is refused.
const MAX_GROWN_SIZE: usize = 1 << 22;
/// See [`MAX_GROWN_SIZE`].
const MAX_GROWTH: usize = 1 << 10;

/// One step of a position in the document, as far as its spelling tells.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    /// A member key, or an array position counted from the front by its text.
    Key(String),
    /// Any child: `.[]`, a pattern key, a negative index, a slice.
    Any,
}

impl Step {
    fn of(component: &Expr) -> Self {
        match component {
            Expr::Field(name)
                if !name.contains(['*', '?'])
                    && super::yq_field_name_as_index::<YqSemantics>(name)
                        .is_none_or(|index| index >= 0 && index.to_string() == *name) =>
            {
                Self::Key(name.clone())
            }
            Expr::Index { idx, key: None } if *idx >= 0 => Self::Key(idx.to_string()),
            _ => Self::Any,
        }
    }
}

/// A position the right side reads.
#[derive(Debug, PartialEq, Eq)]
struct Region {
    steps: Vec<Step>,
    /// Only how many children the node has, and their keys, are read (`length`, `keys`), which a
    /// write below it does not change: the targets exist before the right side is read.
    shape: bool,
}

/// Whether one of `a` and `b` may stand at or under the other.
fn overlap(a: &[Step], b: &[Step]) -> bool {
    a.iter()
        .zip(b)
        .all(|(a, b)| a == b || matches!((a, b), (Step::Any, _) | (_, Step::Any)))
}

impl Region {
    fn changed_by(&self, written: &[Step]) -> bool {
        overlap(&self.steps, written) && !(self.shape && written.len() > self.steps.len())
    }
}

/// What `.` is where part of the right side is evaluated.
#[derive(Clone, Debug)]
enum Spot {
    /// A node of the document.
    Node(Vec<Step>),
    /// A computed value. The positions it was made from are recorded already.
    Value,
}

impl Spot {
    fn below(&self, step: Step) -> Self {
        match self {
            Self::Node(steps) => {
                let mut steps = steps.clone();
                steps.push(step);
                Self::Node(steps)
            }
            Self::Value => Self::Value,
        }
    }

    /// Which children the node has is read.
    fn read_shape(&self, out: &mut Vec<Region>) {
        if let Self::Node(steps) = self {
            out.push(Region {
                steps: steps.clone(),
                shape: true,
            });
        }
    }

    /// The whole node is read.
    fn consume(self, out: &mut Vec<Region>) -> Self {
        if let Self::Node(steps) = self {
            out.push(Region {
                steps,
                shape: false,
            });
        }
        Self::Value
    }
}

/// Records in `out` the positions `expr` reads when `.` is `at`, and answers where its outputs
/// stand. Anything not listed reads the whole of `at`, which covers whatever its parts read; what
/// can read outside `at` is excluded before this ([`reads_outside_its_input`]).
fn collect(expr: &Expr, at: &Spot, out: &mut Vec<Region>) -> Spot {
    let mut read = |expr: &Expr| {
        let spot = collect(expr, at, out);
        spot.consume(out);
    };
    match expr {
        Expr::Identity => at.clone(),
        // Bound before the write: the node as it was.
        Expr::Var(_) | Expr::TrackedVar(_) | Expr::DeferredVar(_) => Spot::Value,
        Expr::Field(_) | Expr::Index { key: None, .. } => at.below(Step::of(expr)),
        // How many children there are counts even where none is used (`[.l[] | "q"] | length`).
        Expr::Iterate => {
            at.read_shape(out);
            at.below(Step::Any)
        }
        Expr::Paren(inner) | Expr::Optional(inner) => collect(inner, at, out),
        Expr::Pipe(stages) => stages.iter().fold(at.clone(), |at, stage| {
            let next = collect(stage, &at, out);
            // A stage that drops the node runs only where there is one (`.a.b | "q"`), which the
            // children of the node above it tell.
            if let (Spot::Value, Spot::Node(steps)) = (&next, &at) {
                if let Some((_, above)) = steps.split_last() {
                    Spot::Node(above.to_vec()).read_shape(out);
                }
            }
            next
        }),
        Expr::Builtin(Builtin::Select(cond)) => {
            read(cond);
            at.clone()
        }
        Expr::Builtin(Builtin::Map(body)) => {
            at.read_shape(out);
            collect(body, &at.below(Step::Any), out).consume(out);
            Spot::Value
        }
        Expr::Builtin(Builtin::Length | Builtin::Keys | Builtin::KeysUnsorted) => {
            at.read_shape(out);
            Spot::Value
        }
        Expr::Comma(items) => {
            for item in items {
                read(item);
            }
            Spot::Value
        }
        Expr::Array(inner) | Expr::Negate(inner) => {
            read(inner);
            Spot::Value
        }
        Expr::Arithmetic { left, right, .. }
        | Expr::Compare { left, right, .. }
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Alternative(left, right) => {
            read(left);
            read(right);
            Spot::Value
        }
        Expr::Object(entries)
            if entries
                .iter()
                .all(|entry| !matches!(entry.key, ObjectKey::Bare)) =>
        {
            for entry in entries {
                if let ObjectKey::Expr(key) = &entry.key {
                    read(key);
                }
                read(&entry.value);
            }
            Spot::Value
        }
        Expr::StringInterpolation(parts) => {
            for part in parts {
                if let StringPart::Expr(inner) = part {
                    read(inner);
                }
            }
            Spot::Value
        }
        _ if !crate::jq::walk::reads_ambient_value(expr) => Spot::Value,
        _ => at.clone().consume(out),
    }
}

/// Whether part of `expr` can read the document other than through its input (`parent`, `key`,
/// `path`).
fn reads_outside_its_input(expr: &Expr) -> bool {
    crate::jq::walk::any_subexpr(expr, &mut |part| {
        !matches!(part, Expr::DeferredVar(_)) && crate::jq::walk::node_escapes_own_input(part)
    })
}

/// The positions `value_expr` reads, as [`Region`]s.
fn regions(value_expr: &Expr) -> Vec<Region> {
    regions_if(value_expr, reads_outside_its_input(value_expr))
}

/// [`regions`], given whether `value_expr` reads the document other than through its input.
fn regions_if(value_expr: &Expr, outside: bool) -> Vec<Region> {
    let mut out = Vec::new();
    let root = Spot::Node(Vec::new());
    if outside {
        root.consume(&mut out);
    } else {
        collect(value_expr, &root, &mut out).consume(&mut out);
    }
    out
}

/// The position of the node `expr` names, when it is a plain path.
fn plain_path(expr: &Expr) -> Option<Vec<Step>> {
    fn walk(expr: &Expr, out: &mut Vec<Step>) -> bool {
        match expr {
            Expr::Identity => true,
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, out),
            Expr::Pipe(stages) => stages.iter().all(|stage| walk(stage, out)),
            Expr::Field(_) | Expr::Index { key: None, .. } | Expr::Iterate => {
                out.push(Step::of(expr));
                true
            }
            _ => false,
        }
    }
    let mut steps = Vec::new();
    walk(expr, &mut steps).then_some(steps)
}

/// A resolved target's position.
fn target_steps(path: &Expr) -> Vec<Step> {
    let mut components = Vec::new();
    super::push_path_components(&mut components, path);
    components
        .iter()
        .map(|component| Step::of(unwrap_path_component(component).0))
        .collect()
}

/// Whether `path` still has a `.[]` in it.
fn fans_out(path: &Expr) -> bool {
    let mut components = Vec::new();
    super::push_path_components(&mut components, path);
    components
        .iter()
        .any(|component| matches!(unwrap_path_component(component).0, Expr::Iterate))
}

/// The paths `path` stands for in `doc`, with each `.[]` over an array or object replaced by the
/// children there. One over anything else is kept as written, for the write to answer as it does.
fn each_child(path: &Expr, doc: &OwnedValue) -> Vec<Expr> {
    fn walk(rest: &[Expr], at: Option<&OwnedValue>, prefix: &mut Vec<Expr>, out: &mut Vec<Expr>) {
        let Some((component, below)) = rest.split_first() else {
            out.push(Expr::Pipe(prefix.clone().into()));
            return;
        };
        let mut step = |component: Expr, at: Option<&OwnedValue>| {
            prefix.push(component);
            walk(below, at, prefix, out);
            prefix.pop();
        };
        match (unwrap_path_component(component).0, at) {
            (Expr::Iterate, Some(OwnedValue::Array(items))) => {
                for (idx, item) in items.iter().enumerate() {
                    step(Expr::index(idx as i64), Some(item));
                }
            }
            (Expr::Iterate, Some(OwnedValue::Object(map))) => {
                for (key, item) in map {
                    step(Expr::Field(key.to_string()), Some(item));
                }
            }
            (name, at) => {
                let next = match (name, at) {
                    (Expr::Field(name), Some(OwnedValue::Object(map))) => map.get(name.as_str()),
                    (Expr::Index { idx, key: None }, Some(OwnedValue::Array(items))) => {
                        super::resolve_read_index(&OwnedValue::Int(*idx), items.len())
                            .and_then(|slot| items.get(slot))
                    }
                    _ => None,
                };
                step(component.clone(), next);
            }
        }
    }
    let mut components = Vec::new();
    super::push_path_components(&mut components, path);
    let mut out = Vec::new();
    walk(&components, Some(doc), &mut Vec::new(), &mut out);
    out
}

/// Whether one of `paths` may stand under another: not when all are equally long.
fn may_nest(paths: &[Expr]) -> bool {
    let mut lengths = paths.iter().map(|path| target_steps(path).len());
    let first = lengths.next();
    lengths.any(|length| Some(length) != first)
}

/// How much `value` holds: a node each, and the bytes of its strings and keys.
fn size(value: &OwnedValue) -> usize {
    match value {
        OwnedValue::String(text) => 1 + text.len(),
        OwnedValue::Array(items) => items.iter().fold(1, |sum, item| sum + size(item)),
        OwnedValue::Object(map) => map
            .iter()
            .fold(1, |sum, (key, item)| sum + key.len() + size(item)),
        _ => 1,
    }
}

/// Evaluates the right side over a document: its last output, `None` for none.
pub(super) type ReadRhs<'r> = dyn Fn(&OwnedValue) -> Result<Option<OwnedValue>, EvalEscape> + 'r;

/// The right side of one write, read again where an earlier target's write may have changed it.
pub(super) struct RhsReread<'r> {
    read: &'r ReadRhs<'r>,
    regions: Vec<Region>,
    /// Whether a position read is, or stands above or under, one an alias or a merge fills: then
    /// any write may change it.
    through_alias: bool,
    /// Whether a position read is, or stands above or under, one other positions follow (an
    /// anchor): then a write that passes through an alias may change it.
    followed: bool,
    stale: bool,
    /// The right side yields nothing over the document as it stands: the target keeps its value.
    empty: bool,
    first_size: usize,
    /// The targets written so far, kept only where one target may stand under another.
    written: Option<BTreeSet<Vec<Step>>>,
}

/// What [`RhsReread::next`] found for a target.
pub(super) enum Reread {
    /// Nothing the right side reads has changed.
    Same,
    Value(OwnedValue),
    /// The right side yields nothing, so the target is not written.
    Nothing,
}

impl<'r> RhsReread<'r> {
    /// The plan for writing `value_expr`, already read as `first`, to `paths` in `doc`, or `None`
    /// where one read serves every target. `plain_assign` is `=`.
    ///
    /// With a plan, a `.[]` left in `paths` (a path with nothing to compute is written as one) is
    /// replaced by the children it stands for, so that each is a target of its own.
    pub(super) fn new(
        value_expr: &Expr,
        paths: &mut Vec<Expr>,
        doc: &OwnedValue,
        first: &OwnedValue,
        plain_assign: bool,
        read: &'r ReadRhs<'r>,
    ) -> Option<Self> {
        if (paths.len() < 2 && !paths.iter().any(fans_out))
            || super::input_free_operand(value_expr)
            || super::super::eval_generic::expr_reads_any_node_metadata(value_expr)
            || has_an_effect(value_expr)
        {
            return None;
        }
        let regions = regions(value_expr);
        let through_alias = alias_identity::any_mirrored_position(&mut |position| {
            let position: Vec<Step> = position.iter().map(step_of_key).collect();
            regions.iter().any(|read| overlap(&read.steps, &position))
        });
        let followed = !through_alias
            && alias_identity::any_followed_position(&mut |position| {
                let position: Vec<Step> = position.iter().map(step_of_key).collect();
                regions.iter().any(|read| overlap(&read.steps, &position))
            });
        let targets: Vec<Vec<Step>> = paths.iter().map(target_steps).collect();
        // What the last target writes, no other reads.
        let seen = match paths.last() {
            Some(last) if !fans_out(last) => &targets[..targets.len() - 1],
            _ => &targets[..],
        };
        let changed = seen
            .iter()
            .any(|target| regions.iter().any(|read| read.changed_by(target)));
        let shared = followed
            && paths[..seen.len()]
                .iter()
                .any(alias_identity::may_write_through_alias);
        if !(through_alias || changed || shared) {
            return None;
        }
        if plain_assign
            && plain_path(unwrap_paren(value_expr)).is_some_and(|node| {
                targets
                    .iter()
                    .any(|target| target.len() > node.len() && overlap(&node, target))
            })
        {
            return None;
        }
        if paths.iter().any(fans_out) {
            *paths = paths
                .iter()
                .flat_map(|path| each_child(path, doc))
                .collect();
        }
        Some(Self {
            read,
            regions,
            through_alias,
            followed,
            stale: false,
            empty: false,
            first_size: size(first),
            written: may_nest(paths).then(BTreeSet::new),
        })
    }

    /// Whether `path` stands under a target written before it. yq found every target before it
    /// wrote any, and a write replaces all a node holds, so such a target is in the document no
    /// more and its write reaches nothing (#8142).
    pub(super) fn is_detached(&self, path: &Expr) -> bool {
        self.written.as_ref().is_some_and(|written| {
            let steps = target_steps(path);
            (0..steps.len()).any(|len| {
                let above = &steps[..len];
                !above.contains(&Step::Any) && written.contains(above)
            })
        })
    }

    /// A target at `path` was written.
    pub(super) fn wrote(&mut self, path: &Expr) {
        if let Some(written) = &mut self.written {
            written.insert(target_steps(path));
        }
        if !self.stale {
            let written = target_steps(path);
            self.stale = self.through_alias
                || self.regions.iter().any(|read| read.changed_by(&written))
                || (self.followed && alias_identity::may_write_through_alias(path));
        }
    }

    /// The right side for the next target, over `doc` as the writes before it left it. `mirror` is
    /// the document those writes started from where its aliases are still to be brought up to date.
    #[inline(never)]
    pub(super) fn next(
        &mut self,
        doc: &OwnedValue,
        mirror: Option<&OwnedValue>,
    ) -> Result<Reread, EvalEscape> {
        if !core::mem::take(&mut self.stale) {
            return Ok(if self.empty {
                Reread::Nothing
            } else {
                Reread::Same
            });
        }
        let value = match mirror {
            None => (self.read)(doc)?,
            Some(pre) => {
                let table = alias_identity::checkpoint();
                let mut view = doc.clone();
                alias_identity::mirror_after_write(pre, &mut view);
                let value = (self.read)(&view);
                alias_identity::restore_checkpoint(&table);
                value?
            }
        };
        self.empty = value.is_none();
        let Some(value) = value else {
            return Ok(Reread::Nothing);
        };
        let grown = size(&value);
        if grown > MAX_GROWN_SIZE && grown / MAX_GROWTH > self.first_size {
            return Err(EvalError::new(format!(
                "the right side of the assignment reads what the assignment writes, and has grown \
                 to {grown} nodes and bytes"
            ))
            .into());
        }
        Ok(Reread::Value(value))
    }
}

/// Whether `value_expr` answers the same however often it is read while `paths` are written: it
/// reads nothing, or nothing at, above or under one of them. `of_the_list`: `--eval-all` reads it
/// over every document, so there only one that reads nothing does.
pub(super) fn reads_beside(value_expr: &Expr, paths: &[Expr], of_the_list: bool) -> bool {
    if super::input_free_operand(value_expr) {
        return true;
    }
    if of_the_list
        || super::super::eval_generic::expr_reads_any_node_metadata(value_expr)
        || has_an_effect(value_expr)
    {
        return false;
    }
    let regions = regions(value_expr);
    paths.iter().all(|path| {
        let written = target_steps(path);
        !regions.iter().any(|read| read.changed_by(&written))
    })
}

/// Whether `value_expr`, the right side of a write to `path`, may be read off the document's own
/// nodes, once and before the write (#10085). `path` is plain navigation, and the right side reads
/// nothing the write changes or creates, or `path` names one node and it reads only at or below it.
pub(in crate::jq) fn reads_the_document_once(value_expr: &Expr, path: &Expr) -> bool {
    let Some(target) = plain_path(path) else {
        return false;
    };
    let one = !target.contains(&Step::Any);
    // `tag` and `kind` read the node they are given, and no other.
    let outside = crate::jq::walk::any_subexpr(value_expr, &mut |part| {
        !matches!(
            part,
            Expr::DeferredVar(_) | Expr::Builtin(Builtin::Tag | Builtin::Kind)
        ) && crate::jq::walk::node_escapes_own_input(part)
    });
    !has_an_effect(value_expr)
        && regions_if(value_expr, outside)
            .iter()
            .all(|read| !read.changed_by(&target) || (one && read.steps.starts_with(&target)))
}

/// Whether running `expr` again does more than read: the document's other inputs, a command, a
/// message. A call is taken to.
fn has_an_effect(expr: &Expr) -> bool {
    crate::jq::walk::any_subexpr(expr, &mut |part| match part {
        Expr::FuncDef { .. }
        | Expr::FuncCall { .. }
        | Expr::DefCall { .. }
        | Expr::NamespacedCall { .. }
        | Expr::Shared(_) => true,
        Expr::Builtin(builtin) => super::builtin_has_an_effect(builtin),
        _ => false,
    })
}

/// A concrete path step of the alias table.
fn step_of_key(step: &OwnedValue) -> Step {
    match step {
        OwnedValue::String(name) => Step::Key(name.to_string()),
        OwnedValue::Int(index) if *index >= 0 => Step::Key(index.to_string()),
        _ => Step::Any,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jq::{parse_with_mode, ParserMode};

    fn parsed(filter: &str) -> Expr {
        parse_with_mode(filter, ParserMode::Yq).unwrap()
    }

    /// Whether a write to `path` has `filter` read again.
    fn changed(filter: &str, path: &str) -> bool {
        let written = target_steps(&parsed(path));
        regions(&parsed(filter))
            .iter()
            .any(|read| read.changed_by(&written))
    }

    #[test]
    fn a_write_beside_what_is_read_changes_nothing_9395() {
        for (filter, path) in [
            (".region", ".items[3].region"),
            (".a.b + .c", ".a.x"),
            (".items[].n", ".items[0].total"),
            ("[.items[].n] | length", ".items[0].total"),
            ("{\"k\": .a, \"j\": .b}", ".c"),
            ("\"x\\(.a)\"", ".b"),
            (".items | length", ".items[0].n"),
            (".items | keys", ".items[0].n"),
            (".items | map(.n) | length", ".items[0].total"),
            (".l[0]", ".l[1]"),
            ("(.a | select(. == 1)) // 5", ".b"),
            ("strenv(HOME)", ".a"),
            (".a | test(\"x\")", ".b"),
            ("[.l[] | \"q\"] | length", ".l[0]"),
            (".l | map(1)", ".l[0]"),
            (".a.b | \"q\"", ".a.c"),
            (".a.b | \"q\"", ".a.b"),
        ] {
            assert!(!changed(filter, path), "{filter} after {path}");
        }
    }

    #[test]
    fn a_write_at_above_or_under_what_is_read_changes_it_9395() {
        for (filter, path) in [
            (".a.b", ".a.b"),
            (".a.b", ".a"),
            (".a", ".a.b"),
            (".items[].n", ".items[2].n"),
            ("[.items[].n] | length", ".items[2].n"),
            (".items | length", ".items"),
            (".l[-1]", ".l[4]"),
            (".l[4]", ".l[-1]"),
            (".m[\"a*\"]", ".m.abc"),
            ("(.a | select(.c == 1)).b", ".a.c"),
            ("(.a // .b).c", ".b.c"),
            (".a | map(.n)", ".a[0].n"),
            ("length", "."),
            ("to_entries", ".a"),
            (".a | parent", ".b"),
            ("[.l[] | \"q\"] | length", ".l"),
            (".l | map(1)", ".l"),
            (".a.b | \"q\"", ".a"),
        ] {
            assert!(changed(filter, path), "{filter} after {path}");
        }
    }

    #[test]
    fn a_right_side_beside_or_inside_its_one_target_reads_the_document_10085() {
        for (path, filter, once) in [
            (".k", ".l[0] | tag", true),
            (".l", "[.l[] | select(tag == \"!A\")]", true),
            (".l", ".l | unique_by(tag)", true),
            (".", "[.[] | tag]", true),
            (".l[]", ".m.p | tag", true),
            // The first target's write changes what the second one reads.
            (".l[]", ".l[0] | tag", false),
            // The write creates `.k`, which the right side reads.
            (".k", "[.[] | tag]", false),
            (".k", "[.. | tag]", false),
            (".m.p", "[.m[] | tag]", false),
            (".k", ".l[0] | parent | tag", false),
            ("(.m.p, .m.q)", ".l | tag", false),
            ("(.l[] | select(. == 1)).k", ".m | tag", false),
            (".k", "load(\"f\") | tag", false),
        ] {
            assert_eq!(
                reads_the_document_once(&parsed(filter), &parsed(path)),
                once,
                "{path} = {filter}"
            );
        }
    }
}
