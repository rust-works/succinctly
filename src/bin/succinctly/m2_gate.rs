//! The M2 streaming AST-shape gate, shared between `jq_runner.rs` and
//! `yq_runner.rs` (#1576).
//!
//! `can_use_m2_streaming` originated in `yq_runner.rs` (#757 and its many
//! follow-ups) but is pure `Expr`/`Builtin` matching with no yq-specific
//! dependency -- confirmed by reading it end to end before moving it here.
//! jq's own M2 fast path (`jq_runner.rs`) needs the identical predicate, and
//! duplicating it there would recreate exactly the failure mode this
//! codebase's own CLAUDE.md documents as a past bug: "Duplicated predicates
//! diverge silently -- one definition, plus a test that the call sites
//! agree" (#106 had three copies of one predicate, one of them wrong). A
//! single shared definition, used by both runners, closes that off by
//! construction rather than by convention.

use succinctly::jq::eval_generic::{
    path_context_pipe_streams_cursors, recurse_cond_streams_cursors, slice_iterate_fuses,
};
use succinctly::jq::{ArithOp, AssignOp, Builtin, Expr, MetaSlot};

/// Check if an expression can use the M2 streaming path.
///
/// M2 streaming is used for simple navigation expressions that produce
/// cursor results without requiring OwnedValue construction:
/// - Identity: `.`
/// - Field access: `.field`
/// - Index access: `.[0]`, `.[-1]`
/// - Iteration: `.[]`
/// - Chained navigation: `.field[0].name`
/// - Optional variants: `.field?`, `.[0]?`, `.[]?`
/// - `keys_unsorted` (streams lazily via `GenericResult::LazyKeys { sorted: false, .. }`, #685)
/// - `select(...)`, `first`/`last`/`limit`/`nth` (when their body does)
/// - `sort`/`sort_by`/`unique`/`unique_by`/`min`/`min_by`/`max`/`max_by`/`reverse`
/// - `map(f)` (when `f` does, #724/#725/#757/#1576)
///
/// Expressions that require OwnedValue construction cannot use M2:
/// - Builtins like `length`, `keys` (sorted)
/// - Array/object construction: `[...]`, `{...}`
/// - Arithmetic, comparison, and logic operators
/// - String interpolation
/// - Variables and function calls
pub fn can_use_m2_streaming(expr: &Expr) -> bool {
    streams(expr, false)
}

/// [`can_use_m2_streaming`] for `succinctly yq`, which also streams a slice's element nodes under
/// `.[]` ([`pipe_streams_each_stage`], #8444). jq's slice is a value, so jq mode keeps the DOM path
/// for it, whose number formatting a jq-side stream of owned values does not have.
pub fn can_use_m2_streaming_yq(expr: &Expr) -> bool {
    streams(expr, true)
}

