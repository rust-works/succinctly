//! Splitting a pipeline between its writes and the navigation around them.

use super::*;

/// Whether `expr` writes nothing: reads, constructions and operators over them. An allow-list, so
/// what it does not name (a function call, a builtin that is a write underneath) counts as a write.
/// `..` is not named: it walks into the copy an alias holds where yq's stops at the alias, so with
/// the written value shown there a node it matches would be listed twice.
pub(super) fn only_reads(expr: &Expr) -> bool {
    match expr {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::Literal(_)
        | Expr::Var(_)
        | Expr::Not
        | Expr::Format(_) => true,
        Expr::Optional(inner)
        | Expr::Paren(inner)
        | Expr::Array(inner)
        | Expr::Negate(inner)
        | Expr::FirstExpr(inner)
        | Expr::LastExpr(inner) => only_reads(inner),
        Expr::Pipe(stages) => stages.iter().all(only_reads),
        Expr::Comma(items) => items.iter().all(only_reads),
        Expr::Object(entries) => entries
            .iter()
            .all(|e| matches!(e.key, ObjectKey::Literal(_)) && only_reads(&e.value)),
        Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
            only_reads(left) && only_reads(right)
        }
        Expr::And(left, right) | Expr::Or(left, right) | Expr::Alternative(left, right) => {
            only_reads(left) && only_reads(right)
        }
        Expr::As { expr, body, .. } => only_reads(expr) && only_reads(body),
        Expr::YqAsWithOuter(b) => {
            only_reads(&b.expr) && only_reads(&b.body) && only_reads(&b.outer)
        }
        Expr::Builtin(builtin) => match builtin {
            Builtin::Length
            | Builtin::Keys
            | Builtin::KeysUnsorted
            | Builtin::ToEntries
            | Builtin::Tag
            | Builtin::Key
            | Builtin::Line
            | Builtin::Column
            | Builtin::DocumentIndex
            | Builtin::FileIndex
            | Builtin::Filename
            | Builtin::Add
            | Builtin::Min
            | Builtin::Max
            | Builtin::Reverse
            | Builtin::Flatten
            | Builtin::Unique
            | Builtin::Sort
            | Builtin::ToString
            | Builtin::ToNumber
            | Builtin::FromEntries
            | Builtin::ArrayToMap => true,
            Builtin::Pick(f)
            | Builtin::Omit(f)
            | Builtin::WithEntries(f)
            | Builtin::Select(f)
            | Builtin::Map(f)
            | Builtin::SortBy(f)
            | Builtin::UniqueBy(f)
            | Builtin::GroupBy(f)
            | Builtin::Has(f)
            | Builtin::Join(f)
            | Builtin::Split(f)
            | Builtin::Contains(f) => only_reads(f),
            _ => false,
        },
        _ => false,
    }
}

/// `expr` as a write followed by a *static navigation* tail (`.a.b = "y" | .a`), split into the
/// write prefix, the tail, and the [`TreeStep`] path the tail walks (#2706); `None` for any other
/// shape.
///
/// Only a top-level pipe qualifies, and only when the longest tail of stages that
/// [`static_nav_steps`] accepts is non-empty and what remains is itself a presentation-preserving
/// write ([`is_alias_sensitive_assign`]): a tail with no write in front of it is a plain read,
/// which the cursor path already answers with the source's presentation, and a navigation in the
/// *middle* of the pipe (`.a.b = "y" | .a | .f = 2`) stays on today's route.
pub(super) fn split_trailing_static_nav(expr: &Expr) -> Option<(Expr, Expr, Vec<TreeStep<'_>>)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let split = stages
        .iter()
        .rposition(|stage| static_nav_steps(stage).is_none())?
        + 1;
    if split == stages.len() {
        return None;
    }
    let (head, tail) = stages.split_at(split);
    let prefix = pipe_of(head);
    if !is_alias_sensitive_assign(&prefix) {
        return None;
    }
    let steps = tail
        .iter()
        .map(|stage| static_nav_steps(stage))
        .collect::<Option<Vec<_>>>()?
        .concat();
    Some((prefix, pipe_of(tail), steps))
}

