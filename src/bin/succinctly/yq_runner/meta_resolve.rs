//! Which metadata writes (`style`, `tag`, `anchor`, comments) a program reaches, and on which nodes.

use super::*;

/// The ways through the commas of `stages`, each a plain run of stages: `. | (.a, .b)` is
/// `. | .a` and `. | .b`. `None` past a few dozen.
pub(super) fn comma_alternatives<'e>(stages: &[&'e Expr]) -> Option<Vec<Vec<&'e Expr>>> {
    const MOST: usize = 32;
    let mut ways: Vec<Vec<&Expr>> = vec![Vec::new()];
    for stage in stages {
        let next: Vec<Vec<&Expr>> = match strip_parens(stage) {
            Expr::Comma(items) => {
                let mut next = Vec::new();
                for item in items {
                    next.extend(comma_alternatives(&[item])?);
                }
                next
            }
            Expr::Pipe(inner) => comma_alternatives(&inner.iter().collect::<Vec<_>>())?,
            _ => vec![vec![*stage]],
        };
        if ways.len().checked_mul(next.len())? > MOST {
            return None;
        }
        ways = ways
            .iter()
            .flat_map(|way| next.iter().map(move |rest| [&way[..], &rest[..]].concat()))
            .collect();
    }
    Some(ways)
}

/// Whether `stage` is one key or index step, `?` included.
pub(super) fn is_key_or_index(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Field(_) | Expr::Index { .. } => true,
        e @ Expr::IndexExpr { target, .. } if e.literal_bracket_key().is_some() => {
            matches!(target.as_ref(), Expr::Identity)
        }
        Expr::Optional(inner) => is_key_or_index(inner),
        _ => false,
    }
}

/// Whether every output of a stage of a [`navigates_and_filters_only`] target can be the node it
/// is given.
fn may_answer_root(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Identity
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        | Expr::Builtin(Builtin::Select(_)) => true,
        Expr::Pipe(stages) => stages.iter().all(may_answer_root),
        Expr::Comma(items) => items.iter().all(may_answer_root),
        _ => false,
    }
}

/// Whether a sequence of stages can legitimately answer the document root (#8934): either every
/// stage keeps the root ([`may_answer_root`]), or a stage climbs via `parent` / `parent(n)` and
/// every stage after it keeps the root (without descending into `select` conditions, and keeping
/// `.all(...)` over commas so [`comma_alternatives`] checks mixed branches individually).
pub(super) fn stages_may_answer_root(stages: &[&Expr]) -> bool {
    fn stage_climbs_to_root(stage: &Expr) -> bool {
        match strip_parens(stage) {
            Expr::Builtin(Builtin::Parent | Builtin::ParentN(_)) => true,
            Expr::Optional(inner) | Expr::FirstExpr(inner) | Expr::LastExpr(inner) => {
                stage_climbs_to_root(inner)
            }
            Expr::Pipe(inner) => inner.iter().enumerate().any(|(i, s)| {
                stage_climbs_to_root(s) && inner[i + 1..].iter().all(may_answer_root)
            }),
            Expr::Comma(items) => !items.is_empty() && items.iter().all(stage_climbs_to_root),
            _ => false,
        }
    }
    if stages.iter().all(|stage| may_answer_root(stage)) {
        return true;
    }
    stages.iter().enumerate().any(|(i, stage)| {
        stage_climbs_to_root(stage) && stages[i + 1..].iter().all(|after| may_answer_root(after))
    })
}

/// Whether `write` is a `del()`.
pub(super) fn is_del(write: &Expr) -> bool {
    matches!(strip_parens(write), Expr::Builtin(Builtin::Del(_)))
}

/// Whether a selection's condition has an effect of its own (`input`, `debug`, `stderr`, `halt`,
/// `system`), which running it a second time would repeat (#8020, #8054).
pub(super) fn condition_has_effect(cond: &Expr) -> bool {
    jq::walk::uses_input_builtins(cond)
        || jq::walk::can_halt(cond)
        || jq::walk::contains_builtin(cond, |b| {
            matches!(
                b,
                Builtin::Debug | Builtin::DebugMsg(_) | Builtin::Stderr | Builtin::System(..)
            )
        })
}

/// Whether `cond` calls a `def` (a body a parsed program does not hold at the call).
pub(super) fn calls_a_def(cond: &Expr) -> bool {
    jq::walk::any_subexpr(cond, &mut |e| matches!(e, Expr::FuncCall { .. }))
}

/// Whether a body of the definitions `defs` (`FuncDef` nodes) has an effect of its own
/// ([`condition_has_effect`]) or raises (`error`), which a condition calling it would repeat or
/// whose message a resolution on the cursor would replace (#8054).
pub(super) fn defs_have_effect(defs: &[&Expr]) -> bool {
    defs.iter().any(|def| {
        matches!(def, Expr::FuncDef { body, .. }
            if condition_has_effect(body)
                || jq::walk::any_subexpr(body, &mut |e| matches!(e, Expr::Error(_))))
    })
}

/// Whether `target` can answer its own input, the document it starts at: `.`, `..` and `select`
/// pass it on, a step down (`.a`, `.[0]`, `.[]`, a slice) does not, a comma can when a member can,
/// and anything else (`first(..)`, whose yq answer differs from jq's) is taken to (#8054).
pub(super) fn may_yield_its_input(target: &Expr) -> bool {
    fn stage_may_climb(stage: &Expr) -> bool {
        match strip_parens(stage) {
            Expr::Builtin(Builtin::Parent | Builtin::ParentN(_)) => true,
            Expr::Optional(inner) | Expr::FirstExpr(inner) | Expr::LastExpr(inner) => {
                stage_may_climb(inner)
            }
            Expr::Pipe(stages) => stages.iter().enumerate().any(|(i, s)| {
                stage_may_climb(s) && stages[i + 1..].iter().all(may_yield_its_input)
            }),
            Expr::Comma(members) => members.iter().any(stage_may_climb),
            _ => false,
        }
    }
    match strip_parens(target) {
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate | Expr::Slice { .. } => false,
        Expr::Optional(inner) => may_yield_its_input(inner),
        Expr::Pipe(stages) => {
            stages.iter().all(may_yield_its_input)
                || stages.iter().enumerate().any(|(i, stage)| {
                    stage_may_climb(stage) && stages[i + 1..].iter().all(may_yield_its_input)
                })
        }
        Expr::Comma(members) => members.iter().any(may_yield_its_input),
        _ => true,
    }
}

/// Whether `--eval-all` answers `expr` as it would answer each document on its own because it is a
/// `del()` of its own that selects by node metadata (#8054): `ea 'del(.[] | select(style == ""))'`
/// deleted every key, as the owned value answers every node's style `""`.
///
/// The `del()` may sit below top-level `def`s, and its target navigates and filters only
/// ([`navigates_and_filters_only`]) and selects by node metadata, or calls a `def` that may
/// (`jq::yq_target_selects_by_node_metadata`). yq's `del` resolves its target over every document of
/// the context, and a `select` tests each node on its own, so each document's answer is its own;
/// the per-document route resolves the selection on each document's cursor
/// (`resolve_metadata_write_targets`). It stays on the owned route when:
///
/// - the target holds a slice, whose answer has no parent in yq either;
/// - the target can answer a document itself ([`may_yield_its_input`]): yq's delete walks the
///   matches of every document together, back to front, and stops at the first one with no
///   parent, so it removes the last matched document and keeps the matches before it, which no
///   document answers on its own;
/// - a condition has an effect of its own, or calls a `def` that has one or raises
///   ([`defs_have_effect`]), as the gate's dry run would repeat it;
/// - a condition the cursor resolution may refuse on some document ([`jq::yq_condition_shape_needs`]:
///   `length` over an alias, `== true` over `True`).
///
/// A write stays there too: its cursor resolution writes the nodes it finds, where yq creates a
/// key a navigation through a missing one names (`(.x[] | select(style == "")) = 1` gives
/// `x: []`).
pub(super) fn eval_all_metadata_write_per_document(expr: &Expr) -> bool {
    let mut defs = Vec::new();
    let mut program = expr;
    while let Expr::FuncDef { then, .. } = strip_parens(program) {
        defs.push(strip_parens(program));
        program = then;
    }
    let Expr::Builtin(Builtin::Del(target)) = strip_parens(program) else {
        return false;
    };
    jq::yq_target_selects_by_node_metadata(target, true)
        && navigates_and_filters_only(target)
        && !may_yield_its_input(target)
        && !jq::walk::any_subexpr(target, &mut |e| match e {
            // A slice answers a fresh array with no parent in yq (`CreateReplacement`), which stops
            // the delete's walk over every document, and the cursor's path of a node below one
            // holds a slice step the resolution cannot write back.
            Expr::Slice { .. } | Expr::SliceExpr { .. } => true,
            Expr::Builtin(Builtin::Select(cond)) | Expr::If { cond, .. } => {
                let needs = jq::yq_condition_shape_needs(cond);
                condition_has_effect(cond)
                    || (calls_a_def(cond) && defs_have_effect(&defs))
                    || needs.aliases_or_merge_keys
                    || needs.spelled_bools
                    || needs.spelled_nulls
            }
            _ => false,
        })
}

/// Whether `stage` only answers nodes, without choosing among them by a condition: navigation,
/// node readers (`is_reader`), and commas, pipes and `first`/`last` of them (#8020).
pub(super) fn answers_without_selecting(stage: &Expr, is_reader: &dyn Fn(&Expr) -> bool) -> bool {
    match strip_parens(stage) {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        | Expr::Literal(_) => true,
        e @ Expr::IndexExpr { target, .. } if e.literal_bracket_key().is_some() => {
            answers_without_selecting(target, is_reader)
        }
        Expr::Optional(inner)
        | Expr::FirstExpr(inner)
        | Expr::LastExpr(inner)
        | Expr::Builtin(Builtin::FirstStream(inner) | Builtin::LastStream(inner)) => {
            answers_without_selecting(inner, is_reader)
        }
        Expr::Pipe(stages) => stages
            .iter()
            .all(|s| answers_without_selecting(s, is_reader)),
        Expr::Comma(items) => items
            .iter()
            .all(|s| answers_without_selecting(s, is_reader)),
        other => is_reader(other),
    }
}

/// Whether `stage` only navigates, without a condition: keys, indexes, slices, `.[]`, `..`, through
/// pipes, commas, `?` and parentheses (#8020). The evaluator rewrites a reader tail after such a
/// navigation on the owned value; any other navigation is resolved on the cursor first.
pub(super) fn is_pure_navigation(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::ArrayKey(_)
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys => true,
        e @ Expr::IndexExpr { target, .. } if e.literal_bracket_key().is_some() => {
            is_pure_navigation(target)
        }
        Expr::Optional(inner) => is_pure_navigation(inner),
        Expr::Pipe(stages) => stages.iter().all(is_pure_navigation),
        Expr::Comma(items) => items.iter().all(is_pure_navigation),
        _ => false,
    }
}

