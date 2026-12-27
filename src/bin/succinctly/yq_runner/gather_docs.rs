//! Loading whole documents with their presentation: `--eval-all`, `load`, `env` and front matter.

use super::*;

/// Every document of every source, each with its `(file, document)` origin and
/// whether it came from JSON: the list `--eval-all` evaluates over (#2427).
///
/// Goes through [`parse_input`], so the nesting-depth, colliding-key and
/// stray-comma refusals of the owned-value bridge fire here (#2282). `document`
/// is `--doc`'s global document index.
pub(super) fn eval_all_documents(
    input_sources: &[GatheredSource],
    document: Option<usize>,
) -> Result<Vec<(OwnedValue, usize, usize, bool)>> {
    eval_all_documents_keeping(input_sources, document, &[], false).map(|(all_docs, ..)| all_docs)
}

/// [`eval_all_documents`], also handing back the YAML index each source in `keep` was read
/// through (ADR-0030 P2, #5429: the presentation a result's handles name is read from it), and
/// per-document [`alias_identity::AliasTable`]s when `collect_aliases` is true (#9458).
pub(super) fn eval_all_documents_keeping(
    input_sources: &[GatheredSource],
    document: Option<usize>,
    keep: &[bool],
    collect_aliases: bool,
) -> Result<(EaDocuments, KeptIndexes, EaAliasTables)> {
    let mut all_docs: Vec<(OwnedValue, usize, usize, bool)> = Vec::new();
    let mut indexes = Vec::with_capacity(keep.len());
    let mut alias_tables: EaAliasTables = Vec::new();
    let mut global_doc_index: usize = 0;
    for (at, (bytes, format, _, after_bom, file_idx)) in input_sources.iter().enumerate() {
        // #2282: `to_owned_canonicalizing_numbers_at_depth` (reached via
        // plain `parse_input` for JSON-sourced input) now reports its
        // own nesting-depth violations as a catchable error rather than
        // panicking -- see that function's own doc comment for why.
        // #8804: yq never runs `--header-preprocess` on later `--eval-all` files, so check
        // disallowed control bytes from byte 0 even when document formatting kept the header route.
        let controls_no_head = !glue_leading_marker_for(true, *file_idx);
        let keep_this = keep.get(at).copied().unwrap_or(false);
        let scan_aliases = collect_aliases
            && *format == InputFormat::Yaml
            && (bytes.contains(&b'*') || bytes.contains(&b'<') || tags_a_merge_key(bytes));
        let (inputs, mut tables, kept_idx) =
            if (keep_this || scan_aliases) && *format == InputFormat::Yaml {
                let (inputs, mut idx, tables) =
                    parse_yaml_keeping_index(bytes, *after_bom, controls_no_head, scan_aliases)?;
                if *file_idx > 0 {
                    idx.mark_read_without_header();
                }
                (inputs, tables, keep_this.then_some(idx))
            } else {
                (
                    parse_input_with_controls(bytes, *format, *after_bom, controls_no_head)?,
                    Vec::new(),
                    None,
                )
            };
        if at < keep.len() {
            indexes.push(kept_idx);
        }
        for (doc_idx, input) in inputs.into_iter().enumerate() {
            let table = tables.get_mut(doc_idx).and_then(Option::take);
            let should_include = document.is_none_or(|target| target == global_doc_index);
            if should_include {
                all_docs.push((input, *file_idx, doc_idx, *format == InputFormat::Json));
                if collect_aliases {
                    alias_tables.push(table);
                }
            }
            global_doc_index += 1;
        }
    }
    if alias_tables.iter().all(Option::is_none) {
        alias_tables.clear();
    }
    Ok((all_docs, indexes, alias_tables))
}

/// The document list `--eval-all` evaluates over ([`eval_all_documents`]).
pub(super) type EaDocuments = Vec<(OwnedValue, usize, usize, bool)>;

/// The index each source was read through, where `eval_all_documents_keeping` was asked to keep it.
pub(super) type KeptIndexes = Vec<Option<YamlIndex<Vec<u64>>>>;

/// Per-document alias tables collected for `--eval-all` (#9458).
pub(super) type EaAliasTables = Vec<Option<alias_identity::AliasTable>>;

/// Alias groups and live [`alias_identity::AliasTable`] for a loaded document replayed by
/// `reshape_presentation::trace` (#8281).
pub(super) struct LoadedAliasInfo {
    pub(super) groups: Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)>,
    pub(super) table: alias_identity::AliasTable,
}

