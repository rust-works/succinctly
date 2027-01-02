//! `--eval-all`: its documents gathered and evaluated once as a list, and the results printed,
//! split or written back.

use super::*;

/// What both halves of an `--eval-all` run read.
#[derive(Clone, Copy)]
pub(super) struct EvalAllInput<'a> {
    pub(super) args: &'a YqCommand,
    /// The program as it is evaluated, an `-o` encoder included.
    pub(super) expr: &'a Expr,
    pub(super) input_files: &'a [String],
    /// The `--split-exp` expression.
    pub(super) split_expr: Option<&'a Expr>,
    /// Whether the evaluation notes each result's document and file (#2427).
    pub(super) eval_all_origins: bool,
}

/// What [`finish`] prints with.
#[derive(Clone, Copy)]
pub(super) struct EvalAllPrint<'a> {
    pub(super) output_config: &'a OutputConfig,
    pub(super) split_encoder: Option<&'a YqOutputEncoder>,
    pub(super) split_exp_format: OutputFormat,
    pub(super) has_split_doc: bool,
    pub(super) results_have_no_document: bool,
    pub(super) check_inplace_yaml_readback: bool,
}

/// What [`gather_and_evaluate`] leaves for the rest of the run; all of it unset without
/// `--eval-all`. The driver holds it to the end of the run, which keeps the gate in `presented`
/// open until the output is flushed.
#[derive(Default)]
pub(super) struct EvalAllRun {
    /// ADR-0030 P2 (#5429): the presentation gate of the `--eval-all` evaluation, open from the
    /// evaluation to the output of its results.
    presented: Option<ea_presentation::EaPresentation>,
    /// The run is taken by the plain per-document route.
    pub(super) per_document: bool,
    /// #8506: how many documents the list route read, so its printer knows whether a `---` can mark
    /// a change of document.
    document_count: Option<usize>,
    results: Option<Vec<OwnedValue>>,
    /// The sources, and the exit code of a `--validate` failure among them.
    pub(super) pregathered: Option<(Vec<GatheredSource>, Option<i32>)>,
    result_origins: Option<Vec<jq::ResultOrigin>>,
    /// The reports before any evaluation: `-i` keeps the file when one is added (#8748).
    reports_before: usize,
    /// Rewritten filter when a document-node fold write target resolved up front (#8057).
    pub(super) rewritten_expr: Option<Expr>,
}

