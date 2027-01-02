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
    // #10137: writes under a binding over several values land on one document.
    if let Some(results) =
        binding_writes::evaluate(cursor, expr, need_comments, strip_style, sort_keys)?
    {
        return Ok(results);
    }
    let by_stages = select_bodies::for_document(cursor, expr);
    let expr = by_stages.as_ref().unwrap_or(expr);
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
            |bools, nulls| {
                let (spelled, spelled_nulls) =
                    succinctly::yaml::holds_spelled_scalars(cursor, bools, nulls);
                // #9644: yq compares the text of a `!!bool d1` too.
                let tagged = bools
                    && reads_place(expr)
                    && !jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::Del(_)))
                    && cursor.text().windows(6).any(|at| at == b"!!bool");
                (spelled || tagged, spelled_nulls)
            },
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

/// Whether `expr` reads `parent`, `parent(n)` or `path`, where a node stands (#9644).
fn reads_place(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::Parent | Builtin::ParentN(_) | Builtin::PathNoArg
        )
    })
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
        let reads_another = reads_another_document(expr);
        jq::enter_yq_unshared_document_scope(!reads_another && unshared())
    })
}

/// [`jq::enter_yq_plain_keys_scope`] where `expr` reads it (#10047), for input that `plain` says has no
/// alias, no merge key and no explicit tag. A document that `expr` itself reads or decodes may have
/// them, and so may a key that `expr` gives a tag or an alias.
pub(super) fn plain_keys_scope(
    expr: &Expr,
    plain: impl FnOnce() -> bool,
) -> Option<jq::YqPlainKeysScope> {
    jq::yq_selects_by_collected_key(expr).then(|| {
        let marks_a_node = jq::walk::any_subexpr(expr, &mut |e| {
            matches!(
                e,
                Expr::MetaAssign {
                    slot: MetaSlot::Tag | MetaSlot::Alias,
                    ..
                }
            )
        });
        jq::enter_yq_plain_keys_scope(!marks_a_node && !reads_another_document(expr) && plain())
    })
}