/// Whether `expr` is a document-mutating write stage that rewrites the document in place
/// (excluding `select`/`empty`/`debug`, which can drop outputs or emit side effects).
fn is_plain_write_stage(expr: &Expr) -> bool {
    matches!(
        strip_parens(expr),
        Expr::Assign { .. }
            | Expr::Update { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
            | Expr::MetaAssign { .. }
            | Expr::Builtin(
                Builtin::Del(_)
                    | Builtin::SetPath(..)
                    | Builtin::DelPaths(_)
                    | Builtin::SortKeys(_),
            )
    )
}

/// Index of the last plain write in `stages`'s leading write-and-identity prefix.
fn leading_write_prefix_end(stages: &[&Expr]) -> Option<usize> {
    let mut last_write = None;
    for (i, stage) in stages.iter().enumerate() {
        if is_plain_write_stage(stage) {
            last_write = Some(i);
        } else if !matches!(strip_parens(stage), Expr::Identity) {
            break;
        }
    }
    last_write
}

/// Whether `expr` is an array-collecting pipe stage (`[...]`, `[...][k]`, `[...]?`).
fn is_array_collect_stage(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Array(_) => true,
        Expr::Optional(inner) | Expr::IndexExpr { target: inner, .. } => {
            is_array_collect_stage(inner)
        }
        _ => false,
    }
}

/// Whether `expr` reads stream or source-position metadata that re-indexing a single written
/// document into a fresh YAML buffer would alter.
pub(super) fn tail_reads_stream_context(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::Line
                | Builtin::Column
                | Builtin::InputLineNumber
                | Builtin::DocumentIndex
                | Builtin::FileIndex
                | Builtin::Filename
                | Builtin::AtOffset(_)
                | Builtin::AtPosition(..)
                | Builtin::EvalExpr(..)
        )
    })
}

/// Whether `expr` encodes YAML text (`to_yaml`, `@yaml`, `tostring`, or string interpolation)
/// anywhere inside it (#6933).
pub(super) fn tail_encodes_yaml(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Builtin(Builtin::ToString)
                | Expr::Format(FormatType::Yaml | FormatType::YqYaml(_))
                | Expr::StringInterpolation(_)
        )
    })
}

/// Whether `expr` only navigates, binds, or wraps nodes without computing on scalar values.
#[cold]
#[inline(never)]
fn is_structural_tail(expr: &Expr) -> bool {
    match expr {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Var(_)
        | Expr::Builtin(Builtin::Parent | Builtin::ParentN(_)) => true,
        Expr::Paren(inner) | Expr::Array(inner) => is_structural_tail(inner),
        Expr::Pipe(stages) => stages.iter().all(is_structural_tail),
        Expr::Comma(items) => items.iter().all(is_structural_tail),
        Expr::Object(entries) => entries
            .iter()
            .all(|e| matches!(e.key, ObjectKey::Literal(_)) && is_structural_tail(&e.value)),
        Expr::As { expr, body, .. } => is_structural_tail(expr) && is_structural_tail(body),
        _ => false,
    }
}

