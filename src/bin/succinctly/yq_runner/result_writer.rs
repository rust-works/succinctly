//! Writing one result with its document separator and terminator.

use super::*;

/// Write the `---` document separator for YAML output (#175, #8512).
///
/// yq separates YAML documents with `---\n` only between documents that produce
/// output: never before the first, and never around a document whose query
/// yields no results. `will_output` says whether the current document is about
/// to emit anything; `streamed` records that an earlier document already did.
///
/// `no_doc` suppresses the separator itself while still updating `streamed`
/// (#1699) -- mirroring `SplitDocState::write_separator`'s existing
/// `!config.no_doc` check, which this fast path had no equivalent of before:
/// the DOM path (the eval-all loop further below) already respects
/// `--no-doc`, but this macro-shared M2 path wrote `---` unconditionally.
///
/// No extra line break is inserted ahead of `---` under `-0` (#8512): yq writes
/// `---\n` directly after the previous document's NUL terminator (`a: 1\0---\nb: 2\0`).
pub(super) fn emit_yaml_doc_separator<W: std::io::Write>(
    writer: &mut W,
    streamed: &mut bool,
    will_output: bool,
    no_doc: bool,
) -> std::io::Result<()> {
    if *streamed && will_output && !no_doc {
        writeln!(writer, "---")?;
    }
    *streamed |= will_output;
    Ok(())
}

/// State for tracking split_doc output separators.
pub(super) struct SplitDocState {
    pub(super) has_split_doc: bool,
    /// Same polarity as `DocSeparatorArgs`/`PendingSeparator`'s own
    /// `doc_streamed` (`true` once *any* output has happened), not the
    /// original `is_first_output`'s inverted one -- needed so a `-0` call
    /// site can hand this field straight to `output_value` as its own
    /// deferred separator state (#1709 code review) without an extra
    /// polarity-flipping adapter.
    pub(super) any_output: bool,
}

impl SplitDocState {
    pub(super) fn new(has_split_doc: bool) -> Self {
        Self {
            has_split_doc,
            any_output: false,
        }
    }

    /// Write a separator if needed for split_doc mode -- unless `config`'s
    /// output is NUL-separated, in which case the separator is deferred
    /// into the returned `DocSeparatorArgs` for `output_value`'s own
    /// per-result NUL check to decide instead (#1709 code review): this
    /// method used to always write eagerly, the same bug class every other
    /// document-separator call site in this file was fixed for -- verified
    /// live that a `split_doc`-tagged result whose value contains an
    /// embedded NUL left a dangling `---` for content that was never
    /// actually emitted.
    pub(super) fn write_separator<W: Write>(
        &mut self,
        writer: &mut W,
        config: &OutputConfig,
        own_marker: bool,
    ) -> Result<Option<DocSeparatorArgs<'_>>> {
        if !self.has_split_doc || config.output_format != OutputFormat::Yaml || config.no_doc {
            return Ok(None);
        }
        if config.nul_output {
            return Ok(Some(DocSeparatorArgs {
                doc_streamed: &mut self.any_output,
                no_doc: config.no_doc,
                own_marker,
            }));
        }
        if self.any_output && !own_marker {
            writeln!(writer, "---")?;
        }
        self.any_output = true;
        Ok(None)
    }
}

/// yq-mode's own thin wrapper onto [`output::Terminator::from_flags`] --
/// see that function's own doc for the NUL/newline/join precedence rule
/// and its jq-vs-yq oracle verification. Exists only because
/// jq_runner/write_output.rs's own `OutputConfig` names the same flag `raw_output0`
/// rather than `nul_output` (#1711), so the two runners can't share one
/// `from_config`-style call; reading both fields once here means no call
/// site in this file can transpose them.
///
/// Threaded through `stream_cursor!`'s own `$output_config:expr` (#1701
/// code review) so the same three-way choice also drives the M2 fast
/// path's own terminator writes -- previously `stream_cursor!` hardcoded a
/// bare newline unconditionally, ignoring both flags whenever the fast
/// path was taken (confirmed live on unmodified `main`, same root cause
/// and fix shape as #1699's `--no-doc` gap in the same macro).
pub(super) fn terminator_from_config(config: &OutputConfig) -> Terminator {
    Terminator::from_flags(config.nul_output, config.join_output)
}

