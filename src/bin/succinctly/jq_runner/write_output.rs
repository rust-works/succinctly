//! Writing one output: the output options, raw and `--seq` framing, and what a failed write reports.

use super::*;

/// Output formatting configuration
#[derive(Clone)]
pub(super) struct OutputConfig {
    pub(super) compact: bool,
    pub(super) raw_output: bool,
    pub(super) join_output: bool,
    pub(super) raw_output0: bool,
    pub(super) ascii_output: bool,
    pub(super) color_output: bool,
    pub(super) color_scheme: ColorScheme,
    pub(super) sort_keys: bool,
    pub(super) indent_string: String,
    pub(super) unbuffered: bool,
    pub(super) seq: bool,
    /// The active output convention: whether a number literal is reformatted
    /// to jq's own spelling (`JqCompat`, the default) or echoed verbatim
    /// (`JqPreserveInput`, `--preserve-input`/`SUCCINCTLY_PRESERVE_INPUT=1`),
    /// and which tool's escape table strings go through.
    ///
    /// #2874: was `jq_compat: bool`, one layer below where `JsonConvention`
    /// was finally constructed — so the enum was built *late*, from the
    /// bool, and five other consumers each re-derived the same split from
    /// that bool instead. Computing it once here makes this the single
    /// source of truth every consumer reads, via
    /// [`JsonConvention::preserves_source_values`] /
    /// [`JsonConvention::uses_jq_escape_table`] rather than a raw
    /// two-variant pattern (#2209).
    ///
    /// This is jq mode, so it is never `Preserve` — that is yq's whole
    /// bundle, escape table included; see `JsonConvention`'s own doc comment.
    pub(super) convention: JsonConvention,
}

impl OutputConfig {
    /// This config with `-C` off, for the one record [`drops_color_for_ascii_raw`] says jq writes uncolored (#6047).
    /// Cloned only when `-C`, `-a` and a raw string coincide, so no other record pays for it.
    pub(super) fn without_color(&self) -> Self {
        Self {
            color_output: false,
            ..self.clone()
        }
    }

    /// `--indent 0` without a later `-c`: pretty output whose indent is empty, which jq 1.8 prints
    /// with its newlines and no indentation (jqlang/jq#3232, #7605); jq 1.7.1 printed it as `-c`.
    pub(super) fn indents_by_zero(&self) -> bool {
        !self.compact && self.indent_string.is_empty()
    }

    pub(super) fn from_args(args: &JqCommand) -> Self {
        let indent_string = if args.uses_tab_indent() {
            "\t".to_string()
        } else if let Some(n) = args.indent {
            " ".repeat(n as usize)
        } else if args.compact_output {
            String::new()
        } else {
            "  ".to_string() // Default: 2 spaces
        };

        // Priority is documented on `resolve_color`. Avoid `NO_COLOR` lookup and
        // `isatty(stdout)` when `-M` or `-C` explicitly decides color output.
        let color_choice = crate::cli::env_config::ColorChoice::from_flags(
            args.monochrome_output,
            args.color_output,
        );
        let color_output = match color_choice {
            crate::cli::env_config::ColorChoice::Never => false,
            crate::cli::env_config::ColorChoice::Always => true,
            crate::cli::env_config::ColorChoice::Auto => crate::cli::env_config::resolve_color(
                color_choice,
                crate::cli::env_config::no_color_from_env(),
                std::io::stdout().is_terminal(),
            ),
        };

        // Get color scheme from JQ_COLORS env var (or defaults)
        let color_scheme = ColorScheme::from_env();

        // Determine the output convention with priority:
        // 1. --preserve-input flag forces preserve (keep original formatting)
        // 2. SUCCINCTLY_PRESERVE_INPUT=1 env var does the same
        // 3. Default: jq-compatible formatting
        //
        // #2209: `JqPreserveInput`, never `Preserve` -- this is jq mode, and
        // `Preserve` is yq's whole bundle, escape table included. Selecting
        // that here made `--preserve-input` silently render strings through
        // yq's table on the cursor-streaming path, a divergence from real jq
        // that `--preserve-input` was never meant to cause (it is documented
        // to affect number spelling and duplicate keys only).
        let jq_compat = !args.preserve_input
            && !std::env::var("SUCCINCTLY_PRESERVE_INPUT")
                .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let convention = if jq_compat {
            JsonConvention::JqCompat
        } else {
            JsonConvention::JqPreserveInput
        };

        Self {
            compact: args.compact_output,
            raw_output: args.raw_output || args.join_output || args.raw_output0,
            join_output: args.join_output,
            raw_output0: args.raw_output0,
            ascii_output: args.ascii_output,
            color_output,
            color_scheme,
            sort_keys: args.sort_keys,
            indent_string,
            unbuffered: args.unbuffered,
            seq: args.seq,
            convention,
        }
    }

