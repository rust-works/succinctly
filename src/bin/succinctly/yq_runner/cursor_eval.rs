//! Evaluating a program over a YAML cursor, keeping the presentation of each result.

use super::*;

/// [`evaluate_yaml_cursor_core`], except that a write followed by a static navigation
/// (`.a.b = "y" | .a`) keeps the presentation the write did not touch (#2706).
///
/// The core builds its presentation snapshot and reconciles it only for a *whole-document*
/// write, so a trailing navigation used to leave the result with an empty tree: no comment,
/// anchor or style survived. Here the write prefix runs through the core unchanged, and each of
/// its documents is then navigated by the tail's static steps, value and tree together. A path
/// the document lacks falls back to the evaluator the pipe would have fed the stage through (so
/// an absent key is still `null` and a key under a scalar still yields nothing) with the empty
/// tree it had before.
pub(super) fn evaluate_yaml_cursor<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
) -> Result<Vec<ResultWithComments>> {
    let hoisted = hoist_inner_writes(cursor, expr);
    let expr = hoisted.as_ref().unwrap_or(expr);
    let _tostring_style = jq::tostring_style::enter();
    // #6950: a write materializes the document, and the cursor that answers `document_index` is
    // gone with it; yq stamps the number on the node, so it is carried as the ambient origin's.
    // Only a filter that reads it pays for the number: finding it builds the stream's table of
    // document starts (#4871), which a plain read of a large stream otherwise never needs.
    let _document_scope = jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::DocumentIndex))
        .then(|| {
            cursor
                .document_index()
                .and_then(jq::enter_document_index_scope)
        })
        .flatten();
    // #8020: what this document holds that the owned value reads differently than yq, for a write
    // or `del()` whose target selects or descends: the evaluator's reader-tail rewrite and the
    // cursor resolution below both decline a condition, or a `..`, only where the document can
    // make it answer differently. Only the parts some condition consults are measured, and the
    // spelled-scalar walk reads every value, so a `select(.score < 100)` pays for neither; a part
    // not measured stays assumed present, so a read the count missed refuses rather than deletes.
    let _owned_shape = owned_shape_needs(expr).map(|needs| {
        jq::yq_owned_document::enter(jq::OwnedDocumentShape::measured(
            needs,
            || cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor),
            |bools, nulls| succinctly::yaml::holds_spelled_scalars(cursor, bools, nulls),
        ))
    });
    // #8233: whether `map_values` may read a node yq reads as written, an alias or a merge key.
    let _shared_nodes = reads_map_values(expr).then(|| {
        jq::enter_shared_nodes_scope(
            cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor),
        )
    });
    let _unshared = unshared_document_scope(expr, || {
        !cursor.index().has_aliases()
            && !succinctly::yaml::may_hold_merge_keys(cursor)
            && !tags_a_merge_key(cursor.text())
    });
    let results = evaluate_yaml_cursor_in_document(
        cursor,
        expr,
        sink,
        need_comments,
        strip_style,
        sort_keys,
    )?;
    if results.is_empty() || !dom_may_miss_origins(results.len()) {
        return Ok(results);
    }
    if let Some(local_idx) = cursor.document_index() {
        ensure_dom_origins(cursor, expr, local_idx, results.len());
    }
    Ok(results)
}

/// `expr` with the writes inside its operands moved to the front, which the document keeps (#9447).
fn hoist_inner_writes<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    if !jq::yq_writes_inside::<YqSemantics>(expr) {
        return None;
    }
    let shared = cursor.index().has_aliases() || succinctly::yaml::may_hold_merge_keys(cursor);
    if shared && !aliases_expand_within_bounds(&cursor) {
        return None;
    }
    let groups = collect_alias_groups(cursor);
    // An aliased construction keeps #8717's route, which also keeps its anchors and style.
    let (_, inner) = peel_and_expand(expr);
    if cursor.index().has_aliases()
        && matches!(&*inner, Expr::Object(_) | Expr::Array(_))
        && has_alias_write_remainder_shape(expr, &groups)
    {
        return None;
    }
    let doc = generic_to_owned_cursor::<YqSemantics, _>(&cursor).ok()?;
    let _shared_nodes = shared.then(|| {
        let (merged, merged_mappings) = succinctly::yaml::collect_merge_info(cursor);
        alias_identity::enter(
            alias_identity::AliasTable::from_groups(groups)
                .with_merged(merged)
                .with_merged_mappings(merged_mappings)
                .with_pristine(doc.clone()),
        )
    });
    jq::yq_hoist_inner_writes::<YqSemantics>(expr, &doc)
}

/// Whether `expr` calls `map_values` (#8233).
fn reads_map_values(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::MapValues(_)))
}

/// [`jq::enter_yq_unshared_document_scope`] where `expr` reads it (#9131), for input that `unshared`
/// says has no alias and no merge key. A document that `expr` itself reads or decodes may have them.
pub(super) fn unshared_document_scope(
    expr: &Expr,
    unshared: impl FnOnce() -> bool,
) -> Option<jq::YqUnsharedDocumentScope> {
    jq::yq_dels_by_metadata(expr).then(|| {
        let reads_another = jq::walk::contains_builtin(expr, |b| {
            matches!(
                b,
                Builtin::Load(..)
                    | Builtin::FromYaml
                    | Builtin::EvalExpr(..)
                    | Builtin::EnvObject(_)
            )
        });
        jq::enter_yq_unshared_document_scope(!reads_another && unshared())
    })
}

/// Whether the bytes of every source rule out an alias and a merge key.
pub(super) fn sources_share_no_node(sources: &[GatheredSource]) -> bool {
    !sources.iter().any(|(bytes, ..)| {
        bytes.contains(&b'*') || bytes.contains(&b'<') || tags_a_merge_key(bytes)
    })
}

/// Whether `text` may hold a key tagged `!!merge`, a merge key whatever it is called: yq's `.[]`
/// passes it over.
pub(super) fn tags_a_merge_key(text: &[u8]) -> bool {
    const TAG: &[u8] = b"!!merge";
    text.contains(&b'!') && text.windows(TAG.len()).any(|at| at == TAG)
}

/// [`jq::enter_shared_nodes_scope`] for an `--eval-all` list read from `sources` (#8233): a byte
/// scan, as `eval_all_documents_with_trees` makes, for an alias and for the `<` a merge key spells.
pub(super) fn eval_all_shared_nodes_scope(
    expr: &Expr,
    sources: &[GatheredSource],
) -> Option<jq::SharedNodesScope> {
    reads_map_values(expr).then(|| jq::enter_shared_nodes_scope(!sources_share_no_node(sources)))
}

/// Which parts of the document's [`jq::OwnedDocumentShape`] a write or `del()` in `expr` can
/// consult (#8020): the parts the `select` and `if` conditions of its target read
/// ([`jq::yq_condition_shape_needs`]), and the alias half for a `..` there. Only a target the shape
/// is asked about counts: one with a node reader or a deriving stage (`.[] | select(. == "x") |
/// line`, `tostring`), or one that selects by node metadata, `eval` or a `def` call, which the
/// cursor resolution takes. `None` for a program with none, or whose such targets consult neither
/// part, which then measures nothing: `(.[] | select(.x > 1)).y = 1` pays for no walk.
fn owned_shape_needs(expr: &Expr) -> Option<jq::OwnedDocumentShape> {
    fn asks_about_shape(target: &Expr) -> bool {
        jq::walk::uses_cursor_metadata_builtins(target)
            || jq::walk::any_subexpr(target, &mut |e| {
                matches!(
                    e,
                    Expr::Builtin(
                        Builtin::Tag
                            | Builtin::Type
                            | Builtin::PathNoArg
                            | Builtin::IsKey
                            | Builtin::Key
                            | Builtin::ToString
                            | Builtin::Length
                            | Builtin::ToJson
                            | Builtin::EvalExpr(..)
                            | Builtin::Load(..)
                    ) | Expr::Not
                        | Expr::Format(_)
                        | Expr::FuncCall { .. }
                        | Expr::DefCall { .. }
                ) || matches!(e, Expr::Builtin(b) if is_node_metadata_slot(b))
            })
    }
    let mut needs = jq::OwnedDocumentShape {
        aliases_or_merge_keys: false,
        spelled_bools: false,
        spelled_nulls: false,
    };
    let mut add = |target: &Expr, always_measure: bool| {
        if !always_measure && !asks_about_shape(target) {
            return;
        }
        jq::walk::any_subexpr(target, &mut |e| {
            match e {
                Expr::Builtin(Builtin::Select(cond)) | Expr::If { cond, .. } => {
                    let more = jq::yq_condition_shape_needs(cond);
                    needs.aliases_or_merge_keys |= more.aliases_or_merge_keys;
                    needs.spelled_bools |= more.spelled_bools;
                    needs.spelled_nulls |= more.spelled_nulls;
                }
                Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys => {
                    needs.aliases_or_merge_keys = true;
                }
                _ => {}
            }
            false
        });
    };
    jq::walk::any_subexpr(expr, &mut |e| {
        match e {
            // #8728 / #8824: `yq_del_walk_admitted` checks `yq_condition_reads_differently_on_owned`
            // on every `select(...)` inside `del()`, so measure any shape part those conditions
            // consult (still returning `None` with zero document walk when none do).
            Expr::Builtin(Builtin::Del(target)) => add(target, true),
            Expr::Assign { path: target, .. }
            | Expr::Update { path: target, .. }
            | Expr::CompoundAssign { path: target, .. }
            | Expr::AlternativeAssign { path: target, .. }
            | Expr::MetaAssign { target, .. } => add(target, false),
            _ => {}
        }
        false
    });
    (needs.aliases_or_merge_keys || needs.spelled_bools || needs.spelled_nulls).then_some(needs)
}