/// The one recursion behind both gates; `yq` admits the yq-only shapes.
fn streams(expr: &Expr, yq: bool) -> bool {
    match expr {
        // Core M2 expressions
        Expr::Identity => true,
        Expr::Field(_) => true,
        Expr::Index { .. } => true,
        Expr::Iterate => true,

        // Chained navigation -- or a path-context pipe the cursor walk
        // takes whole (#2416 phase 2): `.a.b | parent`, `[.[] | key]`'s
        // inner pipe, `(.a, .b) | path`. Each output is then a live document
        // cursor or a small `key`/`path` value, and streaming the cursor's
        // own text is what keeps a float scalar's source spelling (#2419)
        // and a mapping's duplicate keys/comments, where the DOM path's
        // `to_owned()` re-spells the float as `1e+19`. A path-context pipe
        // the walk declines, or takes only the head of, stays on the DOM
        // path exactly as before.
        Expr::Pipe(exprs) => {
            path_context_pipe_streams_cursors(exprs)
                || pipe_streams_each_stage(exprs, yq)
                || (yq
                    && matches!(exprs.first(), Some(Expr::Builtin(Builtin::First)))
                    && path_context_pipe_streams_cursors(&exprs[1..]))
        }

        // Optional variants
        Expr::Optional(inner) => streams(inner, yq),

        // Parentheses don't affect streamability
        Expr::Paren(inner) => streams(inner, yq),

        // first(f)/last(f) (both AST spellings the parser produces, see
        // `Expr::FirstExpr`/`LastExpr` doc comments) thread a cursor through
        // natively in `eval_generic.rs` (#607) *only when `f` itself does* --
        // `first(.[])` streams a `GenericResult` cursor exactly like plain
        // navigation, but `first(.a * 1e100)` still has to materialize an
        // `OwnedValue::Float` from the arithmetic, which then needs the DOM
        // path's yq-mode scientific-notation formatting (#997) rather than
        // the M2 fast writers in `src/jq/stream.rs`, which don't have it.
        // Recursing here (like `Pipe`/`Optional`/`Paren` above) restricts the
        // fast path to exactly the inner shapes it can actually stream a
        // cursor for. Streaming through `eval_with_cursor_using` for the
        // eligible cases (rather than the DOM path's unconditional
        // `to_owned()`) is also what keeps duplicate mapping keys intact for
        // these shapes, matching `.[0]` on the same input (#631).
        Expr::FirstExpr(inner) | Expr::LastExpr(inner) => streams(inner, yq),
        Expr::Builtin(Builtin::FirstStream(inner) | Builtin::LastStream(inner)) => {
            streams(inner, yq)
        }
        // #8585: yq's bare `first` returns a live document cursor (element 0 of a sequence, or the
        // first key node of a mapping, or nothing), so streaming it keeps source spelling,
        // comments, anchors, and internal `<<` merges (`{? {a: &b {z: 9}, m: {<<: *b}}: x}`).
        Expr::Builtin(Builtin::First) if yq => true,

        // Same reasoning as `FirstExpr`/`LastExpr` above, now that #1607
        // gave `Expr::Limit`/`Builtin::NthStream` (the arm real
        // `nth(n; expr)` calls reach) their own native, cursor-threading
        // arms in `eval_generic.rs`: `limit(3; .[])`/`nth(0; .[])` stream a
        // `GenericResult` cursor exactly like plain navigation when `expr`
        // itself does, so route them through `eval_with_cursor_using`
        // here too rather than the DOM path's unconditional `to_owned()`
        // -- otherwise #1607's own fix is discarded one layer up: a
        // correctly cursor-preserving `GenericResult` still gets flattened
        // into an `IndexMap`-backed `OwnedValue` the moment the DOM path
        // materializes it for output, silently re-losing a duplicate key
        // *inside* the captured item (not the `limit`/`nth` walk itself,
        // which #1607 already fixed regardless of this gate). `n` is never
        // recursed into: it's always evaluated as a single control value,
        // never streamed.
        Expr::Limit { n: _, expr }
        | Expr::NthExpr { n: _, expr }
        | Expr::Builtin(Builtin::NthStream(_, expr)) => streams(expr, yq),
        Expr::IndexExpr { .. } => true,

        // `select(...)` never changes position - a truthy output is always
        // the input node unchanged - and `eval_generic.rs`'s own
        // `Builtin::Select` arm already forwards the incoming cursor as-is
        // (`OneCursor`/`ManyCursor`) rather than rebuilding a value. Routing
        // it here rather than through the DOM path's unconditional
        // `to_owned()` is what keeps duplicate mapping keys (and their
        // comments, in yq mode) intact, matching `FirstExpr`/`LastExpr`
        // above (#631) and `-S`/`--tab` (#733) - `select()` had the same
        // latent gap (#796).
        Expr::Builtin(Builtin::Select(_)) => true,

        // #1687: `sort`/`sort_by`/`unique`/`unique_by`/`reverse` answer a
        // `GenericResult::LazySeq` over their input's own element cursors,
        // and `min`/`min_by`/`max`/`max_by` a bare `OneCursor` -- the same
        // shapes `map`/`first` above already stream. Without an arm here the
        // fix is discarded one layer up, exactly as #1607's was before its
        // review caught it: the DOM path's unconditional `to_owned()`
        // flattens the cursor-preserving result back into an
        // `IndexMap`-backed `OwnedValue` at output time, silently
        // re-collapsing a duplicate mapping key inside a moved element (yq
        // mode) or discarding cursor-level throughput (jq mode, #1576).
        //
        // The key filter is never recursed into: it only ever produces a
        // comparison key, which is an `OwnedValue` regardless and never
        // reaches the output. What *is* streamed is the element the key
        // selected, and that is always a document node.
        Expr::Builtin(
            Builtin::Sort
            | Builtin::SortBy(_)
            | Builtin::Unique
            | Builtin::UniqueBy(_)
            | Builtin::Min
            | Builtin::MinBy(_)
            | Builtin::Max
            | Builtin::MaxBy(_)
            | Builtin::Reverse,
        ) => true,

        // `keys_unsorted` on a mapping/object produces
        // `GenericResult::LazyKeys { sorted: false, .. }`, which
        // `GenericResult::stream_json`/`stream_yaml` stream directly from
        // the field cursor (#685) instead of materializing a `Vec<String>`
        // first. On an array input it already returns `GenericResult::Owned`
        // cheaply, so this only changes routing for the mapping case.
        Expr::Builtin(Builtin::KeysUnsorted) => true,

        // `map(f)` on a container produces `GenericResult::LazySeq` (#724,
        // #725), which `GenericResult::stream_json`/`stream_yaml` render one
        // element at a time from each element's own live cursor (#757,
        // #1576) rather than through an `OwnedValue::Array`. For yq that is
        // both a throughput win and a fidelity fix (duplicate mapping keys,
        // comments, anchors/aliases and flow style, all of which real yq
        // keeps and the DOM path drops); for jq it's throughput only (#1576
        // verified no jq-side correctness gap exists here).
        //
        // Recursing into `f` rather than answering a flat `true` follows
        // `FirstExpr`/`LastExpr` above, for the same reason: a *computing*
        // body materializes an `OwnedValue::Float`/`NumberLiteral` that
        // needs a mode-specific DOM-path formatting rule the M2 streamers
        // don't have (yq's scientific-notation/decimal-point formatting,
        // #997/#949/#1090; jq's own `format_number_jq_compat` reformatting
        // for a *computed*, not source-literal, number). So `map(.)`,
        // `map(.name)`, `map(.a.b)` and `map(select(...))` stream;
        // `map(.+1)` and `map(length)` keep the DOM path exactly as before.
        Expr::Builtin(Builtin::Map(f)) => streams(f, yq),

        // `..` answers each node as its own live cursor (spine 2416, #2428),
        // the same shape `.[]` streams. Without an arm here the DOM path's
        // unconditional `to_owned()` flattens every node back into an
        // `IndexMap`-backed `OwnedValue` at output time, re-collapsing a
        // duplicate mapping key inside a node that yq prints intact (#1344).
        // `recurse`/`recurse_down` are the same walk (#3719).
        Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        | Expr::Builtin(Builtin::Recurse | Builtin::RecurseDown) => true,

        // `recurse(.[]?; cond)` for a `cond` yielding at most one value is `..` pruned: each node
        // it keeps is its own live cursor (#3867, #4095), so it streams the same way. Without this
        // arm the DOM path copied every node's whole subtree again at output time -- 1.9 times
        // `recurse(.[]?; true)`'s time and 2.2 times its memory over a 1 MB document -- and
        // printed an alias or a flow collection expanded where `..` keeps its spelling.
        Expr::Builtin(Builtin::RecurseCond(f, cond)) => recurse_cond_streams_cursors(f, cond),

        // Everything else requires OwnedValue
        _ => false,
    }
}

