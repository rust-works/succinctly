//! Evaluating a program over a document or a value, with the comments of each result.

use super::*;

/// A single jq result value paired with its parallel [`CommentTree`] (issue #710).
pub(super) type ResultWithComments = (OwnedValue, CommentTree);

/// Flags for [`evaluate_yaml_direct_filtered`], grouped into one struct
/// rather than four bool parameters (clippy's `fn_params_excessive_bools`/
/// `too_many_arguments`, #1398).
pub(super) struct DirectEvalOptions {
    pub(super) need_comments: bool,
    pub(super) strip_style: bool,
    pub(super) sort_keys: bool,
    /// Route JSON input through `YamlIndex::mark_json_sourced` instead of
    /// evaluating genuine YAML source — see the function's own doc comment.
    pub(super) mark_json_sourced: bool,
    /// Stop evaluating further documents at the first error the program raises, as real yq
    /// does (#2810). Off for the callers that keep going: `--split-exp` and `--inplace`.
    pub(super) stop_at_error: bool,
    /// The source lost a leading byte-order mark, so yq read it with no header (#6762).
    pub(super) after_bom: bool,
    /// Check disallowed control characters from byte 0 even when `after_bom` is `false` (#8804).
    pub(super) controls_no_head: bool,
    /// Evaluate the documents before one that does not parse, leaving the error in
    /// [`STREAM_TAIL_ERROR`] (#8907). Off for `--inplace` and `--eval-all`, which yq writes
    /// nothing for.
    pub(super) print_to_bad_document: bool,
}

/// Evaluate YAML *or JSON* input directly using the generic evaluator with
/// per-document processing.
///
/// This processes documents directly without intermediate `OwnedValue`
/// conversion, preserving position metadata for `line`/`column` builtins
/// (YAML) and, just as importantly, preserving duplicate mapping keys
/// through builtins like `length`/`to_entries` (#1398) — `OwnedValue::Object`
/// is `IndexMap`-backed and structurally can't represent them. JSON is a
/// YAML subset, so `mark_json_sourced` routes JSON input through the same
/// `YamlIndex`/cursor-native path the M2 streaming fast path already uses
/// for JSON (`index.mark_json_sourced()` there too), rather than the
/// eager-materializing `parse_input`/`evaluate_input` pair — this is what
/// stops yq mode's duplicate-key behavior from depending on which format the
/// same logical document arrived as.
///
/// Returns results grouped by document for proper multi-doc handling (with
/// `---` separators).
///
/// If `doc_filter` is Some((target_doc, global_offset)), only the document at global index
/// `target_doc` will be evaluated (where global index = global_offset + local_doc_index).
/// Returns the number of documents in this file for proper global index tracking.
pub(super) type SplitBatch = (usize, Vec<ResultWithComments>, Vec<Option<usize>>);

pub(super) type KeptSplit = (
    Vec<SplitBatch>,
    usize,
    YamlIndex<Vec<u64>>,
    Option<Vec<u8>>,
    usize,
);

pub(super) fn evaluate_yaml_direct_filtered(
    source: &[u8],
    expr: &Expr,
    doc_filter: Option<(usize, usize)>,
    sink: &mut ErrorSink,
    opts: DirectEvalOptions,
) -> Result<(Vec<Vec<ResultWithComments>>, usize)> {
    evaluate_yaml_direct_writing(source, expr, doc_filter, sink, opts, None)
}

/// [`evaluate_yaml_direct_filtered`], except that a document whose results `texts` wrote as they
/// were produced (#6813) has none in what is returned, where its text's place names it.
pub(super) fn evaluate_yaml_direct_writing(
    source: &[u8],
    expr: &Expr,
    doc_filter: Option<(usize, usize)>,
    sink: &mut ErrorSink,
    opts: DirectEvalOptions,
    texts: Option<&mut ResultTexts<'_>>,
) -> Result<(Vec<Vec<ResultWithComments>>, usize)> {
    let k = evaluate_yaml_direct_keeping(source, expr, doc_filter, sink, opts, None, texts)?;
    Ok((k.0.into_iter().map(|(_, r, _)| r).collect(), k.1))
}