    /// Returns true if raw identity output can be used (no formatting transformations needed).
    ///
    /// When this returns true for identity queries, we can output the original JSON bytes
    /// directly without parsing or materializing values, saving significant memory.
    pub(super) fn can_use_raw_identity(&self) -> bool {
        // Raw output is safe when:
        // - Compact mode (output matches compact input format)
        // - No color (would need to inject ANSI codes)
        // - No sort_keys (would need to reorder object keys)
        // - No ascii_output (would need to escape non-ASCII)
        // - No raw_output (would strip quotes from strings)
        // - No seq mode (would need to add RS characters)
        // - Source-preserving convention (jq's own would need to reformat
        //   numbers like 4e4 → 4E+4)
        //
        // This only decides whether the *raw-echo path itself* is taken at
        // all -- DEL-escaping (#2985) is handled separately, inside
        // `write_identity_bytes`, once a document's actual bytes are known.
        // An earlier draft folded `&& !uses_jq_escape_table()` into this
        // function instead, which disabled the fast path for *every*
        // jq-mode document (not just DEL-bearing ones), since
        // `JqCompat`/`JqPreserveInput` are the only two conventions this
        // binary ever constructs -- caught by review as a 2.7x-4.8x
        // slowdown on ordinary input with no DEL at all.
        //
        // `--indent 0` is not compact (#7605): jq 1.8 prints its newlines
        // with no indentation, so it cannot take `-c`'s echo.
        self.compact
            && !self.color_output
            && !self.sort_keys
            && !self.ascii_output
            && !self.raw_output
            && !self.seq
            && self.convention.preserves_source_values()
    }

    /// Writes `json_bytes` on `can_use_raw_identity`'s fast path, escaping
    /// any raw DEL byte (`0x7f`) a jq-escape-table convention requires
    /// (#2985). `Preserve` (yq's own) never re-encodes DEL, so its
    /// documents always take the plain byte-for-byte write.
    ///
    /// This substitutes in place rather than falling back to the
    /// slower, validating write path when DEL is found: this whole path
    /// exists specifically for `--preserve-input`'s lenient, non-validating
    /// echo (e.g. a trailing comma still round-trips), and falling back to
    /// a real parse-and-reencode would make that leniency depend on
    /// whether an unrelated DEL byte happens to also be in the document --
    /// caught by review on the first draft, which did exactly that.
    pub(super) fn write_identity_bytes(
        &self,
        out: &mut impl Write,
        json_bytes: &[u8],
    ) -> std::io::Result<()> {
        if !self.convention.del_needs_escaping(json_bytes) {
            return out.write_all(json_bytes);
        }
        let mut rest = json_bytes;
        while let Some(pos) = rest.iter().position(|&b| b == 0x7f) {
            out.write_all(&rest[..pos])?;
            out.write_all(b"\\u007f")?;
            rest = &rest[pos + 1..];
        }
        out.write_all(rest)
    }
}

/// What `-e` keeps of an output a route has just written: whether it was truthy (#3009), which
/// is all the exit status reads of it (`jq_exit_code`, [`FinishedInputs`]).
///
/// Every route that writes its outputs through [`route_write_error`] records them here, once the
/// write has succeeded, so `-e` only observes the outputs: it materializes nothing, reports nothing
/// and cannot stop or continue a document differently from the run without it, as in jq, where
/// `-e` changes the exit status alone (#7757). The lazy route's `-e` used to materialize each result
/// before writing it, and on a fault report it and go on with the document, which printed the
/// outputs after the fault (`[2,]` under `.,1`) and raised on a string the run without `-e`
/// forwards (#5308). `truthy` is asked only under `-e`.
pub(super) fn observe_exit_status(
    exit_status: bool,
    last_output: &mut Option<OwnedValue>,
    truthy: impl FnOnce() -> bool,
) {
    if exit_status {
        *last_output = Some(OwnedValue::Bool(truthy()));
    }
}

/// Determine the `-e`/`--exit-status` value for a raw JSON token emitted on the
/// identity fast path. Only the bare `null` and `false` literals are falsy; a
/// quoted `"false"`/`"null"` string or any number stays truthy.
pub(super) fn identity_exit_status_value(json_bytes: &[u8]) -> OwnedValue {
    match trim_ascii_ws(json_bytes) {
        b"null" => OwnedValue::Null,
        b"false" => OwnedValue::Bool(false),
        _ => OwnedValue::Bool(true),
    }
}

