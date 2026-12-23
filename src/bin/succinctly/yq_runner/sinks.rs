//! Writers a run prints through (colored, NUL-checked, separated) and reports of a failed stream.

use super::*;

/// yq's diagnostics carry no `(at <file>:<line>)` marker, so the yq paths have
/// no location to report — unlike jq, whose marker names the input value (#355).
pub(super) fn no_location() -> InputLocation {
    InputLocation::unknown()
}

/// Route a streamed `GenericResult`'s terminating outcome into `sink`: a halt
/// (#791) outranks an error, since `StreamStats::halt` carries the real exit
/// code and must reach `sink.request_halt` directly, never `report_stream` —
/// that path would both misreport the exit code and print a spurious "not
/// propagated" diagnostic no real jq/yq ever emits. Streaming never writes a
/// diagnostic to stdout; an error is handed back here so it reaches stderr
/// and fails the run (#355). Shared by `stream_cursor!`'s YAML and JSON arms,
/// which otherwise duplicated this precedence check verbatim.
pub(super) fn absorb_stream_stats(
    sink: &mut ErrorSink,
    stats: &succinctly::jq::stream::StreamStats,
) {
    if let Some(code) = stats.halt {
        sink.request_halt(code);
    } else if let Some(err) = &stats.error {
        sink.report_stream(DiagStyle::Yq, err, &no_location());
    }
}

/// Matches real yq's own message text (Homebrew v4.53.3, live-verified,
/// #1709) for a `-0`/`--nul-output` result whose rendered bytes contain a
/// raw NUL character.
pub(super) const NUL_OUTPUT_ERROR_MESSAGE: &str =
    "can't serialise value because it contains NUL char and you are using NUL separated output";

/// Adapter to use `std::io::Write` with `core::fmt::Write` methods.
/// This enables streaming JSON output without intermediate String allocation.
pub(super) struct FmtWriter<W>(pub(super) W);

impl<W: Write> core::fmt::Write for FmtWriter<W> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.0.write_all(s.as_bytes()).map_err(|_| core::fmt::Error)
    }
}

/// Which re-lexer colors a `--colors` render (#808). A selector rather than
/// a constructed [`Colorizer`], so the uncolored path builds nothing.
#[derive(Clone, Copy, Debug)]
pub(super) enum ColorSyntax {
    Yaml,
    Json,
}

/// A text-level re-lexer run over a render as it streams (#808).
/// `colorize_yaml`/`output::colorize_json` color text the cursor streamers
/// have already rendered, which keeps the streamers free of ANSI codes
/// (#748); running them incrementally keeps that and drops the whole-output
/// buffer #748 colored afterwards.
///
/// The streamers write a token at a time, and coloring each write as it
/// arrived cost `--colors -o=json` a fifth of its run time over coloring one
/// buffer. So `raw` collects writes, [`COLOR_BLOCK_BYTES`] at a time, and
/// each block is colored in one call into `colored` and written: the lexers
/// give the same bytes however their input is cut, and the working set stays
/// a block or two.
pub(super) struct Colorizer {
    pub(super) lexer: ColorLexer,
    pub(super) raw: String,
    pub(super) colored: String,
    /// The part of a result `raw` was written as (#5416), which the streamers announce through
    /// [`current_region`]; YAML only.
    pub(super) region: StreamRegion,
    /// The text of a leading or trailing region, held until the region ends: yq colors it line
    /// by line, and a write need not end on a line.
    pub(super) region_text: String,
}

/// How much text [`Colorizer`] collects before coloring and writing it: the
/// size of the `BufWriter` behind the real writer.
pub(super) const COLOR_BLOCK_BYTES: usize = 8 * 1024;

pub(super) enum ColorLexer {
    Yaml(Box<YamlColorizer>),
    Json(output::JsonColorizer, Box<ColorScheme>),
}

impl Colorizer {
    pub(super) fn new(syntax: ColorSyntax) -> Self {
        let lexer = match syntax {
            ColorSyntax::Yaml => {
                // The streamers leave their note of what they are writing only when asked.
                succinctly::text::stream_region::enable();
                ColorLexer::Yaml(Box::default())
            }
            ColorSyntax::Json => {
                ColorLexer::Json(output::JsonColorizer::per_token(), Box::default())
            }
        };
        Self {
            lexer,
            raw: String::new(),
            colored: String::new(),
            region: StreamRegion::Body,
            region_text: String::new(),
        }
    }

    /// Notes a change of region before anything is written under the new one (#5416).
    fn enter_region(&mut self, region: StreamRegion) {
        if region == self.region || !matches!(self.lexer, ColorLexer::Yaml(_)) {
            return;
        }
        self.color_raw();
        self.leave_region();
        self.region = region;
    }

    /// Ends the region `raw` was last written under: a leading region is printed, a trailing
    /// one is fed to the scanner as yq feeds it its own.
    fn leave_region(&mut self) {
        let text = core::mem::take(&mut self.region_text);
        match self.region {
            StreamRegion::LeadingContent => {
                go_yaml_color::color_leading_content(&text, &mut self.colored);
            }
            StreamRegion::TrailingContent => {
                if let ColorLexer::Yaml(yaml) = &mut self.lexer {
                    let mut fed = String::new();
                    go_yaml_color::color_trailing_content(&text, &mut fed);
                    yaml.push_str(&fed, &mut self.colored);
                }
            }
            StreamRegion::Body | StreamRegion::RawScalar => {}
        }
        self.region = StreamRegion::Body;
    }