pub(super) fn evaluate_yaml_direct_keeping(
    source: &[u8],
    expr: &Expr,
    doc_filter: Option<(usize, usize)>,
    sink: &mut ErrorSink,
    opts: DirectEvalOptions,
    split: Option<bool>,
    mut texts: Option<&mut ResultTexts<'_>>,
) -> Result<KeptSplit> {
    let DirectEvalOptions {
        need_comments,
        strip_style,
        sort_keys,
        mark_json_sourced,
        stop_at_error,
        after_bom,
        controls_no_head,
        print_to_bad_document,
    } = opts;
    // #9421: the user's program is rewritten here, once, where the evaluator and the presentation
    // passes both start from; the programs those passes write are not. The tail write (#8059) is
    // then the rewritten program's (a `--split-exp` run, the one with `split`, names none).
    let program = jq::without_yq_own_target_reads(expr);
    let _tail_write = (split.is_none() && matches!(program, std::borrow::Cow::Owned(_)))
        .then(|| jq::enter_yq_tail_write_scope(&program));
    let expr: &Expr = &program;
    // #2279: build_json_sourced parses with JSON's flow-sequence delimiter
    // rules *and* marks the index; the two cannot be applied separately,
    // since `[1,]` is already accepted by the time a post-build mark runs.
    // #2839: several top-level values are several documents; the index then addresses the
    // rewritten stream, which is only built once the single-value parse has failed.
    let mut streamed: Option<Vec<u8>> = None;
    let mut len = source.len();
    let mut index = if mark_json_sourced {
        let (index, stream) = build_json_sourced_streaming(source)
            .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
        streamed = stream;
        index
    } else if print_to_bad_document {
        let (index, good) = build_yq_documents(source, after_bom, controls_no_head, None)
            .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
        len = good;
        index
    } else {
        build_yq_source_with_controls(source, after_bom, controls_no_head)
            .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?
    };
    if let Some((nulled, text)) = without_null_containers(
        expr,
        &index,
        streamed.as_deref().unwrap_or(&source[..len]),
        (after_bom, controls_no_head),
    ) {
        index = nulled;
        streamed = Some(text);
    }
    index.render_merges_through_aliases_only(); // #4987, see the stdin site
    if controls_no_head && !mark_json_sourced {
        index.mark_read_without_header();
    }
    note_synthesized_empty(&mut index); // #5008
    if !index.has_aliases() {
        note_unaliased_file();
    }
    let bytes: &[u8] = streamed.as_deref().unwrap_or(&source[..len]);
    let root = index.root(bytes);
    // Around everything that resolves the program's targets, so that all of it finds the same ones.
    let _plain_keys = plain_keys_scope(expr, || {
        !index.has_aliases()
            && !index.has_explicit_tags()
            && !succinctly::yaml::may_hold_merge_keys(root)
    });
    // #9854: such a write selects by where its item stands. Every line of another format is `0` in
    // yq. The tail write is then the rewritten program's, as above.
    let by_item = ((transcoded_input().is_none() || !jq::walk::uses_position_builtins(expr))
        && !index.has_aliases()
        && !succinctly::yaml::may_hold_merge_keys(root))
    .then(|| {
        // JSON has no lines in yq either.
        let deletes = (!mark_json_sourced)
            .then(|| item_writes::deletes_by_line(expr, root))
            .flatten();
        item_writes::writes_by_item(deletes.as_ref().unwrap_or(expr)).or(deletes)
    })
    .flatten();
    let _item_tail_write = by_item
        .as_ref()
        .filter(|_| split.is_none())
        .map(jq::enter_yq_tail_write_scope);
    let expr = by_item.as_ref().unwrap_or(expr);

    // YAML documents are wrapped in a sequence at the root
    let (docs, num_docs) = match root.value() {
        YamlValue::Sequence(mut docs) => {
            let mut doc_results = Vec::new();
            let mut local_idx = 0;
            let errors_before = sink.program_error_count();
            // #8244: the documents this run evaluates, for whether each takes the node-by-node route.
            let _route = close_filtering_nav_route_unless_all(
                expr,
                need_comments,
                std::iter::successors(docs.uncons_cursor(), |(_, rest)| rest.uncons_cursor())
                    .enumerate()
                    .filter(|(i, _)| match doc_filter {
                        Some((target_doc, global_offset)) => global_offset + i == target_doc,
                        None => true,
                    })
                    .map(|(_, (cursor, _))| cursor),
            );
            while let Some((cursor, rest)) = docs.uncons_cursor() {
                // Check if this document should be evaluated
                let should_eval = match doc_filter {
                    Some((target_doc, global_offset)) => global_offset + local_idx == target_doc,
                    None => true,
                };

                let written = match texts.as_deref_mut().filter(|_| should_eval) {
                    Some(texts) => texts.write_document(cursor, expr, doc_results.len()),
                    None => Written::Left,
                };
                if written == Written::Results {
                    doc_results.push((cursor.node_id(), Vec::new(), Vec::new()));
                } else if should_eval && written == Written::Left {
                    let _g = split.map(|enc| {
                        let tok = DocumentCursor::document_token(&cursor);
                        SPLIT_NODES.with(|s| *s.borrow_mut() = Some((tok, enc, Vec::new())));
                        SplitNodesGuard
                    });
                    let results = evaluate_yaml_cursor(
                        cursor,
                        expr,
                        sink,
                        need_comments,
                        strip_style,
                        sort_keys,
                    )?;
                    let node_ids = _g
                        .and_then(|_| SPLIT_NODES.with(|s| s.borrow_mut().take()))
                        .map_or_else(Vec::new, |(_, _, n)| n);
                    // Only include documents that have results (select may filter them out)
                    if !results.is_empty() {
                        file_dom_origins(local_idx, results.len());
                        doc_results.push((cursor.node_id(), results, node_ids));
                    } else {
                        clear_last_dom_origins();
                    }
                }

                local_idx += 1;
                docs = rest;

                // halt/halt_error (#791) outranks evaluating any further
                // documents in this file — the caller checks `sink.halted()`
                // too, to stop further *files*.
                if sink.halted().is_some() {
                    break;
                }
                // #2810: real yq stops at the first error the program raises, so no later
                // document is evaluated; the documents before it keep their results.
                if stop_at_error && sink.ends_run_since(errors_before) {
                    break;
                }
            }
            anyhow::Ok((doc_results, local_idx))
        }
        _ => {
            // Defensive fallback only: `root.value()` always reports the
            // virtual document sequence (single documents included), so
            // this arm is unreachable through any real input today.
            let should_eval = match doc_filter {
                Some((target_doc, global_offset)) => global_offset == target_doc,
                None => true,
            };

            if should_eval {
                if let Some(content_cursor) = root.first_child() {
                    let results = evaluate_yaml_cursor(
                        content_cursor,
                        expr,
                        sink,
                        need_comments,
                        strip_style,
                        sort_keys,
                    )?;
                    Ok((vec![(0, results, Vec::new())], 1)) // patchcov: coverage tolerate-line reason="unreachable: root.value() is always Sequence"
                } else {
                    // Empty document
                    Ok((vec![(0, vec![], Vec::new())], 1)) // patchcov: coverage tolerate-line reason="unreachable: root.value() is always Sequence"
                }
            } else {
                Ok((vec![], 1))
            }
        }
    }?;
    Ok((docs, num_docs, index, streamed, len))
}