/// A document the semi-index accepted that is not, in fact, valid JSON (#1194).
///
/// The printer's failures are otherwise all I/O, which `anyhow` carries to the
/// top and aborts on. This one is a *data* error and belongs in jq's own
/// diagnostic channel -- exit 5 through the [`ErrorSink`], with the rest of
/// the input stream still processed (#355). Giving it a distinct type lets the
/// single place that owns the sink tell the two apart by `downcast_ref`
/// instead of matching on message text.
/// Raise if a finished key walk ran out on an unpaired child (#1194).
///
/// `DistinctKeyCursors` records this as it walks, so asking costs a field
/// read rather than a second pass over the keys -- which matters, because
/// `keys_unsorted` over a 2 MB `wide` document is one of the workloads
/// `scripts/perf-guard.py` pins.
///
/// `doc_text` is the document the last key came from. It is `None` only when
/// the walk yielded nothing, and an object that yields no keys *and* ends
/// unpaired is `{invalid}` -- already refused before the opening bracket by
/// the `unpaired_tail` check, so this arm cannot be the one to report it.
///
/// Also checks [`DistinctKeyCursors::delimiter_fault`] (#1677), the sibling
/// fault the same walk can find: a missing/doubled `,`/`:`. Both share the
/// "ask only once the walk is done" contract -- this writer cannot rewind,
/// so either fault surfaces only here, potentially behind an
/// already-rendered partial `[`/array. Since #3265 that is rendered into
/// the record buffer, not stdout, so the raise leaves nothing behind.
///
/// #2261: also checks [`DistinctKeyCursors::trailing_gap_ok`] -- a trailing
/// stray `,` after the object's own real last key (`{"a":1,}`), same "ask
/// only once the walk is done" contract, same O(1) `next_sibling()` cost.
pub(super) fn bail_if_keys_malformed<F: succinctly::jq::document::DocumentFields>(
    keys: &DistinctKeyCursors<F>,
    doc_text: Option<&[u8]>,
) -> Result<()> {
    match (
        (keys.is_malformed() || !keys.trailing_gap_ok(b'}')),
        doc_text,
    ) {
        (true, Some(text)) => {
            Err(MalformedJsonError::new(EvalError::malformed_json_text(text)).into())
        }
        _ => Ok(()),
    }
}

/// A malformed-document error travelling through an `anyhow::Result`, to be
/// `downcast` back out at the reporting boundary (#1194).
///
/// It carries the [`EvalError`]'s message and classification, not the
/// `EvalError` itself: `anyhow::Error` needs `Send + Sync`, and since #2999
/// `OwnedValue` holds `Rc`s, so an `EvalError` -- whose payload can be the
/// raw value of `error(v)` -- no longer is either. Every error that reaches
/// this wrapper today is a decode or nesting-depth failure the evaluator
/// raised itself, which never carries a value payload; should one ever
/// arrive, its payload is rendered into the message the way jq prints an
/// uncaught `error(v)` (the string itself, or the value's JSON), so nothing
/// is dropped -- only the payload's *type* is lost, so jq's `(not a string)`
/// suffix would not be appended on this route.
#[derive(Debug)]
pub struct MalformedJsonError {
    pub(super) message: String,
    pub(super) kind: Option<ErrorKind>,
    /// jq's own parse error for a slurped stream, and the source (an index into the command
    /// line's files) and line jq's parser stood on when it met it (#5555).
    pub(super) stream_fault: Option<(usize, usize)>,
}

impl MalformedJsonError {
    /// Wrap `err` for the `anyhow` channel.
    pub fn new(err: EvalError) -> Self {
        let (message, kind) = match err.value {
            EvalErrorPayload::Kind(kind) => (err.message, Some(kind)),
            EvalErrorPayload::None => (err.message, None),
            EvalErrorPayload::Value(OwnedValue::String(text)) => (text.into_string(), None), // patchcov: coverage tolerate-line reason="unreachable by construction: every error this wrapper receives today is a decode or nesting-depth failure the evaluator raised itself, never error(v); kept so a future one is rendered rather than dropped (#2999)"
            EvalErrorPayload::Value(value) => (value.to_json(), None), // patchcov: coverage tolerate-line reason="see the arm above (#2999)"
        };
        Self {
            message,
            kind,
            stream_fault: None,
        }
    }

    /// This error worded by jq's parser, which met the fault in `source` at `line` (#5555).
    pub(super) fn at_stream_fault(mut self, source: usize, line: usize) -> Self {
        self.stream_fault = Some((source, line));
        self
    }

    /// The [`EvalError`] this was built from.
    pub fn to_eval_error(&self) -> EvalError {
        EvalError {
            message: self.message.clone(),
            value: match self.kind {
                Some(kind) => EvalErrorPayload::Kind(kind),
                None => EvalErrorPayload::None,
            },
        }
    }
}

impl std::fmt::Display for MalformedJsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for MalformedJsonError {}

/// Adapter to use `std::io::Write` with `core::fmt::Write` methods, for the
/// M2 fast path's non-`LazySeq` writes (#1576) -- mirrors `yq_runner.rs`'s
/// local type, and keeps the write's own error, which `core::fmt::Error` cannot carry.
pub(super) struct FmtWriter<W> {
    pub(super) out: W,
    pub(super) failed: Option<std::io::Error>,
}

impl<W> FmtWriter<W> {
    pub(super) fn new(out: W) -> Self {
        Self { out, failed: None }
    }
}

impl<W: Write> core::fmt::Write for FmtWriter<W> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.out.write_all(s.as_bytes()).map_err(|e| {
            self.failed = Some(e);
            core::fmt::Error
        })
    }
}

/// What a formatted write that failed reports: the write's own error when it kept one, so a failed
/// write to standard output is jq's `writing output failed: <strerror>`, exit 2 (#7214, #7732),
/// and `write error` otherwise.
pub(super) fn formatted_write_failure(failed: Option<std::io::Error>) -> anyhow::Error {
    match failed {
        Some(e) => anyhow::Error::new(e),
        None => anyhow::anyhow!("write error"),
    }
}