/// Whether every stage of a pipe streams. A stage that ends in a slice streams when `.[]` follows
/// it (#8444): `.a[1:] | .[]` and `.a[1:][]` answer the slice's element nodes as live cursors
/// (`fused_slice_iterate_head` in `eval_generic.rs`), the shape `.a | .[]` streams. So does one an
/// index read follows (#8515, [`reads_one_element`]): `.a[1:] | .[0]`, `.a[1:][0]` and
/// `.a[1:] | .[$i]` answer the element's node (`try_fused_slice_read_node`), the shape `.a[1]`
/// streams, and the DOM path copied it with its comment tree. A read the fused read declines
/// answers `null` or raises: the slice of an alias, a scalar or `null`, an index before the slice.
/// A slice that is the whole query is [`is_slice_of_nodes`]'s; inside a pipe before any other
/// stage it stays on the DOM path.
fn pipe_streams_each_stage(exprs: &[Expr], yq: bool) -> bool {
    // #9258: `keys | reverse` (or `sort`/`unique`) materializes in `fold_lazy_keys_stage` anyway,
    // dropping key comments/tags/anchors on M2; let DOM replay each key's presentation.
    if yq
        && exprs.iter().enumerate().any(|(i, stage)| {
            matches!(strip(stage), Expr::Builtin(Builtin::KeysUnsorted))
                && exprs[i + 1..].iter().any(is_reorder_builtin)
        })
    {
        return false;
    }
    exprs.iter().enumerate().all(|(i, stage)| {
        streams(stage, yq)
            || (yq
                && is_yq_slice_stage(stage)
                && !exprs[i + 1..].iter().any(is_reorder_builtin)
                && exprs[i + 1..]
                    .iter()
                    .find(|next| {
                        !matches!(strip(next), Expr::Slice { .. } | Expr::SliceExpr { .. })
                    })
                    .is_some_and(reads_one_element))
    })
}

/// Whether `stage` is a sequence-reordering builtin whose YAML output needs the DOM route when
/// fed by a slice element (preserving flow style and container comments on the reordered node).
fn is_reorder_builtin(stage: &Expr) -> bool {
    matches!(
        strip(stage),
        Expr::Builtin(
            Builtin::Sort
                | Builtin::SortBy(_)
                | Builtin::Reverse
                | Builtin::Unique
                | Builtin::UniqueBy(_)
        )
    )
}

/// Whether `expr` is a yq slice stage (single slice, parenthesised slice, or chained slice
/// `.a[1:][1:]`) whose element cursor is preserved when followed by an element read (#8488).
fn is_yq_slice_stage(expr: &Expr) -> bool {
    let expr = strip(expr);
    if slice_iterate_fuses(expr) {
        return true;
    }
    match expr {
        Expr::Pipe(stages) => {
            !stages.is_empty()
                && stages.iter().all(|s| {
                    let s = strip(s);
                    matches!(s, Expr::Slice { .. } | Expr::SliceExpr { .. })
                        || is_navigation(s)
                        || slice_iterate_fuses(s)
                })
                && stages.last().is_some_and(|s| {
                    matches!(strip(s), Expr::Slice { .. } | Expr::SliceExpr { .. })
                })
        }
        _ => false,
    }
}

/// Whether `next`, the stage after a slice, reads the slice's elements as nodes when the slice
/// fuses: `.[]` (#8444), or an index read (#8515) -- `.[k]`, `.[k]?`, `.[$k]` and a chain that
/// starts with one (`.[0].id`). A computed key is taken only when it reads no input, as the fused
/// read takes it (`fusable_slice_closed_index`): `.[.k]` keeps the DOM path.
fn reads_one_element(next: &Expr) -> bool {
    match next {
        Expr::Iterate | Expr::Index { key: None, .. } => true,
        Expr::IndexExpr { target, key } => {
            matches!(**target, Expr::Identity) && succinctly::jq::path_mode::is_input_free(key)
        }
        Expr::Optional(inner) => matches!(**inner, Expr::Index { key: None, .. }),
        Expr::Pipe(chain) => matches!(chain.first(), Some(Expr::Index { key: None, .. })),
        _ => false,
    }
}

/// Whether `expr` is a slice alone that yq answers as the sequence of the element nodes it covers
/// (yq only, #8444): `.a[1:]`, `.[1:]`, `.a[:-1]`, `.a[$i:]`. The caller streams it as that sequence
/// (`eval_yq_slice_of_nodes`), whose writer renders each element from its own node, comments and
/// anchors included, where the DOM route copied the whole slice and replayed its elements'
/// presentation onto the copy (#5429). Only as the whole query, so nothing reads the sequence
/// after it. A slice `eval_yq_slice_of_nodes` declines (of an alias, a string, `null`) is
/// evaluated by the generic evaluator instead, and its result is printed through the same
/// streaming writers.
pub fn is_slice_of_nodes(expr: &Expr) -> bool {
    slice_iterate_fuses(expr)
}