    /// [`Self::write`] for text that was written as `region`, wherever the streamers are now.
    fn write_in<W: Write>(
        &mut self,
        writer: &mut W,
        s: &str,
        region: StreamRegion,
    ) -> core::fmt::Result {
        if s.is_empty() {
            return Ok(());
        }
        self.enter_region(region);
        self.write_here(writer, s)
    }

    pub(super) fn write<W: Write>(&mut self, writer: &mut W, s: &str) -> core::fmt::Result {
        self.enter_region(current_region());
        self.write_here(writer, s)
    }

    fn write_here<W: Write>(&mut self, writer: &mut W, s: &str) -> core::fmt::Result {
        if self.raw.len() + s.len() < COLOR_BLOCK_BYTES {
            self.raw.push_str(s);
            return Ok(());
        }
        self.color_raw();
        // A write this large (a whole `-0` result, say) is colored in place,
        // a block at a time, rather than copied into `raw` first.
        let mut rest = s;
        while !rest.is_empty() {
            let mut end = rest.len().min(COLOR_BLOCK_BYTES);
            while !rest.is_char_boundary(end) {
                end += 1;
            }
            self.color(&rest[..end]);
            self.drain(writer)?;
            rest = &rest[end..];
        }
        Ok(())
    }

    /// Ends a streamed result. YAML's colorizer closes the spans still open
    /// before writing `terminator` (#1708); JSON's reads it as the
    /// whitespace or stray byte it is, as it did inside the buffered render.
    pub(super) fn end_result<W: Write>(
        &mut self,
        writer: &mut W,
        terminator: Terminator,
    ) -> core::fmt::Result {
        if matches!(self.lexer, ColorLexer::Json(..)) {
            return self.write(writer, terminator.as_str());
        }
        // YAML's boundary goes after everything written before it.
        self.color_raw();
        self.leave_region();
        if let ColorLexer::Yaml(yaml) = &mut self.lexer {
            yaml.boundary(terminator, &mut self.colored);
        }
        if self.colored.len() < COLOR_BLOCK_BYTES {
            return Ok(());
        }
        self.drain(writer)
    }

    /// Colors and writes what is left, closing what the render left open:
    /// the last span, and any text a YAML list marker's lookahead still
    /// holds.
    pub(super) fn finish<W: Write>(&mut self, writer: &mut W) -> core::fmt::Result {
        self.color_raw();
        self.leave_region();
        match &mut self.lexer {
            ColorLexer::Yaml(yaml) => yaml.finish(&mut self.colored),
            ColorLexer::Json(json, scheme) => json.finish(scheme, &mut self.colored),
        }
        self.drain(writer)
    }

    fn color_raw(&mut self) {
        let mut raw = core::mem::take(&mut self.raw);
        self.color(&raw);
        raw.clear();
        self.raw = raw;
    }

    pub(super) fn color(&mut self, s: &str) {
        match &mut self.lexer {
            ColorLexer::Yaml(yaml) => match self.region {
                StreamRegion::Body => yaml.push_str(s, &mut self.colored),
                StreamRegion::RawScalar => self.colored.push_str(s),
                StreamRegion::LeadingContent | StreamRegion::TrailingContent => {
                    self.region_text.push_str(s);
                }
            },
            ColorLexer::Json(json, scheme) => json.push_str(s, scheme, &mut self.colored),
        }
    }

    pub(super) fn drain<W: Write>(&mut self, writer: &mut W) -> core::fmt::Result {
        if self.colored.is_empty() {
            return Ok(());
        }
        let written = writer.write_all(self.colored.as_bytes());
        self.colored.clear();
        written.map_err(|_| core::fmt::Error)
    }
}

/// Where a streamed render writes: straight to the real output writer, or
/// through a [`Colorizer`] on its way there, or one result at a time through
/// [`NulCheckedSink`].
///
/// Both [`Self::Direct`] and [`Self::Colored`] carry an optional
/// [`PendingSeparator`] (#8522) so a multi-document `---` is written only when
/// the document actually emits output — not ahead of a lazy result (`LazySeq`,
/// `LazyObject`, ...) that fails before writing a byte. Once settled on the
/// first non-empty write (or first empty-result terminator), the slot becomes
/// `None` and the rest of the stream pays only a predicted not-taken
/// null-pointer check (`Option<PendingSeparator>` uses `&mut bool`'s niche).
pub(super) enum ColorSink<'a, W: Write> {
    /// `--colors` (#808), unless `-0` needs [`NulCheckedSink`]'s per-result
    /// check first.
    Colored(&'a mut W, Colorizer, Option<PendingSeparator<'a>>),
    Direct(FmtWriter<&'a mut W>, Option<PendingSeparator<'a>>),
    /// Per-result NUL-checked buffering (#1709), used instead of `Direct`
    /// (or `Colored`, #808) when `-0`/`--nul-output` is active. See
    /// [`NulCheckedSink`]'s own doc comment for why this needs to buffer
    /// one result at a time rather than either streaming straight through
    /// (`Direct`, which would leak an invalid result's own already-rendered
    /// prefix bytes before detecting its embedded NUL) or buffering the
    /// whole document (which would reintroduce the #789-class memory
    /// regression a prior attempt at this issue, PR #1767, measured and got
    /// closed over).
    NulChecked(NulCheckedSink<'a, W>),
}