/// Whether `expr` is a numeric literal (with optional unary negation) for `parent(n)` (#8934).
pub(super) fn is_numeric_parent_arg(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Literal(Literal::Int(_) | Literal::Float(_) | Literal::NumberLiteral(..)) => true,
        Expr::Negate(inner) => is_numeric_parent_arg(inner),
        _ => false,
    }
}

/// Whether every output of a write target is a node of the document it navigated to: `.`, `..`,
/// keys, indexes, `.[]`, slices and `select`, through pipes, commas, `?` and parentheses (#8020).
pub(super) fn navigates_and_filters_only(target: &Expr) -> bool {
    match strip_parens(target) {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        | Expr::Builtin(Builtin::Select(_) | Builtin::Parent) => true,
        Expr::Builtin(Builtin::ParentN(n)) => is_numeric_parent_arg(n),
        // A wildcard key (`.x.*`, `.a*`) or literal bracket key (`.m[~]`) names target members (#9330, #4136).
        e @ Expr::IndexExpr { target, key }
            if key.is_yq_wildcard_key() || e.literal_bracket_key().is_some() =>
        {
            navigates_and_filters_only(target)
        }
        // yq's `first(f)`/`last(f)` pick a child of the context (`first(.[]? | select(f))`).
        Expr::Optional(inner) | Expr::FirstExpr(inner) | Expr::LastExpr(inner) => {
            navigates_and_filters_only(inner)
        }
        Expr::Pipe(stages) => stages.iter().all(navigates_and_filters_only),
        Expr::Comma(items) => items.iter().all(navigates_and_filters_only),
        _ => false,
    }
}

/// Whether `expr` contains a `tag` metadata write anywhere (#2796): the one slot that changes
/// a value a `-o json` output prints (`tag = "!!str"` makes `1` the string `"1"`), so it needs
/// the metadata pass that output otherwise skips.
pub(super) fn writes_tag(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::MetaAssign {
                slot: MetaSlot::Tag,
                ..
            }
        )
    })
}

/// Whether `expr` contains an `explode(...)` write anywhere (#8740).
pub(super) fn writes_explode(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::MetaAssign {
                slot: MetaSlot::Explode,
                ..
            }
        )
    })
}

/// Whether `expr` contains an `alias` metadata write anywhere (#5483): the one slot that puts a
/// `*name` mark in a document that had none, so the soundness pass has to run for it.
pub(super) fn writes_alias(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::MetaAssign {
                slot: MetaSlot::Alias,
                ..
            }
        )
    })
}

/// Whether `expr` contains a `head_comment`, `foot_comment` or `comments` metadata write
/// anywhere (#2796).
pub(super) fn writes_head_foot_or_comments(expr: &Expr) -> bool {
    jq::walk::any_subexpr_outside_omit_keys(expr, &mut |e| {
        matches!(
            e,
            Expr::MetaAssign {
                slot: MetaSlot::HeadComment | MetaSlot::FootComment | MetaSlot::Comments,
                ..
            }
        )
    })
}

/// Resolve every `Expr::MetaAssign` pipe stage of `expr` into concrete
/// writes, evaluating each stage's target paths and right-hand side against
/// the document *that stage* sees -- `root_value` for the first stage, and
/// after that the (first) output of re-evaluating each preceding stage,
/// so `.a = 2 | .b line_comment = (.a | tostring)` writes `# 2` and `.a = 2
/// | .a line_comment |= . + "x"` writes `# 2x`, as in real yq (both
/// live-verified). Resolved before any per-result `CommentTree` exists,
/// since comment/style/anchor never depend on which result document is
/// being produced (unlike a real `set_path` write) and a validation
/// failure has to suppress the whole result the way real yq's own "error,
/// no document printed" contract does.
///
/// Returns `None` if anything failed (already reported via `sink`) -- the
/// caller must then suppress the whole result. Three things are *not*
/// failures: a target that resolves to no candidate at all (`.a[]` on a
/// scalar, `.zz[]`; a no-op in real yq too), a right-hand side that yields
/// nothing (`select(false)`; same), and a target or earlier stage whose
/// evaluation errors -- the real evaluation reports that, so the pass just
/// stops resolving there.
///
/// A write under a variable binding (`.b as $x | .a line_comment = $x`, #2705) is a pipe stage
/// of the binding's body, which the real evaluation reaches with `$x` already spliced in as a
/// literal: this pass does the same, evaluating the binding's source against the stage's
/// document and resolving the body once per output with `$x` substituted. Every fork's writes
/// are kept, in order, and applied to every result -- real yq's forks share the node, so the
/// last write wins in each result (`.[] as $x | .a line_comment = $x` prints the last `$x` in
/// both documents, live-verified).
///
/// A metadata write anywhere *else* (inside a `reduce`/`foreach` body, a destructuring `as`
/// pattern, a `def`, ...) is refused explicitly: this pass can't see the document such a write
/// would run against, and a silent no-op is the one outcome #798's own triage ruled out.
/// Non-generic callback for running a cursor query from [`resolve_one_meta_assign`] (#7069).
pub(super) type CursorEval<'t> = &'t dyn Fn(&Expr, &mut ErrorSink) -> Option<Vec<OwnedValue>>;

pub(super) fn resolve_meta_assign_writes(
    expr: &Expr,
    root_value: &OwnedValue,
    shares_nodes: impl FnOnce() -> bool,
    aliases: Option<&CommentTree>,
    sink: &mut ErrorSink,
) -> Option<Vec<ResolvedMetaWrite>> {
    resolve_meta_assign_writes_with_cursor(expr, root_value, shares_nodes, aliases, None, sink)
}

pub(super) fn resolve_meta_assign_writes_with_cursor(
    expr: &Expr,
    root_value: &OwnedValue,
    // Whether the document holds an alias, an explicit tag or a merge key, which `root_value` does
    // not hold as the document's nodes do (#8141); asked only when `expr` holds a metadata write.
    shares_nodes: impl FnOnce() -> bool,
    // The document's presentation tree beside `root_value`, which says where its aliases are
    // (#9313).
    aliases: Option<&CommentTree>,
    // Live cursor evaluator for stage-0 `(... | select(f)) style = "x"` key/value resolution.
    cursor_eval: Option<CursorEval<'_>>,
    sink: &mut ErrorSink,
) -> Option<Vec<ResolvedMetaWrite>> {
    let total = count_meta_assigns(expr);
    if total == 0 {
        return Some(Vec::new());
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    // This pass resolves the writes once, against the document it is handed: a filter that asks
    // which document or file it is on before a write (`select(di == 1) | .b comments = ""`)
    // would resolve for the wrong one and silently write nothing for the rest (#2796). A `di`
    // after the last write only shapes what is printed, which this pass never sees.
    if pipeline_asks_which_document(&stages) {
        sink.report(
            DiagStyle::Yq,
            &EvalError::new(
                "metadata assignment cannot depend on document_index/file_index/filename (it is \
                 resolved once, against the first document)",
            ),
            &no_location(),
        );
        return None;
    }
    if reachable_meta_assigns(&stages) != total {
        sink.report(
            DiagStyle::Yq,
            &EvalError::new(
                "metadata assignment (line_comment/head_comment/foot_comment/comments/style/anchor \
                 = ...) is only supported as a pipe stage, or under a plain `as $var` binding",
            ),
            &no_location(),
        );
        return None;
    }
    // A `def` that a stage ahead of the last write calls (#2679): each stage is re-evaluated
    // alone, with no `def` in scope, so the call fails, the pass stops resolving there and the
    // write is dropped without a word.
    let mut defs = Vec::new();
    leading_def_names(expr, &mut defs);
    let last_meta = stages
        .iter()
        .rposition(|s| reachable_meta_assigns(&[*s]) > 0)
        .unwrap_or(0);
    if stages[..last_meta]
        .iter()
        .any(|stage| calls_any_def(stage, &defs))
    {
        sink.report(
            DiagStyle::Yq,
            &EvalError::new(
                "metadata assignment is not supported behind a stage that calls a `def` (#2679)",
            ),
            &no_location(),
        );
        return None;
    }
    let mut out = Vec::new();
    let shared = shares_nodes();
    let nodes = DocNodes {
        shared,
        aliases,
        cursor_eval,
        positions: aliases
            .filter(|_| shared)
            .map_or_else(SharedNodes::default, SharedNodes::of)
            .into(),
    };
    if !resolve_pipeline_writes(&stages, root_value, true, true, nodes, sink, &mut out) {
        return None;
    }
    keep_last_tags(&mut out);
    // `""` and `"flow"` keep each key's type, so only a quoting style is held to this.
    if out.iter().any(|write| {
        matches!(write.effect, MetaEffect::KeyStyle { style, .. } if !matches!(style, "" | "flow"))
    }) && !keeps_restyled_keys(&stages, &mut 0)
    {
        sink.report(
            DiagStyle::Yq,
            &keys_style_unsupported(
                "a later stage other than a navigation, a `select`, `PATH.key = SCALAR` or \
                 `del(PATH.key)`",
            ),
            &no_location(),
        );
        return None;
    }
    Some(out)
}

/// Whether every stage after a `... style = "x"` leaves each mapping it restyled its own keys
/// (#7069). Those are restyled by their text once the whole filter has run, so a stage that can put
/// another key of the same text there would hand it the style, and a quoted `1` is no longer `1`.
///
/// `reached` is 0 up to that write, 1 after it, 2 after a `PATH.key = SCALAR`, from where only a
/// one-step write surely makes no new mapping, and 3 after a `del` or a navigation, from where none
/// does.
#[cold]
#[inline(never)]
fn keeps_restyled_keys(stages: &[&Expr], reached: &mut u8) -> bool {
    fn names_a_key(path: &Expr) -> bool {
        match path {
            Expr::Field(_) => true,
            Expr::IndexExpr { target, .. } => {
                path.literal_bracket_key().is_some() && lands_on_a_node(target)
            }
            Expr::Paren(inner) => names_a_key(inner),
            Expr::Pipe(steps) => lands_on_a_node(path) && steps.last().is_some_and(names_a_key),
            _ => false,
        }
    }
    stages.iter().all(|stage| {
        let stage = strip_parens(stage);
        let kept = match stage {
            Expr::MetaAssign { target, slot, .. } => {
                let branches = jq::yq_meta_target_branches(target);
                if matches!(slot, MetaSlot::Style)
                    && branches
                        .iter()
                        .any(|b| values_under_dots(b).is_some() || dots_select_branch(b))
                {
                    *reached = (*reached).max(1);
                }
                !matches!(slot, MetaSlot::KeyName)
            }
            Expr::As { body, .. } if reachable_meta_assigns(&[stage]) > 0 => {
                let mut inner = Vec::new();
                flatten_pipe_stages(body, &mut inner);
                keeps_restyled_keys(&inner, reached)
            }
            // The binding's body is not looked into.
            Expr::YqAsWithOuter(_) if reachable_meta_assigns(&[stage]) > 0 => return false,
            Expr::Assign { path, value } => {
                let one_step = matches!(strip_parens(path), Expr::Field(_));
                let kept = matches!(strip_parens(value), Expr::Literal(_))
                    && names_a_key(path)
                    && *reached < if one_step { 3 } else { 2 };
                *reached = if *reached == 1 { 2 } else { *reached };
                kept
            }
            Expr::Builtin(Builtin::Select(_) | Builtin::SortKeys(_)) => true,
            _ if is_value_identity_stage(stage) => true,
            _ => {
                *reached = if *reached > 0 { 3 } else { 0 };
                match stage {
                    Expr::Builtin(Builtin::Del(path)) => names_a_key(path),
                    _ => lands_on_a_node(stage),
                }
            }
        };
        kept || *reached == 0
    })
}

/// Whether `expr` asks which document or file it is on.
fn asks_which_document(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::DocumentIndex | Builtin::FileIndex | Builtin::Filename
        )
    })
}