/// Split `WRITE_PREFIX | ... | [...] | ...`, `[WRITE_PREFIX | ...] | ...`, or (when
/// `encodes_yaml` is true) `WRITE_PREFIX | TAIL_ENCODING_YAML` into its write prefix and tail
/// (#9463, #6933).
#[cold]
#[inline(never)]
fn split_write_then_collect(expr: &Expr, encodes_yaml: bool, strip: bool) -> Option<(Expr, Expr)> {
    if is_alias_sensitive_assign(expr) {
        return None;
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let (prefix, tail) = if let Some(split) = leading_write_prefix_end(&stages) {
        let rest = &stages[split + 1..];
        let tail = pipe_of(rest);
        let prefix = pipe_of(&stages[..=split]);
        let lifted_meta = stages[..=split].iter().any(|stage| {
            is_plain_write_stage(stage) && !matches!(strip_parens(stage), Expr::MetaAssign { .. })
        }) && stages[..=split].iter().any(|stage| {
            matches!(
                strip_parens(stage),
                Expr::MetaAssign {
                    slot: MetaSlot::Tag
                        | MetaSlot::LineComment
                        | MetaSlot::HeadComment
                        | MetaSlot::FootComment
                        | MetaSlot::Comments,
                    ..
                }
            ) || (is_structural_tail(&tail)
                && matches!(
                    strip_parens(stage),
                    Expr::MetaAssign { slot, .. }
                        if *slot == MetaSlot::Anchor || (*slot == MetaSlot::Style && !strip)
                ))
        });
        if !(rest.iter().any(|stage| is_array_collect_stage(stage))
            || (encodes_yaml && (tail_encodes_yaml(&tail) || expr_has_descent(&tail)))
            || lifted_meta)
        {
            return None;
        }
        (prefix, tail)
    } else {
        let Expr::Array(inner) = strip_parens(*stages.first()?) else {
            return None;
        };
        let mut inner_stages = Vec::new();
        flatten_plain_pipe(inner, &mut inner_stages);
        let split = leading_write_prefix_end(&inner_stages)?;
        let prefix = pipe_of(&inner_stages[..=split]);
        if count_meta_assigns(&prefix) > 0 {
            return None;
        }
        let inner_tail = if split + 1 == inner_stages.len() {
            Expr::Identity
        } else {
            pipe_of(&inner_stages[split + 1..])
        };
        let collected = Expr::Array(Box::new(inner_tail));
        let tail = if stages.len() == 1 {
            collected
        } else {
            let mut parts = Vec::with_capacity(stages.len());
            parts.push(collected);
            parts.extend(stages[1..].iter().copied().cloned());
            Expr::Pipe(parts.into())
        };
        (prefix, tail)
    };
    (!tail_reads_stream_context(&tail) && !condition_has_effect(&prefix)).then_some((prefix, tail))
}

/// Move navigated writes to the front for mid-pipe or array-collected YAML encoding (#6933).
fn move_nav_writes_for_yaml<W: AsRef<[u64]> + Clone>(
    expr: &Expr,
    cursor: YamlCursor<'_, W>,
) -> Option<Expr> {
    let reaches = |n: &Expr| reaches_containers(n, cursor);
    if let Expr::Array(inner) = strip_parens(expr) {
        return writes_moved_before_navigation(inner, true, &reaches)
            .map(|moved| Expr::Array(Box::new(moved)));
    }
    if let Expr::Pipe(stages) = strip_parens(expr) {
        if let Some(Expr::Array(inner)) = stages.first().map(strip_parens) {
            let m = Expr::Array(Box::new(writes_moved_before_navigation(
                inner, true, &reaches,
            )?));
            let rest = stages[1..].iter().cloned();
            return Some(Expr::Pipe(core::iter::once(m).chain(rest).collect()));
        }
    }
    writes_moved_before_navigation(expr, true, &reaches)
}

/// Evaluate a write prefix with presentation reconciliation and run its array-collecting tail on
/// the re-indexed written document (#9463).
#[cold]
#[inline(never)]
pub(super) fn evaluate_write_then_collect<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    let encodes_yaml = (!cursor.index().is_json_sourced()
        && split_yaml_encoder(expr).is_none()
        && tail_encodes_yaml(expr))
        || (cursor.index().has_aliases() && expr_has_descent(expr));
    let strip = flags.strip_style;
    let Some((prefix, tail)) = split_write_then_collect(expr, encodes_yaml, strip).or_else(|| {
        encodes_yaml
            .then(|| {
                move_nav_writes_for_yaml(expr, cursor)
                    .and_then(|moved| split_write_then_collect(&moved, true, strip))
            })
            .flatten()
    }) else {
        return Ok(None);
    };
    if !cursor
        .index()
        .may_hold_presentation(cursor.text(), cursor.bp_position())
        && count_meta_assigns(&prefix) == 0
    {
        return Ok(None);
    }
    let reports_start = sink.report_count();
    let docs = evaluate_yaml_cursor_core(
        cursor,
        &prefix,
        sink,
        true,
        false,
        false,
        CoreRoute::inner(None),
    )?;
    if sink.report_count() != reports_start || sink.halted().is_some() {
        return Ok(Some(Vec::new()));
    }
    if docs.len() != 1 {
        return Ok(None);
    }
    eval_tail_over_docs(docs, &tail, sink, flags, reports_start).map(Some)
}