impl<W: Write> core::fmt::Write for ColorSink<'_, W> {
    #[inline]
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        match self {
            ColorSink::Colored(writer, colorizer, pending) => {
                if pending.is_some() && !s.is_empty() {
                    settle_pending_colored(*writer, colorizer, pending)?;
                }
                colorizer.write(*writer, s)
            }
            ColorSink::Direct(w, pending) => {
                if pending.is_some() && !s.is_empty() {
                    settle_pending(w.0, pending)?;
                }
                w.write_str(s)
            }
            ColorSink::NulChecked(sink) => sink.push(s),
        }
    }
}

/// Threads `stream_cursor!`'s own `$doc_streamed`/`no_doc` state into
/// [`stream_maybe_colored`] for lazy `---` emission (#1709, #8522). `None` for
/// JSON output call sites, which have no document-separator concept at
/// all.
pub(super) struct DocSeparatorArgs<'a> {
    pub(super) doc_streamed: &'a mut bool,
    pub(super) no_doc: bool,
    /// The first result prints its document's own `---` line ([`opens_with_marker`]), which
    /// takes the place of the separator ahead of it (#9238).
    pub(super) own_marker: bool,
}

/// Whether a document's leading text starts with its `---` line. yq prints no separator of its
/// own ahead of such a document: that line is the separator (#9238).
fn opens_with_marker(preamble: Option<&str>) -> bool {
    preamble
        .and_then(|preamble| preamble.strip_prefix("---"))
        .is_some_and(|rest| rest.starts_with(['\n', '\r', ' ', '\t']))
}

/// Set for a `-o=kyaml` run, whose encoder writes a document's leading block itself: 0 for any
/// other output, else [`KYAML_QUOTED`] or [`KYAML_UNWRAPPED`] (`-r`).
pub(super) static KYAML_OUTPUT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub(super) const KYAML_QUOTED: u8 = 1;

pub(super) const KYAML_UNWRAPPED: u8 = 2;

/// Whether `result` is KYAML text that starts with its document's `---` line (#9248). A string
/// `-r` unwraps can start with that line too, and yq keeps its separator there: with `-r` the
/// first line after the marker and its comments has to be a collection opening as the encoder
/// writes it. A string that spells those same lines is read as the encoder's.
fn kyaml_opens_with_marker(result: &OwnedValue) -> bool {
    let kyaml = KYAML_OUTPUT.load(std::sync::atomic::Ordering::Relaxed);
    let OwnedValue::String(text) = result else {
        return false;
    };
    kyaml != 0
        && opens_with_marker(Some(text))
        && (kyaml == KYAML_QUOTED
            || text
                .lines()
                .skip(1)
                .find(|line| !line.is_empty() && !line.trim_start().starts_with('#'))
                .map(|line| line.split_once(" #").map_or(line, |(opening, _)| opening))
                .is_some_and(|line| matches!(line, "{" | "[" | "{}" | "[]")))
}

/// Whether a result prints a `---` line of its own, in its document's leading block or in the
/// text `-o=kyaml` encoded, which takes the place of the separator ahead of it.
pub(super) fn prints_own_marker(result: &OwnedValue, comments: &CommentTree) -> bool {
    opens_with_marker(comments.meta().preamble()) || kyaml_opens_with_marker(result)
}

/// [`DocumentCursor::prints_header_marker`] for the first node a streamed result prints.
pub(super) fn result_opens_with_marker<V: DocumentValue>(result: &GenericResult<V>) -> bool {
    match result {
        GenericResult::OneCursor(cursor) => cursor.prints_header_marker(),
        GenericResult::ManyCursor(cursors) => cursors
            .first()
            .is_some_and(DocumentCursor::prints_header_marker),
        _ => false,
    }
}

/// Lazy `---` document-separator state carried inside [`ColorSink`]
/// (#1709 for `-0`, extended to all terminators by #8522).
///
/// `emit_yaml_doc_separator`'s ordinary eager write (before the body even
/// renders) is wrong whenever a document can fail before emitting a byte:
/// under `-0` when its first result fails the NUL check (#1709), and under
/// any terminator when a lazy result (`GenericResult::LazySeq`,
/// `LazyObject`, ...) fails while draining (#8522). Verified live against
/// the pinned oracle (yq v4.53.3) that real yq writes no `---` ahead of
/// either, while still writing the separator once any earlier result in the
/// document succeeds (or once an empty scalar/document settles at its
/// terminator). Clearing the enclosing `Option` via [`Option::take`] on the
/// first settle prevents a second result in the same document from writing
/// another `---`.
pub(super) struct PendingSeparator<'a> {
    /// Mirrors `stream_cursor!`'s own `$doc_streamed`: has any *prior*
    /// document already produced real output. Only ever set, never
    /// cleared, so a document that fails outright doesn't un-flag one that
    /// already succeeded earlier.
    pub(super) doc_streamed: &'a mut bool,
    pub(super) no_doc: bool,
    /// [`DocSeparatorArgs`]'s own, cleared by the first separator it stands for.
    pub(super) own_marker: bool,
    /// #2427: [`separate_every_result`] when the render began. The separator then stays in its
    /// slot, `spent` once written, and [`rearm_pending`] makes it ready again after each result's
    /// terminator, so every result the render writes gets one.
    pub(super) every_result: bool,
    pub(super) spent: bool,
}