/// Whether a stage of `stages` up to and including the last one that holds a metadata write asks
/// which document or file it is on (#2796). A stage under a plain `as $var` binding counts the
/// same way, the binding's source included: [`resolve_pipeline_writes`] resolves its body against
/// the document it is handed, with nothing to answer `di` from.
fn pipeline_asks_which_document(stages: &[&Expr]) -> bool {
    let through_last_meta = stages
        .iter()
        .rposition(|s| reachable_meta_assigns(&[*s]) > 0)
        .map_or(0, |last| last + 1);
    stages[..through_last_meta].iter().any(|stage| match stage {
        Expr::As { expr, body, .. } if reachable_meta_assigns(&[*stage]) > 0 => {
            let mut inner = Vec::new();
            flatten_pipe_stages(body, &mut inner);
            asks_which_document(expr) || pipeline_asks_which_document(&inner)
        }
        Expr::YqAsWithOuter(b) if reachable_meta_assigns(&[*stage]) > 0 => {
            let mut inner = Vec::new();
            flatten_pipe_stages(&b.body, &mut inner);
            asks_which_document(&b.expr)
                || asks_which_document(&b.outer)
                || pipeline_asks_which_document(&inner)
        }
        _ => asks_which_document(stage),
    })
}

/// How many `Expr::MetaAssign` nodes [`resolve_pipeline_writes`] reaches in `stages`: the
/// stages that are one, plus those under a plain `as $var` binding's body, however deep.
pub(super) fn reachable_meta_assigns(stages: &[&Expr]) -> usize {
    stages
        .iter()
        .map(|stage| match stage {
            Expr::MetaAssign { slot, .. } => usize::from(*slot != MetaSlot::KeyName),
            Expr::As { body, .. } => {
                let mut inner = Vec::new();
                flatten_pipe_stages(body, &mut inner);
                reachable_meta_assigns(&inner)
            }
            Expr::YqAsWithOuter(b) => {
                let mut inner = Vec::new();
                flatten_pipe_stages(&b.body, &mut inner);
                reachable_meta_assigns(&inner)
            }
            _ => 0,
        })
        .sum()
}

/// Resolve metadata writes inside an `Expr::As` or `Expr::YqAsWithOuter` stage (#8963): returns
/// `None` when the source failed so the caller breaks out and leaves reporting to the real run.
#[allow(clippy::too_many_arguments)]
fn resolve_as_meta_writes(
    expr: &Expr,
    var: &str,
    body: &Expr,
    outer: Option<&Expr>,
    current: &OwnedValue,
    exact: bool,
    nodes: DocNodes<'_>,
    sink: &mut ErrorSink,
    out: &mut Vec<ResolvedMetaWrite>,
) -> Option<bool> {
    // Evaluate `expr` under yq's read-only `as` source scope (#2650, #8963): absent keys yield
    // empty rather than `null`, matching runtime evaluation.
    const PROBE_VAR: &str = "\u{1}meta-as-probe";
    let probe = Expr::As {
        expr: Box::new(expr.clone()),
        var: PROBE_VAR.to_string(),
        body: Box::new(Expr::Var(PROBE_VAR.to_string())),
    };
    let bound = evaluate_input_quiet(current, &probe)?;
    if bound.is_empty() {
        let body: std::borrow::Cow<'_, Expr> = match outer {
            Some(outer_expr) => {
                std::borrow::Cow::Owned(jq::substitute_var_expr_yq(body, var, outer_expr))
            }
            None => std::borrow::Cow::Borrowed(body),
        };
        let mut inner = Vec::new();
        flatten_pipe_stages(&body, &mut inner);
        return Some(resolve_pipeline_writes(
            &inner, current, exact, false, nodes, sink, out,
        ));
    }
    for value in &bound {
        let body = jq::substitute_vars_yq(body, [(var, value)]);
        let mut inner = Vec::new();
        flatten_pipe_stages(&body, &mut inner);
        if !resolve_pipeline_writes(&inner, current, exact, false, nodes.clone(), sink, out) {
            return Some(false);
        }
    }
    Some(true)
}

/// Drop each `tag =` write that a later one on the same node replaces (#2796): in yq a node has one
/// tag, so `.a tag = "!!float" | .a tag = "!!str"` is `.a tag = "!!str"`. Applying both would take
/// the first for a tag of the document, which is written even where it is the scalar's own.
///
/// Only where the output is YAML with its quotes ([`YAML_OUTPUT`]). Elsewhere [`apply_tag`] reads a
/// quoted scalar as what its text says only when it already has a tag, so the first write is what
/// makes `.a tag = "!foo" | .a tag = "!!int"` over `a: "1"` the number `1` that yq's JSON has.
fn keep_last_tags(writes: &mut Vec<ResolvedMetaWrite>) {
    if !YAML_OUTPUT.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let mut tags = writes
        .iter()
        .filter(|write| matches!(write.effect, MetaEffect::Tag(_)))
        .map(|write| write.batch);
    // The targets of one assignment are not checked against each other.
    let first = tags.next();
    if tags.all(|batch| Some(batch) == first) {
        return;
    }
    let mut later = BTreeSet::new();
    let mut kept: Vec<bool> = writes
        .iter()
        .rev()
        .map(|write| {
            !matches!(write.effect, MetaEffect::Tag(_))
                || later.insert((write.path.as_slice(), write.on_key))
        })
        .collect();
    writes.retain(|_| kept.pop() == Some(true));
}

/// For the output formats other than YAML, add the type each node is left with by the last `tag =` on
/// it (#10097), where that is a core tag and every stage after the write keeps the node's value
/// ([`keeps_values_at`]): yq gives a node written later the tag of what is written.
///
/// In a document whose nodes are `shared`, a later stage can write the node through another path
/// (`.b.p = "ok"` or `.b.p tag = "!!str"`, with `b` an alias of the mapping), so only comments and
/// styles may follow there.
///
/// Only for the writes of `stages` themselves, not those in a binding's body. `starts` is the length
/// of `out` before each stage; it is short where a stage failed to evaluate.
fn type_by_last_tags(
    stages: &[&Expr],
    starts: &[usize],
    shared: bool,
    out: &mut Vec<ResolvedMetaWrite>,
) {
    let keeps = |stage: &Expr, path: &[MetaPathStep]| match stage {
        Expr::MetaAssign { slot, .. } if shared => matches!(
            slot,
            MetaSlot::LineComment
                | MetaSlot::HeadComment
                | MetaSlot::FootComment
                | MetaSlot::Comments
                | MetaSlot::Style
        ),
        _ if shared => is_value_identity_stage(stage),
        _ => keeps_values_at(stage, path),
    };
    if YAML_OUTPUT.load(std::sync::atomic::Ordering::SeqCst) || starts.len() != stages.len() {
        return;
    }
    let mut last = BTreeMap::new();
    for (i, write) in out.iter().enumerate() {
        if matches!(write.effect, MetaEffect::Tag(_)) && !write.on_key {
            last.insert(write.path.as_slice(), i);
        }
    }
    let mut typed = Vec::new();
    for (i, write) in out.iter().enumerate() {
        let MetaEffect::Tag(tag) = &write.effect else {
            continue;
        };
        if last.get(write.path.as_slice()) != Some(&i)
            || !matches!(tag.as_str(), "!!int" | "!!float" | "!!bool" | "!!null")
        {
            continue;
        }
        let after = starts.partition_point(|start| *start <= i);
        if matches!(
            stages[after - 1],
            Expr::MetaAssign { .. } | Expr::Assign { .. }
        ) && stages[after..]
            .iter()
            .all(|stage| keeps(stage, &write.path))
        {
            typed.push(ResolvedMetaWrite {
                batch: out.len(),
                path: write.path.clone(),
                on_key: false,
                effect: MetaEffect::TypedBy(tag.clone()),
            });
        }
    }
    out.append(&mut typed);
}

/// Where `stage` is `PATH = LITERAL` or `PATH |= LITERAL`, untag the node at `PATH` if an earlier
/// stage wrote its tag (#2796). yq gives the node the literal's tag with its value, so
/// `.a tag = "!!str" | .a = 2` is `a: 2`, where a tag applied to the finished document would quote
/// the `2`. It keeps an application's tag (`!foo`), and a tag the literal has anyway, which a node
/// tagged in the source goes on printing (`a: !foo 1` with `!!str` and then `"x"` is `a: !!str x`).
///
/// The writes stay in `out`, whose length numbers the assignments ([`ResolvedMetaWrite::batch`]).
fn untag_replaced_values(stage: &Expr, out: &mut [ResolvedMetaWrite]) {
    let (Expr::Assign { path, value }
    | Expr::Update {
        path,
        filter: value,
    }) = stage
    else {
        return;
    };
    if !is_closed_literal(value)
        || !out
            .iter()
            .any(|write| matches!(write.effect, MetaEffect::Tag(_)))
    {
        return;
    }
    let Some(path) = static_meta_path(path) else {
        return;
    };
    let written = out.iter().rev().find_map(|write| match &write.effect {
        MetaEffect::Tag(tag) if write.path == path => Some(tag.as_str()),
        _ => None,
    });
    let Some(tag) = written.filter(|tag| tag.is_empty() || tag.starts_with("!!")) else {
        return;
    };
    let given = evaluate_input_quiet(&OwnedValue::Null, value).and_then(|mut values| values.pop());
    if given.is_none_or(|given| core_tag_of(&given) == tag) {
        return;
    }
    for write in out {
        if matches!(write.effect, MetaEffect::Tag(_)) && write.path == path {
            write.effect = MetaEffect::Untag;
        }
    }
}