/// `expr` as a *static navigation* followed by a pipeline that holds a write
/// (`.a.b | .c line_comment = "x"`, `.a | .b = 5`), split into the navigation and the rest
/// (#2679, #5286); `None` for any other shape.
///
/// A static navigation (`.a`, `.a.b`, `.[0]`, see [`static_nav_steps`]) answers one node, so the
/// rest of the pipe is the same query run on that node as its own document: it has the
/// presentation tree of the navigated subtree, which is what the write pass needs and the whole
/// document's route cannot give it (`is_alias_sensitive_assign` takes no navigation stage).
/// The rest must itself be a presentation-preserving write.
pub(super) fn split_leading_static_nav(expr: &Expr) -> Option<(Expr, Expr, Vec<TreeStep<'_>>)> {
    let (nav, rest) = split_leading_nav_then_write(
        expr,
        &|stage| static_nav_steps(stage).is_some_and(|steps| !steps.is_empty()),
        &reads_node_context,
    )?;
    let steps = nav
        .iter()
        .filter_map(|stage| static_nav_steps(stage))
        .flatten()
        .collect();
    Some((pipe_of(&nav), rest, steps))
}

/// Outer synthetic `%key context N` `as` bindings wrapped around a fan-out pipe by `#8491`,
/// returned in outermost-first order beside the inner pipe they bind for.
pub(super) fn peel_yq_key_context_binds(mut expr: &Expr) -> (Vec<(&str, &Expr)>, &Expr) {
    let mut binds = Vec::new();
    loop {
        match strip_parens(expr) {
            Expr::As {
                expr: source,
                var,
                body,
            } if jq::is_yq_key_context_var(var) => {
                binds.push((var.as_str(), source.as_ref()));
                expr = body;
            }
            _ => return (binds, expr),
        }
    }
}

