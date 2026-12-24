//! Whether every result of a yq filter is a node yq builds with no document (#7019).
//!
//! yq's printer writes `---` before a result whose document index differs from the previous
//! result's (`printer.go`, v4.53.3). A node reads its index from the root of its `Parent` chain
//! (`CandidateNode.GetDocument`), so what decides it is how the operator that made the result
//! built it:
//!
//! - a navigation step returns a child of its input, which reads its document's index;
//! - `CreateReplacement` (behind `length`, `keys`, `tag`, `[...]`, a comparison, `@json`, ...)
//!   takes its input's parent, so a replacement of a document's root has no parent and index 0,
//!   while a replacement of a child keeps the child's document;
//! - a literal is a fresh node, index 0;
//! - `{...}` copies its input's index onto a node with no parent.
//!
//! A result with index 0 compares equal to every other one, and to the first document's, so a
//! filter whose results all have index 0 prints no `---` at all. That is the one case decided
//! here, statically and conservatively: [`results_have_no_document`] answers `true` only when every
//! stage is one whose node yq builds is known, and every other filter keeps the separator before
//! each document's first result. Results whose index depends on the data (`map` over a document's
//! node, which copies an empty input but builds a fresh sequence otherwise), or that mix the two
//! within one document (`.a, "x"`, `..`), are not modelled; they are recorded in
//! `docs/compliance/yq/limitations.md`.
//!
//! A document's alias is one more thing that depends on the data (#9200). yq's `[.c]` holds the
//! alias node itself, and a step into that node continues at its anchor, which is a node of the
//! document: `[.c] | .[0]` has index 0 and `[.c] | .[0][0]` the document's. So
//! [`results_have_no_document`] gives up at the second step below a node yq builds, and
//! [`results_have_no_document_unaliased`] is the answer for a document without aliases.

use succinctly::jq::{self, Builtin, Expr, FormatType, Literal};

/// The two facts about a yq node that decide the document index of what is built from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Node {
    /// Its parent chain ends at an input document, so it reads that document's index.
    document: bool,
    /// It has a parent, which a replacement of it takes over.
    parent: bool,
    /// It was taken out of a node yq built, so it may be an alias of a node of the document (#9200).
    may_alias: bool,
}

/// A document's root: it carries the document's index and has no parent.
const ROOT: Node = Node {
    document: true,
    parent: false,
    may_alias: false,
};

/// A node built from nothing: index 0, no parent.
const FRESH: Node = Node {
    document: false,
    parent: false,
    may_alias: false,
};

/// Whether every result `expr` yields over a document has yq's document index 0, so that yq writes
/// no `---` between them.
///
/// A filter with `split_doc` anywhere is never one: that operator gives each result a document of
/// its own, and its separators are written by `SplitDocState`, which `no_doc` would silence.
pub(crate) fn results_have_no_document(expr: &Expr) -> bool {
    has_no_document(expr, true)
}

/// [`results_have_no_document`] over a document that has no alias (#9200).
pub(crate) fn results_have_no_document_unaliased(expr: &Expr) -> bool {
    has_no_document(expr, false)
}

fn has_no_document(expr: &Expr, aliases: bool) -> bool {
    let budget = core::cell::Cell::new(BUDGET);
    let cx = Cx {
        aliases,
        ..Cx::new(&budget, false)
    };
    !jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::SplitDoc))
        && matches!(result_node(expr, ROOT, cx), Some(node) if !node.document)
}

/// Whether every result `expr` yields over a document is a node of that document, so that yq's
/// printer reads the document's own index and file index for each of them (#2427).
///
/// yq writes `---` before a result whose document index differs from the previous result's, or
/// whose file index differs from the *first printed* result's (`printer.go` sets
/// `previousFileIndex` once). For such a filter the runner knows both numbers without the
/// evaluator: every result of a file other than the first printed result's is separated, not
/// only a document's first one (`.x, .x` over two files is `1`, `1`, `---`, `2`, `---`, `2`).
///
/// Unlike [`results_have_no_document`], a stage that returns the node it is given (an assignment,
/// `del`, `sort_keys`, `map_values`, ... -- ADR-0030 P3a's `KeepNode` stages) counts here when that
/// node is a document's. Every filter this answers `false` for keeps its separators as before.
pub(crate) fn results_are_input_documents(expr: &Expr) -> bool {
    !jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::SplitDoc))
        && matches!(
            result_node(expr, ROOT, Cx::new(&core::cell::Cell::new(BUDGET), true)),
            Some(node) if node.document
        )
}