/// `expr` as the path of one node, if it is spelled out (`.a.b`, `.l[0]`).
pub(super) fn static_meta_path(expr: &Expr) -> Option<Vec<MetaPathStep>> {
    let mut steps = Vec::new();
    if !static_path_steps(expr, &mut steps) {
        return None;
    }
    meta_path_of_path_steps(&steps)
}

/// Whether one of two paths can be the other's node or one above it. A key and an index may name
/// the same member (`.m["1"]` and `.m[1]`).
fn may_nest(a: &[MetaPathStep], b: &[MetaPathStep]) -> bool {
    a.iter().zip(b).all(|(a, b)| match (a, b) {
        (MetaPathStep::Key(a), MetaPathStep::Key(b)) => a == b,
        (MetaPathStep::Index(a), MetaPathStep::Index(b)) => a == b,
        _ => true,
    })
}

/// Whether `stage` surely gives no node at, above or under `kept` a new value: a metadata
/// write, or a literal or another node written elsewhere.
fn keeps_values_at(stage: &Expr, kept: &[MetaPathStep]) -> bool {
    match stage {
        Expr::MetaAssign { slot, .. } => *slot != MetaSlot::KeyName,
        Expr::Assign { path, value }
        | Expr::Update {
            path,
            filter: value,
        }
        | Expr::CompoundAssign { path, value, .. }
        | Expr::AlternativeAssign { path, value } => {
            (is_closed_literal(value) || static_meta_path(value).is_some())
                && static_meta_path(path).is_some_and(|written| !may_nest(&written, kept))
        }
        _ => is_value_identity_stage(stage),
    }
}

/// Whether `stage`, run after a copy to `to`, leaves the copy the tag and style it was given: a
/// value or a style once written as a string does not become its own type again.
fn keeps_marks_at(stage: &Expr, to: &[MetaPathStep]) -> bool {
    match stage {
        Expr::MetaAssign {
            slot:
                MetaSlot::LineComment
                | MetaSlot::HeadComment
                | MetaSlot::FootComment
                | MetaSlot::Comments
                | MetaSlot::Anchor,
            ..
        } => true,
        Expr::MetaAssign { target, .. } => {
            static_meta_path(target).is_some_and(|written| !may_nest(&written, to))
        }
        _ => keeps_values_at(stage, to),
    }
}

/// Where stage `nth` is `T = S`, give `T` the `tag =` and `style =` writes made so far at and under
/// `S` (#10093): yq copies the node with them, so `.r tag = "!!str" | .c = .r` over `r: 3` is
/// `c: "3"`, where the value alone is `3`. A node has one tag and one style, so the last of each
/// counts.
///
/// The writes are applied to the finished document, so only where `S` holds from the first of them
/// to the copy, and `T` from the copy to the end, the value they were made for
/// ([`keeps_values_at`]), and `T` the marks ([`keeps_marks_at`]). `S` must be there: yq writes
/// nothing for `.z = .r.k` over `r: 3`. yq keeps an application's tag and a style that `T` has of
/// its own, so `T` must be absent, or a plain scalar of the document that nothing has written to.
///
/// `starts` is the length of `out` before each stage up to this one, `current` what the stage sees
/// and `source` the presentation of the document the pipe began with.
fn carry_writes_to_copy(
    stages: &[&Expr],
    nth: usize,
    starts: &[usize],
    current: &OwnedValue,
    source: Option<&CommentTree>,
    out: &mut Vec<ResolvedMetaWrite>,
) {
    let Expr::Assign { path, value } = stages[nth] else {
        return;
    };
    // A stage that failed to evaluate left `current` behind.
    if out.is_empty() || starts.len() != nth + 1 {
        return;
    }
    let (Some(to), Some(from)) = (static_meta_path(path), static_meta_path(value)) else {
        return;
    };
    if may_nest(&to, &from) || owned_value_at(current, &from).is_none() {
        return;
    }
    // The other encoders write no style, and read a restyled scalar as a string.
    let styled = YAML_OUTPUT.load(std::sync::atomic::Ordering::SeqCst);
    let mut first = None;
    let mut carried: Vec<ResolvedMetaWrite> = Vec::new();
    for (i, write) in out.iter().enumerate() {
        if write.path.len() >= to.len() && may_nest(&write.path, &to) {
            return;
        }
        let Some(under) = write.path.strip_prefix(from.as_slice()) else {
            continue;
        };
        let effect = match &write.effect {
            MetaEffect::KeyStyle { .. }
            | MetaEffect::Untag
            | MetaEffect::Alias(_)
            | MetaEffect::Explode
            // Not placed on `S` itself as yq does beside a `tag = ""`.
            | MetaEffect::Style("tagged") => return,
            _ if write.on_key => continue,
            // yq reads a collection tagged so as no collection once something in it is written.
            MetaEffect::Tag(tag)
                if tag == "!!null"
                    && matches!(
                        owned_value_at(current, &write.path),
                        Some(OwnedValue::Object(_) | OwnedValue::Array(_))
                    ) =>
            {
                return;
            }
            MetaEffect::Tag(tag) => MetaEffect::Tag(tag.clone()),
            MetaEffect::Style(style) if styled => MetaEffect::Style(style),
            _ => continue,
        };
        first.get_or_insert(i);
        let path = [&to[..], under].concat();
        carried.retain(|earlier| {
            earlier.path != path
                || core::mem::discriminant(&earlier.effect) != core::mem::discriminant(&effect)
        });
        carried.push(ResolvedMetaWrite {
            batch: out.len(),
            path,
            on_key: false,
            effect,
        });
    }
    let Some(first) = first else {
        return;
    };
    let since = starts
        .partition_point(|start| *start <= first)
        .saturating_sub(1);
    let holds = |stages: &[&Expr], path: &[MetaPathStep]| {
        stages.iter().all(|stage| keeps_values_at(stage, path))
    };
    // This refuses a copy of a copy too, whose value `current` need not have yet.
    if !holds(&stages[since..nth], &from)
        || !holds(&stages[since..nth], &to)
        || !stages[nth + 1..]
            .iter()
            .all(|stage| keeps_marks_at(stage, &to))
    {
        return;
    }
    let takes_both = match owned_value_at(current, &to) {
        None => true,
        Some(OwnedValue::Object(_) | OwnedValue::Array(_)) => false,
        Some(_) => {
            holds(&stages[..since], &to)
                && source
                    .and_then(|tree| comment_tree_at_path(tree, &tree_steps_of(&to)))
                    .is_some_and(|node| node.meta().style.is_empty() && node.meta().tag().is_none())
        }
    };
    if takes_both {
        out.append(&mut carried);
    }
}

/// Resolve the metadata writes of one flattened pipeline into `out`, `current` being the
/// document its first stage sees. Returns `false` (already reported via `sink`) only on a
/// genuine validation failure; see [`resolve_meta_assign_writes`] for what is not one.
fn resolve_pipeline_writes(
    stages: &[&Expr],
    current: &OwnedValue,
    // Whether `current` is the only node of the context list the first stage sees (#8164).
    mut exact: bool,
    // Whether no stage ahead of `stages` was run by this pass at all: inside a binding's body the
    // stages before the binding were (#8180).
    top: bool,
    mut nodes: DocNodes<'_>,
    sink: &mut ErrorSink,
    out: &mut Vec<ResolvedMetaWrite>,
) -> bool {
    let last_meta = stages
        .iter()
        .rposition(|s| reachable_meta_assigns(&[*s]) > 0)
        .unwrap_or(0);
    let mut current = std::borrow::Cow::Borrowed(current);
    // #10093: an alias, a source tag or a merge key has a copy take more than the writes.
    let carries = top && !nodes.shared;
    let source = nodes.aliases;
    // #10179: a `del` that counts from the end needs the document it runs on.
    let slots = if carries && exact {
        slot_stages(stages)
    } else {
        Vec::new()
    };
    let walk_to = slots
        .iter()
        .rposition(SlotStage::counts_from_the_end)
        .map_or(last_meta, |del| del.max(last_meta));
    let mut scalars = Vec::new();
    let mut starts = Vec::new();
    for (i, stage) in stages.iter().enumerate() {
        starts.push(out.len());
        match stage {
            Expr::MetaAssign {
                target,
                slot,
                value,
                is_update,
            } => {
                // #8141: whether `current` holds the targets as the document's nodes are, with no
                // alias, explicit tag or merge key that it reads otherwise.
                let form = MetaWriteForm {
                    update: *is_update,
                    own_nodes: !nodes.shared,
                    aliases: nodes.aliases,
                    cursor_eval: nodes.cursor_eval,
                    positions: &nodes.positions,
                };
                if !resolve_one_meta_assign(target, *slot, value, form, &current, sink, out) {
                    return false;
                }
                if !slots.is_empty() {
                    let new = out[scalars.len()..].iter();
                    scalars.extend(new.map(|write| scalar_at(&current, &write.path)));
                }
            }
            Expr::As { expr, var, body } if reachable_meta_assigns(&[*stage]) > 0 => {
                match resolve_as_meta_writes(
                    expr,
                    var,
                    body,
                    None,
                    &current,
                    exact,
                    nodes.clone(),
                    sink,
                    out,
                ) {
                    Some(true) => {}
                    Some(false) => return false,
                    None => break,
                }
            }
            Expr::YqAsWithOuter(b) if reachable_meta_assigns(&[*stage]) > 0 => {
                match resolve_as_meta_writes(
                    &b.expr,
                    &b.var,
                    &b.body,
                    Some(&b.outer),
                    &current,
                    exact,
                    nodes.clone(),
                    sink,
                    out,
                ) {
                    Some(true) => {}
                    Some(false) => return false,
                    None => break,
                }
            }
            _ => {
                untag_replaced_values(stage, out);
                if carries && exact {
                    carry_writes_to_copy(stages, i, &starts, &current, source, out);
                    slide_past_del(&slots, i, &starts, &current, &scalars, out);
                }
            }
        }
        if i >= walk_to {
            break;
        }
        if !is_value_identity_stage(stage) {
            match evaluate_input_quiet(&current, stage) {
                // #8164: the stage left the document's context list empty (`current` is the one
                // node of that list while each stage before answered once). yq still evaluates a
                // metadata write's right side over the empty list and raises its error, so the
                // writes right after this stage raise an `error(...)` there.
                Some(next) if next.is_empty() => {
                    if exact {
                        // #8180: whether the stages up to this one answer here as they do with
                        // the document's own nodes, metadata and variables.
                        let faithful = top
                            && !nodes.shared
                            && stages[..=i].iter().copied().all(jq::yq_keeps_empty_list);
                        return !raise_meta_writes_over_empty_list(
                            &stages[i + 1..],
                            faithful,
                            sink,
                        );
                    }
                    break;
                }
                Some(mut next) => {
                    exact &= next.len() == 1;
                    let mut next_doc = next.swap_remove(0);
                    if !nodes.positions.is_empty() {
                        let pos = std::rc::Rc::make_mut(&mut nodes.positions);
                        pos.after_stage(stage, &current, &mut next_doc);
                    }
                    current = std::borrow::Cow::Owned(next_doc);
                    // Where an alias is after a stage other than a `select`, which passes its
                    // input on, the document's tree no longer says.
                    if !matches!(stage, Expr::Builtin(Builtin::Select(_))) {
                        nodes.aliases = None;
                        nodes.cursor_eval = None;
                    }
                }
                None => break,
            }
        }
    }
    // No metadata write is left to resolve, but a value written now can still replace a tag or
    // copy a node that has one.
    let walked = starts.len();
    for (i, stage) in stages.iter().enumerate().skip(walked.max(last_meta + 1)) {
        starts.push(out.len());
        untag_replaced_values(stage, out);
        if carries && exact {
            carry_writes_to_copy(stages, i, &starts, &current, source, out);
            // A stage that failed to evaluate left `current` behind.
            if walked > walk_to {
                slide_past_del(&slots, i, &starts, &current, &scalars, out);
            }
        }
    }
    if top {
        type_by_last_tags(stages, &starts, nodes.shared, out);
    }
    true
}