/// #1350/#2486: `--sort-keys` on the M2 streaming fast path has no
/// soundness pass -- `enforce_anchor_soundness` only runs on the DOM path
/// (`evaluate_yaml_direct_filtered` + [`output_value`] below), so a sort
/// that inverts an anchor's declaration order relative to its alias
/// produces YAML succinctly itself cannot read back. Routes one file's (or
/// stdin's) output through the DOM evaluator instead of the M2 streamers,
/// reusing `bytes` already in hand -- a second parse, not a second read.
/// Callers ask [`needs_dom_fallback`] with an index they already built to
/// decide the M2 path in the first place, so the cost is paid only under
/// `--sort-keys` on alias-bearing documents, for a sort of a mapping, and for
/// an array of the document's own nodes over a document with a comment or an
/// alias (#3475); every other invocation is unaffected.
///
/// Deliberately whole-*file* granularity, not per-document within a
/// multi-document file, matching the fix locus named in #1350's own
/// triage -- a document within an alias-bearing file that happens not to
/// have any aliases itself still takes the (cheap, one extra parse) DOM
/// route alongside its siblings, rather than adding a second axis of
/// per-document routing on top of the existing per-file M2-vs-DOM switch.
///
/// #2486: takes the real `expr`, not a hardcoded `&Expr::Identity` -- an
/// earlier version (#1350) only handled identity output and gated callers
/// on `is_identity` for exactly that reason (#1350 code review: without
/// that gate, a non-identity M2-streamable filter's result was silently
/// replaced by the whole identity-evaluated document). Passing the real
/// expression through removes the need for that gate: `.outer`, `.[]`,
/// `select(...)`, and every other M2-streamable shape now get their own
/// correct evaluation here too, not just `.`. Confirmed live that
/// `evaluate_yaml_direct_filtered` + [`output_value`] already reproduce the
/// M2 fast path's own output byte-for-byte on alias-free input across
/// field access, iteration, indexing, `keys_unsorted`, `select`, and
/// `first` -- the DOM route this falls back to is not a special case, it's
/// the same evaluator every non-M2-eligible filter already goes through.
///
/// `strip_style`/`doc_streamed`/`any_truthy` grouped into one struct rather
/// than three more scalar parameters (clippy's `too_many_arguments`,
/// matching this file's own [`DirectEvalOptions`] precedent for the
/// identical reason -- adding `expr` for #2486 pushed this back over the
/// limit `FallbackStreamState` alone had already been introduced to clear).
pub(super) struct FallbackStreamState<'a> {
    pub(super) strip_style: bool,
    /// `--sort-keys`: always on for the alias fallback, the real flag for the mapping-sort one.
    pub(super) sort_keys: bool,
    pub(super) doc_streamed: &'a mut bool,
    pub(super) any_truthy: &'a mut bool,
    /// The source lost a leading byte-order mark (#6762).
    pub(super) after_bom: bool,
}

/// Whether a YAML output takes the DOM route for the whole input instead of the M2 streamers:
/// `--sort-keys` over aliases (#1350, #2486), whose sort can invert an anchor and its alias, and a
/// sort of a mapping, which the streamers write without its entries' presentation (#4386), or any
/// sort over a document with a sequence or mapping key (#10069). The one definition both the stdin and the per-file site read.
///
/// An array of the document's own nodes (#3475, [`is_array_of_nodes`]) streams from their cursors, so
/// a YAML document with an alias takes the DOM route instead: the streamers write an `*alias` whose
/// `&anchor` the array does not hold, which the DOM route's soundness pass expands (CLAUDE.md:
/// succinctly never emits YAML it cannot read back). The comments between a sequence's items, and a
/// document's own foot comment, are the streamers' own since #6736 and #3475.
pub(super) fn needs_dom_fallback(
    sort_keys: bool,
    output_format: OutputFormat,
    index: &YamlIndex,
    expr: &Expr,
    bytes: &[u8],
) -> bool {
    output_format == OutputFormat::Yaml
        && ((sort_keys && index.has_aliases())
            || sorts_a_mapping(expr, index, bytes)
            || sorts_over_collection_keys(expr, index, bytes)
            || reorders_a_flow_sequence(expr, index, bytes)
            || maps_a_commented_flow_collection(expr, index, bytes)
            || maps_a_decorated_null_document(expr, index, bytes)
            || (is_array_of_nodes(expr) && index.has_aliases()))
}