/// Reads and evaluates the documents of an `--eval-all` run, and decides which route prints it.
///
/// #4380: `--eval-all` evaluates through the owned-value route, which carries no `CommentTree`, so
/// it drops every comment, anchor and style even for `.`. For a filter real yq answers the same
/// either way (`eval_all_matches_per_document`) the run is rerouted through the plain per-document
/// route, which keeps all three -- once the owned-value route has shown it would have succeeded.
/// That evaluation is the contract being kept: the bridge's nesting-depth, colliding-key and
/// stray-comma refusals, a source failing `--validate` ending the run before any output (#1564),
/// and an erroring document printing nothing at all, where the plain route would print the
/// documents before it. A run it fails hands its results and its gathered sources on to [`finish`]
/// unchanged.
///
/// Left to [`finish`] regardless: JSON-sourced input (no comment or anchor to keep, and the plain
/// route spells `1e19` where `--eval-all` gives `1e+19`, #2902).
///
/// `filter_expr` is the filter as written, without the `-o` encoder where that encoder's route
/// follows the filter (#9259). `encoded_doc_write` is set when an `-o` encoder, whichever it is,
/// prints a filter that [`eval_all_single_doc_write_per_document`] admits, without `-i` (#10100).
/// `split_for_enc` is set when `--split-exp` encodes to a format that writes comments or reads a
/// scalar's spelling.
pub(super) fn gather_and_evaluate(
    input: EvalAllInput<'_>,
    filter_expr: &Expr,
    encoded_doc_write: bool,
    split_for_enc: bool,
    sink: &mut ErrorSink,
) -> Result<EvalAllRun> {
    let EvalAllInput {
        args,
        expr,
        input_files,
        split_expr,
        eval_all_origins,
    } = input;
    // #8234: a lone write whose right side is no literal answers each document on its own where
    // yq reads that right side in none of them (the documents are checked once read, below).
    let per_document_by_shape = eval_all_matches_per_document(filter_expr)
        || eval_all_metadata_write_per_document(filter_expr);
    // #8132: a key rename (or pipe combining renames with static navigation, literal writes or
    // `del`) answers each document on its own too, where the list is not empty and no source holds
    // an aliased/anchored key or a merge key (checked once read, below).
    let key_rename = eval_all_key_rename_per_document(filter_expr);
    // #4380: a pure write whose right side reads the document (`.a = .l`, `.b = .a`, `.c = .a |
    // .d = .l`) matches per-document evaluation only when the whole run holds one YAML document.
    let single_doc_write = eval_all_single_doc_write_per_document(filter_expr);
    let nav_meta_write = split_leading_filtering_nav(filter_expr)
        .is_some_and(|s| writes_only_closed_values(&s.rest) && count_meta_assigns(&s.rest) > 0);
    // #4380: a pipe of literal writes and deletes, over any number of documents. Not under
    // `--split-exp` or `--doc`.
    let write_pipe = split_expr.is_none()
        && args.document.is_none()
        && eval_all_write_pipe_per_document(filter_expr);
    let by_per_doc =
        per_document_by_shape || key_rename || single_doc_write || nav_meta_write || write_pipe;
    // #8054: or a `del()` of its own that selects by node metadata, which the owned value
    // answers with defaults and the per-document route resolves on each document's cursor.
    let is_yaml = resolve_run_input_format(args.input_format, input_files) == InputFormat::Yaml;
    let by_shape = is_yaml && (by_per_doc || is_lone_write(filter_expr));
    // `-i` writes the one evaluation's results to the first file (#7042). With one file that is the
    // file the per-document route writes back, so a filter of a per-document shape takes the
    // rewrite too (#8748, #8132, #4380); with several files, or another filter, it never does.
    // Every run without `-i` is read here, whatever its filter, because a list that holds one null
    // document takes the plain route too (#5721, below); a run that does not hands its sources and
    // its results on to [`finish`], which evaluates them the same way.
    let one_file_rewrite = input_files.len() == 1
        && is_yaml
        && (by_per_doc
            || jq::walk::any_subexpr(filter_expr, &mut |e| matches!(e, Expr::Reduce { .. })));
    let mut run = EvalAllRun {
        reports_before: sink.report_count(),
        ..EvalAllRun::default()
    };
    if args.eval_all && (!args.inplace || one_file_rewrite) {
        let mut gathered = gather_input_sources(
            input_files,
            args.input_format,
            args.front_matter,
            args.validate,
            args.output_format,
            args.eval_all,
            false,
        )?;
        if gathered.1.is_none() {
            strip_null_containers_from_sources(expr, &mut gathered.0, true);
            // ADR-0030 P2 (#5429): the sources whose presentation the results may name keep the
            // index they are read through.
            let split_keep_all = split_expr.is_some_and(split_reads_context);
            let presented_sources = ea_presentation::presented_sources(
                eval_all_presents(args, input_files)
                    || split_for_enc
                    || jq::presentation_src::expr_encodes_yaml(expr),
                split_keep_all || nav_meta_write,
                &gathered.0,
            );
            let (all_docs, presented_indexes, alias_tables) =
                eval_all_documents_keeping(&gathered.0, args.document, &presented_sources, true)?;
            run.document_count = Some(all_docs.len());
            // #10100: whether a document read has an alias or a merge key. The list route answers a
            // write whose right side reads the document without these tables, so the aliases of a
            // node it writes keep their old value, in every output format. Not where the right side
            // climbs (`parent`, and `root`, which is `parent(-1)`): yq counts the key the write
            // creates in the parent of an alias, as the list route does and the document route
            // does not.
            let shares_nodes = !alias_tables.is_empty()
                && !jq::walk::contains_builtin(filter_expr, |b| {
                    matches!(b, Builtin::Parent | Builtin::ParentN(_))
                });
            let encoded_doc_write = encoded_doc_write
                && is_yaml
                && shares_nodes
                && all_docs.len() == 1
                && args.document.is_none();
            let resolved_expr = resolve_eval_all_fold_write_targets(&all_docs, expr);
            let expr = resolved_expr.as_ref().unwrap_or(expr);
            let filter_expr = match resolved_expr.as_ref() {
                Some(Expr::Pipe(s)) if !std::ptr::eq(input.expr, filter_expr) => &s[0],
                Some(e) => e,
                None => filter_expr,
            };
            let (per_document_by_shape, single_doc_write, by_shape) = if resolved_expr.is_some() {
                let d = eval_all_matches_per_document(filter_expr)
                    || eval_all_metadata_write_per_document(filter_expr)
                    || eval_all_resolved_fold_per_document(filter_expr);
                let s = eval_all_single_doc_write_per_document(filter_expr);
                (d, s, is_yaml && (d || s || is_lone_write(filter_expr)))
            } else {
                (per_document_by_shape, single_doc_write, by_shape)
            };
            // #8234: every document skips the right side, so none reads the list. A source with an
            // anchor or an alias keeps the list route: the write there follows the alias table,
            // which this check does not install (a byte scan, as `eval_all_documents_with_trees`).
            let source_has = |mark: u8| gathered.0.iter().any(|(bytes, ..)| bytes.contains(&mark));
            // #8132: a key rename keeps the list route over an aliased/anchored key or a merge key,
            // where the document route does not mirror yq's key-alias or merge-key rename rules;
            // value aliases (scalar, collection, or null) share their anchor via `alias_identity`.
            // #8497: a multi-document write with a computed index key reads its key across the
            // whole document list, so it stays on the list route rather than rerouting per doc.
            let multi_doc_computed_key = all_docs.len() > 1
                && jq::walk::any_subexpr(expr, &mut |e| matches!(e, Expr::IndexExpr { .. }));
            let presents_or_tag = eval_all_presents(args, input_files)
                || writes_tag(filter_expr)
                || ea_presentation::any_bad_int_bytes(&gathered.0);
            let per_document_by_list = by_shape
                && (per_document_by_shape
                    || (single_doc_write
                        && all_docs.len() == 1
                        && args.document.is_none()
                        && (presents_or_tag || shares_nodes))
                    || (nav_meta_write
                        && !all_docs.is_empty()
                        && presents_or_tag
                        && all_docs_take_filtering_nav_route(
                            &gathered.0,
                            &presented_indexes,
                            args.document,
                            filter_expr,
                        ))
                    // The list's answer stands where there is no presentation to keep, so a run
                    // over plain documents evaluates once.
                    || (write_pipe
                        && eval_all_presents(args, input_files)
                        && (presented_indexes.iter().any(Option::is_some)
                            || count_meta_assigns(filter_expr) > 0))
                    || (key_rename
                        && !all_docs.is_empty()
                        && aliases_safe_for_key_rename(&gathered.0))
                    || (!all_docs.is_empty()
                        && !multi_doc_computed_key
                        && !source_has(b'&')
                        && !source_has(b'*')
                        && all_docs
                            .iter()
                            .all(|(doc, ..)| jq::yq_unread_rhs_write(filter_expr, doc).is_some())));
            // #5721: yq evaluates a list of one document as it evaluates that document alone, so
            // the plain route's answer is `ea`'s whatever the filter. It is taken for a null
            // document, which is how the owned value reads an empty input (an empty stdin or
            // `-n`, an empty or comment-only file, a lone `---`, empty JSON or XML): only the plain
            // route spells it as yq does, as nothing (`[.]` is `-`, `select(true)` a blank line,
            // and a comment-only file prints its comments), where the owned value can only print
            // `null`. The list is not evaluated first, as it is for the shapes above: the filter
            // would run twice, and a `system` or `debug` in it act twice, for an answer the plain
            // route gives in any case, an error included.
            if matches!(
                all_docs.as_slice(),
                [(
                    OwnedValue::Null
                        | OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, _),
                    ..
                )]
            ) || (all_docs.len() == 1
                && !args.inplace
                && split_expr.is_none()
                && eval_all_presents(args, input_files)
                && gathered.0.len() == 1
                && gathered.0[0].1 == InputFormat::Yaml
                && (reshape_presentation::is_key_listing_query(expr)
                    || reshape_presentation::is_single_doc_map_write(expr)))
            {
                run.per_document = true;
            } else {
                let reported = sink.report_count();
                let _positions = source_positions::enter(expr, &gathered.0);
                let _names = eval_all_names_scope();
                let _shared_nodes = eval_all_shared_nodes_scope(expr, &gathered.0);
                let _unshared =
                    unshared_document_scope(expr, || sources_share_no_node(&gathered.0));
                run.presented = ea_presentation::enter(
                    &gathered.0,
                    presented_indexes,
                    &all_docs,
                    split_keep_all,
                );
                let (query_result, origins) = eval_documents_together_noting_origins(
                    expr,
                    &all_docs,
                    eval_all_origins,
                    run.presented.as_mut(),
                    &gathered.0,
                    alias_tables,
                );
                let results = query_result_to_owned_values(query_result, sink);
                run.result_origins = origins;
                if (per_document_by_list || encoded_doc_write)
                    && !(args.output_format == OutputFormat::Json
                        && run.presented.as_ref().is_some_and(|p| p.direct_yaml)
                        && !holds_write(filter_expr))
                    && sink.report_count() == reported
                    && sink.halted().is_none()
                {
                    run.per_document = true;
                    run.presented = None;
                } else {
                    run.results = Some(results);
                }
            }
            run.rewritten_expr = resolved_expr;
        }
        run.pregathered = Some(gathered);
    }
    Ok(run)
}