/// The metadata write right after a stage that left the context list empty (#8164), when its right
/// side is a bare `error(M)` (in parentheses or not): yq evaluates a metadata write's right side
/// over its whole context list, an empty one included, so the error is reported here as yq raises
/// it. Nothing else is evaluated: the stages before were run by this pass without the document's
/// metadata, its variables or its side effects, so a right side that reads them could answer
/// differently here than in the real evaluation (`($x // error("x"))`). `true` when it reported.
/// An `env(NAME)` of an unset variable ([`jq::yq_raising_env_read`]) is raised as the bare
/// `error(M)` is, and so is a `style` that is a constant yq knows no style by
/// ([`jq::yq_refused_style`]).
///
/// #8180 widens what is asked, only when `faithful`: the stages up to the empty one read only
/// values ([`jq::yq_keeps_empty_list`]), outside a binding's body, in a document without an alias,
/// an explicit tag or a merge key, so the list is empty here as in the real run. Otherwise a
/// stage that reads metadata may raise there first, and yq raises that error instead (`select(.v
/// | tag == "!foo") | .v |= . - 1 | ...` raises the subtraction's error, #8240's review).
/// - stages between the empty one and the write that keep the empty list empty and run nothing
///   (`select`, and writes of a value that reads nothing but the document's values), which yq runs
///   over the empty list before the write
///   (`select(.z) | .b line_comment = .c | .d line_comment = error("x")`);
/// - a message yq renders as this evaluator does ([`is_constant_message`]: `error("x" + "y")`);
/// - a message that only navigates (`error(.v)`), which over the empty list answers nothing, so yq
///   raises `aborted`;
/// - any pure raising right side ([`empty_list_rhs_raise`]) behind [`jq::yq_keeps_empty_after_empty`].
#[cold]
#[inline(never)]
fn raise_meta_writes_over_empty_list(
    stages: &[&Expr],
    faithful: bool,
    sink: &mut ErrorSink,
) -> bool {
    let mut found = None;
    let mut passed_over = false;
    for stage in stages {
        let stage = strip_parens(stage);
        match stage {
            Expr::MetaAssign {
                slot,
                value,
                is_update: false,
                ..
            } if *slot != MetaSlot::KeyName => {
                let whatever_the_list = match strip_parens(value) {
                    _ if passed_over => None,
                    error @ Expr::Error(Some(m)) if is_literal_message(m) => Some(error),
                    other => jq::yq_raising_env_read(other),
                };
                let raise = whatever_the_list
                    .map(EmptyRhsRaise::Error)
                    .or_else(|| faithful.then_some(&**value).and_then(empty_list_rhs_raise))
                    .or_else(|| refused_style(*slot, value).map(EmptyRhsRaise::Style));
                if let Some(raise) = raise {
                    found = Some(raise);
                    break;
                }
            }
            _ => {}
        }
        // #8180: a stage between the empty one and the write is passed over only when the pass saw
        // the list empty as the real run does.
        if !faithful || !jq::yq_keeps_empty_after_empty(stage) {
            return false;
        }
        passed_over = true;
    }
    let Some(found) = found else {
        return false;
    };
    let wrapped;
    let raise = match found {
        EmptyRhsRaise::Error(expr) => expr,
        EmptyRhsRaise::Aborted => {
            wrapped = Expr::Error(Some(Box::new(Expr::Builtin(Builtin::Empty))));
            &wrapped
        }
        EmptyRhsRaise::Scalar(lit) => {
            wrapped = Expr::Error(Some(Box::new(lit.clone())));
            &wrapped
        }
        EmptyRhsRaise::Style(style) => {
            let null = OwnedValue::Null;
            return raise_meta_assign_without_target(WritableSlot::Style, style, &null, sink);
        }
    };
    let Ok(doc) = OwnedValue::Null
        .reindexed_without_provenance::<jq::JqSemantics>()
        .map(std::rc::Rc::new)
    else {
        return false; // patchcov: coverage tolerate-line reason="unreachable: `null` always reindexes"
    };
    match jq::eval_reindexed_document::<YqSemantics>(raise, &doc) {
        QueryResult::Error(e) => {
            sink.report(DiagStyle::Yq, &e, &no_location());
            true
        }
        _ => false, // patchcov: coverage tolerate-line reason="unreachable: `error(M)` of a constant or of `empty` always raises"
    }
}

/// What a metadata write's right side raises over an empty context list (#8180).
enum EmptyRhsRaise<'a> {
    Error(&'a Expr),
    Aborted,
    Scalar(&'a Expr),
    /// A constant that names no style.
    Style(&'a Expr),
}

/// The constant a `style =` is refused for ([`jq::yq_refused_style`]), `None` for another slot.
fn refused_style(slot: MetaSlot, value: &Expr) -> Option<&Expr> {
    (slot == MetaSlot::Style)
        .then_some(value)
        .and_then(jq::yq_refused_style)
}

/// Whether `expr` has a top-level non-update metadata write after stage 0 that raises over empty.
pub(super) fn has_raising_empty_meta_write(expr: &Expr) -> bool {
    if count_meta_assigns(expr) == 0 {
        return false;
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    stages.iter().skip(1).any(|s| {
        matches!(
            strip_parens(s),
            Expr::MetaAssign {
                slot,
                value,
                is_update: false,
                ..
            } if *slot != MetaSlot::KeyName
                && (empty_list_rhs_raise(value).is_some()
                    || refused_style(*slot, value).is_some())
        )
    })
}

/// Check a top-level pipeline that skipped [`resolve_meta_assign_writes`] (`| 1`, nav between
/// writes, `-o json`) for a raising metadata write behind an empty stage (#8180).
#[cold]
#[inline(never)]
pub(super) fn check_empty_list_meta_writes(
    expr: &Expr,
    root_value: &OwnedValue,
    sink: &mut ErrorSink,
) -> bool {
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let mut current = std::borrow::Cow::Borrowed(root_value);
    for (i, stage) in stages.iter().enumerate() {
        if matches!(
            strip_parens(stage),
            Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName
        ) || !jq::yq_keeps_empty_list(stage)
        {
            break;
        }
        if is_value_identity_stage(stage) {
            continue;
        }
        match evaluate_input_quiet(&current, stage) {
            Some(next) if next.is_empty() => {
                return !raise_meta_writes_over_empty_list(&stages[i + 1..], true, sink);
            }
            Some(mut next) if next.len() == 1 => {
                current = std::borrow::Cow::Owned(next.swap_remove(0));
            }
            _ => break,
        }
    }
    true
}

/// Whether `rhs` over an empty list terminates without side effects and raises as in yq (#8180).
fn empty_list_rhs_raise(rhs: &Expr) -> Option<EmptyRhsRaise<'_>> {
    let stripped = strip_parens(rhs);
    if let Some(read) = jq::yq_raising_env_read(stripped) {
        return Some(EmptyRhsRaise::Error(read));
    }
    match stripped {
        Expr::Error(Some(message)) if is_constant_message(message) => {
            Some(EmptyRhsRaise::Error(stripped))
        }
        Expr::Error(Some(message)) if empty_list_message_is_empty(message) => {
            Some(EmptyRhsRaise::Aborted)
        }
        Expr::Comma(branches) => {
            for branch in branches {
                if let Some(raise) = empty_list_rhs_raise(branch) {
                    return Some(raise);
                }
                if !jq::yq_empty_rhs_harmless(branch) {
                    return None;
                }
            }
            None
        }
        Expr::Pipe(stages) => {
            let mut value: Option<&Expr> = None;
            for stage in stages {
                let stage = strip_parens(stage);
                match value {
                    None => {
                        if let Some(raise) = empty_list_rhs_raise(stage) {
                            return Some(raise);
                        }
                        if is_rendered_scalar(stage) {
                            value = Some(stage);
                        } else if !jq::yq_keeps_empty_after_empty(stage) {
                            return None;
                        }
                    }
                    Some(lit) => match stage {
                        Expr::Error(Some(message)) if is_constant_message(message) => {
                            return Some(EmptyRhsRaise::Error(stage));
                        }
                        Expr::Error(Some(message))
                            if matches!(strip_parens(message), Expr::Identity) =>
                        {
                            return Some(EmptyRhsRaise::Scalar(lit));
                        }
                        Expr::Builtin(Builtin::Select(cond)) => match strip_parens(cond) {
                            Expr::Literal(Literal::Bool(true)) => {}
                            Expr::Literal(Literal::Bool(false) | Literal::Null) => value = None,
                            _ => return None,
                        },
                        other if is_rendered_scalar(other) => value = Some(other),
                        _ => return None,
                    },
                }
            }
            None
        }
        Expr::Alternative(left, right) | Expr::Or(left, right) => empty_list_rhs_raise(left)
            .or_else(|| {
                matches!(
                    strip_parens(left),
                    Expr::Literal(Literal::Bool(false) | Literal::Null)
                )
                .then_some(&**right)
                .and_then(empty_list_rhs_raise)
            }),
        Expr::And(left, right) => empty_list_rhs_raise(left).or_else(|| {
            matches!(strip_parens(left), Expr::Literal(Literal::Bool(true)))
                .then_some(&**right)
                .and_then(empty_list_rhs_raise)
        }),
        Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
            empty_list_rhs_raise(left).or_else(|| {
                jq::yq_is_small_scalar(left)
                    .then_some(&**right)
                    .and_then(empty_list_rhs_raise)
            })
        }
        _ => None,
    }
}

/// Whether `expr` yields zero nodes over an empty list in yq v4.53.3 (`error(expr)` -> `aborted`).
fn empty_list_message_is_empty(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Builtin(Builtin::Empty | Builtin::Select(_)) => true,
        Expr::Arithmetic {
            op, left, right, ..
        } if matches!(op, ArithOp::Add | ArithOp::Sub)
            || matches!(op, ArithOp::Mul(flags) if *flags == MergeFlags::default()) =>
        {
            empty_list_message_is_empty(left)
                || (jq::yq_is_small_scalar(left) && empty_list_message_is_empty(right))
        }
        Expr::Alternative(left, _) => empty_list_message_is_empty(left),
        Expr::Pipe(stages) => stages.iter().all(empty_list_message_is_empty),
        Expr::Comma(items) => items.iter().all(empty_list_message_is_empty),
        other => jq::yq_navigates_only(other),
    }
}

