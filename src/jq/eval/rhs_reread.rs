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

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::{unwrap_path_component, Builtin, Expr, ObjectKey, OwnedValue, StringPart, YqSemantics};

/// A value the right side builds from its own earlier answers may double at every target, and yq
/// runs out of memory there. A re-read value past this many nodes and bytes, and past
/// [`MAX_GROWTH`] times the first, is refused.
const MAX_GROWN_SIZE: usize = 1 << 22;
/// See [`MAX_GROWN_SIZE`].
const MAX_GROWTH: usize = 1 << 10;

/// One step of a position in the document, as far as its spelling tells.
#[derive(Clone, Debug, PartialEq, Eq)]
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
        Expr::Iterate => at.below(Step::Any),
        Expr::Paren(inner) | Expr::Optional(inner) => collect(inner, at, out),
        Expr::Pipe(stages) => stages
            .iter()
            .fold(at.clone(), |at, stage| collect(stage, &at, out)),
        Expr::Builtin(Builtin::Select(cond)) => {
            read(cond);
            at.clone()
        }
        Expr::Builtin(Builtin::Map(body)) => {
            collect(body, &at.below(Step::Any), out).consume(out);
            Spot::Value
        }
        Expr::Builtin(Builtin::Length | Builtin::Keys | Builtin::KeysUnsorted) => {
            if let Spot::Node(steps) = at {
                out.push(Region {
                    steps: steps.clone(),
                    shape: true,
                });
            }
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
    let mut out = Vec::new();
    let root = Spot::Node(Vec::new());
    if reads_outside_its_input(value_expr) {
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
        ] {
            assert!(changed(filter, path), "{filter} after {path}");
        }
    }
}
