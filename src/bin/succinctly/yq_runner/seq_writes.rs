//! Writes and reshapes behind a leading slice or collected sequence.

use super::*;

/// Leading slice or collected sequence split off from a presentation-preserving write pipeline
/// (#8484), together with any outer pure `EXPR as $var` bindings and an optional trailing static
/// navigation (`.a[1:] | .[0] = "w" | .[3]`).
pub(super) struct LeadingSeqWriteSplit<'e> {
    pub(super) binds: Vec<(&'e str, &'e Expr)>,
    pub(super) prefix: Expr,
    pub(super) write_tail: Expr,
    pub(super) nav_tail: Option<Expr>,
}

/// Peel outer `EXPR as $var | BODY` bindings whose source has no write, side effect, or `def`
/// call, returning them in outermost-first order beside the inner body (#8484).
fn peel_leading_pure_as_binds(mut expr: &Expr) -> (Vec<(&str, &Expr)>, &Expr) {
    let mut binds = Vec::new();
    loop {
        match strip_parens(expr) {
            Expr::As {
                expr: source,
                var,
                body,
            } if !holds_write(source) && !condition_has_effect(source) && !calls_a_def(source) => {
                binds.push((var.as_str(), source.as_ref()));
                expr = body;
            }
            _ => return (binds, expr),
        }
    }
}

/// Whether `expr` is a presentation-preserving write pipeline that reads no outer node context
/// and places every metadata write at a reachable pipe stage (#8484).
fn is_presentation_preserving_write_tail(expr: &Expr) -> bool {
    if !holds_write(expr) || reads_node_context(expr) || !is_alias_sensitive_assign(expr) {
        return false;
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    reachable_meta_assigns(&stages) == count_meta_assigns(expr)
}

/// Whether `stages` (flattened from a plain pipe, non-empty, packaged as `prefix`) produces a
/// slice or collected sequence whose elements may carry source presentation (#8484).
fn is_seq_presentation_prefix(stages: &[&Expr], prefix: &Expr) -> bool {
    if holds_write(prefix) || condition_has_effect(prefix) || calls_a_def(prefix) {
        return false;
    }
    let Some((&last, earlier)) = stages.split_last() else {
        return false;
    };
    let last = match strip_parens(last) {
        Expr::Optional(inner) => strip_parens(inner),
        other => other,
    };
    match last {
        // Slice (`.a[1:]`, `.[1:]`, `.a[(length - 2):]`, `.a[$i:]`, `.a[1:][1:]`, `.a | .[1:]`).
        Expr::Slice { .. } | Expr::SliceExpr { .. } => true,
        // Collected sequence (`[.a[]]`, `[.a[1:][]]`, `[.a[1], .a[2]]`, `[.a[] | select(...)]`,
        // `.a | [.[]]`). Closed literal arrays hold no document nodes.
        Expr::Array(_) => {
            !is_closed_literal(last)
                && earlier.iter().all(|stage| {
                    let s = match strip_parens(stage) {
                        Expr::Optional(inner) => strip_parens(inner),
                        other => other,
                    };
                    matches!(
                        s,
                        Expr::Identity
                            | Expr::Field(_)
                            | Expr::Index { .. }
                            | Expr::Slice { .. }
                            | Expr::SliceExpr { .. }
                    ) || s.static_bracket_target().is_some()
                })
        }
        // Sum of array/slice constructions (`[.a[1]] + [.a[2]]`).
        Expr::Arithmetic {
            op: ArithOp::Add,
            left,
            right,
            ..
        } => {
            earlier.is_empty()
                && reshape_presentation::navigation_construction(last)
                && !is_closed_literal(last)
                && (matches!(strip_parens(left), Expr::Array(_) | Expr::Slice { .. })
                    || matches!(strip_parens(right), Expr::Array(_) | Expr::Slice { .. }))
        }
        _ => false,
    }
}

/// Split `expr` into a leading slice or collected sequence followed by a presentation-preserving
/// write pipeline (and an optional trailing static navigation), optionally wrapped in outer pure
/// `as` bindings (#8484).
pub(super) fn split_leading_seq_then_write(expr: &Expr) -> Option<LeadingSeqWriteSplit<'_>> {
    if !holds_write(expr) {
        return None;
    }
    let (binds, inner) = peel_leading_pure_as_binds(expr);
    let mut stages = Vec::new();
    flatten_plain_pipe(inner, &mut stages);
    if stages.len() < 2 {
        return None;
    }
    for split in 1..stages.len() {
        let rest = pipe_of(&stages[split..]);
        let (write_tail, nav_tail) = if is_presentation_preserving_write_tail(&rest) {
            (rest, None)
        } else if let Some((write_prefix, nav, _)) = split_trailing_static_nav(&rest) {
            if !is_presentation_preserving_write_tail(&write_prefix) {
                continue;
            }
            (write_prefix, Some(nav))
        } else {
            continue;
        };
        let prefix_stages = &stages[..split];
        let prefix = pipe_of(prefix_stages);
        if is_seq_presentation_prefix(prefix_stages, &prefix) {
            return Some(LeadingSeqWriteSplit {
                binds,
                prefix,
                write_tail,
                nav_tail,
            });
        }
    }
    None
}

/// Evaluate a leading slice or collected-sequence prefix into `(OwnedValue::Array, CommentTree)`,
/// preserving every element node's comments, tags, quoting, anchors, aliases, and flow style
/// (#8484). Returns `None` if `prefix` is not a cursor-backed sequence (e.g. a slice of a string,
/// number, or alias, a malformed sequence, or an error), so the caller falls back cleanly.
fn eval_prefix_as_seq_with_tree<W: AsRef<[u64]> + Clone>(
    prefix: &Expr,
    cursor: YamlCursor<'_, W>,
) -> Option<ResultWithComments> {
    eval_prefix_as_seq_with_tree_at_depth(prefix, cursor, 0)
}