fn eval_all_resolved_fold_per_document(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Builtin(Builtin::Del(p)) => !matches!(strip_parens(p), Expr::Comma(_)),
        Expr::Assign { value: v, .. }
        | Expr::CompoundAssign { value: v, .. }
        | Expr::Update { filter: v, .. } => matches!(strip_parens(v), Expr::Literal(_)),
        Expr::MetaAssign {
            slot,
            value: v,
            is_update,
            ..
        } if *slot != MetaSlot::KeyName => {
            !*is_update && matches!(strip_parens(v), Expr::Literal(_))
        }
        _ => false,
    }
}

#[cold]
#[inline(never)]
fn all_docs_take_filtering_nav_route(
    sources: &[GatheredSource],
    indexes: &[Option<YamlIndex<Vec<u64>>>],
    doc_filter: Option<usize>,
    expr: &Expr,
) -> bool {
    let mut idx = 0usize;
    for (at, (bytes, ..)) in sources.iter().enumerate() {
        let Some(index) = indexes.get(at).and_then(Option::as_ref) else {
            return false; // patchcov: coverage tolerate-line reason="defensive: every source under a YAML run keeps its index when nav_meta_write is set (#4380)"
        };
        let mut docs = source_documents(index, bytes);
        while let Some((cursor, rest)) = docs.uncons_cursor() {
            if doc_filter.is_none_or(|t| t == idx) && filtering_nav_route(cursor, expr).is_none() {
                return false;
            }
            idx += 1;
            docs = rest;
        }
    }
    true
}