thread_local! {
    /// #2427: whether every result written from here on gets a `---` before it, not only a
    /// document's first. yq compares each result's file index with the *first printed* result's
    /// (`printer.go` never updates `previousFileIndex`), so once a filter whose results are all
    /// their documents' own nodes (`yq_result_document::results_are_input_documents`) has printed
    /// from one file, every result of a later file is separated. Set per file by the plain
    /// multi-file loops ([`SeparateEveryResult`]); off everywhere else.
    static SEPARATE_EVERY_RESULT: Cell<bool> = const { Cell::new(false) };
}

/// Whether [`SEPARATE_EVERY_RESULT`] is set.
pub(super) fn separate_every_result() -> bool {
    SEPARATE_EVERY_RESULT.with(Cell::get)
}

/// Sets [`SEPARATE_EVERY_RESULT`] for one file of a plain multi-file run, and clears it when
/// dropped, so a `return` or `break` out of the loop leaves it off.
#[must_use]
pub(super) struct SeparateEveryResult;

impl SeparateEveryResult {
    pub(super) fn enter(on: bool) -> Self {
        SEPARATE_EVERY_RESULT.with(|cell| cell.set(on));
        Self
    }
}

impl Drop for SeparateEveryResult {
    fn drop(&mut self) {
        SEPARATE_EVERY_RESULT.with(|cell| cell.set(false));
    }
}

/// Emits a taken [`PendingSeparator`] to `writer` (#8522). Kept `#[cold]` and
/// `#[inline(never)]` so the M2 streaming hot path in [`ColorSink::write_str`]
/// pays only a single predicted not-taken check on `pending.is_some()`.
#[cold]
#[inline(never)]
fn emit_pending<W: Write>(writer: &mut W, sep: PendingSeparator<'_>) -> core::fmt::Result {
    emit_yaml_doc_separator(writer, sep.doc_streamed, true, sep.no_doc || sep.own_marker)
        .map_err(|_| core::fmt::Error)
}

/// Settles `pending` once, consuming it so subsequent writes in the same
/// document skip straight past it (#8522).
#[inline]
fn settle_pending<W: Write>(
    writer: &mut W,
    pending: &mut Option<PendingSeparator<'_>>,
) -> core::fmt::Result {
    if let Some(sep) = pending.as_mut().filter(|sep| sep.every_result) {
        if sep.spent {
            return Ok(());
        }
        return settle_every_result(writer, sep);
    }
    if let Some(sep) = pending.take() {
        emit_pending(writer, sep)?;
    }
    Ok(())
}

/// [`settle_pending`] for a separator written before every result (#2427): once per result,
/// until [`rearm_pending`] readies it again.
#[cold]
#[inline(never)]
fn settle_every_result<W: Write>(
    writer: &mut W,
    sep: &mut PendingSeparator<'_>,
) -> core::fmt::Result {
    if !sep.spent {
        sep.spent = true;
        let silent = sep.no_doc || core::mem::take(&mut sep.own_marker);
        emit_yaml_doc_separator(writer, sep.doc_streamed, true, silent)
            .map_err(|_| core::fmt::Error)?;
    }
    Ok(())
}

/// [`settle_pending`] for a sink whose colorizer may still hold the earlier results' text (#2427):
/// a separator written before every result goes after that text, so the colorizer is drained
/// first. A separator settled once per document is written before anything is buffered.
#[inline]
fn settle_pending_colored<W: Write>(
    writer: &mut W,
    colorizer: &mut Colorizer,
    pending: &mut Option<PendingSeparator<'_>>,
) -> core::fmt::Result {
    if pending
        .as_ref()
        .is_some_and(|sep| sep.every_result && !sep.spent)
    {
        colorizer.drain(writer)?;
    }
    settle_pending(writer, pending)
}

/// Readies a separator written before every result for the next one, once a result's terminator
/// is written (#2427). A separator settled once per document is gone from its slot by then.
#[inline]
fn rearm_pending(pending: &mut Option<PendingSeparator<'_>>) {
    if let Some(sep) = pending.as_mut() {
        sep.spent = false;
    }
}

/// Whether `-0` leaves the line break a header-only document ends in, where `header` is that
/// header without the break (#5721). Uncolored, the NUL always replaces it. With `--colors` a
/// comment line is one colored span that holds its own break (`ESC[90m# c<LF>ESC[0m<NUL>`), so
/// it stays; the `---` marker has none inside its span. One definition for the streaming sink
/// and the DOM route.
pub(super) fn header_break_stays(header: &str, colored: bool) -> bool {
    let last_line = header.rsplit('\n').next().unwrap_or(header);
    colored && last_line.trim_start().starts_with('#')
}