/// The document `load("name")` reads, with its presentation (#5439): the file as a later file of an
/// `--eval-all` run is read, its header comments heading its first node. `None` for what is not replayed:
/// a name that is not a YAML file, a header a blank line detaches, a comment on the `---` line, or a file
/// that does not read. An anchor or an alias in the file is kept: the result's own soundness pass
/// (`enforce_anchor_soundness`) drops a `*name` its document cannot resolve.
pub(super) fn load_document_pair(name: &str) -> Option<ResultWithComments> {
    load_document_pair_with_aliases(name, false).map(|(pair, _)| pair)
}

/// [`load_document_pair`], optionally also collecting the loaded file's alias groups and live
/// [`alias_identity::AliasTable`] when `with_aliases` is `true` (#8281).
pub(super) fn load_document_pair_with_aliases(
    name: &str,
    with_aliases: bool,
) -> Option<(ResultWithComments, Option<LoadedAliasInfo>)> {
    let bytes = std::fs::read(name).ok()?;
    // Past a UTF-8 byte-order mark, as `load` itself reads the file, and a file with nothing in it
    // as one holding a line break (#9235).
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let bytes: &[u8] = if bytes.is_empty() { b"\n" } else { bytes };
    document_pair_with_aliases(bytes, with_aliases)
}

/// The value `env(NAME)` decodes, with its presentation (#8009): yq reads the variable's text through
/// the decoder `load` reads a file with, so a flow mapping stays flow and a comment stays where it was
/// written. `None` where [`load_document_pair`] has none, for a variable that is unset, empty or not
/// UTF-8 (the evaluator's own answer stands), for text that starts with a `---` marker, which yq
/// prints before the node where it is the whole result, for text with an anchor or an alias (`&`,
/// `*`), whose replayed alias a later write could leave pointing at a value the write replaced, and
/// for a comment beside a block node: the tree gives a comment above a block collection to its first
/// entry, where yq does not keep it once the node is written or read into.
pub(super) fn env_document_pair(name: &str) -> Option<ResultWithComments> {
    let text = std::env::var(name).ok()?;
    from_yaml_document_pair(&text)
}

/// The value `from_yaml` (or `env`) decodes, with its presentation (#8009, #9297).
pub(super) fn from_yaml_document_pair(text: &str) -> Option<ResultWithComments> {
    let first = text
        .lines()
        .map(str::trim_start)
        .find(|line| !line.is_empty() && !line.starts_with('#'));
    let marker = first.is_some_and(|line| line.starts_with("---"));
    let flow = first.is_some_and(|line| line.starts_with(['{', '[']));
    if marker || text.contains(['&', '*']) || (text.contains('#') && !flow) {
        return None;
    }
    document_pair(text.as_bytes())
}

/// The first document of the YAML `bytes` with its presentation, as [`load_document_pair`] describes.
fn document_pair(bytes: &[u8]) -> Option<ResultWithComments> {
    document_pair_with_aliases(bytes, false).map(|(pair, _)| pair)
}

fn document_pair_with_aliases(
    bytes: &[u8],
    with_aliases: bool,
) -> Option<(ResultWithComments, Option<LoadedAliasInfo>)> {
    // A comment on the `---` line is the first node's head comment to yq, which the tree below does
    // not carry, so that file keeps the route that prints no comments.
    let marker_comment = bytes
        .split(|b| *b == b'\n')
        .find(|line| !line.iter().all(u8::is_ascii_whitespace))
        .is_some_and(|line| line.starts_with(b"---") && line.contains(&b'#'));
    if header_is_detached(bytes) || marker_comment {
        return None;
    }
    let mut index = build_yq_source(bytes, true).ok()?;
    let cut_text = if index.has_explicit_null_tag() {
        cut_null_containers(&index, bytes, (true, false), false).map(|(nulled, text)| {
            index = nulled;
            text
        })
    } else {
        None
    };
    let bytes = cut_text.as_deref().unwrap_or(bytes);
    index.render_merges_through_aliases_only();
    note_synthesized_empty(&mut index);
    let root = index.root(bytes);
    let YamlValue::Sequence(docs) = root.value() else {
        return None;
    };
    let (cursor, _) = docs.uncons_cursor()?;
    let pair = to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)).ok()?;
    let alias_info = if with_aliases && index.has_aliases() {
        let groups = collect_alias_groups(cursor);
        let (merged, merged_mappings) = succinctly::yaml::collect_merge_info(cursor);
        if groups.is_empty() && merged.is_empty() && merged_mappings.is_empty() {
            None
        } else {
            let table = alias_identity::AliasTable::from_groups(groups.clone())
                .with_merged(merged)
                .with_merged_mappings(merged_mappings)
                .with_pristine(pair.0.clone());
            Some(LoadedAliasInfo { groups, table })
        }
    } else {
        None
    };
    Some((pair, alias_info))
}