/// Whether `expr` reads or decodes a document of its own.
pub(super) fn reads_another_document(expr: &Expr) -> bool {
    use Builtin::{EnvObject, EvalExpr, FromYaml, Load};
    jq::walk::contains_builtin(expr, |b| {
        matches!(b, Load(..) | FromYaml | EvalExpr(..) | EnvObject(_))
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
/// cursor resolution takes; and one that reads where a node stands, whose `select` is placed in the
/// document only where that holds no alias and no merge key (#9644). An assignment target with a
/// `<<` step has the alias half measured too (#9700). `None` for a program with none,
/// or whose such targets consult neither part, which then measures nothing:
/// `(.[] | select(.x > 1)).y = 1` pays for no walk.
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
        // #9700: a `<<` step the target walks is created only where the document merges nothing.
        needs.aliases_or_merge_keys |= !always_measure
            && jq::walk::any_subexpr(
                target,
                &mut |e| matches!(e, Expr::Field(name) if name == "<<"),
            );
        let by_place = !always_measure && reads_place(target);
        if !always_measure && !by_place && !asks_about_shape(target) {
            return;
        }
        needs.aliases_or_merge_keys |= by_place;
        jq::walk::any_subexpr(target, &mut |e| {
            match e {
                Expr::Builtin(Builtin::Select(cond)) | Expr::If { cond, .. } => {
                    let more = if by_place {
                        jq::yq_condition_shape_needs(&jq::yq_climbs_as_nodes(cond))
                    } else {
                        jq::yq_condition_shape_needs(cond)
                    };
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
    // #6933: `.k = (.m | pick(["a"]) | to_yaml)`, the text made with the presentation of the value.
    let written = with_encoded_texts(cursor, expr)?;
    let expr = written.as_ref().unwrap_or(expr);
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
            if let Err(refusal) = apply_meta_assign_writes(
                &writes,
                &mut value,
                &mut tree,
                keep_merge_tree,
                true,
                strip_style,
                TagReader::Keeps,
            ) {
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
    if need_comments && cursor.index().has_aliases() {
        if let Some(moved) = explode_before_navigation(cursor, expr) {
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
        } else if cursor.index().has_aliases() {
            evaluate_aliased_static_nav_sort_keys(
                cursor,
                &inner,
                sink,
                flags,
                CoreRoute::for_encoder(None),
            )?
        } else {
            None
        };
        if let Some(results) = seq_results {
            let mut encoded = Vec::with_capacity(results.len());
            for (value, tree) in results {
                match jq::format_yq_encoder_from_tree(encoder, &value, &tree, Some(&cursor), None) {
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
                    // #10262: back at the document itself, the rest is the program.
                    let results = if node.bp_position() == cursor.bp_position() {
                        evaluate_yaml_cursor_in_document(
                            node,
                            &rest,
                            &mut scratch,
                            need_comments,
                            strip_style,
                            sort_keys,
                        )?
                    } else {
                        evaluate_yaml_cursor_core(
                            node,
                            &rest,
                            &mut scratch,
                            need_comments,
                            strip_style,
                            sort_keys,
                            CoreRoute::printed(None),
                        )?
                    };
                    out.extend(results);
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
    if cursor.index().has_aliases() {
        if let Some(results) = evaluate_aliased_static_nav_sort_keys(
            cursor,
            expr,
            sink,
            staged_flags,
            CoreRoute::printed(None),
        )? {
            return Ok(results);
        }
    }
    // #8484: a slice (`.a[1:]`, `.a[$i:]`) or collected sequence (`[.a[]]`, `[.a[1:][]]`,
    // `[.a[1], .a[2]]`) piped into a presentation-preserving write reconciles the write against
    // the element nodes' presentation tree (with or without aliases in the document; anchor
    // soundness drops any `*name` whose `&name` is absent or whose value diverged).
    if need_comments
        || writes_tag(expr)
        || (cursor.index().has_aliases() && sort_alias_keys::expr_sorts_keys(expr))
    {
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
    // The same in a document with an alias (#9110): the writes, spelled from the root, reach the
    // shared nodes as any write does, and the navigation reads what they leave.
    if cursor.index().has_aliases() {
        if let Some(split) = split_write_then_parent(expr) {
            if let Some(moved) = split.written_first(cursor)? {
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
    }
    // #9141, #9172: a slice or node bound before a write is read on the document it was bound in,
    // both on aliased documents and for YAML output / YAML encoding (keeping original presentation).
    if (cursor.index().has_aliases()
        || need_comments
        || (!cursor.index().is_json_sourced() && jq::presentation_src::expr_encodes_yaml(expr)))
        && matches!(strip_parens(expr), Expr::As { .. })
    {
        if let Some(results) = evaluate_bound_slice_read(cursor, expr, sink, staged_flags)? {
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
        let bad_int_write_tail = !cursor.index().is_json_sourced()
            && holds_write(expr)
            && DocumentCursor::document_may_hold_bad_int(&cursor)
            && succinctly::jq::yq_cursor_json_int_error(&cursor.value(), Some(&cursor)).is_some();
        if (cursor.index().has_aliases() || bad_int_write_tail) && !is_alias_sensitive_assign(expr)
        {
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
        if need_comments
            || writes_tag(expr)
            || (!cursor.index().is_json_sourced() && tail_encodes_yaml(expr))
            || (cursor.index().has_aliases() && expr_has_descent(expr))
        {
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

/// `expr` as [`evaluate_yaml_cursor`] runs it on `document`, after the rewrites it makes
/// first (inner writes hoisted, a write target resolved on the cursor, a reorder answered as a
/// write), so the run's check sees the program each document's check sees.
fn program_for_document<W: AsRef<[u64]> + Clone>(
    document: YamlCursor<'_, W>,
    expr: &Expr,
    need_comments: bool,
) -> Expr {
    let mut program = hoist_inner_writes(document, expr).unwrap_or_else(|| expr.clone());
    loop {
        if let Some(resolved) = resolve_metadata_write_targets(document, &program) {
            program = resolved; // patchcov: coverage tolerate-line reason="unreachable today: only a program split_leading_filtering_nav takes gets here, and the resolution rewrites a write that is the program or its first stage, never one behind a leading navigation; kept so the run judges what each document runs if that changes"
        } else if let Some(resolved) = resolve_fold_write_targets(document, &program) {
            program = resolved;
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
/// [`navigated_nodes`] accepts, and with no right side but a literal or one computed from the node
/// ([`writes_only`]).
pub(super) fn filtering_nav_route<'a, W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'a, W>,
    expr: &Expr,
) -> Option<(Expr, Vec<YamlCursor<'a, W>>)> {
    if cursor.index().has_aliases() {
        return None;
    }
    let FilteringNavSplit { binds, nav, rest } = split_leading_filtering_nav(expr)?;
    let on_node = writes_only(&rest, WrittenOn::Node);
    if !on_node && !climbs(&nav) {
        return None;
    }
    let nodes = navigated_nodes(&nav, cursor)?;
    let whole = cursor.bp_position();
    let allowed = if nodes.iter().any(|node| node.bp_position() == whole) {
        writes_only(&rest, WrittenOn::Document) && !may_keep_a_stale_tag(&rest)
    } else {
        on_node
    };
    if !allowed {
        return None;
    }
    let rest = eval_yq_key_context_binds(&binds, cursor, &rest)?;
    Some((rest, nodes))
}

/// Whether every value `rest` assigns is a closed literal (`.x = 1`, `.y += 2`, `.x |= 3`,
/// `.c line_comment = "n"`). A `del` whose target is not a static path (`del(.[] | select(..))`) is
/// not one.
///
/// Nor a write that the whole-document route answers differently from a write on the node alone:
/// one that replaces the node itself (`. = 5`, `. |= ...`, `del(.)`), whose new node would keep
/// the comments above the old one; an `alias` write; a `head_comment`, `foot_comment` or
/// `comments` write; and a `tag` write beside a value write (`.x = "1" | .x tag = "!!int"`), which
/// yq applies to the value written. Those keep their earlier answer or refusal.
pub(super) fn writes_only_closed_values(rest: &Expr) -> bool {
    writes_only(rest, WrittenOn::EachDocument)
}

/// What the writes [`writes_only`] judges run on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WrittenOn {
    /// A node of each document of an `ea` list, which evaluates the right side of a `=` over
    /// every document: closed literals only.
    EachDocument,
    /// A node below the document, as if it were one.
    Node,
    /// The document itself, which a navigation climbed back to (#10262).
    Document,
}

/// [`writes_only_closed_values`], where on a node or the document a `|=` or a `=` may also write
/// what it computes from the node alone ([`computed_from_node`]): `.x |= . + 1`, `.x = "a \(.y)"`
/// (#10159). A `=` only where that is a text or a length ([`makes_text_or_length`]). Not a `+=`,
/// whose right side yq reads over every node of the navigation.
///
/// On the document (#10262) a `=`, `|=` or `del` may also replace the node itself, which keeps the
/// comments above it there, and a `|=` or `with` may hold writes of these kinds.
/// [`may_keep_a_stale_tag`] says which of these still keep the earlier route.
fn writes_only(rest: &Expr, on: WrittenOn) -> bool {
    let computed = on != WrittenOn::EachDocument;
    let on_document = on == WrittenOn::Document;
    let mut value_writes = false;
    let declined = jq::walk::any_subexpr(rest, &mut |e| match e {
        Expr::Assign { path, value } => {
            value_writes = true;
            let from_node = || {
                makes_text_or_length(value)
                    && static_nav_steps(path)
                        .is_some_and(|target| computed_from_node(value, Some(target.as_slice())))
            };
            let allowed = is_closed_literal(value) || (computed && from_node());
            !allowed || (!on_document && is_the_node(path))
        }
        Expr::CompoundAssign { path, value, .. } | Expr::AlternativeAssign { path, value } => {
            value_writes = true;
            !is_closed_literal(value) || is_the_node(path)
        }
        Expr::Update { path, filter } => {
            value_writes = true;
            let from_node =
                || names_members(path) && !is_the_node(filter) && computed_from_node(filter, None);
            // The writes in it are judged on their own, as the walk goes on into them.
            let writes = || holds_write(filter) && is_alias_sensitive_assign(filter);
            let allowed =
                is_closed_literal(filter) || (computed && from_node()) || (on_document && writes());
            !allowed || (!on_document && is_the_node(path))
        }
        Expr::Builtin(Builtin::Del(path)) => {
            value_writes = true;
            (!on_document && is_the_node(path)) || static_nav_steps(path).is_none()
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

/// Whether `rest`, writes [`writes_only`] takes on the document, may leave a tag of the source on a
/// member that yq writes as a new node (#10262): over `l: [!x 2]`, `.l *= ["5"]` prints `[!x 5]`,
/// a number, where yq prints `["5"]`. The document's tree is matched to the written value once all
/// writes are made, by key and by place, and cannot tell a replaced member from an updated one.
///
/// So a merge or other arithmetic with an array or object is one, save an array behind `+=` or
/// `-=`. A lone write may otherwise hold an array or object, hand on a member (`.b |= .c`), write
/// `null` or delete; beside another write, one inside a `with` or `|=` included, each of these is one.
fn may_keep_a_stale_tag(rest: &Expr) -> bool {
    let holds =
        |part: &Expr, mut wanted: fn(&Expr) -> bool| jq::walk::any_subexpr(part, &mut wanted);
    let object: fn(&Expr) -> bool = |e| matches!(e, Expr::Object(_));
    let collection: fn(&Expr) -> bool = |e| matches!(e, Expr::Object(_) | Expr::Array(_));
    let collection_or_null: fn(&Expr) -> bool = |e| {
        matches!(
            e,
            Expr::Object(_) | Expr::Array(_) | Expr::Literal(Literal::Null)
        )
    };
    let arithmetic: fn(&Expr) -> bool = |e| matches!(e, Expr::Arithmetic { .. });
    let mut writes = 0usize;
    let mut only_alone = false;
    let merges = jq::walk::any_subexpr(rest, &mut |e| match e {
        Expr::Assign { value, .. } | Expr::AlternativeAssign { value, .. } => {
            writes += 1;
            only_alone |= holds(value, collection_or_null);
            false
        }
        Expr::CompoundAssign { op, value, .. } => {
            writes += 1;
            only_alone |= holds(value, collection_or_null);
            holds(value, object)
                || (holds(value, collection) && !matches!(op, AssignOp::Add | AssignOp::Sub))
        }
        Expr::Update { filter, .. } => {
            writes += 1;
            only_alone |= holds(filter, collection_or_null)
                || !(is_closed_literal(filter)
                    || makes_text_or_length(filter)
                    || holds_write(filter));
            holds(filter, collection) && holds(filter, arithmetic)
        }
        Expr::Builtin(Builtin::Del(_)) => {
            writes += 1;
            only_alone = true;
            false
        }
        Expr::Builtin(Builtin::SortKeys(_)) => {
            writes += 1;
            false
        }
        _ => false,
    });
    merges || (writes > 1 && only_alone)
}

/// Whether `value`, the right side of a write, is computed from literals and the node alone:
/// arithmetic, an interpolation, `tostring`, `length` and the fields and indexes below the node
/// (#10159). `target` is where a `=` writes, `None` for a `|=`, whose `.` is the written value.
///
/// A `=` may not read the node it writes into: yq has already changed it in place when it reads it
/// (`.w = .` and `.a.w = .a` nest the written node in itself). `upcase`, `downcase`, `trim` and
/// `sub` are taken of the written value only, as of another node (`.a = (.b | upcase)`) yq also
/// copies that node's tag and comment. A variable, an array or object around a read, and a read of
/// the node's place in the document are none of these.
fn computed_from_node(value: &Expr, target: Option<&[TreeStep<'_>]>) -> bool {
    if is_closed_literal(value) {
        return true;
    }
    if let Some(read) = static_nav_steps(value) {
        return target.is_none_or(|to| to.len() <= read.len() || !to.starts_with(&read));
    }
    match value {
        Expr::Identity => target.is_none(),
        Expr::Paren(inner) => computed_from_node(inner, target),
        Expr::Arithmetic { left, right, .. } => {
            computed_from_node(left, target) && computed_from_node(right, target)
        }
        Expr::StringInterpolation(parts) => parts.iter().all(|part| match part {
            jq::StringPart::Literal(_) => true,
            jq::StringPart::Expr(slot) => computed_from_node(slot, target),
        }),
        Expr::Builtin(
            Builtin::ToString
            | Builtin::Length
            | Builtin::Upcase
            | Builtin::Downcase
            | Builtin::Trim,
        ) => target.is_none(),
        Expr::Builtin(Builtin::Sub(pattern, with)) => {
            target.is_none() && is_closed_literal(pattern) && is_closed_literal(with)
        }
        Expr::Pipe(stages) => stages.split_first().is_some_and(|(first, rest)| {
            let of_written = stages
                .iter()
                .all(|stage| matches!(stage, Expr::Identity | Expr::Builtin(_)));
            computed_from_node(first, target)
                && rest.iter().all(|stage| match stage {
                    Expr::Builtin(Builtin::ToString | Builtin::Length) => true,
                    Expr::Builtin(_) => of_written && computed_from_node(stage, None),
                    _ => static_nav_steps(stage).is_some(),
                })
        }),
        _ => false,
    }
}

/// Whether `value` is an interpolation, or ends in `tostring` or `length`. Any other read may hand on
/// another node's plain date or `0b11` (`.a = .b`, `.a = .b + null`), which the write on the node
/// alone prints in the quotes of an `a: "q"` it replaces, as a string.
fn makes_text_or_length(value: &Expr) -> bool {
    match value {
        Expr::Paren(inner) => makes_text_or_length(inner),
        Expr::Pipe(stages) => stages.last().is_some_and(makes_text_or_length),
        Expr::StringInterpolation(_) | Expr::Builtin(Builtin::ToString | Builtin::Length) => true,
        _ => false,
    }
}

/// Whether `path` names members of the node it runs on, no two of them the same or one inside
/// another: fields, indexes and `.[]`, with or without a `select` of what they name.
fn names_members(path: &Expr) -> bool {
    match strip_parens(path) {
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => true,
        Expr::Pipe(stages) => stages.split_first().is_some_and(|(first, rest)| {
            names_members(first)
                && rest.iter().all(|stage| {
                    names_members(stage)
                        || matches!(strip_parens(stage), Expr::Builtin(Builtin::Select(_)))
                })
        }),
        _ => false,
    }
}

/// Whether a write's target is the node it runs on (`.`, `(.)`, `.?`).
fn is_the_node(path: &Expr) -> bool {
    match strip_parens(path) {
        Expr::Identity => true,
        Expr::Optional(inner) => is_the_node(inner),
        _ => false,
    }
}

/// Whether a stage of the pipe `nav` is `parent` or `parent(n)`, which `root` is too. One inside a
/// `select`'s condition is not a stage.
fn climbs(nav: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(nav, &mut stages);
    stages.iter().any(|stage| {
        matches!(
            strip_parens(stage),
            Expr::Builtin(Builtin::Parent | Builtin::ParentN(_))
        )
    })
}

/// The nodes `nav` answers on `cursor`, each a node of the document that carries its own
/// presentation (#8244), or the document alone where `nav` climbs back to it (`.b | parent`,
/// #10262); `None` when an answer is anything else (a computed value, the document itself
/// otherwise, a sequence item with a comment after its `-`, which the parent walk holds, a node
/// with a comment above it, a tagged or anchored scalar), when there is none, when the navigation
/// raises, or when one answer is another or lies inside another (`..` answers a mapping and its
/// members): yq writes the nodes in place, so the outer answer prints what the writes on the
/// inner ones did, which a write run on each node alone cannot show.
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
    if control.is_some() || !nodes_only || nodes.is_empty() {
        return None;
    }
    let whole = cursor.bp_position();
    if nodes.iter().any(|node| node.bp_position() == whole) {
        return (nodes.len() == 1 && climbs(nav)).then_some(nodes);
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

/// Whether `root` holds a value alias whose anchor lies outside `root`'s BP span (#9174).
#[cold]
#[inline(never)]
fn subtree_has_external_value_alias<W: AsRef<[u64]> + Clone>(root: YamlCursor<'_, W>) -> bool {
    fn walk<W: AsRef<[u64]> + Clone>(node: YamlCursor<'_, W>, start: usize, end: usize) -> bool {
        match node.value() {
            YamlValue::Alias { .. } => node
                .resolve_alias_target_cursor()
                .is_some_and(|t| t.bp_position() < start || t.bp_position() > end),
            YamlValue::Mapping(mut fields) => fields.any(|f| walk(f.value_cursor(), start, end)),
            YamlValue::Sequence(mut elems) => {
                let mut found = false;
                while let Some((elem, rest)) = elems.uncons_resolved_cursor() {
                    found |= walk(elem, start, end);
                    elems = rest;
                }
                found
            }
            _ => false,
        }
    }
    let start = root.bp_position();
    walk(
        root,
        start,
        root.index().bp().find_close(start).unwrap_or(start),
    )
}

/// Evaluates a leading static navigation piped into `sort_keys` on an aliased document (#9174).
#[cold]
#[inline(never)]
fn evaluate_aliased_static_nav_sort_keys<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
    route: CoreRoute,
) -> Result<Option<Vec<ResultWithComments>>> {
    let Some((nav, rest, _)) = sort_alias_keys::expr_sorts_keys(expr)
        .then(|| split_leading_static_nav(expr))
        .flatten()
        .filter(|(_, rest, _)| !sort_alias_keys::has_non_explode_meta(rest))
    else {
        return Ok(None);
    };
    let GenericResult::OneCursor(navigated) =
        eval_with_cursor_using::<YqSemantics, _>(&nav, cursor)
    else {
        return Ok(None);
    };
    if navigated.is_alias() || subtree_has_external_value_alias(navigated) {
        return Ok(None);
    }
    evaluate_yaml_cursor_core(
        navigated,
        &rest,
        sink,
        flags.need_comments,
        flags.strip_style,
        flags.sort_keys,
        route,
    )
    .map(Some)
}

#[cold]
#[inline(never)]
fn resolve_paths_on_cursor<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    path: &Expr,
    has_tail: bool,
) -> Option<Vec<Vec<OwnedValue>>> {
    let yq_path = |c: YamlCursor<'_, W>| {
        match eval_with_cursor_using::<YqSemantics, _>(&Expr::Builtin(Builtin::PathNoArg), c) {
            GenericResult::Owned(OwnedValue::Array(parts)) => Some(parts.into_vec()),
            _ => None, // patchcov: coverage tolerate-line reason="defensive: PathNoArg on a live YamlCursor always yields an Array unless key decoding fails (#9174)"
        }
    };
    let base = yq_path(cursor)?;
    let mut out = Vec::new();
    let mut ok = true;
    let control = eval_each_with_cursor_using::<YqSemantics, _>(path, cursor, &mut |res| {
        match res {
            GenericResult::OneCursor(node) => {
                let keep = (!node.is_alias() && matches!(node.value(), YamlValue::Mapping(_)))
                    || (has_tail
                        && (node.is_alias() || matches!(node.value(), YamlValue::Sequence(_))));
                if keep {
                    if let Some(full) = yq_path(node).filter(|full| full.starts_with(&base)) {
                        out.push(full[base.len()..].to_vec());
                    } else {
                        ok = false; // patchcov: coverage tolerate-line reason="defensive: navigated sub-cursors already exclude external value aliases (#9174)"
                    }
                }
            }
            GenericResult::Owned(v) if !matches!(v, OwnedValue::Object(_)) => {}
            _ => ok = false, // patchcov: coverage tolerate-line reason="defensive: pure navigation on YamlCursor yields cursors or non-object nulls (#9174)"
        }
        ok
    });
    (control.is_none() && ok).then_some(out)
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

pub(super) fn expr_has_descent(expr: &Expr) -> bool {
    use Builtin as B;
    if jq::walk::any_subexpr(
        expr,
        &mut |e| matches!(e, Expr::MetaAssign { target, .. } if expr_has_descent(target)),
    ) {
        return false;
    }
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::RecursiveDescent
                | Expr::RecursiveDescentWithKeys
                | Expr::Builtin(B::Recurse | B::RecurseDown | B::RecurseF(_) | B::RecurseCond(..))
        )
    })
}

/// Whether `expr` starts by navigating to several nodes of the document (`.svcs[] | .env.X += 1`)
/// and one of them holds an alias, so a write on one can show in another (#9384).
fn leads_to_several_aliases<W: AsRef<[u64]> + Clone>(
    expr: &Expr,
    cursor: YamlCursor<'_, W>,
) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let lead = stages.iter().take_while(|s| is_one_navigation(s)).count();
    let (nav, rest) = stages.split_at(lead);
    let writes = rest.iter().take_while(|s| keeps_position(s)).count();
    if lead > 0
        && writes > 0
        && rest[writes..].iter().any(|s| expr_has_descent(s))
        && !rest[writes..].iter().any(|s| holds_write(s))
        && answers_hold_an_alias(&pipe_of(nav), cursor, true)
    {
        return true;
    }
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
            GenericResult::LazySeq(_)
            | GenericResult::LazyObject(_)
            | GenericResult::ManyCursor(_)
            | GenericResult::One(_)
            | GenericResult::Many(_)
            | GenericResult::ManyOwned(_)
                if include_self =>
            {
                true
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

/// Whether a node `nav` answers on `cursor` is an alias itself (#9110).
pub(super) fn leads_to_an_alias<W: AsRef<[u64]> + Clone>(
    nav: &Expr,
    cursor: YamlCursor<'_, W>,
) -> bool {
    let mut found = false;
    let _ = eval_each_with_cursor_using::<YqSemantics, _>(nav, cursor, &mut |result| {
        found |= matches!(
            result,
            GenericResult::OneCursor(node) if matches!(node.value(), YamlValue::Alias { .. })
        );
        !found
    });
    found
}

/// Whether writing out every alias of the document stays within a few times its own size, or
/// within a size that is small anyway (#9321).
///
/// [`alias_identity`] needs the document as owned values, where each alias is a copy. The filters
/// that ask here print only a part of it, which can be small where the whole is too large for
/// memory (25 nodes that each name the last one twice), so past this they run without it.
pub(super) fn aliases_expand_within_bounds<W: AsRef<[u64]> + Clone>(
    cursor: &YamlCursor<'_, W>,
) -> bool {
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
pub(super) fn iterates(stage: &Expr) -> bool {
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
pub(super) fn write_below_navigation(
    stage: &Expr,
    nav: &[Expr],
    may_del: &dyn Fn() -> bool,
) -> Option<Expr> {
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
        Expr::Update { path, filter } if is_the_node(path) => {
            write_below_navigation(filter, nav, may_del)?
        }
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
pub(super) fn format_yaml_value_from_tree(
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
        compact_seq_indent: jq::presentation_src::compact_seq_indent(indent),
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

/// Renders a scalar carrying document-leading presentation for `to_yaml` / `@yaml` (#7099).
#[cold]
#[inline(never)]
pub(super) fn format_yaml_scalar_from_tree(
    value: &OwnedValue,
    tree: &CommentTree,
    indent: usize,
    unwrap_scalar: bool,
) -> String {
    let body = match value {
        OwnedValue::String(s) if unwrap_scalar => s.as_str().to_string(),
        _ => {
            let config = OutputConfig {
                indent_str: " ".repeat(indent),
                ..OutputConfig::read_back_probe(false)
            };
            let root_indent = if matches!(value, OwnedValue::String(_)) {
                config.indent_str.as_str()
            } else {
                ""
            };
            emit_yaml_value(value, tree, &config, root_indent, false)
        }
    };
    let head = prepend_head_comment_lines(String::new(), tree.meta().head_comment(), "");
    let leading = tree.meta().preamble().map_or_else(String::new, |p| {
        preamble_for_output(p, NO_DOC.load(std::sync::atomic::Ordering::SeqCst))
    });
    let mut text = format!("{leading}{head}{body}");
    if !body.is_empty() || text.is_empty() {
        text.push('\n');
    }
    text
}

/// Renders a value from a shadowed first-key root construction piped into `to_yaml`, `@yaml`, or
/// `tostring` with the document's leading presentation (#7099).
#[cold]
#[inline(never)]
fn format_shadowed_root_yaml<W: AsRef<[u64]> + Clone>(
    v: &OwnedValue,
    cursor: &YamlCursor<'_, W>,
    indent: usize,
    trailing_newline: bool,
    unwrap_scalar: bool,
) -> Option<String> {
    let is_container = matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_));
    if !trailing_newline && !is_container {
        return None;
    }
    let mut tree = is_container
        .then(|| source_presentation::tree_of(v, cursor))
        .flatten()
        .unwrap_or_else(CommentTree::empty);
    if !cursor.index().synthesized_empty()
        && !cursor.index().after_bom()
        && !FRONT_MATTER_AFTER_BOM.load(std::sync::atomic::Ordering::Relaxed)
    {
        let is_doc0 = DocumentCursor::document_index(cursor) == Some(0);
        let is_scalar = !matches!(
            cursor.value(),
            YamlValue::Mapping(_) | YamlValue::Sequence(_)
        );
        let doc_merge = !is_doc0
            && matches!(cursor.value(), YamlValue::Mapping(_))
            && matches!(v, OwnedValue::Object(_));
        let mut extra_head = Vec::new();
        if (is_doc0 || doc_merge) && tree.meta().preamble().is_none() {
            if let Ok((_, root)) =
                to_owned_with_comments_pruned::<_, YqSemantics>(&cursor.value(), Some(cursor))
            {
                let has_child_head = match v {
                    OwnedValue::Object(m) => m
                        .iter()
                        .next()
                        .is_some_and(|(k, _)| !tree.field(k).meta().head_comment().is_empty()),
                    OwnedValue::Array(a) => {
                        !a.is_empty() && !tree.at_index(0).meta().head_comment().is_empty()
                    }
                    _ => false,
                };
                if !(is_doc0 && root.meta().preamble().is_none() && has_child_head) {
                    reshape_presentation::carry_document_leading(&mut tree, &root);
                }
                if tree.meta().preamble().is_none()
                    && tree.meta().head_comment().is_empty()
                    && !has_child_head
                {
                    if let (true, OwnedValue::Object(map)) = (doc_merge, v) {
                        if DocumentCursor::document_has_standalone_comments(cursor) {
                            extra_head = map.iter().next().map_or_else(Vec::new, |(k, _)| {
                                root.field(k).meta().head_comment().to_vec()
                            });
                        }
                    } else if is_doc0 {
                        if let Some(header) =
                            DocumentCursor::props_leading_content(cursor).filter(|h| !h.is_empty())
                        {
                            *tree.meta_mut() = tree.meta().with_preamble(Some(header));
                        }
                    }
                }
            }
        } else if !is_doc0
            && is_scalar
            && (is_container || !unwrap_scalar)
            && tree.meta().head_comment().is_empty()
            && DocumentCursor::document_has_standalone_comments(cursor)
        {
            extra_head = DocumentCursor::head_comment_raw(cursor);
        }
        if !extra_head.is_empty() {
            let foot = tree.meta().foot_comment().to_vec();
            *tree.meta_mut() = tree.meta().with_head_foot(extra_head, foot);
        }
    }
    Some(if is_container {
        format_yaml_value_from_tree(v, &tree, indent, trailing_newline)
    } else {
        format_yaml_scalar_from_tree(v, &tree, indent, unwrap_scalar)
    })
}

/// Runs `f` with `formatter` active when `enabled` is true (#6933, #7141).
#[inline]
fn run_with_yaml_fmt<R>(
    enabled: bool,
    formatter: &impl Fn(&OwnedValue, jq::presentation_src::SourceFormat) -> Option<String>,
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
    /// That encoder is `-o toml`'s, which prints a scalar by the tag a write gave it (#10097).
    pub(super) writes_toml: bool,
}

impl CoreRoute {
    /// Results printed as YAML documents.
    pub(super) fn printed(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: true,
            keeps_scalar_tree: false,
            writes_toml: false,
        }
    }

    /// Results the caller navigates into or only inspects.
    pub(super) fn inner(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: false,
            keeps_scalar_tree: false,
            writes_toml: false,
        }
    }

    /// Results the caller encodes with a comment- or spelling-aware output encoder (#9489).
    pub(super) fn for_encoder(pristine_override: Option<(OwnedValue, CommentTree)>) -> Self {
        Self {
            pristine_override,
            places_held_comments: false,
            keeps_scalar_tree: true,
            writes_toml: false,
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
        writes_toml,
    } = route;
    let check_json_ints = places_held_comments && JSON_OUTPUT_MODE.with(core::cell::Cell::get);
    // JSON output reads no comments, so a result made with them is for a later stage or `to_yaml`.
    let tag_reader = if writes_toml {
        TagReader::Toml
    } else if check_json_ints && !need_comments {
        TagReader::Json
    } else {
        TagReader::Keeps
    };
    if places_held_comments && SPLIT_NODES.with(|s| s.borrow().as_ref().is_some_and(|(_, e, _)| *e))
    {
        places_held_comments = false;
        keeps_scalar_tree = true;
    }
    let encoder_inputs = EncoderInputs {
        need_comments,
        strip_style,
        sort_keys,
        keeps_scalar_tree,
        overridden: pristine_override.is_some(),
    };
    let allow_nav_meta_fallthrough = match encoder_route(cursor, expr, sink, encoder_inputs)? {
        EncoderRoute::Done(results) => return Ok(results),
        EncoderRoute::Continue {
            allow_nav_meta_fallthrough,
        } => allow_nav_meta_fallthrough,
    };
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
    let needs_alias_ctx = needs_alias_context(expr, cursor, has_aliases, alias_sensitive);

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
    // plain assignment from a read copies a source subtree's presentation (one of `strenv(NAME)`,
    // which `uses_sparse_presentation` admits, reads no node, #6955).
    // The gate is read only when the snapshot is taken: a read, or a run with no use for
    // comments, does not walk the expression for it.
    let json_sourced = cursor.index().is_json_sourced();
    let bad_int_write = !json_sourced
        && check_json_ints
        && is_alias_sensitive_assign(expr)
        && DocumentCursor::document_may_hold_bad_int(&cursor)
        && succinctly::jq::yq_cursor_json_int_error(&cursor.value(), Some(&cursor)).is_some();
    let prune_silent_subtrees = || {
        !has_aliases
            && count_meta_assigns(expr) == 0
            && !writes_tag(expr)
            && (!assign_reads_tree_by_shape(expr) || uses_sparse_presentation(expr))
    };
    // #9005: a `load`ed file brings its own `<<` keys, whatever the input holds, and
    // `-o=json` needs its merge records to expand a nested one.
    let keep_merge_tree = !succinctly::yaml::merge_anchor_to_spec()
        && (succinctly::yaml::may_hold_merge_keys(cursor) || prints_loaded_document(expr));
    let snapshot_overridden = pristine_override.is_some();
    let sorts_alias_keys = has_aliases && sort_alias_keys::expr_sorts_keys(expr);
    let takes_snapshot =
        (need_comments || writes_tag(expr) || keep_merge_tree || sorts_alias_keys || bad_int_write)
            && is_alias_sensitive_assign(expr);
    let pruned = takes_snapshot && !snapshot_overridden && prune_silent_subtrees();
    let sparse_fields = pruned && !bad_int_write && uses_sparse_presentation(expr);
    let presentation_sync_ctx = match takes_snapshot.then(|| match pristine_override {
        Some(sub) => Ok(sub),
        // #6955: such a write only reconciles against the snapshot, a field at a time by its key,
        // so the silent scalars of a record that says something need no entry.
        None if sparse_fields => {
            to_owned_with_comments_sparse::<_, YqSemantics>(&cursor.value(), Some(&cursor))
        }
        None if pruned => {
            to_owned_with_comments_pruned::<_, YqSemantics>(&cursor.value(), Some(&cursor))
        }
        None => to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)),
    }) {
        Some(snapshot) => {
            // The alias context's own walk was the first to report a document neither can read, and
            // its error may be another one: the snapshot's walk counts one level more.
            let snapshot = snapshot.map_err(|e| {
                needs_alias_ctx
                    .then(|| generic_to_owned_cursor::<YqSemantics, _>(&cursor).err())
                    .flatten()
                    .unwrap_or(e)
            });
            let Some(snapshot) = sink.materialize(DiagStyle::Yq, snapshot, &no_location()) else {
                return Ok(Vec::new());
            };
            Some(snapshot)
        }
        None => None,
    };

    // #10073: `P |= map([.])` over a node with a comment or tag is read as `P = (P | map([.]))`, which
    // reads the tree by shape. Any other document keeps the pruned snapshot, a fraction of the size.
    let presentation_sync_ctx = match presentation_sync_ctx {
        Some((pristine, tree))
            if pruned
                && need_comments
                && !succinctly::yaml::may_hold_merge_keys(cursor)
                && lift_leading_wrap(expr, &pristine, &tree).is_some() =>
        {
            // Gone before the second walk, which succeeds as the first one did.
            drop((pristine, tree));
            to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)).ok()
        }
        snapshot => snapshot,
    };

    // #6879: the snapshot's value is what a walk of the cursor builds, so whoever reads the document
    // takes a handle on it. Not a JSON-sourced one, whose numbers such a walk reads another way.
    let document_value = presentation_sync_ctx
        .as_ref()
        .filter(|_| !snapshot_overridden && !json_sourced)
        .map(|(pristine, _)| pristine);
    let alias_ctx = if needs_alias_ctx {
        let pristine = document_value.map_or_else(
            || generic_to_owned_cursor::<YqSemantics, _>(&cursor),
            |shared| Ok(shared.clone()),
        );
        let Some(pristine) = sink.materialize(DiagStyle::Yq, pristine, &no_location()) else {
            return Ok(Vec::new());
        };
        Some(AliasContext::new(pristine, cursor, expr))
    } else {
        None
    };
    // The passes below compare a result with the document path by path, so they run only where the
    // result is the document; the evaluator's own redirect (further down) needs no such thing.
    let alias_sync_ctx = alias_ctx.as_ref().filter(|_| alias_sensitive);
    // With aliases or merges the evaluator reads the bridge's text back for itself: a write asks
    // which positions are one node.
    let second_read = if has_aliases || succinctly::yaml::may_hold_merge_keys(cursor) {
        jq::write_snapshot::SecondRead::Own
    } else {
        jq::write_snapshot::SecondRead::Shared
    };
    let _write_snapshot =
        document_value.map(|pristine| jq::write_snapshot::enter(&cursor, pristine, second_read));

    // ADR-0030 P2 (#5429): a read printed as YAML keeps, on each array element the evaluator
    // copied from a node, that node's presentation, resolved from the handle the element carries.
    // A write reconciles its own presentation by position and is not given handles; nor is a run
    // whose output is no YAML unless it encodes a YAML string (`to_yaml`, `@yaml`, `tostring`,
    // #6933). JSON-sourced input carries no YAML flow style to preserve.
    let encodes_yaml = !json_sourced && jq::presentation_src::expr_encodes_yaml(expr);
    let bad_int_json = !json_sourced && DocumentCursor::document_may_hold_bad_int(&cursor);
    let _presentation_gate = (encodes_yaml
        || ((need_comments || bad_int_json) && presentation_sync_ctx.is_none()))
    .then(|| jq::presentation_src::enter(DocumentCursor::document_token(&cursor)));
    // #10184: a plain date has no presentation but its text, which an encoder writes bare.
    if encodes_yaml && cursor.index().may_hold_bare_text(cursor.text()) {
        jq::presentation_src::mark_bare_text();
    }

    // Before evaluation, so that a write that is refused prints no document.
    let Some(resolved_meta_writes) = meta_writes(
        expr,
        cursor,
        presentation_sync_ctx.as_ref(),
        sink,
        need_comments,
        has_aliases,
        allow_nav_meta_fallthrough,
    ) else {
        return Ok(Vec::new());
    };

    let int_mapping_keys = jq::walk::contains_builtin(expr, |b| {
        matches!(b, Builtin::Del(_) | Builtin::DelPaths(_))
    })
    .then(|| jq::collect_int_mapping_keys(cursor));
    let int_keys_slice = int_mapping_keys.as_deref().unwrap_or(&[]);
    let alias_groups = alias_sync_ctx.map_or(&[][..], |ctx| ctx.groups.as_slice());
    let merged_mappings = alias_sync_ctx.map_or(&[][..], |ctx| ctx.merged_mappings.as_slice());

    // Resolved before the alias table is entered, so its probes do not change it.
    let rewrites = Rewrites::resolve(
        expr,
        cursor,
        presentation_sync_ctx.as_ref(),
        alias_sync_ctx,
        int_keys_slice,
        need_comments,
        has_aliases,
    );

    // #1351: for the duration of the write, let the evaluator's write entry
    // points see which positions share a node, so a path descending *through*
    // an alias (`.b.p = 9` on `b: *x`) lands on the anchor's node and every
    // alias slot follows -- see `jq::alias_identity`. Same gate as the sync
    // context above: nothing is installed for a read or an alias-free document.
    let mut alias_identity_guard = alias_ctx
        .as_ref()
        .map(|ctx| alias_identity::enter(ctx.table()));
    // Asked under the alias table above, as the evaluator asks it.
    let WriteAnalysis {
        write_targets,
        chained_stages,
        array_rewrite_stages,
    } = WriteAnalysis::of(
        &rewrites,
        presentation_sync_ctx.as_ref(),
        alias_groups,
        merged_mappings,
        int_keys_slice,
        has_aliases,
    );
    // #4856: a query that is itself a `,` is answered branch by branch (see
    // `top_level_comma_branches`), so a node among computed values keeps its presentation.
    let comma_branches = top_level_comma_branches(expr);
    // A value with no live cursor of its own (an assignment/`del()`
    // result, a computed value, ...) has no comment/style to read directly
    // - but if it came from a shape-preserving write, `presentation_sync_ctx`
    // lets it recover whatever the write didn't touch instead of falling
    // back to genuinely empty (#739).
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
                        .as_ref()
                        .and_then(|(stages, keep_flow)| {
                            reconcile_array_rewrites_by_stage(
                                pristine,
                                tree,
                                &v,
                                stages,
                                keep_flow,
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
                        if sparse_fields {
                            reconcile_presentation_sparse(pristine, tree, &v, &write_targets)
                        } else {
                            reconcile_presentation(pristine, tree, &v, &write_targets)
                        }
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
            if !merged_mappings.is_empty() {
                forget_own_keys_deleted_in_bodies(expr, &v, &mut comments, alias_groups);
            }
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
            let owned = if presentation_sync_ctx.is_none() && !has_aliases && !keep_merge_tree {
                to_owned_with_comments_sparse::<_, YqSemantics>(&c.value(), Some(c))
            } else {
                to_owned_with_comments::<_, YqSemantics>(&c.value(), Some(c))
            };
            owned.map(|(v, comments)| {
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
        .filter(|_| (need_comments || keeps_scalar_tree) && presentation_sync_ctx.is_none())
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
                // Listing an integer past `i64` as JSON is yq's parse error (#7141).
                if check_json_ints && bad_int_json {
                    if let Some(e) = reshape_presentation::keys_json_int_error(&fields, collapse) {
                        sink.report(DiagStyle::Yq, &e, &no_location());
                        return Ok(vec![]);
                    }
                }
                // #5469, #10064: each key is its node, so it keeps that node's type as well as its
                // anchor, tag, quoting or alias, as the streaming route writes it. A sorted result
                // is in another order, and the text formats print a key's own text.
                let json = JSON_OUTPUT_MODE.with(core::cell::Cell::get);
                let nodes = ((need_comments || json) && !sorted)
                    .then(|| reshape_presentation::keys_pair(&fields, collapse))
                    .flatten();
                Ok(vec![match nodes {
                    Some(pair) if need_comments => pair,
                    Some((value, _)) => no_comments(value),
                    None => no_comments(OwnedValue::Array(
                        keys.into_iter().map(OwnedValue::string).collect(),
                    )),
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
                        if check_json_ints {
                            if let Some(err) = succinctly::jq::yq_elems_json_int_error(&items) {
                                return Err(err);
                            }
                        }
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
                } else if check_json_ints {
                    succinctly::jq::yq_materialize_lazy_seq_checked(*seq, true)
                        .map(|v| Ok(no_comments(v)))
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
            // #4044 / #7141: jq builds `LazyObject` for container members; yq also builds one
            // when a member holds a `!!int`/`!!float` parse failure so `-o=json` raises yq's
            // `MarshalJSON` error and `-o=yaml` hands the value to `core_replay`.
            GenericResult::LazyObject(obj) => {
                let res = match check_json_ints
                    .then(|| succinctly::jq::yq_lazy_object_json_int_error(&obj))
                    .flatten()
                {
                    Some(err) => Err(err),
                    None => obj.materialize_atomic::<YqSemantics>(),
                };
                let object = sink.materialize(DiagStyle::Yq, res, &no_location());
                Ok(object.map(with_source_presentation).into_iter().collect())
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
            GenericResult::Owned(v) => {
                if let Some(msg) = check_json_ints
                    .then(|| succinctly::jq::yq_owned_json_int_error_msg(&v, &cursor, 1))
                    .flatten()
                {
                    sink.report(
                        DiagStyle::Yq,
                        &jq::EvalError::decode_failure(msg),
                        &no_location(),
                    );
                    return Ok(vec![]);
                }
                Ok(vec![with_source_presentation(v)])
            }
            GenericResult::ManyOwned(vs) => {
                if let Some(msg) = check_json_ints
                    .then(|| {
                        vs.iter().find_map(|v| {
                            succinctly::jq::yq_owned_json_int_error_msg(v, &cursor, 1)
                        })
                    })
                    .flatten()
                {
                    sink.report(
                        DiagStyle::Yq,
                        &jq::EvalError::decode_failure(msg),
                        &no_location(),
                    );
                    return Ok(vec![]);
                }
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
    let alias_outcome;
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
        comma_branches.as_ref().and_then(|branches| {
            let aliased = cursor.index().has_aliases();
            dom_branch_origins(branches, cursor.document_index(), aliased)
        })
    });
    let comma_branches = comma_branches.filter(|_| !matches!(branch_origins, Some(None)));
    let branch_origins = branch_origins.flatten();
    let use_yaml_fmt = _presentation_gate.is_some() && !json_sourced;
    let yaml_from_sources = |v: &OwnedValue, fmt: jq::presentation_src::SourceFormat| {
        if let jq::presentation_src::SourceFormat::ShadowedRootYaml(
            indent,
            trailing_newline,
            unwrap_scalar,
        ) = fmt
        {
            return format_shadowed_root_yaml(v, &cursor, indent, trailing_newline, unwrap_scalar);
        }
        if !matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_)) {
            return None;
        }
        if let jq::presentation_src::SourceFormat::JsonIntError(base_depth) = fmt {
            return succinctly::jq::yq_owned_json_int_error_msg(v, &cursor, base_depth);
        }
        let tree = source_presentation::encoded_tree_of(v, &cursor)?;
        Some(match fmt {
            jq::presentation_src::SourceFormat::Yaml(indent, trailing_newline) => {
                format_yaml_value_from_tree(v, &tree, indent, trailing_newline)
            }
            // `@props` / `to_props`.
            _ => jq::format_yq_props_from_tree(v, &tree),
        })
    };
    let mut docs: Vec<ResultWithComments> = match comma_branches {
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
            alias_outcome = AliasOutcome::read();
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
            let mut branch_doc_tree: Option<CommentTree> = None;
            let mut failed = false;
            for (at, branch) in branches.into_iter().enumerate() {
                let _ = jq::yq_self_delete_log::take();
                let reports = sink.report_count();
                let branch_result = run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                    eval_with_cursor_using::<YqSemantics, _>(branch, cursor)
                });
                *self_del_batches.borrow_mut() = jq::yq_self_delete_log::take();
                let mut converted = run_with_yaml_fmt(use_yaml_fmt, &yaml_from_sources, || {
                    conv(sink, branch_result)
                })?;
                if sink.report_count() != reports {
                    failed = true;
                    break;
                }
                carry_leading_presentation(
                    &mut converted,
                    cursor,
                    branch,
                    need_comments,
                    &mut branch_doc_tree,
                );
                if let Some(origins) = &branch_origins {
                    all_origins.extend(std::iter::repeat_n(origins[at], converted.len()));
                }
                all.extend(converted);
                if sink.halted().is_some() {
                    break;
                }
            }
            alias_outcome = AliasOutcome::read();
            drop(self_del_guard);
            drop(alias_identity_guard.take());
            if branch_origins.is_some() {
                set_last_dom_origins(if failed { Vec::new() } else { all_origins });
            }
            Ok(if failed { Vec::new() } else { all })
        }
    }?;
    if let Some(n) = local_nodes.filter(|n| n.len() == docs.len()) {
        SPLIT_NODES.with(|s| {
            if let Some((_, _, slot)) = s.borrow_mut().as_mut() {
                *slot = n;
            }
        });
    }

    let mut replay = replay_presentation(
        &mut docs,
        cursor,
        ReplayInputs {
            expr,
            need_comments,
            keep_merge_tree,
            keeps_scalar_tree,
            has_aliases,
            alias_ctx: alias_ctx.as_ref(),
            alias_groups,
        },
    );
    // Whether a result's tree is reconciled against the document's (a write, #739, or the replay of
    // an entries operator above), and so can hold a comment a write moved off its line (#7230).
    let reconciles = presentation_sync_ctx.is_some() || replay.reconciles;

    // #8137: after the replays above, which give a construction of reads its tree.
    if let Some(shape) = &constructed_keys {
        for (value, tree) in &mut docs {
            shape.mark(value, tree, None, KeyWrite::Replace);
        }
    }

    carry_leading_presentation(
        &mut docs,
        cursor,
        expr,
        need_comments,
        &mut replay.document_tree,
    );

    // #6986: a `map` over a flow-style node prints in flow, whatever its body, as in yq.
    if need_comments {
        restyle_flow_map_result(expr, cursor, &mut docs);
    }

    // What the passes below share. No code after the evaluation sets `staged` or `self_del_batches`.
    let write_view = presentation_sync_ctx
        .as_ref()
        .map(|(pristine_value, pristine_tree)| WriteView {
            pristine_value,
            pristine_tree,
            written: rewrites.written_stages(),
            pass_expr: rewrites.pass_expr(),
            drop_expr: rewrites.drop_expr(),
            pristine_var_copies: rewrites.pristine_var_copies(),
            alias_groups,
            staged: staged.get(),
        });
    let self_deletes = !self_del_batches.borrow().is_empty();

    // When `alias_identity` rebased past a `del`/`delpaths` during evaluation (#8762), every write
    // has already been mirrored against the live rebased positions; running the pristine-coordinate
    // fallback here would read stale positions and risk overwriting an item that shifted into an
    // anchor's old index.
    if !alias_outcome.rebased {
        if let Some(ctx) = alias_sync_ctx {
            sync_alias_values(
                &mut docs,
                &ctx.pristine,
                &ctx.groups,
                &ctx.merged,
                alias_outcome.detached.as_ref(),
            );
        }
    }

    // What a write carries over from the document: copies, then alias marks (only a document with
    // aliases has any), then scalar spellings.
    let appended_all = write_view.is_none_or(|view| carry_copied_presentation(&mut docs, view));
    if let Some(view) = write_view.filter(|_| has_aliases) {
        carry_alias_marks(&mut docs, view, self_deletes, &alias_outcome.rebased_groups);
    }
    if let Some(view) = write_view {
        carry_spellings(&mut docs, view, appended_all);
    }

    // #5469: overlay key-node presentation onto targets written by resolved `keys` writes
    // (`.c |= keys`, `. |= keys`, `.d = (.c | keys)`, ...), keeping each target's reconciled
    // container metadata (`&anchor`, `!tag`, head/foot/key comments) before metadata writes,
    // held-comment placement, `-P` style stripping, and anchor soundness run.
    if need_comments && !keys_write_overlays.is_empty() {
        let pristine_value = presentation_sync_ctx.as_ref().map(|(pv, _)| pv);
        for (value, comments) in &mut docs {
            apply_keys_write_overlays(&keys_write_overlays, value, pristine_value, comments);
        }
    }

    // #9492: strings produced by yq's `tostring` of a non-string value carry `DoubleQuotedStyle`.
    // Placed before metadata writes, bare-scalar unwrapping, and `-P` style stripping so each
    // overrides or clears `"double"` as yq does.
    if jq::tostring_style::has_marks() {
        let pristine_value = presentation_sync_ctx.as_ref().map(|(pv, _)| pv);
        for (value, comments) in &mut docs {
            apply_tostring_styles(value, pristine_value, comments);
        }
    }

    // #9174: `sort_keys` orders an alias key by its anchor's name, which only the trees hold.
    // Before metadata writes (`explode` clears key aliases) and held-comment placement.
    if sorts_alias_keys {
        let pristine = presentation_sync_ctx.as_ref().map(|(value, _)| value);
        let mut resolve_pristine =
            |path: &Expr, has_tail: bool| resolve_paths_on_cursor(cursor, path, has_tail);
        let resolve_pristine: sort_alias_keys::PathResolver<'_> = &mut resolve_pristine;
        sort_alias_keys::sort_alias_keys(
            expr,
            pristine,
            alias_groups,
            &mut docs,
            Some(resolve_pristine),
        );
    }

    // Apply every `PATH <slot> = value` write resolved above (#798) into
    // each result document's own reconciled tree -- same "mutate the
    // already-reconciled tree in place" timing as `propagate_assign_alias_marks`
    // just above, and independent of `has_aliases`: a metadata write matters
    // whether or not the document has any `&anchor`/`*alias` in it at all.
    if !resolved_meta_writes.is_empty() {
        for (value, comments) in &mut docs {
            if let Err(refusal) = apply_meta_assign_writes(
                &resolved_meta_writes,
                value,
                comments,
                keep_merge_tree,
                places_held_comments,
                strip_style,
                tag_reader,
            ) {
                // A write the comment tree cannot place exactly (#2796): no document is
                // printed, as for any other metadata write that fails.
                sink.report(DiagStyle::Yq, &refusal, &no_location());
                return Ok(Vec::new());
            }
        }
    }
    if let Some(msg) = (bad_int_write && presentation_sync_ctx.is_some())
        .then(|| {
            docs.iter()
                .find_map(|(v, t)| succinctly::jq::yq_comment_tree_json_int_error(v, t, 1))
        })
        .flatten()
    {
        sink.report(
            DiagStyle::Yq,
            &jq::EvalError::decode_failure(msg),
            &no_location(),
        );
        return Ok(Vec::new());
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
    for (value, comments) in &mut docs {
        if unwrap_bare_scalars {
            unwrap_bare_scalar_tree(value, comments, true);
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
        for (value, comments) in &mut docs {
            defer_held_line_comments(value, comments, strip_style);
        }
    }

    clear_merge_records(&mut docs, &alias_outcome.cleared_merges);
    trim_merge_lists(&mut docs, &alias_outcome.trimmed_merges);
    // Only where the result is the document, and no later write can have put another node there.
    if need_comments && alias_sync_ctx.is_some_and(|ctx| ctx.ends_in_del) {
        carry_restored_members(&mut docs, cursor, &alias_outcome.restored_members);
    }

    // `-P`/`--pretty-print` (#705) forces block/plain style regardless of
    // source — a real style-clearing step, not just "there's no style data
    // to clear" like before #739's style tracking existed. Comments and
    // anchor marks stay (`-P` only ever claimed to affect style, and real
    // `yq -P '.'` does keep `&x`/`*x`), so this only touches the style slot
    // of every node, not the tree shape.
    if strip_style {
        for (value, comments) in &mut docs {
            *comments = strip_presentation_style(value, comments);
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
    // Anchor soundness is a YAML-emission rule (#763): non-YAML output (e.g. `-o=json`) emits no
    // `&anchor`/`*alias` syntax, and default-mode JSON merge expansion (#8740, #8262) needs `*alias`
    // marks preserved on navigated/omitted subtrees whose anchor lies outside the result.
    if need_comments {
        let ctx = SoundnessInputs {
            expr,
            has_aliases,
            replay_needs_soundness: replay.needs_soundness,
            replay_origin: replay.origin.as_ref(),
            sort_keys,
        };
        settle_soundness(&mut docs, printed, ctx);
    }

    Ok(docs)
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