/// Whether `expr` is an array that holds nothing but the document's own nodes (yq only, #3475):
/// `[.users[] | select(.age > 30)]`, `[.[]]`, `[.users]`, `.users | [.[]]`.
///
/// Such an array answers a `GenericResult::LazySeq` of cursors (`LazySeq::from_cursors`), which the
/// streaming writers render one live cursor at a time. The DOM route copied the whole sequence into
/// an owned value and a comment tree (`sequence_of_nodes`) first: 2,350 MB against
/// `map(select(...))`'s 260 MB over a 100 MB file, for the same output.
///
/// The gate has to know *before evaluating* that every element is a node, because an owned element
/// (a missing key's `null` beside real nodes, a `LazySeq` a `sort_by` or `map` hands on) makes the
/// whole array owned, and the streamers write an owned value in another spelling than the DOM
/// route's encoder: a block scalar as a quoted string, a `1e-7` float as `0.0000001`. So the body
/// is navigation to one node (a node, or a lone `null`, which both routes print alike), or
/// navigation that fans out with `.[]` and goes on only through stages that forward the node they
/// are given (`.`, `.[]`, `select(...)`): never a stage that computes, a `.a` after a fan-out that
/// can be missing, a slice, or a `,`, which is not jq's in yq (`[., .]` has one element). A prefix is
/// navigation to one node. `array_of_nodes_always_evaluates_to_cursors_3475` checks the claim
/// against the evaluator.
pub fn is_array_of_nodes(expr: &Expr) -> bool {
    match expr {
        Expr::Array(body) => body_yields_only_nodes(body),
        Expr::Paren(inner) => is_array_of_nodes(inner),
        // `.users | [.[]]`: the array last. An array in the middle feeds a later stage an owned
        // value and stays on the DOM route.
        Expr::Pipe(stages) => stages.split_last().is_some_and(|(last, prefix)| {
            is_array_of_nodes(last) && prefix.iter().all(is_navigation)
        }),
        _ => false,
    }
}

/// `.`, `.a`, `.[0]`, `.a.b`: steps that answer at most one node.
fn is_navigation(stage: &Expr) -> bool {
    match stage {
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
        // A spelled integer key (`.m[0x1]`, #7999) or literal bracket key (`.m[~]`, #4136).
        Expr::IndexExpr { .. } => stage.static_bracket_target().is_some_and(is_navigation),
        Expr::Optional(inner) | Expr::Paren(inner) => is_navigation(inner),
        Expr::Pipe(stages) => stages.iter().all(is_navigation),
        _ => false,
    }
}

/// A stage that hands on the node it was given, or the nodes inside it: `.`, `.[]`, `select(...)`.
fn forwards_nodes(stage: &Expr) -> bool {
    match stage {
        Expr::Identity | Expr::Iterate | Expr::Builtin(Builtin::Select(_)) => true,
        Expr::Optional(inner) | Expr::Paren(inner) => forwards_nodes(inner),
        _ => false,
    }
}

/// An array body whose every output is a node of the document (see [`is_array_of_nodes`]).
fn body_yields_only_nodes(body: &Expr) -> bool {
    // The parser nests a pipe in a pipe (`.users[] | select(.a)` is `Pipe([Pipe([users, .[]]), select])`).
    fn flatten<'a>(expr: &'a Expr, stages: &mut Vec<&'a Expr>) {
        match expr {
            Expr::Pipe(inner) => inner.iter().for_each(|stage| flatten(stage, stages)),
            Expr::Paren(inner) => flatten(inner, stages),
            other => stages.push(other),
        }
    }
    let mut stages = Vec::new();
    flatten(body, &mut stages);
    // Navigation up to the first stage that fans out, then only stages that forward nodes.
    match stages.iter().position(|stage| !is_navigation(stage)) {
        None => true,
        Some(fan_out) => stages[fan_out..].iter().all(|stage| forwards_nodes(stage)),
    }
}

/// Whether `yq --eval-all` answers `expr` the way it would answer each document
/// on its own (#4380).
///
/// Real yq's `ea` is the ordinary evaluator with the context set to *every*
/// document of every file at once; the plain mode evaluates the same filter
/// with the context set to one file's documents. Measured against yq v4.53.3,
/// `[.]` collects `ea`'s whole list but only a document in plain mode, `,` runs
/// its left operand over every document before its right, and `keys` and
/// `.a = .b` see the whole list. Navigation, literal writes, `explode(<nav>)`,
/// `to_entries` / `with_entries` reshapes, and pure non-indexed `|=` updates
/// touch each document independently -- and the plain route is the one that
/// keeps comments, anchors and flow/quote style, which the owned-value route
/// `--eval-all` takes carries none of.
///
/// The set is a deliberate whitelist: anything not named here (a builtin, a
/// variable, `,`, a collector, an operator, a `=` right side that reads the
/// document) stays on the `--eval-all` route, where a wrong answer is the
/// presentation loss this issue already records and not a changed value.
///
/// It claims "no worse than the owned-value route", not "byte for byte": `ea`
/// has a quirk neither route reproduces (it repeats the results of an index step,
/// `.[0]` or `.["a"]`, over several documents), and the plain route has its own gaps
/// (see the limitations doc).
pub fn eval_all_matches_per_document(expr: &Expr) -> bool {
    // #4380: `select(fi == 1) | .b`: a test of where the document came from keeps or drops each one
    // on its own, so what follows it is the per-document answer of the documents it keeps (the
    // plain route reads `fi`, `di` and `filename` per document, as `ea` does).
    if is_origin_select(expr) {
        return true;
    }
    if let Expr::Pipe(stages) = expr {
        let rest = stages
            .iter()
            .position(|stage| !is_origin_select(stage))
            .unwrap_or(stages.len());
        if rest == stages.len() {
            return true;
        }
        if rest > 0 {
            return match &stages[rest..] {
                [only] => eval_all_stage_matches_per_document(only, true),
                tail => tail.iter().all(navigates_only),
            };
        }
    }
    eval_all_stage_matches_per_document(expr, false)
}