/// Whether the comments at the start of `bytes` are separated from the first node by a blank line,
/// which makes them the document's head comment and not that node's.
fn header_is_detached(bytes: &[u8]) -> bool {
    let mut seen_comment = false;
    for line in bytes.split(|b| *b == b'\n') {
        let trimmed = line
            .iter()
            .position(|b| !matches!(b, b' ' | b'\t' | b'\r'))
            .map(|start| &line[start..]);
        match trimmed {
            None if seen_comment => return true,
            None => {}
            Some([b'#', ..]) => seen_comment = true,
            Some(_) => return false,
        }
    }
    false
}

/// Every document of the YAML sources of an `--eval-all` run with its presentation, in the order
/// [`eval_all_documents`] lists them (#4380), or `None` when a source is not YAML or does not read.
pub(super) fn eval_all_documents_with_trees(
    input_sources: &[GatheredSource],
) -> Option<Vec<reshape_presentation::EaDocument>> {
    let mut out = Vec::new();
    for (bytes, format, _, after_bom, file) in input_sources {
        if *format != InputFormat::Yaml {
            return None;
        }
        let later_file = !glue_leading_marker_for(true, *file);
        // An anchor or an alias is not followed through a merge here (a byte scan: an `&` or `*` in a
        // string or a comment also keeps the old output).
        if bytes.contains(&b'&') || bytes.contains(&b'*') {
            return None;
        }
        // yq sets the comments above the first node aside as a header for the first file only: in a later
        // one they are that node's head comment, as after a byte-order mark. A later file's header that
        // a blank line detaches is its document's head comment, which is not modelled.
        if later_file && header_is_detached(bytes) {
            return None;
        }
        let mut index = build_yq_source(bytes, *after_bom || later_file).ok()?;
        index.render_merges_through_aliases_only();
        note_synthesized_empty(&mut index);
        let root = index.root(bytes);
        let YamlValue::Sequence(mut docs) = root.value() else {
            return None;
        };
        // One document to a source: a later document's header is not modelled.
        let mut first_in_source = true;
        while let Some((cursor, rest)) = docs.uncons_cursor() {
            if !first_in_source {
                return None;
            }
            first_in_source = false;
            let mut pair =
                to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)).ok()?;
            if later_file {
                pair.1 = reshape_presentation::header_to_first_key(&pair.0, pair.1)?;
            }
            out.push(reshape_presentation::EaDocument { file: *file, pair });
            docs = rest;
        }
    }
    Some(out)
}