/// Per-result buffered writer used when `-0`/`--nul-output` is active
/// (#1709). Buffers ONE streamed result's rendered text at a time -- not the
/// whole document/stream. A per-*result* buffer keeps bounded, O(one result)
/// memory regardless of document size, matching this crate's M2 streaming
/// architecture's own memory guarantee. With `--colors` too, a result that
/// passes the check goes through `colorizer` instead of straight to `writer`
/// (#808; #2004's flush-then-error order, which buffering the whole colored
/// render used to give).
///
/// A prior attempt at this exact issue (PR #1767, closed without merging)
/// buffered the entire rendered stream instead whenever `-0` was set, and
/// measured +65% peak RSS on a 100MB document as a result -- buffering the
/// wrong granularity, not buffering itself, was the regression.
///
/// Verified live against the pinned oracle (Homebrew yq v4.53.3) that
/// per-result is also the *correct* granularity, not just the cheap one:
/// earlier results in a stream flush with their real terminator even when
/// a later one fails (`1,2,("a"+NUL+"b"),4` under `-0` prints `1\0002\000`
/// then errors, producing nothing for the third result and never reaching
/// the fourth) -- exactly the shape one flush-buffer-per-result gives for
/// free, with no separate "is this scalar being unwrapped" mode predicate
/// to derive (see the issue's own second post-mortem comment): the gate is
/// simply "does this result's rendered buffer contain a raw NUL byte."
pub(super) struct NulCheckedSink<'a, W: Write> {
    pub(super) writer: &'a mut W,
    pub(super) buf: String,
    /// Where in `buf` each part of a result begins that the streamers wrote as other than the
    /// document (#5416), with which part it is: `buf` is colored after the render, when the
    /// streamers' note of what they were writing is gone.
    pub(super) regions: Vec<(usize, StreamRegion)>,
    /// The region of the last write, which says whether a result ending in a line break is
    /// YAML, a verbatim header or a raw scalar.
    pub(super) last_region: StreamRegion,
    pub(super) nul_detected: &'a Cell<bool>,
    pub(super) separator: Option<PendingSeparator<'a>>,
    /// Whether at least one result passed the NUL check and flushed to the
    /// writer/colorizer. Drives [`Self::finish_colored`] so a render that
    /// produced nothing (whether stopped by a NUL check or by a lazy
    /// evaluation error, #8522) never emits a stray separator or flushes.
    pub(super) flushed_any: bool,
    pub(super) colorizer: Option<Colorizer>,
}

impl<W: Write> NulCheckedSink<'_, W> {
    /// Buffers `s`, noting the region it was written as when that changes.
    pub(super) fn push(&mut self, s: &str) -> core::fmt::Result {
        let region = current_region();
        if !s.is_empty() {
            self.last_region = region;
        }
        if self.colorizer.is_some() {
            let last = self.regions.last().map_or(StreamRegion::Body, |r| r.1);
            if region != last {
                self.regions.push((self.buf.len(), region));
            }
        }
        self.buf.push_str(s);
        Ok(())
    }

    /// Writes the buffered result through the colorizer, a region at a time.
    fn write_colored(&mut self) -> core::fmt::Result {
        let Some(colorizer) = &mut self.colorizer else {
            return Ok(());
        };
        let mut start = 0;
        let mut region = StreamRegion::Body;
        for &(at, next) in &self.regions {
            colorizer.write_in(self.writer, &self.buf[start..at], region)?;
            start = at;
            region = next;
        }
        colorizer.write_in(self.writer, &self.buf[start..], region)?;
        self.regions.clear();
        Ok(())
    }

    /// Checks the current per-result buffer for an embedded NUL byte,
    /// clearing the buffer either way. On success, writes the pending
    /// `---` separator first (if this is the document's first surviving
    /// result), then the buffer's own contents -- but not the terminator,
    /// which callers add separately: [`Self::flush_result`] for the
    /// evaluated multi-result path's per-result hook, or
    /// [`stream_maybe_colored`]'s own post-render step for the identity
    /// path, whose `stream_yaml_as_document` has no per-result callback to
    /// hook a flush into.
    fn flush_body(&mut self) -> core::fmt::Result {
        if self.buf.as_bytes().contains(&0) {
            self.nul_detected.set(true);
            self.buf.clear();
            self.regions.clear();
            return Err(core::fmt::Error);
        }
        self.settle_separator()?;
        self.flushed_any = true;
        // #8749: a kept block scalar ending the record has its last line taken by the NUL, which
        // yq's record then reads back one short. (A colored render already holds it.)
        if self.colorizer.is_none()
            && self.last_region == StreamRegion::Body
            && self.buf.ends_with('\n')
            && succinctly::text::stream_region::last_block_scalar_was_kept()
        {
            self.buf.push('\n');
        }
        if self.colorizer.is_some() {
            self.write_colored()?;
        } else {
            self.writer
                .write_all(self.buf.as_bytes())
                .map_err(|_| core::fmt::Error)?;
        }
        self.buf.clear();
        self.regions.clear();
        Ok(())
    }

    /// Writes this document's pending `---`, once: before its first result
    /// that survives the NUL check.
    pub(super) fn settle_separator(&mut self) -> core::fmt::Result {
        match &mut self.colorizer {
            Some(colorizer) => settle_pending_colored(self.writer, colorizer, &mut self.separator),
            None => settle_pending(self.writer, &mut self.separator),
        }
    }

    /// The end of a `--colors -0` render: drains any colored text buffered
    /// after at least one clean result already flushed (#2004). When no
    /// result flushed (whether stopped by a first-result NUL check or by a
    /// lazy evaluation error, #8522), writes nothing and leaves any pending
    /// `---` unsettled.
    fn finish_colored(&mut self) -> core::fmt::Result {
        if !self.flushed_any {
            return Ok(());
        }
        match &mut self.colorizer {
            Some(colorizer) => colorizer.finish(self.writer),
            None => Ok(()), // patchcov: coverage tolerate-line reason="unreachable: the only caller checks colorizer.is_some() first (#808)"
        }
    }

    /// Takes back the line break that ends a header-only document's verbatim header, so the NUL
    /// that follows replaces it rather than comes after it (#5721): yq writes `# c<NUL>` for
    /// `-0` over `# c<LF>`, and a lone NUL over the empty document.
    ///
    /// With `--colors` a comment line is one colored span that holds its own break
    /// (`ESC[90m# c<LF>ESC[0m<NUL>`), so that break stays; the `---` marker has none inside its
    /// span and loses it like the uncolored header.
    pub(super) fn drop_header_break(&mut self) {
        let Some(header) = self.buf.strip_suffix('\n') else {
            return;
        };
        if header_break_stays(header, self.colorizer.is_some()) {
            return;
        }
        self.buf.pop();
    }
    /// [`Self::flush_body`] plus the real terminator -- the evaluated
    /// multi-result path's per-result hook, reached through
    /// [`ColorSink::write_result_terminator`].
    fn flush_result(&mut self, terminator: Terminator) -> core::fmt::Result {
        self.flush_body()?;
        match &mut self.colorizer {
            Some(colorizer) => colorizer.end_result(self.writer, terminator)?,
            None => terminator
                .write_io(self.writer)
                .map_err(|_| core::fmt::Error)?,
        }
        rearm_pending(&mut self.separator);
        Ok(())
    }
}