/// Whether `expr` is itself a `sort`, `sort_by`, `reverse`, `unique` or `unique_by`: on a
/// document's own sequence these reorder it in place in yq, so its head comment stays on top
/// (#4926).
pub(super) fn reorders_a_sequence(expr: &Expr) -> bool {
    let mut expr = expr;
    while let Expr::Paren(inner) = expr {
        expr = inner;
    }
    matches!(
        expr,
        Expr::Builtin(
            Builtin::Sort
                | Builtin::SortBy(_)
                | Builtin::Reverse
                | Builtin::Unique
                | Builtin::UniqueBy(_)
        )
    )
}

/// `expr` as `NAV | REORDER` for a static navigation `NAV` (none for the document itself) and a
/// `sort`, `sort_by`, `reverse`, `unique` or `unique_by`: the navigation (`None` at the root) and
/// the reorder; `None` for any other shape (#6877).
pub(super) fn split_reorder_read(expr: &Expr) -> Option<(Option<Expr>, &Expr)> {
    split_static_nav_then(expr, reorders_a_sequence)
}

/// `expr` as `NAV | map(f)` or `NAV | filter(f)` for a static navigation `NAV` (none for the
/// document itself): the navigation (`None` at the root) and that stage; `None` for any other shape
/// (#6986).
///
/// A `map` whose body the parser answers over the list of members is parsed as
/// `(if has-members then [.[] | f] else . end) | map(.)` ([`jq::is_yq_map_over_the_list`]); that
/// `if` stage is the `map`'s own, not part of `NAV`, so its result takes the mapped node's style as
/// a plain `map`'s does (#8100).
pub(super) fn split_map_read(expr: &Expr) -> Option<(Option<Expr>, &Expr)> {
    let (mut nav, last) = split_last_stage(expr)?;
    // #9967: `filter(f)` takes its node's flow style as `map(select(f))` does.
    if !matches!(last, Expr::Builtin(Builtin::Map(_) | Builtin::Filter(_))) {
        return None;
    }
    // #7018: peel chained trailing `map(...)` stages (`.a | map(.) | map(.)`).
    while nav
        .last()
        .is_some_and(|stage| matches!(stage, Expr::Builtin(Builtin::Map(_))))
    {
        nav.pop();
    }
    if nav
        .last()
        .is_some_and(|head| jq::is_yq_map_over_the_list(head, last))
    {
        nav.pop();
    }
    static_nav_in_front(nav, last)
}

/// `expr` as `NAV | LAST` for a static navigation `NAV` (none for the document itself) and a last
/// stage `is_last` accepts: the navigation (`None` at the root) and that stage; `None` for any
/// other shape: [`split_reorder_read`]'s parse (#6877).
pub(super) fn split_static_nav_then(
    expr: &Expr,
    is_last: impl Fn(&Expr) -> bool,
) -> Option<(Option<Expr>, &Expr)> {
    let (nav, last) = split_last_stage(expr)?;
    if !is_last(last) {
        return None;
    }
    static_nav_in_front(nav, last)
}

/// `nav | last` as the navigation (`None` at the root) and `last`, when every stage of `nav` is a
/// static navigation; `None` otherwise. The tail of [`split_static_nav_then`] and [`split_map_read`].
fn static_nav_in_front<'e>(
    mut nav: Vec<&'e Expr>,
    last: &'e Expr,
) -> Option<(Option<Expr>, &'e Expr)> {
    // `. | sort` is `sort`: an identity stage in front of the navigation moves nothing.
    nav.retain(|stage| !matches!(stage, Expr::Identity));
    if nav.is_empty() {
        return Some((None, last));
    }
    all_static_nav(&nav).then(|| (Some(pipe_of(&nav)), last))
}

/// The node `nav` reaches from `cursor` (`cursor` itself for none), when it is a flow-style
/// sequence: the one definition of "the target of a reorder that keeps its presentation" that
/// [`reorder_read_as_write`] and [`reorders_a_flow_sequence`] share (#6877).
fn flow_sequence_target<'a, W: AsRef<[u64]> + Clone>(
    nav: Option<&Expr>,
    cursor: YamlCursor<'a, W>,
) -> Option<YamlCursor<'a, W>> {
    flow_collection_target(nav, cursor)
        .filter(|target| matches!(target.value(), YamlValue::Sequence(_)))
}

/// The node `nav` reaches from `cursor` (`cursor` itself for none), when it is a flow-style
/// sequence or mapping: what [`flow_sequence_target`] narrows to a sequence, and the node whose
/// style a `map` over it takes (#6986).
pub(super) fn flow_collection_target<'a, W: AsRef<[u64]> + Clone>(
    nav: Option<&Expr>,
    cursor: YamlCursor<'a, W>,
) -> Option<YamlCursor<'a, W>> {
    let target = match nav {
        None => cursor,
        Some(nav) => match eval_with_cursor_using::<YqSemantics, _>(nav, cursor) {
            GenericResult::OneCursor(target) => target,
            _ => return None,
        },
    };
    (matches!(
        target.value(),
        YamlValue::Sequence(_) | YamlValue::Mapping(_)
    ) && target.style() == "flow")
        .then_some(target)
}

/// The write form of a read that reorders a flow-style sequence (#6877): `NAV | sort` is
/// `(NAV |= sort) | NAV`, which keeps what yq keeps of the node it reorders in place (its flow
/// style and its comments) because the write replays the pristine tree. `None` unless `expr` is
/// such a read and the node it reaches is a flow-style sequence: a block-style one stays on the
/// streamers, which write it as yq does.
pub(super) fn reorder_read_as_write<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    let (nav, reorder) = split_reorder_read(expr)?;
    let target = flow_sequence_target(nav.as_ref(), cursor)?;
    if matches!(reorder, Expr::Builtin(Builtin::Sort))
        && succinctly::jq::eval_generic::yq_flow_sort_has_int_error(target)
    {
        return None;
    }
    let path = nav.unwrap_or(Expr::Identity);
    Some(Expr::Pipe(
        vec![
            Expr::Update {
                path: Box::new(path.clone()),
                filter: Box::new(reorder.clone()),
            },
            path,
        ]
        .into(),
    ))
}