/// Whether no source has a key alias, anchored key, or merge key that a key rename answered on
/// the document route cannot match yq on (#8132). Value aliases (scalar, collection, or null)
/// share their anchor through `alias_identity` on the document route too. A source with a `*` and
/// also a `<` (a merge key), a `!!merge` tag or another format than YAML counts as not.
#[cold]
#[inline(never)]
fn aliases_safe_for_key_rename(sources: &[GatheredSource]) -> bool {
    sources
        .iter()
        .filter(|source| source.0.contains(&b'*'))
        .all(|(bytes, format, _, after_bom, file_idx)| {
            let controls_no_head = !glue_leading_marker_for(true, *file_idx);
            *format == InputFormat::Yaml
                && !bytes.contains(&b'<')
                && !tags_a_merge_key(bytes)
                && parse_yaml_keeping_index(bytes, *after_bom, controls_no_head, false)
                    .is_ok_and(|(_, index, _)| no_aliased_or_anchored_keys(index.root(bytes)))
        })
}

/// [`aliases_safe_for_key_rename`] for the documents below `root`.
fn no_aliased_or_anchored_keys<W: AsRef<[u64]> + Clone>(root: YamlCursor<'_, W>) -> bool {
    let mut pending = vec![root];
    while let Some(cursor) = pending.pop() {
        match cursor.value() {
            YamlValue::Mapping(fields) => {
                for field in fields {
                    let key = field.key_cursor();
                    if key.is_alias() || key.anchor().is_some() {
                        return false;
                    }
                    pending.push(field.value_cursor());
                }
            }
            YamlValue::Sequence(mut elements) => {
                while let Some((element, rest)) = elements.uncons_resolved_cursor() {
                    pending.push(element);
                    elements = rest;
                }
            }
            _ => {}
        }
    }
    true
}