fn eval_all_stage_matches_per_document(expr: &Expr, after_origin: bool) -> bool {
    match expr {
        // #8105: not a `del()` that yq's delete walk answers over the whole list (`.`, `..`): it
        // stops at the last document root and keeps the documents before it, which no document
        // answers on its own.
        Expr::Builtin(Builtin::Del(path)) => {
            navigates_only(path) && !succinctly::jq::yq_del_walks_together(path)
        }
        Expr::Assign { path, value } | Expr::AlternativeAssign { path, value } => {
            navigates_only(path) && matches!(**value, Expr::Literal(_))
        }
        Expr::Update { path, filter } => {
            navigates_only(path)
                && (matches!(**filter, Expr::Literal(_))
                    || (!after_origin && !has_index_step(path) && is_pure_per_doc_subexpr(filter)))
        }
        Expr::CompoundAssign { path, value, .. } => {
            navigates_only(path) && matches!(**value, Expr::Literal(_))
        }
        // #4380: metadata writes (literal `=`, `explode`, or pure always-yielding `|=`).
        Expr::MetaAssign {
            target,
            slot,
            value,
            is_update,
        } if !after_origin && *slot != MetaSlot::KeyName => {
            navigates_only(target)
                && (matches!(slot, MetaSlot::Explode)
                    || if *is_update {
                        !has_index_step(target)
                            && is_pure_per_doc_subexpr(value)
                            && meta_update_rhs_always_yields(value)
                    } else {
                        matches!(strip(value), Expr::Literal(_))
                    })
        }
        read if !after_origin && is_per_document_entries_expr(read) => true,
        read => navigates_only(read),
    }
}

/// Whether `expr` is a pure write (or pipe of writes, `del`, `explode`, and navigation) whose
/// single-document `--eval-all` answer matches per-document evaluation (#4380), such as
/// `.a = .l`, `.b = .a`, `.a = .l[0]`, or `.c = .a | .d = .l`. Multi-document inputs stay on the
/// list route because `=` reads its right side across the whole document list in `yq ea`.
pub fn eval_all_single_doc_write_per_document(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    let mut has_write = false;
    let mut seen_nav = false;
    for stage in stages {
        match stage {
            Expr::Assign { path, value: rhs }
            | Expr::AlternativeAssign { path, value: rhs }
            | Expr::CompoundAssign {
                path, value: rhs, ..
            }
            | Expr::Update { path, filter: rhs } => {
                if !navigates_only(path) || !is_pure_per_doc_subexpr(rhs) {
                    return false;
                }
                has_write = true;
            }
            Expr::Builtin(Builtin::Del(path)) => {
                if !navigates_only(path) || succinctly::jq::yq_del_walks_together(path) {
                    return false;
                }
            }
            Expr::MetaAssign {
                target,
                slot,
                value,
                ..
            } if *slot != MetaSlot::KeyName => {
                if !navigates_only(target)
                    || (!matches!(slot, MetaSlot::Explode)
                        && (seen_nav || !is_pure_per_doc_subexpr(value)))
                {
                    return false;
                }
                has_write |= !matches!(slot, MetaSlot::Explode);
            }
            other if navigates_only(other) => seen_nav = true,
            _ => return false,
        }
    }
    has_write
}

/// Whether `expr` is a pipe of writes that `yq ea` answers a document at a time (#4380): optional
/// node-local or origin `select(...)` stages, optional navigation by fields, one or more of the
/// writes [`ea_pipe_write`] admits, and an optional navigation by fields after them
/// (`.a = 1 | .b = 2`, `del(.a, .b)`, `.m | .p = 5`, `sort_keys(.)`, `select(.kind == "X") | .n = 3`).
///
/// Every stage maps each node of the context list on its own, so the pipe does too, whatever the
/// number of documents; the plain route's presentation is then `ea`'s. The caller still evaluates
/// the list first, and takes the list's answer where the sources and the pipe spell no presentation.
///
/// A metadata write stays out behind a `select`, whose dropped documents the plain route would
/// evaluate it over, behind a navigation, and where [`metadata_beside_literals_only`] says no.
#[cold]
#[inline(never)]
pub fn eval_all_write_pipe_per_document(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    let selects = stages
        .iter()
        .take_while(|stage| is_rename_select(stage) || is_origin_select(stage))
        .count();
    let steps = stages[selects..]
        .iter()
        .take_while(|stage| fields_only(stage))
        .count();
    let written = &stages[selects + steps..];
    let writes = written
        .iter()
        .take_while(|stage| ea_pipe_write(stage))
        .count();
    let (writes, tail) = written.split_at(writes);
    let metadata = writes
        .iter()
        .any(|stage| matches!(stage, Expr::MetaAssign { .. }));
    !writes.is_empty()
        && (!metadata || (selects + steps == 0 && metadata_beside_literals_only(writes)))
        && tail.iter().all(|stage| fields_only(stage))
}

/// Whether the metadata writes among `writes` stand beside literal `=` writes alone, none of them
/// after a `style =`: the plain route keeps the style on the scalar written next and gives a
/// deleted node its comment back, where yq does neither.
fn metadata_beside_literals_only(writes: &[&Expr]) -> bool {
    let mut styled = false;
    writes.iter().all(|stage| match stage {
        Expr::MetaAssign { slot, .. } => {
            styled |= *slot == MetaSlot::Style;
            true
        }
        Expr::Assign { .. } => !styled,
        _ => false,
    })
}