/// What `CreateReplacement` builds from `input`: its parent, and through it its document, or a
/// fresh node where it has none.
fn replacement(input: Node) -> Node {
    if input.parent {
        Node {
            may_alias: false,
            ..input
        }
    } else {
        FRESH
    }
}

/// A child of `input`, as a navigation step returns, or `None` where `input` may be an alias: the
/// step then continues at its anchor, whose document only the data tells (#9200).
fn child(input: Node, cx: Cx<'_>) -> Option<Node> {
    (!input.may_alias).then_some(Node {
        document: input.document,
        parent: true,
        may_alias: cx.aliases && !input.document,
    })
}

/// The node of results that may come from either of two nodes: a node with no document stays one
/// whatever is built from it, so two of those agree whatever their parents.
fn either(a: Node, b: Node) -> Option<Node> {
    if !a.document && !b.document {
        Some(Node {
            may_alias: a.may_alias || b.may_alias,
            ..FRESH
        })
    } else {
        (a == b).then_some(a)
    }
}

/// Whether `expr` yields exactly one result over any input: a literal, `.`, or a field or index
/// step (an absent one is `null`), alone or in a pipe of them. Narrower than the evaluator's own
/// single-value predicates on purpose: it is asked of the filter's text, before any value exists.
fn yields_one(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(_) | Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
        // A spelled integer key (`.m[0x1]`, #7999) is one field or one index.
        Expr::IndexExpr { .. } => expr
            .spelled_int_bracket()
            .is_some_and(|(target, ..)| yields_one(target)),
        Expr::Paren(inner) => yields_one(inner),
        Expr::Pipe(stages) => stages.iter().all(yields_one),
        _ => false,
    }
}

/// The `$name`s bound around a subexpression, each with the node its value has (`None` where that
/// is not known).
struct Scope<'a> {
    name: &'a str,
    node: Option<Node>,
    outer: Option<&'a Self>,
}

fn lookup(scope: Option<&Scope<'_>>, name: &str) -> Option<Node> {
    let mut scope = scope;
    while let Some(binding) = scope {
        if binding.name == name {
            return binding.node;
        }
        scope = binding.outer;
    }
    None
}

/// The classification's state: the `$name`s in scope, and a work budget, so that a filter of
/// deeply nested pipes is given up on (and keeps its separators) rather than walked without bound.
#[derive(Clone, Copy)]
struct Cx<'a> {
    scope: Option<&'a Scope<'a>>,
    budget: &'a core::cell::Cell<u32>,
    /// Whether a stage that returns a document's node it is given ([`keeps_node`]) keeps it. Off for
    /// [`results_have_no_document`], whose answers stay as #7019 pinned them.
    keep_nodes: bool,
    /// Whether the document may have an alias (#9200).
    aliases: bool,
}

impl<'a> Cx<'a> {
    fn new(budget: &'a core::cell::Cell<u32>, keep_nodes: bool) -> Self {
        Cx {
            scope: None,
            budget,
            keep_nodes,
            aliases: true,
        }
    }

    /// Takes one step from the budget, or answers `false` when it is spent.
    fn step(self) -> bool {
        let left = self.budget.get();
        self.budget.set(left.saturating_sub(1));
        left > 0
    }

    fn with(self, scope: &'a Scope<'a>) -> Self {
        Cx {
            scope: Some(scope),
            ..self
        }
    }
}

/// Steps one classification may take; a filter needing more keeps its separators.
const BUDGET: u32 = 10_000;

