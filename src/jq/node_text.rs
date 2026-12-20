//! The text of a document node beside its owned copy, for a write that encodes it (#9420).
//!
//! yq's `tostring`, `to_yaml`, `@yaml` and string interpolation encode a mapping or sequence of the
//! document as it was written, flow style and comments included. A cursor knows that text
//! (`eval_generic::yq_node_yaml_text`), but a write evaluates its right side and its update bodies
//! over an owned copy of the document, which knows only the value. So before such an expression
//! crosses to the owned evaluator, the nodes it encodes are found in it ([`Plan::of`]), and the text
//! of each is put beside its owned container ([`NodeSource::text`](super::value::NodeSource)), where
//! the encoders look ([`of`]).
//!
//! Every mutation of a container clears what stands beside it (ADR-0030), so a node the write
//! changed before it is encoded has no text and prints as its value, as before. A metadata write
//! changes how a node is written and not its value, so an expression with one gets no texts at all.
//! A text is read only while the evaluation it was made for runs ([`enter`]): a later stage may
//! follow such a write.
//!
//! `std` only, like its siblings: without a thread-local nothing is put beside a container.

use super::expr::{Builtin, Expr, FormatType, ObjectKey, StringPart};
use super::OwnedValue;
use alloc::string::String;
use alloc::vec::Vec;

/// A node's texts, each with the indent it was encoded at, and the evaluation they were made for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodeText {
    pub(crate) scope: usize,
    pub(crate) by_indent: Vec<(usize, String)>,
}

/// The text `value`'s node was written as, encoded at `indent`, where the running evaluation put it
/// there and nothing has changed the container since.
#[inline]
pub(crate) fn of(value: &OwnedValue, indent: usize) -> Option<&str> {
    let text = value.source()?.text.as_deref()?;
    if !scope::holds(text.scope) {
        return None;
    }
    let (_, text) = text.by_indent.iter().find(|(at, _)| *at == indent)?;
    Some(text)
}

/// Whether `value` or a container in it has a text beside it, which the re-index bridge must then
/// carry across.
pub(crate) fn carried_by(value: &OwnedValue) -> bool {
    value.source().is_some_and(|src| src.text.is_some())
        || match value {
            OwnedValue::Array(items) => items.iter().any(carried_by),
            OwnedValue::Object(map) => map.values().any(carried_by),
            _ => false,
        }
}

/// One step of a path the filter spells out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step<'a> {
    Field(&'a str),
    Index(i64),
    Iterate,
}

/// Where a filter encodes a node: the path to it and the indent it is encoded at.
pub(crate) type Read<'a> = (Vec<Step<'a>>, usize);

/// How many paths one expression may stand at before the plan gives up on it: nested commas
/// multiply them.
const MAX_PATHS: usize = 32;

/// The nodes an expression encodes, as far as its text says.
#[derive(Default)]
pub(crate) struct Plan<'a> {
    reads: Vec<Read<'a>>,
    writes_metadata: bool,
}