/// A write stage of [`eval_all_write_pipe_per_document`], below a step down from its input: a
/// literal `=`, `|=` or compound assignment, a pure `|=`, a `del`, or a literal line comment, style
/// or anchor; or a `sort_keys` of `.`, `..` or such a step. `yq ea` reaches an index step's node once per document of the list, so only the
/// writes that say the same thing twice take one.
fn ea_pipe_write(stage: &Expr) -> bool {
    fn literal(value: &Expr) -> bool {
        matches!(strip(value), Expr::Literal(_))
    }
    // `del(.a, .b)` deletes the matches of each branch, all of them of the document's own nodes.
    fn deletes(path: &Expr) -> bool {
        match strip(path) {
            Expr::Comma(branches) => branches.iter().all(deletes),
            branch => steps(branch) && !has_index_step(branch),
        }
    }
    fn steps(path: &Expr) -> bool {
        let mut steps = Vec::new();
        flatten_pipe(path, &mut steps);
        steps.into_iter().all(steps_down)
    }
    // Sorting a node's keys twice says the same thing, so `.` and `..` are admitted too.
    fn sorts(path: &Expr) -> bool {
        let mut stages = Vec::new();
        flatten_pipe(path, &mut stages);
        !has_index_step(path)
            && stages.into_iter().all(|step| {
                matches!(step, Expr::Identity | Expr::RecursiveDescent) || steps_down(step)
            })
    }
    match stage {
        Expr::Builtin(Builtin::SortKeys(Some(path))) => sorts(path),
        Expr::Assign { path, value } => steps(path) && literal(value),
        Expr::Update { path, filter } => {
            steps(path)
                && (literal(filter) || (!has_index_step(path) && is_pure_per_doc_subexpr(filter)))
        }
        Expr::CompoundAssign { path, value, .. } => {
            steps(path) && !has_index_step(path) && literal(value)
        }
        Expr::Builtin(Builtin::Del(path)) => deletes(path),
        Expr::MetaAssign {
            target,
            slot: MetaSlot::LineComment | MetaSlot::Style | MetaSlot::Anchor,
            value,
            is_update: false,
        } => steps(target) && literal(value),
        _ => false,
    }
}

/// Whether `expr` is `.` or steps down by fields alone.
fn fields_only(expr: &Expr) -> bool {
    match expr {
        Expr::Identity | Expr::Field(_) => true,
        Expr::Optional(inner) | Expr::Paren(inner) => fields_only(inner),
        Expr::Pipe(stages) => stages.iter().all(fields_only),
        _ => false,
    }
}

/// Whether `path` contains an index step (`[0]`, `[0x1]`, or a bracket expression): `yq ea`
/// repeats index steps across documents, so non-idempotent `|=` updates over an indexed target
/// stay off the multi-doc per-document gate (#4380).
fn has_index_step(path: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(path, &mut |e| {
        matches!(e, Expr::Index { .. } | Expr::IndexExpr { .. })
    })
}

/// Whether a metadata `|=` right side cannot yield zero outputs on a target: in `yq ea`, a
/// zero-output target carries the previous target's resolved text across documents (#4380).
fn meta_update_rhs_always_yields(expr: &Expr) -> bool {
    !succinctly::jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Field(_)
                | Expr::Index { .. }
                | Expr::IndexExpr { .. }
                | Expr::Slice { .. }
                | Expr::SliceExpr { .. }
                | Expr::Iterate
                | Expr::RecursiveDescent
                | Expr::RecursiveDescentWithKeys
                | Expr::Optional(_)
                | Expr::Try { .. }
                | Expr::Builtin(Builtin::Select(_) | Builtin::Empty)
        )
    })
}

/// Whether `expr` is a per-document `to_entries` / `with_entries` reshape that `yq ea` answers
/// the same as per-document evaluation (#4380): `to_entries`, `<nav> | to_entries`,
/// `to_entries | from_entries`, `<nav> | to_entries | from_entries`, or `with_entries(f)` for a
/// pure, metadata-write-free `f`.
fn is_per_document_entries_expr(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    match stages.as_slice() {
        [Expr::Builtin(Builtin::WithEntries(f))] => is_pure_per_doc_subexpr(f),
        [prefix @ .., Expr::Builtin(Builtin::ToEntries)]
        | [prefix @ .., Expr::Builtin(Builtin::ToEntries), Expr::Builtin(Builtin::FromEntries)] => {
            prefix.iter().copied().all(navigates_only)
        }
        _ => false,
    }
}

/// Whether `expr` has no comma, metadata write, user-defined call, `$ENV`, `eval(...)`, or
/// side-effect / external builtin that would act twice across the `--eval-all` dry run or differ
/// from per-document evaluation (#4380). The comma of the tuple the parser reads an `ireduce`'s loop
/// variable through (`$x | tag`, `"\($x)"`) is none of the program's, and neither is the empty one
/// that `[]` is parsed to (#10076).
fn is_pure_per_doc_subexpr(expr: &Expr) -> bool {
    !succinctly::jq::walk::any_subexpr(expr, &mut |e| {
        !e.is_yq_ireduce_node_read_items()
            && !matches!(e, Expr::Comma(items) if items.is_empty())
            && matches!(
                e,
                Expr::Comma(_)
                    | Expr::Env
                    | Expr::MetaAssign { .. }
                    | Expr::FuncCall { .. }
                    | Expr::Builtin(
                        Builtin::Debug
                            | Builtin::DebugMsg(_)
                            | Builtin::Stderr
                            | Builtin::System(..)
                            | Builtin::EvalExpr(..)
                            | Builtin::Halt
                            | Builtin::HaltError
                            | Builtin::HaltErrorCode(_)
                            | Builtin::Input
                            | Builtin::Inputs
                            | Builtin::Load(..)
                            | Builtin::Env
                            | Builtin::EnvVar(_)
                            | Builtin::EnvObject(_)
                            | Builtin::StrEnv(_)
                            | Builtin::Envsubst(_)
                            | Builtin::Now
                            | Builtin::Shuffle
                    )
            )
    })
}