/// Whether `expr` is `NAV | REORDER` ([`split_reorder_read`]) over a flow-style sequence in some
/// document of `bytes`: the YAML output of it takes the DOM route, which answers it through
/// [`reorder_read_as_write`] with the sequence's style and comments (#6877). The streamers write
/// the reordered items without them.
fn reorders_a_flow_sequence(expr: &Expr, index: &YamlIndex, bytes: &[u8]) -> bool {
    let Some((nav, _)) = split_reorder_read(expr) else {
        return false;
    };
    any_document(index, bytes, |doc| {
        flow_sequence_target(nav.as_ref(), doc).is_some()
    })
}

/// Whether `expr` is `NAV | map(f)` ([`split_map_read`]) over a flow-style sequence or mapping
/// with a comment inside it, in some document of `bytes` (#6986). The streamers write such a
/// result in flow, but without the layout a comment between its items needs, so it takes the DOM
/// route, which gives the result the node's flow style ([`restyle_flow_map_result`]) and lays the
/// comments out. Every other flow node keeps the streamers, several times faster on a large one;
/// a comment elsewhere in the document, or the node's own (which yq does not keep), does not count.
fn maps_a_commented_flow_collection(expr: &Expr, index: &YamlIndex, bytes: &[u8]) -> bool {
    if !index.has_comments() {
        return false;
    }
    let Some((nav, _)) = split_map_read(expr) else {
        return false;
    };
    any_document(index, bytes, |doc| {
        flow_collection_target(nav.as_ref(), doc).is_some_and(|target| target.has_comment_below())
    })
}

#[cold]
#[inline(never)]
fn maps_a_decorated_null_document(expr: &Expr, index: &YamlIndex, bytes: &[u8]) -> bool {
    if (!index.has_comments() && !index.has_anchors())
        || !top_level_comma_branches(expr).map_or_else(
            || reshape_presentation::carries_scalar_document_leading(expr),
            |bs| {
                bs.iter()
                    .any(|b| reshape_presentation::carries_scalar_document_leading(b))
            },
        )
    {
        return false;
    }
    any_document(index, bytes, |doc| {
        let value = doc.value();
        (DocumentValue::is_null(&value)
            || (matches!(
                DocumentCursor::explicit_tag(&doc),
                Some("!!null" | "!<tag:yaml.org,2002:null>")
            ) && !matches!(value, YamlValue::Mapping(_) | YamlValue::Sequence(_))))
            && !doc.is_alias()
            && !doc.index().synthesized_empty()
            && (DocumentCursor::anchor(&doc).is_some()
                || DocumentCursor::joined_line_comments_raw(&doc).is_some()
                || DocumentCursor::document_has_standalone_comments(&doc))
    })
}

/// The documents of `text`, which `index` was built from. The root (`bp_pos` 0) is always the
/// virtual document sequence, whatever the text holds.
pub(super) fn source_documents<'a>(index: &'a YamlIndex, text: &'a [u8]) -> YamlElements<'a> {
    let YamlValue::Sequence(docs) = index.root(text).value() else {
        panic!("root is always the virtual document sequence"); // patchcov: coverage tolerate-line reason="unreachable: `YamlCursor::value` returns `Sequence` unconditionally at bp_pos 0"
    };
    docs
}

