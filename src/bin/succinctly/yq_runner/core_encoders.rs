//! The programs [`evaluate_yaml_cursor_core`] does not evaluate whole: one that ends in an encoder,
//! or is one string interpolation, whose operand has a presentation the encoder must read.

use super::*;

/// What [`encoder_route`] reads besides the program and the document.
#[derive(Clone, Copy)]
pub(super) struct EncoderInputs {
    pub(super) need_comments: bool,
    pub(super) strip_style: bool,
    pub(super) sort_keys: bool,
    pub(super) keeps_scalar_tree: bool,
    /// The caller gave the document's snapshot ([`CoreRoute::pristine_override`]), so the query
    /// runs on a node inside it and no route is taken.
    pub(super) overridden: bool,
}

/// What [`encoder_route`] did with a program.
pub(super) enum EncoderRoute {
    /// The program was evaluated here, and these are its results.
    Done(Vec<ResultWithComments>),
    /// The core evaluates the program whole.
    Continue {
        /// A metadata write below a navigation is evaluated rather than refused (#2679).
        allow_nav_meta_fallthrough: bool,
    },
}

/// Evaluate the operand of a trailing encoder with its presentation, then encode each result.
///
/// This and [`evaluate_yaml_cursor_core`] call each other, once per encoder stage at the end of
/// the program.
pub(super) fn encoder_route<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    inputs: EncoderInputs,
) -> Result<EncoderRoute> {
    let EncoderInputs {
        need_comments,
        strip_style,
        sort_keys,
        keeps_scalar_tree,
        overridden,
    } = inputs;
    // #7156: `-o xml` writes the comments of the node it is given, and a write or a built value holds
    // them in its presentation tree and not on a cursor. So the filter runs without its encoder, with
    // comments, and each result is encoded with the tree it came with.
    // A plain read is not taken here: the encoder reads its comments off the cursor, which keeps a
    // detail the tree does not (the line break a blank line leaves under a head comment).
    if let Some((inner, encoder)) = split_comment_encoder(expr).filter(|(inner, encoder)| {
        !overridden
            && (is_alias_sensitive_assign(inner)
                || reshape_presentation::needed(inner)
                || reshape_presentation::navigation_construction(inner)
                // #8629: a `reverse`, `unique` or `unique_by` of the document's own sequence keeps
                // the header `-o=props` writes, as `sort` does. The other encoders that write
                // comments are not taken here: they read what they print off the cursor.
                || (matches!(encoder, YqOutputEncoder::Props { .. })
                    && matches!(split_reorder_read(inner), Some((None, _)))))
    }) {
        if matches!(encoder, YqOutputEncoder::Xml(_)) {
            forget_replaced_xml_comments(&inner);
        }
        let results = evaluate_yaml_cursor_core(
            cursor,
            &inner,
            sink,
            true,
            strip_style,
            sort_keys,
            CoreRoute {
                writes_toml: matches!(encoder, YqOutputEncoder::Toml(_)),
                ..CoreRoute::for_encoder(None)
            },
        )?;
        // #10034: a date the program did not write stays one. A write through an alias changes the
        // anchor's node as well, so a file that holds an alias keeps every date quoted.
        let written = (matches!(encoder, YqOutputEncoder::Toml(_))
            && !cursor.index().has_aliases())
        .then(|| written_paths(&inner))
        .flatten();
        let mut encoded = Vec::with_capacity(results.len());
        for (value, tree) in results {
            match jq::format_yq_encoder_from_tree(
                encoder,
                &value,
                &tree,
                Some(&cursor),
                written.as_deref(),
            ) {
                Ok(text) => encoded.push((OwnedValue::String(text.into()), CommentTree::empty())),
                // The results before the one the encoder refuses are printed (#6923).
                Err(e) => {
                    sink.report(DiagStyle::Yq, &e, &no_location());
                    break;
                }
            }
        }
        return Ok(EncoderRoute::Done(encoded));
    }
    // #6933: a reshape, flow-sequence reorder, write, or `explode(.)` piped into `to_yaml`,
    // `@yaml` or `tostring` evaluates its prefix with comments so style, comments and anchors
    // survive encoding.
    let mut allow_nav_meta_fallthrough = false;
    if let Some((inner, indent, trailing_newline)) =
        split_yaml_encoder(expr).filter(|_| !cursor.index().is_json_sourced() && !overridden)
    {
        let doc_expr = yaml_encoder_doc_expr(cursor, &inner);
        let shadowed_root = reshape_presentation::root_construction_leading(&inner)
            == Some(reshape_presentation::RootConstructionKind::ShadowedFirstKey);
        if doc_expr.is_some()
            || shadowed_root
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
                return Ok(EncoderRoute::Done(Vec::new()));
            }
            let all_containers = results
                .iter()
                .all(|(v, _)| matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_)));
            if all_containers || (shadowed_root && trailing_newline && !results.is_empty()) {
                let unwrap_scalar =
                    need_comments && !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
                let doc_scalar_head = !unwrap_scalar
                    && DocumentCursor::document_index(&cursor) != Some(0)
                    && !cursor.index().after_bom()
                    && !FRONT_MATTER_AFTER_BOM.load(std::sync::atomic::Ordering::Relaxed)
                    && !matches!(
                        cursor.value(),
                        YamlValue::Mapping(_) | YamlValue::Sequence(_)
                    )
                    && DocumentCursor::document_has_standalone_comments(&cursor);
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
                return Ok(EncoderRoute::Done(
                    results
                        .into_iter()
                        .map(|(v, mut tree)| {
                            let text = if matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_))
                            {
                                format_yaml_value_from_tree(&v, &tree, indent, trailing_newline)
                            } else {
                                if doc_scalar_head && tree.meta().head_comment().is_empty() {
                                    *tree.meta_mut() = tree.meta().with_head_foot(
                                        DocumentCursor::head_comment_raw(&cursor),
                                        Vec::new(),
                                    );
                                }
                                format_yaml_scalar_from_tree(&v, &tree, indent, unwrap_scalar)
                            };
                            let mut s = jq::SharableString::from(text);
                            if !trailing_newline {
                                jq::tostring_style::mark(&mut s);
                            }
                            (OwnedValue::String(s), scalar_tree())
                        })
                        .collect(),
                ));
            }
            // Non-container results from `NAV | explode(.)` or scalar metadata writes fall
            // through to value encoding without triggering `#2679` on the outer encoder pipe.
            allow_nav_meta_fallthrough = doc_expr.is_some();
        } else {
            allow_nav_meta_fallthrough = split_static_nav_explode(&inner).is_some();
        }
    } else if let Some(slot) = single_interpolation_slot(expr, cursor)
        .filter(|_| !cursor.index().is_json_sourced() && !overridden)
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
            return Ok(EncoderRoute::Done(vec![(
                OwnedValue::String("".into()),
                CommentTree::empty(),
            )]));
        }
        return Ok(EncoderRoute::Done(
            results
                .into_iter()
                .take(1)
                .map(|(v, _)| (v, CommentTree::empty()))
                .collect(),
        ));
    }
    Ok(EncoderRoute::Continue {
        allow_nav_meta_fallthrough,
    })
}