/// Prints, splits or writes back an `--eval-all` run that is not rerouted.
///
/// The filter is evaluated once over the list of every document of every file, exposing
/// `file_index`/`fileIndex`/`fi` (#715): by [`gather_and_evaluate`], or here for a run it left
/// alone (`-i`). Input-gathering mirrors --slurp's DOM path (all_docs collection), but tracks each
/// document's origin file and within-file document index alongside it, and evaluates via
/// `eval_documents_together` -- which builds one context-list entry per document rather than
/// handing the expression an array of them (#2427). `--front-matter` is rejected in combination
/// by the caller, so every gathered body is `None` here.
pub(super) fn finish(
    input: EvalAllInput<'_>,
    print: EvalAllPrint<'_>,
    run: &mut EvalAllRun,
    writer: &mut LoudFlushWriter<OutSink>,
    sink: &mut ErrorSink,
) -> Result<ArmEnd> {
    let EvalAllInput {
        args,
        expr,
        input_files,
        split_expr,
        eval_all_origins,
    } = input;
    let EvalAllPrint {
        output_config,
        split_encoder,
        split_exp_format,
        has_split_doc,
        results_have_no_document,
        check_inplace_yaml_readback,
    } = print;
    let pregathered = run.pregathered.is_some();
    let (mut input_sources, validate_exit_code) = match run.pregathered.take() {
        Some(gathered) => gathered,
        None => gather_input_sources(
            input_files,
            args.input_format,
            args.front_matter,
            args.validate,
            args.output_format,
            args.eval_all,
            false,
        )?,
    };
    if !pregathered && validate_exit_code.is_none() {
        strip_null_containers_from_sources(expr, &mut input_sources, true);
    }
    if let Some(code) = validate_exit_code {
        // #1564: --eval-all combines every source into one evaluation
        // (see below), so a partial set missing the file that failed
        // (and everything after it) can't stand in for "every file
        // combined" -- bail before evaluating anything, unlike the
        // per-file-independent paths this issue actually fixes.
        return Ok(ArmEnd {
            any_truthy: false,
            exit: ArmExit::ReturnNow(code),
        });
    }

    // #1493 review: this branch was missed by the original fix --
    // every other output-producing branch resolves `Auto` per-source,
    // but `--eval-all` combines every source into one evaluation the
    // same way `--slurp` does, so it gets the identical "uniform
    // format across every source, falling back to Yaml if they
    // disagree" treatment `--slurp`'s own fix already established
    // (see that branch's own comment for the real-yq-mismatch
    // rationale on the mixed-format case).
    let mut source_formats = input_sources
        .iter()
        .map(|(_, format, ..)| output_basis_format(args, input_files, *format));
    let uniform_format = match source_formats.next() {
        Some(first) if source_formats.all(|f| f == first) => first,
        _ => InputFormat::Yaml,
    };
    let output_config = output_config.for_source(args, uniform_format);

    // #2427: the document *list*, not a slurped array. Real `ea` is the
    // ordinary evaluator with the initial context set to every document
    // of every file, each one flagged `EvaluateTogether`
    // (`pkg/yqlib/utils.go:85`) -- so `.name`, `keys`, `length` and
    // `del(.name)` all apply per document, while `[.]` collects across
    // the whole list. Each entry carries its own `(file, document)`
    // origin, which is what `file_index`/`document_index` read back.
    // A run that reached here from the per-document gate (#4380) has already
    // evaluated the list and failed; it hands the results over rather than
    // evaluating, and reporting, a second time.
    // #8212: the documents a lone key rename was evaluated over, kept to find the keys it renamed.
    let is_key_rename = matches!(
        strip_parens(expr),
        Expr::MetaAssign {
            slot: MetaSlot::KeyName,
            ..
        }
    );
    let mut renamed_docs = None;
    let results = match run.results.take() {
        Some(results) => results,
        None => {
            let presented_sources = ea_presentation::presented_sources(
                eval_all_presents(args, input_files)
                    || jq::presentation_src::expr_encodes_yaml(expr),
                false,
                &input_sources,
            );
            let (all_docs, presented_indexes, alias_tables) = eval_all_documents_keeping(
                &input_sources,
                args.document,
                &presented_sources,
                true,
            )?;
            run.document_count = Some(all_docs.len());
            let resolved_expr = resolve_eval_all_fold_write_targets(&all_docs, expr);
            let expr = resolved_expr.as_ref().unwrap_or(expr);
            let _positions = source_positions::enter(expr, &input_sources);
            let _names = eval_all_names_scope();
            let _shared_nodes = eval_all_shared_nodes_scope(expr, &input_sources);
            let _unshared = unshared_document_scope(expr, || sources_share_no_node(&input_sources));
            run.presented =
                ea_presentation::enter(&input_sources, presented_indexes, &all_docs, false);
            let (query_result, origins) = eval_documents_together_noting_origins(
                expr,
                &all_docs,
                eval_all_origins,
                run.presented.as_mut(),
                &input_sources,
                alias_tables,
            );
            let results = query_result_to_owned_values(query_result, sink);
            run.result_origins = origins;
            if is_key_rename {
                renamed_docs = Some(all_docs);
            }
            results
        }
    };

    // #4380: a merge of the documents (`. as $x ireduce ({}; . * $x)`) keeps what each document
    // says about its nodes; the replay is used when it gives the value the evaluator gave.
    let merged_tree = (results.len() == 1 && args.document.is_none())
        .then_some(())
        .filter(|()| !run.presented.as_ref().is_some_and(|p| p.direct_yaml))
        .filter(|()| reshape_presentation::merge_idiom(expr))
        .and_then(|()| eval_all_documents_with_trees(&input_sources))
        .and_then(|docs| reshape_presentation::trace_eval_all_merge(expr, &docs))
        .filter(|(value, _)| *value == results[0])
        // The comments only: a merge keeps the left node's style and takes the right's in places that
        // are not modelled here, and the printer without a tree was block style throughout.
        .map(|(value, tree)| {
            strip_presentation_style(
                &value,
                &reshape_presentation::without_flow_collection_comments(tree),
            )
        });
    // #8212: a lone key rename marks the new string keys of each document's result, so a key
    // that reads as another type is quoted as yq quotes it (`"123": 2`).
    // The documents carry no tags, so a source that may tag a key (`!foo 7: 3`, which yq keeps
    // bare) marks nothing.
    let rename_trees = (is_key_rename
        && merged_tree.is_none()
        && !input_sources.iter().any(|source| source.0.contains(&b'!')))
    .then(|| {
        reshape_presentation::eval_all_rename_trees(
            expr,
            || {
                let docs = match renamed_docs.take() {
                    Some(docs) => docs,
                    None => eval_all_documents(&input_sources, args.document).ok()?,
                };
                Some(docs.into_iter().map(|(doc, ..)| doc).collect())
            },
            &results,
        )
    })
    .flatten();
    // #8506: yq prints `---` between two results when the document they come from changes, not
    // between any two results. An owned result does not say which document it came from, so a
    // run over at most one document, where no result can change it, prints none (`.a | .[] | . + 1`
    // over `a: [1, 2]` is `2` / `3`). Over several documents the separator stays between every pair
    // of results.
    let several_documents = results.len() > 1
        && !has_split_doc
        // Both routes to here count the documents they read; none counted keeps the separator.
        && run.document_count.is_none_or(|count| count > 1);
    let eval_all_render = EvalAllRender {
        origins: run
            .result_origins
            .as_deref()
            .filter(|origins| origins.len() == results.len()),
        merged_tree: merged_tree.as_ref(),
        rename_trees: rename_trees.as_deref(),
        presented: run
            .presented
            .as_ref()
            .filter(|p| {
                output_config.output_format == OutputFormat::Yaml
                    || split_expr.is_some()
                    || p.direct_yaml
            })
            .map(|presented| (presented, &input_sources[..])),
        output_config: &output_config,
        has_split_doc,
        several_documents,
        strip_style: args.pretty_print,
    };
    let eval_all_outcome = match split_expr {
        Some(split_expr) => EvalAllRenderOutcome {
            any_truthy: split_eval_all_results(
                &results,
                &eval_all_render,
                split_expr,
                SplitFiles::new(split_exp_format, split_encoder.cloned()),
                results_have_no_document,
                args.document.is_none() && ends_in_split_doc(expr),
                sink,
            )?,
            emitted_string: false,
        },
        None => render_eval_all_results(writer, &results, &eval_all_render)?,
    };
    let any_truthy = eval_all_outcome.any_truthy;
    // #7042: `-i` with `--eval-all` writes the results of the one evaluation to the first file and
    // leaves the others as they are, as yq does. A halt or a reported error keeps the file as it
    // was (#1615), as does an `-e` run that found no match (#8171), and so does a YAML file with a
    // complex mapping key (#3463) that would be written back without it.
    if args.inplace {
        let Some(first) = input_files.first() else {
            anyhow::bail!("--inplace requires at least one file argument");
        };
        let mut output = writer.take_buffered()?;
        if sink.halted().is_none()
            && sink.report_count() == run.reports_before
            && !found_no_match(args.exit_status, any_truthy)
        {
            let format = resolve_run_input_format(args.input_format, input_files);
            if format != InputFormat::Json {
                let mut original = std::fs::read(first)
                    .with_context(|| format!("failed to read file: {first}"))?;
                let bom_len = front_matter::leading_bom_len(&original);
                original.drain(..bom_len);
                let after_bom = bom_len > 0;
                if !after_bom && HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed) {
                    if let Some(glued) = succinctly::yaml::glue_after_leading_marker_text(&original)
                    {
                        original = glued;
                    }
                }
                // #8177: two first files the walk would refuse, where yq writes the run's
                // results into them: an empty YAML one, and a transcoded one (TOML, XML, ...,
                // which reads as `Yaml` here too), whose text is not YAML and holds no complex
                // key. A transcoded file that is empty or has no document, or that may hold a
                // comment `--eval-all` would drop (#4380), keeps the walk.
                let skip_walk = match transcoded_input() {
                    Some(input) => {
                        !original.is_empty()
                            && !may_hold_comment(input, &original)
                            && input_sources
                                .first()
                                .is_some_and(|source| source.4 == 0 && !source.0.is_empty())
                    }
                    None => original.is_empty() && format == InputFormat::Yaml,
                };
                if !skip_walk {
                    refuse_yaml_complex_keys_for_inplace(&original, first, after_bom)?;
                }
            }
            // #8172: a first file holding no document `--doc` selects keeps its bytes.
            let first_holds_selected_doc = args.document.is_none()
                || match input_sources.first() {
                    Some(source) if source.4 == 0 => {
                        !eval_all_documents(std::slice::from_ref(source), args.document)?.is_empty()
                    }
                    _ => false,
                };
            if first_holds_selected_doc {
                if check_inplace_yaml_readback
                    && eval_all_outcome.emitted_string
                    && !output.is_empty()
                    && YamlIndex::build_yq(&output).is_err()
                {
                    let _wrap_guard = WrapScalarsGuard::enable();
                    let mut rewritten = Vec::new();
                    render_eval_all_results(&mut rewritten, &results, &eval_all_render)?;
                    if let Err(err) = YamlIndex::build_yq(&rewritten) {
                        anyhow::bail!(
                            "cannot write in-place output to {first}: rendered YAML does not read back even with --unwrapScalar=false ({err})"
                        );
                    }
                    output = rewritten;
                }
                std::fs::write(first, &output)
                    .with_context(|| format!("failed to write to file: {first}"))?;
            }
        }
    }
    Ok(ArmEnd {
        any_truthy,
        exit: ArmExit::Finish,
    })
}