/// Write one result and route a failure into jq's own diagnostic
/// channel, or propagate it as a genuine I/O/internal failure -- the same
/// `MalformedJsonError`-downcast dance `run_jq`'s own result-emission
/// loops each used to hand-copy independently (code review, #1830: this
/// PR took that copy from 1 site to 5, so it earned the extraction it
/// didn't have before).
///
/// A malformed-document error (`#1194`, and now `#1830`'s NUL-content
/// check) is a data error, not an I/O one: it belongs in jq's diagnostic
/// channel (exit 5) rather than aborting the process through `anyhow`.
/// Returns `Ok(true)` when the caller's per-document loop should `break`
/// (stop emitting results for *this* document, but fall through to the
/// halt check and carry on with the rest of the stream, #355).
///
/// Both `write` and `at` are closures, not already-produced values (code
/// review, second pass): `write` receives `out` as its own parameter
/// rather than capturing it, avoiding the double-`&mut out` borrow a
/// plain `fn(...) -> Result<()>` argument alongside this function's own
/// use of `out` in the `flush_then_err` arm would hit; `at` is called at
/// most once, only in the (rare) error arm, so a caller whose location is
/// only cheap to resolve lazily (`ErrorAt::Live`'s `current_input_location`
/// read, or an `InputLocation` clone) no longer pays for it on every
/// successful write -- confirmed by three independent code-review
/// passes as a real per-result cost on the success path, not just the
/// error one.
pub(super) fn route_write_error<W: Write>(
    sink: &mut ErrorSink,
    out: &mut W,
    at: impl FnOnce() -> InputLocation,
    write: impl FnOnce(&mut W) -> Result<()>,
) -> Result<bool> {
    match write(out) {
        Ok(()) => Ok(false),
        Err(e) => match e.downcast_ref::<MalformedJsonError>() {
            Some(malformed) => {
                let err = malformed.to_eval_error();
                sink.report(DiagStyle::Jq, &err, &at());
                Ok(true)
            }
            // Same reasoning as the `--validate` early return elsewhere
            // in this file (#1563): `out` can already hold buffered
            // output from earlier documents/files in this same run, and
            // a genuine (non-malformed-document) error here shouldn't
            // leave that relying on `Drop`'s own best-effort,
            // error-swallowing flush. `flush_then_err` (review of #1673)
            // keeps `e` as the reported error even if the flush also
            // fails, instead of the flush error silently displacing it.
            None => flush_then_err(out, e),
        },
    }
}

/// `--raw-output0` (#1830) uses NUL as its own record terminator, so a NUL
/// byte embedded in a raw-output string's own content is genuinely
/// ambiguous to any NUL-delimited consumer downstream (`xargs -0`,
/// `read -d ''`) -- it would look identical to a record boundary. Real jq
/// refuses rather than emit it: confirmed live against jq 1.7.1,
/// `jq -r --raw-output0 '.'` on a string with an embedded NUL raises `jq:
/// error (at <stdin>:0): Cannot dump a string containing NUL with
/// --raw-output0 option`, exit 5 -- verified this fires only under
/// `--raw-output0` specifically, not `-r`/`-j` alone (those use newline/no
/// separator, where an embedded NUL creates no comparable ambiguity), and
/// only when the *rendered* bytes would actually contain a raw NUL (JSON's
/// own quoted output always escapes it to \u0000, six ASCII bytes, never
/// a raw byte -- this check is unreachable from that path and is not
/// wired there).
///
/// Checked here, immediately before the raw bytes reach the writer -- not
/// via a buffer-then-scan pass over previously-written output -- so an
/// already-good prior record (written by an earlier call to this same
/// function inside the caller's own per-record loop) is never buffered or
/// retroactively undone by a later record's violation. This mirrors real
/// jq's own confirmed flush-then-error ordering: `.[]` over
/// `[1, "bad value", 2]` under `--raw-output0` writes `1` (with its
/// own NUL terminator) to stdout, then errors on the second value without
/// writing any of its content, never reaching the third. This issue's
/// (#1830) yq-mode sibling, #1709, found the opposite design ("materialize
/// the whole rendered
/// result, scan it, then write") on the yq side caused three separate
/// regressions -- silently discarding already-good earlier results,
/// leaving a dangling partial write on an error mid-multi-document-stream,
/// and forcing full in-memory materialization of output this crate's own
/// M2/P9 streaming architecture exists specifically to avoid (+65% peak
/// RSS, measured). This function avoids all three by never buffering
/// anything beyond the one string already in hand.
fn reject_raw_output0_nul(s: &str, config: &OutputConfig) -> Result<()> {
    if config.raw_output0 && s.as_bytes().contains(&0) {
        return Err(MalformedJsonError::new(EvalError::new(
            "Cannot dump a string containing NUL with --raw-output0 option",
        ))
        .into());
    }
    Ok(())
}

