//! The default arm: every document evaluated on its own through the owned-value route, and the
//! results of all files printed once they are collected.

use super::*;

/// What the default arm reads.
#[derive(Clone, Copy)]
pub(super) struct DocumentsInput<'a> {
    pub(super) args: &'a YqCommand,
    /// The program as it is evaluated, an `-o` encoder included.
    pub(super) expr: &'a Expr,
    pub(super) input_files: &'a [String],
    pub(super) output_config: &'a OutputConfig,
    pub(super) has_split_doc: bool,
    /// Each result is separated by its own document and file (#2427).
    pub(super) per_result_origin: bool,
    /// Each result is built with no document unless the document has an alias (#9200).
    pub(super) built_unless_aliased: bool,
    pub(super) results_are_input_documents: bool,
    pub(super) printed_origins: &'a PrintedOrigins,
}

/// What [`collect_results`] leaves for [`print_results`], one entry per evaluated file.
struct CollectedResults {
    all_results: Vec<Vec<Vec<ResultWithComments>>>,
    /// The documents of each file already written, by their place in `all_results` (#6813).
    all_texts: Vec<Vec<DocumentText>>,
    all_origins: Vec<FileOrigins>,
    failed_files: Vec<bool>,
}

/// Runs the default arm. `pregathered` is what an `--eval-all` run taken by this route has read.
pub(super) fn run(
    input: DocumentsInput<'_>,
    pregathered: Option<(Vec<GatheredSource>, Option<i32>)>,
    into_first_file: &mut Option<IntoFirstFile>,
    writer: &mut LoudFlushWriter<OutSink>,
    sink: &mut ErrorSink,
) -> Result<ArmEnd> {
    let DocumentsInput {
        args, input_files, ..
    } = input;
    // Standard path: evaluate inputs. Both YAML and JSON input go
    // through `evaluate_yaml_direct_filtered`'s cursor-native evaluator
    // (#1398) -- see its own doc comment for why.

    // Collect input sources with their bytes and formats. `--front-matter`
    // is applied before validation, since the raw file bytes (e.g.
    // Markdown) aren't valid standalone YAML; `process` mode's body is
    // carried alongside each source for reattachment in `print_results`.
    let (input_sources, validate_exit_code) = match pregathered {
        Some(gathered) => gathered,
        None => gather_input_sources(
            input_files,
            args.input_format,
            args.front_matter,
            args.validate,
            args.output_format,
            args.eval_all,
            !args.eval_all,
        )?,
    };
    // #1564: each file's results are collected/emitted independently
    // of the others (the two calls below) -- process whatever passed
    // and report the failure once done, instead of losing every
    // earlier file's already-valid output the way this path used to.
    let collected = collect_results(input, &input_sources, sink)?;
    // #4380: under `--eval-all` yq prints nothing when any document raises (for instance a
    // per-document metadata validation failure on a later document).
    if args.eval_all && sink.hit() {
        return Ok(ArmEnd {
            any_truthy: false,
            exit: validate_exit_code.map_or(ArmExit::Finish, ArmExit::FinishThen),
        });
    }
    let any_truthy = print_results(input, &input_sources, collected, into_first_file, writer)?;
    Ok(ArmEnd {
        any_truthy,
        exit: validate_exit_code.map_or(ArmExit::Finish, ArmExit::FinishThen),
    })
}