/// [`evaluate_yaml_cursor`] inside the document scope it installs.
pub(super) fn evaluate_yaml_cursor_in_document<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
) -> Result<Vec<ResultWithComments>> {
    // #7025: `--debug-node-info` prints a description of each result's node instead of the node.
    if node_info::enabled() {
        return node_info::evaluate(cursor, expr, sink);
    }
    if let Some(resolved) = resolve_metadata_write_targets(cursor, expr) {
        return evaluate_yaml_cursor_in_document(
            cursor,
            &resolved,
            sink,
            need_comments,
            strip_style,
            sort_keys,
        );
    }
    if let Some(resolved) = resolve_fold_write_targets(cursor, expr) {
        return evaluate_yaml_cursor_in_document(
            cursor,
            &resolved,
            sink,
            need_comments,
            strip_style,
            sort_keys,
        );
    }
    // #6877: a reorder of a flow-style sequence, answered through its write form so the node keeps
    // the flow style and the comments yq keeps when it reorders it in place.
    if need_comments {
        if let Some(written) = reorder_read_as_write(cursor, expr) {
            let results = evaluate_yaml_cursor_in_document(
                cursor,
                &written,
                sink,
                need_comments,
                strip_style,
                sort_keys,
            )?;
            // `reorder_read_as_write` turns a read (`reverse`, `unique`) into an update
            // (`. |= ...`), which keeps the document root where `reverse`/`unique` detaches
            // (#9474): clear the rewritten query's origins so `ensure_dom_origins` reads the
            // original `expr`'s.
            if dom_reads_origins(cursor.document_index()) {
                clear_last_dom_origins();
            }
            return Ok(results);
        }
    }
    // The key nodes of a mapping behind a static navigation (`.a | map(key)`, #5450): the listing
    // on the navigated node, run as the document it is, so each key keeps its presentation.
    // (`.a | [.[] | key]` is folded into `[.a[] | key]` once, where the program is built.)
    if let Some((nav, listing)) = split_leading_static_nav_map_key(expr) {
        if let GenericResult::OneCursor(navigated) =
            eval_with_cursor_using::<YqSemantics, _>(&nav, cursor)
        {
            if matches!(navigated.value(), YamlValue::Mapping(m) if !m.is_empty()) {
                return evaluate_yaml_cursor_core(
                    navigated,
                    &listing,
                    sink,
                    need_comments,
                    strip_style,
                    sort_keys,
                    CoreRoute::printed(None),
                );
            }
        }
    }
    // #4913: `keys` (optionally behind a static navigation) followed by metadata writes such as
    // `keys | . style="flow"`: evaluate `expr` authoritatively first so `keys` validation (e.g.
    // malformed `{,}` / `[,]`), target errors (`keys | .b style="flow"`,
    // `keys | (error("boom")) style="flow"`), and out-of-bounds target padding
    // (`keys | .[2] style="double"`) run identically to the evaluator, then overlay the key-node
    // presentation from the target cursor and apply the resolved metadata writes.
    if let Some((nav, tail)) = split_keys_then_meta_writes(expr)
        .filter(|(_, tail)| need_comments || writes_tag(tail) || writes_explode(tail))
    {
        let auth_value = match eval_with_cursor_using::<YqSemantics, _>(expr, cursor) {
            GenericResult::Owned(value) => value,
            GenericResult::Error(e) | GenericResult::Partial(_, jq::Control::Error(e)) => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                return Ok(Vec::new());
            }
            GenericResult::None => return Ok(Vec::new()),
            _ => {
                return evaluate_yaml_cursor_core(
                    cursor,
                    expr,
                    sink,
                    need_comments,
                    strip_style,
                    sort_keys,
                    CoreRoute::printed(None),
                );
            }
        };
        if reads_node_context(&tail) {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "metadata assignment after `keys` is not supported when it reads node context \
                     (`style`, `tag`, `anchor`, `key`, `path`, `line`, or a comment) (#4913)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        let target = match &nav {
            None => Some(cursor),
            Some(nav) => match eval_with_cursor_using::<YqSemantics, _>(nav, cursor) {
                GenericResult::OneCursor(navigated) => Some(navigated),
                _ => None,
            },
        };
        if let Some((keys_value, mut tree)) =
            target.and_then(|node| reshape_presentation::node_keys_pair(&node))
        {
            let mut value = auth_value;
            // Keep each key's typed/spelled YAML node (`~` as `Null`, `0x1f` as `NumberLiteral`,
            // etc.) where `eval_meta_assign` left it untouched, while preserving any out-of-bounds
            // `null` padding added to the array (`keys | .[2] style="double"`) or inside a complex
            // key.
            if let (OwnedValue::Array(auth_items), OwnedValue::Array(key_items)) =
                (&mut value, &keys_value)
            {
                for (auth_item, key_item) in auth_items.iter_mut().zip(key_items.iter()) {
                    if !matches!(key_item, OwnedValue::Array(_) | OwnedValue::Object(_))
                        || *auth_item == *key_item
                    {
                        *auth_item = key_item.clone();
                    }
                }
            }
            let Some(writes) = resolve_meta_assign_writes(
                &tail,
                &keys_value,
                || {
                    cursor.index().has_aliases()
                        || cursor.index().has_explicit_tags()
                        || succinctly::yaml::may_hold_merge_keys(cursor)
                },
                Some(&tree),
                sink,
            ) else {
                return Ok(Vec::new());
            };
            let keep_merge_tree = !succinctly::yaml::merge_anchor_to_spec()
                && succinctly::yaml::may_hold_merge_keys(cursor);
            if let Err(refusal) =
                apply_meta_assign_writes(&writes, &mut value, &mut tree, keep_merge_tree)
            {
                sink.report(DiagStyle::Yq, &refusal, &no_location());
                return Ok(Vec::new());
            }
            if need_comments {
                defer_held_line_comments(&value, &mut tree, strip_style);
            }
            if strip_style {
                tree = strip_presentation_style(&value, &tree);
            }
            if need_comments && (cursor.index().has_aliases() || writes_alias(&tail)) {
                enforce_anchor_soundness_printed(&mut value, &mut tree, sort_keys, None);
            }
            return Ok(vec![(value, tree)]);
        }
        return Ok(vec![(auth_value, CommentTree::empty())]);
    }
    let staged_flags = AliasEvalFlags {
        need_comments,
        strip_style,
        sort_keys,
    };
    if let Some(results) = evaluate_staged_metadata_write(cursor, expr, sink, staged_flags)? {
        return Ok(results);
    }
    if let Some(results) = evaluate_map_meta_assign(cursor, expr, sink, staged_flags)? {
        return Ok(results);
    }
    // #8484, #8485: `-o props`/`-o xml` appends a comment-aware encoder to the filter; when the
    // inner expression is a leading slice or collected sequence followed by a write or reshape,
    // evaluate it with comments and encode each result from its presentation tree (as
    // `evaluate_yaml_cursor_core` does for whole-document writes, #7156).
    if let Some((inner, encoder)) = split_comment_encoder(expr) {
        let flags = AliasEvalFlags {
            need_comments: true,
            strip_style,
            sort_keys,
        };
        let seq_results = if split_leading_seq_then_write(&inner).is_some() {
            evaluate_leading_seq_then_write(cursor, &inner, sink, flags, false)?
        } else if split_leading_seq_then_reshape(&inner).is_some() {
            evaluate_leading_seq_then_reshape(cursor, &inner, sink, flags, false)?
        } else {
            None
        };
        if let Some(results) = seq_results {
            let mut encoded = Vec::with_capacity(results.len());
            for (value, tree) in results {
                match jq::format_yq_encoder_from_tree(encoder, &value, &tree, Some(&cursor)) {
                    Ok(text) => {
                        encoded.push((OwnedValue::String(text.into()), CommentTree::empty()));
                    }
                    Err(e) => {
                        sink.report(DiagStyle::Yq, &e, &no_location());
                        break;
                    }
                }
            }
            return Ok(encoded);
        }
    }
    // A write behind a static navigation (#2679 for a metadata write, #5286 for any other) is the
    // write on the navigated node, run as the document it is: only when the node is there to be
    // navigated to. The presentation
    // it starts from is the parent walk's own, which holds what only the walk can see (a comment
    // after a sequence item's `-`), not a snapshot taken from the node alone.
    //
    // Not in a document with an alias in it: the navigated node can hold an alias whose anchor
    // lies outside it, or be one, and yq prints those as `*name` (unreadable on its own), which
    // this route cannot reproduce or soundly resolve (ADR-0018 orders refusing first).
    if (need_comments || writes_tag(expr)) && !cursor.index().has_aliases() {
        if let Some((nav, rest, steps)) = split_leading_static_nav(expr) {
            if let GenericResult::OneCursor(navigated) =
                eval_with_cursor_using::<YqSemantics, _>(&nav, cursor)
            {
                // A sequence item may carry a comment after its `-`, which the walk of the
                // sequence holds and the item's own cursor does not: snapshot from the document
                // and slice. Any other node is its own snapshot.
                let pristine = if navigated.dash_wrapper_comment().is_some() {
                    let whole =
                        to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor));
                    let Some(whole) = sink.materialize(DiagStyle::Yq, whole, &no_location()) else {
                        return Ok(Vec::new());
                    };
                    // A spelled key (#7999) is the key or the slot the document has there.
                    let steps = static_nav_steps_in(&nav, Some(&whole.0)).unwrap_or(steps);
                    descend_value_and_tree(&whole.0, &whole.1, &steps).map(Some)
                } else {
                    Some(None)
                };
                if let Some(pristine) = pristine {
                    return evaluate_yaml_cursor_core(
                        navigated,
                        &rest,
                        sink,
                        need_comments,
                        strip_style,
                        sort_keys,
                        CoreRoute::printed(pristine),
                    );
                }
            }
        }
        // #8244: the same for a navigation that answers nodes by iterating or selecting
        // (`.[] | .x = 1`, `..|select(tag == "!!seq") | .[0] = 9`): the rest runs on each node it
        // answers, as the document that node is ([`filtering_nav_route`] says when). A run that
        // reports anything (`.x = 1` on a sequence) is dropped for the route below, which reports
        // it as it always has: yq prints none of the outputs before the failure.
        if FILTERING_NAV_ROUTE_OPEN.with(Cell::get) {
            if let Some((rest, navigated)) = filtering_nav_route(cursor, expr) {
                let mut scratch = ErrorSink::silent();
                let mut out = Vec::with_capacity(navigated.len());
                for node in navigated {
                    out.extend(evaluate_yaml_cursor_core(
                        node,
                        &rest,
                        &mut scratch,
                        need_comments,
                        strip_style,
                        sort_keys,
                        CoreRoute::printed(None),
                    )?);
                    if scratch.report_count() != 0 {
                        break;
                    }
                }
                if scratch.report_count() == 0 {
                    return Ok(out);
                }
            }
        }
    }
    // #8484: a slice (`.a[1:]`, `.a[$i:]`) or collected sequence (`[.a[]]`, `[.a[1:][]]`,
    // `[.a[1], .a[2]]`) piped into a presentation-preserving write reconciles the write against
    // the element nodes' presentation tree (with or without aliases in the document; anchor
    // soundness drops any `*name` whose `&name` is absent or whose value diverged).
    if need_comments || writes_tag(expr) {
        if let Some(results) = evaluate_leading_seq_then_write(
            cursor,
            expr,
            sink,
            AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            },
            true,
        )? {
            return Ok(results);
        }
    }
    // #8485: a slice or collected sequence piped into `reverse`, `sort`, `sort_by`, or a second
    // slice (optionally followed by `.[]` or navigation such as `.[0]`, `.[-1]`, `.[0].p`) replays
    // element presentation by index while verifying exact value agreement and anchor soundness.
    if need_comments {
        if let Some(results) = evaluate_leading_seq_then_reshape(
            cursor,
            expr,
            sink,
            AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            },
            true,
        )? {
            return Ok(results);
        }
    }
    // #9102: `parent` after a write behind a navigation reads the document with every write in it.
    if let Some(split) = (!cursor.index().has_aliases())
        .then(|| split_write_then_parent(expr))
        .flatten()
    {
        let reports_start = sink.report_count();
        let target = split.target(cursor, sink)?;
        if sink.report_count() != reports_start || sink.halted().is_some() {
            return Ok(Vec::new());
        }
        if let Some(target) = target {
            let (write, tail) = split.around(target);
            let flags = AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            };
            let docs = eval_write_on_state(&None, cursor, &write, sink)?;
            if sink.report_count() != reports_start || sink.halted().is_some() {
                return Ok(Vec::new());
            }
            let results = eval_tail_over_docs(docs, &tail, sink, flags, reports_start)?;
            if dom_reads_origins(cursor.document_index()) {
                clear_last_dom_origins();
            }
            return Ok(results);
        }
    }
    // #9384: a write behind another write and a navigation, made on the document, where it reaches
    // every alias of the node.
    if cursor.index().has_aliases() {
        if let Some(moved) =
            writes_moved_before_navigation(expr, leads_to_several_aliases(expr, cursor), &|nav| {
                reaches_containers(nav, cursor)
            })
        {
            return evaluate_yaml_cursor_in_document(
                cursor,
                &moved,
                sink,
                need_comments,
                strip_style,
                sort_keys,
            );
        }
    }
    // Also for output with no comments on a document with aliases or default-mode `<<` keys: the
    // write runs on its own, so it goes through the aliases / default `explode` expansion and the
    // navigation reads what it left (#8717, #8740).
    let split = if need_comments
        || cursor.index().has_aliases()
        || (!succinctly::yaml::merge_anchor_to_spec()
            && succinctly::yaml::may_hold_merge_keys(cursor))
        || jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::Keys | Builtin::KeysUnsorted))
    {
        split_trailing_static_nav(expr).filter(|(prefix, _, _)| {
            if !cursor.index().has_aliases() {
                return true;
            }
            let mut head_stages = Vec::new();
            flatten_plain_pipe(prefix, &mut head_stages);
            !head_stages.last().is_some_and(|last| {
                matches!(strip_parens(last), Expr::Builtin(Builtin::Select(_)))
                    && !tail_reads_stream_context(last)
            })
        })
    } else {
        None
    };
    let Some((prefix, nav, steps)) = split else {
        if cursor.index().has_aliases() && !is_alias_sensitive_assign(expr) {
            let flags = AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            };
            if let Some(results) = evaluate_alias_write_remainder(cursor, expr, sink, flags)? {
                if dom_reads_origins(cursor.document_index()) {
                    clear_last_dom_origins();
                }
                return Ok(results);
            }
        }
        if need_comments {
            let flags = AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            };
            if let Some(results) = evaluate_write_then_collect(cursor, expr, sink, flags)? {
                if dom_reads_origins(cursor.document_index()) {
                    clear_last_dom_origins();
                }
                return Ok(results);
            }
        }
        return evaluate_yaml_cursor_core(
            cursor,
            expr,
            sink,
            need_comments,
            strip_style,
            sort_keys,
            CoreRoute::printed(None),
        );
    };
    let has_aliases = cursor.index().has_aliases();
    // The held comments are placed in each navigated node below, which is what is printed.
    let docs = evaluate_yaml_cursor_core(
        cursor,
        &prefix,
        sink,
        need_comments,
        strip_style,
        sort_keys,
        CoreRoute::inner(None),
    )?;
    let path = meta_path_of(&steps);
    let spelled = jq::walk::any_subexpr(&nav, &mut |e| e.spelled_int_bracket().is_some());
    let mut out = Vec::with_capacity(docs.len());
    for (value, tree) in docs {
        // A spelled key (#7999) is the key or the slot this document has there.
        let resolved = spelled
            .then(|| static_nav_steps_in(&nav, Some(&value)))
            .flatten();
        let resolved_path = resolved.as_deref().map(meta_path_of);
        let steps = resolved.as_deref().unwrap_or(&steps);
        let path = resolved_path.as_deref().unwrap_or(&path);
        // #9498: a static read that steps through a multi-source `<<` merge in default mode reads
        // the last source on a live cursor where `value` holds the first (rendered) source.
        if !succinctly::yaml::merge_anchor_to_spec() && nav_crosses_multi_merge(&tree, steps) {
            let flags = AliasEvalFlags {
                need_comments,
                strip_style,
                sort_keys,
            };
            out.extend(eval_with_reindexed_doc(
                &value,
                &tree,
                &nav,
                sink,
                ReindexEval::Document(flags),
            )?);
            continue;
        }
        // A path the written document has is answered by walking it, without the serialize and
        // re-index pass the evaluator costs; a path it lacks (`null` for an absent key, nothing
        // for a key under a scalar, ...) is the evaluator's to answer, with no tree to attach.
        let navigated: Vec<(OwnedValue, CommentTree)> = match owned_value_at(&value, path) {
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
            // A standalone comment above or below a mapping value is printed with its *key*, so
            // reading the value on its own (`.a.f`) shows neither, as yq does; a sequence item
            // keeps its own.
            if matches!(steps.last(), Some(TreeStep::Key(_))) {
                *sub.meta_mut() = sub.meta().with_head_foot(Vec::new(), Vec::new());
            }
            // A navigated-away scalar keeps only its own trailing comment (#852) and validated
            // spelling (#8770): no style, no anchor, and none of the standalone head/foot comments
            // around it when `--unwrapScalar=true`.
            if !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst) {
                unwrap_bare_scalar_tree(&nv, &mut sub, false);
            }
            defer_held_line_comments(&nv, &mut sub, strip_style);
            if has_aliases {
                if need_comments {
                    enforce_anchor_soundness_printed(&mut nv, &mut sub, sort_keys, None);
                } else {
                    enforce_anchor_soundness(&nv, &mut sub, sort_keys);
                }
            }
            out.push((nv, sub));
        }
    }
    Ok(out)
}

thread_local! {
    /// Whether the node-by-node route of #8244 may answer the documents of the current run: one
    /// run takes it for every document or for none ([`close_filtering_nav_route_unless_all`]).
    static FILTERING_NAV_ROUTE_OPEN: Cell<bool> = const { Cell::new(true) };
}

/// Keeps [`FILTERING_NAV_ROUTE_OPEN`] as one run of documents set it, and opens it again when the
/// run ends.
pub(super) struct FilteringNavRouteScope;

impl Drop for FilteringNavRouteScope {
    fn drop(&mut self) {
        FILTERING_NAV_ROUTE_OPEN.with(|open| open.set(true));
    }
}

/// Close the node-by-node route of #8244 for this run of documents unless it answers each of them
/// (`documents`, the ones the run evaluates): a run that mixed it with the whole-document route
/// would print some documents as yq does and the others as before, which `-i` would write. Only a
/// program of that shape pays for the check.
pub(super) fn close_filtering_nav_route_unless_all<'a, W: AsRef<[u64]> + Clone + 'a>(
    expr: &Expr,
    need_comments: bool,
    documents: impl IntoIterator<Item = YamlCursor<'a, W>>,
) -> FilteringNavRouteScope {
    let open = split_leading_filtering_nav(expr).is_none()
        || documents.into_iter().all(|document| {
            let program = program_for_document(document, expr, need_comments);
            (need_comments || writes_tag(&program))
                && filtering_nav_route(document, &program).is_some()
        });
    FILTERING_NAV_ROUTE_OPEN.with(|cell| cell.set(open));
    FilteringNavRouteScope
}

/// `expr` as [`evaluate_yaml_cursor_in_document`] runs it on `document`, after the rewrites it makes
/// first (a write target resolved on the cursor, a reorder answered as a write), so the run's
/// check sees the program each document's check sees.
fn program_for_document<W: AsRef<[u64]> + Clone>(
    document: YamlCursor<'_, W>,
    expr: &Expr,
    need_comments: bool,
) -> Expr {
    let mut program = expr.clone();
    loop {
        if let Some(resolved) = resolve_metadata_write_targets(document, &program) {
            program = resolved; // patchcov: coverage tolerate-line reason="unreachable today: only a program split_leading_filtering_nav takes gets here, and the resolution rewrites a write that is the program or its first stage, never one behind a leading navigation; kept so the run judges what each document runs if that changes"
        } else if let Some(resolved) = resolve_fold_write_targets(document, &program) {
            program = resolved; // patchcov: coverage tolerate-line reason="unreachable today: only a program split_leading_filtering_nav takes gets here, and the resolution rewrites a write that is the program or its first stage, never one behind a leading navigation; kept so the run judges what each document runs if that changes"
        } else if let Some(written) = need_comments
            .then(|| reorder_read_as_write(document, &program))
            .flatten()
        {
            program = written; // patchcov: coverage tolerate-line reason="unreachable today: a reorder read is a static navigation and a read with no write, which split_leading_filtering_nav never takes; kept so the run judges what each document runs if that changes"
        } else {
            return program;
        }
    }
}