/// Write a single output JqValue (preserves number formatting when possible).
///
/// All or nothing per record: a value that fails to decode leaves none of
/// the record on `out` (#3265). `scratch` is the caller's reusable buffer
/// for that; its contents on entry and on return are unspecified.
#[cfg(test)]
pub(super) fn write_output_jq_value<Out: Write, Wrd: Clone + AsRef<[u64]>>(
    out: &mut Out,
    value: &JqValue<'_, Wrd>,
    config: &OutputConfig,
    scratch: &mut Vec<u8>,
) -> Result<()> {
    write_output_jq_value_colored(out, value, config, scratch, false)
}

/// [`write_output_jq_value`], with `stream_color` set when `-C` may render
/// this record through `print_json` rather than materializing it: the
/// caller has proved the record's document is one the two give the same
/// bytes for (`colored_stream_safe`, #5415).
#[cfg(test)]
pub(super) fn write_output_jq_value_colored<Out: Write, Wrd: Clone + AsRef<[u64]>>(
    out: &mut Out,
    value: &JqValue<'_, Wrd>,
    config: &OutputConfig,
    scratch: &mut Vec<u8>,
    stream_color: bool,
) -> Result<()> {
    write_output_jq_value_with_scratch(
        out,
        value,
        config,
        scratch,
        &mut Vec::new(),
        &mut Vec::new(),
        stream_color,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn write_output_jq_value_with_scratch<Out: Write, Wrd: Clone + AsRef<[u64]>>(
    out: &mut Out,
    value: &JqValue<'_, Wrd>,
    config: &OutputConfig,
    scratch: &mut Vec<u8>,
    field_scratch: &mut Vec<PreparedField>,
    array_scratch: &mut Vec<(usize, usize)>,
    stream_color: bool,
) -> Result<()> {
    // Raw-output string, if any -- resolved and NUL-checked before
    // writing *any* byte of this record, including the `--seq` RS
    // separator below (code review, #1830: checking only after that
    // write left a dangling, unterminated RS byte on stdout for a
    // rejected record under `--seq --raw-output0`). A single RS write
    // below then covers both the raw and non-raw cases, rather than one
    // copy per branch.
    //
    // #2662: `--ascii-output` wins over `-r`/`-j` for a *string* value --
    // confirmed live against jq 1.7.1: `-acr '"café"'` prints `"café"`,
    // quoted and escaped, not the unquoted raw string `-r` alone would give.
    // `-a` on a non-string value (`-ar '42'` -> `42`) is unaffected, since
    // `as_str()` is `None` there regardless. Skipping the raw branch here
    // (rather than escaping its content in place) reproduces that exactly:
    // falls through to the quoted/escaped write below, the same as if `-r`
    // had never been passed.
    //
    // `as_str` is resolved once, gated only on `raw_output` (not also
    // `ascii_output`), and reused for both the `--seq` decision below and
    // the raw-content decision just after -- computing it twice would
    // decode the same string twice for no reason. The two *uses* of it
    // still differ deliberately: `--seq`'s RS-suppression must key on
    // whether this value *would have been* raw-shaped by `-r` alone (a
    // string, full stop), not on whether `-a` went on to override that
    // shaping -- confirmed live against jq 1.7.1, which suppresses the RS
    // byte for `--seq -acr` on a string exactly as it does for plain
    // `--seq -r`, even though the printed bytes are quoted+escaped either
    // way. Keying it off the post-override `raw_str` instead (this
    // function's first cut at the `-a`-wins fix) emitted a spurious RS byte
    // under `--seq -a -r`, contradicting the reference.
    let as_str = if config.raw_output {
        value.as_str()
    } else {
        None
    };

    // #6047: `-C` is dropped for a string `-a` keeps quoted under a raw mode.
    let uncolored;
    let (config, stream_color) = if drops_color_for_ascii_raw(&as_str, config) {
        uncolored = config.without_color();
        (&uncolored, false)
    } else {
        (config, stream_color)
    };

    // #3909: a cursor whose source text is already the compact record needs no
    // render and so no buffer -- the scan that certified it is the validation
    // the buffer exists to wait for (#3265), and nothing after it can fail.
    // Without this a node the M2 path echoes straight out of the document
    // (`.users`) cost 2.5x that and a second copy of itself in memory here.
    if !is_raw_record(&as_str, config) {
        if let Some(span) = echoable_span(value, config, 0) {
            write_output_raw_prologue(out, as_str, config)?;
            out.write_all(span.as_bytes())?;
            return write_terminator(out, config);
        }
    }

    // #3265: a JSON body is rendered into `scratch` in full, and only copied
    // to `out` once it has rendered without error. `print_json` checks each
    // container's structure before writing its opening bracket, but a
    // child's *value* is only decoded when the walk reaches it, so a
    // malformed scalar (`{"a":tru}`, `{"a":1.2.3}`) raised after the
    // enclosing brackets, keys and earlier siblings were already on stdout.
    // jq parses a document before printing any of it, so it writes nothing.
    // A per-level pre-check cannot close this: in `[[1],[tru]]` the inner
    // level only checks its own children, after `[[1],` is written. This is
    // the per-value buffer the M2 fast path (`JsonCursor::stream_json`)
    // already keeps for the same query, applied to the general path.
    //
    // The body is rendered *before* the prologue, so a rejected record
    // leaves no `--seq` RS either (the #1830 rule). That order is safe
    // because the prologue writes nothing but the RS for a record that is
    // not a raw string. A raw string never reaches this buffer: it is
    // already decoded, so nothing after the NUL check can fail.
    // `write_terminator` stays on `out`, so `--unbuffered` still flushes
    // once per record.
    scratch.clear();
    field_scratch.clear();
    array_scratch.clear();
    let written = (|| {
        if !is_raw_record(&as_str, config) {
            render_json_body(
                scratch,
                value,
                config,
                stream_color,
                field_scratch,
                array_scratch,
            )?;
        }
        if write_output_raw_prologue(out, as_str, config)? {
            return Ok(());
        }
        write_json_body(out, scratch, config)?;
        write_terminator(out, config)
    })();
    // Don't pin one huge record's buffer for the rest of a long stream,
    // including one that rendered most of a large record and then failed.
    if scratch.capacity() > MAX_RETAINED_RECORD_SCRATCH {
        drop(std::mem::take(scratch));
    }
    if field_scratch.capacity() > 4096 {
        drop(std::mem::take(field_scratch));
    }
    if array_scratch.capacity() > 4096 {
        drop(std::mem::take(array_scratch));
    }
    written
}

/// Whether a record is written by the streaming writers (`print_json`,
/// `print_owned_json`) rather than materialized and handed to `format_json`:
/// `-S` and `-a` stream directly through `print_json` / `print_owned_json`
/// without whole-document materialization; only `-C` wraps the writer in
/// `JsonColorWriter`.
fn writes_lazily(config: &OutputConfig) -> bool {
    !config.color_output
}

/// Every `-C` record is streamed through `JsonColorWriter` (including `-S` and `-a`).
fn streams_colored(config: &OutputConfig) -> bool {
    config.color_output
}

/// The source text of a cursor-backed `value` when the compact jq-compat
/// render would write exactly those bytes (#3909), or `None` when it would
/// not, the config rules a verbatim span out, or `value` is not a cursor.
pub(super) fn echoable_span<'a, Wrd: Clone + AsRef<[u64]>>(
    value: &JqValue<'a, Wrd>,
    config: &OutputConfig,
    depth: usize,
) -> Option<&'a str> {
    let JqValue::Cursor(cursor) = value else {
        return None;
    };
    if config.sort_keys
        || config.color_output
        || config.ascii_output
        || config.convention.preserves_source_values()
        || !config.compact
    {
        return None;
    }
    cursor.canonical_compact_span(depth)
}