/// Whether `expr` is a key rename — `(PATH | key) = RHS`, `(PATH | key) |= RHS`, or a pipe
/// combining such renames with leading/trailing static navigation, literal writes or `del` — that
/// `--eval-all` answers as it would answer each document on its own (#8132).
///
/// Each rename target takes steps down (`.m.a`, `.m["0x1"]`, `.m[0x1]`, `.m[]`, `.[]`), optionally
/// filtered by pure node-local `select(...)` stages (`is_rename_select_condition`), or a recursive
/// descent `..` paired with such a `select(...)` (`(.. | select(key == "x") | key)`): never `.`,
/// bare `..`, root-only `select(...)`, or a slice. Its right side is a pure scalar expression that
/// reads no other document: literals and plain arithmetic on them (and `.` for `|=`, where `.` is
/// the key's own node). A non-identity static-nav step between writes (`RENAME | .s | WRITE`) and
/// a descent rename beside a static-nav read stage stay on the list route so `alias_ctx` is never
/// skipped over collection aliases. The caller still checks the documents: an empty list keeps the
/// owned-value route, and so do multi-file `-i` and sources with key aliases, anchored keys, or
/// merge keys.
#[cold]
#[inline(never)]
pub fn eval_all_key_rename_per_document(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    let mut has_rename = false;
    let mut has_descent = false;
    let mut has_nav = false;
    let mut seen_write = false;
    let mut seen_nav_after_write = false;
    for stage in stages {
        if let Some(uses_descent) = key_rename_stage_kind(stage) {
            if seen_nav_after_write {
                return false;
            }
            has_rename = true;
            has_descent |= uses_descent;
            seen_write = true;
        } else if is_rename_pipe_write_companion(stage) {
            if seen_nav_after_write {
                return false;
            }
            seen_write = true;
        } else if is_static_path(stage) {
            has_nav = true;
            if seen_write && !matches!(strip(stage), Expr::Identity) {
                seen_nav_after_write = true;
            }
        } else {
            return false;
        }
    }
    has_rename && !(has_descent && has_nav)
}

/// Whether `expr` is one key rename stage admitted by [`eval_all_key_rename_per_document`],
/// returning `Some(uses_descent)` where `uses_descent` is true when the target uses `..`.
fn key_rename_stage_kind(expr: &Expr) -> Option<bool> {
    let Expr::MetaAssign {
        target,
        slot: MetaSlot::KeyName,
        value,
        is_update,
    } = strip(expr)
    else {
        return None;
    };
    if !rename_rhs_per_document(value, *is_update) {
        return None;
    }
    let mut stages = Vec::new();
    flatten_pipe(target, &mut stages);
    let (last, steps) = stages.split_last()?;
    if !matches!(last, Expr::Builtin(Builtin::Key)) || steps.is_empty() {
        return None;
    }
    let mut has_step_down = false;
    let mut has_descent = false;
    let mut has_select = false;
    for step in steps {
        if steps_down(step) {
            has_step_down = true;
        } else if is_rename_select(step) {
            has_select = true;
        } else if matches!(strip(step), Expr::RecursiveDescent) {
            has_descent = true;
        } else {
            return None;
        }
    }
    let target_ok = if has_descent {
        has_select
    } else {
        has_step_down
    };
    target_ok.then_some(has_descent)
}

/// A `select(cond)` stage whose predicate [`is_rename_select_condition`] admits (#8132).
fn is_rename_select(stage: &Expr) -> bool {
    matches!(
        strip(stage),
        Expr::Builtin(Builtin::Select(cond)) if is_rename_select_condition(cond)
    )
}

/// A pure node-local predicate admitted inside a key-rename target's `select(...)` (#8132): reads
/// of the candidate node (`.`, fields, indexes, literal brackets), its `key`, `length`, `type`,
/// `has(LITERAL)`, literals, plain arithmetic, comparisons, `and`/`or`/`not`, pipes, parens, and
/// `?`. Shared with `reshape_presentation::rename_target` so the gate and replay stay in lockstep.
#[cold]
#[inline(never)]
pub fn is_rename_select_condition(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(_)
        | Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Not
        | Expr::Builtin(Builtin::Key | Builtin::Length | Builtin::Type) => true,
        Expr::Builtin(Builtin::Has(arg)) => matches!(strip(arg), Expr::Literal(_)),
        Expr::IndexExpr { target, key } => {
            matches!(strip(key), Expr::Literal(_)) && is_rename_select_condition(target)
        }
        Expr::And(l, r)
        | Expr::Or(l, r)
        | Expr::Compare {
            left: l, right: r, ..
        } => is_rename_select_condition(l) && is_rename_select_condition(r),
        Expr::Arithmetic {
            op, left, right, ..
        } => {
            !matches!(op, ArithOp::Mul(flags) if flags.clobber_tags)
                && is_rename_select_condition(left)
                && is_rename_select_condition(right)
        }
        Expr::Paren(inner) | Expr::Optional(inner) => is_rename_select_condition(inner),
        Expr::Pipe(parts) => parts.iter().all(is_rename_select_condition),
        _ => false,
    }
}