/// Evaluates every document of every file, up to the error or halt that ends the run.
fn collect_results(
    input: DocumentsInput<'_>,
    input_sources: &[GatheredSource],
    sink: &mut ErrorSink,
) -> Result<CollectedResults> {
    let DocumentsInput {
        args,
        expr,
        input_files,
        output_config,
        has_split_doc,
        per_result_origin,
        built_unless_aliased,
        results_are_input_documents,
        ..
    } = input;
    // Process all inputs first to collect results, then determine multi-doc status
    // This avoids double-parsing YAML for document counting
    // Each entry in all_results is a Vec of document results from one file.
    // Each result carries its parallel CommentTree (issue #710); JSON
    // input has none, so it's paired with CommentTree::empty()
    // internally by `evaluate_yaml_direct_filtered`'s `need_comments`
    // gate below.
    let mut all_results: Vec<Vec<Vec<ResultWithComments>>> = Vec::new();
    let mut all_texts: Vec<Vec<DocumentText>> = Vec::new();
    // #2427: each file's documents' result origins, where they are read.
    let mut all_origins: Vec<FileOrigins> = Vec::new();
    // #8908: the files whose `--front-matter=process` body is not written, having failed.
    let mut failed_files: Vec<bool> = Vec::new();
    let mut global_doc_index: usize = 0;
    // #6813: JSON results that can be written as they are produced are not held as values.
    let writes_texts = !per_result_origin
        && args.front_matter.is_none()
        && !node_info::enabled()
        && streams_json_results(expr);
    'collect: for (bytes, format, _, after_bom, file_index) in input_sources {
        enter_gathered_front_matter(*file_index);
        // #2839: see the `'m2_files` loop of `run_yq_inner`.
        if stream_tail_error_pending() {
            break;
        }
        // #2427: `file_index` is a per-file constant on this path -- each
        // file is evaluated independently, so there is no combined
        // array whose top-level index could stand in for it. Real yq
        // stamps the number on every node as it decodes the file
        // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
        // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
        // on both binaries because of it.
        let _file_index_scope = file_index_scope_for(*file_index);
        let dom_origins = per_result_origin.then(|| {
            DomOriginsScope::enter(*file_index).built_unless_aliased(built_unless_aliased)
        });

        // Yaml/Auto and Json both go through the same cursor-native
        // evaluator now (#1398) -- see the matching comment on the
        // loop of `run_split::run` for why (JSON is a YAML subset;
        // routing it through `YamlIndex`/`mark_json_sourced` keeps
        // duplicate-key handling format-independent, unlike the old
        // `parse_input`/`evaluate_input` eager-`OwnedValue` path).
        let doc_filter = args.document.map(|target| (target, global_doc_index));
        let reports_before = sink.report_count();
        // JSON output never reads `CommentTree` (see
        // `output_value`'s JSON branch), so don't build one (#710) --
        // resolved per-source, not the invocation-wide default (#1493:
        // `Auto` must match this source's own format).
        let output_format = resolve_output_format(output_config.output_format, *format);
        let need_comments = output_format == OutputFormat::Yaml;
        let _json_out = JsonOutputModeGuard::enter(output_format == OutputFormat::Json);
        let text_config = writes_texts
            .then(|| {
                output_config.for_source(args, output_basis_format(args, input_files, *format))
            })
            .filter(|config| match config.output_format {
                OutputFormat::Json => true,
                OutputFormat::Yaml => !has_split_doc && !results_are_input_documents,
                _ => false,
            });
        let later = !glue_leading_marker_for(args.eval_all, *file_index);
        let mut texts = text_config
            .as_ref()
            .map(|config| ResultTexts::new(config, later, args.pretty_print));
        let evaluated = evaluate_yaml_direct_writing(
            bytes,
            expr,
            doc_filter,
            sink,
            DirectEvalOptions {
                need_comments,
                strip_style: args.pretty_print,
                sort_keys: output_config.sort_keys,
                mark_json_sourced: *format == InputFormat::Json,
                stop_at_error: true,
                after_bom: *after_bom,
                controls_no_head: !glue_leading_marker_for(args.eval_all, *file_index),
                print_to_bad_document: !args.eval_all,
            },
            texts.as_mut(),
        );
        let (doc_results, num_docs) = match evaluated {
            Ok(done) => done,
            Err(error) => {
                // #9173: the files before this one still print.
                let file = input_files.get(*file_index).map(String::as_str);
                defer_later_file_error(error, file, !all_results.is_empty())?;
                break 'collect;
            }
        };
        global_doc_index += num_docs;
        all_results.push(doc_results);
        all_texts.push(texts.map(ResultTexts::into_texts).unwrap_or_default());
        failed_files.push(sink.report_count() > reports_before);
        all_origins.push(
            dom_origins
                .as_ref()
                .map(|_| DomOriginsScope::take_documents())
                .unwrap_or_default(),
        );
        // halt/halt_error (#791) outranks evaluating any further
        // files — whatever was collected so far still prints below.
        if sink.halted().is_some() {
            break 'collect;
        }
        // #2810: real yq reads no further after an error the program raised; what the earlier
        // documents produced still prints.
        if sink.ends_run_since(0) {
            break 'collect;
        }
    }

    report_unreadable_file_after(sink);
    Ok(CollectedResults {
        all_results,
        all_texts,
        all_origins,
        failed_files,
    })
}