/// The largest record buffer [`write_output_jq_value`] keeps between
/// records. A larger one is dropped after its record is written, so peak
/// RSS is one rendered record either way, but a stream's steady state isn't
/// its largest record.
pub(super) const MAX_RETAINED_RECORD_SCRATCH: usize = 8 << 20;

/// [`write_output_jq_value`]'s JSON body, rendered into the empty `out`
/// with no prologue or terminator. It can fail after rendering part of the
/// body, which is why it renders into a buffer rather than stdout (#3265).
fn render_json_body<Wrd: Clone + AsRef<[u64]>>(
    out: &mut Vec<u8>,
    value: &JqValue<'_, Wrd>,
    config: &OutputConfig,
    stream_color: bool,
    field_scratch: &mut Vec<PreparedField>,
    array_scratch: &mut Vec<(usize, usize)>,
) -> Result<()> {
    if writes_lazily(config) {
        if config.convention.preserves_source_values() {
            print_json(
                out,
                value,
                &PreserveFormatter,
                config,
                0,
                field_scratch,
                array_scratch,
                None,
            )?;
        } else {
            print_json(
                out,
                value,
                &JqCompatFormatter,
                config,
                0,
                field_scratch,
                array_scratch,
                None,
            )?;
        }
    } else if stream_color && streams_colored(config) {
        print_json(
            out,
            value,
            &NanMarkingFormatter(JqCompatFormatter),
            config,
            0,
            field_scratch,
            array_scratch,
            None,
        )?;
    } else {
        // For complex output (pretty-print, sort_keys, colors, ascii),
        // materialize first -- and surface a decode failure rather than
        // printing the empty string it used to become (#1247).
        //
        // #2662: wrapped in `MalformedJsonError`, not a bare `anyhow::anyhow!`
        // -- this function's only caller (`route_write_error`) downcasts for
        // that exact type to route a malformed-document failure into jq's
        // own diagnostic channel (exit 5) rather than `anyhow`'s (exit 1).
        // Before this issue, `sort_keys`/`color_output` were the only two
        // flags that could reach this branch at all, and both were already
        // excluded from the lazy path entirely (`can_use_lazy_path`), so
        // this branch -- and the bare-anyhow bug in it -- was unreachable
        // in practice. Moving `-S`/`-C`/`-a` onto the lazy path here is what
        // first exercises it: `printf '{invalid}' | succinctly jq -cS .`
        // used to exit 1 with a bare `Error: ...` where real jq (and this
        // crate's own default lazy route) exits 5 with `jq: error (at ...)`.
        //
        // `try_materialize`, not `materialize` (#2850): this is a
        // CLI-output-boundary call site, not the evaluator's own hot
        // recursion, so a nesting-depth violation belongs in this same
        // `Result`/`MalformedJsonError` channel rather than as an
        // uncaught-by-design panic. #2662's move of `-S`/`-C`/`-a` onto this
        // branch is what makes this the confirmed, live path #2850 is filed
        // over: `succinctly jq -cS .` on deeply-nested input used to leak
        // Rust's raw panic backtrace to stderr the same way bare `-e` did.
        let owned = value
            .try_materialize()
            .map_err(|e| anyhow::Error::from(MalformedJsonError::new(e)))?;
        // Nothing can fail past `try_materialize`, so take the formatted
        // `String`'s allocation as the buffer rather than copying into it.
        *out = format_json_text(&owned, config).into_bytes();
    }
    Ok(())
}

