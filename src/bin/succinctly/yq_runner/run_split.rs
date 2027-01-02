//! `--split-exp`: every document evaluated on its own, and each result written to its own file.

use super::*;

/// What the `--split-exp` arm reads.
#[derive(Clone, Copy)]
pub(super) struct SplitInput<'a> {
    pub(super) args: &'a YqCommand,
    /// The program as it is evaluated.
    pub(super) expr: &'a Expr,
    pub(super) input_files: &'a [String],
    /// The `--split-exp` expression.
    pub(super) split_expr: &'a Expr,
    pub(super) split_encoder: Option<&'a YqOutputEncoder>,
    pub(super) split_exp_format: OutputFormat,
    /// The encoder writes comments or reads a scalar's spelling.
    pub(super) split_for_enc: bool,
    pub(super) output_config: &'a OutputConfig,
    pub(super) has_split_doc: bool,
    pub(super) results_have_no_document: bool,
    pub(super) built_unless_aliased: bool,
    pub(super) input_document_results: bool,
}

/// Runs the `--split-exp` arm. `pregathered` is what an `--eval-all` run taken by this route has
/// read.
pub(super) fn run(
    input: SplitInput<'_>,
    pregathered: Option<(Vec<GatheredSource>, Option<i32>)>,
    sink: &mut ErrorSink,
) -> Result<ArmEnd> {
    let SplitInput {
        args,
        expr,
        input_files,
        split_expr,
        split_encoder,
        split_exp_format,
        split_for_enc,
        output_config,
        has_split_doc,
        results_have_no_document,
        built_unless_aliased,
        input_document_results,
    } = input;
    let mut any_truthy = false;
    // Handle --split-exp: write each result to its own file (named by
    // evaluating `split_expr` against it, with `$index` bound to its
    // zero-based output index) instead of stdout. `--front-matter` is
    // rejected in combination by `refuse_conflicting_flags`, so no extraction step is needed
    // here; the input-gathering below otherwise mirrors the standard
    // path (`run_documents::run`).
    let mut output_index: i64 = 0;
    let mut written_split_files = SplitFiles::new(split_exp_format, split_encoder.cloned());

    // `--front-matter` is rejected in combination, so every
    // gathered body is `None` here.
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
    // #1564: unlike --eval-all/--slurp, each file's split output is
    // already written independently of the others (the loop below)
    // -- process whatever passed and report the failure once done,
    // instead of losing every earlier file's already-valid output.
    // `validate_exit_code` is that failure, returned below.

    let place_names = split_places::PlaceNames::of(expr, split_expr);
    let mut global_doc_index: usize = 0;
    // #10205: yq evaluates each document on its own here, so `split_doc` counts from 0 in each and
    // the files of one document replace another's. It numbers the results only of a run over one file
    // that holds one document, where the number can only tell apart results that shared a name.
    let one_file_split_doc =
        args.document.is_none() && input_sources.len() == 1 && ends_in_split_doc(expr);
    'files: for (bytes, format, _, after_bom, file_index) in &input_sources {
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
        // Record every result's `(document, file, detached)` origin on the per-file
        // `--split-exp` route (#9399, #9474), preserving real document indices even when
        // earlier documents yield no results. Not under `--doc`, whose document prints as
        // if it were the only one.
        let dom_origins = if args.document.is_none() && !has_split_doc && !results_have_no_document
        {
            Some(if input_document_results {
                DomOriginsScope::enter_local(*file_index)
            } else {
                DomOriginsScope::enter_all(*file_index).built_unless_aliased(built_unless_aliased)
            })
        } else {
            None
        };

        // Yaml/Auto and Json both go through the same cursor-native
        // evaluator now (#1398) -- JSON is a YAML subset, and
        // routing it through `YamlIndex`/`mark_json_sourced` here
        // (rather than `parse_input`'s eager `OwnedValue`
        // materialization) is what keeps duplicate-key handling
        // consistent regardless of which format the same logical
        // document arrived as. `--slurp`/`--eval-all`/`--inplace`'s
        // DOM fallback still use the old `parse_input`/
        // `evaluate_input` pair for both formats -- a separate,
        // already-tracked issue (#1343), not touched here.
        let doc_filter = args.document.map(|target| (target, global_doc_index));
        // Per-file `OutputConfig` (#978/#1398's `json_sourced_floats`,
        // #1493's `Auto` resolution) -- both need this specific
        // source's own `InputFormat`, not the invocation-wide
        // default, since `--input-format auto` can mix JSON and
        // YAML sources in one run.
        let file_output_config =
            output_config.for_source(args, output_basis_format(args, input_files, *format));
        // Split-exp output files carry real comments when written
        // as YAML, same as the main output path (#710) -- resolved
        // per-file now, not the invocation-wide default (#1493).
        let need_comments = file_output_config.output_format == OutputFormat::Yaml
            || split_for_enc
            || split_reads_context(split_expr);
        let _json_out =
            JsonOutputModeGuard::enter(file_output_config.output_format == OutputFormat::Json);
        let evaluated = evaluate_yaml_direct_keeping(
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
            Some(split_for_enc),
            None,
        );
        drop(_json_out);
        let (doc_results, num_docs, index, streamed, len) = match evaluated {
            Ok(done) => done,
            Err(error) => {
                // #9173: the files before this one are written.
                let file = input_files.get(*file_index).map(String::as_str);
                defer_later_file_error(error, file, output_index > 0)?;
                break 'files;
            }
        };
        global_doc_index += num_docs;
        let split_doc_numbers = one_file_split_doc && num_docs <= 1;
        let doc_root = index.root(streamed.as_deref().unwrap_or(&bytes[..len]));
        let file_origins = dom_origins
            .as_ref()
            .map(|_| DomOriginsScope::take_documents())
            .unwrap_or_default();
        let mut file_origins = file_origins.iter();
        // A filter whose every result is freshly built has no document or file (#9399).
        // Not under `--doc`, whose document prints as if it were the only one.
        let known_origin =
            (args.document.is_none() && results_have_no_document).then_some(FRESH_RESULT);
        for (doc_node_id, results, node_ids) in doc_results {
            let pristine = doc_root.at_node_id(doc_node_id);
            let mut origins = file_origins
                .next()
                .flatten()
                .filter(|origins| origins.len() == results.len());
            // #10259: a result that is no node of the document is named by where it stands.
            let all_nodes = node_ids.len() == results.len() && node_ids.iter().all(Option::is_some);
            let mut names = place_names
                .as_ref()
                .filter(|_| !all_nodes)
                .and_then(|names| names.names(pristine?, results.len()))
                .map(Vec::into_iter);
            // A halt already present when this document's batch starts means every element
            // of `results` is a legitimate pre-halt prefix that still owes its file, so
            // only a *new* halt (from this batch's own split-filename evaluation) should
            // stop the loop early (#791).
            let halted_before_batch = sink.halted().is_some();
            for (at, (result, comments)) in results.iter().enumerate() {
                any_truthy |= !jq::yq_owned_no_match(result);
                let origin = known_origin.or_else(|| origins.as_mut().and_then(Iterator::next));
                let cursor = (node_ids.len() == results.len()
                    && !origin.is_some_and(|o| o.detached))
                .then(|| node_ids[at])
                .flatten()
                .and_then(|id| doc_root.at_node_id(id))
                .map(SplitCursor::Yaml);
                let name = names.as_mut().and_then(Iterator::next);
                write_split_result(
                    result,
                    comments,
                    split_expr,
                    SplitPosition {
                        output_index,
                        origin,
                        first_in_doc: at == 0 || has_split_doc,
                        split_document: split_doc_numbers.then_some((at, Some(*file_index))),
                        name: name.filter(|_| cursor.is_none()),
                        node: SplitNode(cursor, pristine),
                    },
                    &file_output_config,
                    &mut written_split_files,
                    sink,
                )?;
                output_index += 1;
                // #7036: the result is encoded while it is written, so an error the encoder
                // raises ends the run here as one the program raised does (#2810): yq opens
                // the file, fails on it and writes no later one.
                if written_split_files.run_ended {
                    break 'files;
                }
                // halt/halt_error (#791) outranks writing any
                // further split files or evaluating any
                // further documents/inputs/files.
                if !halted_before_batch && sink.halted().is_some() {
                    break 'files;
                }
            }
        }
        if sink.halted().is_some() {
            break 'files;
        }
        // #2810: yq stops writing at the first error, so a later file is not read.
        if sink.ends_run_since(0) {
            break 'files;
        }
    }
    report_unreadable_file_after(sink);
    Ok(ArmEnd {
        any_truthy,
        exit: validate_exit_code.map_or(ArmExit::Finish, ArmExit::FinishThen),
    })
}