/// Whether `message` is a literal (#8164): raised right after the empty stage whatever the list
/// holds.
fn is_literal_message(message: &Expr) -> bool {
    matches!(strip_parens(message), Expr::Literal(_))
}

/// Whether `message` is a value yq renders as this evaluator does, the same whatever the context
/// list holds (#8180): a scalar literal, strings joined with `+`, or `+`, `-` or `*` of two small
/// integers or strings (`error("x" + "y")`, `error(2 * 3)`, `error(1 - "a")`). Not `/` or `%`,
/// whose results render differently (`4 / 2` is `2` in yq and `2.0` here), nor an integer spelled
/// otherwise than its value (`-0`, `0x1`) or large enough to overflow.
fn is_constant_message(message: &Expr) -> bool {
    match strip_parens(message) {
        Expr::Literal(_) => jq::yq_is_small_scalar(message),
        Expr::Arithmetic {
            op, left, right, ..
        } => {
            let simple = matches!(op, ArithOp::Add | ArithOp::Sub)
                || matches!(op, ArithOp::Mul(flags) if *flags == MergeFlags::default());
            (simple && jq::yq_is_small_scalar(left) && jq::yq_is_small_scalar(right))
                || (matches!(op, ArithOp::Add) && is_joined_string(left) && is_joined_string(right))
        }
        _ => false,
    }
}

/// A string literal, or strings joined with `+` (#8180).
fn is_joined_string(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Literal(Literal::String(_)) => true,
        Expr::Arithmetic {
            op: ArithOp::Add,
            left,
            right,
            ..
        } => is_joined_string(left) && is_joined_string(right),
        _ => false,
    }
}

/// A scalar literal that renders identically in yq and succinctly (`"a"`, small int, bool,
/// `null`) (#8180).
fn is_rendered_scalar(expr: &Expr) -> bool {
    jq::yq_is_small_scalar(expr)
        || matches!(
            strip_parens(expr),
            Expr::Literal(Literal::Bool(_) | Literal::Null)
        )
}

/// The text a metadata write takes from its right-hand side, evaluated against `input`: the first
/// node it produces, stringified, and the empty string -- which clears the slot -- when it
/// produces none (#4526). yq clears the existing comment, style or anchor for an absent path, a
/// container and an empty output alike (`a: 1 # old` with `.a line_comment = .zz` prints `a: 1`),
/// where a write that did nothing would leave it. `None` when evaluating it failed, after
/// reporting.
pub(super) fn meta_rhs_text(
    input: &OwnedValue,
    value: &Expr,
    at: AliasRead<'_>,
    sink: &mut ErrorSink,
) -> Option<String> {
    meta_rhs_answer(input, value, at, sink).map(|answer| match answer {
        MetaRhsAnswer::Text(s) => s,
        MetaRhsAnswer::NoNode => String::new(),
    })
}

/// What a metadata write's right side gives a target (#8141).
pub(super) enum MetaRhsAnswer {
    /// The text of its first node: `""` for a container or an empty string.
    Text(String),
    /// No node at all: no output, or absent paths only.
    NoNode,
}

/// [`meta_rhs_text`], telling a right side that gives no node at all from one whose text is `""`,
/// as a `|=` needs to (#8141).
pub(super) fn meta_rhs_answer(
    input: &OwnedValue,
    value: &Expr,
    at: AliasRead<'_>,
    sink: &mut ErrorSink,
) -> Option<MetaRhsAnswer> {
    let reports_before = sink.report_count();
    let (nodes, answered) = meta_rhs_nodes(input, value, at, sink);
    if sink.report_count() != reports_before {
        return None;
    }
    let Some(node) = nodes.into_iter().next() else {
        return Some(if answered {
            MetaRhsAnswer::Text(String::new())
        } else {
            MetaRhsAnswer::NoNode
        });
    };
    let results =
        evaluate_input(&node, &Expr::Builtin(Builtin::ToString), sink).unwrap_or_default();
    if sink.report_count() != reports_before {
        return None;
    }
    match results.into_iter().next() {
        Some(OwnedValue::String(s)) => Some(MetaRhsAnswer::Text(s.to_string())),
        _ => Some(MetaRhsAnswer::Text(String::new())),
    }
}

/// Whether a metadata `|=`'s right side reads its target's value and nothing else (#8141): no
/// navigation, whose absent key yq reads as no node where this evaluation reads `null`, and no
/// read of the node's position or metadata, which the value this pass evaluates it over does not
/// carry. Literals, operators, `if`, interpolation, `error`, `select`, `tostring`, `tonumber` and
/// `length` over `.`, through pipes and unions, and `tag` and `type`, which read the node's tag:
/// [`meta_rhs_reads_a_tag`] says when the value's answers it.
pub(super) fn meta_rhs_reads_the_value_only(value: &Expr) -> bool {
    !jq::walk::any_subexpr(value, &mut |e| {
        !matches!(
            e,
            Expr::Identity
                | Expr::Literal(_)
                | Expr::Paren(_)
                | Expr::Pipe(_)
                | Expr::Comma(_)
                | Expr::Arithmetic { .. }
                | Expr::Negate(_)
                | Expr::Compare { .. }
                | Expr::And(..)
                | Expr::Or(..)
                | Expr::Not
                | Expr::Alternative(..)
                | Expr::If { .. }
                | Expr::StringInterpolation(_)
                | Expr::Error(_)
                | Expr::Builtin(
                    Builtin::Select(_)
                        | Builtin::Tag
                        | Builtin::Type
                        | Builtin::ToString
                        | Builtin::ToNumber
                        | Builtin::Length
                        | Builtin::NullLit
                )
        )
    })
}

/// Whether a metadata right side reads a node's tag (`tag`, `type`), which the value this pass
/// evaluates it over answers as yq does only for a node that is no string, in a document with no
/// alias, explicit tag or merge key (#8141): a quoted `"2024-01-01"` is `!!str` and a plain `1_000`
/// `!!int` in yq, where the value reads `!!timestamp` and `!!str`.
pub(super) fn meta_rhs_reads_a_tag(value: &Expr) -> bool {
    jq::walk::contains_builtin(value, |b| matches!(b, Builtin::Tag | Builtin::Type))
}

/// The outputs of a metadata write's right-hand side that yq reads as a node to take a text
/// from (#4526). An absent path (`.a line_comment = .zz`) produces no node there; `null`, a
/// scalar, a container and an empty mapping the expression builds (`{}`, which yq reads as its
/// text) are nodes. A container's text is empty (`= .b` over a mapping or sequence, `= []`), so it
/// is given here as `""` and a later member of a top-level `,` does not stand in for it: `(.zz,
/// "y")` writes `y`, `(.seq, "y")` nothing (#9346). That holds for a container read from the
/// document or built from literals. One built from the input is passed over as before: after an
/// absent path yq builds no node there (`(.zz | {"a": .}, "y")` writes `y`), which this
/// evaluation, reading `null`, cannot tell.
///
/// A path-shaped member is told from the others by `path(MEMBER)` answering one path per output:
/// that path is then looked up in `current`. Any other member (a literal, an arithmetic result)
/// is always a node. Absentness does not survive a stage after the path (`.zz | tostring`), which
/// reads as the text `null` here where yq writes nothing.
///
/// The flag says whether any output was present, a container included (#8141).
fn meta_rhs_nodes(
    current: &OwnedValue,
    value: &Expr,
    at: AliasRead<'_>,
    sink: &mut ErrorSink,
) -> (Vec<OwnedValue>, bool) {
    fn members<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match expr {
            Expr::Paren(inner) => members(inner, out),
            Expr::Comma(list) => list.iter().for_each(|member| members(member, out)),
            other => out.push(other),
        }
    }
    let mut parts = Vec::new();
    members(value, &mut parts);
    let mut nodes = Vec::new();
    let mut answered = false;
    for member in parts {
        let outputs = evaluate_input(current, member, sink).unwrap_or_default();
        let paths = evaluate_input_quiet(
            current,
            &Expr::Builtin(Builtin::Path(Box::new(member.clone()))),
        )
        .filter(|paths| paths.len() == outputs.len());
        // #9346: whether a container this member gives is a node in yq too.
        let surely_a_node = paths.is_some() || jq::reads_no_input_and_has_no_effect(member);
        for (nth, output) in outputs.into_iter().enumerate() {
            let landed = paths
                .as_ref()
                .and_then(|paths| meta_path_from_value(&paths[nth], current));
            let present = landed
                .as_ref()
                .is_none_or(|path| owned_value_at(current, path).is_some());
            // #9313: an alias node is its own name, whatever its anchor holds.
            let alias = landed
                .as_ref()
                .filter(|_| present && lands_on_a_node(member))
                .and_then(|path| at.name_at(path));
            if let Some(name) = alias {
                answered = true;
                nodes.push(OwnedValue::String(name.into()));
                continue;
            }
            // An empty mapping the expression builds (`{}`, `{} | .`, `{} + {}`) is a node whose
            // text is `{}`; one read from the document, and every other container, is not.
            let built_empty_mapping =
                paths.is_none() && matches!(&output, OwnedValue::Object(map) if map.is_empty());
            let container = matches!(output, OwnedValue::Object(_) | OwnedValue::Array(_));
            answered |= present;
            if present {
                if !container || built_empty_mapping {
                    nodes.push(output);
                } else if surely_a_node {
                    // #9346: a container is a node with no text, so a later result does not stand
                    // in for it: `(.seq, "q")` writes nothing.
                    nodes.push(OwnedValue::String(String::new().into()));
                }
            }
        }
    }
    (nodes, answered)
}