/// Evaluate outer pure `as` bindings sequentially against `cursor`, returning `None` if any
/// binding fails or does not yield exactly one value (#8491, #8484).
pub(super) fn eval_pure_as_binds<'a, W: AsRef<[u64]> + Clone>(
    binds: &[(&'a str, &Expr)],
    cursor: YamlCursor<'_, W>,
) -> Option<Vec<(&'a str, OwnedValue)>> {
    let mut values: Vec<(&'a str, OwnedValue)> = Vec::with_capacity(binds.len());
    for &(var, source) in binds {
        // #8963: duplicate variable names in peeled binds can shadow an outer binding with an
        // absent/empty source; bail out to the general evaluator.
        if values.iter().any(|(k, _)| *k == var) {
            return None;
        }
        let source = if values.is_empty() {
            source.clone()
        } else {
            jq::substitute_vars_yq(source, values.iter().map(|(k, v)| (*k, v)))
        };
        const PROBE_VAR: &str = "\u{1}pure-as-probe";
        let probe = Expr::As {
            expr: Box::new(source),
            var: PROBE_VAR.to_string(),
            body: Box::new(Expr::Var(PROBE_VAR.to_string())),
        };
        let mut bound: Option<OwnedValue> = None;
        let mut ok = true;
        let control = eval_each_with_cursor_using::<YqSemantics, _>(&probe, cursor, &mut |res| {
            if bound.is_some() {
                ok = false;
                return false;
            }
            let val = match res {
                GenericResult::OneCursor(c) => generic_to_owned_cursor::<YqSemantics, _>(&c).ok(),
                GenericResult::One(v) => generic_to_owned::<YqSemantics, _>(&v).ok(),
                GenericResult::Owned(v) => Some(v),
                _ => None,
            };
            match val {
                Some(v) => {
                    bound = Some(v);
                    true
                }
                None => {
                    ok = false;
                    false
                }
            }
        });
        if control.is_some() || !ok {
            return None;
        }
        values.push((var, bound?));
    }
    Some(values)
}

/// Evaluate outer synthetic `%key context N` bindings against the document `cursor` and substitute
/// them into `rest` so each navigated node runs the same write with the first node's key context
/// (#8491). Returns `None` if any binding fails or does not yield one value.
pub(super) fn eval_yq_key_context_binds<W: AsRef<[u64]> + Clone>(
    binds: &[(&str, &Expr)],
    cursor: YamlCursor<'_, W>,
    rest: &Expr,
) -> Option<Expr> {
    if binds.is_empty() {
        return Some(rest.clone());
    }
    let values = eval_pure_as_binds(binds, cursor)?;
    Some(jq::substitute_vars_yq(
        rest,
        values.iter().map(|(k, v)| (*k, v)),
    ))
}

/// Leading filtering navigation split off from a write pipeline (#8244, #8491), together with any
/// outer synthetic `%key context N` bindings that `#8491` wrapped around the pipe.
pub(super) struct FilteringNavSplit<'a> {
    pub(super) binds: Vec<(&'a str, &'a Expr)>,
    pub(super) nav: Expr,
    pub(super) rest: Expr,
}

/// `expr` as a navigation that may answer several nodes (`.[]`, `..`, `select(c)`, through pipes
/// and commas) followed by a pipeline that holds a write, split into any outer `%key context`
/// bindings, the navigation and the rest (#8244, #8491); `None` for any other shape, and for one
/// [`split_leading_static_nav`] takes.
///
/// Each node the navigation answers is the document the rest runs on, as for a static navigation,
/// so the written node keeps the presentation it has in the source (a flow sequence stays flow).
/// The rest is held to the same rules as there.
pub(super) fn split_leading_filtering_nav(expr: &Expr) -> Option<FilteringNavSplit<'_>> {
    let (binds, inner) = peel_yq_key_context_binds(expr);
    if split_leading_static_nav(inner).is_some() {
        return None;
    }
    // A `tag` read is the node's own, which its cursor answers wherever the rest runs; the parser
    // copies the navigation's `select(tag == ..)` into the rest after a `..` (#6860).
    let (nav, rest) = split_leading_nav_then_write(
        inner,
        &|stage| {
            !matches!(strip_parens(stage), Expr::Identity) && navigates_and_filters_only(stage)
        },
        &|rest| {
            jq::walk::contains_builtin(rest, |b| {
                !matches!(b, Builtin::Tag) && is_node_context_read(b)
            })
        },
    )?;
    // The rest may run once per node and then again on the route below: it must have no effect of
    // its own to repeat.
    let nav = pipe_of(&nav);
    let repeats = |part: &Expr| condition_has_effect(part) || calls_a_def(part);
    (!repeats(&nav) && !repeats(&rest) && !binds.iter().any(|(_, source)| repeats(source)))
        .then_some(FilteringNavSplit { binds, nav, rest })
}

/// `expr`'s plain-pipe stages split after its leading run of stages `is_nav` accepts, when that
/// run is non-empty and what follows is a presentation-preserving write that reads nothing of its
/// node's place in the document (`reads_context`): the shape [`split_leading_static_nav`] and
/// [`split_leading_filtering_nav`] share.
fn split_leading_nav_then_write<'e>(
    expr: &'e Expr,
    is_nav: &dyn Fn(&Expr) -> bool,
    reads_context: &dyn Fn(&Expr) -> bool,
) -> Option<(Vec<&'e Expr>, Expr)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let lead = stages.iter().take_while(|stage| is_nav(stage)).count();
    if lead == 0 || lead == stages.len() {
        return None;
    }
    let (nav, rest) = stages.split_at(lead);
    let rest = pipe_of(rest);
    if !holds_write(&rest) {
        return None;
    }
    // A metadata write that is not a pipe stage of the rest (inside another write's right side,
    // say) is the refusal's to report, not this route's.
    let mut stages = Vec::new();
    flatten_pipe_stages(&rest, &mut stages);
    if reachable_meta_assigns(&stages) != count_meta_assigns(&rest) {
        return None;
    }
    // What a write reads of the node it is on (`key`, `path`, `parent`, `line`, a comment) is
    // answered from the node's place in the document, which the navigated snapshot has not got.
    if reads_context(&rest) || !is_alias_sensitive_assign(&rest) {
        return None;
    }
    Some((nav.to_vec(), rest))
}