/// Applies `--front-matter`, if set, to raw input bytes before format
/// resolution and validation: the raw bytes (e.g. Markdown) aren't valid
/// standalone YAML, so extraction must happen first. Returns
/// `(bytes, format, body)`; `body` is `Some` only in `process` mode, where
/// the caller must reattach it verbatim after the transformed front matter.
///
/// Once a mode is set, the returned format is always `InputFormat::Yaml`
/// regardless of `resolved_format` -- front matter is YAML by definition,
/// and the `run_yq` compat guard already rejects an explicit
/// `--input-format json` paired with `--front-matter`, so this never
/// actually overrides a caller's real preference.
///
/// `had_bom` is whether the input began with a byte-order mark before [`empty_input_reads_as`]
/// dropped it (#8253): yq keeps it in the front matter it splits off.
pub(super) fn apply_front_matter(
    raw_bytes: Vec<u8>,
    resolved_format: InputFormat,
    front_matter: Option<FrontMatterMode>,
    name: &str,
    had_bom: bool,
) -> Result<(Vec<u8>, InputFormat, Option<Vec<u8>>)> {
    let Some(mode) = front_matter else {
        return Ok((raw_bytes, resolved_format, None));
    };
    // yq splits any input: one without a complete front matter is read as yq reads it (#6910), so
    // there is no refusal here and the source's name is not needed.
    let _ = name;
    let fm = front_matter::split_front_matter(&raw_bytes, had_bom);
    FRONT_MATTER_AFTER_BOM.store(had_bom, std::sync::atomic::Ordering::Relaxed);
    // yq reads the front matter as a file of its own, so the break after its leading `--- text`
    // line is lost as at the top of any input (#6276, #8253: `--- x` / `yyy` is `"xyyy"`), except
    // after a byte-order mark, which yq keeps in it, and under `--header-preprocess=false`.
    // `--eval-all`, which slurps the first file's header only, refuses `--front-matter`.
    let header_off = !HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed);
    let glued = (!had_bom && !header_off)
        .then(|| succinctly::yaml::glue_after_leading_marker_text(fm.yaml))
        .flatten();
    let yaml = glued.as_deref().unwrap_or(fm.yaml);
    // Without the slurp yq reads the front matter with no header, which refuses what the reading
    // below, made for a header, does not (`<BOM>--- a: 1`, #8253). Only the refusal is taken from
    // it: the front matter is printed as before.
    // A second mark makes the marker line text to yq (`<BOM><BOM>--- - a` is `"--- - a"`), which
    // this reading does not follow, so it is not checked.
    if (had_bom || header_off) && !yaml.is_empty() && front_matter::leading_bom_len(&raw_bytes) == 0
    {
        if let Err(e) = YamlIndex::build_yq_after_bom(yaml) {
            anyhow::bail!("YAML parse error: {e}");
        }
    }
    // #7099: after a byte-order mark yq sets no header aside, so a comment-only front matter
    // decodes to no document at all — the same synthesized empty document as an empty one.
    let yaml = if had_bom
        && !header_off
        && front_matter::leading_bom_len(&raw_bytes) == 0
        && yaml_reads_no_document(yaml)
    {
        &yaml[..0]
    } else {
        yaml
    };
    let synthesized_empty = yaml.is_empty();
    FRONT_MATTER_SYNTHESIZED_EMPTY.store(synthesized_empty, std::sync::atomic::Ordering::Relaxed);
    // A front matter with no text is yq's empty document, read as an empty input is (#6910).
    let yaml = if synthesized_empty {
        b"\n".to_vec()
    } else {
        yaml.to_vec()
    };
    // After two marks yq reads the first `---` line as text (`<BOM><BOM>--- |` / `foo` is
    // `"--- | foo"`), which the reading here does not follow, so #8253's refusals stay off for it.
    if had_bom && front_matter::leading_bom_len(&raw_bytes) > 0 {
        succinctly::yaml::note_front_matter_read_as_text(&yaml);
    }
    // `process` carries the closing line and the body (`None`: nothing closes the front matter).
    let tail = (mode == FrontMatterMode::Process).then(|| fm.body.map(<[u8]>::to_vec));
    Ok((yaml, InputFormat::Yaml, tail.map(Option::unwrap_or_default)))
}

/// Notes that the front matter of the input at `at` followed a byte-order mark or synthesized an
/// empty document (#7099).
fn note_marked_front_matter(front_matter: Option<FrontMatterMode>, raw_bom: bool, at: usize) {
    if front_matter.is_some() && raw_bom {
        MARKED_FRONT_MATTERS.with(|files| files.borrow_mut().push(at));
    }
    if at == 0
        && front_matter.is_some()
        && FRONT_MATTER_SYNTHESIZED_EMPTY.load(std::sync::atomic::Ordering::Relaxed)
    {
        SYNTHESIZED_FRONT_MATTER.with(|cell| cell.set(true));
    }
}

/// Called before a gathered source is indexed: restores what the split of the input at `at`
/// found, which the splits of the inputs after it have overwritten.
pub(super) fn enter_gathered_front_matter(at: usize) {
    let marked = MARKED_FRONT_MATTERS.with(|files| files.borrow().contains(&at));
    FRONT_MATTER_AFTER_BOM.store(marked, std::sync::atomic::Ordering::Relaxed);
    let synthesized = at == 0 && SYNTHESIZED_FRONT_MATTER.with(Cell::get);
    FRONT_MATTER_SYNTHESIZED_EMPTY.store(synthesized, std::sync::atomic::Ordering::Relaxed);
}

/// One gathered input source: its bytes, resolved format, (only under
/// `--front-matter=process`) the untouched body carried alongside it, whether yq reads it with
/// no header to set aside, as after a byte-order mark (#6762, see [`empty_input_reads_as`]),
/// and its position among the file arguments (`0` for stdin with none). A file that holds no
/// document has no source, and yq numbers the files after it by their position on the command
/// line (`yq file_index f1 - - f3` is `0`, `1`, `3`, #4367).
pub(super) type GatheredSource = (Vec<u8>, InputFormat, Option<Vec<u8>>, bool, usize);