fn eval_prefix_as_seq_with_tree_at_depth<W: AsRef<[u64]> + Clone>(
    prefix: &Expr,
    cursor: YamlCursor<'_, W>,
    depth: usize,
) -> Option<ResultWithComments> {
    if depth >= succinctly::jq::MAX_VALUE_TREE_DEPTH {
        return None;
    }
    let prefix = strip_parens(prefix);
    // 1. Direct fusable slice (`.a[1:]`, `.[1:]`, `.a[(length - 2):]`, `.a | .[1:]`, `.a[$i:]`
    //    after `$i` substitution): `eval_yq_slice_of_nodes` resolves the exact element cursors.
    if let Some(GenericResult::LazySeq(seq)) = eval_yq_slice_of_nodes(prefix, cursor) {
        let items = seq.drain_atomic().ok()?;
        let (val, tree) = reshape_presentation::sequence_of_nodes(items).ok()?;
        return matches!(val, OwnedValue::Array(_)).then_some((val, tree));
    }
    // 2. Chained slices (`.a[1:][1:]`, `.a[1:] | .[1:]`, `.a[1:] | .[0:$i]`, `[.a[]] | .[1:]`):
    //    peel the trailing slice stage, resolve the inner sequence, and slice values and trees in
    //    step.
    enum TrailingSlice<'a> {
        Literal(Option<i64>, Option<i64>),
        Computed(Option<&'a Expr>, Option<&'a Expr>),
    }
    if let Expr::Pipe(parts) = prefix {
        if let Some((last, earlier)) = parts.split_last() {
            if !earlier.is_empty() {
                let last_unwrapped = match strip_parens(last) {
                    Expr::Optional(inner) => strip_parens(inner),
                    other => other,
                };
                let slice_spec = match last_unwrapped {
                    Expr::Slice { start, end, .. } => Some(TrailingSlice::Literal(*start, *end)),
                    Expr::SliceExpr { target, start, end }
                        if matches!(strip_parens(target), Expr::Identity) =>
                    {
                        Some(TrailingSlice::Computed(start.as_deref(), end.as_deref()))
                    }
                    _ => None,
                };
                if let Some(slice_spec) = slice_spec {
                    let inner = match earlier {
                        [only] => only.clone(),
                        _ => Expr::Pipe(earlier.to_vec().into()),
                    };
                    if let Some((seq_val, seq_tree)) =
                        eval_prefix_as_seq_with_tree_at_depth(&inner, cursor, depth + 1)
                    {
                        if let OwnedValue::Array(vals) = &seq_val {
                            let range = match slice_spec {
                                TrailingSlice::Literal(start, end) => {
                                    Some(jq::literal_slice_range(start, end, vals.len()))
                                }
                                TrailingSlice::Computed(start, end) => {
                                    jq::yq_resolve_slice_expr_range(&seq_val, start, end)
                                }
                            };
                            if let Some(range) = range {
                                let sliced_vals: Vec<OwnedValue> = vals[range.clone()].to_vec();
                                let sliced_trees: Vec<CommentTree> =
                                    range.map(|i| seq_tree.at_index(i).clone()).collect();
                                return Some((
                                    OwnedValue::array_from(sliced_vals),
                                    CommentTree::array(NodeMeta::empty(), sliced_trees),
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    // 3. Collected sequence (`[.a[]]`, `[.a[1:][]]`, `[.a[] | select(...)]`, `.a | [.[]]`,
    //    `[.a[1], .a[2]]`, `[.a[1:], .a[3]]`, `[.a[1]] + [.a[2]]`):
    //    Evaluate with the cursor evaluator. `LazySeq` carries each element cursor directly; for an
    //    owned array (such as a comma construction), replay via `trace_navigation_construction`
    //    and require exact value agreement before accepting its presentation tree.
    match eval_with_cursor_using::<YqSemantics, _>(prefix, cursor) {
        GenericResult::LazySeq(seq) => {
            let items = seq.drain_atomic().ok()?;
            let (val, tree) = reshape_presentation::sequence_of_nodes(items).ok()?;
            matches!(val, OwnedValue::Array(_)).then_some((val, tree))
        }
        GenericResult::Owned(auth_val @ OwnedValue::Array(_))
            if reshape_presentation::navigation_construction(prefix) =>
        {
            let (traced, tree) =
                reshape_presentation::trace_navigation_construction(prefix, &cursor)?;
            (traced == auth_val
                || reshape_presentation::matches_listed_keys(&auth_val, &traced, &tree))
            .then_some((auth_val, tree))
        }
        _ => None,
    }
}

/// The path `found`, one answer of `path(..[K])` with a computed `K`, as steps down `doc` (#9215).
///
/// `None` where `doc` holds no such node: a `del` pads a sequence for an index past its end. Nor for a
/// key that is not plainly a string's, since the answer does not say whether `1` is a number there, or
/// that a static path would read as a wildcard.
fn computed_del_steps(found: &OwnedValue, doc: &OwnedValue) -> Option<Vec<MetaPathStep>> {
    let OwnedValue::Array(steps) = found else {
        return None;
    };
    let mut node = doc;
    let mut named = Vec::with_capacity(steps.len());
    for step in steps {
        let (step, child) = match (step, node) {
            (OwnedValue::String(key), OwnedValue::Object(map)) => {
                let key = key.as_str();
                if key.contains(['*', '?'])
                    || jq::yq_parse_int64(key).is_some()
                    || !matches!(resolve_plain_yq(key), ResolvedScalar::Str)
                {
                    return None;
                }
                (MetaPathStep::Key(key.to_string()), map.get(key)?)
            }
            (
                OwnedValue::Int(idx) | OwnedValue::NumberLiteral(NumberRepr::Int(idx), _),
                OwnedValue::Array(items),
            ) => {
                let idx = resolved_index(*idx, items.len())?;
                (MetaPathStep::Index(idx), items.get(idx)?)
            }
            _ => return None,
        };
        named.push(step);
        node = child;
    }
    Some(named)
}

/// A stage of a write chain, or the source that an `as` in the chain binds to the variable named.
type BoundStage<'e, E> = (Option<&'e str>, E);

/// The stages of `expr` in turn, each `SRC as $v | BODY` as its binding and then the stages of `BODY`.
fn bound_stages<'e>(expr: &'e Expr, out: &mut Vec<BoundStage<'e, &'e Expr>>) {
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    for stage in stages {
        if let Expr::As { expr, var, body } = stage {
            out.push((Some(var.as_str()), expr.as_ref()));
            bound_stages(body, out);
        } else {
            out.push((None, stage));
        }
    }
}

/// The pipe of `stages`, and of `tail` behind them, without the bindings that nothing in it reads.
fn bound_pipe(stages: &[BoundStage<'_, Expr>], tail: Option<Expr>) -> Expr {
    // Last stage first.
    let mut pipe: Vec<Expr> = tail.into_iter().collect();
    for (var, stage) in stages.iter().rev() {
        if let Some(var) = *var {
            let mut reads = |e: &Expr| matches!(e, Expr::Var(name) if name.as_str() == var);
            if pipe.iter().any(|e| jq::walk::any_subexpr(e, &mut reads)) {
                pipe.reverse();
                let body = Expr::pipe(std::mem::take(&mut pipe));
                pipe.push(Expr::As {
                    expr: Box::new(stage.clone()),
                    var: var.to_string(),
                    body: Box::new(body),
                });
            }
        } else {
            pipe.push(stage.clone());
        }
    }
    pipe.reverse();
    Expr::pipe(pipe)
}

/// `path` with each index key that the parser reads from a binding of its own read in place again.
///
/// Behind a stage that may give several nodes yq reads a key once, from the first of them, so the parser
/// spells `.d[] |= . | del(.d[.n])` as `first(.d[] |= .) as $c | .d[] |= . | del(.d[$c | .n])`. Behind
/// writes there is one node, the document they leave, which the key then reads itself (#5431).
///
/// `outer` names the bindings around the stages. One inside `path` (`select(.l[].a[.i] == 4)`) binds the
/// first of several nodes, and stays.
fn with_keys_in_place(path: &Expr, outer: &[&str]) -> Expr {
    match path {
        Expr::Pipe(stages) if matches!(stages.first(), Some(Expr::Var(name)) if outer.contains(&name.as_str())) => {
            Expr::pipe(
                stages[1..]
                    .iter()
                    .map(|e| with_keys_in_place(e, outer))
                    .collect(),
            )
        }
        other => jq::walk::map_subexprs(other, &mut |e| with_keys_in_place(e, outer)),
    }
}

/// `expr` with each `del(PATH)` whose `PATH` depends on the data (`del(.d[] | select(. == "b"))`,
/// #9193, `del(.d[.n])`, `del(.l[].d[0])`, #9215) rewritten to the static paths it names. Without them
/// nothing records which items went, and the items that stay would be matched to the document by position.
///
/// For the analysis of a write's presentation only: the evaluation runs `expr` as written. A path is
/// resolved on `cursor`, behind the stages before it, so its condition may read a node's tag, style,
/// line or comments. `None` for an expression with no such `del`, for one that is not a chain of
/// writes, and where the paths cannot be told: the caller then analyses `expr` itself. Nor where the
/// document `has_aliases` and a condition asks about the node (`kind == "scalar"`): `path` answers
/// for the node an alias names, and the `del` for the alias. In such a document a bracket behind a
/// write is looked up, and a write resolved, only where those writes stay clear of every alias (#5431).
///
/// `pristine` is the document with its presentation, and `shared` its alias context. A `has` in a
/// document with a `<<` is asked under the alias table, as the evaluation asks it: a merged-in key is
/// not the mapping's own (#4223).
///
/// A path may read the variables of the `as` bindings around the stages (`.n as $i | del(.d[$i])`),
/// each bound to one value. A binding that only such paths read is left out of the answer. So is the one
/// the parser adds for an index behind a write to several nodes ([`with_keys_in_place`]); `None` where
/// another stage reads it.
pub(super) fn resolve_data_dels<W: AsRef<[u64]> + Clone>(
    expr: &Expr,
    cursor: YamlCursor<'_, W>,
    pristine: &ResultWithComments,
    has_aliases: bool,
    shared: Option<&AliasContext>,
) -> Option<Expr> {
    // yq's `[]` gives nothing for a scalar, or a `null` such as an item without the key. `path`
    // raises an error there, unless it is asked with `[]?`.
    fn iterating_quietly(path: &Expr) -> Expr {
        let quietly = |steps: &[Expr]| steps.iter().map(iterating_quietly).collect::<Vec<_>>();
        match path {
            Expr::Iterate => Expr::Optional(Box::new(Expr::Iterate)),
            Expr::Paren(inner) => Expr::Paren(Box::new(iterating_quietly(inner))),
            Expr::Pipe(steps) => Expr::Pipe(quietly(steps).into()),
            Expr::Comma(paths) => Expr::Comma(quietly(paths)),
            other => other.clone(),
        }
    }
    // `path` names what `del` deletes only for steps down the document and conditions on them. A
    // literal or an `env(..)` beside them has no parent, and stops yq's `del`; an index past the end
    // makes `del` pad the sequence, whatever a later `select` says. So an index is taken only on the
    // way down from a document at hand, and where it is there. `None` for any other path.
    //
    // A computed bracket is `Computed`, whose paths [`computed_del_steps`] looks up afterwards. It is
    // taken on one known node only (yq may read the key of `.l[] | .a[.i]` once for all of them), and
    // nothing may follow it that can drop the path of an index past the end. So is a plain index on
    // each of `Items`, the nodes that `[]` gave (`.l[].a[0]`), but where a path has to stay on `one_node`,
    // and so are several literal ones in a bracket (`.l[].a[0, 1]`, #10072), which read no node.
    #[derive(Clone, Copy)]
    enum Reached<'d> {
        Node(&'d OwnedValue),
        Items,
        Unknown,
        Computed,
    }
    fn steps_down<'d>(path: &Expr, at: Reached<'d>, one_node: bool) -> Option<Reached<'d>> {
        match path {
            Expr::Paren(inner) | Expr::Optional(inner) => steps_down(inner, at, one_node),
            Expr::Pipe(steps) => steps
                .iter()
                .try_fold(at, |at, step| steps_down(step, at, one_node)),
            Expr::Comma(paths) => {
                let mut reached = Reached::Unknown;
                for path in paths {
                    if matches!(steps_down(path, at, one_node)?, Reached::Computed) {
                        reached = Reached::Computed;
                    }
                }
                Some(reached)
            }
            Expr::Identity => Some(at),
            Expr::Field(name) => Some(match at {
                Reached::Node(OwnedValue::Object(map)) => map
                    .get(name.as_str())
                    .map_or(Reached::Unknown, Reached::Node),
                Reached::Computed => Reached::Computed,
                Reached::Items => Reached::Items,
                _ => Reached::Unknown,
            }),
            Expr::Index { idx, .. } => match at {
                Reached::Node(OwnedValue::Array(items)) => {
                    let item = items.get(resolved_index(*idx, items.len())?)?;
                    Some(Reached::Node(item))
                }
                Reached::Items | Reached::Computed => Some(Reached::Computed),
                _ => None,
            },
            Expr::IndexExpr { target, key } => match steps_down(target, at, one_node)? {
                Reached::Node(_) => Some(Reached::Computed),
                Reached::Items | Reached::Computed if names_literal_indexes(key) => {
                    Some(Reached::Computed)
                }
                _ => None,
            },
            _ if matches!(at, Reached::Computed) => None,
            Expr::Iterate if !one_node && matches!(at, Reached::Node(_) | Reached::Items) => {
                Some(Reached::Items)
            }
            Expr::Iterate | Expr::RecursiveDescent => Some(Reached::Unknown),
            Expr::Builtin(Builtin::Select(_)) => Some(at),
            _ => None,
        }
    }
    let asks_about_the_node = |path: &Expr| {
        jq::walk::contains_builtin(path, |builtin| {
            is_node_metadata_slot(builtin) || matches!(builtin, Builtin::Tag)
        })
    };
    #[derive(Clone, Copy)]
    enum DataStage<'e> {
        Del(&'e Expr),
        Update(&'e Expr, &'e Expr),
        Assign(&'e Expr, &'e Expr),
    }
    fn data_stage(stage: &Expr) -> Option<DataStage<'_>> {
        match strip_parens(stage) {
            Expr::Builtin(Builtin::Del(path))
                if static_del_paths(path).is_none() && items_removed(path).is_none() =>
            {
                Some(DataStage::Del(path))
            }
            Expr::Update { path, filter }
                if (is_closed_literal(filter)
                    || builds_bool(filter)
                    || ArrayWriteShape::of_reshape(filter).is_reshape())
                    && !static_path_steps_each(path, true, &mut Vec::new())
                    && jq::walk::contains_builtin(path, |b| matches!(b, Builtin::Select(_))) =>
            {
                Some(DataStage::Update(path, filter))
            }
            Expr::Assign { path, value }
                if (is_closed_literal(value) || builds_bool(value))
                    && !static_path_steps_each(path, true, &mut Vec::new())
                    && jq::walk::contains_builtin(path, |b| matches!(b, Builtin::Select(_))) =>
            {
                Some(DataStage::Assign(path, value))
            }
            _ => None,
        }
    }
    let (doc, tree) = pristine;
    let mut stages = Vec::new();
    bound_stages(expr, &mut stages);
    if !stages
        .iter()
        .any(|(var, stage)| var.is_none() && data_stage(stage).is_some())
    {
        return None;
    }
    // #5431: the binding of an index key ([`with_keys_in_place`]), which holds the writes before it. Not
    // where one reads a node's place or metadata, which the run may answer otherwise below a binding, or
    // updates by a `del`, which the run logs once more for the binding.
    let is_key_context = |var: Option<&str>| var.is_some_and(jq::is_yq_key_context_var);
    let holds_plain_writes = |source: &Expr| {
        !asks_about_the_node(source)
            && !reads_node_context(source)
            && !jq::walk::any_subexpr(source, &mut |e| {
                matches!(e, Expr::Update { filter, .. } if jq::walk::contains_builtin(filter, |b| {
                    matches!(b, Builtin::Del(_) | Builtin::DelPaths(_))
                }))
            })
    };
    let key_contexts: Vec<&str> = stages
        .iter()
        .filter_map(|(var, _)| var.filter(|_| is_key_context(*var)))
        .collect();
    // Only the paths resolved below are read without those bindings.
    let reads_key_context_elsewhere = stages.iter().any(|(var, stage)| {
        !is_key_context(*var)
            && (var.is_some() || !matches!(data_stage(stage), Some(DataStage::Del(_))))
            && jq::walk::any_subexpr(
                stage,
                &mut |e| matches!(e, Expr::Var(name) if key_contexts.contains(&name.as_str())),
            )
    });
    // Asked again, a source has to give the value that the run binds.
    let binds_the_same = |var: Option<&str>, source: &Expr| {
        (!holds_write(source) || (is_key_context(var) && holds_plain_writes(source)))
            && !jq::walk::contains_builtin(source, |b| {
                matches!(
                    b,
                    Builtin::Shuffle | Builtin::Now | Builtin::Load(..) | Builtin::EvalExpr(..)
                )
            })
    };
    let has_binds = stages.iter().any(|(var, _)| var.is_some());
    let binds_keys_alone = stages
        .iter()
        .all(|(var, _)| var.is_none() || is_key_context(*var));
    // A name bound twice may be read behind the parentheses that end the second binding.
    let bound_twice = stages.iter().enumerate().any(|(at, (var, _))| {
        var.is_some() && stages[..at].iter().any(|(earlier, _)| earlier == var)
    });
    if bound_twice
        || reads_key_context_elsewhere
        || !stages.iter().all(|(var, stage)| match var {
            Some(_) => binds_the_same(*var, stage),
            None => is_write_chain(stage),
        })
        || condition_has_effect(expr)
        || jq::walk::any_subexpr(expr, &mut |e| {
            matches!(e, Expr::FuncCall { .. } | Expr::FuncDef { .. })
        })
    {
        return None;
    }
    let answers = |query: Expr| match jq::with_stderr_muted(|| {
        eval_with_cursor_using::<YqSemantics, _>(&query, cursor)
            .collect_owned_with_escape::<YqSemantics>()
    }) {
        Ok((values, None)) => Some(values),
        _ => None,
    };
    let mut out: Vec<BoundStage<'_, Expr>> = stages
        .iter()
        .map(|&(var, stage)| (var, stage.clone()))
        .collect();
    // With an alias, `[]` may give one node twice. Beside a copy or a stage that moves items, a `del` in
    // several sequences is not replayed on the document that stage leaves (#9215).
    let moves_or_copies = moves_a_sequence(expr) || may_copy_a_node(expr);
    let one_node = has_aliases || moves_or_copies;
    let clear_of_aliases = |writes: &[BoundStage<'_, Expr>]| {
        !succinctly::yaml::may_hold_merge_keys(cursor)
            && writes_clear_of_aliases(&bound_pipe(writes, None), tree, &[])
    };
    // Whether no write comes before the stage, which then reads the document at the cursor.
    let mut unwritten = true;
    for (at, &(var, stage)) in stages.iter().enumerate() {
        let first = unwritten;
        unwritten &= var.is_some();
        if is_key_context(var) {
            continue;
        }
        if var.is_some() {
            // The stages behind it run once for each value it binds.
            if static_nav_steps(stage).is_none()
                && ((has_aliases && !first)
                    || answers(bound_pipe(&out[..at], Some(stage.clone())))?.len() != 1)
            {
                return None;
            }
            continue;
        }
        let Some(kind) = data_stage(stage) else {
            continue;
        };
        let (path, is_del) = match kind {
            DataStage::Del(path) => (path, true),
            DataStage::Update(path, _) | DataStage::Assign(path, _) => (path, false),
        };
        let path = &with_keys_in_place(path, &key_contexts);
        // Behind a write, a bracket is looked up in the document that the write leaves.
        // Not where it writes through an alias, which is not followed here.
        let left = if !first
            && is_del
            && jq::walk::any_subexpr(path, &mut |e| match e {
                Expr::IndexExpr { .. } => true,
                Expr::Index { .. } => !moves_or_copies,
                _ => false,
            })
            && (!has_aliases || clear_of_aliases(&out[..at]))
        {
            answers(bound_pipe(&out[..at], None))
                .filter(|left| left.len() == 1)
                .and_then(|mut left| left.pop())
        } else {
            None
        };
        let current = if first { Some(doc) } else { left.as_ref() };
        let from = current.map_or(Reached::Unknown, Reached::Node);
        let reached = steps_down(path, from, one_node)?;
        let computed = matches!(reached, Reached::Computed);
        if holds_write(path)
            || (has_aliases && asks_about_the_node(path))
            || (computed && (!is_del || rereads_differently(path)))
            // Below a binding, the `del` may run on a document that has lost where a node stood.
            || (has_binds
                && ((has_aliases
                    && !first
                    && !(binds_keys_alone && clear_of_aliases(&out[..at])))
                    || asks_about_the_node(path)
                    || reads_node_context(path)))
        {
            return None;
        }
        // #5431: the paths are asked for without the alias table, so a condition does not see what an
        // earlier write changed through an alias. Not where that gives a `del` other nodes.
        if has_aliases && is_del && !first && !clear_of_aliases(&out[..at]) {
            let written = |shares: bool| {
                let _shared_nodes = shared
                    .filter(|_| shares)
                    .map(|ctx| alias_identity::enter(ctx.table()));
                answers(bound_pipe(&out[..at], None))
            };
            let query = Expr::Builtin(Builtin::Path(Box::new(path.clone())));
            let named = |docs: &[OwnedValue]| -> Option<Vec<Vec<OwnedValue>>> {
                docs.iter()
                    .map(|doc| evaluate_input_quiet(doc, &query))
                    .collect()
            };
            if let (Some(apart), Some(through)) = (written(false), written(true)) {
                if apart != through && named(&apart) != named(&through) {
                    return None;
                }
            }
        }
        // Parentheses say that the write resolves a `line` of its target after an earlier write, as
        // `=` and `del` do, and a `|=` only where the evaluator does too (#4712).
        let reads_position = !first
            && jq::walk::contains_builtin(path, |builtin| {
                matches!(builtin, Builtin::Line | Builtin::Column)
            });
        let resolves = !matches!(kind, DataStage::Update(..))
            || (jq::yq_update_selects_by_position(stage)
                && !succinctly::yaml::may_hold_merge_keys(cursor));
        let shared = shared.filter(|ctx| {
            !ctx.merged_mappings.is_empty()
                && jq::walk::contains_builtin(path, |builtin| matches!(builtin, Builtin::Has(_)))
        });
        // The stages before it as already resolved, which delete the same nodes.
        let ask = |path: Expr| {
            let path = if !reads_position {
                path
            } else if resolves {
                Expr::Paren(Box::new(path))
            } else {
                strip_parens(&path).clone()
            };
            let path = Expr::Builtin(Builtin::Path(Box::new(path)));
            let asked = bound_pipe(&out[..at], Some(path));
            // A new table for each question, which the stages before it change.
            let _shared_nodes = shared.map(|ctx| alias_identity::enter(ctx.table()));
            match jq::with_stderr_muted(|| eval_with_cursor_using::<YqSemantics, _>(&asked, cursor))
            {
                GenericResult::Owned(path) => Some(vec![path]),
                GenericResult::ManyOwned(paths) => Some(paths),
                GenericResult::None => Some(Vec::new()),
                _ => None,
            }
        };
        // `[]?` second, and only where the condition does not ask where the node sits: behind `[]?`
        // a node does not know its key.
        let asks_where = jq::walk::contains_builtin(path, |builtin| {
            matches!(
                builtin,
                Builtin::Key
                    | Builtin::IsKey
                    | Builtin::Path(_)
                    | Builtin::PathNoArg
                    | Builtin::Parent
                    | Builtin::ParentN(_)
            )
        });
        let paths = ask(path.clone()).or_else(|| {
            (!asks_where)
                .then(|| ask(iterating_quietly(path)))
                .flatten()
        })?;
        let mut named = paths
            .iter()
            .map(|path| {
                let steps = if computed {
                    computed_del_steps(path, current?)?
                } else {
                    meta_path_from_value(path, current.unwrap_or(doc))?
                };
                if !is_del && steps.is_empty() {
                    Some(Expr::Identity)
                } else {
                    nav_expr_of(&steps)
                }
            })
            .collect::<Option<Vec<_>>>()?;
        if computed && named.is_empty() {
            return None;
        }
        out[at].1 = if named.is_empty() {
            Expr::Identity
        } else {
            let target = if named.len() == 1 {
                named.remove(0)
            } else {
                Expr::Comma(named)
            };
            match kind {
                DataStage::Del(_) => Expr::Builtin(Builtin::Del(Box::new(target))),
                DataStage::Update(_, filter) => Expr::Update {
                    path: Box::new(target),
                    filter: Box::new(filter.clone()),
                },
                DataStage::Assign(_, value) => Expr::Assign {
                    path: Box::new(target),
                    value: Box::new(value.clone()),
                },
            }
        };
        // Nor one behind a write that an alias leads elsewhere: its condition may read what changed.
        if has_aliases && !is_del && !clear_of_aliases(&out[..=at]) {
            return None;
        }
    }
    Some(bound_pipe(&out, None))
}

/// Whether `key` is an integer literal, or a comma of them (`.a[0, -1]`).
fn names_literal_indexes(key: &Expr) -> bool {
    match strip_parens(key) {
        Expr::Comma(keys) => keys.iter().all(names_literal_indexes),
        other => matches!(
            static_comma_key_step(other),
            Some(PathStep::Index(_) | PathStep::Spelled(..))
        ),
    }
}

/// Resolve a dynamic single-index `del(.[EXPR])` at the head of a slice/sequence write tail
/// against `seq_val` (e.g. `.a[0:] | del(.[length - 4])`, #8484).
///
/// Returns a copy of `write_tail` with that `del` rewritten to `del(.[idx])` for target and
/// reconciliation analysis only; authoritative evaluation still runs the original expression.
fn resolve_leading_del_index(write_tail: &Expr, seq_val: &OwnedValue) -> Option<Expr> {
    fn resolve_single_del(stage: &Expr, seq_val: &OwnedValue) -> Option<Expr> {
        let Expr::Builtin(Builtin::Del(arg)) = strip_parens(stage) else {
            return None;
        };
        let Expr::IndexExpr { target, key } = strip_parens(arg) else {
            return None;
        };
        if !matches!(strip_parens(target), Expr::Identity)
            || static_comma_key_step(key).is_some()
            || holds_write(key)
            || condition_has_effect(key)
            || calls_a_def(key)
        {
            return None;
        }
        let vals = evaluate_input_quiet(seq_val, key)?;
        let [idx_val] = vals.as_slice() else {
            return None;
        };
        let idx = match idx_val {
            OwnedValue::Int(i) | OwnedValue::NumberLiteral(NumberRepr::Int(i), _) => *i,
            _ => return None,
        };
        Some(Expr::Builtin(Builtin::Del(Box::new(Expr::index(idx)))))
    }

    match strip_parens(write_tail) {
        Expr::Pipe(stages) if !stages.is_empty() => {
            let first = resolve_single_del(&stages[0], seq_val)?;
            let mut out = Vec::with_capacity(stages.len());
            out.push(first);
            out.extend_from_slice(&stages[1..]);
            Some(Expr::Pipe(out.into()))
        }
        other => resolve_single_del(other, seq_val),
    }
}

/// Whether `expr` contains a `del(...)`, `delpaths(...)`, or self-deleting `with`/`|=` whose
/// target is not a static path (#8484), so root-level element deletions may not be accounted for
/// in `write_targets`.
fn has_non_static_del(expr: &Expr) -> bool {
    fn static_del_arg(arg: &Expr) -> bool {
        match strip_parens(arg) {
            Expr::Comma(items) => items.iter().all(static_del_arg),
            other => {
                let mut steps = Vec::new();
                static_path_steps(other, &mut steps) && !steps.is_empty()
            }
        }
    }
    fn has_raw_non_static_del(expr: &Expr) -> bool {
        jq::walk::any_subexpr(expr, &mut |e| match e {
            Expr::Builtin(Builtin::DelPaths(_)) => true,
            Expr::Builtin(Builtin::Del(arg)) => !static_del_arg(arg),
            _ => false,
        })
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    stages.into_iter().any(|stage| match strip_parens(stage) {
        // `with(PATH; del(.))` / `PATH |= del(.)` deletes `PATH` directly (same as `del(PATH)`).
        Expr::Update { path, filter } if is_self_deleting_update_filter(filter) => {
            !static_del_arg(path)
        }
        other => has_raw_non_static_del(other),
    })
}

/// Structural shape of a sequence write tail for presentation reconciliation (#8484).
#[derive(Clone, Copy, PartialEq, Eq)]
enum SeqTailShape {
    /// Only identity/pass-throughs and `del`/`delpaths` stages: every result element is an
    /// unmodified survivor from the input sequence in original document order.
    PureDel,
    /// Only identity/pass-throughs, a single `del` stage, and trailing appends (`. += X`,
    /// `. |= . + X`, `. = . + X`) with every append occurring after the `del`.
    SingleDelThenAppend,
    /// Any other write tail (element writes, root replacements, prepends, reorders, or multiple
    /// interleaved deletes and appends).
    Other,
}

/// Whether `rhs` is a trailing sequence append `. + X` (#8484).
fn is_trailing_seq_append_rhs(rhs: &Expr) -> bool {
    matches!(
        strip_parens(rhs),
        Expr::Arithmetic {
            op: ArithOp::Add,
            left,
            ..
        } if matches!(strip_parens(left), Expr::Identity)
    )
}

/// Whether a single flattened pipe stage is a root-level pass-through (`. |= .`, `. = .`) or
/// trailing append (`. += X`, `. |= . + X`, `. = . + X`) (#8484).
fn is_root_passthrough_or_append_stage(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Update { path, filter: rhs } | Expr::Assign { path, value: rhs }
            if matches!(strip_parens(path), Expr::Identity) =>
        {
            matches!(strip_parens(rhs), Expr::Identity) || is_trailing_seq_append_rhs(rhs)
        }
        Expr::CompoundAssign {
            path,
            op: AssignOp::Add,
            ..
        } if matches!(strip_parens(path), Expr::Identity) => true,
        _ => false,
    }
}

/// Classify `expr`'s flattened pipe stages for sequence reconciliation (#8484), returning both the
/// [`SeqTailShape`] and the count of top-level `del`/`delpaths` stages.
fn classify_seq_write_tail(expr: &Expr) -> (SeqTailShape, usize) {
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let mut del_stages = 0usize;
    let mut seen_append = false;
    let mut del_after_append = false;
    let mut all_del_or_append = true;

    for stage in stages {
        let stage = strip_parens(stage);
        let is_del_stage = matches!(stage, Expr::Builtin(Builtin::Del(_) | Builtin::DelPaths(_)))
            || matches!(
                stage,
                Expr::Update { path, filter }
                    if !matches!(strip_parens(path), Expr::Identity)
                        && is_self_deleting_update_filter(filter)
            );
        if is_del_stage {
            del_stages += 1;
            if seen_append {
                del_after_append = true;
            }
            continue;
        }
        match stage {
            Expr::Identity
            | Expr::Builtin(Builtin::Select(_) | Builtin::Debug | Builtin::DebugMsg(_)) => {}
            Expr::Update { path, filter: rhs } | Expr::Assign { path, value: rhs }
                if matches!(strip_parens(path), Expr::Identity) =>
            {
                if is_trailing_seq_append_rhs(rhs) {
                    seen_append = true;
                } else if !matches!(strip_parens(rhs), Expr::Identity) {
                    all_del_or_append = false;
                }
            }
            Expr::CompoundAssign {
                path,
                op: AssignOp::Add,
                ..
            } if matches!(strip_parens(path), Expr::Identity) => {
                seen_append = true;
            }
            _ => {
                all_del_or_append = false;
            }
        }
    }

    let shape = if all_del_or_append && !seen_append {
        SeqTailShape::PureDel
    } else if all_del_or_append && del_stages == 1 && !del_after_append {
        SeqTailShape::SingleDelThenAppend
    } else {
        SeqTailShape::Other
    };
    (shape, del_stages)
}

/// Whether `expr` contains a root-level write (`. = ...`, `. |= ...`, `. op= ...`) that is neither
/// a closed literal nor a provably order-preserving pass-through/trailing append (#8484).
fn has_non_preserving_root_write(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    stages.iter().any(|stage| match strip_parens(stage) {
        Expr::Assign { path, value: rhs } | Expr::Update { path, filter: rhs }
            if matches!(strip_parens(path), Expr::Identity) =>
        {
            !is_closed_literal(rhs) && !is_root_passthrough_or_append_stage(stage)
        }
        Expr::CompoundAssign { path, .. } | Expr::AlternativeAssign { path, .. }
            if matches!(strip_parens(path), Expr::Identity) =>
        {
            !is_root_passthrough_or_append_stage(stage)
        }
        _ => false,
    })
}

/// Match `r_items` against `pool` by jq value equality with multiplicity checks (#8484).
///
/// Unique matches (`pool_count == 1 && result_count == 1`) always match; equal multiplicities
/// (`pool_count == result_count >= 2`) match in order only when `allow_equal_multi_in_order` holds.
/// Unequal multiplicities, non-order-preserving duplicates, and `NaN` map every occurrence to
/// `None` so presentation is dropped rather than moved onto the wrong element.
fn align_by_value_multiplicity_checked(
    pool: &[OwnedValue],
    r_items: &[OwnedValue],
    allow_equal_multi_in_order: bool,
) -> Vec<Option<usize>> {
    let mut pool_buckets: HashMap<u64, Vec<Vec<usize>>> = HashMap::new();
    for (i, v) in pool.iter().enumerate() {
        let groups = pool_buckets.entry(owned_value_align_hash(v)).or_default();
        if let Some(group) = groups.iter_mut().find(|g| pool[g[0]] == *v) {
            group.push(i);
        } else {
            groups.push(vec![i]);
        }
    }
    let mut result_buckets: HashMap<u64, Vec<Vec<usize>>> = HashMap::new();
    for (i, v) in r_items.iter().enumerate() {
        let groups = result_buckets.entry(owned_value_align_hash(v)).or_default();
        if let Some(group) = groups.iter_mut().find(|g| r_items[g[0]] == *v) {
            group.push(i);
        } else {
            groups.push(vec![i]);
        }
    }

    let mut out = vec![None; r_items.len()];
    for (h, r_groups) in result_buckets {
        let Some(p_groups) = pool_buckets.get(&h) else {
            continue;
        };
        for r_group in r_groups {
            let sample = &r_items[r_group[0]];
            // `NaN` (or any container holding `NaN`) never satisfies `==`, so `find` returns `None`.
            let Some(p_group) = p_groups.iter().find(|g| pool[g[0]] == *sample) else {
                continue;
            };
            let pool_count = p_group.len();
            let result_count = r_group.len();
            let may_match = (pool_count == 1 && result_count == 1)
                || (pool_count >= 2 && pool_count == result_count && allow_equal_multi_in_order);
            if may_match {
                for (r_idx, &p_idx) in r_group.into_iter().zip(p_group) {
                    out[r_idx] = Some(p_idx);
                }
            }
        }
    }
    out
}

/// Reconcile a slice/sequence write `(seq_val, seq_tree) -> result` without falling back to blind
/// positional lockstep when deletions, prepends, reorders, or length changes are unaccounted for
/// (#8484).
///
/// Ordinary in-place writes and exact single-stage static `del` remaps delegate to
/// [`reconcile_presentation`]. Static single-stage `del` followed by trailing appends preserves the
/// exact surviving prefix. Pure-delete tails align survivors via
/// [`align_by_value_multiplicity_checked`]. Any other unaccounted deletion, length change, or
/// non-preserving root write drops element presentation rather than risking misattribution.
fn reconcile_seq_write_tree(
    seq_val: &OwnedValue,
    seq_tree: &CommentTree,
    result: &OwnedValue,
    write_tail: &Expr,
    write_targets: &[WriteTarget],
) -> CommentTree {
    let (OwnedValue::Array(p_items), OwnedValue::Array(r_items)) = (seq_val, result) else {
        return reconcile_presentation(seq_val, seq_tree, result, write_targets);
    };
    let non_static_del = has_non_static_del(write_tail);
    let (tail_shape, del_stages) = classify_seq_write_tail(write_tail);
    let non_preserving_root = has_non_preserving_root_write(write_tail);
    let mut removed: Vec<usize> = write_targets
        .iter()
        .filter_map(|t| match (t.path.as_slice(), t.kind) {
            ([PathStep::Index(n)], WriteKind::Del) => resolve_index(*n, p_items.len()),
            _ => None,
        })
        .collect();
    let drop_all = || {
        CommentTree::array(
            seq_tree.meta().clone(),
            vec![CommentTree::empty(); r_items.len()],
        )
    };
    let align_from = |pool_vals: &[OwnedValue], idx_map: Option<&[usize]>| {
        let aligned = align_by_value_multiplicity_checked(pool_vals, r_items, true);
        let items = aligned
            .into_iter()
            .map(|src| {
                src.map_or_else(CommentTree::empty, |idx| {
                    let p_idx = idx_map.map_or(idx, |m| m[idx]);
                    seq_tree.at_index(p_idx).clone()
                })
            })
            .collect();
        CommentTree::array(seq_tree.meta().clone(), items)
    };

    if !removed.is_empty() {
        removed = effective_removals(&removed);
        let survivors: Vec<usize> = (0..p_items.len())
            .filter(|i| removed.binary_search(i).is_err())
            .collect();
        if del_stages == 1
            && survivors.len() == r_items.len()
            && !non_static_del
            && !non_preserving_root
        {
            return reconcile_presentation(seq_val, seq_tree, result, write_targets);
        }
        // Static single `del` followed only by trailing appends: the surviving prefix is exact.
        if tail_shape == SeqTailShape::SingleDelThenAppend
            && !non_static_del
            && r_items.len() >= survivors.len()
            && survivors
                .iter()
                .enumerate()
                .all(|(i, &p_idx)| r_items[i] == p_items[p_idx])
        {
            let mut items = vec![CommentTree::empty(); r_items.len()];
            for (slot, &p_idx) in items.iter_mut().zip(&survivors) {
                *slot = seq_tree.at_index(p_idx).clone();
            }
            return CommentTree::array(seq_tree.meta().clone(), items);
        }
        // Pure deletions only (e.g. `del(.[0], .[length - 2])`): every surviving element is an
        // unmodified pristine item in document order, so multiplicity-checked matching is sound.
        if tail_shape == SeqTailShape::PureDel {
            if del_stages == 1 {
                let surv_vals: Vec<OwnedValue> =
                    survivors.iter().map(|&i| p_items[i].clone()).collect();
                return align_from(&surv_vals, Some(&survivors));
            }
            return align_from(p_items, None);
        }
        return drop_all();
    }

    if non_static_del || non_preserving_root || r_items.len() < p_items.len() {
        if tail_shape == SeqTailShape::PureDel {
            return align_from(p_items, None);
        }
        return drop_all();
    }

    reconcile_presentation(seq_val, seq_tree, result, write_targets)
}

/// Evaluate a leading slice or collected sequence piped into a presentation-preserving write
/// (#8484), returning `Ok(None)` to fall back to the standard route when `expr` does not match or
/// its prefix does not produce a cursor-backed sequence.
pub(super) fn evaluate_leading_seq_then_write<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
    places_held_comments: bool,
) -> Result<Option<Vec<ResultWithComments>>> {
    let Some(split) = split_leading_seq_then_write(expr) else {
        return Ok(None);
    };
    // Root `. += [.[0]]` (and other non-literal root compound writes on a built sequence) replay
    // copied element presentation through `reshape_presentation` (#9171).
    if split.binds.is_empty()
        && split.nav_tail.is_none()
        && places_held_comments
        && matches!(
            strip_parens(&split.write_tail),
            Expr::CompoundAssign { path, value, .. }
                if matches!(strip_parens(path), Expr::Identity) && !is_closed_literal(value)
        )
        && reshape_presentation::needed(expr)
    {
        return Ok(None);
    }
    let (prefix, write_tail, nav_tail) = if split.binds.is_empty() {
        (split.prefix, split.write_tail, split.nav_tail)
    } else {
        let Some(bound) = eval_pure_as_binds(&split.binds, cursor) else {
            return Ok(None);
        };
        let sub = |e: &Expr| jq::substitute_vars_yq(e, bound.iter().map(|(k, v)| (*k, v)));
        (
            sub(&split.prefix),
            sub(&split.write_tail),
            split.nav_tail.as_ref().map(sub),
        )
    };
    let Some((seq_val, seq_tree)) = eval_prefix_as_seq_with_tree(&prefix, cursor) else {
        return Ok(None);
    };

    let has_aliases = cursor.index().has_aliases();
    let keep_merge_tree =
        !succinctly::yaml::merge_anchor_to_spec() && succinctly::yaml::may_hold_merge_keys(cursor);
    let seq_has_aliases = holds_alias_mark(&seq_tree);
    let resolved_meta_writes =
        if flags.need_comments || writes_tag(&write_tail) || writes_explode(&write_tail) {
            match resolve_meta_assign_writes(
                &write_tail,
                &seq_val,
                || {
                    has_aliases
                        || cursor.index().has_explicit_tags()
                        || succinctly::yaml::may_hold_merge_keys(cursor)
                },
                Some(&seq_tree),
                sink,
            ) {
                Some(writes) => writes,
                None => return Ok(Some(Vec::new())),
            }
        } else {
            Vec::new()
        };

    // Authoritative evaluation of the original expression (without any trailing static nav, which
    // is applied to both value and reconciled tree below) so number spellings, non-finite floats,
    // `select(false)` filtering, errors, and self-delete logs match the generic evaluator exactly.
    let eval_expr_owned = nav_tail
        .as_ref()
        .map(|_| Expr::Pipe(vec![prefix.clone(), write_tail.clone()].into()));
    let eval_expr = eval_expr_owned.as_ref().unwrap_or(expr);
    let self_del_guard = jq::yq_self_delete_log::enter();
    let raw_result = eval_with_cursor_using::<YqSemantics, _>(eval_expr, cursor);
    let self_del_batches = jq::yq_self_delete_log::take();
    drop(self_del_guard);
    let values = match raw_result {
        GenericResult::Owned(v) => vec![v],
        GenericResult::ManyOwned(vs) => vs,
        GenericResult::None => return Ok(Some(Vec::new())),
        GenericResult::Error(e) | GenericResult::Partial(_, jq::Control::Error(e)) => {
            sink.report(DiagStyle::Yq, &e, &no_location());
            return Ok(Some(Vec::new()));
        }
        _ => return Ok(None),
    };

    let resolved_del_tail = resolve_leading_del_index(&write_tail, &seq_val);
    let analysis_tail = resolved_del_tail.as_ref().unwrap_or(&write_tail);
    let write_targets =
        collect_write_targets_with_aliases_and_int_keys(analysis_tail, Some(&seq_val), &[], &[])
            .or_else(|| {
                let placeholder = jq::yq_unread_rhs_write(analysis_tail, &seq_val)?;
                collect_write_targets_with_aliases_and_int_keys(
                    &placeholder,
                    Some(&seq_val),
                    &[],
                    &[],
                )
            })
            .unwrap_or_default();
    let resolved_chain = if flags.need_comments {
        resolve_computed_assign_value(
            analysis_tail,
            &seq_val,
            &seq_tree,
            &[],
            &[],
            seq_has_aliases || succinctly::yaml::may_hold_merge_keys(cursor),
        )
    } else {
        None
    };
    let pass_expr = resolved_chain.as_ref().map_or(analysis_tail, |r| &r.expr);
    let drop_expr = resolved_chain
        .as_ref()
        .map_or(analysis_tail, ResolvedAssignChain::drop_expr);
    let pristine_var_copies = resolved_chain
        .as_ref()
        .map_or(&[][..], |r| r.pristine_copies.as_slice());
    let chained_stages = (!seq_has_aliases)
        .then(|| chained_write_stages(pass_expr, &write_targets))
        .flatten();
    let lone_write = is_lone_write(analysis_tail);
    let has_unconditional_self_del = has_unconditional_self_deleting_update(analysis_tail);
    let unwrap_bare_scalars = !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
    let check_anchors = flags.need_comments && (has_aliases || writes_alias(&write_tail));
    let finalize_doc = |value: &mut OwnedValue, comments: &mut CommentTree| {
        if flags.need_comments && places_held_comments {
            defer_held_line_comments(value, comments, flags.strip_style);
        }
        if flags.strip_style {
            *comments = strip_presentation_style(value, comments);
        }
        if check_anchors {
            if places_held_comments {
                enforce_anchor_soundness_printed(value, comments, flags.sort_keys, None);
            } else {
                enforce_anchor_soundness_from(value, comments, flags.sort_keys, None);
            }
        }
    };

    let mut docs = Vec::with_capacity(values.len());
    for mut value in values {
        let mut staged = false;
        let mut comments = chained_stages
            .as_deref()
            .and_then(|stages| {
                reconcile_presentation_by_stage(&seq_val, &seq_tree, &value, stages, &[])
            })
            .map_or_else(
                || {
                    if !self_del_batches.is_empty()
                        && (write_targets.is_empty() || !has_unconditional_self_del)
                    {
                        if let Some((adj_val, adj_tree)) =
                            apply_self_delete_batches(&seq_val, &seq_tree, &self_del_batches)
                        {
                            return reconcile_presentation(
                                &adj_val,
                                &adj_tree,
                                &value,
                                &write_targets,
                            );
                        }
                    }
                    reconcile_seq_write_tree(
                        &seq_val,
                        &seq_tree,
                        &value,
                        analysis_tail,
                        &write_targets,
                    )
                },
                |tree| {
                    staged = true;
                    tree
                },
            );
        if lone_write {
            mark_string_keys(&seq_val, &value, &mut comments, &write_targets, || {
                has_aliases || succinctly::yaml::may_hold_merge_keys(cursor)
            });
        }
        if !write_targets.is_empty() {
            comments = with_deleted_trailing_empty_foot(&seq_val, &seq_tree, &value, comments);
        }
        if !staged {
            propagate_assign_copied_presentation(
                pass_expr,
                &value,
                &seq_val,
                &seq_tree,
                &mut comments,
            );
        }
        // After a stage-by-stage reconcile too: it checks each slot against the value (#8793).
        let appended = propagate_appended_copy_presentation(
            pass_expr,
            &value,
            &seq_val,
            &seq_tree,
            &mut comments,
        );
        if !pristine_var_copies.is_empty() {
            apply_pristine_var_copies(
                pristine_var_copies,
                &value,
                &seq_val,
                &seq_tree,
                &mut comments,
            );
        }
        if seq_has_aliases {
            propagate_assign_alias_marks(
                pass_expr,
                &value,
                Some((&seq_val, &seq_tree)),
                &[],
                &mut comments,
            );
        }
        let unfollowed = has_unfollowed_write(analysis_tail);
        if !staged || unfollowed {
            if !appended || unfollowed {
                drop_replaced_tagged_text(analysis_tail, drop_expr, Some(&seq_val), &mut comments);
            }
            propagate_assign_spellings(
                analysis_tail,
                pass_expr,
                &value,
                &seq_val,
                &seq_tree,
                &mut comments,
            );
        }
        if !pristine_var_copies.is_empty() {
            apply_pristine_var_copy_spellings(
                pristine_var_copies,
                &value,
                &seq_val,
                &seq_tree,
                &mut comments,
            );
        }
        apply_tostring_styles(&value, Some(&seq_val), &mut comments);
        if has_aliases && sort_alias_keys::expr_sorts_keys(&write_tail) {
            let mut pair = [(value, comments)];
            sort_alias_keys::sort_alias_keys(&write_tail, Some(&seq_val), &[], &mut pair, None);
            [(value, comments)] = pair;
        }
        if !resolved_meta_writes.is_empty() {
            if let Err(refusal) = apply_meta_assign_writes(
                &resolved_meta_writes,
                &mut value,
                &mut comments,
                keep_merge_tree,
                places_held_comments,
                flags.strip_style,
                TagReader::Keeps,
            ) {
                sink.report(DiagStyle::Yq, &refusal, &no_location());
                return Ok(Some(Vec::new()));
            }
        }
        if nav_tail.is_none() {
            if unwrap_bare_scalars {
                unwrap_bare_scalar_tree(&value, &mut comments, true);
            }
            finalize_doc(&mut value, &mut comments);
        }
        docs.push((value, comments));
    }

    let Some(nav) = nav_tail else {
        return Ok(Some(docs));
    };

    let mut out = Vec::with_capacity(docs.len());
    for (value, tree) in docs {
        let Some(steps) = static_nav_steps_in(&nav, Some(&value)) else {
            for nv in evaluate_input(&value, &nav, sink)? {
                out.push((nv, CommentTree::empty()));
            }
            continue;
        };
        let path = meta_path_of(&steps);
        let navigated: Vec<ResultWithComments> = match owned_value_at(&value, &path) {
            Some(node) => {
                let sub = steps.iter().fold(&tree, |node, step| match step {
                    TreeStep::Key(k) => node.field(k),
                    TreeStep::Index(i) => node.at_index(*i),
                });
                vec![(node.clone(), sub.clone())]
            }
            None => evaluate_input(&value, &nav, sink)?
                .into_iter()
                .map(|nv| (nv, CommentTree::empty()))
                .collect(),
        };
        for (mut nv, mut sub) in navigated {
            if matches!(steps.last(), Some(TreeStep::Key(_))) {
                *sub.meta_mut() = sub.meta().with_head_foot(Vec::new(), Vec::new());
            }
            if unwrap_bare_scalars {
                unwrap_bare_scalar_tree(&nv, &mut sub, false);
            }
            finalize_doc(&mut nv, &mut sub);
            out.push((nv, sub));
        }
    }
    Ok(Some(out))
}

/// Leading slice or collected sequence split off from a read-only reshape pipeline (#8485).
///
/// Covers `reverse`, `sort`, `sort_by(...)`, chained slices, optional `.[]` iteration, and
/// optional trailing navigation (`[0]`, `[-1]`, `.p`, `[$i]`), optionally wrapped in outer pure
/// `EXPR as $var` bindings.
pub(super) struct LeadingSeqReshapeSplit<'e> {
    pub(super) binds: Vec<(&'e str, &'e Expr)>,
    pub(super) prefix: Expr,
    pub(super) reshape_stages: Vec<Expr>,
    pub(super) iterate_tail: bool,
    pub(super) nav_tail: Vec<Expr>,
}

/// Whether `expr` is a pure subexpression safe to replay on materialized sequence elements
/// (#8485): no writes, side effects, `def` calls, or node-context reads.
fn is_pure_reshape_subexpr(expr: &Expr) -> bool {
    !holds_write(expr)
        && !condition_has_effect(expr)
        && !calls_a_def(expr)
        && !reads_node_context(expr)
}

/// Cheap O(1) check whether a single stage can end a sequence presentation prefix (#8485), used
/// to avoid cloning prefix ASTs on ordinary navigation pipelines.
fn may_end_seq_presentation_prefix(stage: &Expr) -> bool {
    let s = match strip_parens(stage) {
        Expr::Optional(inner) => strip_parens(inner),
        other => other,
    };
    matches!(
        s,
        Expr::Slice { .. }
            | Expr::SliceExpr { .. }
            | Expr::Array(_)
            | Expr::Arithmetic {
                op: ArithOp::Add,
                ..
            }
    )
}

/// Classify a pipe stage after a leading slice or collected sequence for `#8485`.
///
/// Returns `Some(true)` for a real sequence-reshaping stage (`reverse`, `sort`, `sort_by`, slice),
/// `Some(false)` for a pure pass-through (`Identity`, `select(...)`), or `None` otherwise.
fn classify_seq_reshape_stage(stage: &Expr) -> Option<bool> {
    let s = match strip_parens(stage) {
        Expr::Optional(inner) => strip_parens(inner),
        other => other,
    };
    match s {
        Expr::Builtin(Builtin::Reverse | Builtin::Sort) | Expr::Slice { .. } => Some(true),
        Expr::Builtin(Builtin::SortBy(f)) => is_pure_reshape_subexpr(f).then_some(true),
        Expr::SliceExpr { target, start, end }
            if matches!(strip_parens(target), Expr::Identity)
                && start.as_deref().is_none_or(is_pure_reshape_subexpr)
                && end.as_deref().is_none_or(is_pure_reshape_subexpr) =>
        {
            Some(true)
        }
        Expr::Identity => Some(false),
        Expr::Builtin(Builtin::Select(cond)) => is_pure_reshape_subexpr(cond).then_some(false),
        _ => None,
    }
}

/// Whether `stage` is a pure trailing navigation or in-place sequence reorder step after a
/// sequence reshape (#8485, #8488): field, positive or negative index, pure bracket index,
/// `Identity`, pure `select(...)`, `reverse`, `sort`, or pure `sort_by(...)`.
fn is_seq_reshape_nav_stage(stage: &Expr) -> bool {
    let s = match strip_parens(stage) {
        Expr::Optional(inner) => strip_parens(inner),
        other => other,
    };
    match s {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Builtin(Builtin::Reverse | Builtin::Sort) => true,
        Expr::Builtin(Builtin::SortBy(f)) => is_pure_reshape_subexpr(f),
        Expr::IndexExpr { target, key } => {
            matches!(strip_parens(target), Expr::Identity) && is_pure_reshape_subexpr(key)
        }
        Expr::Builtin(Builtin::Select(cond)) => is_pure_reshape_subexpr(cond),
        _ => false,
    }
}

/// Split `expr` into a leading slice or collected sequence followed by one or more sequence
/// reshapes (`reverse`, `sort`, `sort_by`, chained slice) and optional `.[]`/navigation tail
/// (#8485).
pub(super) fn split_leading_seq_then_reshape(expr: &Expr) -> Option<LeadingSeqReshapeSplit<'_>> {
    if holds_write(expr) {
        return None;
    }
    let (binds, inner) = peel_leading_pure_as_binds(expr);
    let mut stages = Vec::new();
    flatten_plain_pipe(inner, &mut stages);
    if stages.len() < 2 {
        return None;
    }
    // Fast exit on ordinary navigation/builtin pipes with zero `Expr` clones.
    if !stages[..stages.len() - 1]
        .iter()
        .copied()
        .any(may_end_seq_presentation_prefix)
    {
        return None;
    }
    for split in 1..stages.len() {
        if !may_end_seq_presentation_prefix(stages[split - 1]) {
            continue;
        }
        let rest = &stages[split..];
        let mut idx = 0;
        let mut has_real_reshape = false;
        while idx < rest.len() {
            match classify_seq_reshape_stage(rest[idx]) {
                Some(is_real) => {
                    has_real_reshape |= is_real;
                    idx += 1;
                }
                None => break,
            }
        }
        let mut iterate_tail = false;
        if idx < rest.len() {
            let next = match strip_parens(rest[idx]) {
                Expr::Optional(inner) => strip_parens(inner),
                other => other,
            };
            if matches!(next, Expr::Iterate) {
                iterate_tail = true;
                idx += 1;
            }
        }
        let nav_slice = &rest[idx..];
        if !nav_slice.iter().copied().all(is_seq_reshape_nav_stage) {
            continue;
        }
        let nav_has_reshape = nav_slice
            .iter()
            .copied()
            .any(|s| classify_seq_reshape_stage(s) == Some(true));
        let is_array_sum_nav = !nav_slice.is_empty()
            && split == 1
            && matches!(
                strip_parens(stages[0]),
                Expr::Arithmetic {
                    op: ArithOp::Add,
                    ..
                }
            );
        if !has_real_reshape && !nav_has_reshape && !is_array_sum_nav {
            continue;
        }
        let prefix_stages = &stages[..split];
        let prefix = pipe_of(prefix_stages);
        // #5450: leave `[NAV | .[] | key] | ...` to `reshape_presentation`, which keeps key
        // head/foot comments that `sequence_of_nodes` drops from key cursors.
        if !is_seq_presentation_prefix(prefix_stages, &prefix)
            || reshape_presentation::is_key_listing_stage(stages[split - 1])
        {
            continue;
        }
        let reshape_end = idx - usize::from(iterate_tail);
        return Some(LeadingSeqReshapeSplit {
            binds,
            prefix,
            reshape_stages: rest[..reshape_end].iter().copied().cloned().collect(),
            iterate_tail,
            nav_tail: nav_slice.iter().copied().cloned().collect(),
        });
    }
    None
}

/// Outcome of replaying one sequence-reshaping or trailing-navigation stage (#8485).
enum SeqReshapeStep {
    /// Stage produced a single value with its preserved comment tree.
    Next(ResultWithComments),
    /// A `select` stage filtered the value out (zero outputs).
    FilteredOut,
    /// Stage cannot be replayed safely; fall back to plain authoritative output.
    Decline,
}

/// Replay one sequence-reshaping stage (`reverse`, `sort`, `sort_by`, slice, `Identity`, or pure
/// `select`) on `(val, tree)` by exact element index (#8485).
fn replay_seq_reshape_stage(stage: &Expr, val: OwnedValue, tree: CommentTree) -> SeqReshapeStep {
    let s = match strip_parens(stage) {
        Expr::Optional(inner) => strip_parens(inner),
        other => other,
    };
    match s {
        Expr::Identity => SeqReshapeStep::Next((val, tree)),
        Expr::Builtin(Builtin::Select(cond)) => {
            let Some(cond_vals) = evaluate_input_quiet(&val, cond) else {
                return SeqReshapeStep::Decline;
            };
            let [cond_val] = cond_vals.as_slice() else {
                return SeqReshapeStep::Decline;
            };
            if !cond_val.is_truthy() {
                SeqReshapeStep::FilteredOut
            } else {
                SeqReshapeStep::Next((val, tree))
            }
        }
        Expr::Builtin(Builtin::Reverse) => {
            let OwnedValue::Array(items) = val else {
                return SeqReshapeStep::Decline;
            };
            let mut vals: Vec<OwnedValue> = items.into_vec();
            let mut trees: Vec<CommentTree> =
                (0..vals.len()).map(|i| tree.at_index(i).clone()).collect();
            vals.reverse();
            trees.reverse();
            SeqReshapeStep::Next((
                OwnedValue::array_from(vals),
                CommentTree::array(NodeMeta::empty(), trees),
            ))
        }
        Expr::Builtin(Builtin::Sort | Builtin::SortBy(_)) => {
            let OwnedValue::Array(items) = val else {
                return SeqReshapeStep::Decline;
            };
            let key_expr = match s {
                Expr::Builtin(Builtin::SortBy(f)) => Some(f.as_ref()),
                _ => None,
            };
            let Some(perm) = jq::yq_sort_permutation(&items, key_expr) else {
                return SeqReshapeStep::Decline;
            };
            let vals: Vec<OwnedValue> = perm.iter().map(|&i| items[i].clone()).collect();
            let trees: Vec<CommentTree> = perm.iter().map(|&i| tree.at_index(i).clone()).collect();
            SeqReshapeStep::Next((
                OwnedValue::array_from(vals),
                CommentTree::array(NodeMeta::empty(), trees),
            ))
        }
        Expr::Slice { start, end, .. } => {
            let OwnedValue::Array(items) = val else {
                return SeqReshapeStep::Decline;
            };
            let range = jq::literal_slice_range(*start, *end, items.len());
            let vals: Vec<OwnedValue> = items[range.clone()].to_vec();
            let trees: Vec<CommentTree> = range.map(|i| tree.at_index(i).clone()).collect();
            SeqReshapeStep::Next((
                OwnedValue::array_from(vals),
                CommentTree::array(NodeMeta::empty(), trees),
            ))
        }
        Expr::SliceExpr { start, end, .. } => {
            let Some(range) =
                jq::yq_resolve_slice_expr_range(&val, start.as_deref(), end.as_deref())
            else {
                return SeqReshapeStep::Decline;
            };
            let OwnedValue::Array(items) = val else {
                return SeqReshapeStep::Decline;
            };
            let vals: Vec<OwnedValue> = items[range.clone()].to_vec();
            let trees: Vec<CommentTree> = range.map(|i| tree.at_index(i).clone()).collect();
            SeqReshapeStep::Next((
                OwnedValue::array_from(vals),
                CommentTree::array(NodeMeta::empty(), trees),
            ))
        }
        _ => SeqReshapeStep::Decline,
    }
}

/// Apply one pure trailing navigation stage (`Field`, `Index`, pure `IndexExpr`, `Identity`, or
/// pure `select`) to `(val, tree)` (#8485).
fn step_seq_reshape_nav(stage: &Expr, val: OwnedValue, tree: CommentTree) -> SeqReshapeStep {
    fn step_field(name: &str, val: OwnedValue, tree: CommentTree) -> SeqReshapeStep {
        match val {
            OwnedValue::Object(map) => match map.get(name) {
                Some(child) => {
                    let mut child_tree = tree.field(name).clone();
                    // A mapping value's standalone comments print with its key, not when read on
                    // its own.
                    *child_tree.meta_mut() =
                        child_tree.meta().with_head_foot(Vec::new(), Vec::new());
                    SeqReshapeStep::Next((child.clone(), child_tree))
                }
                None => SeqReshapeStep::Next((OwnedValue::Null, CommentTree::empty())),
            },
            OwnedValue::Null | OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, _) => {
                SeqReshapeStep::Next((OwnedValue::Null, CommentTree::empty()))
            }
            _ => SeqReshapeStep::Decline,
        }
    }

    fn step_index(idx: i64, val: OwnedValue, tree: CommentTree) -> SeqReshapeStep {
        match val {
            OwnedValue::Array(items) => {
                let Ok(len) = i64::try_from(items.len()) else {
                    return SeqReshapeStep::Decline;
                };
                let resolved = if idx < 0 { len + idx } else { idx };
                if resolved < 0 {
                    return SeqReshapeStep::Decline;
                }
                match usize::try_from(resolved).ok().filter(|&i| i < items.len()) {
                    Some(i) => SeqReshapeStep::Next((items[i].clone(), tree.at_index(i).clone())),
                    None => SeqReshapeStep::Next((OwnedValue::Null, CommentTree::empty())),
                }
            }
            OwnedValue::Null | OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, _) => {
                SeqReshapeStep::Next((OwnedValue::Null, CommentTree::empty()))
            }
            _ => SeqReshapeStep::Decline,
        }
    }

    let s = match strip_parens(stage) {
        Expr::Optional(inner) => strip_parens(inner),
        other => other,
    };
    match s {
        Expr::Identity => SeqReshapeStep::Next((val, tree)),
        Expr::Builtin(Builtin::Select(cond)) => {
            let Some(cond_vals) = evaluate_input_quiet(&val, cond) else {
                return SeqReshapeStep::Decline;
            };
            let [cond_val] = cond_vals.as_slice() else {
                return SeqReshapeStep::Decline;
            };
            if !cond_val.is_truthy() {
                SeqReshapeStep::FilteredOut
            } else {
                SeqReshapeStep::Next((val, tree))
            }
        }
        Expr::Field(name) => step_field(name, val, tree),
        Expr::Index { idx, .. } => step_index(*idx, val, tree),
        Expr::IndexExpr { target, key } if matches!(strip_parens(target), Expr::Identity) => {
            if let Some((_, name)) = s.literal_bracket_key() {
                return step_field(name, val, tree);
            }
            if let Some((_, idx, text)) = s.spelled_int_bracket() {
                return if matches!(val, OwnedValue::Object(_)) {
                    step_field(text, val, tree)
                } else {
                    step_index(idx, val, tree)
                };
            }
            let Some(key_vals) = evaluate_input_quiet(&val, key) else {
                return SeqReshapeStep::Decline;
            };
            let [key_val] = key_vals.as_slice() else {
                return SeqReshapeStep::Decline;
            };
            match key_val {
                OwnedValue::String(name) => step_field(name, val, tree),
                OwnedValue::Int(idx) | OwnedValue::NumberLiteral(NumberRepr::Int(idx), _) => {
                    if matches!(val, OwnedValue::Object(_)) {
                        step_field(&idx.to_string(), val, tree)
                    } else {
                        step_index(*idx, val, tree)
                    }
                }
                _ => SeqReshapeStep::Decline,
            }
        }
        Expr::Builtin(Builtin::Reverse) => {
            let OwnedValue::Array(items) = val else {
                return SeqReshapeStep::Decline;
            };
            let mut vals: Vec<OwnedValue> = items.into_vec();
            let mut trees: Vec<CommentTree> =
                (0..vals.len()).map(|i| tree.at_index(i).clone()).collect();
            vals.reverse();
            trees.reverse();
            SeqReshapeStep::Next((
                OwnedValue::array_from(vals),
                CommentTree::array(tree.meta().clone(), trees),
            ))
        }
        Expr::Builtin(Builtin::Sort | Builtin::SortBy(_)) => {
            let OwnedValue::Array(items) = val else {
                return SeqReshapeStep::Decline;
            };
            let key_expr = match s {
                Expr::Builtin(Builtin::SortBy(f)) => Some(f.as_ref()),
                _ => None,
            };
            let Some(perm) = jq::yq_sort_permutation(&items, key_expr) else {
                return SeqReshapeStep::Decline;
            };
            let vals: Vec<OwnedValue> = perm.iter().map(|&i| items[i].clone()).collect();
            let trees: Vec<CommentTree> = perm.iter().map(|&i| tree.at_index(i).clone()).collect();
            SeqReshapeStep::Next((
                OwnedValue::array_from(vals),
                CommentTree::array(tree.meta().clone(), trees),
            ))
        }
        _ => SeqReshapeStep::Decline,
    }
}