/// The rest of `expr` after its iterating or selecting navigation, and the nodes that navigation
/// answers on `cursor`, when the node-by-node route of #8244 answers this document: the shape
/// [`split_leading_filtering_nav`] takes, on a document with no alias, with every node
/// [`navigated_nodes`] accepts, and with no right side that reads the node it writes into
/// ([`writes_only_closed_values`]).
fn filtering_nav_route<'a, W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'a, W>,
    expr: &Expr,
) -> Option<(Expr, Vec<YamlCursor<'a, W>>)> {
    if cursor.index().has_aliases() {
        return None;
    }
    let FilteringNavSplit { binds, nav, rest } = split_leading_filtering_nav(expr)?;
    if !writes_only_closed_values(&rest) {
        return None;
    }
    let nodes = navigated_nodes(&nav, cursor)?;
    let rest = eval_yq_key_context_binds(&binds, cursor, &rest)?;
    Some((rest, nodes))
}

/// Whether every value `rest` assigns is a closed literal (`.x = 1`, `.y += 2`, `.x |= 3`,
/// `.c line_comment = "n"`): a right side such as `.` reads the node the write goes into, which yq
/// has already changed in place when it reads it (`.w = .` nests the written node in itself), and
/// a computed one (`|= tostring`) prints its answer as the whole-document route does, so both are
/// left to that route. So is a `del` whose target is not a static path (`del(.[] | select(..))`).
///
/// Nor a write that the whole-document route answers differently from a write on the node alone:
/// one that replaces the node itself (`. = 5`, `. |= ...`, `del(.)`), whose new node would keep
/// the comments above the old one; an `alias` write; a `head_comment`, `foot_comment` or
/// `comments` write; and a `tag` write beside a value write (`.x = "1" | .x tag = "!!int"`), which
/// yq applies to the value written. Those keep their earlier answer or refusal.
fn writes_only_closed_values(rest: &Expr) -> bool {
    let mut value_writes = false;
    let declined = jq::walk::any_subexpr(rest, &mut |e| match e {
        Expr::Assign { path, value }
        | Expr::CompoundAssign { path, value, .. }
        | Expr::AlternativeAssign { path, value } => {
            value_writes = true;
            !is_closed_literal(value) || is_the_node(path)
        }
        Expr::Update { path, filter } => {
            value_writes = true;
            !is_closed_literal(filter) || is_the_node(path)
        }
        Expr::Builtin(Builtin::Del(path)) => {
            value_writes = true;
            is_the_node(path) || static_nav_steps(path).is_none()
        }
        Expr::Builtin(Builtin::SetPath(..) | Builtin::DelPaths(_)) => true,
        Expr::MetaAssign { value, .. } => !is_closed_literal(value),
        _ => false,
    });
    !(declined
        || writes_alias(rest)
        || writes_head_foot_or_comments(rest)
        || (value_writes && writes_tag(rest)))
}

/// Whether a write's target is the node it runs on (`.`, `(.)`, `.?`).
fn is_the_node(path: &Expr) -> bool {
    match strip_parens(path) {
        Expr::Identity => true,
        Expr::Optional(inner) => is_the_node(inner),
        _ => false,
    }
}

/// The nodes `nav` answers on `cursor`, each a node of the document that carries its own
/// presentation (#8244); `None` when an answer is anything else (a computed value, the document
/// itself, a sequence item with a comment after its `-`, which the parent walk holds, a node with
/// a comment above it, a tagged or anchored scalar), when there
/// is none, when the navigation raises, or when
/// one answer is another or lies inside another (`..` answers a mapping and its members): yq
/// writes the nodes in place, so the outer answer prints what the writes on the inner ones did,
/// which a write run on each node alone cannot show.
fn navigated_nodes<'a, W: AsRef<[u64]> + Clone>(
    nav: &Expr,
    cursor: YamlCursor<'a, W>,
) -> Option<Vec<YamlCursor<'a, W>>> {
    let mut nodes = Vec::new();
    let mut nodes_only = true;
    let control = eval_each_with_cursor_using::<YqSemantics, _>(nav, cursor, &mut |result| {
        match result {
            // The streaming evaluator hands over one output at a time.
            GenericResult::OneCursor(one) => nodes.push(one),
            _ => nodes_only = false,
        }
        nodes_only
    });
    // No node at all, or the document itself (`select(c) | ...`), is the whole document's route:
    // a metadata write over an empty list still reads its right side there (#8164), and a
    // selection of the document answers which document it is (#2705).
    let whole = cursor.bp_position();
    if control.is_some()
        || !nodes_only
        || nodes.is_empty()
        || nodes.iter().any(|node| node.bp_position() == whole)
    {
        return None;
    }
    let mut seen = std::collections::HashSet::with_capacity(nodes.len());
    if !nodes.iter().all(|node| seen.insert(node.bp_position())) {
        return None;
    }
    let nested = |node: &YamlCursor<'a, W>| {
        std::iter::successors(node.parent(), YamlCursor::parent)
            .any(|above| seen.contains(&above.bp_position()))
    };
    // A node with comments above it, which the run on the node alone prints and yq does not when
    // the write rebuilds the node, and a tagged or anchored scalar, which a write into it replaces.
    let carries_its_own = |node: &YamlCursor<'a, W>| {
        node.head_comment_raw().next().is_some()
            || (!node.is_container() && (node.explicit_tag().is_some() || node.anchor().is_some()))
    };
    nodes
        .iter()
        .all(|node| {
            node.dash_wrapper_comment().is_none() && !nested(node) && !carries_its_own(node)
        })
        .then_some(nodes)
}

/// Whether `expr` writes below a node it navigates to first, and that node holds an alias, so that
/// the write can reach a node the result shows more than once (#9321). An answer that is no node of
/// the document says nothing about its aliases, and counts as holding one.
pub(super) fn navigated_write_may_share<W: AsRef<[u64]> + Clone>(
    expr: &Expr,
    cursor: YamlCursor<'_, W>,
) -> bool {
    let include_self = jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::RecursiveDescent
                | Expr::RecursiveDescentWithKeys
                | Expr::Builtin(
                    Builtin::Recurse
                        | Builtin::RecurseDown
                        | Builtin::RecurseF(_)
                        | Builtin::RecurseCond(..)
                )
        )
    });
    alias_identity::navigated_alias_write(expr)
        .is_some_and(|nav| answers_hold_an_alias(nav, cursor, include_self))
}

/// Whether `expr` starts by navigating to several nodes of the document (`.svcs[] | .env.X += 1`)
/// and one of them holds an alias, so a write on one can show in another (#9384).
fn leads_to_several_aliases<W: AsRef<[u64]> + Clone>(
    expr: &Expr,
    cursor: YamlCursor<'_, W>,
) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let lead = stages
        .iter()
        .take_while(|stage| is_one_navigation(stage))
        .count();
    let nav = &stages[..lead];
    nav.iter().any(|stage| iterates(stage))
        && holds_write(expr)
        && answers_hold_an_alias(&pipe_of(nav), cursor, false)
}

/// Whether a node `nav` answers on `cursor` holds an alias; an answer that is no node of the
/// document counts as holding one.
pub(super) fn answers_hold_an_alias<W: AsRef<[u64]> + Clone>(
    nav: &Expr,
    cursor: YamlCursor<'_, W>,
    include_self: bool,
) -> bool {
    let mut shares = false;
    // A navigation that raises answers nothing here, and raises again when the filter runs.
    let _ = eval_each_with_cursor_using::<YqSemantics, _>(nav, cursor, &mut |result| {
        shares |= match result {
            GenericResult::OneCursor(node) => {
                let target = node.resolve_alias_target_cursor().unwrap_or(node);
                (include_self && target.bp_position() != node.bp_position()) || target.holds_alias()
            }
            GenericResult::Owned(v) if include_self => {
                matches!(v, OwnedValue::Object(_) | OwnedValue::Array(_))
            }
            _ => !include_self,
        };
        !shares
    });
    shares
}

/// Whether every node `nav` answers on `cursor` is a mapping or a sequence of the document, and
/// there is one (#9384).
pub(super) fn reaches_containers<W: AsRef<[u64]> + Clone>(
    nav: &Expr,
    cursor: YamlCursor<'_, W>,
) -> bool {
    let mut any = false;
    let mut all = true;
    let ran = eval_each_with_cursor_using::<YqSemantics, _>(nav, cursor, &mut |result| {
        any = true;
        all &= match result {
            GenericResult::OneCursor(node) => matches!(
                node.resolve_alias_target_cursor().unwrap_or(node).value(),
                YamlValue::Mapping(_) | YamlValue::Sequence(_)
            ),
            _ => false,
        };
        all
    });
    ran.is_none() && any && all
}

/// Whether writing out every alias of the document stays within a few times its own size, or
/// within a size that is small anyway (#9321).
///
/// [`alias_identity`] needs the document as owned values, where each alias is a copy. The filters
/// that ask here print only a part of it, which can be small where the whole is too large for
/// memory (25 nodes that each name the last one twice), so past this they run without it.
fn aliases_expand_within_bounds<W: AsRef<[u64]> + Clone>(cursor: &YamlCursor<'_, W>) -> bool {
    const SMALL: usize = 1 << 20;
    let index = cursor.index();
    index.expanded_len() <= index.bp().len().saturating_mul(8).saturating_add(SMALL)
}

/// `expr` with each write that follows a navigation made from where the navigation starts:
/// `.n = 2 | .svcs | .a.env.X = 9` as `.n = 2 | .svcs.a.env.X = 9 | .svcs` (#9384).
///
/// yq's writes change the nodes of one document, so the two are the same filter there. Ours
/// continues on a copy of the node navigated to, which lost the alias table: with the write made on
/// the document, every alias of the node it reaches follows. `None` when there is nothing to move.
///
/// `leading` also moves a write below a navigation that no write comes before (`.svcs | .a.p = 9`),
/// for a caller that reads the document after it.
///
/// A `del` moves only where `reaches` says the path to its node, from where `expr` starts, leads to
/// mappings and sequences: below a missing key yq's `.zz | del(.[0])` is `[]`, which a `del(.zz[0])`
/// made on the document does not give.
pub(super) fn writes_moved_before_navigation(
    expr: &Expr,
    leading: bool,
    reaches: &dyn Fn(&Expr) -> bool,
) -> Option<Expr> {
    if !holds_write(expr) || count_meta_assigns(expr) > 0 {
        return None;
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let mut stages: Vec<Expr> = stages.into_iter().cloned().collect();
    let mut written = leading;
    let mut moved = false;
    let mut at = 0;
    while at < stages.len() {
        let run = stages[at..]
            .iter()
            .take_while(|stage| is_one_navigation(stage))
            .count();
        if run == 0 || !written {
            written |= holds_write(&stages[at]);
            at += 1;
            continue;
        }
        let nav = stages[at..at + run].to_vec();
        // The path from where `expr` starts: the navigations before, past writes that keep it.
        let may_del = || {
            let before = &stages[..at];
            before
                .iter()
                .all(|stage| is_one_navigation(stage) || keeps_position(stage))
                && reaches(&pipe_of(
                    &before
                        .iter()
                        .filter(|stage| is_one_navigation(stage))
                        .chain(&stages[at..at + run])
                        .collect::<Vec<_>>(),
                ))
        };
        let writes: Vec<Expr> = stages[at + run..]
            .iter()
            .map_while(|stage| write_below_navigation(stage, &nav, &may_del))
            .collect();
        if writes.is_empty() {
            at += run;
            continue;
        }
        moved = true;
        let read_from = at + writes.len();
        stages.splice(at..read_from + run, writes.into_iter().chain(nav));
        // What follows the navigation is no write that moves, so the scan goes on behind it.
        at = read_from + run;
    }
    moved.then(|| Expr::Pipe(stages.into_iter().collect()))
}

/// Whether `stage` is a write that answers its own input (`.a = 1`, `del(.b)`), so what follows
/// stands where it does.
fn keeps_position(stage: &Expr) -> bool {
    matches!(
        strip_parens(stage),
        Expr::Assign { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
            | Expr::Update { .. }
            | Expr::Builtin(Builtin::Del(_))
    )
}

/// Whether `stage` steps to a member of the node before it (`.a`, `.[-1]`), or to each (`.[]`).
fn is_one_navigation(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
        Expr::Optional(inner) => is_one_navigation(inner),
        _ => false,
    }
}

/// Whether the navigation `stage` leads to each member of a node (`.[]`, `.[]?`).
fn iterates(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Iterate => true,
        Expr::Optional(inner) => iterates(inner),
        _ => false,
    }
}

/// The write `stage` makes on the node `nav` leads to, as a write from where `nav` starts
/// ([`writes_moved_before_navigation`]). `None` for any other stage, and for a write
///
/// - to the node itself (`.a | . = 5`), which replaces it rather than writing below it;
/// - whose right side or target writes as well;
/// - whose right side reads the node, where `nav` leads to several;
/// - that deletes, unless `may_del` says `nav` reaches mappings and sequences.
fn write_below_navigation(stage: &Expr, nav: &[Expr], may_del: &dyn Fn() -> bool) -> Option<Expr> {
    let below = |path: &Expr| {
        let mut steps = Vec::new();
        flatten_plain_pipe(path, &mut steps);
        Expr::Pipe(nav.iter().chain(steps).cloned().collect())
    };
    let target =
        |path: &Expr| (!is_the_node(path) && !holds_write(path)).then(|| Box::new(below(path)));
    let right_side = |value: &Expr| {
        if is_closed_literal(value) {
            return Some(Box::new(value.clone()));
        }
        (!nav.iter().any(iterates) && !holds_write(value)).then(|| Box::new(below(value)))
    };
    Some(match strip_parens(stage) {
        Expr::Assign { path, value } => Expr::Assign {
            path: target(path)?,
            value: right_side(value)?,
        },
        Expr::CompoundAssign { op, path, value } => Expr::CompoundAssign {
            op: *op,
            path: target(path)?,
            value: right_side(value)?,
        },
        Expr::AlternativeAssign { path, value } => Expr::AlternativeAssign {
            path: target(path)?,
            value: right_side(value)?,
        },
        Expr::Update { path, filter } => Expr::Update {
            path: target(path)?,
            filter: filter.clone(),
        },
        Expr::Builtin(Builtin::Del(path)) if may_del() => {
            Expr::Builtin(Builtin::Del(target(path)?))
        }
        _ => return None,
    })
}