/// Whether `stage` builds results with no document whatever node it is handed (a literal, `keys`,
/// interpolation), so what came before it in a pipe does not matter.
fn fresh_regardless(stage: &Expr, cx: Cx<'_>) -> bool {
    if !cx.step() {
        return false;
    }
    match stage {
        Expr::Literal(_) | Expr::StringInterpolation(_) => true,
        Expr::Object(entries) => entries.is_empty(),
        Expr::Builtin(
            Builtin::Keys | Builtin::KeysUnsorted | Builtin::WithEntries(_) | Builtin::ArrayToMap,
        ) => true,
        // `env(NAME)` and `strenv(NAME)` read no node: `envOperator` returns one new node (#7996),
        // and so does `nowOp` (#8007).
        Expr::Builtin(Builtin::EnvObject(_) | Builtin::StrEnv(_) | Builtin::Now) => true,
        // `with_dtf(LAYOUT; E)` is `E` under a layout (`withDateTimeFormat`, #8028).
        Expr::Paren(inner) | Expr::Builtin(Builtin::WithDtf(_, inner)) => {
            fresh_regardless(inner, cx)
        }
        Expr::Comma(items) => items.iter().all(|item| fresh_regardless(item, cx)),
        Expr::Alternative(left, _) => {
            matches!(left.as_ref(), Expr::Literal(literal) if truthy_literal(literal))
        }
        // After the last stage that is fresh whatever its input, the rest runs over a fresh node.
        Expr::Pipe(stages) => match stages.iter().rposition(|stage| fresh_regardless(stage, cx)) {
            Some(last) => matches!(
                pipe_node(&stages[last + 1..], FRESH, cx),
                Some(node) if !node.document && !node.may_alias
            ),
            None => false,
        },
        // The source's node is not known without an input, so `$var` reads as unknown here.
        Expr::As { var, body, .. } => {
            let bound = Scope {
                name: var,
                node: None,
                outer: cx.scope,
            };
            fresh_regardless(body, cx.with(&bound))
        }
        Expr::YqAsWithOuter(b) => {
            let bound = Scope {
                name: &b.var,
                node: None,
                outer: cx.scope,
            };
            fresh_regardless(&b.body, cx.with(&bound))
        }
        Expr::Var(name) => {
            matches!(lookup(cx.scope, name), Some(node) if !node.document && !node.may_alias)
        }
        _ => false,
    }
}

/// The node of what a pipe's `stages` yield over `input`.
fn pipe_node(stages: &[Expr], input: Node, cx: Cx<'_>) -> Option<Node> {
    // Not a `try_fold`: an unknown stage does not end the walk, since a later stage that is fresh
    // whatever its input still decides.
    let mut node = Some(input);
    for stage in stages {
        node = if fresh_regardless(stage, cx) {
            Some(FRESH)
        } else {
            node.and_then(|node| result_node(stage, node, cx))
        };
    }
    node
}

/// Whether a literal is truthy in yq: anything but `null` and `false`.
fn truthy_literal(literal: &Literal) -> bool {
    !matches!(literal, Literal::Null | Literal::Bool(false))
}