impl<W: Write> ColorSink<'_, W> {
    /// Writes a streamed result's terminator through whichever mode `self`
    /// is in: through the colorizer when `Colored`, which closes whatever
    /// color span is still open first (#1708), or immediately when `Direct`
    /// -- so a caller never needs its own `use_color` check to pick between
    /// the two, only `ColorSink`'s own variant (which already reflects it).
    /// Named distinctly from the free [`write_terminator`] function (which
    /// writes to the real `$writer`/`OutputConfig` outside any `ColorSink`
    /// at all) to keep the two apart when searching this file.
    pub(super) fn write_result_terminator(&mut self, terminator: Terminator) -> core::fmt::Result {
        match self {
            ColorSink::Colored(writer, colorizer, pending) => {
                settle_pending_colored(*writer, colorizer, pending)?;
                colorizer.end_result(*writer, terminator)?;
                rearm_pending(pending);
                Ok(())
            }
            ColorSink::Direct(w, pending) => {
                settle_pending(w.0, pending)?;
                terminator.write_fmt(w)?;
                rearm_pending(pending);
                Ok(())
            }
            ColorSink::NulChecked(sink) => sink.flush_result(terminator),
        }
    }

    /// Settles a pending document separator when a render completed with no
    /// body bytes (such as an empty YAML document on the identity route). Under
    /// `-0`, flushes and NUL-checks the buffered identity body at the same time
    /// (#1709, #8522).
    pub(super) fn settle_separator(&mut self) -> core::fmt::Result {
        match self {
            ColorSink::Colored(writer, colorizer, pending) => {
                settle_pending_colored(*writer, colorizer, pending)
            }
            ColorSink::Direct(w, pending) => settle_pending(w.0, pending),
            ColorSink::NulChecked(sink) => sink.flush_body(),
        }
    }

    /// Ends a result that is a document with no content (#5721). Its verbatim header already
    /// ends in a line break, so a line-break terminator writes nothing more; a NUL replaces that
    /// break, as yq's does. Only the NUL-checked sink buffers a result, so it is the only one
    /// that can take the break back; the others never carry a NUL terminator over YAML.
    pub(super) fn end_header_only_result(&mut self, terminator: Terminator) -> core::fmt::Result {
        if terminator != Terminator::Nul {
            return self.settle_separator();
        }
        if let ColorSink::NulChecked(sink) = self {
            sink.drop_header_break();
        }
        self.write_result_terminator(terminator)
    }
}

