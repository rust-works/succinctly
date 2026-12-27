//! `--raw-input` and `--slurp`: the arms whose input is each line or the whole text as a string,
//! or one array of every document.

use super::*;

/// What both arms read.
#[derive(Clone, Copy)]
pub(super) struct SlurpInput<'a> {
    pub(super) args: &'a YqCommand,
    /// The program as it is evaluated, an `-o` encoder included.
    pub(super) expr: &'a Expr,
    pub(super) input_files: &'a [String],
    pub(super) output_config: &'a OutputConfig,
    pub(super) has_split_doc: bool,
}

/// How [`run`] streams the documents, where it does.
#[derive(Clone, Copy)]
pub(super) struct SlurpStream {
    pub(super) can_slurp_fast_path: bool,
    pub(super) yaml_indent: IndentSpec,
    pub(super) json_indent_spaces: usize,
    pub(super) indent_unit: char,
    pub(super) sort_keys: bool,
}

/// Runs the `--raw-input` arm, and answers whether it printed a match.
pub(super) fn run_raw(
    input: SlurpInput<'_>,
    writer: &mut LoudFlushWriter<OutSink>,
    sink: &mut ErrorSink,
) -> Result<bool> {
    let SlurpInput {
        args,
        expr,
        input_files,
        output_config,
        has_split_doc,
    } = input;
    let mut any_truthy = false;
    // Handle --raw-input: read each line as a string instead of
    // parsing as YAML. There is no source to resolve `Auto` against
    // (#1493) -- a raw line is never parsed/detected as YAML or JSON.
    let output_config = output_config.for_source(args, InputFormat::Yaml);
    let input_content = if input_files.is_empty() {
        read_stdin_string()?
    } else {
        let mut content = String::new();
        for (file_index, file_path) in input_files.iter().enumerate() {
            let file_content = if is_stdin_file_argument(Path::new(file_path)) {
                String::from_utf8(read_stdin_file_argument(file_index)?)
                    .context("failed to read from stdin")?
            } else {
                std::fs::read_to_string(file_path)
                    .with_context(|| format!("failed to read file: {file_path}"))?
            };
            content.push_str(&file_content);
        }
        content
    };

    let mut split_doc_state = SplitDocState::new(has_split_doc);
    if args.slurp {
        // yq -R -s (jq semantics): the entire input (all files
        // concatenated) becomes a single string; no line splitting and
        // no array wrap.
        let slurped = OwnedValue::String(input_content.into());
        let results = evaluate_input(&slurped, expr, sink)?;
        for result in results {
            let split_separator = split_doc_state.write_separator(writer, &output_config, false)?;
            any_truthy |= !jq::yq_owned_no_match(&result);
            let tree = tree_with_tostring_styles(&result, args.pretty_print);
            output_value(writer, &result, &tree, &output_config, split_separator)?;
        }
    } else {
        // Without --slurp, process each line independently
        for line in input_content.lines() {
            let input = OwnedValue::String(line.to_string().into());
            let results = evaluate_input(&input, expr, sink)?;
            for result in results {
                let split_separator =
                    split_doc_state.write_separator(writer, &output_config, false)?;
                any_truthy |= !jq::yq_owned_no_match(&result);
                let tree = tree_with_tostring_styles(&result, args.pretty_print);
                output_value(writer, &result, &tree, &output_config, split_separator)?;
            }
            // halt/halt_error (#791) outranks evaluating any further lines.
            if sink.halted().is_some() {
                break;
            }
        }
    }
    Ok(any_truthy)
}