/// Prints the collected results with their separators, and the `--front-matter=process` body.
/// Returns whether one of them is a match, for `-e`.
fn print_results(
    input: DocumentsInput<'_>,
    input_sources: &[GatheredSource],
    collected: CollectedResults,
    into_first_file: &mut Option<IntoFirstFile>,
    writer: &mut LoudFlushWriter<OutSink>,
) -> Result<bool> {
    let DocumentsInput {
        args,
        input_files,
        output_config,
        has_split_doc,
        per_result_origin,
        results_are_input_documents,
        printed_origins,
        ..
    } = input;
    let CollectedResults {
        all_results,
        all_texts,
        mut all_origins,
        failed_files,
    } = collected;
    let mut any_truthy = false;
    // Count total documents from collected results (after filtering)
    let total_docs: usize = all_results.iter().map(std::vec::Vec::len).sum();
    let is_multi_doc = total_docs > 1;

    // Output all results with proper separators
    // For split_doc: add --- BETWEEN each result (not before first)
    // For regular multi-doc: add --- BETWEEN each YAML-resolved
    // document's results (not before the first -- `any_yaml_doc_output`
    // below, #1493 review: a pre-existing gap in this "standard"/slow
    // path specifically, only now reachable with `output_format ==
    // Yaml` for real, since any invocation that would have hit it
    // before either took the M2 fast path instead (which already
    // tracks this correctly, see `yaml_doc_streamed` in the fast-path
    // arm of `run_yq_inner`) or -- for `-o=auto` specifically, pre-#1493 -- never
    // satisfied the `Yaml` check here at all).
    // For --front-matter=process: the first file's untouched body (carried alongside its source)
    // follows the first results printed, whichever file they are from, as yq writes it (#9209).
    let mut split_doc_state = SplitDocState::new(has_split_doc);
    let mut any_yaml_doc_output = false;
    let mut pending_body = input_sources
        .first()
        .and_then(|(_, _, body, ..)| body.as_deref())
        .filter(|body| !body.is_empty());
    // The break a printed body lacks, owed to whatever is printed after it: yq glues the two.
    let mut owed_break: Option<&[u8]> = None;
    for (file_idx, (doc_results, texts)) in all_results.into_iter().zip(all_texts).enumerate() {
        // #2427: a file after the first printed result's separates every result, not only a
        // document's first.
        let every_result = results_are_input_documents && any_yaml_doc_output;
        // #8908: yq writes no body when the front matter's own filter failed (an `-o` encoder
        // that refuses it included).
        if file_idx == 0 && failed_files.first() == Some(&true) {
            pending_body = None;
        }
        let later = input_sources
            .get(file_idx)
            .is_some_and(|source| !glue_leading_marker_for(args.eval_all, source.4));
        NO_WRAPPED_EMPTY_LINE.with(|cell| cell.set(later));
        // Per-file `OutputConfig` (#978/#1398's `json_sourced_floats`,
        // #1493's `Auto` resolution) -- both need this specific
        // source's own `InputFormat`, not the invocation-wide default,
        // since `--input-format auto` can mix JSON and YAML sources in
        // one invocation.
        let source_format = input_sources
            .get(file_idx)
            .map_or(InputFormat::Yaml, |(_, format, ..)| *format);
        let file_output_config =
            output_config.for_source(args, output_basis_format(args, input_files, source_format));

        let file_origins = all_origins
            .get_mut(file_idx)
            .map(std::mem::take)
            .unwrap_or_default();
        let mut file_origins_iter = file_origins.iter();
        let mut texts = texts.into_iter().peekable();
        for (place, results) in doc_results.into_iter().enumerate() {
            // #6813: written as they were produced; carry the document's `-e` match verdict and
            // YAML separator state with its text.
            if let Some(doc) = texts.next_if(|doc| doc.place == place) {
                if file_output_config.output_format == OutputFormat::Yaml {
                    if !output_config.no_doc
                        && is_multi_doc
                        && any_yaml_doc_output
                        && !doc.own_marker
                    {
                        writeln!(writer, "---")?;
                    }
                    any_yaml_doc_output = true;
                }
                writer.write_all(&doc.bytes)?;
                any_truthy |= doc.truthy;
                continue;
            }
            let printed = !results.is_empty();
            if printed {
                if let Some(line_ending) = owed_break.take() {
                    writer.write_all(line_ending)?;
                }
            }
            // #2427: each result is separated by its own document and file, as yq's printer
            // separates it, where the route read them.
            let mut origins = file_origins_iter
                .next()
                .flatten()
                .filter(|origins| origins.len() == results.len())
                .filter(|_| {
                    per_result_origin
                        && file_output_config.output_format == OutputFormat::Yaml
                        && !output_config.no_doc
                });
            // Add document separator in YAML mode for multi-doc,
            // between YAML-resolved documents only, not before the
            // first one (`any_yaml_doc_output`, see this loop's own
            // comment above) -- resolved per-file, not the
            // invocation-wide default (#1493). Tracked per *this
            // document's own resolved format*, not "any document at
            // all": a mixed-format run's JSON documents never
            // participate in the YAML `---` convention either way
            // (the condition already requires `== Yaml`), so they
            // must not count toward "has the first YAML document
            // already appeared" -- doing so made the separator
            // decision file-*order*-dependent (#1497 review): a
            // YAML document immediately after a JSON one would
            // wrongly get a leading separator, while the same YAML
            // document appearing first would not.
            let wants_doc_separator = origins.is_none()
                && !has_split_doc
                && file_output_config.output_format == OutputFormat::Yaml
                && !output_config.no_doc
                && is_multi_doc
                && any_yaml_doc_output;
            // #1709 code review: deferred to `output_value` itself
            // under `-0`, same reason as the `--eval-all`/`--inplace`
            // arms -- an eager write here can't yet know whether
            // this document's own first result will survive
            // `output_value`'s NUL check.
            let defer_to_nul_check = wants_doc_separator && file_output_config.nul_output;
            let first_has_marker = results
                .first()
                .is_some_and(|(result, comments)| prints_own_marker(result, comments));
            if wants_doc_separator && !file_output_config.nul_output && !first_has_marker {
                writeln!(writer, "---")?;
            }
            if file_output_config.output_format == OutputFormat::Yaml && !defer_to_nul_check {
                any_yaml_doc_output = true;
            }
            // Only the first result of this document gets a chance at
            // the deferred separator -- `defer_to_nul_check` alone is
            // constant across every result in `results`, so without
            // this, `output_value`'s own successful flush of result 1
            // would flip `any_yaml_doc_output` true in time for result
            // 2's own (unwanted) separator check to fire on it too.
            let mut first_result_in_doc = true;
            for (result, comments) in results {
                let origin = origins.as_mut().and_then(Iterator::next);
                let mut origin_separates =
                    origin.is_some_and(|origin| printed_origins.separates(origin));
                let own_marker = prints_own_marker(&result, &comments);
                if origin_separates && !file_output_config.nul_output && !own_marker {
                    writeln!(writer, "---")?;
                }
                // `split_doc` (#1709 code review) takes priority over
                // the inter-document separator above when both apply --
                // matches every other call site's own has_split_doc-
                // first precedence.
                let split_separator =
                    split_doc_state.write_separator(writer, &file_output_config, own_marker)?;
                any_truthy |= !jq::yq_result_no_match(
                    &result,
                    comments.meta(),
                    args.output_format == OutputFormat::Yaml,
                );
                // #2427: every result of a file after the first printed result's.
                let next_in_document = wants_doc_separator && every_result && !first_result_in_doc;
                if next_in_document
                    && !defer_to_nul_check
                    && split_separator.is_none()
                    && !own_marker
                {
                    writeln!(writer, "---")?;
                }
                let separator = if origin.is_some() {
                    (origin_separates && file_output_config.nul_output).then_some(
                        DocSeparatorArgs {
                            doc_streamed: &mut origin_separates,
                            no_doc: output_config.no_doc,
                            own_marker,
                        },
                    )
                } else {
                    split_separator.or_else(|| {
                        (defer_to_nul_check && (first_result_in_doc || next_in_document)).then_some(
                            DocSeparatorArgs {
                                doc_streamed: &mut any_yaml_doc_output,
                                no_doc: output_config.no_doc,
                                own_marker,
                            },
                        )
                    })
                };
                output_value(writer, &result, &comments, &file_output_config, separator)?;
                if let Some(origin) = origin {
                    printed_origins.printed(origin);
                    any_yaml_doc_output = true;
                }
                first_result_in_doc = false;
            }
            if let Some(body) = pending_body.filter(|_| printed) {
                pending_body = None;
                // The body starts with the closing line, written as the input had it (#6910).
                writer.write_all(body)?;
                if let Some(plan) = into_first_file.as_mut() {
                    plan.body_written = true;
                }
                if !matches!(body.last(), Some(b'\n' | b'\r')) {
                    owed_break = Some(front_matter::body_line_ending(body));
                }
            }
        }
    }
    Ok(any_truthy)
}