/// Reaches [`ColorSink::write_result_terminator`] through whichever of the
/// two types a `json_ascii!`-wrapped `on_value` callback actually holds
/// (#1709): a bare `ColorSink` when `--ascii-output` is off, or the shared
/// `&mut dyn AsciiSink` (an `AsciiEscapeWriter` around one, #1993) when it's
/// on. `write_result_terminator`
/// is a `ColorSink`-specific method, not part of `core::fmt::Write`, so it
/// isn't reachable through the wrapper's own `Write` impl the way a plain
/// `terminator.write_fmt(w)` call is -- and going through the wrapper's
/// escaping for the terminator's own bytes would be a no-op in any case
/// (every terminator this crate writes is already ASCII), so bypassing it
/// via [`AsciiEscapeWriter::inner_mut`] is sound, not just convenient.
pub(super) trait DispatchResultTerminator {
    fn dispatch_result_terminator(&mut self, terminator: Terminator) -> core::fmt::Result;
}

impl<W: Write> DispatchResultTerminator for ColorSink<'_, W> {
    fn dispatch_result_terminator(&mut self, terminator: Terminator) -> core::fmt::Result {
        self.write_result_terminator(terminator)
    }
}

/// What `json_ascii!`'s `--ascii-output` arm streams through: one `dyn` sink shared by every use
/// site, so the JSON streamers are instantiated for it once instead of once per sink type (#1993).
/// `terminate` is [`DispatchResultTerminator`] for the wrapper types, which a trait object cannot
/// name by its concrete sink.
pub(super) trait AsciiSink: core::fmt::Write {
    fn terminate(&mut self, terminator: Terminator) -> core::fmt::Result;
}

impl<W: Write> AsciiSink for AsciiEscapeWriter<'_, ColorSink<'_, W>> {
    fn terminate(&mut self, terminator: Terminator) -> core::fmt::Result {
        self.inner_mut().write_result_terminator(terminator)
    }
}

/// `--inplace`'s direct writer has no `ColorSink` to buffer or flush, so a terminator is a plain
/// (ASCII, hence escape-free) write, as `ColorSink::Direct` does.
impl<W: Write> AsciiSink for AsciiEscapeWriter<'_, FmtWriter<W>> {
    fn terminate(&mut self, terminator: Terminator) -> core::fmt::Result {
        terminator.write_fmt(self.inner_mut())
    }
}

impl DispatchResultTerminator for &mut dyn AsciiSink {
    fn dispatch_result_terminator(&mut self, terminator: Terminator) -> core::fmt::Result {
        self.terminate(terminator)
    }
}