/// A pure scalar right side for a key rename that reads no other document and that
/// `reshape_presentation::supported` replays (#8132): literals and plain arithmetic on them, plus
/// `.` for `|=` (where `.` is the key's own node).
fn rename_rhs_per_document(expr: &Expr, allow_identity: bool) -> bool {
    match expr {
        Expr::Literal(_) => true,
        Expr::Identity => allow_identity,
        Expr::Paren(inner) => rename_rhs_per_document(inner, allow_identity),
        Expr::Arithmetic {
            op, left, right, ..
        } => {
            !matches!(op, ArithOp::Mul(flags) if flags.clobber_tags)
                && rename_rhs_per_document(left, allow_identity)
                && rename_rhs_per_document(right, allow_identity)
        }
        _ => false,
    }
}

/// A non-rename write pipe stage admitted beside a key rename (#8132): a static literal write
/// (`=`, `|=`, non-clobber non-root compound assignment), or a non-root static `del`, every one of
/// which `reshape_presentation` replays and `yq ea` answers per document.
fn is_rename_pipe_write_companion(stage: &Expr) -> bool {
    match strip(stage) {
        Expr::Assign { path, value }
        | Expr::Update {
            path,
            filter: value,
        } => is_static_path(path) && matches!(strip(value), Expr::Literal(_)),
        Expr::CompoundAssign { op, path, value } => {
            !matches!(op, AssignOp::Mul(flags) if flags.clobber_tags)
                && is_non_root_static_path(path)
                && matches!(strip(value), Expr::Literal(_))
        }
        Expr::Builtin(Builtin::Del(path)) => is_non_root_static_path(path),
        _ => false,
    }
}

/// Matches `reshape_presentation::static_path`: `.`, fields, indexes and spelled integer brackets,
/// chained in pipes or parens, with no `?`, `.[]`, slice or `..`.
fn is_static_path(expr: &Expr) -> bool {
    match expr {
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
        Expr::IndexExpr { .. } => expr.static_bracket_target().is_some_and(is_static_path),
        Expr::Paren(inner) => is_static_path(inner),
        Expr::Pipe(stages) => stages.iter().all(is_static_path),
        _ => false,
    }
}

/// A [`is_static_path`] that takes at least one step down (never `.` alone, so `del(.)` and root
/// compound merges keep the list route).
fn is_non_root_static_path(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    stages.iter().copied().all(is_static_path)
        && stages.iter().any(|step| !matches!(step, Expr::Identity))
}

/// `expr` without the parentheses around it.
fn strip(mut expr: &Expr) -> &Expr {
    while let Expr::Paren(inner) = expr {
        expr = inner;
    }
    expr
}

/// The stages of `expr`, a pipe nested in pipes and parentheses flattened.
fn flatten_pipe<'a>(expr: &'a Expr, stages: &mut Vec<&'a Expr>) {
    match expr {
        Expr::Pipe(inner) => inner.iter().for_each(|stage| flatten_pipe(stage, stages)),
        Expr::Paren(inner) => flatten_pipe(inner, stages),
        other => stages.push(other),
    }
}

/// A field, an index, `.[]` or a bracket key (`.m["0x1"]`, `.m[0x1]`), optional or not: a step
/// down from its input, below a target that is `.` or such a step.
fn steps_down(stage: &Expr) -> bool {
    match stage {
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
        Expr::Optional(inner) | Expr::Paren(inner) => steps_down(inner),
        Expr::IndexExpr { .. } => stage
            .literal_bracket_key()
            .map(|(target, _)| target)
            .or_else(|| stage.spelled_int_bracket().map(|(target, ..)| target))
            .is_some_and(|target| matches!(target, Expr::Identity) || steps_down(target)),
        _ => false,
    }
}

/// `select(T)` where `T` tests only the origin of the document (`fi`, `di`, `filename`) against a
/// literal, alone or under `and` and `or` (#4380).
fn is_origin_select(stage: &Expr) -> bool {
    fn origin(expr: &Expr) -> bool {
        matches!(
            expr,
            Expr::Builtin(Builtin::FileIndex | Builtin::DocumentIndex | Builtin::Filename)
        )
    }
    fn test(expr: &Expr) -> bool {
        match expr {
            Expr::Paren(inner) => test(inner),
            Expr::And(l, r) | Expr::Or(l, r) => test(l) && test(r),
            Expr::Compare { left, right, .. } => {
                (origin(left) && matches!(**right, Expr::Literal(_)))
                    || (origin(right) && matches!(**left, Expr::Literal(_)))
            }
            _ => false,
        }
    }
    match stage {
        Expr::Paren(inner) => is_origin_select(inner),
        Expr::Builtin(Builtin::Select(cond)) => test(cond),
        _ => false,
    }
}

/// `.`, fields, indexes, slices, `.[]` and `..`, however they are chained.
fn navigates_only(expr: &Expr) -> bool {
    match expr {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys => true,
        Expr::Optional(inner) | Expr::Paren(inner) => navigates_only(inner),
        Expr::Pipe(stages) => stages.iter().all(navigates_only),
        // #2126: a `del()` argument keeps `.["a"]` as a bracket on its target: navigation too. So
        // is a spelled integer key (`.s[0x1]`, `.m[01]`, #7999), a field or an index by the node.
        Expr::IndexExpr { .. } => expr
            .literal_bracket_key()
            .map(|(target, _)| target)
            .or_else(|| expr.spelled_int_bracket().map(|(target, ..)| target))
            .is_some_and(navigates_only),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