/// The paths `program` may change in its input (#10034), or `None` when they cannot be read off it: it
/// has to be writes and `del`s at static paths whose values only read. A `del` of an item moves the
/// ones after it, so it is the whole sequence.
fn written_paths(program: &Expr) -> Option<Vec<Vec<OwnedValue>>> {
    fn push_targets(target: &Expr, deletes: bool, out: &mut Vec<Vec<OwnedValue>>) -> bool {
        if let Expr::Comma(parts) = strip_parens(target) {
            return parts.iter().all(|part| push_targets(part, deletes, out));
        }
        let Some(steps) = static_nav_steps(target) else {
            return false;
        };
        let mut path = steps_to_owned_path(&steps);
        if deletes && matches!(path.last(), Some(OwnedValue::Int(_))) {
            path.pop();
        }
        out.push(path);
        true
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(program, &mut stages);
    let mut out = Vec::new();
    for stage in stages {
        let (target, deletes) = match strip_parens(stage) {
            Expr::Identity => continue,
            Expr::Assign { path, value }
            | Expr::CompoundAssign { path, value, .. }
            | Expr::Update {
                path,
                filter: value,
            } if only_reads(value) => (path, false),
            Expr::Builtin(Builtin::Del(path)) => (path, true),
            _ => return None,
        };
        if !push_targets(target, deletes, &mut out) {
            return None;
        }
    }
    Some(out)
}

/// Whether `value` is made of nothing but literals, reads and operators, none of which changes the
/// node it reads: yq evaluates a write on the right of another in the document itself.
fn only_reads(value: &Expr) -> bool {
    !jq::walk::any_subexpr(value, &mut |e| {
        !matches!(
            e,
            Expr::Literal(_)
                | Expr::Identity
                | Expr::Field(_)
                | Expr::Index { .. }
                | Expr::IndexExpr { .. }
                | Expr::Iterate
                | Expr::Optional(_)
                | Expr::Paren(_)
                | Expr::Pipe(_)
                | Expr::Comma(_)
                | Expr::Array(_)
                | Expr::Object(_)
                | Expr::Negate(_)
                | Expr::Arithmetic { .. }
                | Expr::Compare { .. }
                | Expr::Alternative(..)
                | Expr::StringInterpolation(_)
                | Expr::Var(_)
                | Expr::Builtin(Builtin::EnvVar(_) | Builtin::EnvObject(_) | Builtin::StrEnv(_))
        )
    })
}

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
pub(super) fn split_yaml_encoder(expr: &Expr) -> Option<(Expr, usize, bool)> {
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

/// `NAV | explode(PATH)`, and a static navigation after it, with the `explode` made on the document
/// (`explode(NAV | PATH) | NAV`), where an alias below `NAV` finds its anchor (#10142).
///
/// `None` unless `NAV` leads to one node of the document and each of the three is a static path
/// (`PATH` may be `.`). One with a `<<` step is left alone: the document `explode` leaves no longer
/// has that key to navigate to. So is a document whose merges [`merges_are_plain`] refuses.
pub(super) fn explode_before_navigation<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) -> Option<Expr> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let (at, target, value) =
        stages
            .iter()
            .enumerate()
            .find_map(|(at, stage)| match strip_parens(stage) {
                Expr::MetaAssign {
                    slot: MetaSlot::Explode,
                    target,
                    value,
                    ..
                } => Some((at, target, value)),
                _ => None,
            })?;
    // The parser writes the target as `PATH | ..`, and as `..` alone for `.`.
    let mut selected = Vec::new();
    flatten_plain_pipe(target, &mut selected);
    let (descent, path) = selected.split_last()?;
    let (nav, tail) = (&stages[..at], &stages[at + 1..]);
    let through_merge_key = jq::walk::any_subexpr(
        expr,
        &mut |e| matches!(e, Expr::Field(name) if name == "<<"),
    );
    if nav.is_empty()
        || through_merge_key
        || ![nav, path, tail].into_iter().all(all_static_nav)
        || !aliases_expand_within_bounds(&cursor)
        || !merges_are_plain(cursor)
        || !matches!(
            eval_with_cursor_using::<YqSemantics, _>(&pipe_of(nav), cursor),
            GenericResult::OneCursor(_)
        )
    {
        return None;
    }
    let target = Expr::pipe(vec![pipe_of(&[nav, path].concat()), (*descent).clone()]);
    let explode = Expr::MetaAssign {
        slot: MetaSlot::Explode,
        target: Box::new(Expr::Paren(Box::new(target))),
        value: value.clone(),
        is_update: false,
    };
    let after = nav.iter().chain(tail).map(|stage| (*stage).clone());
    Some(Expr::Pipe(std::iter::once(explode).chain(after).collect()))
}