/// Render `render`'s output to `writer`, colorizing it on the way when
/// `use_color` is set: `render` streams into a [`ColorSink`] that colors each
/// write as `syntax` and passes it straight on (#808), so `--colors` keeps the
/// cursor streamers' constant memory and early output instead of buffering
/// the whole result first, as #748 did.
///
/// The nested `Result` is #1615's decode-failure channel, not redundancy: the
/// outer `anyhow::Result` is a genuine *write* failure (the process cannot
/// continue), while `Ok(Err(e))` is a well-formed run over a document holding
/// a scalar that will not decode — a diagnostic for stderr and an exit code,
/// which only the caller's [`ErrorSink`] can set. Collapsing the two would put
/// a data error on the I/O path and lose the message, which is exactly the
/// "bare, undiagnosed abort" that kept this gap open (see
/// `docs/plan/decode-failure-routing.md`, Stage 6).
///
/// Whatever reached `out` before the failure is still written, colorized path
/// included — the same keep-the-prefix-and-diagnose trade #1641/#1679 settled
/// for their own streaming sites.
///
/// `terminator`/`separator` (#1709): when `terminator` is `Terminator::Nul`,
/// dispatches to `ColorSink::NulChecked` instead of `Direct` — see that
/// type's own doc comment for why per-result buffering, not raw passthrough,
/// is required to match real yq's own flush-then-error atomicity without
/// regressing this crate's streaming memory guarantee. `separator` threads
/// `stream_cursor!`'s own `$doc_streamed`/`no_doc` state through for the YAML
/// call sites' lazy `---` emission; `None` for JSON, which has no separator
/// concept.
///
/// `-0` with `--colors` is NUL-checked the same way, one result at a time,
/// each clean result colorized as it is flushed (#2004): earlier clean results
/// are written, then the NUL-bearing one stops the run, as in real yq's
/// `--colors -0`. Only the YAML call sites (`separator` is `Some`) are
/// checked: JSON's own `on_value` closures write the raw `\0` terminator
/// into the colored text, which a NUL check would mistake for one inside a
/// value, and `--colors -o=json -0` already can't be safely consumed by a
/// NUL-delimited reader once ANSI escapes are mixed in.
pub(super) fn stream_maybe_colored<W: Write, T>(
    writer: &mut W,
    use_color: bool,
    terminator: Terminator,
    separator: Option<DocSeparatorArgs<'_>>,
    syntax: ColorSyntax,
    render: impl FnOnce(&mut ColorSink<'_, W>) -> Result<T, StreamFailure>,
) -> anyhow::Result<Result<T, EvalError>> {
    let pending = separator.map(|s| PendingSeparator {
        doc_streamed: s.doc_streamed,
        no_doc: s.no_doc,
        own_marker: s.own_marker,
        every_result: separate_every_result(),
        spent: false,
    });
    if use_color && !(terminator == Terminator::Nul && pending.is_some()) {
        let mut sink = ColorSink::Colored(writer, Colorizer::new(syntax), pending);
        let rendered = render(&mut sink);
        let ColorSink::Colored(writer, mut colorizer, _) = sink else {
            unreachable!("stream_maybe_colored always constructs ColorSink::Colored here")
            // patchcov: coverage tolerate-line reason="unreachable: the sink was constructed as Colored two lines up and render only borrows it (#808)"
        };
        // A decode failure keeps the prefix it already wrote, so it needs its
        // last span closed like a complete render; a write failure has no
        // writer left to close it on.
        let rendered = match rendered {
            Err(StreamFailure::Fmt) => rendered,
            _ => match colorizer.finish(writer) {
                Ok(()) => rendered,
                Err(e) => Err(StreamFailure::from(e)),
            },
        };
        match rendered {
            Ok(value) => Ok(Ok(value)),
            Err(StreamFailure::Decode(e)) => Ok(Err(e)),
            Err(StreamFailure::Fmt) => Err(anyhow::anyhow!("Write error")),
        }
    } else if terminator == Terminator::Nul {
        let nul_detected = Cell::new(false);
        // The sink reads the streamers' note of what they are writing (`last_region`).
        succinctly::text::stream_region::enable();
        let sink_state = NulCheckedSink {
            writer,
            buf: String::new(),
            regions: Vec::new(),
            last_region: StreamRegion::Body,
            nul_detected: &nul_detected,
            separator: pending,
            flushed_any: false,
            colorizer: use_color.then(|| Colorizer::new(syntax)),
        };
        let mut sink = ColorSink::NulChecked(sink_state);
        let rendered = render(&mut sink);
        let ColorSink::NulChecked(mut sink_state) = sink else {
            unreachable!("stream_maybe_colored always constructs ColorSink::NulChecked here")
        };
        // The identity path normally flushes via `settle_separator` on success,
        // and the evaluated multi-result path flushes each result through
        // `write_result_terminator`. Leaving this post-render flush for any
        // non-empty buffer covers both direct callers in unit tests and a
        // mid-stream `StreamFailure::Decode` (#1709 code review): whatever
        // rendered into the buffer before a decode failure is still real,
        // already-checked content, and this file's established
        // keep-the-prefix-and-diagnose trade (#1641/#1679) writes it rather
        // than silently dropping it. Only a genuine write failure
        // (`StreamFailure::Fmt`) means the underlying writer is already broken.
        let mut rendered =
            if !matches!(rendered, Err(StreamFailure::Fmt)) && !sink_state.buf.is_empty() {
                match sink_state.flush_body() {
                    Ok(()) => rendered,
                    Err(e) => Err(StreamFailure::from(e)),
                }
            } else {
                rendered
            };
        // A NUL stops the render through the same `fmt::Error` a broken
        // writer does; only the latter leaves nothing to finish on.
        let writer_failed = matches!(rendered, Err(StreamFailure::Fmt)) && !nul_detected.get();
        if sink_state.colorizer.is_some() && !writer_failed {
            rendered = match sink_state.finish_colored() {
                Ok(()) => rendered,
                Err(e) => Err(StreamFailure::from(e)),
            };
        }
        if nul_detected.get() {
            return Err(anyhow::anyhow!(NUL_OUTPUT_ERROR_MESSAGE));
        }
        match rendered {
            Ok(value) => Ok(Ok(value)),
            Err(StreamFailure::Decode(e)) => Ok(Err(e)),
            Err(StreamFailure::Fmt) => Err(anyhow::anyhow!("Write error")),
        }
    } else {
        let mut sink = ColorSink::Direct(FmtWriter(writer), pending);
        match render(&mut sink) {
            Ok(value) => Ok(Ok(value)),
            Err(StreamFailure::Decode(e)) => Ok(Err(e)),
            Err(StreamFailure::Fmt) => Err(anyhow::anyhow!("Write error")),
        }
    }
}

/// [`stream_maybe_colored`] for a render that produces no value, reporting a
/// decode failure to `sink` instead of returning it (#1615).
///
/// Answers whether the render completed, so the caller can skip a trailing
/// terminator write for output that was cut short.
pub(super) fn stream_or_report<W: Write>(
    writer: &mut W,
    use_color: bool,
    terminator: Terminator,
    sink: &mut ErrorSink,
    syntax: ColorSyntax,
    render: impl FnOnce(&mut ColorSink<'_, W>) -> Result<(), StreamFailure>,
) -> anyhow::Result<bool> {
    match stream_maybe_colored(writer, use_color, terminator, None, syntax, render)? {
        Ok(()) => Ok(true),
        Err(e) => {
            report_stream_decode_failure(sink, &e);
            Ok(false)
        }
    }
}

/// Route a streamed decode failure to the same [`ErrorSink`] every
/// *materializing* route already reports through (#1615), so one document
/// gives one answer — message and exit code — however it was rendered.
pub(super) fn report_stream_decode_failure(sink: &mut ErrorSink, err: &EvalError) {
    sink.report_stream(
        DiagStyle::Yq,
        &succinctly::jq::stream::StreamError {
            message: err.message.clone(),
            not_a_string: false,
            raised_by_program: false,
        },
        &no_location(),
    );
}