/// The node of every result `expr` yields over a node `input`, or `None` where it is not known (or
/// differs between results).
fn result_node(expr: &Expr, input: Node, cx: Cx<'_>) -> Option<Node> {
    if !cx.step() {
        return None;
    }
    match expr {
        Expr::Identity => Some(input),
        Expr::Paren(inner) | Expr::Optional(inner) => result_node(inner, input, cx),
        // `with_dtf(LAYOUT; E)` yields what `E` yields over the same input (#8028).
        Expr::Builtin(Builtin::WithDtf(_, body)) => result_node(body, input, cx),
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => child(input, cx),
        Expr::IndexExpr { target, .. } => {
            result_node(target, input, cx).and_then(|node| child(node, cx))
        }
        // A stage that builds fresh results over any input decides alone, so an unknown stage
        // before it does not matter (`del(.a) | "x"`).
        Expr::Pipe(stages) => pipe_node(stages, input, cx),
        Expr::Comma(items) => {
            let mut nodes = items.iter().map(|item| result_node(item, input, cx));
            let first = nodes.next()??;
            nodes.try_fold(first, |acc, node| either(acc, node?))
        }
        // `{}` is a literal in yq; any other `{...}` takes its input's document.
        Expr::Literal(_) => Some(FRESH),
        Expr::Object(entries) if entries.is_empty() => Some(FRESH),
        Expr::Object(_) => Some(Node {
            document: input.document,
            parent: false,
            may_alias: false,
        }),
        Expr::Array(_) | Expr::Not => Some(replacement(input)),
        // Interpolation builds a new string node whatever its input.
        Expr::StringInterpolation(_) => Some(FRESH),
        // A comparison and `and`/`or` build their boolean as a replacement of the left operand
        // (`createBooleanCandidate(lhs)`), or of the right one where the left yields nothing, so a
        // left operand that always yields one result decides.
        Expr::Compare { left, right, .. } | Expr::And(left, right) | Expr::Or(left, right) => {
            let left_node = replacement(result_node(left, input, cx)?);
            if yields_one(left) {
                Some(left_node)
            } else {
                either(left_node, replacement(result_node(right, input, cx)?))
            }
        }
        // Arithmetic copies the right operand where the left is null and the left one otherwise, so a
        // left literal that is not `null` decides; elsewhere both must agree.
        Expr::Arithmetic { left, right, .. } => match left.as_ref() {
            Expr::Literal(literal) if !matches!(literal, Literal::Null) => Some(FRESH),
            _ => either(
                result_node(left, input, cx)?,
                result_node(right, input, cx)?,
            ),
        },
        // `//` is its left operand where that is truthy and its right one otherwise: a literal on
        // the left decides which; elsewhere both must agree.
        Expr::Alternative(left, right) => match left.as_ref() {
            Expr::Literal(literal) if truthy_literal(literal) => Some(FRESH),
            Expr::Literal(_) => result_node(right, input, cx),
            _ => either(
                result_node(left, input, cx)?,
                result_node(right, input, cx)?,
            ),
        },
        Expr::If {
            then_branch,
            else_branch,
            ..
        } => either(
            result_node(then_branch, input, cx)?,
            result_node(else_branch, input, cx)?,
        ),
        Expr::Try { expr, catch: None } => result_node(expr, input, cx),
        // The body runs over the input, with `$var` bound to the source's results.
        Expr::As { expr, var, body } => {
            let bound = Scope {
                name: var,
                node: result_node(expr, input, cx),
                outer: cx.scope,
            };
            result_node(body, input, cx.with(&bound))
        }
        Expr::YqAsWithOuter(b) => {
            let bound = Scope {
                name: &b.var,
                node: None,
                outer: cx.scope,
            };
            result_node(&b.body, input, cx.with(&bound))
        }
        Expr::Var(name) => lookup(cx.scope, name),
        Expr::Format(
            FormatType::Json
            | FormatType::Yaml
            | FormatType::Props
            | FormatType::YqJson(_)
            | FormatType::YqYaml(_),
        ) => Some(replacement(input)),
        Expr::Builtin(builtin) if cx.keep_nodes && input.document && keeps_node(builtin) => {
            Some(input)
        }
        Expr::Builtin(builtin) => builtin_node(builtin, input),
        // A write returns the node it wrote into (`assignUpdateOperator` and its kin).
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign { .. }
            if cx.keep_nodes && input.document =>
        {
            Some(input)
        }
        _ => None,
    }
}

/// A builtin that returns the node it is given, or a copy of it that keeps its document and file
/// (ADR-0030 P3a's `KeepNode` stages, `yq_origin_effect`): `del`, the sorts, `map_values`,
/// `flatten`, `shuffle`, `pick`, `omit`, `explode`, and `min`/`max`/`first`/`last`, which return a
/// member. `split_doc` is one too, but its own separators are `SplitDocState`'s.
fn keeps_node(builtin: &Builtin) -> bool {
    matches!(
        builtin,
        Builtin::Del(_)
            | Builtin::Sort
            | Builtin::SortBy(_)
            | Builtin::SortKeys(_)
            | Builtin::SortKeysOneLevel
            | Builtin::MapValues(_)
            | Builtin::Flatten
            | Builtin::FlattenDepth(_)
            | Builtin::Shuffle
            | Builtin::Pick(_)
            | Builtin::Omit(_)
            | Builtin::Explode
            | Builtin::Min
            | Builtin::Max
            | Builtin::MinBy(_)
            | Builtin::MaxBy(_)
            | Builtin::First
            | Builtin::Last
    )
}