/// Whether `test` holds for some document of `bytes`.
fn any_document(
    index: &YamlIndex,
    bytes: &[u8],
    test: impl Fn(YamlCursor<'_, Vec<u64>>) -> bool,
) -> bool {
    let root = index.root(bytes);
    let YamlValue::Sequence(mut docs) = root.value() else {
        return false;
    };
    while let Some((doc, rest)) = docs.uncons_cursor() {
        if test(doc) {
            return true;
        }
        docs = rest;
    }
    false
}

/// Applies yq `map` flow-style and `!!seq` tag bits to a `LazySeq` root tree (#7018).
pub(super) fn apply_yq_map_meta(tree: &mut CommentTree, flow: bool, tagged: bool) {
    if !flow && !tagged {
        return;
    }
    let mut meta = NodeMeta::empty();
    if flow {
        meta = meta.with_style("flow");
    }
    if tagged {
        meta = meta.with_tag(Some("!!seq".to_string()));
    }
    tree.set_meta(meta);
}

/// Give the one array `results` holds the flow style of the node a `NAV | map(f)` maps, when that
/// node is a flow-style sequence or mapping, and nothing else of that node: yq's `map` builds a
/// new sequence that copies the style of the node it maps, not its comments or anchor (#6986).
/// The items keep the trees the evaluation gave them.
pub(super) fn restyle_flow_map_result<W: AsRef<[u64]> + Clone>(
    expr: &Expr,
    cursor: YamlCursor<'_, W>,
    results: &mut [ResultWithComments],
) {
    let [(OwnedValue::Array(_), tree)] = results else {
        return;
    };
    let Some((nav, _)) = split_map_read(expr) else {
        return;
    };
    let Some(target) = flow_collection_target(nav.as_ref(), cursor) else {
        return;
    };
    let non_empty = matches!(target.value(), YamlValue::Sequence(s) if !s.is_empty())
        || matches!(target.value(), YamlValue::Mapping(m) if !m.is_empty());
    if non_empty {
        apply_yq_map_meta(tree, true, tree.meta().tag().is_some());
    }
}

/// Whether `expr` is a `sort`/`sort_by` of a mapping in some document of `bytes`, which the M2
/// streamers answer as an owned object with no comments, style, anchors or tags (#4386). The
/// DOM route traces them through ([`reshape_presentation`]), so those inputs take it, as the
/// `--sort-keys` alias fallback does. A sorted *array* streams its elements' own cursors and
/// keeps them, which is why only a mapping is sent: the target is found by evaluating the
/// path in front of the sort on each document (a path that is not a single node answers no).
fn sorts_a_mapping(expr: &Expr, index: &YamlIndex, bytes: &[u8]) -> bool {
    fn unwrap(mut expr: &Expr) -> &Expr {
        while let Expr::Paren(inner) = expr {
            expr = inner;
        }
        expr
    }
    let (prefix, last) = match unwrap(expr) {
        Expr::Pipe(stages) => match stages.split_last() {
            Some((last, prefix)) => (Some(prefix), unwrap(last)),
            None => return false,
        },
        other => (None, other),
    };
    if !matches!(last, Expr::Builtin(Builtin::Sort | Builtin::SortBy(_))) {
        return false;
    }
    let prefix = prefix
        .filter(|prefix| !prefix.is_empty())
        .map(|prefix| Expr::Pipe(prefix.to_vec().into()));
    let root = index.root(bytes);
    let YamlValue::Sequence(mut docs) = root.value() else {
        return false;
    };
    while let Some((doc, rest)) = docs.uncons_cursor() {
        let target = match &prefix {
            None => Some(doc),
            Some(path) => match eval_with_cursor_using::<YqSemantics, _>(path, doc) {
                GenericResult::OneCursor(cursor) => Some(cursor),
                _ => None,
            },
        };
        if target.is_some_and(|cursor| matches!(cursor.value(), YamlValue::Mapping(_))) {
            return true;
        }
        docs = rest;
    }
    false
}

/// Whether `expr` sorts anywhere inside it and some document of `bytes` has a sequence or mapping
/// key (#10069). A sorted mapping is an owned object, and the streamers write such a key of one as
/// `""`; the DOM route writes it as yq does, also for `map(sort)` and `.[] | sort`.
fn sorts_over_collection_keys(expr: &Expr, index: &YamlIndex, bytes: &[u8]) -> bool {
    fn holds_one<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>, depth: usize) -> bool {
        // A document nested too deep is refused by the evaluation itself.
        if check_nesting_depth(depth).is_err() {
            return false;
        }
        match cursor.value() {
            YamlValue::Mapping(fields) => {
                for field in fields {
                    if matches!(field.key(), YamlValue::Mapping(_) | YamlValue::Sequence(_))
                        || holds_one(field.value_cursor(), depth + 1)
                    {
                        return true;
                    }
                }
                false
            }
            YamlValue::Sequence(mut elements) => {
                while let Some((element, rest)) = elements.uncons_resolved_cursor() {
                    if holds_one(element, depth + 1) {
                        return true;
                    }
                    elements = rest;
                }
                false
            }
            _ => false,
        }
    }
    jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::Sort | Builtin::SortBy(_)))
        && any_document(index, bytes, |doc| holds_one(doc, 0))
}

pub(super) fn stream_yaml_sort_keys_alias_fallback<W: Write>(
    writer: &mut W,
    bytes: &[u8],
    expr: &Expr,
    doc_filter: Option<(usize, usize)>,
    sink: &mut ErrorSink,
    output_config: &OutputConfig,
    state: FallbackStreamState<'_>,
) -> Result<usize> {
    let FallbackStreamState {
        strip_style,
        sort_keys,
        doc_streamed,
        any_truthy,
        after_bom,
    } = state;
    // Every caller of this function already parsed `bytes` successfully
    // (that `YamlIndex::build` is exactly how `index.has_aliases()` was
    // known before deciding to call this at all) -- `YamlIndex::build` is
    // pure, so this second parse of the identical bytes cannot fail either.
    // The `?` below exists only because `evaluate_yaml_direct_filtered`'s
    // signature returns `Result` for its *own*, more general callers.
    let eval_result = evaluate_yaml_direct_filtered(
        bytes,
        expr,
        doc_filter,
        sink,
        DirectEvalOptions {
            need_comments: true,
            strip_style,
            sort_keys,
            mark_json_sourced: false,
            stop_at_error: true,
            after_bom,
            controls_no_head: false,
            print_to_bad_document: false,
        },
    );
    let (doc_results, num_docs) = eval_result?; // patchcov: coverage tolerate-line reason="unreachable: bytes already parsed successfully by every caller (#1350)"
    for results in doc_results {
        // #2486: `---` only ever separates distinct *documents*, never two
        // results produced from evaluating the same document (e.g. `.[]`
        // yielding several outputs) -- the DOM `else` branch's own loop
        // gives every result in `results` the same treatment, and `-P`
        // confirms it live: multiple results from one document print back
        // to back with no separator between them. Only the first result in
        // each `results` group gets a chance at `doc_streamed`'s marker;
        // every later result in the same group gets none.
        let mut first_result_in_doc = true;
        for (result, comments) in results {
            // Mirrors the DOM `else` branch's own identical truthiness
            // accumulation for `--exit-status` (#178).
            // #8181: yq's rule reads the node's tag and spelling, which the tree holds.
            // A YAML route: it prints an alias as one.
            *any_truthy |= !jq::yq_result_no_match(&result, comments.meta(), true);
            // #2427: or every result, in a file after the first printed result's.
            let separator =
                (first_result_in_doc || separate_every_result()).then_some(DocSeparatorArgs {
                    doc_streamed: &mut *doc_streamed,
                    no_doc: output_config.no_doc,
                    own_marker: prints_own_marker(&result, &comments),
                });
            first_result_in_doc = false;
            output_value(writer, &result, &comments, output_config, separator)?;
        }
    }
    Ok(num_docs)
}