impl<'a> Plan<'a> {
    /// The document nodes `expr` encodes when it runs over the node the paths start at. A node only
    /// evaluation can find (`.[$k]`, `parent`, a variable's) is left out.
    pub(crate) fn of(expr: &'a Expr) -> Vec<Read<'a>> {
        let encodes = super::walk::any_subexpr(expr, &mut |e| {
            matches!(
                e,
                Expr::Builtin(Builtin::ToString)
                    | Expr::Format(FormatType::Yaml | FormatType::YqYaml(_))
            )
        });
        if !encodes {
            return Vec::new();
        }
        let mut plan = Self::default();
        plan.scan(expr, &[Vec::new()]);
        if plan.writes_metadata {
            return Vec::new();
        }
        plan.reads
    }

    fn encoded(&mut self, at: &[Vec<Step<'a>>], indent: usize) {
        for path in at {
            let read = (path.clone(), indent);
            if !self.reads.contains(&read) {
                self.reads.push(read);
            }
        }
    }

    /// Reads `expr` as it runs over the nodes `at`, and answers the nodes its outputs are.
    fn scan(&mut self, expr: &'a Expr, at: &[Vec<Step<'a>>]) -> Vec<Vec<Step<'a>>> {
        let step = |step: Step<'a>| {
            let mut next = at.to_vec();
            for path in &mut next {
                path.push(step);
            }
            next
        };
        let mut out = match expr {
            Expr::Identity => at.to_vec(),
            Expr::Field(name) => step(Step::Field(name)),
            Expr::Index { idx, key: None } => step(Step::Index(*idx)),
            Expr::Iterate => step(Step::Iterate),
            Expr::Paren(inner) | Expr::Optional(inner) => self.scan(inner, at),
            Expr::Shared(inner) => self.scan(inner, at),
            Expr::Pipe(stages) => {
                let mut nodes = at.to_vec();
                for stage in stages.iter() {
                    nodes = self.scan(stage, &nodes);
                }
                nodes
            }
            Expr::Comma(branches) => branches.iter().flat_map(|e| self.scan(e, at)).collect(),
            Expr::Alternative(left, right) => {
                let mut nodes = self.scan(left, at);
                nodes.extend(self.scan(right, at));
                nodes
            }
            Expr::As { expr, body, .. } => {
                self.scan(expr, at);
                self.scan(body, at)
            }
            Expr::Builtin(Builtin::Select(cond)) => {
                self.scan(cond, at);
                at.to_vec()
            }
            Expr::Builtin(Builtin::ToString) => {
                self.encoded(at, super::eval::yq_tostring_indent());
                Vec::new()
            }
            Expr::Format(FormatType::Yaml) => {
                self.encoded(at, 2);
                Vec::new()
            }
            Expr::Format(FormatType::YqYaml(indent)) => {
                self.encoded(at, super::stream::yq_to_yaml_indent_width(*indent));
                Vec::new()
            }
            Expr::Builtin(Builtin::Map(body) | Builtin::MapValues(body)) => {
                self.scan(body, &step(Step::Iterate));
                Vec::new()
            }
            Expr::StringInterpolation(parts) => {
                for part in parts {
                    if let StringPart::Expr(slot) = part {
                        self.scan(slot, at);
                    }
                }
                Vec::new()
            }
            Expr::Arithmetic { left, right, .. }
            | Expr::Compare { left, right, .. }
            | Expr::And(left, right)
            | Expr::Or(left, right) => {
                self.scan(left, at);
                self.scan(right, at);
                Vec::new()
            }
            Expr::Array(inner) => {
                self.scan(inner, at);
                Vec::new()
            }
            Expr::Object(entries) => {
                for entry in entries {
                    if let ObjectKey::Expr(key) = &entry.key {
                        self.scan(key, at);
                    }
                    self.scan(&entry.value, at);
                }
                Vec::new()
            }
            // A write hands its input on. What it changed lost its text on the way.
            Expr::Assign { path, value }
            | Expr::CompoundAssign { path, value, .. }
            | Expr::AlternativeAssign { path, value } => {
                self.scan(path, at);
                self.scan(value, at);
                at.to_vec()
            }
            Expr::Update { path, filter } => {
                let targets = self.scan(path, at);
                self.scan(filter, &targets);
                at.to_vec()
            }
            // The parser's spellings of a `with` body.
            Expr::Reduce {
                input,
                init,
                update,
                ..
            } => {
                self.scan(input, at);
                let state = self.scan(init, at);
                self.scan(update, &state);
                Vec::new()
            }
            Expr::MetaAssign { .. } => {
                self.writes_metadata = true;
                at.to_vec()
            }
            _ => Vec::new(),
        };
        if out.len() > MAX_PATHS {
            out.clear();
        }
        out
    }
}

pub(crate) use scope::{enter, Guard};

#[cfg(feature = "std")]
mod scope {
    use alloc::vec::Vec;
    use std::cell::{Cell, RefCell};

    thread_local! {
        static RUNNING: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
        static NEXT: Cell<usize> = const { Cell::new(0) };
    }

    /// Ends the evaluation [`enter`] began when dropped, however it ends.
    #[must_use]
    pub(crate) struct Guard(usize);

    impl Guard {
        pub(crate) fn scope(&self) -> usize {
            self.0
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            RUNNING.with(|r| r.borrow_mut().retain(|&scope| scope != self.0));
        }
    }

    /// Begins an evaluation whose texts are read until the guard drops.
    pub(crate) fn enter() -> Option<Guard> {
        let scope = NEXT.with(|n| n.replace(n.get().wrapping_add(1)));
        RUNNING.with(|r| r.borrow_mut().push(scope));
        Some(Guard(scope))
    }

    pub(crate) fn holds(scope: usize) -> bool {
        RUNNING.with(|r| r.borrow().contains(&scope))
    }

    /// Whether an evaluation with texts is running.
    pub(crate) fn active() -> bool {
        RUNNING.with(|r| !r.borrow().is_empty())
    }
}

#[cfg(not(feature = "std"))]
mod scope {
    #[must_use]
    pub(crate) struct Guard;

    impl Guard {
        pub(crate) fn scope(&self) -> usize {
            0
        }
    }

    pub(crate) fn enter() -> Option<Guard> {
        None
    }

    pub(crate) fn holds(_scope: usize) -> bool {
        false
    }

    pub(crate) fn active() -> bool {
        false
    }
}

pub(crate) use scope::active;