fn builtin_node(builtin: &Builtin, input: Node) -> Option<Node> {
    match builtin {
        // `keys` (which yq mode parses as `KeysUnsorted`, document order), `with_entries` and
        // `array_to_map` (`ireduce({}; ...)`) build a new collection whatever their input.
        Builtin::Keys | Builtin::KeysUnsorted | Builtin::WithEntries(_) | Builtin::ArrayToMap => {
            Some(FRESH)
        }
        // A node `envOperator` builds from the variable alone (#7996), or `nowOp` from the clock
        // (#8007).
        Builtin::EnvObject(_) | Builtin::StrEnv(_) | Builtin::Now => Some(FRESH),
        Builtin::Length
        | Builtin::Has(_)
        | Builtin::Contains(_)
        | Builtin::ToEntries
        | Builtin::ToString
        | Builtin::ToJson
        | Builtin::Type
        | Builtin::Tag
        | Builtin::Anchor
        | Builtin::Alias
        | Builtin::HeadComment
        | Builtin::LineComment
        | Builtin::FootComment
        | Builtin::Style
        | Builtin::Kind
        | Builtin::Key
        | Builtin::Line
        | Builtin::Column
        | Builtin::FileIndex
        | Builtin::DocumentIndex
        | Builtin::Filename
        | Builtin::PathNoArg
        | Builtin::IsKey => Some(replacement(input)),
        // The datetime operators build a replacement of the timestamp they read
        // (`operator_datetime.go`, v4.53.3): `tzOp`, `toUnixOp` and `fromUnixOp` through
        // `CreateReplacement`, and `formatDateTime` by giving the snippet it parses the input's
        // parent. So `now | format_datetime("2006")` has no document, and `.t | tz("UTC")` keeps
        // `.t`'s (#8077).
        Builtin::FormatDatetime(_) | Builtin::Tz(_) | Builtin::ToUnix | Builtin::FromUnix => {
            Some(replacement(input))
        }
        Builtin::Select(_) => Some(input),
        // `map` copies an empty input and builds a fresh sequence from any other, so its result
        // has no document whatever the input when the input has none.
        Builtin::Map(_) if !input.document => Some(FRESH),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(filter: &str) -> bool {
        let mut program =
            jq::parse_program_with_mode_and_extensions(filter, jq::ParserMode::Yq, false)
                .expect("filter parses");
        // As `run_yq` does before it classifies.
        jq::resolve_func_calls(&mut program.expr).expect("calls resolve");
        results_have_no_document(&program.expr)
    }

    #[test]
    fn results_built_from_the_root_or_nothing_have_no_document_7019() {
        for filter in [
            "\"x\"",
            "[.a]",
            "length",
            "keys",
            "keys | .[0]",
            "tag",
            "to_json",
            "@props",
            "\"\\(.a)\"",
            "{\"k\": .a} | length",
            "1 + 1",
            ". == 1",
            "\"x\" // 1",
            "select(.a > 1) | \"x\"",
            "[.a] | map(.)",
            "\"x\", 1",
            ". as $x | \"x\"",
            "file_index",
            "document_index",
            "head_comment",
            "line_comment",
            "foot_comment",
            "alias",
            ".a | keys",
            ".a | with_entries(.)",
            ".a | \"\\(.)\"",
            "1 == .n",
            "\"x\" and .a",
            "\"x\" + .s",
            "2 * .n",
            "{}",
            "1 // .a",
            "false // \"x\"",
            "\"x\" as $y | $y",
            "[.a] as $x | $x",
            ".a as $x | $x | \"y\"",
            "del(.a) | \"x\"",
            "(.a // 1) | \"x\"",
            "sort_keys(.) | keys",
            "env(X)",
            "strenv(X)",
            "env(X) | .",
            "env(X), strenv(X)",
            ".a | env(X)",
            "env(X) | .b",
            "select(true) | strenv(X)",
            "now",
            ".a | now",
            "now | tostring",
            "now | format_datetime(\"2006\")",
            "now | format_datetime(\"2006\") | length",
            "with_dtf(\"2006\"; now | format_datetime(\"06\"))",
            "now | tz(\"UTC\")",
            "now | to_unix",
            "now | to_unix | from_unix",
            "format_datetime(\"2006\")",
            "tz(\"UTC\")",
            "to_unix",
            "from_unix",
        ] {
            assert!(fresh(filter), "{filter}");
        }
    }

    #[test]
    fn results_of_a_document_node_or_unknown_ones_keep_it_7019() {
        for filter in [
            ".",
            ".a",
            ".a | length",
            ".l | [.[]]",
            "{\"k\": .a}",
            ".a + 1",
            ".a | document_index",
            ".a | head_comment",
            ".a | line_comment",
            ".a | foot_comment",
            ".a | alias",
            ".a == 1",
            "null + .a",
            ".[] == 1",
            ".z // \"x\"",
            ".a // 1",
            "map(.)",
            ".a, \"x\"",
            ".. | tag",
            "sort_keys(.)",
            "split_doc | \"x\"",
            ". as $x | $x",
            ".a as $x | $x",
            ".a as $x | \"y\" | $x",
            "false // .a",
            "(.[] | split_doc) as $x | \"x\"",
            "{\"a\": 1}",
            ".a, env(X)",
            "env(X) as $e | .",
            ".a = env(X)",
            ".a, now",
            ".a = now",
            ".a | format_datetime(\"2006\")",
            ".t | tz(\"UTC\")",
            ".t | to_unix",
            ".n | from_unix",
            "now | format_datetime(\"2006\"), .",
        ] {
            assert!(!fresh(filter), "{filter}");
        }
    }

    /// A step below an alias that a built node holds continues at its anchor in the document, so
    /// two steps below a built node are known only for a document without aliases.
    #[test]
    fn a_read_through_a_collected_alias_is_not_known_9200() {
        let classify = |filter: &str| {
            let mut program =
                jq::parse_program_with_mode_and_extensions(filter, jq::ParserMode::Yq, false)
                    .expect("filter parses");
            jq::resolve_func_calls(&mut program.expr).expect("calls resolve");
            (
                results_have_no_document(&program.expr),
                results_have_no_document_unaliased(&program.expr),
            )
        };
        for filter in [
            "[.c] | .[0][0]",
            "[.c] | .[0] | .[0]",
            "[.c] | .[][]",
            "[.c] | .[0][0] | length",
            "[.c] | (.[0], .[1]) | .k",
            ".c as $v | [$v] | .[0][0]",
            "with_entries(.) | .c[0]",
            ".a | (with_entries(.) | .c) | .[0]",
        ] {
            assert_eq!(classify(filter), (false, true), "{filter}");
        }
        for filter in [
            "[.c] | .[0]",
            "[.c] | .[0] | length",
            "[.c] | .[0] | [.] | .[0]",
            "[.c] | .[0][0] | \"x\"",
            "[.c] | (.[0], .[1])",
        ] {
            assert_eq!(classify(filter), (true, true), "{filter}");
        }
        for filter in [".c | .[0][0]", "{\"k\": .c} | .k[0]"] {
            assert_eq!(classify(filter), (false, false), "{filter}");
        }
    }

    fn input_documents(filter: &str) -> bool {
        let mut program =
            jq::parse_program_with_mode_and_extensions(filter, jq::ParserMode::Yq, false)
                .expect("filter parses");
        jq::resolve_func_calls(&mut program.expr).expect("calls resolve");
        results_are_input_documents(&program.expr)
    }

    #[test]
    fn results_that_are_nodes_of_the_input_document_2427() {
        for filter in [
            ".",
            ".a",
            ".a, .a",
            ".a, .b",
            ".[]",
            ".[] | .[]",
            ".a | (., .)",
            ".[] | select(true)",
            "select(.a == 1) | .b",
            ". as $v | $v",
            ".[] as $v | $v",
            "{\"k\": .a}",
            ".k = 1",
            ".k |= 1",
            ".k += 1",
            "(., .) | .k = 1",
            "del(.a)",
            "(., .) | del(.a)",
            "sort_keys(.)",
            ".[] | sort_keys(.)",
            "map_values(.)",
        ] {
            assert!(input_documents(filter), "{filter}");
        }
    }

    #[test]
    fn results_that_may_be_built_are_not_known_to_be_input_nodes_2427() {
        for filter in [
            "\"x\"",
            "length",
            ".a, \"x\"",
            ".z // \"x\"",
            ".a + 1",
            "map(.)",
            "..",
            ".. | select(tag == \"!!int\")",
            "[.a] | .[]",
            "keys | .[]",
            "split_doc",
            ".[] | split_doc",
            "[.a] | sort",
            "\"x\" | .k = 1",
            "load(\"f\") | .a",
        ] {
            assert!(!input_documents(filter), "{filter}");
        }
    }

    /// The `KeepNode` stages count only for [`results_are_input_documents`]: a replacement built
    /// after one is still not known to have no document, as #7019 left it.
    #[test]
    fn a_node_keeping_stage_does_not_change_the_fresh_answer_2427() {
        for filter in [
            "del(.a) | length",
            ".k = 1 | length",
            "sort_keys(.) | length",
        ] {
            assert!(!fresh(filter), "{filter}");
        }
    }

    /// Nested pipes each ask whether a stage is fresh before classifying it; the budget keeps a
    /// deep filter (up to the parser's nesting limit of 256) from taking time exponential in its
    /// depth, and only gives up (keeping the separators) once spent. On a thread of its own because
    /// parsing that depth needs more than a test thread's stack in a debug build.
    #[test]
    fn a_deeply_nested_filter_is_classified_in_bounded_work_7019() {
        std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(|| {
                let deep = |stage: &str| {
                    format!(
                        "{}\"x\"{}",
                        format!("({stage} | ").repeat(250),
                        ")".repeat(250)
                    )
                };
                let started = std::time::Instant::now();
                for stage in [".a", "del(.a)", ". as $v | $v"] {
                    let _ = fresh(&deep(stage));
                }
                assert!(started.elapsed() < std::time::Duration::from_secs(5));
                assert!(fresh(&deep(".a")));
            })
            .expect("spawn")
            .join()
            .expect("classified");
    }

    /// `try` parses under `--jq-extensions` only; without a `catch` its results are its body's.
    #[test]
    fn try_without_catch_is_its_body_7019() {
        let classify = |filter: &str| {
            let mut program =
                jq::parse_program_with_mode_and_extensions(filter, jq::ParserMode::Yq, true)
                    .expect("filter parses");
            jq::resolve_func_calls(&mut program.expr).expect("calls resolve");
            results_have_no_document(&program.expr)
        };
        assert!(classify("try \"x\""));
        assert!(!classify("try .a"));
        assert!(!classify("try \"x\" catch ."));
    }

    /// A spent budget answers "not known", so the filter keeps its separators.
    #[test]
    fn a_spent_budget_keeps_the_separators_7019() {
        let program =
            jq::parse_program_with_mode_and_extensions("\"x\"", jq::ParserMode::Yq, false)
                .expect("filter parses");
        let spent = core::cell::Cell::new(0);
        let cx = Cx::new(&spent, false);
        assert_eq!(result_node(&program.expr, ROOT, cx), None);
        assert!(!fresh_regardless(&program.expr, cx));
        let ample = core::cell::Cell::new(BUDGET);
        let cx = Cx::new(&ample, false);
        assert_eq!(result_node(&program.expr, ROOT, cx), Some(FRESH));
        assert!(fresh_regardless(&program.expr, cx));
    }
}