/// Evaluate a jq expression on an OwnedValue by converting to JSON and back.
///
/// Variables (`--arg`/`--argjson`, and `$ARGS` under `--jq-extensions`, #7616) are substituted
/// into `expr` up front in `run_yq`, so this function needs no evaluation context (#284).
///
/// This is `yq_runner.rs`'s own function (`jq_runner/evaluation.rs` has an unrelated,
/// separate `evaluate_input` for jq mode). It always *evaluates* with
/// `YqSemantics` below, but the round-trip's own formatter deliberately
/// stays `to_json_for_reindex::<JqSemantics>()`, not `<YqSemantics>` or
/// `to_json_yq()` (#1051):
///
/// - Its `NumberLiteral` echo is unconditional either way (#1051's actual
///   fix), so a document-sourced literal like `1e2` survives this round trip
///   with its exact spelling untouched regardless of which `S` is passed —
///   the DOM fallback taken by `--slurp` and by `--inplace` for any
///   expression `can_use_m2_streaming` doesn't allow-list (`tostring` is not
///   on that list) used to reformat it via jq's `format_number_jq_compat`
///   before the evaluator ever ran, silently rewriting fields the query
///   never touched on an in-place write.
/// - Its NaN/Infinity handling is also unconditional (code review on this
///   fix's first draft caught this live — `-i '.b = (.a | tostring)'` on
///   `a: .inf` silently rewrote it to `a: null` through `to_json_yq()`'s
///   RFC-8259 "null" substitution, wrong for this purely-internal round
///   trip), matching `eval_owned_input`'s identical reindex bridge for
///   `reduce`/`foreach` (#561, #472).
/// - The *fallback* arm -- a plain, already-literal-less `Float` -- used to
///   be `S`-gated, and `YqSemantics` there was actively wrong for this call
///   site: `parse_input`'s `--input-format json` path collapses every
///   number to a plain `Int`/`Float` via `to_owned_canonicalizing_numbers`
///   (#978, matching real yq's "a JSON-sourced number never keeps its own
///   spelling" convention) *before* the value reaches here, and forcing
///   yq's decimal point back onto it reintroduced the bug #978 fixed
///   (`--slurp --input-format json '.'` on `{"a":1e2}` regressed from
///   `[{"a":100}]` to `[{"a":100.0}]`, caught by CI). Since #2902 the
///   bridge writes a bare `Float` as a mode-independent token that
///   reparses to the same bare `Float`, so `S` no longer changes the
///   round trip at all; `JqSemantics` stays only because nothing here
///   evaluates under it. That same change removed the accident this route
///   used to rely on -- jq mode spelled a whole `Float(100.0)` as `100`,
///   so it came back an *integer* literal and printed `a: 100` like real
///   yq -- which is why `from_number_literal_plain` (the #978 canonicalizer)
///   now types a whole-valued JSON float as `Int` itself, as yq's own
///   decoder does. An untouched i64-overflow scalar is already lossy
///   through this whole-document round trip regardless (confirmed live:
///   real yq keeps `99999999999999999999` byte-for-byte via `-i`, which
///   this reindex-through-`f64` architecture cannot match either way).
pub(super) fn evaluate_input(
    input: &OwnedValue,
    expr: &jq::Expr,
    sink: &mut ErrorSink,
) -> Result<Vec<OwnedValue>> {
    let resolved = resolve_fold_write_targets_owned(input, expr);
    let expr = resolved.as_ref().unwrap_or(expr);
    // #3479: a scalar input, which is what `-R` hands this function once per
    // line, and a filter of one of the shapes the owned evaluator answers
    // against the value itself (`.`, `. + "x"`, `.a`, `tostring`, ...): answer
    // it without writing the value out, indexing it and dispatching through the
    // generic evaluator, which was the whole cost of the call. `None` is any
    // other filter, or a container, and goes on below as before.
    if let Some(result) = jq::eval_owned_scalar_fast::<YqSemantics>(expr, input) {
        return Ok(query_result_to_owned_values(result, sink));
    }

    // Convert OwnedValue to JSON bytes for indexing
    let doc = match input
        .reindexed_without_provenance::<jq::JqSemantics>()
        .map(std::rc::Rc::new)
    {
        Ok(doc) => doc,
        // #3261: report and yield nothing, exactly as `query_result_to_owned_values`'s
        // own `QueryResult::Error` arm does for a failure surfacing further downstream.
        //
        // Unreachable via any real yq CLI document-input path: every document
        // reaching this function was already parsed by `parse_input`, whose YAML/JSON
        // reader rejects anything past its own depth-128 guard -- confirmed live, a
        // 300-level document fails at parse time with "nesting depth exceeds limit of
        // 128" before ever reaching this reindex (#3261).
        Err(e) => {
            sink.report(DiagStyle::Yq, &e, &no_location()); // patchcov: coverage tolerate-line reason="unreachable: see the block comment above this arm"
            return Ok(Vec::new()); // patchcov: coverage tolerate-line reason="unreachable: see the block comment above this arm"
        } // patchcov: coverage tolerate-line reason="unreachable: see the block comment above this arm"
    };

    // The converged evaluator (#3479), told which document it is evaluating:
    // this value was decoded and re-indexed above, so a construct the generic
    // evaluator hands to the owned one evaluates over that index rather than
    // writing the value out and indexing it again, which `-R` would pay once
    // per line. See `jq::eval_reindexed_document`.
    let result = jq::eval_reindexed_document::<YqSemantics>(expr, &doc);
    Ok(query_result_to_owned_values(result, sink))
}