/// Evaluate a leading slice or collected sequence piped into `reverse`, `sort`, `sort_by`, or a
/// second slice (optionally followed by `.[]` or navigation) while preserving element comments,
/// tags, quoting, anchors, and flow style (#8485).
///
/// Authoritative evaluation runs first so errors, breaks, halts, and empty results match the
/// generic evaluator verbatim; replayed presentation trees are accepted only after confirming
/// exact value agreement with the authoritative result, and anchor soundness runs on every output.
pub(super) fn evaluate_leading_seq_then_reshape<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
    places_held_comments: bool,
) -> Result<Option<Vec<ResultWithComments>>> {
    let Some(split) = split_leading_seq_then_reshape(expr) else {
        return Ok(None);
    };
    let (prefix, reshape_stages, nav_tail) = if split.binds.is_empty() {
        (split.prefix, split.reshape_stages, split.nav_tail)
    } else {
        let Some(bound) = eval_pure_as_binds(&split.binds, cursor) else {
            return Ok(None);
        };
        let sub = |e: &Expr| jq::substitute_vars_yq(e, bound.iter().map(|(k, v)| (*k, v)));
        (
            sub(&split.prefix),
            split.reshape_stages.iter().map(sub).collect(),
            split.nav_tail.iter().map(sub).collect(),
        )
    };
    let Some((mut cur_val, mut cur_tree)) = eval_prefix_as_seq_with_tree(&prefix, cursor) else {
        return Ok(None);
    };

    let raw_result = eval_with_cursor_using::<YqSemantics, _>(expr, cursor);
    let auth_values = match raw_result {
        GenericResult::Owned(v) => vec![v],
        GenericResult::ManyOwned(vs) => vs,
        GenericResult::OneCursor(c) => {
            let Some(v) = sink.materialize(
                DiagStyle::Yq,
                generic_to_owned_cursor::<YqSemantics, _>(&c),
                &no_location(),
            ) else {
                return Ok(Some(Vec::new()));
            };
            vec![v]
        }
        GenericResult::ManyCursor(cs) => {
            let Some(vs) = sink.materialize(
                DiagStyle::Yq,
                cs.iter()
                    .map(generic_to_owned_cursor::<YqSemantics, _>)
                    .collect::<core::result::Result<Vec<_>, _>>(),
                &no_location(),
            ) else {
                return Ok(Some(Vec::new()));
            };
            vs
        }
        GenericResult::LazySeq(seq) => match seq.materialize_atomic::<YqSemantics>() {
            Ok(v) => vec![v],
            Err(jq::Control::Error(e)) => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                return Ok(Some(Vec::new()));
            }
            Err(jq::Control::Break(label)) => {
                sink.report_break(DiagStyle::Yq, &label, &no_location());
                return Ok(Some(Vec::new()));
            }
            Err(jq::Control::Halt(code)) => {
                sink.request_halt(code);
                return Ok(Some(Vec::new()));
            }
        },
        GenericResult::None => return Ok(Some(Vec::new())),
        GenericResult::Error(e) | GenericResult::Partial(_, jq::Control::Error(e)) => {
            sink.report(DiagStyle::Yq, &e, &no_location());
            return Ok(Some(Vec::new()));
        }
        GenericResult::Break(label) | GenericResult::Partial(_, jq::Control::Break(label)) => {
            sink.report_break(DiagStyle::Yq, &label, &no_location());
            return Ok(Some(Vec::new()));
        }
        GenericResult::Halt(code) => {
            sink.request_halt(code);
            return Ok(Some(Vec::new()));
        }
        GenericResult::Partial(vs, jq::Control::Halt(code)) => {
            sink.request_halt(code);
            return Ok(Some(
                vs.into_iter().map(|v| (v, CommentTree::empty())).collect(),
            ));
        }
        _ => return Ok(None),
    };

    let plain_fallback = |values: Vec<OwnedValue>| -> Result<Option<Vec<ResultWithComments>>> {
        Ok(Some(
            values
                .into_iter()
                .map(|v| (v, CommentTree::empty()))
                .collect(),
        ))
    };

    for stage in &reshape_stages {
        match replay_seq_reshape_stage(stage, cur_val, cur_tree) {
            SeqReshapeStep::Next((next_val, next_tree)) => {
                cur_val = next_val;
                cur_tree = next_tree;
            }
            SeqReshapeStep::FilteredOut => {
                if auth_values.is_empty() {
                    return Ok(Some(Vec::new()));
                }
                return plain_fallback(auth_values);
            }
            SeqReshapeStep::Decline => return plain_fallback(auth_values),
        }
    }

    let mut docs: Vec<ResultWithComments> = if split.iterate_tail {
        let OwnedValue::Array(items) = cur_val else {
            return plain_fallback(auth_values);
        };
        let trees: Vec<CommentTree> = (0..items.len())
            .map(|i| cur_tree.at_index(i).clone())
            .collect();
        items.into_iter().zip(trees).collect()
    } else {
        vec![(cur_val, cur_tree)]
    };

    for stage in &nav_tail {
        let mut next_docs = Vec::with_capacity(docs.len());
        for (val, tree) in docs {
            match step_seq_reshape_nav(stage, val, tree) {
                SeqReshapeStep::Next(pair) => next_docs.push(pair),
                SeqReshapeStep::FilteredOut => {}
                SeqReshapeStep::Decline => return plain_fallback(auth_values),
            }
        }
        docs = next_docs;
    }

    let agrees = docs.len() == auth_values.len()
        && docs
            .iter()
            .zip(&auth_values)
            .all(|((rv, _), av)| rv == av || rv.identical(av));
    if !agrees {
        return plain_fallback(auth_values);
    }

    let unwrap_bare_scalars = !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
    let check_anchors = flags.need_comments && cursor.index().has_aliases();
    for (value, comments) in &mut docs {
        if unwrap_bare_scalars {
            unwrap_bare_scalar_tree(value, comments, false);
        }
        if flags.need_comments && places_held_comments {
            defer_held_line_comments(value, comments, flags.strip_style);
        }
        if flags.strip_style {
            *comments = strip_presentation_style(value, comments);
        }
        if check_anchors {
            if places_held_comments {
                enforce_anchor_soundness_printed(value, comments, flags.sort_keys, None);
            } else {
                enforce_anchor_soundness_from(value, comments, flags.sort_keys, None);
            }
        }
    }

    Ok(Some(docs))
}