/// Reads each input source -- stdin if `input_files` is empty, else each
/// file in listed order -- applying `--front-matter` to the first of them (#9209; a no-op
/// unless the flag is set, via [`apply_front_matter`]) and resolving its format, then
/// running the shared `--validate` guard. Shared by `--eval-all`,
/// `--split-exp`, `--slurp`, and the default path, which all start from
/// this identical stdin-or-per-file gather step; each `--front-matter`
/// body is `None` unless `front_matter` is `Some(Process)`, same contract
/// as `apply_front_matter`.
///
/// Stops at the first source that fails `--validate` (matching jq's own
/// stop-at-first-failure semantics, #1558) and returns the exit code for
/// it alongside every earlier source that DID pass. The caller decides
/// what to do with that valid prefix: `--slurp`/`--eval-all` discard it
/// (both combine every source into one value, so a partial set can't
/// stand in for "every file combined"), while the per-file-independent
/// paths (the default path, `--split-exp`) process and emit it before
/// reporting the failure -- matching the M2-streaming path's own
/// already-established "earlier valid output survives" behavior (#1564).
pub(super) fn gather_input_sources(
    input_files: &[String],
    input_format: InputFormat,
    front_matter: Option<FrontMatterMode>,
    validate: bool,
    output_format: OutputFormat,
    eval_all: bool,
    defer_unreadable: bool,
) -> Result<(Vec<GatheredSource>, Option<i32>)> {
    let mut sources = Vec::new();
    let resolved_format = resolve_run_input_format(input_format, input_files);
    if input_files.is_empty() {
        let stdin_bytes = read_stdin()?;
        let raw_bom = front_matter::leading_bom_len(&stdin_bytes) > 0;
        let (raw_bytes, resolved_format, had_bom) = read_input_noting_empty_document(
            stdin_bytes,
            resolved_format,
            input_files,
            0,
            front_matter.is_some(),
            true,
        )
        .unwrap_or_else(|| (Vec::new(), resolved_format, false));
        let (input_bytes, format, body) =
            apply_front_matter(raw_bytes, resolved_format, front_matter, "<stdin>", raw_bom)?;
        note_marked_front_matter(front_matter, raw_bom, 0);
        let input_bytes = substitute_json_utf8(input_bytes, format, output_format);
        if let Some(code) = yaml_validate_guard(&input_bytes, format, validate, None) {
            return Ok((sources, Some(code)));
        }
        if !(eval_all && eval_all_reads_no_document(&input_bytes, format, 0, had_bom)) {
            sources.push((input_bytes, format, body, had_bom, 0));
        }
    } else {
        for (at, file_path) in input_files.iter().enumerate() {
            let path = Path::new(file_path);
            if is_drained_stdin_file_argument(path) {
                continue;
            }
            let file_bytes = match read_file(path, at) {
                Ok(bytes) => bytes,
                // #9173: yq prints what the files before it produced, then fails on the one it
                // cannot open; a run that evaluates the files one by one reports it last.
                Err(error) if defer_unreadable && !sources.is_empty() => {
                    UNREADABLE_FILE_ERROR.with(|e| *e.borrow_mut() = Some(format!("{error:#}")));
                    break;
                }
                Err(error) => return Err(error),
            };
            // #9209: yq splits the first file only and reads every later one as plain YAML.
            let split = front_matter.filter(|_| at == 0);
            let raw_bom = front_matter::leading_bom_len(&file_bytes) > 0;
            let Some((raw_bytes, resolved_format, had_bom)) = read_input_noting_empty_document(
                file_bytes,
                resolved_format,
                input_files,
                at,
                split.is_some(),
                glue_leading_marker_for(eval_all, at),
            ) else {
                continue;
            };
            let (input_bytes, format, body) =
                apply_front_matter(raw_bytes, resolved_format, split, file_path, raw_bom)?;
            note_marked_front_matter(split, raw_bom, at);
            let input_bytes = substitute_json_utf8(input_bytes, format, output_format);
            if let Some(code) = yaml_validate_guard(&input_bytes, format, validate, Some(file_path))
            {
                return Ok((sources, Some(code)));
            }
            if eval_all && eval_all_reads_no_document(&input_bytes, format, at, had_bom) {
                continue;
            }
            sources.push((input_bytes, format, body, had_bom, at));
        }
    }
    // #8127: `--eval-all` evaluates once over the documents of every file, and against one empty
    // document when they held none between them.
    if eval_all && sources.is_empty() {
        EMPTY_DOCUMENT_RUN.with(|run| run.set(true));
        let (bytes, format) = synthesized_empty_document(resolved_format);
        sources.push((bytes, format, None, false, 0));
    }
    Ok((sources, None))
}