/// Convert a `QueryResult` into `Vec<OwnedValue>`, reporting an uncaught
/// error/break through `sink` (evaluation continues past one, per yq's
/// convention -- see `ErrorSink`'s own doc comment) rather than failing the
/// whole run. Factored out of [`evaluate_input`] so `--eval-all`'s
/// `eval_documents_together` call site (#715, #2427) shares the exact same
/// conversion/error-reporting policy instead of a second, divergence-prone
/// copy.
pub(super) fn query_result_to_owned_values(
    result: QueryResult<'_, Vec<u64>>,
    sink: &mut ErrorSink,
) -> Vec<OwnedValue> {
    // A decode failure while materializing is an uncaught error like any
    // other (#1247): report it and yield nothing, exactly as the
    // `QueryResult::Error` arm below does.
    //
    // Both callers ([`evaluate_input`] above, `eval_documents_together`
    // below) only ever produce a `result` rooted in an already-decoded
    // `OwnedValue` re-serialized to JSON and reindexed -- `eval_owned_input`
    // (this function's non-path-context caller) explicitly converts every
    // `One`/`Many` it sees into `Owned`/`ManyOwned` before returning, and the
    // path-tracking branch builds its own `Owned`/`ManyOwned` results
    // throughout since a path is always a concrete `Vec<OwnedValue>`, never
    // a lazy cursor. So a genuine decode failure in the `One`/`OneCursor`/
    // `Many` arms below is defense-in-depth, not a reachable path today --
    // same argument `eval_generic.rs`'s textually-similar bridge relies on
    // (search "defense-in-depth" there). Kept as `Result` rather than
    // `.unwrap()` so a real failure, if this invariant is ever violated,
    // surfaces as a normal `EvalError` instead of a panic.
    match result {
        QueryResult::One(v) => {
            let Some(v) = sink.materialize(
                DiagStyle::Yq,
                generic_to_owned::<YqSemantics, _>(&v),
                &no_location(),
            ) else {
                return Vec::new();
            };
            vec![v]
        }
        QueryResult::OneCursor(c) => {
            let Some(v) = sink.materialize(
                DiagStyle::Yq,
                generic_to_owned::<YqSemantics, _>(&c.value()),
                &no_location(),
            ) else {
                return Vec::new();
            };
            vec![v]
        }
        QueryResult::Many(vs) => {
            let Some(vs) = sink.materialize(
                DiagStyle::Yq,
                vs.iter()
                    .map(generic_to_owned::<YqSemantics, _>)
                    .collect::<core::result::Result<Vec<_>, _>>(),
                &no_location(),
            ) else {
                return Vec::new();
            };
            vs
        }
        QueryResult::None => vec![],
        // Real yq streams nothing before a top-level error/break — a
        // `Partial`'s already-produced prefix is discarded the same way an
        // outright `Error`/`Break` already is (#2392). `Halt` is the one
        // control that keeps its prefix (jq's own `halt` contract, #791/
        // #1897), so it stays its own arm below.
        // An `-o=<format>` encoder runs while yq prints, so the results before the one it
        // refuses are printed (#6923).
        QueryResult::Partial(vs, jq::Control::Error(e)) if e.is_output_encoder() => {
            sink.report(DiagStyle::Yq, &e, &no_location());
            vs
        }
        QueryResult::Error(e) | QueryResult::Partial(_, jq::Control::Error(e)) => {
            sink.report(DiagStyle::Yq, &e, &no_location());
            vec![]
        }
        QueryResult::Owned(v) => vec![v],
        QueryResult::ManyOwned(vs) => vs,
        QueryResult::Break(label) | QueryResult::Partial(_, jq::Control::Break(label)) => {
            sink.report_break(DiagStyle::Yq, &label, &no_location());
            vec![]
        }
        // `halt`/`halt_error` (#791): not a diagnostic, so no `sink.report*`
        // call — `request_halt` records the exit code for the caller's loop
        // to short-circuit on, without touching `hit`/`report_count`.
        QueryResult::Halt(code) => {
            sink.request_halt(code);
            vec![]
        }
        // The outputs already produced no longer vanish behind the failure
        // (#400, #494) — but only for `Halt`; see the merged `Error`/`Break`
        // arms above (#2392).
        QueryResult::Partial(vs, jq::Control::Halt(code)) => {
            sink.request_halt(code);
            vs
        }
    }
}