/// Write a single output value.
/// ASCII RS (Record Separator) character for JSON sequence format (RFC 7464)
pub(super) const ASCII_RS: u8 = 0x1E;

/// Whether `--seq` should prepend the RS separator to this record (#1913).
///
/// Real jq writes it before each *JSON* output, but not before a
/// genuinely raw string produced by `-r`/`-j` -- confirmed live against jq
/// 1.7.1 (`--seq -r` produces no leading `\x1e` at all). `is_raw_output`
/// is the caller's own `raw_str.is_some()`, which already distinguishes
/// "not in raw-output mode" and "`-r`'s value isn't a string" from a
/// genuine raw write -- reusing it here (rather than checking `config.seq`
/// alone) gets a real-jq subtlety right for free: when `-r` falls back to
/// JSON output for a non-string value, `raw_str` is `None` there too, so
/// the separator is still written, matching jq.
///
/// Shared by both `write_output_jq_value` and `write_output` so the
/// condition can't drift between them -- see `write_output_jq_value`'s own
/// call site for why one of the two is currently unreachable under
/// `--seq` regardless.
///
/// Caveat this function doesn't attempt to fix: `raw_str`'s `None` can
/// also mean "the string failed to decode" (e.g. an unpaired UTF-16
/// surrogate `JqValue::as_str()` gives up on) rather than "genuinely not a
/// string" -- a separate, pre-existing gap in how undecodable strings are
/// classified, not a `--seq`-specific one. In practice this particular
/// codebase's parser already accepts input real jq rejects as a parse
/// error before either write path is ever reached, so no live divergence
/// was found for this combination; not investigated further here.
fn should_write_seq_separator(config: &OutputConfig, is_raw_output: bool) -> bool {
    config.seq && !is_raw_output
}

/// The record prologue every jq-mode writer shares: NUL rejection, the
/// `--seq` record separator, and the `-r`/`-j`/`--raw-output0` raw-string
/// write that short-circuits the JSON body entirely.
///
/// Returns `true` when the record was fully written as a raw string (the
/// caller must not write a body or a terminator), `false` when the caller
/// still owes a JSON body.
///
/// Extracted (#3009) for the reason `should_write_seq_separator` was already
/// extracted out of the same two prologues -- "so the condition can't drift
/// between them". Adding an owned-value writer would otherwise have made a
/// *third* copy of an ordering that took two issues to get right, both
/// confirmed live against jq 1.7.1 and neither obvious from reading:
///
/// - #1830: the NUL check runs before *any* byte of the record, including
///   the `--seq` RS. Checking after it left a dangling, unterminated RS on
///   stdout for a record `--raw-output0` then rejected.
/// - #2662: `-a` beats `-r` for a string (`-acr '"café"'` prints `"café"`,
///   quoted and escaped), so `raw_str` is `as_str` filtered by
///   `ascii_output` -- but `--seq`'s RS suppression keys on the *pre*-override
///   shape, because jq suppresses the RS for `--seq -acr` on a string exactly
///   as for plain `--seq -r`. Keying it off the post-override value emits a
///   spurious RS.
///
/// The `as_str` resolution itself stays at each call site: it is
/// `JqValue::as_str()` on one and a `String` match on the others, and the
/// lazy one wants it computed once for both uses here.
pub(super) fn write_output_raw_prologue<Out: Write>(
    out: &mut Out,
    as_str: Option<Cow<'_, str>>,
    config: &OutputConfig,
) -> Result<bool> {
    let was_raw_shaped = as_str.is_some();
    let raw_str = if is_raw_record(&as_str, config) {
        as_str
    } else {
        None
    };
    if let Some(s) = &raw_str {
        reject_raw_output0_nul(s, config)?;
    }
    if should_write_seq_separator(config, was_raw_shaped) {
        out.write_all(&[ASCII_RS])?;
    }

    if let Some(s) = raw_str {
        out.write_all(s.as_bytes())?;
        write_terminator(out, config)?;
        return Ok(true);
    }
    Ok(false)
}

/// Whether [`write_output_raw_prologue`] writes this record as a raw string
/// rather than leaving a JSON body to its caller: it is raw-shaped, and `-a`
/// doesn't override that (#2662). One definition, so
/// [`write_output_jq_value`]'s choice of whether to render a body first
/// can't drift from the prologue's.
fn is_raw_record(as_str: &Option<Cow<'_, str>>, config: &OutputConfig) -> bool {
    as_str.is_some() && !config.ascii_output
}