/// A metadata write's `=` whose target names no node (`.r.x` over `r: 5`, `.zz[]`), when its right
/// side reads no input and has no effect (#8141): yq evaluates an `=`'s right side once, against
/// the write's context, whatever the targets, so it raises the right side's error and `style`'s
/// `unknown style` there (`.r.x line_comment = error("q")` and `.r.x style = "bogus"` over `r: 5`
/// raise), where nothing was evaluated here. `anchor` and `alias` check a name per target, so
/// none is checked. A right side that reads the input is left as it was: yq reads it without
/// creating what is absent (`.b` over `r: 5` is no node there), which this evaluation does not
/// model. An `env(NAME)` yq refuses ([`jq::yq_raising_env_read`]) raises too (#8180). `true` when
/// it reported.
pub(super) fn raise_meta_assign_without_target(
    slot: WritableSlot,
    value: &Expr,
    current: &OwnedValue,
    sink: &mut ErrorSink,
) -> bool {
    let value = match jq::yq_raising_env_read(value) {
        Some(read) => read,
        None if jq::reads_no_input_and_has_no_effect(value) => value,
        // #8180: and an environment read whose value names no style.
        None if matches!(slot, WritableSlot::Style)
            && matches!(
                strip_parens(value),
                Expr::Builtin(Builtin::StrEnv(_) | Builtin::EnvObject(_))
            )
            && jq::yq_refused_style(value).is_some() =>
        {
            value
        }
        None => return false,
    };
    let Some(s) = meta_rhs_text(current, value, AliasRead::default(), sink) else {
        return true;
    };
    if matches!(slot, WritableSlot::Style) && validate_style(&s).is_none() {
        sink.report(
            DiagStyle::Yq,
            &EvalError::new(format!("unknown style {s}")),
            &no_location(),
        );
        return true;
    }
    false
}

/// Validates a metadata write's right-hand side against built (pathless) targets (#9314):
/// for `|=`, evaluates `value` once per built target (with `.` bound to that target's value);
/// for `=`, evaluates `value` once against `current` when no document path was resolved.
/// Returns `false` after reporting via `sink` on validation failure.
#[cold]
#[inline(never)]
pub(super) fn validate_built_meta_targets(
    slot: WritableSlot,
    value: &Expr,
    form: MetaWriteForm<'_>,
    built_targets: &[OwnedValue],
    current: &OwnedValue,
    sink: &mut ErrorSink,
) -> bool {
    let _int_tag = jq::computed_int_tag::enter();
    let check_style = |s: &str, sink: &mut ErrorSink| {
        if matches!(slot, WritableSlot::Style) && validate_style(s).is_none() {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(format!("unknown style {s}")),
                &no_location(),
            );
            return false;
        }
        true
    };
    if form.update {
        for candidate in built_targets {
            let Some(answer) = meta_rhs_answer(candidate, value, AliasRead::default(), sink) else {
                return false;
            };
            let s = match answer {
                MetaRhsAnswer::Text(s) => s,
                MetaRhsAnswer::NoNode => String::new(),
            };
            if !check_style(&s, sink) {
                return false;
            }
        }
        return true;
    }
    let at = AliasRead {
        tree: form.aliases,
        base: &[],
    };
    let Some(s) = meta_rhs_text(current, value, at, sink) else {
        return false;
    };
    check_style(&s, sink)
}

#[derive(Clone)]
pub(super) enum SharedMergeSlot {
    Local(String),
    Merge(Vec<Vec<MetaPathStep>>),
}

pub(super) type SharedMerge = (Vec<MetaPathStep>, bool, Vec<SharedMergeSlot>);

/// Strip `&anchor` declarations (value and key) from `root`, keeping `*alias` marks (#9464).
#[cold]
#[inline(never)]
pub(super) fn strip_declared_anchors(root: &mut CommentTree) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.declared_anchor().is_some() {
            node.meta_mut().anchor = None;
        }
        node.clear_own_key_anchors(false);
        match node {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
            CommentTree::Array(_, items) => stack.extend(items.iter_mut()),
            CommentTree::Object(_, fields, keys) => {
                stack.extend(fields.values_mut());
                for km in keys.values_mut() {
                    stack.extend(km.shadows_mut().iter_mut());
                }
            }
        }
    }
}

/// The aliases of a document and the nodes they stand for (#9414). An alias is the anchor's own
/// node in yq, where the value and the presentation tree hold a copy at each alias.
#[derive(Clone, Default)]
pub(super) struct SharedNodes {
    /// Each alias and the anchor it names, in document order.
    pub(super) aliases: Vec<(Vec<MetaPathStep>, Vec<MetaPathStep>)>,
    /// [`Self::aliases`] by the alias's path.
    pub(super) anchor_of: std::collections::BTreeMap<Vec<MetaPathStep>, Vec<MetaPathStep>>,
    pub(super) merges: Vec<SharedMerge>,
    pub(super) merge_of: std::collections::BTreeMap<Vec<MetaPathStep>, usize>,
    pub(super) merged_followers: Vec<(Vec<MetaPathStep>, Vec<MetaPathStep>, String)>,
}

impl SharedNodes {
    pub(super) fn of(tree: &CommentTree) -> Self {
        let mut found = Self::default();
        if holds_alias_mark(tree) || holds_merge_record(tree) {
            found.collect(
                tree,
                &mut Vec::new(),
                &mut std::collections::BTreeMap::new(),
            );
        }
        found
    }

    pub(super) fn is_empty(&self) -> bool {
        self.aliases.is_empty() && self.merges.is_empty()
    }