/// Whether each mapping of the document merges one source at most, which merges nothing itself
/// (#10142).
///
/// Only then is a merged member one value: yq's navigation finds the last source of `<<: [*a, *b]`
/// that has the key and its rendering the first, and its `explode` leaves a `<<` inside a source
/// unexpanded, where the document written here has the rendered value alone.
fn merges_are_plain<W: AsRef<[u64]> + Clone>(cursor: YamlCursor<'_, W>) -> bool {
    if tags_a_merge_key(cursor.text()) {
        return false;
    }
    let (_, mappings) = succinctly::yaml::collect_merge_info(cursor);
    mappings.iter().all(|mapping| {
        let mut sources = mapping.slots.iter().flat_map(|slot| match slot {
            jq::MergedSlot::Merge(sources) => sources.as_slice(),
            jq::MergedSlot::Own(_) => &[],
        });
        let merges_itself =
            |source: &jq::MergedSource| source.keys.iter().any(|key| key.as_str() == "<<");
        mapping.list_alias.is_none()
            && !sources.next().is_some_and(merges_itself)
            && sources.next().is_none()
    })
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
        if let Some((nav, explode)) = split_static_nav_explode(inner) {
            return matches!(
                eval_with_cursor_using::<YqSemantics, _>(&nav, cursor),
                GenericResult::OneCursor(_)
            )
            .then(|| Expr::Pipe(vec![explode.clone(), nav].into()));
        }
        let (nav, _, _) = split_leading_static_nav(inner)?;
        if !reaches_containers(&nav, cursor) {
            return None;
        }
        return writes_moved_before_navigation(inner, true, &|n| reaches_containers(n, cursor))
            .filter(|moved| split_trailing_static_nav(moved).is_some());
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