/// Write the appropriate line terminator based on output config.
pub(super) fn write_terminator<W: Write>(writer: &mut W, config: &OutputConfig) -> Result<()> {
    terminator_from_config(config).write_io(writer)?;
    Ok(())
}

/// Format and output a value, threading `comments` through to `emit_yaml_value`
/// (issue #710). Callers with no cursor-derived comment data (JSON input,
/// `--null-input`, `--raw-input`, `--slurp`, `--inplace`'s slow path) pass
/// `&CommentTree::empty()`.
/// DOM-path counterpart to `NulCheckedSink` (#1709) -- `output_value`
/// already fully materializes its rendered text as an owned `String`
/// before writing, unlike the M2 streaming path, so the check here needs
/// no per-result buffering of its own: this isn't a new allocation, only a
/// new scan over one `output_value` already made. Scans the pre-colorized
/// text (colorizing only wraps existing content in ANSI codes, never
/// alters or strips a NUL byte already there), and runs before
/// `write_terminator`, so a `Terminator::Nul` byte written separately,
/// after this check, is never mistaken for a rejected value's own content.
fn reject_nul_output(rendered: &str, config: &OutputConfig) -> Result<()> {
    if config.nul_output && rendered.contains('\0') {
        anyhow::bail!(NUL_OUTPUT_ERROR_MESSAGE);
    }
    Ok(())
}

/// Writes a pending `---` document separator, once its caller's own
/// [`reject_nul_output`] check has already passed (#1709 code review):
/// every `output_value` call site that precedes it with an eager `---` write
/// has the identical bug the M2 path's own `PendingSeparator` was built to
/// close -- a document whose first result fails the NUL check still leaves
/// its separator already on the writer. `None` for a call site with no
/// separator concept of its own (most of `output_value`'s callers -- `-n`,
/// `--raw-input`, `--slurp`, `--split-exp`, ...), matching
/// `DocSeparatorArgs`'s own YAML-only use in `stream_maybe_colored`.
fn write_pending_separator<W: Write>(
    writer: &mut W,
    separator: Option<DocSeparatorArgs<'_>>,
) -> Result<()> {
    if let Some(sep) = separator {
        // Reuses the same write/set-flag logic every other separator path goes
        // through (#1709 code review) -- `true` for `will_output` since
        // reaching this point already means this result survived
        // `output_value`'s own NUL check.
        emit_yaml_doc_separator(writer, sep.doc_streamed, true, sep.no_doc || sep.own_marker)?;
    }
    Ok(())
}

pub(super) fn output_value<W: Write>(
    writer: &mut W,
    value: &OwnedValue,
    comments: &CommentTree,
    config: &OutputConfig,
    separator: Option<DocSeparatorArgs<'_>>,
) -> Result<()> {
    write_result(writer, value, comments, config, separator)?;
    // #7025: yq ends each `--debug-node-info` description with an empty line.
    if node_info::enabled() {
        writeln!(writer)?;
    }
    Ok(())
}