    /// `declared` holds the last declaration of each anchor name so far.
    pub(super) fn collect<'t>(
        &mut self,
        node: &'t CommentTree,
        path: &mut Vec<MetaPathStep>,
        declared: &mut std::collections::BTreeMap<&'t str, Vec<MetaPathStep>>,
    ) {
        assert_value_tree_depth(path.len());
        match &node.meta().anchor {
            Some(AnchorMark::Declares(name)) => {
                declared.insert(name.as_str(), path.clone());
            }
            Some(AnchorMark::Aliases(name)) => {
                if let Some(anchor) = declared.get(name.as_str()) {
                    self.aliases.push((path.clone(), anchor.clone()));
                    self.anchor_of.insert(path.clone(), anchor.clone());
                }
                // What is under an alias is the anchor's, found there.
                return;
            }
            None => {}
        }
        match node {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
            CommentTree::Array(_, items) => {
                for (i, item) in items.iter().enumerate() {
                    path.push(MetaPathStep::Index(i));
                    self.collect(item, path, declared);
                    path.pop();
                }
            }
            CommentTree::Object(_, fields, _) => {
                let mut visited = std::collections::BTreeSet::new();
                if let Some(record) = node.meta().merge_record() {
                    let mut slots = Vec::with_capacity(record.slots.len());
                    for slot in &record.slots {
                        match slot {
                            MergeSlotRecord::Local(k) => {
                                if let Some(f) = fields
                                    .get(k.as_str())
                                    .filter(|_| visited.insert(k.as_str()))
                                {
                                    path.push(MetaPathStep::Key(k.clone()));
                                    self.collect(f, path, declared);
                                    path.pop();
                                }
                                slots.push(SharedMergeSlot::Local(k.clone()));
                            }
                            MergeSlotRecord::Merge(e) => {
                                let a: Vec<_> = e
                                    .anchors
                                    .iter()
                                    .filter_map(|n| declared.get(n.as_str()).cloned())
                                    .collect();
                                if !a.is_empty() {
                                    slots.push(SharedMergeSlot::Merge(a));
                                }
                            }
                        }
                    }
                    self.merge_of.insert(path.clone(), self.merges.len());
                    self.merges.push((path.clone(), record.spec_mode, slots));
                }
                for (key, field) in &**fields {
                    if !visited.contains(key.as_str()) {
                        path.push(MetaPathStep::Key(key.clone()));
                        self.collect(field, path, declared);
                        path.pop();
                    }
                }
            }
        }
    }

    fn source_has_key(&self, anchor: &[MetaPathStep], key: &str, value: &OwnedValue) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        let mut stack = vec![anchor];
        while let Some(a) = stack.pop() {
            if matches!(owned_value_at(value, a), Some(OwnedValue::Object(m)) if m.contains_key(key))
            {
                return true;
            }
            if let Some(&i) = self.merge_of.get(a) {
                if seen.insert(i) {
                    for s in &self.merges[i].2 {
                        if let SharedMergeSlot::Merge(anchors) = s {
                            stack.extend(anchors.iter().map(Vec::as_slice));
                        }
                    }
                }
            }
        }
        false
    }

    fn merge_owner_of(
        &self,
        idx: usize,
        key: &str,
        v: &OwnedValue,
        render: bool,
    ) -> Option<&[MetaPathStep]> {
        if key == "<<" {
            return None;
        }
        let (_, spec, slots) = &self.merges[idx];
        let has = |a: &&Vec<MetaPathStep>| self.source_has_key(a, key, v);
        let mut owner = None;
        for slot in slots {
            match slot {
                SharedMergeSlot::Local(k) if k == key && *spec => return None,
                SharedMergeSlot::Local(k) if k == key => owner = None,
                SharedMergeSlot::Local(_) => {}
                SharedMergeSlot::Merge(a) => {
                    let hit = if *spec || render {
                        a.iter().find(has)
                    } else {
                        a.iter().rfind(has)
                    };
                    if let Some(found) = hit {
                        owner = if *spec {
                            owner.or(Some(found.as_slice()))
                        } else {
                            Some(found.as_slice())
                        };
                    }
                }
            }
        }
        owner
    }

    /// The node `path` reaches, through no alias or `<<` merge (#9414, #9464).
    pub(super) fn node_at(
        &self,
        mut at: Vec<MetaPathStep>,
        value: &OwnedValue,
    ) -> Vec<MetaPathStep> {
        for _ in 0..=self.aliases.len() + self.merges.len() {
            let next = (0..at.len()).find_map(|len| {
                if len > 0 {
                    if let Some(anchor) = self.anchor_of.get(&at[..len]) {
                        return Some((len, anchor.as_slice()));
                    }
                }
                if let (Some(&i), Some(MetaPathStep::Key(k))) =
                    (self.merge_of.get(&at[..len]), at.get(len))
                {
                    return Some((len, self.merge_owner_of(i, k, value, false)?));
                }
                None
            });
            let Some((len, anchor)) = next else { break };
            at = anchor.iter().chain(&at[len..]).cloned().collect();
        }
        at
    }

    /// Those of `found`, what a descent names parents first, that are nodes of the collection above
    /// them: `...` stops at an alias, and does not visit what a `<<` brings in (#7069).
    #[cold]
    #[inline(never)]
    pub(super) fn own_nodes(
        &self,
        found: Vec<(Vec<MetaPathStep>, bool)>,
        value: &OwnedValue,
    ) -> Vec<(Vec<MetaPathStep>, bool)> {
        let all: BTreeSet<Vec<MetaPathStep>> = found.iter().map(|(path, _)| path.clone()).collect();
        let mut shared: BTreeSet<Vec<MetaPathStep>> = BTreeSet::new();
        let mut own = Vec::with_capacity(found.len());
        for (path, on_key) in found {
            if let Some((step, above)) = path.split_last() {
                if all.contains(above) {
                    let mut here = self.node_at(above.to_vec(), value);
                    here.push(step.clone());
                    if shared.contains(above) || self.node_at(path.clone(), value) != here {
                        shared.insert(path);
                        continue;
                    }
                }
            }
            own.push((path, on_key));
        }
        own
    }

    /// Forget what `stage`, run over `before`, no longer leaves where it was. A value write takes the
    /// aliases at or under its targets and those whose anchor is under one, `explode` the aliases at
    /// or under its targets, and a `del` what it removes, with all that moves up in a list it
    /// removes from. Any stage but these and a `select` forgets them all.
    #[cold]
    #[inline(never)]
    fn after_stage(&mut self, stage: &Expr, before: &OwnedValue, after: &mut OwnedValue) {
        if is_value_identity_stage(stage) {
            return;
        }
        let stage = strip_parens(stage);
        let target = match stage {
            Expr::MetaAssign {
                target,
                slot: MetaSlot::Explode,
                ..
            } => target,
            Expr::Builtin(Builtin::Select(_)) | Expr::MetaAssign { .. } => return,
            Expr::Builtin(Builtin::Del(path))
            | Expr::Assign { path, .. }
            | Expr::Update { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::AlternativeAssign { path, .. } => path,
            _ => return *self = Self::default(),
        };
        let paths = Expr::Builtin(Builtin::Path(target.clone()));
        let Some(written) = evaluate_input_quiet(before, &paths) else {
            return *self = Self::default();
        };
        let written: Vec<_> = written
            .iter()
            .filter_map(|path| meta_path_from_value(path, before))
            .collect();
        let (is_del, is_explode) = (
            matches!(stage, Expr::Builtin(Builtin::Del(_))),
            matches!(stage, Expr::MetaAssign { .. }),
        );
        if !is_explode {
            for to in &written {
                let home = self.node_at(to.clone(), before);
                if home != *to {
                    if is_del {
                        if let Some((MetaPathStep::Key(k), p)) = home.split_last() {
                            if let Some(OwnedValue::Object(m)) = owned_value_at_mut(after, p) {
                                m.shift_remove(k.as_str());
                            }
                        }
                    } else {
                        let val = owned_value_at(after, to).cloned();
                        if let (Some(v), Some(d)) = (val, owned_value_at_mut(after, &home)) {
                            *d = v;
                        }
                    }
                } else if let (false, Some((MetaPathStep::Key(k), p))) = (is_del, to.split_last()) {
                    if let Some(&i) = self.merge_of.get(p).filter(|_| k != "<<") {
                        self.merges[i].2.push(SharedMergeSlot::Local(k.clone()));
                    }
                }
            }
        }
        self.merges.retain_mut(|(mapping, _, slots)| {
            for to in &written {
                let g = match (is_del, to.split_last()) {
                    (true, Some((MetaPathStep::Index(_), list))) => list,
                    _ => to.as_slice(),
                };
                if mapping.starts_with(g) {
                    return false;
                }
                if is_del && to.len() == mapping.len() + 1 && to.starts_with(mapping) {
                    if let Some(MetaPathStep::Key(k)) = to.last() {
                        if k == "<<" {
                            return false;
                        }
                        slots.retain(|s| !matches!(s, SharedMergeSlot::Local(lk) if lk == k));
                    }
                }
                if !is_explode {
                    for slot in &mut *slots {
                        if let SharedMergeSlot::Merge(a) = slot {
                            a.retain(|p| !p.starts_with(g) || (!is_del && p.as_slice() == g));
                        }
                    }
                }
            }
            slots
                .iter()
                .any(|s| matches!(s, SharedMergeSlot::Merge(a) if !a.is_empty()))
        });
        let moved =
            |to: &Vec<MetaPathStep>, alias: &[MetaPathStep], anchor: &[MetaPathStep]| match stage {
                Expr::MetaAssign { .. } => alias.starts_with(to),
                Expr::Builtin(Builtin::Del(_)) => {
                    let gone = match to.split_last() {
                        Some((MetaPathStep::Index(_), list)) => list,
                        _ => to.as_slice(),
                    };
                    alias.starts_with(gone) || anchor.starts_with(gone)
                }
                _ => alias.starts_with(to) || (to.len() < anchor.len() && anchor.starts_with(to)),
            };
        self.aliases
            .retain(|(alias, anchor)| !written.iter().any(|to| moved(to, alias, anchor)));
        self.anchor_of = self.aliases.iter().cloned().collect();
        self.merge_of = self
            .merges
            .iter()
            .enumerate()
            .map(|(i, m)| (m.0.clone(), i))
            .collect();
    }

    /// Live aliases (on retypes) and merged members whose value or presentation follows an anchor
    /// reached by `writes` (#9414, #9464).
    #[cold]
    #[inline(never)]
    pub(super) fn following(
        &self,
        writes: &[ResolvedMetaWrite],
        value: &OwnedValue,
        tree: &CommentTree,
        has_retype: bool,
    ) -> Self {
        fn hits<'a>(ts: &BTreeSet<&'a [MetaPathStep]>, a: &'a [MetaPathStep]) -> bool {
            ts.range(a..).next().is_some_and(|p| p.starts_with(a))
                || (0..a.len()).any(|l| ts.contains(&a[..l]))
        }
        let mut touched: BTreeSet<&[MetaPathStep]> = writes
            .iter()
            .filter(|w| !matches!(w.effect, MetaEffect::Explode))
            .map(|w| w.path.as_slice())
            .collect();
        let mut found = Self::default();
        if touched.is_empty() {
            return found;
        }
        for (i, merge) in self.merges.iter().enumerate() {
            let before = found.merged_followers.len();
            if let (Some(OwnedValue::Object(mm)), Some(mt)) = (
                owned_value_at(value, &merge.0),
                comment_tree_at_path(tree, &tree_steps_of(&merge.0)),
            ) {
                for (k, mv) in mm {
                    let Some(a) = self
                        .merge_owner_of(i, k, value, true)
                        .filter(|a| hits(&touched, a))
                    else {
                        continue;
                    };
                    if let (Some(OwnedValue::Object(am)), Some(at)) = (
                        owned_value_at(value, a),
                        comment_tree_at_path(tree, &tree_steps_of(a)),
                    ) {
                        // #10148: a copy without its node's merge record does not follow. It would
                        // take a line comment too, and those are placed before the merges fold, so
                        // the comment would also be written after the folded mapping.
                        if am.get(k).is_some_and(|av| {
                            mv.identical(av)
                                && field_presentation_matches_anchor(mv, mt, at, k, false)
                        }) {
                            let item = (merge.0.clone(), a.to_vec(), k.to_string());
                            found.merged_followers.push(item);
                        }
                    }
                }
            }
            if found.merged_followers.len() > before {
                touched.insert(merge.0.as_slice());
            }
        }
        if has_retype {
            for (alias, anchor) in &self.aliases {
                if hits(&touched, anchor.as_slice())
                    && owned_value_at(value, alias)
                        .is_some_and(|c| Some(c) == owned_value_at(value, anchor))
                {
                    found.aliases.push((alias.clone(), anchor.clone()));
                    touched.insert(alias.as_slice());
                }
            }
        }
        found
    }

    /// Bring each merged member and alias up to date with its anchor in `value` and `tree`.
    #[cold]
    #[inline(never)]
    pub(super) fn follow(&self, value: &mut OwnedValue, tree: &mut CommentTree) {
        for (mapping, anchor, key) in &self.merged_followers {
            let k = MetaPathStep::Key(key.clone());
            let src = [anchor.as_slice(), core::slice::from_ref(&k)].concat();
            let dst = [mapping.as_slice(), core::slice::from_ref(&k)].concat();
            let shared = owned_value_at(value, &src).cloned();
            if let (Some(s), Some(c)) = (shared, owned_value_at_mut(value, &dst)) {
                *c = s;
            }
            let note = match owned_value_at(value, anchor) {
                Some(OwnedValue::Object(source)) => source.key_note(key).cloned(),
                _ => None,
            };
            if let Some(OwnedValue::Object(members)) = owned_value_at_mut(value, mapping) {
                members.set_key_note(key, note);
            }
            let snap = comment_tree_at_path(tree, &tree_steps_of(anchor)).map(|ap| {
                let mut child = ap.field(key).clone();
                strip_declared_anchors(&mut child);
                let written = ap.key_meta(key).cloned();
                (child, ap.key_comment(key).map(str::to_owned), written)
            });
            if let (Some((child, kc, written)), Some(mp)) = (
                snap,
                comment_tree_at_path_mut(tree, &tree_steps_of(mapping)),
            ) {
                if let Some(slot) = mp.field_mut_or_insert(key) {
                    *slot = child;
                }
                match kc {
                    Some(c) => mp.set_key_comment(key, c),
                    None => mp.clear_key_comment(key),
                }
                mp.copy_key_style(key, written.as_ref());
            }
        }
        for (alias, anchor) in &self.aliases {
            let shared = owned_value_at(value, anchor).cloned();
            if let (Some(shared), Some(copy)) = (shared, owned_value_at_mut(value, alias)) {
                *copy = shared;
            }
        }
    }
}

/// What the document a metadata write is resolved over holds that the plain value does not.
#[derive(Clone)]
struct DocNodes<'t> {
    /// It holds an alias, an explicit tag or a merge key (#8141).
    shared: bool,
    /// Its presentation tree, while it still is the value being resolved over (#9313).
    aliases: Option<&'t CommentTree>,
    /// Live cursor evaluator while the document is still the original cursor (#7069).
    cursor_eval: Option<CursorEval<'t>>,
    /// Its aliases that still stand where they stood (#9414).
    positions: std::rc::Rc<SharedNodes>,
}

/// Where a metadata right side reads from, for the alias nodes on the way (#9313): yq reads an
/// alias node it lands on as the alias's name, where the value holds the anchor's.
#[derive(Clone, Copy, Default)]
pub(super) struct AliasRead<'a> {
    pub(super) tree: Option<&'a CommentTree>,
    /// The path of the right side's input in that document.
    pub(super) base: &'a [MetaPathStep],
}

impl<'a> AliasRead<'a> {
    /// The alias name of the node at `base` and then `path`, where it is an alias node.
    pub(super) fn name_at(self, path: &[MetaPathStep]) -> Option<&'a str> {
        let mut node = self.tree?;
        for step in self.base.iter().chain(path) {
            node = match (node, step) {
                (CommentTree::Object(_, fields, _), MetaPathStep::Key(k)) => {
                    fields.get(k.as_str())?
                }
                (CommentTree::Array(_, items), MetaPathStep::Index(i)) => items.get(*i)?,
                _ => return None,
            };
        }
        node.alias_name()
    }
}

/// Whether `expr` only navigates, so that what it gives is the node it lands on.
fn lands_on_a_node(expr: &Expr) -> bool {
    match expr {
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
        Expr::IndexExpr { .. } => expr
            .literal_bracket_key()
            .is_some_and(|(t, _)| lands_on_a_node(t)),
        Expr::Paren(inner) | Expr::Optional(inner) => lands_on_a_node(inner),
        Expr::Pipe(stages) => stages.iter().all(lands_on_a_node),
        _ => false,
    }
}