/// The branches of a query that is itself a `,`, flattened through parentheses and nested commas
/// (`.x, (.y, .z)` is three), or `None` for any other query (#4856).
///
/// A comma is associative, so the outputs are the same in the same order, but each branch is then
/// a query of its own and can answer a node of the document (which carries comments, style and
/// anchors) or a computed value (which carries none) without the one erasing the other.
pub(super) fn top_level_comma_branches(expr: &Expr) -> Option<Vec<&Expr>> {
    fn unwrap(mut expr: &Expr) -> &Expr {
        while let Expr::Paren(inner) = expr {
            expr = inner;
        }
        expr
    }
    fn flatten<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match unwrap(expr) {
            Expr::Comma(branches) => {
                for branch in branches {
                    flatten(branch, out);
                }
            }
            other => out.push(other),
        }
    }
    let Expr::Comma(branches) = unwrap(expr) else {
        return None;
    };
    let mut out = Vec::with_capacity(branches.len());
    for branch in branches {
        flatten(branch, &mut out);
    }
    Some(out)
}

/// The largest document a `pick` or an `omit` replays the presentation of (#5003, #6906). The
/// replay converts the whole document with its comments, where the plain route reads only what is
/// picked: on a 10 MB document that was 2.7x the time and 3x the memory for the same output. Past
/// this size they print their result without the comments and styles of the nodes they kept, as
/// they did before.
const PICK_REPLAY_MAX_BYTES: usize = 1 << 20;

/// The program and the encoder stage `run_yq` appended to it, if that is how `expr` ends and the encoder
/// writes comments (`-o xml`, `-o lua`, #7156) or prints a node's own text (`-o shell`, `-o ini`, #7204).
pub(super) fn split_comment_encoder(expr: &Expr) -> Option<(Expr, &YqOutputEncoder)> {
    let Expr::Pipe(stages) = expr else {
        return None;
    };
    let (last, prefix) = stages.split_last()?;
    let Expr::Format(FormatType::YqOutput(encoder)) = last else {
        return None;
    };
    if !jq::yq_encoder_writes_comments(encoder) && !jq::yq_encoder_reads_spelling(encoder) {
        return None;
    }
    let inner = match prefix {
        [only] => only.clone(),
        _ => Expr::Pipe(prefix.to_vec().into()),
    };
    Some((inner, encoder))
}

/// The program and YAML encoder stage (`to_yaml`, `to_yaml(N)`, `@yaml`, or `tostring`) `expr`
/// ends with, with its resolved indent width and whether it keeps a trailing line break (#6933).
fn split_yaml_encoder(expr: &Expr) -> Option<(Expr, usize, bool)> {
    let Expr::Pipe(stages) = expr else {
        return None;
    };
    let (last, prefix) = stages.split_last()?;
    let (indent, trailing_newline) = match last {
        Expr::Format(FormatType::Yaml) => (2, true),
        Expr::Format(FormatType::YqYaml(n)) => (jq::stream::yq_encoder_indent_width(*n), true),
        Expr::Builtin(Builtin::ToString) => (jq::presentation_src::tostring_indent(), false),
        _ => return None,
    };
    let inner = match prefix {
        [only] => only.clone(),
        _ => Expr::Pipe(prefix.to_vec().into()),
    };
    Some((inner, indent, trailing_newline))
}

/// Extracts `(NAV, explode(.))` when `expr` is a non-empty static navigation followed by
/// `explode(.)` or `explode(..)` (#6933).
fn split_static_nav_explode(expr: &Expr) -> Option<(Expr, &Expr)> {
    let (nav, last) = split_static_nav_then_last(expr)?;
    matches!(
        last,
        Expr::MetaAssign {
            slot: MetaSlot::Explode,
            target,
            ..
        } if matches!(strip_parens(target), Expr::RecursiveDescent)
    )
    .then(|| (pipe_of(&nav), last))
}

/// The `evaluate_yaml_cursor_in_document` expression to run for the prefix `inner` of a YAML
/// encoder when it needs the document's presentation tree (#6933).
fn yaml_encoder_doc_expr<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    inner: &Expr,
) -> Option<Expr> {
    if let Some(written) = reorder_read_as_write(cursor, inner) {
        return Some(written);
    }
    if is_alias_sensitive_assign(inner) || split_trailing_static_nav(inner).is_some() {
        return Some(inner.clone());
    }
    if cursor.index().has_aliases() {
        let (nav, explode) = split_static_nav_explode(inner)?;
        return matches!(
            eval_with_cursor_using::<YqSemantics, _>(&nav, cursor),
            GenericResult::OneCursor(_)
        )
        .then(|| Expr::Pipe(vec![explode.clone(), nav].into()));
    }
    let (nav, _, _) = split_leading_static_nav(inner)?;
    matches!(
        eval_with_cursor_using::<YqSemantics, _>(&nav, cursor),
        GenericResult::OneCursor(_)
    )
    .then(|| inner.clone())
}

/// The single `\(expr)` slot of a yq string interpolation when it runs against the live cursor
/// to keep source style (#6933).
fn single_interpolation_slot<'e, W: AsRef<[u64]> + Clone>(
    expr: &'e Expr,
    cursor: YamlCursor<'_, W>,
) -> Option<&'e Expr> {
    let Expr::StringInterpolation(parts) = expr else {
        return None;
    };
    let [succinctly::jq::StringPart::Expr(slot)] = parts.as_slice() else {
        return None;
    };
    match slot.as_ref() {
        Expr::Pipe(stages)
            if matches!(
                stages.as_slice(),
                [
                    Expr::Array(_) | Expr::Object(_),
                    Expr::Builtin(Builtin::ToString)
                ]
            ) =>
        {
            Some(slot.as_ref())
        }
        other => split_yaml_encoder(other)
            .and_then(|(inner, _, _)| yaml_encoder_doc_expr(cursor, &inner))
            .map(|_| other),
    }
}

/// Returns `preamble` with explicit `---` marker lines stripped when `no_doc` is true (#4086).
pub(super) fn preamble_for_output(preamble: &str, no_doc: bool) -> String {
    if no_doc {
        preamble
            .split_inclusive('\n')
            .filter(|line| line.trim_end_matches(['\n', '\r', ' ', '\t']) != "---")
            .collect()
    } else {
        preamble.to_string()
    }
}

/// Renders a YAML container with its presentation tree for `to_yaml`, `@yaml` or `tostring`
/// (#6933).
fn format_yaml_value_from_tree(
    value: &OwnedValue,
    tree: &CommentTree,
    indent: usize,
    trailing_newline: bool,
) -> String {
    debug_assert!(matches!(
        value,
        OwnedValue::Array(_) | OwnedValue::Object(_)
    ));
    let needs_style = jq::tostring_style::carried_by(value);
    // #8909: a collection holding a dangling alias writes its value so `from_yaml` can read it
    // back (ADR-0018 rule 4(a)); a bare root alias keeps `*name` as in yq.
    let needs_anchor = tree.alias_name().is_none() && holds_alias_mark(tree);
    let adjusted_tree = if needs_style || needs_anchor {
        let mut cloned = tree.clone();
        if needs_style {
            apply_tostring_styles(value, None, &mut cloned);
        }
        if needs_anchor {
            enforce_anchor_soundness(value, &mut cloned, false);
        }
        Some(cloned)
    } else {
        None
    };
    let tree = adjusted_tree.as_ref().unwrap_or(tree);
    let config = OutputConfig {
        indent_str: " ".repeat(indent),
        ..OutputConfig::read_back_probe(false)
    };
    let mut text = emit_yaml_value(value, tree, &config, "", false);
    let anchor = tree.declared_anchor();
    let tag = block_container_tag(value, tree);
    text = match (anchor, tag.as_deref()) {
        (None, None) => text,
        (Some(anchor), None) if is_flow_safe(value, tree) => format!("&{anchor} {text}"),
        _ => format!("{}\n{text}", block_header(anchor, tag.as_deref())),
    };
    let head = prepend_head_comment_lines(String::new(), tree.meta().head_comment(), "");
    if !head.is_empty() {
        text = format!("{head}{text}");
    }
    if let Some(preamble) = tree.meta().preamble() {
        let leading =
            preamble_for_output(preamble, NO_DOC.load(std::sync::atomic::Ordering::SeqCst));
        text = format!("{leading}{text}");
    }
    text = if is_flow_safe(value, tree) {
        with_trailing_comment(text, &trailing_comment_suffix(tree, ""))
    } else {
        append_own_comment_line(text, tree.own(), "")
    };
    let root_foot = if tree.meta().foot_comment().is_empty() {
        tree.meta().value_foot()
    } else {
        tree.meta().foot_comment()
    };
    text = append_foot_comment_lines(text, root_foot, "").0;
    if trailing_newline {
        text.push('\n');
    } else if text.ends_with('\n') {
        text.pop();
    }
    text
}

/// Runs `f` with `formatter` active when `enabled` is true (#6933).
#[inline]
fn run_with_yaml_fmt<R>(
    enabled: bool,
    formatter: &impl Fn(&OwnedValue, Option<(usize, bool)>) -> Option<String>,
    f: impl FnOnce() -> R,
) -> R {
    if enabled {
        jq::presentation_src::with_yaml_formatter(formatter, f)
    } else {
        f()
    }
}

/// What the caller of [`evaluate_yaml_cursor_core`] does with its results, grouped so the function
/// stays within clippy's argument limits (as [`FallbackStreamState`] does).
pub(super) struct CoreRoute {
    /// The document's own snapshot, when the query runs on a node inside it.
    pub(super) pristine_override: Option<(OwnedValue, CommentTree)>,
    /// The results are printed as YAML documents, whole: a line comment yq's YAML encoder holds is
    /// placed on a later line of the same document (#7230). Not for a result another encoder writes,
    /// or one the caller navigates into before printing it, which places its own.
    pub(super) places_held_comments: bool,
    /// The caller encodes each result with a non-YAML output encoder (`format_yq_encoder_from_tree`)
    /// rather than the YAML printer, so a bare scalar result keeps its replayed presentation tree
    /// (for example `-o=kyaml` printing `# h` on `to_entries | .[0].key`, #9489) instead of skipping
    /// the replay or unwrapping the tree as YAML bare scalars do.
    pub(super) keeps_scalar_tree: bool,
}

impl CoreRoute {
    /// Results printed as YAML documents.
    pub(super) fn printed(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: true,
            keeps_scalar_tree: false,
        }
    }

    /// Results the caller navigates into or only inspects.
    pub(super) fn inner(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: false,
            keeps_scalar_tree: false,
        }
    }

    /// Results the caller encodes with a comment- or spelling-aware output encoder (#9489).
    fn for_encoder(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: false,
            keeps_scalar_tree: true,
        }
    }
}