/// Whether `-a` makes this raw-shaped record print uncolored (#6047). jq writes a top-level string
/// under `-a` with `-r`, `-j` or `--raw-output0` through its own `jv_dumpf(.., JV_PRINT_ASCII)` branch,
/// which has no color flag: the quotes stay (#2662) and `-C` is dropped, for any string, not only
/// a non-ASCII one. A string inside a container, and a non-string, are colored as before.
pub(super) fn drops_color_for_ascii_raw(
    as_str: &Option<Cow<'_, str>>,
    config: &OutputConfig,
) -> bool {
    as_str.is_some() && config.ascii_output && config.color_output
}

/// The `-r`/`-j`/`--raw-output0` string of an owned value, or `None` when
/// this record is not raw-shaped. `OwnedValue`'s counterpart to
/// `JqValue::as_str()`, which the lazy writer uses for the same purpose --
/// but trivially total, since an owned string is already decoded and so
/// cannot fail the way a cursor-backed one can.
pub(super) fn owned_raw_str<'v>(
    value: &'v OwnedValue,
    config: &OutputConfig,
) -> Option<Cow<'v, str>> {
    if !config.raw_output {
        return None;
    }
    match value {
        OwnedValue::String(s) => Some(Cow::Borrowed(s.as_str())),
        _ => None,
    }
}

/// [`write_output_jq_value`]'s twin for an already-owned result (#3009).
///
/// Same record shape as its sibling -- shared prologue, then a JSON body,
/// then the terminator -- and the same fast/slow split on the flags that
/// `print_json` has no hook for. What it does *not* do is rebuild the value
/// as a `JqValue` first:
///
/// - the fast branch streams through [`print_owned_json`], whose whole
///   contract is byte-equality with `print_json` over a rebuilt value;
/// - the slow branch (`-S`/`-C`/`-a`) hands `format_json` the `OwnedValue`
///   it already has. That is where the old route was worst: it converted an
///   owned tree *into* a `JqValue` only for `try_materialize` to convert it
///   straight back, three traversals to print one value.
///
/// Also serves the eager `-n`/`--slurp`/DSV-input route (formerly a separate
/// `write_output`, which formatted through `format_json` unconditionally for
/// every config, including plain `-c`): `write_output_owned_value_matches_old_write_output_3155`
/// proves the fast branch is byte-identical to that route's old
/// always-`format_json` output before this function took over its call
/// sites, the same discipline as the differential test against
/// `write_output_jq_value` below.
pub(super) fn write_output_owned_value<Out: Write>(
    out: &mut Out,
    value: &OwnedValue,
    config: &OutputConfig,
) -> Result<()> {
    let raw = owned_raw_str(value, config);
    // #6047: `-C` is dropped for a string `-a` keeps quoted under a raw mode.
    let uncolored;
    let config = if drops_color_for_ascii_raw(&raw, config) {
        uncolored = config.without_color();
        &uncolored
    } else {
        config
    };
    if write_output_raw_prologue(out, raw, config)? {
        return Ok(());
    }

    // Same static `if` over two monomorphisations as the lazy sibling, and
    // for the same reason (#2874/#2603): this is the default `-c` route and
    // a vtable call in its per-scalar inner loop is not worth buying.
    if writes_lazily(config) {
        if config.convention.preserves_source_values() {
            print_owned_json(out, value, &PreserveFormatter, config, 0)?;
        } else {
            print_owned_json(out, value, &JqCompatFormatter, config, 0)?;
        }
    } else if streams_colored(config) {
        // #5415: streamed through the colorizer, no whole-record `String`.
        // `print_owned_json` stops at jq's print depth by itself (#5497).
        let mut colored = output::JsonColorWriter::new(out, &config.color_scheme);
        if config.convention.preserves_source_values() {
            print_owned_json(
                &mut colored,
                value,
                &NanMarkingFormatter(PreserveFormatter),
                config,
                0,
            )?;
        } else {
            print_owned_json(
                &mut colored,
                value,
                &NanMarkingFormatter(JqCompatFormatter),
                config,
                0,
            )?;
        }
        colored.finish()?;
    } else if config.color_output {
        output::write_colorized_json(
            out,
            format_json_text(value, config).as_bytes(),
            &config.color_scheme,
        )?;
    } else {
        out.write_all(format_json(value, config).as_bytes())?;
    }

    write_terminator(out, config)?;
    Ok(())
}

/// Write the appropriate line terminator based on config. The NUL/newline/
/// join three-way choice itself is shared with yq_runner.rs's own
/// `terminator_from_config` via `output::Terminator` (#1711) -- jq mode's
/// own `--unbuffered` flush has no yq-mode equivalent at this call site,
/// so it stays local rather than folding into the shared type.
pub(super) fn write_terminator<W: Write>(out: &mut W, config: &OutputConfig) -> Result<()> {
    Terminator::from_flags(config.raw_output0, config.join_output).write_io(out)?;
    if config.unbuffered {
        out.flush()?;
    }
    Ok(())
}