/// [`output_value`] without what follows every result.
pub(super) fn write_result<W: Write>(
    writer: &mut W,
    value: &OwnedValue,
    comments: &CommentTree,
    config: &OutputConfig,
    separator: Option<DocSeparatorArgs<'_>>,
) -> Result<()> {
    // Handle raw output for scalars
    if config.raw_output {
        if let OwnedValue::String(s) = value {
            // #6850: an encoder's result under `-0` loses its own last line end before the NUL, as yq's
            // printer trims the encoder's output.
            let s = if config.join_output && config.nul_output {
                s.strip_suffix("\r\n")
                    .or_else(|| s.strip_suffix(['\r', '\n']))
                    .unwrap_or(s)
            } else {
                s
            };
            reject_nul_output(s, config)?;
            write_pending_separator(writer, separator)?;
            write!(writer, "{s}")?;
            write_terminator(writer, config)?;
            return Ok(());
        }
        // `-r` writes a scalar's own text under `-o=json` too, as yq's encoder does (#10213):
        // `True`, `~`, `.5`, `-0`, `0x1f` (#2802) and an integer too big for `i64` (#1129).
        if config.output_format == OutputFormat::Json {
            let text: Option<std::borrow::Cow<'_, str>> = match value {
                // A `-p=json` number is not its own text (`1e3` prints `1000`), apart from the
                // spellings below, which only a document merged into it can hold.
                OwnedValue::NumberLiteral(_, literal)
                    if !config.json_sourced_floats
                        || succinctly::yaml::overflowed_int_json_text(literal).is_some()
                        || succinctly::yaml::is_spelled_int(literal)
                        || succinctly::yaml::NONFINITE_LITERALS.contains(&&**literal) =>
                {
                    Some((&**literal).into())
                }
                // A document's own null or boolean spelling (ADR-0028); the empty null is empty.
                OwnedValue::SpelledScalar(_, spelling) => Some((&**spelling).into()),
                // #6867: a computed `NaN` or infinity is Go's own text, as `-r` prints it
                // (`-r -o=json '1 / 0'` is `+Inf`) where the JSON writer has none.
                OwnedValue::Float(f) if !f.is_finite() => {
                    Some(OwnedValue::go_non_finite_float_text(*f).into())
                }
                // A computed whole float has no `.0` (`1.5 + 1.5` is `3`).
                OwnedValue::Float(f) => Some(format_float_yq_yaml(*f).into()),
                _ => None,
            };
            if let Some(text) = text {
                write_pending_separator(writer, separator)?;
                write!(writer, "{text}")?;
                write_terminator(writer, config)?;
                return Ok(());
            }
        }
    }

    // For YAML output format (default)
    if config.output_format == OutputFormat::Yaml {
        // #8766: backstop for YAML routes that did not pass through
        // `enforce_anchor_soundness_printed` (e.g. `--eval-all`, `load`, owned evaluation).
        let spliced_owned = has_unspliced_copied_merge(value, comments).then(|| {
            let mut val = value.clone();
            let mut tree = comments.clone();
            if splice_copied_merges(&mut val, &mut tree) && holds_alias_mark(&tree) {
                enforce_anchor_soundness_aliases(&val, &mut tree, config.sort_keys, None);
            }
            (val, tree)
        });
        let (value, comments) = match &spliced_owned {
            Some((val, tree)) => (val, tree),
            None => (value, comments),
        };
        // For YAML, scalars are printed without quotes by default (like -r in yq)
        // A bare top-level result drops all of its own styling (#852,
        // mirroring `YamlCursor::stream_yaml_as_document`'s and
        // `OwnedValue::stream_yaml`'s identical root-only special case for
        // the cursor/streaming paths) - `output_value` is the actual top
        // level for every result that reaches it (its own recursion never
        // calls back into `output_value`, only `emit_yaml_value`), so this
        // covers every caller uniformly: the main eval path, `-n`,
        // `--raw-input`, `--split-exp`, ... Redundant with (but harmless
        // alongside) `evaluate_yaml_cursor`'s equivalent root-scalar pass
        // for the cursor-based DOM path specifically.
        // No root case for an *alias* mark here, deliberately: a root
        // `*name` can never survive `enforce_anchor_soundness`, because its
        // `&name` would have to sit inside the alias's own subtree, and a
        // cyclic anchor is rejected outright at index build
        // (`YamlError::AliasCycle`). So the mark is always cleared before
        // this point, and a branch for it would be dead code (#763).
        //
        // That does mean `succinctly yq '.b'` on `b: *x` prints `*x` (the
        // streaming path) while `-P '.b'` prints the resolved value. Real
        // yq prints `*x` for both — and cannot read either back
        // (`unknown anchor 'x' referenced`). Making the streaming path
        // agree with this one is issue #1350.
        // #7093: `--unwrapScalar=false` prints a string as the node it is (quoted where its style or its text
        // asks for it, a block scalar for a line break), like any other scalar.
        let body = if let (OwnedValue::String(s), false) = (
            value,
            WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst),
        ) {
            s.as_str().to_owned()
        } else if !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst)
            && comments.style() == VALUE_STYLE_UNWRAPPED_TAGGED
        {
            comments.meta().spelling().unwrap_or_default().to_string()
        } else {
            // A root anchor is written only for a container, matching
            // `YamlCursor::write_leading_anchor` in `light.rs` — real yq
            // drops a bare scalar root's own `&x` (pinned by
            // `test_yaml_bare_scalar_anchor_dropped_on_query_result_712`),
            // and `evaluate_yaml_cursor`'s root-scalar pass has already
            // cleared the mark for that case anyway.
            // #7093: a string printed as a node has its block content one step in, where the container it
            // would sit in is none.
            let root_indent = if matches!(value, OwnedValue::String(_)) {
                config.indent_str.as_str()
            } else {
                ""
            };
            let rendered = emit_yaml_value(value, comments, config, root_indent, false);
            // `style = "tagged"` (#4066) puts its `!!map`/`!!seq` on the header line
            // too, after any anchor (`&x !!map`).
            let anchor = comments
                .declared_anchor()
                .filter(|_| matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_)));
            let tag = block_container_tag(value, comments);
            // #7093: a scalar printed as a node keeps its own `&anchor`, which is on its line.
            let scalar_anchor = comments.declared_anchor().filter(|_| {
                WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst)
                    && !matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_))
            });
            if let Some(anchor) = scalar_anchor {
                if rendered.is_empty() {
                    format!("&{anchor}")
                } else {
                    format!("&{anchor} {rendered}")
                }
            } else {
                match (anchor, tag.as_deref()) {
                    (None, None) => rendered,
                    // A flow container keeps its anchor on its own line (a tag is only
                    // ever on a block container).
                    (Some(anchor), None) if is_flow_safe(value, comments) => {
                        format!("&{anchor} {rendered}")
                    }
                    _ => format!("{}\n{rendered}", block_header(anchor, tag.as_deref())),
                }
            }
        };
        // A root's own standalone head comment (#798 PR2, #2795 PR B) has no
        // parent call site either, same reasoning as the trailing comment
        // below — append it here. Unlike the trailing comment, this applies
        // to every root kind including a bare scalar: verified against the
        // pinned real `yq` binary, `# lead\n42\n` keeps `# lead` on both the
        // streaming and DOM routes (the streaming route's own `foot` root
        // exclusion just below is scalar-only).
        // #8783: a navigated mapping value (`split_trailing_static_nav`, e.g. `.z = 1 | .a`)
        // carries any comment written between its key and the deferred value below it in
        // `value_head` (having dropped the key's own `head_comment`). At root (`depth == 0`), a
        // container prints those lines above the value rather than inside flow brackets.
        let head = prepend_head_comment_lines(String::new(), comments.meta().head_comment(), "");
        let head_is_leading = comments.meta().head_is_header();
        let value_head_lines = if (head_is_leading || head.is_empty())
            && (matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_))
                || WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst))
        {
            comments.meta().value_head()
        } else {
            &[]
        };
        let value_head = prepend_head_comment_lines(String::new(), value_head_lines, "");
        let body = if value_head.is_empty() {
            body
        } else {
            format!("{value_head}{body}")
        };
        let body = if head_is_leading || head.is_empty() {
            body
        } else {
            format!("{head}{body}")
        };
        // The first document's `---` marker, with the comments and blank lines before it,
        // verbatim (#4086). `-N` keeps the comments and drops the marker lines.
        //
        // The preamble is `leading`, kept apart from the `body` because yq prints what it read from
        // before the document apart from the document when it colors (#5416). A head comment
        // written by the filter is part of the document's text, and colored with it.
        let leading = match comments.meta().preamble() {
            Some(preamble) => preamble_for_output(preamble, config.no_doc_flag),
            None => String::new(),
        };
        let leading = if head_is_leading {
            format!("{leading}{head}")
        } else {
            leading
        };
        // Every non-root node's own trailing comment is appended by its
        // *parent* during `emit_yaml_value`'s recursion (see its Array/Object
        // arms), but the root has no parent call site to do that for it —
        // append it here instead, or a comment trailing the jq result's own
        // top-level node (e.g. `[1, 2, 3] # trailing`) is silently dropped
        // (#710). Scalars are excluded: verified against the pinned real
        // `yq` binary, a bare scalar document (`42 # trailing`) drops its
        // own trailing comment from output on both identity and `select`,
        // even though `line_comment` still returns it — real `yq`'s own
        // quirk, not a succinctly gap, so replicated here rather than
        // "fixed" into a new divergence.
        //
        // A flow-styled root (`comments.style() == "flow"`, #739) glues the
        // comment onto `body`'s one and only line instead
        // (`[1, 2, 3] # trailing`, matching real `yq` exactly) - there's no
        // nested child on that same line to collide with. A block-rendered
        // root instead appends it as a standalone comment line, or it would
        // be indistinguishable from the last child's own comment on
        // `body`'s last line (#793) - `append_own_comment_line`'s own doc
        // comment already flagged this as the reason it couldn't match real
        // `yq`'s flow-preserving output, before `CommentTree` carried style
        // data to tell the two cases apart.
        let root_foot = if comments.meta().foot_comment().is_empty() {
            comments.meta().value_foot()
        } else {
            comments.meta().foot_comment()
        };
        let (body, trailing) = if matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_)) {
            let with_own_comment = if is_flow_safe(value, comments) {
                with_trailing_comment(body, &trailing_comment_suffix(comments, ""))
            } else {
                append_own_comment_line(body, comments.own(), "")
            };
            // A root's own standalone foot comment (#798 PR2, #2795 PR B),
            // same "no parent call site" reasoning as above -- collection
            // roots only, matching the streaming route's own scalar-root
            // exclusion (`# lead\n42\n# foot` keeps `# lead`, drops `# foot`,
            // live-verified against pinned yq; the getter still answers it).
            let trailing = append_foot_comment_lines(String::new(), root_foot, "").0;
            (with_own_comment, trailing)
        } else if WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst) {
            // #7093, #8790: a scalar printed as a node keeps both its line comment (`x # c`) and
            // its own foot comment (`# h\n!foo\n# c`, `42\n# f`).
            let trailing = append_foot_comment_lines(String::new(), root_foot, "").0;
            (
                with_trailing_comment(body, &trailing_comment_suffix(comments, "")),
                trailing,
            )
        } else {
            (body, String::new())
        };
        // A document with no content at all (`# c`, a bare `---`) prints only the header it was
        // written with, and that header's own last line break already ends it: the terminator on
        // top would be a blank line yq never writes (#2875). The twin of the streaming route's
        // `is_header_only_document` skip. Under `-0` the NUL replaces that break instead (#5721).
        // `--unwrapScalar=false` prints the empty scalar after the header as a node, which ends a
        // line of its own, as yq's encoder does (#8201): `# c` is `# c`, an empty line (see
        // `NO_WRAPPED_EMPTY_LINE`).
        // #8790: an unwrapped empty string scalar (a tag-only document such as `# h\n!foo\n# c`,
        // `---\n!foo\n# c`, or `. tag = "!!str"` over a textless null) writes zero body bytes too,
        // so the header's own line break already ends it. Guard both arms on empty `body` and
        // `trailing` so `-i --unwrapScalar=false` over `# h\n!!null\n# c` / `# h\n&a\n# c` keeps
        // its final line break.
        let empty_unwrapped_scalar = ((value.is_null() && comments.meta().spelling() == Some(""))
            || matches!(value, OwnedValue::String(s) if s.is_empty()))
            && body.is_empty()
            && trailing.is_empty();
        let header_only = empty_unwrapped_scalar
            && (!comments.meta().head_comment().is_empty() || comments.meta().preamble().is_some())
            && (!WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst)
                || NO_WRAPPED_EMPTY_LINE.with(Cell::get));
        let mut leading = leading;
        if header_only && config.nul_output && body.is_empty() && trailing.is_empty() {
            if let Some(without_break) = leading.strip_suffix('\n') {
                // With `--colors` a comment line is one span that holds its own break.
                if !header_break_stays(without_break, config.use_color) {
                    leading = without_break.to_string();
                }
            }
        }
        for part in [&leading, &body, &trailing] {
            reject_nul_output(part, config)?;
        }
        write_pending_separator(writer, separator)?;
        if config.use_color {
            // No boundary here -- `write_terminator` below writes directly
            // to `writer`, after the colored text (#1708).
            let bare_scalar = !matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_))
                && !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
            write!(
                writer,
                "{}",
                colorize_yaml_document(&leading, &body, &trailing, bare_scalar)
            )?;
        } else {
            for part in [&leading, &body, &trailing] {
                if !part.is_empty() {
                    writer.write_all(part.as_bytes())?;
                }
            }
        }
        // #8749: as in `NulCheckedSink`, a kept block scalar at the end keeps its last line.
        // A raw scalar's own last line break is not one.
        if config.nul_output
            && !config.use_color
            && succinctly::text::stream_region::last_block_scalar_was_kept()
            && (matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_))
                || (WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst)
                    && opens_block_scalar(&body)))
            && [&trailing, &body]
                .into_iter()
                .find(|part| !part.is_empty())
                .is_some_and(|part| part.ends_with('\n'))
        {
            writeln!(writer)?;
        }
        if !header_only || config.nul_output {
            write_terminator(writer, config)?;
        }
        return Ok(());
    }

    // JSON output format. Both compact and pretty route through the shared
    // formatter with yq's control-char escaping so the two agree byte-for-byte
    // on control characters — `\u0008`/`\u000c` (not jq's `\b`/`\f`) and raw
    // DEL/C1 controls — matching `mikefarah/yq` and the M2 streaming fast path
    // (#262). `convention: Preserve` below takes `format_float_yq` for
    // computed floats regardless of compact/pretty and of the input format
    // (#10169): a computed whole float prints `1.0` under both `-o json` and
    // `-o json -I0`, and real yq v4.53.3 agrees on both, which is the
    // behaviour that actually matters. `JsonFormatOpts::json_sourced`'s own
    // doc comment records that yq's compact and pretty JSON agree on float
    // formatting; #2988 removed a dead `float_style` field this site used to
    // pass, which never actually reached this convention's own float
    // rendering.
    // #8740: yq's default JSON encoder merges or drops quoted / `!!str` `"<<"` keys by key text,
    // even though traversal and the YAML DOM treat them as ordinary string keys. Mirror
    // `MergeView::JsonRendering` for owned results before encoding.
    let exploded_json;
    let json_value = if !config.json_sourced_floats
        && !succinctly::yaml::merge_anchor_to_spec()
        && (has_non_merge_double_lt(value, comments) || value.has_json_merge_view())
    {
        let mut declared_anchors = DeclaredAnchorMeta::new();
        collect_declared_anchors(Some(value), comments, &mut declared_anchors);
        if config.results_are_copies {
            // #9696: a copy's `<<` still names the document's node, which printing it leaves as
            // written, so that node's own `<<` stays an entry of the mapping that merges it.
            for anchor in declared_anchors.values_mut() {
                anchor.has_merge = false;
            }
        }
        let mut cloned = value.clone();
        cloned.apply_json_merge_views();
        if let Err(e) = explode_default_merges_for_json(&mut cloned, comments, &declared_anchors) {
            anyhow::bail!("{e}");
        }
        exploded_json = cloned;
        &exploded_json
    } else {
        value
    };
    let _ = output::take_non_finite_json_write();
    let json_str = output::format_json(
        json_value,
        &JsonFormatOpts {
            indent: if config.compact {
                ""
            } else {
                &config.indent_str
            },
            // yq has no `--indent 0` rule of jq 1.8's: an empty indent is compact there.
            compact: config.compact || config.indent_str.is_empty(),
            sort_keys: config.sort_keys,
            ascii: config.ascii_output,
            json_sourced: config.json_sourced_floats,
            // #2874: was `control_escape: ControlEscape::Yq` plus a
            // documented dummy `jq_compat: true` this site never consults.
            // `Preserve` is exactly that pair -- yq's whole bundle: its own
            // escape table, and byte-for-byte literal preservation (#1008).
            // The dummy existed only because the two axes were stored
            // separately; absorbing both into one value removes it.
            convention: JsonConvention::Preserve,
            // #3413 is scoped to jq mode's own `-C` colors, verified against
            // jq 1.7.1; real yq's own NaN color convention (if any) hasn't
            // been checked against its oracle, so this stays `false` here.
            mark_nan_for_color: false,
        },
    );

    // #6867: the writer put `null` where yq's JSON encoder fails.
    // A flag the walk cannot explain keeps the `null` it was written with (a query literal like
    // `1e400` under `--input-format json` was one, #1498, until the parser refused it, #9069).
    if output::take_non_finite_json_write() {
        if let Some(message) = json_value.yq_non_finite_json_error(config.sort_keys) {
            anyhow::bail!(message);
        }
    }
    reject_nul_output(&json_str, config)?;
    write_pending_separator(writer, separator)?;
    if config.use_color {
        write!(
            writer,
            "{}",
            output::colorize_json_per_token(&json_str, &ColorScheme::default())
        )?;
    } else {
        write!(writer, "{json_str}")?;
    }

    write_terminator(writer, config)?;

    Ok(())
}