/// Evaluate a jq expression directly on a YAML cursor.
///
/// This uses the generic evaluator to preserve position metadata (line/column).
/// Each result carries its parallel [`CommentTree`] (issue #710/#739) —
/// real for `OneCursor`/`ManyCursor` (still-live cursor); for every other
/// result (an already-materialized/computed value with no cursor of its
/// own) it's [`reconcile_presentation`]'s output against the pristine
/// document when `expr` is a shape-preserving write
/// ([`is_alias_sensitive_assign`]) and the caller wants comments at all
/// (`need_comments`). Supported pure reshapes instead get a traced side-tree
/// (#3615); other computed values get [`CommentTree::empty`]. See
/// [`CommentTree`]'s own doc comment for the provenance boundary.
pub(super) fn evaluate_yaml_cursor_core<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    need_comments: bool,
    strip_style: bool,
    sort_keys: bool,
    route: CoreRoute,
) -> Result<Vec<ResultWithComments>> {
    let _tostring_style = jq::tostring_style::enter();
    let CoreRoute {
        pristine_override,
        mut places_held_comments,
        mut keeps_scalar_tree,
    } = route;
    let check_json_ints = places_held_comments && JSON_OUTPUT_MODE.with(core::cell::Cell::get);
    if places_held_comments && SPLIT_NODES.with(|s| s.borrow().as_ref().is_some_and(|(_, e, _)| *e))
    {
        places_held_comments = false;
        keeps_scalar_tree = true;
    }
    // #7156: `-o xml` writes the comments of the node it is given, and a write or a built value holds
    // them in its presentation tree and not on a cursor. So the filter runs without its encoder, with
    // comments, and each result is encoded with the tree it came with.
    // A plain read is not taken here: the encoder reads its comments off the cursor, which keeps a
    // detail the tree does not (the line break a blank line leaves under a head comment).
    if let Some((inner, encoder)) = split_comment_encoder(expr).filter(|(inner, encoder)| {
        pristine_override.is_none()
            && (is_alias_sensitive_assign(inner)
                || reshape_presentation::needed(inner)
                || reshape_presentation::navigation_construction(inner)
                // #8629: a `reverse`, `unique` or `unique_by` of the document's own sequence keeps
                // the header `-o=props` writes, as `sort` does. The other encoders that write
                // comments are not taken here: they read what they print off the cursor.
                || (matches!(encoder, YqOutputEncoder::Props { .. })
                    && matches!(split_reorder_read(inner), Some((None, _)))))
    }) {
        let results = evaluate_yaml_cursor_core(
            cursor,
            &inner,
            sink,
            true,
            strip_style,
            sort_keys,
            CoreRoute::for_encoder(pristine_override),
        )?;
        let mut encoded = Vec::with_capacity(results.len());
        for (value, tree) in results {
            match jq::format_yq_encoder_from_tree(encoder, &value, &tree, Some(&cursor)) {
                Ok(text) => encoded.push((OwnedValue::String(text.into()), CommentTree::empty())),
                // The results before the one the encoder refuses are printed (#6923).
                Err(e) => {
                    sink.report(DiagStyle::Yq, &e, &no_location());
                    break;
                }
            }
        }
        return Ok(encoded);
    }
    // #6933: a reshape, flow-sequence reorder, write, or `explode(.)` piped into `to_yaml`,
    // `@yaml` or `tostring` evaluates its prefix with comments so style, comments and anchors
    // survive encoding.
    let mut allow_nav_meta_fallthrough = false;
    if let Some((inner, indent, trailing_newline)) = split_yaml_encoder(expr)
        .filter(|_| !cursor.index().is_json_sourced() && pristine_override.is_none())
    {
        let doc_expr = yaml_encoder_doc_expr(cursor, &inner);
        if doc_expr.is_some()
            || reshape_presentation::needed(&inner)
            || matches!(split_reorder_read(&inner), Some((None, _)))
        {
            let run_expr = doc_expr.as_ref().unwrap_or(&inner);
            let reports_before = sink.report_count();
            let results = if doc_expr.is_some() {
                let out = evaluate_yaml_cursor_in_document(
                    cursor, run_expr, sink, true, false, sort_keys,
                )?;
                clear_last_dom_origins();
                out
            } else {
                evaluate_yaml_cursor_core(
                    cursor,
                    run_expr,
                    sink,
                    true,
                    false,
                    sort_keys,
                    CoreRoute::for_encoder(None),
                )?
            };
            if sink.report_count() > reports_before {
                return Ok(Vec::new());
            }
            if results
                .iter()
                .all(|(v, _)| matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_)))
            {
                let scalar_tree = || {
                    if !trailing_newline
                        && !strip_style
                        && (keeps_scalar_tree
                            || WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst))
                    {
                        CommentTree::leaf(NodeMeta::empty().with_style("double"))
                    } else {
                        CommentTree::empty()
                    }
                };
                return Ok(results
                    .into_iter()
                    .map(|(v, tree)| {
                        let text = format_yaml_value_from_tree(&v, &tree, indent, trailing_newline);
                        let mut s = jq::SharableString::from(text);
                        if !trailing_newline {
                            jq::tostring_style::mark(&mut s);
                        }
                        (OwnedValue::String(s), scalar_tree())
                    })
                    .collect());
            }
            // Non-container results from `NAV | explode(.)` or scalar metadata writes fall
            // through to value encoding without triggering `#2679` on the outer encoder pipe.
            allow_nav_meta_fallthrough = doc_expr.is_some();
        } else {
            allow_nav_meta_fallthrough = split_static_nav_explode(&inner).is_some();
        }
    } else if let Some(slot) = single_interpolation_slot(expr, cursor)
        .filter(|_| !cursor.index().is_json_sourced() && pristine_override.is_none())
    {
        let reports_before = sink.report_count();
        let results = evaluate_yaml_cursor_core(
            cursor,
            slot,
            sink,
            need_comments,
            strip_style,
            sort_keys,
            CoreRoute::for_encoder(None),
        )?;
        if results.is_empty() && sink.report_count() == reports_before && sink.halted().is_none() {
            return Ok(vec![(OwnedValue::String("".into()), CommentTree::empty())]);
        }
        return Ok(results
            .into_iter()
            .take(1)
            .map(|(v, _)| (v, CommentTree::empty()))
            .collect());
    }
    // Snapshot alias-sync context from the pristine document *before*
    // evaluation, only when it could possibly matter (#711): an
    // assignment-family expression against a document that actually has
    // aliases. Everything else (JSON, plain reads, alias-free YAML) pays
    // nothing beyond this one bool check.
    // A decode failure anywhere in this function is an uncaught error like
    // any other (#1247): report it and yield no documents, exactly as the
    // `GenericResult::Error` arm below does.
    let has_aliases = cursor.index().has_aliases();
    // #1982 (code review): cursor-aware, not `generic_to_owned::<YqSemantics, _>(&cursor.value())`
    // -- the same "real cursor in scope but discarded" shape as the two sites
    // this PR fixed, so a tag-forced value's own pristine snapshot doesn't
    // silently resolve to the untagged type. Verified inert in practice today
    // (every alias-sensitive-assign scenario tried matched the oracle either
    // way, since #1351's `alias_identity` live-mirroring already produces a
    // correct value before this snapshot's own comparison runs) -- fixed
    // anyway since it costs nothing and closes the same gap defensively.
    let alias_sensitive = is_alias_sensitive_assign(expr);
    // #5469: resolve `keys` writes (`.c |= keys`, `. |= keys`, `.c = (.c | keys)`,
    // `.d = (.c | keys)`, ...) directly from the live YAML cursor so `<<` merge keys and
    // non-string keys survive and each key keeps its node presentation on write-back.
    let (rewritten_keys_expr, keys_write_overlays) = if alias_sensitive {
        match reshape_presentation::resolve_keys_writes(expr, &cursor, has_aliases) {
            Some((rewritten, overlays)) => (Some(rewritten), overlays),
            None => (None, Vec::new()),
        }
    } else {
        (None, Vec::new())
    };
    let expr = rewritten_keys_expr.as_ref().unwrap_or(expr);
    let before_reads = has_aliases && !alias_sensitive && writes_before_reads(expr);
    let branching_alias_write = has_aliases
        && !alias_sensitive
        && !before_reads
        && (alias_identity::is_branching_alias_write(expr)
            || navigated_write_may_share(expr, cursor)
            || alias_identity::copied_or_bound_alias_write(expr)
                .is_some_and(|src| src.is_none_or(|s| answers_hold_an_alias(s, cursor, true))))
        && aliases_expand_within_bounds(&cursor);
    let alias_ctx = match (has_aliases
        && (alias_sensitive || before_reads || branching_alias_write))
        .then(|| generic_to_owned_cursor::<YqSemantics, _>(&cursor))
    {
        Some(pristine) => {
            let Some(pristine) = sink.materialize(DiagStyle::Yq, pristine, &no_location()) else {
                return Ok(Vec::new());
            };
            let (merged, merged_mappings) = succinctly::yaml::collect_merge_info(cursor);
            Some((
                pristine,
                collect_alias_groups(cursor),
                merged,
                merged_mappings,
            ))
        }
        None => None,
    };
    // The passes below compare a result with the document path by path, so they run only where the
    // result is the document; the evaluator's own redirect (further down) needs no such thing.
    let alias_sync_ctx = alias_ctx.as_ref().filter(|_| alias_sensitive);

    // Snapshot the pristine presentation tree *before* evaluation too
    // (#739, ADR-0017): same shape-preserving-write gate as `alias_sync_ctx`
    // above (no aliases required here - a write-family expression against
    // any YAML document can lose style/comments, not just an aliased one),
    // and only when the caller can use the result at all (`need_comments`).
    // `no_comments` below reconciles this against each result document once
    // evaluation finishes.
    //
    // #6880: a subtree of the pristine tree that says nothing (no comment, quoting, flow style,
    // anchor, tag or spelling on any node of it) is one node per node of the subtree for no
    // information: 85 MiB at 20 MiB of `users`, and `reconcile_presentation` builds a second
    // tree of the same size from it. The walk holds the one-word empty tree for each such
    // subtree as it finishes it, which every read answers the same, and
    // `reconcile_presentation` turns into an empty result without a walk. Not when something
    // reads or writes the tree by position or by shape: an alias mark is matched against it, a
    // metadata write (`style =`, `head_comment =`, `tag =`, ...) places something into it, and a
    // plain assignment from a read copies a source subtree's presentation.
    // The gate is read only when the snapshot is taken: a read, or a run with no use for
    // comments, does not walk the expression for it.
    let prune_silent_subtrees = || {
        !has_aliases
            && count_meta_assigns(expr) == 0
            && !writes_tag(expr)
            && !assign_reads_tree_by_shape(expr)
    };
    // #9005: a `load`ed file brings its own `<<` keys, whatever the input holds, and
    // `-o=json` needs its merge records to expand a nested one.
    let keep_merge_tree = !succinctly::yaml::merge_anchor_to_spec()
        && (succinctly::yaml::may_hold_merge_keys(cursor) || prints_loaded_document(expr));
    let presentation_sync_ctx = match ((need_comments || writes_tag(expr) || keep_merge_tree)
        && is_alias_sensitive_assign(expr))
    .then(|| match pristine_override {
        Some(sub) => Ok(sub),
        None if prune_silent_subtrees() => {
            to_owned_with_comments_pruned::<_, YqSemantics>(&cursor.value(), Some(&cursor))
        }
        None => to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)),
    }) {
        Some(snapshot) => {
            let Some(snapshot) = sink.materialize(DiagStyle::Yq, snapshot, &no_location()) else {
                return Ok(Vec::new());
            };
            Some(snapshot)
        }
        None => None,
    };

    // ADR-0030 P2 (#5429): a read printed as YAML keeps, on each array element the evaluator
    // copied from a node, that node's presentation, resolved from the handle the element carries.
    // A write reconciles its own presentation by position and is not given handles; nor is a run
    // whose output is no YAML unless it encodes a YAML string (`to_yaml`, `@yaml`, `tostring`,
    // #6933). JSON-sourced input carries no YAML flow style to preserve.
    let json_sourced = cursor.index().is_json_sourced();
    let encodes_yaml =
        !need_comments && !json_sourced && jq::presentation_src::expr_encodes_yaml(expr);
    let _presentation_gate = ((need_comments || encodes_yaml) && presentation_sync_ctx.is_none())
        .then(|| jq::presentation_src::enter(DocumentCursor::document_token(&cursor)));
    // Whether a result's tree is reconciled against the document's (a write, #739, or the replay of
    // an entries operator below), and so can hold a comment a write moved off its line (#7230).
    let mut reconciles = presentation_sync_ctx.is_some();
    // What the trees a replay below read said, where it gave the result a tree with an `*alias`
    // mark (#8273).
    let mut replay_origin: Option<ReplayOrigin> = None;
    // Whether a replay below produced a tree carrying an `*alias` mark or a `<<: *anchor` merge
    // record that needs anchor/merge soundness validation when the outer input has no aliases
    // (#8273, #8281).
    let mut replay_needs_soundness = false;

    // Resolve every `PATH <slot> = value` / `PATH <slot> |= filter` (#798)
    // in `expr` before evaluation begins, starting from the pristine
    // document and re-evaluating each earlier pipe stage to reach the
    // document each write actually sees -- comment/style/anchor never
    // depend on which result document is being produced (unlike a real
    // `set_path` write), so there's exactly one answer to compute
    // regardless of how many results `expr` yields, and computing it now
    // lets a validation failure (`unknown style bogus`) suppress the whole
    // result the same way `sink.materialize`'s other early returns in this
    // function already do, matching real yq's own "error, no document
    // printed" contract for this case.
    let resolved_meta_writes = match presentation_sync_ctx.as_ref() {
        Some((pristine, pristine_tree))
            if need_comments || writes_tag(expr) || writes_explode(expr) =>
        {
            match resolve_meta_assign_writes(
                expr,
                pristine,
                || {
                    has_aliases
                        || cursor.index().has_explicit_tags()
                        || succinctly::yaml::may_hold_merge_keys(cursor)
                },
                Some(pristine_tree),
                sink,
            ) {
                Some(writes) => writes,
                None => return Ok(Vec::new()),
            }
        }
        Some(_) => Vec::new(),
        // A route that keeps no comments of its own (several results, a constructed value, a
        // bind) cannot place a head, foot or `comments` write, and before #2796 raised for them
        // from the evaluator: say so instead of printing without it. A route with no use for
        // comments at all (`-o json`) has nothing to lose.
        None if need_comments && writes_head_foot_or_comments(expr) => {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "head_comment/foot_comment/comments = ... is only supported as a top-level \
                     pipe stage of a plain write (#2796)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        // The same refusal for a write behind a navigation (#2679) that
        // `evaluate_yaml_cursor` did not take (a path to one existing node whose write reads no
        // context of its own): `.[] | .b line_comment = "x"` places the comment on a node of a
        // *navigated* subtree, which this route has no tree for, and it was dropped without a
        // word -- the outcome #798's own triage ruled out. Only that shape: a write that a
        // later stage replaces (`.a style = "double" | .a + 1`) has nothing to lose.
        None if need_comments
            && !allow_nav_meta_fallthrough
            && meta_write_behind_navigation(expr) =>
        {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "metadata assignment (line_comment/style/anchor = ...) is not supported \
                     behind a navigation that is not a path to one existing node (`.a.b`, \
                     `.[0]`), one that reads the node's own context (`key`, `path`, `line`, a \
                     comment), a document with an alias in it, or a stage that calls a \
                     `def` (#2679)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        // `tag =` has a value effect even under `-o json`, so a route that places no metadata
        // write (a comma, a construction, a bind) refuses it too (#2796).
        None if writes_tag(expr) => {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "tag = ... is only supported as a top-level pipe stage of a plain write \
                     (#2796)",
                ),
                &no_location(),
            );
            return Ok(Vec::new());
        }
        None => Vec::new(),
    };

    let int_mapping_keys = jq::walk::contains_builtin(expr, |b| {
        matches!(b, Builtin::Del(_) | Builtin::DelPaths(_))
    })
    .then(|| jq::collect_int_mapping_keys(cursor));
    let int_keys_slice = int_mapping_keys.as_deref().unwrap_or(&[]);
    let alias_groups = alias_sync_ctx.map_or(&[][..], |(_, groups, _, _)| groups.as_slice());

    // #9166: a fold that copies document nodes is read by the passes as the one write that copies
    // them all. Not beside a `<<`, through which a path reaches another mapping's node.
    let fold_write = presentation_sync_ctx
        .as_ref()
        .filter(|_| need_comments && !succinctly::yaml::may_hold_merge_keys(cursor))
        .and_then(|(pristine_value, tree)| fold_copies::as_one_write(expr, pristine_value, tree));
    let written = fold_write.as_ref().unwrap_or(expr);

    // A value operand that is computed but still names one node (`.b // 0`, `select(true)`) or
    // runs under `as` bindings (#5249, #8516, #8742) is resolved into static reads for staged
    // reconciliation and the three presentation passes below. Resolved before `alias_identity` is
    // entered so probes run without mutating alias-sync state; skipped when `!need_comments`
    // (e.g. `-o=json`) because no presentation is emitted.
    let resolved_del = presentation_sync_ctx
        .as_ref()
        .filter(|_| need_comments)
        .and_then(|(pristine_value, _)| {
            resolve_data_dels(written, cursor, pristine_value, has_aliases)
        });
    let analysed = resolved_del.as_ref().unwrap_or(written);
    let resolved_chain = if need_comments {
        presentation_sync_ctx
            .as_ref()
            .and_then(|(pristine_value, pristine)| {
                resolve_computed_assign_value(
                    analysed,
                    pristine_value,
                    pristine,
                    alias_groups,
                    int_keys_slice,
                    succinctly::yaml::may_hold_merge_keys(cursor),
                )
            })
    } else {
        None
    };
    let pass_expr = resolved_chain.as_ref().map_or(analysed, |r| &r.expr);
    let drop_expr = resolved_chain
        .as_ref()
        .map_or(analysed, ResolvedAssignChain::drop_expr);
    let pristine_var_copies = resolved_chain
        .as_ref()
        .map_or(&[][..], |r| r.pristine_copies.as_slice());

    // #1351: for the duration of the write, let the evaluator's write entry
    // points see which positions share a node, so a path descending *through*
    // an alias (`.b.p = 9` on `b: *x`) lands on the anchor's node and every
    // alias slot follows -- see `jq::alias_identity`. Same gate as the sync
    // context above: nothing is installed for a read or an alias-free document.
    let mut alias_identity_guard =
        alias_ctx
            .as_ref()
            .map(|(pristine, groups, merged, merged_mappings)| {
                alias_identity::enter(
                    alias_identity::AliasTable::from_groups(groups.clone())
                        .with_merged(merged.clone())
                        .with_merged_mappings(merged_mappings.clone())
                        .with_pristine(pristine.clone()),
                )
            });
    // Which paths this write actually touches (#870), resolved from the
    // AST alone. Computed only when there is a pristine tree to reconcile
    // against at all, so a plain read pays nothing; `None` (a non-static
    // path) reconciles exactly as it did before #870.
    // #8234: a write whose right side yq never reads leaves the document as `PATH = null` does, so
    // where its own targets cannot be told (a right side that is no literal, past a `[]`), the
    // nodes it creates are those of that write (`.r["0"][] = error("m")` creates the string key
    // `"0"`). Asked under the alias table above, as the evaluator asks it.
    let write_targets = presentation_sync_ctx
        .as_ref()
        .and_then(|(pristine, _)| {
            collect_write_targets_with_aliases_and_int_keys(
                analysed,
                Some(pristine),
                alias_groups,
                int_keys_slice,
            )
            .or_else(|| {
                let placeholder = jq::yq_unread_rhs_write(expr, pristine)?;
                collect_write_targets_with_aliases_and_int_keys(
                    &placeholder,
                    Some(pristine),
                    alias_groups,
                    int_keys_slice,
                )
            })
        })
        .unwrap_or_default();
    // #4856: a query that is itself a `,` is answered branch by branch (see
    // `top_level_comma_branches`), so a node among computed values keeps its presentation.
    let comma_branches = top_level_comma_branches(expr);
    // A value with no live cursor of its own (an assignment/`del()`
    // result, a computed value, ...) has no comment/style to read directly
    // - but if it came from a shape-preserving write, `presentation_sync_ctx`
    // lets it recover whatever the write didn't touch instead of falling
    // back to genuinely empty (#739).
    // #7231: a chain that writes one node twice is reconciled a stage at a time, the presentation a
    // copy brings included (`staged` then keeps the whole-query copy pass below from running).
    // Not for a document with aliases, whose writes the evaluator redirects through them.
    let chained_stages = presentation_sync_ctx
        .as_ref()
        .filter(|_| !has_aliases)
        .and_then(|_| chained_write_stages(pass_expr, &write_targets));
    // #5431: stage-by-stage reconcile when a pipe modifies or deletes inside an array and then
    // rewrites that array whole (prepend, append, reverse, sort, ...).
    let array_rewrite_stages = presentation_sync_ctx
        .as_ref()
        .filter(|_| !has_aliases)
        .and_then(|(pristine, _)| array_rewrite_pipe(pass_expr, pristine));
    let staged = std::cell::Cell::new(false);
    // #8137: a value the filter constructs outright (`{"1": 5}`) has string keys, which a key
    // spelled like another type shows by being quoted. Only worked out when some key needs it.
    let constructed_keys = presentation_sync_ctx
        .is_none()
        .then(|| KeyShape::of(expr))
        .filter(KeyShape::needs_marks);
    // #8137: only a filter that is one write, with nothing but `del`s beside it (#9193), so that no
    // other stage replaces a node or writes a key the write spelled.
    let lone_write = is_one_write_among_dels(expr);
    let self_del_batches: std::cell::RefCell<Vec<Vec<jq::RemovalOp>>> =
        std::cell::RefCell::new(Vec::new());
    let has_unconditional_self_del = has_unconditional_self_deleting_update(expr);
    let no_comments = |v: OwnedValue| {
        let mut comments =
            presentation_sync_ctx
                .as_ref()
                .map_or_else(CommentTree::empty, |(pristine, tree)| {
                    let by_stage = array_rewrite_stages
                        .as_deref()
                        .and_then(|stages| {
                            reconcile_array_rewrites_by_stage(
                                pristine,
                                tree,
                                &v,
                                stages,
                                int_keys_slice,
                            )
                        })
                        .or_else(|| {
                            chained_stages.as_deref().and_then(|stages| {
                                reconcile_presentation_by_stage(
                                    pristine,
                                    tree,
                                    &v,
                                    stages,
                                    int_keys_slice,
                                )
                            })
                        });
                    staged.set(staged.get() || by_stage.is_some());
                    by_stage.unwrap_or_else(|| {
                        let batches = self_del_batches.borrow();
                        if !batches.is_empty()
                            && (write_targets.is_empty() || !has_unconditional_self_del)
                        {
                            if let Some((adj_val, adj_tree)) =
                                apply_self_delete_batches(pristine, tree, &batches)
                            {
                                return reconcile_presentation(
                                    &adj_val,
                                    &adj_tree,
                                    &v,
                                    &write_targets,
                                );
                            }
                        }
                        reconcile_presentation(pristine, tree, &v, &write_targets)
                    })
                });
        if let Some((pristine, _)) = presentation_sync_ctx.as_ref().filter(|_| lone_write) {
            // The writes alone: a `del` spells no key, and there can be one for every member.
            // Beside one, only a write that replaces a node: its keys are all its own, where a
            // path's may name a node the `del` has moved (`del(.a[0]) | .a[]["1"] = 5`).
            let beside_del = write_targets.iter().any(|t| t.kind == WriteKind::Del);
            let sets: Vec<WriteTarget> = write_targets
                .iter()
                .filter(|t| {
                    t.kind == WriteKind::Set
                        && (!beside_del
                            || t.literal_keys.as_ref().is_some_and(|keys| keys.replaces()))
                })
                .cloned()
                .collect();
            mark_string_keys(pristine, &v, &mut comments, &sets, || {
                has_aliases || succinctly::yaml::may_hold_merge_keys(cursor)
            });
        }
        if let Some((_, tree)) = presentation_sync_ctx.as_ref() {
            mark_recreated_string_keys(expr, tree, &v, &mut comments, &write_targets);
        }
        let comments = match presentation_sync_ctx.as_ref() {
            Some((pristine, tree)) => {
                let comments =
                    with_later_scalar_root_comments(&cursor, pristine, tree, &v, comments);
                let comments = without_scalar_root_head_after_bom(&cursor, &v, comments);
                if write_targets.is_empty() {
                    comments
                } else {
                    with_deleted_trailing_empty_foot(pristine, tree, &v, comments)
                }
            }
            None => comments,
        };
        (v, comments)
    };
    // `to_owned_with_comments` builds a full parallel `IndexMap`/`Vec` tree
    // alongside the `OwnedValue` one, just to carry comment text - wasted
    // work when the caller can't use it (`-o json`'s output never reads
    // `CommentTree` at all; see `output_value`'s JSON branch) (#710).
    //
    // #1982: the `need_comments == false` arm must still resolve through
    // the *cursor* (`generic_to_owned_cursor`, #747's tag-aware
    // materializer), not `generic_to_owned::<YqSemantics, _>(&c.value())` -- the latter
    // takes a bare value with no cursor attached, so an explicit tag
    // (`!!str 5`, `!!int "5"`, ...) has nowhere to be read from and
    // silently stops applying the moment `-o json` sets `need_comments`
    // to `false`. Confirmed live against yq v4.53.3: `!!str 5` must stay
    // the string `"5"` under `-P -o json` exactly as it does under `-P`'s
    // YAML output, which already went through the cursor-aware path.
    let owned_with_comments = |c: &YamlCursor<'_, W>| {
        if check_json_ints {
            if let Some(err) = succinctly::jq::yq_cursor_json_int_error(&c.value(), Some(c)) {
                return Err(err);
            }
        }
        if need_comments || keep_merge_tree {
            // The document-root/first-document/scalar-vs-collection gating
            // for a bare result's standalone head/foot now lives in
            // `to_owned_with_comments` itself (#2795 PR B review), since
            // the write path's pristine snapshot (`presentation_sync_ctx`
            // above) needs the exact same rule and was missing it.
            to_owned_with_comments::<_, YqSemantics>(&c.value(), Some(c)).map(|(v, comments)| {
                let comments = without_scalar_root_head_after_bom(c, &v, comments);
                (v, comments)
            })
        } else {
            generic_to_owned_cursor::<YqSemantics, _>(c).map(no_comments)
        }
    };

    // ADR-0030 P2 (#5429): a built value with the presentation its arrays' handles resolve to, under
    // the gate opened above; any other value as `no_comments` gives it.
    let with_source_presentation = |v: OwnedValue| match _presentation_gate
        .as_ref()
        .and_then(|_| source_presentation::tree_of(&v, &cursor))
    {
        Some(tree) => (v, tree),
        None => no_comments(v),
    };

    // Convert GenericResult to Vec<ResultWithComments>
    //
    // `One`/`Many` (as opposed to `OneCursor`/`ManyCursor`) only ever arise
    // from `eval_generic.rs`'s cursor-loss cascade, which requires an
    // already-cursor-less value to begin with (e.g. via the cursor-less
    // `eval()` entry point `jq`'s DOM path uses) — this function always
    // starts `eval_with_cursor_using` from a real `cursor`, so these two
    // arms are defensive/unreachable here today, kept for exhaustiveness
    // over the shared `GenericResult` enum.
    let convert = |sink: &mut ErrorSink,
                   result: GenericResult<_>|
     -> Result<Vec<ResultWithComments>> {
        match result {
            GenericResult::One(v) => {
                let Some(v) = sink.materialize(
                    DiagStyle::Yq,
                    generic_to_owned::<YqSemantics, _>(&v),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                Ok(vec![no_comments(v)])
            }
            GenericResult::OneCursor(c) => {
                let Some(v) =
                    sink.materialize(DiagStyle::Yq, owned_with_comments(&c), &no_location())
                else {
                    return Ok(Vec::new());
                };
                Ok(vec![v])
            }
            GenericResult::Many(vs) => {
                let Some(vs) = sink.materialize(
                    DiagStyle::Yq,
                    vs.iter()
                        .map(generic_to_owned::<YqSemantics, _>)
                        .collect::<core::result::Result<Vec<_>, _>>(),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                Ok(vs.into_iter().map(&no_comments).collect())
            }
            GenericResult::ManyCursor(cs) => {
                let Some(vs) = sink.materialize(
                    DiagStyle::Yq,
                    cs.iter()
                        .map(owned_with_comments)
                        .collect::<core::result::Result<Vec<_>, _>>(),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                Ok(vs)
            }
            // This is the DOM/slow path (`evaluate_yaml_direct_filtered`'s
            // fallback), reached only when `can_use_m2_streaming` rejects the
            // expression or a flag (`--sort-keys`, color, `--tab`, `--slurp`,
            // `--null-input`, named vars, ...) forces DOM output for every query
            // shape, not just `keys_unsorted`. `syq 'keys_unsorted'` under
            // default flags takes the M2 fast path instead, which streams each
            // key from `fields` without materializing (#685); this arm stays a
            // plain materializing fallback since the DOM path materializes
            // everything else here too. Sort iff `sorted` (#683) -- though in
            // practice `sorted` is always `false` here: `run_yq` always parses
            // in `ParserMode::Yq`, where the `keys` keyword itself resolves to
            // `Builtin::KeysUnsorted` (matching real yq's document-order
            // semantics, see `parser.rs`'s `keys`/`keys_unsorted` handling), so
            // `Builtin::Keys` can never reach this arm through the `yq` CLI.
            // Handled anyway for exhaustiveness and because the generic
            // evaluator is shared with `jq` (#140's `Pipe` dispatch is generic
            // over `V: DocumentValue`).
            GenericResult::LazyKeys {
                fields,
                sorted,
                collapse,
            } => {
                let Some(mut keys) = sink.materialize(
                    DiagStyle::Yq,
                    effective_keys(&fields, collapse),
                    &no_location(),
                ) else {
                    return Ok(Vec::new());
                };
                if sorted {
                    keys.sort();
                }
                let value = OwnedValue::Array(keys.into_iter().map(OwnedValue::string).collect());
                // #5469: each key is its node, so it keeps that node's anchor, tag, quoting or
                // alias, as the streaming route writes it. A sorted result is in another order.
                let tree = (need_comments && !sorted)
                    .then(|| reshape_presentation::key_nodes(&fields, collapse))
                    .flatten();
                Ok(vec![match tree {
                    Some(tree) => (value, tree),
                    None => no_comments(value),
                }])
            }
            // Same reasoning as `LazyKeys` above, for array `keys`/
            // `keys_unsorted` (#684).
            GenericResult::LazyIndexRange(len) => Ok(vec![no_comments(OwnedValue::Array(
                (0..len).map(|i| OwnedValue::Int(i as i64)).collect(),
            ))]),
            // Same reasoning as `LazyKeys`/`LazyIndexRange` above, for a
            // composed `map` chain (#724, #725) that never resolved into a
            // narrower shape before reaching this materializing DOM boundary.
            //
            // A sequence whose elements are still document nodes keeps what each node
            // carries (its tag, comment, anchor and quoting), as `map(.)` does (#5429). A
            // mapping's key node is one of them: yq prints it quoted as written (#5445).
            GenericResult::LazySeq(seq) => {
                let keeps_nodes = need_comments && presentation_sync_ctx.is_none();
                let built = if keeps_nodes {
                    let (flow, tagged) = (seq.is_yq_flow_map(), seq.is_yq_tagged_map());
                    // ADR-0030 P2 (#5429): an element the evaluator built (`map({"k": .a})`) keeps
                    // the presentation its handles resolve to.
                    seq.drain_atomic().map(|items| {
                        reshape_presentation::sequence_of_nodes_with(items, |v| {
                            _presentation_gate
                                .as_ref()
                                .and_then(|_| source_presentation::tree_of(v, &cursor))
                        })
                        .map(|(val, mut tree)| {
                            apply_yq_map_meta(&mut tree, flow, tagged);
                            (val, tree)
                        })
                    })
                } else {
                    seq.materialize_atomic::<YqSemantics>()
                        .map(|v| Ok(no_comments(v)))
                };
                match built {
                    Ok(Ok(pair)) => Ok(vec![pair]),
                    Ok(Err(e)) | Err(jq::Control::Error(e)) => {
                        sink.report(DiagStyle::Yq, &e, &no_location());
                        Ok(vec![])
                    }
                    Err(jq::Control::Break(label)) => {
                        sink.report_break(DiagStyle::Yq, &label, &no_location());
                        Ok(vec![])
                    }
                    Err(jq::Control::Halt(code)) => {
                        sink.request_halt(code);
                        Ok(vec![])
                    }
                }
            }
            // jq mode builds this; yq never does, but the DOM boundary answers it
            // as the owned object it stands for (#4044).
            GenericResult::LazyObject(obj) => {
                let object = sink.materialize(
                    DiagStyle::Yq,
                    obj.materialize_atomic::<YqSemantics>(),
                    &no_location(),
                );
                Ok(object.map(no_comments).into_iter().collect()) // patchcov: coverage tolerate-line reason="unreachable: only jq mode builds a LazyObject; this arm is the exhaustiveness answer for the shared enum (#4044)"
            }
            GenericResult::None => Ok(vec![]),
            // Real yq streams nothing before a top-level error/break — a
            // `Partial`'s already-produced prefix is discarded the same way an
            // outright `Error`/`Break` already is (#2392). `Halt` is the one
            // control that keeps its prefix (jq's own `halt` contract, #791/
            // #1897), so it stays its own arm below.
            // An `-o=<format>` encoder runs while yq prints, so the results before the one it
            // refuses are printed (#6923).
            GenericResult::Partial(vs, jq::Control::Error(e)) if e.is_output_encoder() => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                Ok(vs.into_iter().map(no_comments).collect())
            }
            GenericResult::Error(e) | GenericResult::Partial(_, jq::Control::Error(e)) => {
                sink.report(DiagStyle::Yq, &e, &no_location());
                Ok(vec![])
            }
            GenericResult::Owned(v) => Ok(vec![with_source_presentation(v)]),
            GenericResult::ManyOwned(vs) => {
                Ok(vs.into_iter().map(with_source_presentation).collect())
            }
            GenericResult::Break(label) | GenericResult::Partial(_, jq::Control::Break(label)) => {
                sink.report_break(DiagStyle::Yq, &label, &no_location());
                Ok(vec![])
            }
            // `halt`/`halt_error` (#791): not a diagnostic, so no `sink.report*`
            // call — `request_halt` records the exit code for the caller's loop
            // to short-circuit on, without touching `hit`/`report_count`.
            GenericResult::Halt(code) => {
                sink.request_halt(code);
                Ok(vec![])
            }
            // The outputs already produced no longer vanish behind the failure
            // (#400, #494) — but only for `Halt`; see the merged `Error`/`Break`
            // arms above (#2392).
            GenericResult::Partial(vs, jq::Control::Halt(code)) => {
                sink.request_halt(code);
                Ok(vs.into_iter().map(no_comments).collect())
            }
        }
    };
    let alias_rebased;
    let rebased_groups;
    let cleared_merges;
    let trimmed_merges;
    // #9000, #9001: a write that replaced a container above an anchor or a merge source took the
    // sharing apart.
    let detached;
    // #2427: a comma whose results' origins are read keeps its branches apart only when each
    // branch's origin is known from its text (`.name, "x"`); any other is evaluated whole on the
    // route that reads each result's origin, as the M2 route does. Internal `CoreRoute::inner`
    // probes and write-prefix passes never record per-result origins (#9474).
    let read_origins =
        (places_held_comments || keeps_scalar_tree) && dom_reads_origins(cursor.document_index());
    let tok = DocumentCursor::document_token(&cursor);
    let mut local_nodes = ((places_held_comments || keeps_scalar_tree)
        && SPLIT_NODES.with(|s| s.borrow().as_ref().is_some_and(|(t, _, _)| *t == tok)))
    .then(Vec::new);
    fn cursor_ids<V: DocumentValue>(r: &GenericResult<V>) -> Option<Vec<Option<usize>>> {
        match r {
            GenericResult::OneCursor(c) => Some(vec![Some(c.node_id())]),
            GenericResult::ManyCursor(cs) => Some(cs.iter().map(|c| Some(c.node_id())).collect()),
            _ => None,
        }
    }
    let mut conv = |sink: &mut ErrorSink, r: GenericResult<_>| {
        let ids = local_nodes.as_ref().and_then(|_| cursor_ids(&r));
        let pairs = convert(sink, r)?;
        if let Some(n) = local_nodes.as_mut() {
            match ids {
                Some(ids) if ids.len() == pairs.len() => n.extend(ids),
                _ => n.extend(std::iter::repeat_n(None, pairs.len())),
            }
        }
        Ok::<_, anyhow::Error>(pairs)
    };
    let branch_origins = read_origins.then(|| {
        comma_branches
            .as_ref()
            .and_then(|branches| dom_branch_origins(branches, cursor.document_index()))
    });
    let comma_branches = comma_branches.filter(|_| !matches!(branch_origins, Some(None)));
    let branch_origins = branch_origins.flatten();
    let use_yaml_fmt = _presentation_gate.is_some() && !json_sourced;
    let yaml_from_sources = |v: &OwnedValue, yaml: Option<(usize, bool)>| {
        if !matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_)) {
            return None;
        }
        let tree = source_presentation::tree_of(v, &cursor)?;
        Some(match yaml {
            Some((indent, trailing_newline)) => {
                format_yaml_value_from_tree(v, &tree, indent, trailing_newline)
            }
            // `@props` / `to_props`.
            None => jq::format_yq_props_from_tree(v, &tree),
        })
    };
    let mut docs = match comma_branches {
        None => {
            let self_del_guard = presentation_sync_ctx
                .is_some()
                .then(jq::yq_self_delete_log::enter);
            // #2427: each result with its document and file, as yq's printer reads them.
            let with_origins = read_origins.then(|| {
                run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                    generic_results_with_origins(expr, cursor)
                })
            });
            let result = match with_origins {
                Some(_) => GenericResult::None,
                None => run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                    eval_with_cursor_using::<YqSemantics, _>(expr, cursor)
                }),
            };
            alias_rebased = alias_identity::was_rebased();
            rebased_groups = alias_identity::rebased_groups();
            cleared_merges = alias_identity::cleared_merges();
            trimmed_merges = alias_identity::trimmed_merge_lists();
            detached = alias_identity::detached_tables();
            *self_del_batches.borrow_mut() = jq::yq_self_delete_log::take();
            drop(self_del_guard);
            drop(alias_identity_guard.take());
            match with_origins {
                Some((results, origins)) => {
                    // As one result: a failure anywhere prints nothing (#2392).
                    let reports = sink.report_count();
                    // Sized as the results: every document's results are kept until the run
                    // prints them.
                    let mut converted = Vec::with_capacity(results.len());
                    let mut converted_origins = Vec::with_capacity(results.len());
                    let mut origins = origins.into_iter();
                    for result in results {
                        let origin = origins.next();
                        let pairs = run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                            conv(sink, result)
                        })?;
                        if let Some(origin) = origin {
                            converted_origins.extend(std::iter::repeat_n(origin, pairs.len()));
                        }
                        converted.extend(pairs);
                        if sink.halted().is_some() {
                            break;
                        }
                    }
                    if sink.report_count() != reports {
                        converted.clear();
                        converted_origins.clear();
                    }
                    set_last_dom_origins(converted_origins);
                    Ok(converted)
                }
                None => run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || conv(sink, result)),
            }
        }
        Some(branches) => {
            // Each branch is evaluated and converted on its own: a node keeps the comments, style
            // and anchors its cursor carries, a computed value has none (#4856). An error anywhere
            // prints nothing, as for the whole query (#2392), and a `halt` keeps what came before.
            let self_del_guard = presentation_sync_ctx
                .is_some()
                .then(jq::yq_self_delete_log::enter);
            let mut all: Vec<ResultWithComments> = Vec::new();
            let mut all_origins: Vec<jq::ResultOrigin> = Vec::new();
            let mut failed = false;
            for (at, branch) in branches.into_iter().enumerate() {
                let _ = jq::yq_self_delete_log::take();
                let reports = sink.report_count();
                let branch_result = run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                    eval_with_cursor_using::<YqSemantics, _>(branch, cursor)
                });
                *self_del_batches.borrow_mut() = jq::yq_self_delete_log::take();
                let converted = run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                    conv(sink, branch_result)
                })?;
                if sink.report_count() != reports {
                    failed = true;
                    break;
                }
                if let Some(origins) = &branch_origins {
                    all_origins.extend(std::iter::repeat_n(origins[at], converted.len()));
                }
                all.extend(converted);
                if sink.halted().is_some() {
                    break;
                }
            }
            alias_rebased = alias_identity::was_rebased();
            rebased_groups = alias_identity::rebased_groups();
            cleared_merges = alias_identity::cleared_merges();
            trimmed_merges = alias_identity::trimmed_merge_lists();
            detached = alias_identity::detached_tables();
            drop(self_del_guard);
            drop(alias_identity_guard.take());
            if branch_origins.is_some() {
                set_last_dom_origins(if failed { Vec::new() } else { all_origins });
            }
            Ok(if failed { Vec::new() } else { all })
        }
    };
    if let Some(n) = local_nodes.filter(|n| docs.as_ref().is_ok_and(|r| n.len() == r.len())) {
        SPLIT_NODES.with(|s| {
            if let Some((_, _, slot)) = s.borrow_mut().as_mut() {
                *slot = n;
            }
        });
    }

    // #3615: only containers need source style: bare scalar results strip
    // it below. Trace after evaluation so errors and scalar computations
    // pay no presentation snapshot cost. The source cursor is immutable.
    // The allowlist excludes effects and context-sensitive expressions.
    // The generic evaluator owns semantics, including typed/duplicate keys;
    // a mismatching trace must not supply a guessed tree.
    let mut document_tree: Option<CommentTree> = None;
    if (need_comments || keep_merge_tree) && reshape_presentation::navigation_construction(expr) {
        // #865: a construction of plain reads is replayed from the nodes it names.
        if let Ok(results) = &mut docs {
            if results.len() == 1
                && (keeps_scalar_tree
                    || matches!(results[0].0, OwnedValue::Array(_) | OwnedValue::Object(_)))
            {
                if let Some((traced, tree)) =
                    reshape_presentation::trace_navigation_construction(expr, &cursor)
                {
                    if results[0].0 == traced
                        || reshape_presentation::matches_listed_keys(&results[0].0, &traced, &tree)
                    {
                        results[0].1 = tree;
                        if holds_write(expr) {
                            reconciles = true;
                        }
                    }
                }
            }
        }
    } else if ((need_comments && reshape_presentation::needed(expr))
        || (!need_comments && keep_merge_tree && reshape_presentation::needed_for_merge_tree(expr)))
        && (cursor.text().len() <= PICK_REPLAY_MAX_BYTES
            || !reshape_presentation::contains_pick(expr))
    {
        if let Ok(results) = &mut docs {
            if results.len() == 1
                && (keeps_scalar_tree
                    || matches!(results[0].0, OwnedValue::Array(_) | OwnedValue::Object(_)))
            {
                let input =
                    to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)).ok();
                let _trace_alias_guard =
                    alias_ctx
                        .as_ref()
                        .map(|(pristine, groups, merged, merged_mappings)| {
                            alias_identity::enter(
                                alias_identity::AliasTable::from_groups(groups.clone())
                                    .with_merged(merged.clone())
                                    .with_merged_mappings(merged_mappings.clone())
                                    .with_pristine(pristine.clone()),
                            )
                        });
                let reshaped = input.as_ref().and_then(|input| {
                    reshape_presentation::trace_with_aliases(expr, input, alias_groups)
                });
                drop(_trace_alias_guard);
                if let Some((traced, tree)) = reshaped {
                    if results[0].0 == traced
                        || reshape_presentation::matches_listed_keys(&results[0].0, &traced, &tree)
                    {
                        // #8273, #8281: a replay can carry `*alias` marks or `<<: *anchor` merge
                        // records from a `load`ed document even when the outer input has no
                        // aliases; run anchor/merge soundness whenever the replayed tree holds
                        // either. `ReplayOrigin` is still consulted for key aliases when no
                        // arithmetic/merge operator ran and no anchor name is redeclared.
                        if need_comments && !has_aliases {
                            let has_alias = holds_alias_mark(&tree);
                            if has_alias && !computes(expr) {
                                let mut sources: Vec<ResultWithComments> = loaded_files(expr)
                                    .iter()
                                    .filter_map(|name| load_document_pair(name))
                                    .collect();
                                sources.extend(input.iter().cloned());
                                replay_origin = ReplayOrigin::new(&sources, &tree);
                            }
                            if has_alias || holds_merge_record(&tree) {
                                replay_needs_soundness = true;
                            }
                        }
                        results[0].1 = tree;
                        reconciles = true;
                    }
                }
                // #7081: the document's own tree, for what yq prints before it, is the one just read.
                document_tree = input.map(|(_, tree)| tree);
            }
        }
    }

    // #8137: after the replays above, which give a construction of reads its tree.
    if let (Some(shape), Ok(results)) = (&constructed_keys, &mut docs) {
        for (value, tree) in results.iter_mut() {
            shape.mark(value, tree, None, KeyWrite::Replace);
        }
    }

    // #7081: what yq prints before the document (the comments above it and an explicit `---`, and the
    // root's head comment) comes with the result of an entries operator over the whole document,
    // whether or not the replay above could place the rest of its comments. Not after a byte-order
    // mark, where yq reads the comments above the first node as that node's (#6762, #7084): their
    // place in an entries result is the first entry's (#7089).
    // #7240: so does a `sort`, `reverse` or `unique` of the document's own sequence, which yq reorders
    // in place (the streaming route's `stream_reordered_sequence_head`).
    // #7099: so do `map`, `map_values` and `omit` over a scalar or null document, whose result is a
    // scalar or the `[]` a null becomes.
    let scalar_document_leading = (reshape_presentation::carries_scalar_document_leading(expr)
        || reshape_presentation::carries_scalar_root_roundtrip(expr))
        && !cursor.index().synthesized_empty()
        && !matches!(
            cursor.value(),
            YamlValue::Mapping(_) | YamlValue::Sequence(_)
        );
    if need_comments
        && !cursor.index().after_bom()
        && (reshape_presentation::carries_document_leading(expr)
            || matches!(split_reorder_read(expr), Some((None, _)))
            || scalar_document_leading)
    {
        if let Ok(results) = &mut docs {
            if results.len() == 1
                && (scalar_document_leading
                    || matches!(results[0].0, OwnedValue::Array(_) | OwnedValue::Object(_)))
            {
                let root = document_tree.take().or_else(|| {
                    to_owned_with_comments_pruned::<_, YqSemantics>(&cursor.value(), Some(&cursor))
                        .ok()
                        .map(|(_, tree)| tree)
                });
                if let Some(root) = root {
                    reshape_presentation::carry_document_leading(&mut results[0].1, &root);
                }
            }
        }
    }

    // #6986: a `map` over a flow-style node prints in flow, whatever its body, as in yq.
    if need_comments {
        if let Ok(results) = &mut docs {
            restyle_flow_map_result(expr, cursor, results);
        }
    }

    // When `alias_identity` rebased past a `del`/`delpaths` during evaluation (#8762), every write
    // has already been mirrored against the live rebased positions; running the pristine-coordinate
    // fallback here would read stale positions and risk overwriting an item that shifted into an
    // anchor's old index.
    if !alias_rebased {
        if let Some((pristine, groups, merged, _)) = alias_sync_ctx {
            if let Ok(docs) = &mut docs {
                for (value, _comments) in docs.iter_mut() {
                    let merged = detached.as_ref().map_or(merged, |d| &d.merged);
                    sync_merged_members(value, pristine, merged);
                    let groups = detached.as_ref().map_or(groups, |d| &d.groups);
                    sync_aliased_paths(value, pristine, groups);
                }
            }
        }
    }

    // Copy the source's trailing comment and flow style through a plain assignment from a static
    // read (#5249). It comes before the alias pass below and carries no anchor mark of its own,
    // so that pass stays the one place an alias mark is decided.
    let mut appended_all = true;
    if let Some((pristine_value, pristine)) = presentation_sync_ctx.as_ref() {
        for (value, comments) in docs.iter_mut().flatten() {
            if !staged.get() {
                propagate_assign_copied_presentation(
                    pass_expr,
                    value,
                    pristine_value,
                    pristine,
                    comments,
                );
            }
            // After a stage-by-stage reconcile too: it checks each slot against the value (#8793).
            appended_all &= propagate_appended_copy_presentation(
                pass_expr,
                value,
                pristine_value,
                pristine,
                comments,
            );
            if !pristine_var_copies.is_empty() {
                apply_pristine_var_copies(
                    pristine_var_copies,
                    value,
                    pristine_value,
                    pristine,
                    comments,
                );
            }
        }
    }

    // Propagate an alias mark through a plain assignment whose value is a
    // static read of an aliased node (#2497): see
    // `propagate_assign_alias_marks`'s own doc comment for the full
    // rationale. Gated on `presentation_sync_ctx` (exactly "there is a
    // reconciled `CommentTree` here worth revisiting") and `has_aliases`
    // (mirroring the gate below on `enforce_anchor_soundness`, the only
    // thing that can act on a mark this pass sets or clears): an
    // alias-free document has no `Aliases` mark anywhere to copy or drop,
    // so there is nothing for this pass to do. Must run after
    // `reconcile_presentation` has produced each result document's tree
    // (via `no_comments`/`owned_with_comments` above) and before
    // `enforce_anchor_soundness` below, which is what actually decides
    // whether the mark this pass adds is safe to keep.
    if has_aliases && presentation_sync_ctx.is_some() {
        if let Ok(docs) = &mut docs {
            let pristine_ctx = presentation_sync_ctx
                .as_ref()
                .map(|(value, tree)| (value, tree));
            for (value, comments) in docs.iter_mut() {
                if !self_del_batches.borrow().is_empty()
                    && !rebased_groups.is_empty()
                    && !staged.get()
                {
                    if let Some((_, pristine_tree)) = pristine_ctx {
                        restore_rebased_alias_marks(
                            pass_expr,
                            value,
                            pristine_tree,
                            comments,
                            &rebased_groups,
                        );
                    }
                }
                propagate_assign_alias_marks(
                    pass_expr,
                    value,
                    pristine_ctx,
                    alias_groups,
                    comments,
                );
                if !pristine_var_copies.is_empty() {
                    if let Some((pristine_value, pristine_tree)) = pristine_ctx {
                        apply_pristine_var_copy_aliases(
                            pristine_var_copies,
                            value,
                            pristine_value,
                            pristine_tree,
                            comments,
                        );
                    }
                }
            }
        }
    }

    // The same for a scalar's source spelling (#2875): not gated on `has_aliases`, since a
    // document with no alias in it still holds `a:` and `a: ~`.
    if let Some((pristine_value, pristine_tree)) = presentation_sync_ctx.as_ref() {
        let unfollowed = has_unfollowed_write(written);
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                if !staged.get() || unfollowed {
                    if !appended_all || unfollowed {
                        drop_replaced_tagged_text(
                            written,
                            drop_expr,
                            Some(pristine_value),
                            comments,
                        );
                    }
                    propagate_assign_spellings(
                        written,
                        pass_expr,
                        value,
                        pristine_value,
                        pristine_tree,
                        comments,
                    );
                }
                if !pristine_var_copies.is_empty() {
                    apply_pristine_var_copy_spellings(
                        pristine_var_copies,
                        value,
                        pristine_value,
                        pristine_tree,
                        comments,
                    );
                }
            }
        }
    }

    // #5469: overlay key-node presentation onto targets written by resolved `keys` writes
    // (`.c |= keys`, `. |= keys`, `.d = (.c | keys)`, ...), keeping each target's reconciled
    // container metadata (`&anchor`, `!tag`, head/foot/key comments) before metadata writes,
    // held-comment placement, `-P` style stripping, and anchor soundness run.
    if need_comments && !keys_write_overlays.is_empty() {
        if let Ok(docs) = &mut docs {
            let pristine_value = presentation_sync_ctx.as_ref().map(|(pv, _)| pv);
            for (value, comments) in docs.iter_mut() {
                apply_keys_write_overlays(&keys_write_overlays, value, pristine_value, comments);
            }
        }
    }

    // #9492: strings produced by yq's `tostring` of a non-string value carry `DoubleQuotedStyle`.
    // Placed before metadata writes, bare-scalar unwrapping, and `-P` style stripping so each
    // overrides or clears `"double"` as yq does.
    if jq::tostring_style::has_marks() {
        if let Ok(docs) = &mut docs {
            let pristine_value = presentation_sync_ctx.as_ref().map(|(pv, _)| pv);
            for (value, comments) in docs.iter_mut() {
                apply_tostring_styles(value, pristine_value, comments);
            }
        }
    }

    // Apply every `PATH <slot> = value` write resolved above (#798) into
    // each result document's own reconciled tree -- same "mutate the
    // already-reconciled tree in place" timing as `propagate_assign_alias_marks`
    // just above, and independent of `has_aliases`: a metadata write matters
    // whether or not the document has any `&anchor`/`*alias` in it at all.
    if !resolved_meta_writes.is_empty() {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                if let Err(refusal) = apply_meta_assign_writes(
                    &resolved_meta_writes,
                    value,
                    comments,
                    keep_merge_tree,
                ) {
                    // A write the comment tree cannot place exactly (#2796): no document is
                    // printed, as for any other metadata write that fails.
                    sink.report(DiagStyle::Yq, &refusal, &no_location());
                    return Ok(Vec::new());
                }
            }
        } // patchcov: coverage tolerate-line reason="unreachable: every arm of the `match result { .. }` above that assigns `docs` (L3492-3622) constructs `Ok(..)` -- none ever produces `Err`, so this `if let`'s implicit else can't be taken; symmetric to L1625's `?` (#798)"
    }

    // A bare top-level/navigated scalar result drops all its own styling,
    // matching real `yq` (#852) - unlike a scalar nested inside a mapping/
    // sequence, which keeps it (`a: "x"` stays quoted when output as part
    // of the whole document; a standalone `.a` result doesn't). Both
    // `to_owned_with_comments` and `reconcile_presentation` above capture/
    // preserve style uniformly for every node including the root, so this
    // needs its own always-on, top-level-only pass, independent of
    // `need_comments`/`is_alias_sensitive_assign` — real `yq` does this
    // unconditionally, not just for shape-preserving writes.
    //
    // A bare scalar's own `&anchor` goes the same way (#763): real `yq`
    // prints `1`, not `&x 1`, for `.a` on `a: &x 1` — already pinned by
    // `test_yaml_bare_scalar_anchor_dropped_on_query_result_712`. Clearing
    // the whole `NodeMeta` here covers an alias mark too, which
    // `enforce_anchor_soundness` below would drop regardless (see
    // `output_value`'s own note on why a root `*name` is never emittable).
    //
    // The standalone *head* comment is the one exception (#2795 PR B): real
    // `yq` keeps it for the true, unnavigated document root (`. ` on
    // `# h\n42\n` prints `# h`), even though it drops style and anchor there
    // too. `owned_with_comments` above already cleared `comments`' head/foot
    // for every navigated-away scalar, so whatever survives to here is
    // exactly the root case -- `.with_head_foot` carries it through this
    // rebuild unchanged. The *foot* is dropped unconditionally instead,
    // root included (`# h\n42\n# f\n` prints `# h\n42`, live-verified) --
    // real yq's own asymmetry, not a succinctly gap.
    // #7093: not for `--unwrapScalar=false`, where the scalar is a node and keeps them.
    let unwrap_bare_scalars =
        !keeps_scalar_tree && !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
    if let Ok(docs) = &mut docs {
        for (value, comments) in docs.iter_mut() {
            if unwrap_bare_scalars {
                unwrap_bare_scalar_tree(value, comments, true);
            }
        }
    }

    // A line comment yq's encoder cannot write on its node's line waits for a later one (#4377,
    // #7230, #8999): the comment of a flow collection `-P` writes in block style, of a scalar a
    // write replaced with a block collection, and of a key whose value is a flow collection,
    // alias or commented scalar. Before the style is gone, which says which collections are
    // written in flow.
    if need_comments
        && places_held_comments
        && (strip_style
            || reconciles
            || cursor.index().has_line_comments()
            || !resolved_meta_writes.is_empty())
    {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                defer_held_line_comments(value, comments, strip_style);
            }
        }
    }

    // #8721: drop merge records on mappings whose `<<` key was deleted (`del(.y["<<"])`,
    // `delpaths`, `(.y) |= del(.["<<"])`), even when all merged keys had local overrides.
    if !cleared_merges.is_empty() {
        if let Ok(docs) = &mut docs {
            for (_value, comments) in docs.iter_mut() {
                for path in &cleared_merges {
                    let steps: Option<Vec<TreeStep<'_>>> = path
                        .iter()
                        .map(|step| match step {
                            OwnedValue::String(k) => Some(TreeStep::Key(k.as_str())),
                            OwnedValue::Int(i) => usize::try_from(*i).ok().map(TreeStep::Index),
                            _ => None,
                        })
                        .collect();
                    if let Some(steps) = steps {
                        if let Some(node) = comment_tree_at_path_mut(comments, &steps) {
                            node.meta_mut().clear_merge_record();
                        }
                    }
                }
            }
        }
    }

    if let (false, Ok(docs)) = (trimmed_merges.is_empty(), &mut docs) {
        for (_, comments) in docs {
            for (path, indices) in &trimmed_merges {
                let steps: Option<Vec<_>> = path
                    .iter()
                    .map(|s| {
                        s.as_str()
                            .map(TreeStep::Key)
                            .or_else(|| usize::try_from(s.as_i64()?).ok().map(TreeStep::Index))
                    })
                    .collect();
                if let Some(mut meta) = steps
                    .as_deref()
                    .and_then(|s| comment_tree_at_path_mut(comments, s))
                    .map(CommentTree::meta_mut)
                {
                    if let Some(MergeSlotRecord::Merge(e)) = meta.merge_record_mut().and_then(|r| {
                        r.slots
                            .iter_mut()
                            .find(|s| matches!(s, MergeSlotRecord::Merge(e) if e.is_sequence))
                    }) {
                        if indices.is_empty() {
                            e.anchors.clear();
                        } else {
                            let n = e.anchors.len();
                            for &i in indices.iter().rev().filter(|&&i| i < n) {
                                e.anchors.remove(i);
                            }
                        }
                    }
                }
            }
        }
    }

    // `-P`/`--pretty-print` (#705) forces block/plain style regardless of
    // source — a real style-clearing step, not just "there's no style data
    // to clear" like before #739's style tracking existed. Comments and
    // anchor marks stay (`-P` only ever claimed to affect style, and real
    // `yq -P '.'` does keep `&x`/`*x`), so this only touches the style slot
    // of every node, not the tree shape.
    if strip_style {
        if let Ok(docs) = &mut docs {
            for (value, comments) in docs.iter_mut() {
                *comments = strip_presentation_style(value, comments);
            }
        }
    }

    // Last, once every other pass has settled the values and the marks:
    // strip any `*alias` this document can no longer resolve (#763). Must
    // run after `sync_aliased_paths` above, whose whole job is making an
    // alias's value agree with its anchor's again — running before it would
    // see stale values and drop marks that are about to become valid.
    //
    // `has_aliases` gates it the way it gates `alias_sync_ctx` above, and
    // for a stronger reason than "probably nothing to do": this pass only
    // ever clears `Aliases` marks and never touches a `Declares` one, so a
    // document with no `*name` anywhere has nothing it *could* change. The
    // walk is not free — it visits every node of the reconciled tree — and
    // an alias-free document is the overwhelmingly common case.
    // An `alias = "x"` write (#5483) adds an `Aliases` mark to a document that had none, so it
    // needs the pass too.
    // #8502: only a document printed as YAML here has its dropped `<<` aliases resolved; a result
    // another encoder writes, or one navigated into first, is not.
    let printed = need_comments && places_held_comments;
    let settle =
        |value: &mut OwnedValue, comments: &mut CommentTree, origin: Option<&ReplayOrigin>| {
            if printed {
                enforce_anchor_soundness_printed(value, comments, sort_keys, origin);
            } else {
                enforce_anchor_soundness_from(value, comments, sort_keys, origin);
            }
        };
    // Anchor soundness is a YAML-emission rule (#763): non-YAML output (e.g. `-o=json`) emits no
    // `&anchor`/`*alias` syntax, and default-mode JSON merge expansion (#8740, #8262) needs `*alias`
    // marks preserved on navigated/omitted subtrees whose anchor lies outside the result.
    if need_comments {
        if let Ok(docs) = &mut docs {
            if has_aliases || writes_alias(expr) {
                for (value, comments) in docs.iter_mut() {
                    settle(value, comments, None);
                }
            } else if replay_needs_soundness {
                // #8273, #8281: validate `*alias` marks (consulting `replay_origin` for key
                // aliases when available, and falling back to full anchor soundness after
                // arithmetic/merge operators or redeclared anchors) and recorded `<<: *anchor`
                // merges on a replayed document even when the outer input has no aliases.
                let origin = replay_origin.as_ref();
                for (value, comments) in docs.iter_mut() {
                    settle(value, comments, origin);
                }
            }
        }
    }

    docs
}