/// Runs the `--slurp` arm.
pub(super) fn run(
    input: SlurpInput<'_>,
    stream: SlurpStream,
    writer: &mut LoudFlushWriter<OutSink>,
    sink: &mut ErrorSink,
) -> Result<ArmEnd> {
    let SlurpInput {
        args,
        expr,
        input_files,
        output_config,
        has_split_doc,
    } = input;
    let SlurpStream {
        can_slurp_fast_path,
        yaml_indent,
        json_indent_spaces,
        indent_unit,
        sort_keys,
    } = stream;
    let mut any_truthy = false;
    // Handle --slurp: collect all documents from all inputs into an array

    // Collect input sources. `--front-matter` (extract only here; process
    // mode is rejected by `refuse_conflicting_flags` since a slurped array can't reattach a body
    // per input file) is applied before validation, since the raw
    // file bytes (e.g. Markdown) aren't valid standalone YAML.
    let (mut input_sources, validate_exit_code) = gather_input_sources(
        input_files,
        args.input_format,
        args.front_matter,
        args.validate,
        args.output_format,
        args.eval_all,
        false,
    )?;
    if let Some(code) = validate_exit_code {
        // #1564: --slurp combines every source into one array (see
        // below), so a partial set can't stand in for "the slurped
        // array of every file" -- bail before evaluating anything,
        // unlike the per-file-independent paths this issue fixes.
        return Ok(ArmEnd {
            any_truthy: false,
            exit: ArmExit::ReturnNow(code),
        });
    }
    strip_null_containers_from_sources(expr, &mut input_sources, false);

    let bad_int_slurp =
        args.front_matter.is_none() && ea_presentation::any_bad_int_bytes(&input_sources);
    if can_slurp_fast_path && !(output_config.output_format == OutputFormat::Json && bad_int_slurp)
    {
        // M2 streaming fast path (#478): stream each source's document
        // cursor(s) directly into one combined YAML sequence, skipping
        // the OwnedValue DOM. `evaluate_input`'s JSON round-trip below
        // would otherwise re-collapse duplicate mapping keys even if the
        // initial conversion into it didn't (the array-builder step
        // has its own `IndexMap`-backed collapse).
        //
        // Two-phase: parse every source into an owned `(bytes, YamlIndex)`
        // pair first, so all sources stay alive together — `YamlCursor`
        // borrows both `text` and `index` with the same lifetime, so
        // cursors from different sources can't be collected into one
        // `Vec` unless their backing bytes/index all outlive that `Vec`.
        let mut parsed_sources: Vec<(Vec<u8>, YamlIndex<Vec<u64>>)> =
            Vec::with_capacity(input_sources.len());
        for (bytes, _format, _, after_bom, file_index) in input_sources {
            enter_gathered_front_matter(file_index);
            // #2276: no `mark_json_sourced()` call here anymore --
            // `can_slurp_fast_path` now requires `!any_input_is_json`
            // (see its comment in `run_yq_inner`), so every source reaching this
            // branch is genuine YAML; `_format` is unused here for that
            // reason (still threaded through so the loop's tuple shape
            // matches `input_sources`'s own type unchanged).
            // No `suppress_header_doc_markers` here (#2795): a slurped
            // array streams its documents as elements, never as
            // documents, so no header is ever printed on this path.
            let mut index = build_yq_source(&bytes, after_bom)
                .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
            index.render_merges_through_aliases_only(); // #4987, see the driver's stdin site
            note_synthesized_empty(&mut index); // #5008
            parsed_sources.push((bytes, index));
        }

        let mut cursors = Vec::new();
        let mut global_doc_index: usize = 0;
        for (bytes, index) in &parsed_sources {
            let mut docs = source_documents(index, bytes);
            while let Some((cursor, rest)) = docs.uncons_cursor() {
                let should_process = args
                    .document
                    .is_none_or(|target| global_doc_index == target);
                if should_process {
                    cursors.push(cursor);
                }
                global_doc_index += 1;
                docs = rest;
            }
        }

        if args.exit_status {
            // `--slurp '.'` always yields exactly one (array) result, and
            // a non-empty array is truthy regardless of its elements —
            // matching jq/yq `-e` semantics for arrays.
            any_truthy = true;
        }
        // Colorize-as-it-streams (#748, extended to `--slurp` by #809, to
        // `-o=json` by #1577, streamed by #808): `stream_yaml_sequence`/
        // `stream_json_sequence` are both generic over `core::fmt::Write`,
        // so each slots into `stream_maybe_colored` unmodified.
        let streamed_ok = if output_config.output_format == OutputFormat::Json {
            stream_or_report(
                writer,
                output_config.use_color,
                terminator_from_config(output_config),
                sink,
                ColorSyntax::Json,
                |sink| {
                    json_ascii!(output_config.ascii_output, sink, |out| {
                        stream_json_sequence(
                            cursors.iter().copied(),
                            out,
                            0,
                            json_indent_spaces,
                            indent_unit,
                            sort_keys,
                        )
                    })
                },
            )?
        } else {
            // No result ended here -- `write_terminator` below
            // writes directly, after the colored text (#1708).
            stream_or_report(
                writer,
                output_config.use_color,
                terminator_from_config(output_config),
                sink,
                ColorSyntax::Yaml,
                |out| {
                    stream_yaml_sequence(
                        cursors.iter().copied(),
                        out,
                        0,
                        yaml_indent.width,
                        indent_unit,
                        sort_keys,
                    )
                },
            )?
        };
        // #1701: this fast path streams straight to `&mut writer`
        // (like `stream_cursor!`'s own identity branch), so it needs
        // the same `Terminator`-based write instead of a hardcoded
        // `writeln!` -- confirmed live that `--slurp -0`
        // still emitted a bare newline here before this
        // fix, unlike the `stream_cursor!`-based fast paths this same
        // issue's title names. Skipped when the stream was cut short by a
        // decode failure (#1615) -- the diagnostic is already on stderr
        // and there is no complete result for a terminator to close.
        if streamed_ok {
            write_terminator(writer, output_config)?;
        }
    } else {
        // #1493: resolve `Auto` against the uniform format of every
        // source, if they all agree (confirmed live: an all-JSON slurp
        // renders JSON, an all-YAML slurp renders YAML). A genuinely
        // mixed-format slurp falls back to Yaml, the same "nothing
        // single to match" treatment as `--raw-input` in `run_raw` -- real
        // yq's own mixed-format `-o=auto --slurp` renders each element
        // in its own source format, a much deeper per-element behavior
        // this fix doesn't attempt to replicate (pinned as a known gap
        // in the test suite).
        let mut source_formats = input_sources
            .iter()
            .map(|(_, format, ..)| output_basis_format(args, input_files, *format));
        let uniform_format = match source_formats.next() {
            Some(first) if source_formats.all(|f| f == first) => first,
            _ => InputFormat::Yaml,
        };
        let output_config = output_config.for_source(args, uniform_format);
        if bad_int_slurp {
            let kept = ea_presentation::presented_sources(false, true, &input_sources);
            let (docs, idxs, aliases) =
                eval_all_documents_keeping(&input_sources, args.document, &kept, true)?;
            if let Some(mut pres) =
                ea_presentation::enter(&input_sources, idxs, &docs, false).filter(|p| p.direct_yaml)
            {
                let slurp = Expr::pipe(vec![Expr::Array(Box::new(Expr::Identity)), expr.clone()]);
                let (qr, _) = eval_documents_together_noting_origins(
                    &slurp,
                    &docs,
                    false,
                    Some(&mut pres),
                    &input_sources,
                    aliases,
                );
                let results = query_result_to_owned_values(qr, sink);
                let render = EvalAllRender {
                    origins: None,
                    merged_tree: None,
                    rename_trees: None,
                    presented: Some((&pres, &input_sources)),
                    output_config: &output_config,
                    has_split_doc,
                    several_documents: false,
                    strip_style: args.pretty_print,
                };
                let any_truthy = render_eval_all_results(writer, &results, &render)?.any_truthy;
                return Ok(ArmEnd {
                    any_truthy,
                    exit: ArmExit::Finish,
                });
            }
        }

        let mut all_docs: Vec<OwnedValue> = Vec::new();

        // Parse all inputs and collect documents
        let mut global_doc_index: usize = 0;
        for (bytes, format, _, after_bom, file_index) in &input_sources {
            enter_gathered_front_matter(*file_index);
            // #2276: `parse_input_m2_parity`, not plain `parse_input` --
            // this is `--slurp`'s own DOM fallback, reached exactly
            // when its M2 fast path declines JSON-sourced input.
            let inputs = parse_input_m2_parity(bytes, *format, *after_bom)?;
            for input in inputs {
                // Apply --doc filter if specified
                if let Some(target_doc) = args.document {
                    if global_doc_index == target_doc {
                        all_docs.push(input);
                    }
                } else {
                    all_docs.push(input);
                }
                global_doc_index += 1;
            }
        }

        // Create slurped array and evaluate
        let slurped = OwnedValue::array_from(all_docs);
        let results = evaluate_input(&slurped, expr, sink)?;
        let mut split_doc_state = SplitDocState::new(has_split_doc);
        for result in results {
            let split_separator = split_doc_state.write_separator(writer, &output_config, false)?;
            any_truthy |= !jq::yq_owned_no_match(&result);
            let tree = tree_with_tostring_styles(&result, args.pretty_print);
            output_value(writer, &result, &tree, &output_config, split_separator)?;
        }
    }
    Ok(ArmEnd {
        any_truthy,
        exit: ArmExit::Finish,
    })
}