/// Overlay key-node presentation trees produced by [`reshape_presentation::resolve_keys_writes`]
/// onto each matching target of `tree` (#5469), preserving the target's reconciled container
/// metadata (`&anchor`, `!tag`, head/foot/key comments) and dropping empty-flow style when a
/// non-empty block `keys` result grows an empty flow collection.
fn apply_keys_write_overlays(
    overlays: &[reshape_presentation::KeysWriteOverlay],
    value: &OwnedValue,
    pristine_value: Option<&OwnedValue>,
    tree: &mut CommentTree,
) {
    for overlay in overlays {
        if owned_value_at(value, &overlay.target) != Some(&overlay.value) {
            continue;
        }
        let steps: Vec<TreeStep<'_>> = overlay
            .target
            .iter()
            .map(|step| match step {
                MetaPathStep::Key(k) => TreeStep::Key(k.as_str()),
                MetaPathStep::Index(i) => TreeStep::Index(*i),
            })
            .collect();
        let Some(target) = comment_tree_at_path_or_create_mut(tree, &steps) else {
            continue;
        };
        let mut meta = target.meta().clone();
        if overlay.explicit_flow {
            meta.style = "flow";
        } else if meta.style == "flow"
            && ((matches!(
                pristine_value.and_then(|pv| owned_value_at(pv, &overlay.target)),
                Some(OwnedValue::Array(items)) if items.is_empty()
            ) && matches!(&overlay.value, OwnedValue::Array(items) if !items.is_empty()))
                || (matches!(
                    pristine_value.and_then(|pv| owned_value_at(pv, &overlay.target)),
                    Some(OwnedValue::Object(fields)) if fields.is_empty()
                ) && matches!(&overlay.value, OwnedValue::Object(fields) if !fields.is_empty())))
        {
            meta.style = "";
        }
        let overlay_foot = overlay.tree.meta().foot_comment();
        if !overlay_foot.is_empty() {
            let mut foot = overlay_foot.to_vec();
            foot.extend(meta.foot_comment().iter().cloned());
            meta = meta.with_head_foot_of(meta.head_comment().to_vec(), foot, &meta);
        }
        let mut overlaid = overlay.tree.clone();
        *overlaid.meta_mut() = meta;
        *target = overlaid;
    }
}
